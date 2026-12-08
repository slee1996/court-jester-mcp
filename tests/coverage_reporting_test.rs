use court_jester::tools::verify::{
    final_verdict, repair_summary, report_human_summary, report_json_value,
};
use court_jester::types::{
    CoverageGate, Language, ReportLevel, VerificationEvidence, VerificationReport,
    VerificationVerdict,
};
use serde_json::{json, Value};
use std::{fs, process::Command};

fn report(functions: Value, coverage: Value, test_passed: bool) -> VerificationReport {
    let mut stages = vec![json!({
        "name": "coverage", "status": "passed", "duration_ms": 0,
        "detail": {"functions": functions, "counts": {}}
    })];
    if test_passed {
        stages.push(json!({"name": "test", "status": "passed", "duration_ms": 0}));
    }
    serde_json::from_value(json!({
        "schema_version": 3,
        "stages": stages,
        "verdict": "inconclusive",
        "strength": if test_passed {"authoritative_tests"} else {"static_checked"},
        "summary": {
            "functions_analyzed": 3, "functions_fuzzed": 0, "functions_skipped": 1,
            "functions_blocked_module_load": 0, "fuzz_pass": 0,
            "fuzz_no_inputs_reached": 1,
            "findings": {"total": 0, "gating": 0, "advisory": 0, "suppressed": 0},
            "suppressed_complexity_violations": 0, "suppressed_portability_warnings": 0,
            "lint_issues": 0, "lint_runner_failures": 0, "complexity_violations": 0,
            "coverage": coverage
        }
    }))
    .unwrap()
}

#[test]
fn report_consumers_keep_skipped_reached_and_checked_surfaces_distinct() {
    let report = report(
        json!([
            {"function": "convert", "line": 1, "status": "checked_direct", "required": true},
            {"function": "parse", "line": 5, "status": "reached_direct", "required": true},
            {"function": "encode", "line": 9, "status": "skipped_method", "required": false,
             "reason": "Receiver requires a reviewed setup recipe"},
            {"function": "load", "line": 12, "status": "blocked_module_load", "required": true}
        ]),
        json!({
            "required": 3, "behaviorally_checked": 1, "reached_only": 1,
            "skipped": 1, "blocked": 1, "no_inputs_reached": 1
        }),
        true,
    );
    let full = report_json_value(&report, ReportLevel::Full);
    let minimal = report_json_value(&report, ReportLevel::Minimal);
    let repair = serde_json::to_value(repair_summary(&report, &Language::Python)).unwrap();
    for view in [&full, &minimal, &repair] {
        let checking = &view["behavioral_checking"];
        assert_eq!(checking["status"], "partial");
        assert_eq!(checking["checked"], 1);
        assert_eq!(checking["reached_only"], 1);
        assert_eq!(checking["skipped"], 1);
        assert_eq!(checking["blocked"], 1);
        assert_eq!(checking["no_inputs_reached"], 1);
        let affected = checking["affected_surfaces"].as_array().unwrap();
        assert_eq!(affected.len(), 3);
        assert!(affected
            .iter()
            .all(|surface| surface["function"] != "convert"));
        let method = affected
            .iter()
            .find(|surface| surface["function"] == "encode")
            .unwrap();
        assert_eq!(method["status"], "skipped_method");
        assert_eq!(method["recommended_action"], "add_constructor_recipe");
        assert_eq!(method["line"], 9);
        assert!(method["reason"].as_str().is_some());
    }
    let functions = minimal["stages"][0]["detail"]["functions"]
        .as_array()
        .unwrap();
    assert_eq!(functions.len(), 4);
    assert_eq!(minimal["summary"]["coverage"], full["summary"]["coverage"]);
    assert_eq!(repair["coverage"], full["summary"]["coverage"]);
}

#[test]
fn green_test_stage_does_not_grant_unsupported_methods_checking_credit() {
    let report = report(
        json!([
            {"function": "Converter.encode", "line": 7, "status": "skipped_method", "required": false},
            {"function": "Converter.decode", "line": 10, "status": "skipped_method", "required": false}
        ]),
        json!({
            "required": 0, "behaviorally_checked": 0, "reached_only": 0,
            "skipped": 2, "blocked": 0, "no_inputs_reached": 0
        }),
        true,
    );
    let view = report_json_value(&report, ReportLevel::Minimal);
    let repair = serde_json::to_value(repair_summary(&report, &Language::Python)).unwrap();
    let checking = &view["behavioral_checking"];
    assert_eq!(checking["status"], "zero");
    assert_eq!(checking["reason"], "no_behavioral_checks");
    assert_eq!(checking["checked"], 0);
    assert_eq!(checking["skipped"], 2);
    assert_eq!(checking["recommended_action"], "add_constructor_recipe");
    assert_eq!(repair["behavioral_checking"], *checking);
    assert_eq!(repair["recommended_action"], "add_constructor_recipe");
    let human = report_human_summary(&report);
    assert!(human
        .lines()
        .next()
        .unwrap()
        .contains(checking["message"].as_str().unwrap()));
    for surface in checking["affected_surfaces"].as_array().unwrap() {
        let position = human.find(surface["function"].as_str().unwrap()).unwrap();
        let stage_position = human.find("coverage").unwrap();
        assert!(position < stage_position);
    }
    // The presentation must not rewrite an authoritative run's verdict policy.
    let (verdict, _) = final_verdict(
        &report.stages,
        &report.summary.coverage,
        CoverageGate::ChangedExports,
        &VerificationEvidence {
            authoritative_test_completed: true,
            ..Default::default()
        },
    );
    assert_eq!(verdict, VerificationVerdict::Pass);
}

#[test]
fn cli_zero_callable_checking_abstains_with_actionable_repair_and_human_views() {
    let project = tempfile::tempdir().unwrap();
    let source = project.path().join("converter.py");
    fs::write(&source, "class Converter:\n    def __init__(self, collaborator):\n        self.collaborator = collaborator\n\n    def encode(self, value: int) -> str:\n        return self.collaborator.encode(value)\n").unwrap();
    let mut assessment = None;
    for format in ["json", "repair-json", "human"] {
        let output = Command::new(env!("CARGO_BIN_EXE_court-jester"))
            .current_dir(project.path())
            .args([
                "verify",
                "--file",
                source.to_str().unwrap(),
                "--language",
                "python",
                "--project-dir",
                project.path().to_str().unwrap(),
                "--summary",
                format,
                "--report-level",
                "minimal",
                "--timeout-seconds",
                "3",
            ])
            .output()
            .unwrap();
        assert_eq!(
            output.status.code(),
            Some(3),
            "{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        if format == "human" {
            let human = String::from_utf8(output.stdout).unwrap();
            let checking: &Value = assessment.as_ref().unwrap();
            assert!(human
                .lines()
                .next()
                .unwrap()
                .contains(checking["message"].as_str().unwrap()));
            for surface in checking["affected_surfaces"].as_array().unwrap() {
                assert!(human.contains(surface["function"].as_str().unwrap()));
            }
        } else {
            let view: Value = serde_json::from_slice(&output.stdout).unwrap();
            assert_eq!(view["verdict"], "inconclusive");
            assert_eq!(view["behavioral_checking"]["checked"], 0);
            assert_eq!(view["behavioral_checking"]["status"], "zero");
            assert!(view["behavioral_checking"]["skipped"].as_u64().unwrap() > 0);
            assert!(!view["behavioral_checking"]["affected_surfaces"]
                .as_array()
                .unwrap()
                .is_empty());
            assert_ne!(view["behavioral_checking"]["recommended_action"], "none");
            if format == "repair-json" {
                assert_eq!(
                    view["recommended_action"],
                    view["behavioral_checking"]["recommended_action"]
                );
                assert_eq!(assessment.as_ref().unwrap(), &view["behavioral_checking"]);
            } else {
                assessment = Some(view["behavioral_checking"].clone());
            }
        }
    }
}

#[test]
fn contract_without_any_invocations_cannot_be_rescued_by_a_green_test_stage() {
    let mut report = report(
        json!([]),
        json!({
            "required": 0, "behaviorally_checked": 0, "reached_only": 0,
            "skipped": 0, "blocked": 0, "no_inputs_reached": 0
        }),
        true,
    );
    report.stages.push(
        serde_json::from_value(json!({
            "name": "contract", "status": "passed", "duration_ms": 0,
            "detail": {"valid_invocations": 0, "evaluated_oracles": 0,
                "engine": "deterministic", "replay": {"contract": "reviewed.json"}}
        }))
        .unwrap(),
    );
    let (verdict, _) = final_verdict(
        &report.stages,
        &report.summary.coverage,
        CoverageGate::ChangedExports,
        &VerificationEvidence {
            authoritative_test_completed: true,
            ..Default::default()
        },
    );
    assert_eq!(verdict, VerificationVerdict::Inconclusive);
    let view = report_json_value(&report, ReportLevel::Minimal);
    let contract = view["stages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|stage| stage["name"] == "contract")
        .unwrap();
    assert_eq!(contract["detail"]["engine"], "deterministic");
    assert_eq!(contract["detail"]["replay"]["contract"], "reviewed.json");
}
