use court_jester::tools::verify::{
    load_persisted_report, repair_summary, replay_report, report_human_summary, report_json_value,
    verify, VerifyOptions,
};
use court_jester::types::*;
use serde_json::json;
use std::fs;
use std::path::Path;
use std::process::Command;

fn default_opts() -> VerifyOptions<'static> {
    VerifyOptions {
        test_code: None,
        test_source_file: None,
        test_runner: TestRunner::Auto,
        tests_only: false,
        test_quality_max_mutants: None,
        complexity_threshold: None,
        complexity_metric: ComplexityMetric::Cyclomatic,
        project_dir: None,
        lint_config_path: None,
        lint_virtual_file_path: None,
        diff: None,
        suppressions: None,
        suppression_source: None,
        auto_seed: false,
        source_file: None,
        base_code: None,
        base_source_file: None,
        base_project_dir: None,
        output_dir: None,
        report_level: ReportLevel::Full,
        execute_gate: ExecuteGate::All,
        coverage_gate: CoverageGate::ChangedExports,
        inferred_oracle_gate: InferredOracleGate::Advisory,
        runtime_profile: RuntimeProfile::LocalTrusted,
        memory_mb: 512,
        network: NetworkPolicy::Deny,
        harness_args: vec![],
        python_docker_image: DEFAULT_PYTHON_DOCKER_IMAGE,
        typescript_docker_image: DEFAULT_TYPESCRIPT_DOCKER_IMAGE,
    }
}

fn synthetic_finding(
    id: &str,
    function: &str,
    message: &str,
    arg_expr: &str,
) -> VerificationFinding {
    let arg = ReproValue {
        expression: arg_expr.to_string(),
        json_value: serde_json::from_str(arg_expr).ok(),
    };
    let case = ReproCase {
        arguments: vec![arg.clone()],
        input_text: Some(arg_expr.to_string()),
    };
    VerificationFinding {
        occurrences: 1,
        sample_inputs: vec![case.clone()],
        id: id.to_string(),
        severity: FindingSeverity::Crash,
        confidence: FindingConfidence::High,
        category: FindingCategory::Exception,
        location: FindingLocation {
            source_file: "currency.py".to_string(),
            function: function.to_string(),
            line: 1,
            invocation_path: InvocationPath::Direct,
        },
        oracle: OracleInfo {
            id: format!("runtime:{function}"),
            kind: OracleKind::RuntimeContract,
            provenance: OracleProvenance::LanguageRuntime,
            confidence: FindingConfidence::High,
            expected: None,
            actual: Some(message.to_string()),
        },
        input_classification: InputClassification::Valid,
        repro: StructuredRepro {
            kind: ReproKind::FunctionCall,
            function: Some(function.to_string()),
            arguments: vec![arg],
            input_text: Some(arg_expr.to_string()),
            case_label: None,
            snippet: format!("{function}({arg_expr})"),
            command: None,
            expectation: ReplayExpectation {
                severity: FindingSeverity::Crash,
                oracle_kind: OracleKind::RuntimeContract,
                category: FindingCategory::Exception,
            },
            differential: None,
            native_replay: None,
        },
        minimization: MinimizationInfo {
            status: MinimizationStatus::NotNeeded,
            attempts: 0,
            original: case,
            minimized: None,
        },
        launch_context: None,
        error_type: Some("ValueError".to_string()),
        message: message.to_string(),
        classification: None,
        suggestion: None,
        suppressed: false,
    }
}

#[tokio::test]
async fn human_summary_uses_schema_v3_function_names_counts_and_strips_internal_events() {
    let code = r#"from typing import Literal

def first_char(value: Literal["", "ok"]) -> str:
    return value[0]
"#;
    let report = verify(code, &Language::Python, default_opts()).await;
    assert_eq!(report.verdict, VerificationVerdict::Fail);

    let human = report_human_summary(&report);
    assert!(
        human.contains("Top Execute Findings:"),
        "expected Top Execute Findings section:\n{human}"
    );
    assert!(
        human.contains("1. first_char [crash]"),
        "schema-v3 location.function must be displayed, not <unknown>:\n{human}"
    );
    assert!(
        !human.contains("<unknown>"),
        "human summary must not print <unknown> for named execute findings:\n{human}"
    );
    assert!(
        human.contains("crash=1, property=0"),
        "execute stage summary must reflect schema-v3 findings_summary.by_severity:\n{human}"
    );
    assert!(
        !human.contains("target_entered"),
        "internal target_entered event JSON must never leak into human summary:\n{human}"
    );
    assert!(
        !human.contains("__COURT_JESTER_EVENT_JSON__"),
        "internal harness event sentinel must never leak into human summary:\n{human}"
    );

    // Also verify repro.function fallback and stripping of legacy stage messages with raw events.
    let mut synthetic = report.clone();
    if let Some(execute) = synthetic
        .stages
        .iter_mut()
        .find(|stage| stage.name == "execute")
    {
        execute.message = Some(
            "{\"event\": \"target_entered\", \"surface_id\": \"first_char:3\"}\n\
             __COURT_JESTER_EVENT_JSON__{\"protocol_version\":2}\n\
             real diagnostic line"
                .into(),
        );
        if let Some(findings) = execute
            .detail
            .as_mut()
            .and_then(|detail| detail.get_mut("findings"))
            .and_then(serde_json::Value::as_array_mut)
        {
            findings[0]["location"]["function"] = json!("");
            findings[0]["repro"]["function"] = json!("repro_fallback_fn");
        }
    }
    let synthetic_human = report_human_summary(&synthetic);
    assert!(
        synthetic_human.contains("1. repro_fallback_fn [crash]"),
        "must fall back to repro.function when location.function is absent:\n{synthetic_human}"
    );
    assert!(
        synthetic_human.contains("real diagnostic line"),
        "must preserve real diagnostic text after stripping internal events:\n{synthetic_human}"
    );
    assert!(
        !synthetic_human.contains("target_entered")
            && !synthetic_human.contains("__COURT_JESTER_EVENT_JSON__"),
        "raw internal protocol lines must be stripped from stage messages:\n{synthetic_human}"
    );
}

#[tokio::test]
async fn every_inconclusive_verdict_carries_typed_blocking_diagnostic_and_guidance() {
    // 1. Coverage gap: one required exported function is unchecked (opaque type),
    // another required function passes cleanly.
    let coverage_gap_code = r#"
from typing import Protocol

class Client(Protocol):
    def send(self, payload: str) -> None: ...

def double(value: int) -> int:
    return value * 2

def dispatch(client: Client, payload: str) -> None:
    client.send(payload)
"#;
    let gap_report = verify(coverage_gap_code, &Language::Python, default_opts()).await;
    assert_eq!(gap_report.verdict, VerificationVerdict::Inconclusive);
    assert!(
        gap_report
            .diagnostics
            .iter()
            .any(|diagnostic| diagnostic.impact == DiagnosticImpact::Blocking
                && diagnostic.message.contains("dispatch")),
        "coverage gap inconclusive must name unchecked surface in blocking diagnostic: {:#?}",
        gap_report.diagnostics
    );
    let coverage_stage = gap_report
        .stages
        .iter()
        .find(|stage| stage.name == "coverage")
        .expect("coverage stage");
    assert_eq!(
        coverage_stage.status,
        StageStatus::Inconclusive,
        "coverage stage must not display PASS when coverage gate causes inconclusive"
    );
    let human = report_human_summary(&gap_report);
    assert!(human.contains("Diagnostics:"), "{human}");
    assert!(human.contains("dispatch"), "{human}");

    // 2. Zero behavioral evidence: class methods only (no fuzzable direct targets).
    let methods_only = r#"
class Converter:
    def __init__(self, collaborator):
        self.collaborator = collaborator

    def encode(self, value: int) -> str:
        return str(value)
"#;
    let zero_report = verify(methods_only, &Language::Python, default_opts()).await;
    assert_eq!(zero_report.verdict, VerificationVerdict::Inconclusive);
    assert!(
        zero_report
            .diagnostics
            .iter()
            .any(|diagnostic| diagnostic.impact == DiagnosticImpact::Blocking
                && !diagnostic.message.trim().is_empty()),
        "zero-behavioral-evidence inconclusive must carry blocking diagnostic: {:#?}",
        zero_report.diagnostics
    );
    let repair = repair_summary(&zero_report, &Language::Python);
    assert_eq!(repair.recommended_action, "add_constructor_recipe");
    assert!(!repair.diagnostics.is_empty());

    // 3. No analyzed functions at all.
    let no_funcs = "VALUE = 42\n";
    let empty_report = verify(no_funcs, &Language::Python, default_opts()).await;
    assert_eq!(empty_report.verdict, VerificationVerdict::Inconclusive);
    assert!(
        empty_report
            .diagnostics
            .iter()
            .any(|diagnostic| diagnostic.impact == DiagnosticImpact::Blocking),
        "no-function inconclusive must carry blocking diagnostic: {:#?}",
        empty_report.diagnostics
    );
}

#[tokio::test]
async fn argument_interpolated_repeated_findings_coalesce_without_merging_distinct_defects() {
    let code = r#"from typing import Literal

def parse_currency(code: Literal["AAA", "BBB", "CCC", "DDD", "NEG"]) -> int:
    if code == "NEG":
        raise ValueError("negative amount not allowed")
    raise ValueError(f"Unsupported currency code: {code!r}")
"#;
    let report = verify(code, &Language::Python, default_opts()).await;
    assert_eq!(report.verdict, VerificationVerdict::Fail);
    let execute = report
        .stages
        .iter()
        .find(|stage| stage.name == "execute")
        .and_then(|stage| stage.detail.as_ref())
        .expect("execute detail");
    let findings = execute["findings"].as_array().expect("findings");
    assert_eq!(
        findings.len(),
        2,
        "4 identical input-interpolated errors must coalesce into 1 while distinct defect stays separate: {findings:#?}"
    );
    let unsupported = findings
        .iter()
        .find(|finding| {
            finding["message"]
                .as_str()
                .is_some_and(|message| message.contains("Unsupported currency code:"))
        })
        .expect("coalesced unsupported currency finding");
    assert!(
        unsupported["occurrences"].as_u64().unwrap_or(0) >= 4,
        "expected >= 4 coalesced occurrences: {unsupported:#?}"
    );
    assert!(
        unsupported["sample_inputs"]
            .as_array()
            .is_some_and(|samples| !samples.is_empty() && samples.len() <= 3),
        "sample_inputs must be bounded to <= 3: {unsupported:#?}"
    );
    assert!(
        findings
            .iter()
            .any(|finding| finding["message"] == "negative amount not allowed"),
        "distinct error message in same function must not be merged: {findings:#?}"
    );
}

#[tokio::test]
async fn multibyte_utf8_arguments_adjacent_in_error_messages_do_not_panic_coalescing() {
    let code = r#"from typing import Literal

def reject_unicode(token: Literal["\u00a0", "\u200f", "\uffff", "é"]) -> str:
    raise ValueError(f"foo{token}bar and '{token}' failed")
"#;
    let report = verify(code, &Language::Python, default_opts()).await;
    assert_eq!(report.verdict, VerificationVerdict::Fail);
    let execute = report
        .stages
        .iter()
        .find(|stage| stage.name == "execute")
        .and_then(|stage| stage.detail.as_ref())
        .expect("execute detail");
    let findings = execute["findings"].as_array().expect("findings");
    assert!(
        !findings.is_empty(),
        "expected findings without UTF-8 slicing panic: {execute:#?}"
    );
    let minimal = report_json_value(&report, ReportLevel::Minimal);
    assert!(minimal["stages"].is_array());
    let repair = repair_summary(&report, &Language::Python);
    assert!(!repair.findings.is_empty());
}

#[test]
fn minimal_and_repair_reports_bound_findings_diagnostics_and_drop_raw_blobs() {
    let mut findings = Vec::new();
    // 40 distinct functions + 20 repeated input-interpolated duplicates for one function.
    for index in 0..40 {
        findings.push(synthetic_finding(
            &format!("execute:fn_{index}:1"),
            &format!("fn_{index}"),
            &format!("distinct error {index}"),
            "1",
        ));
    }
    for dup in 0..20 {
        findings.push(synthetic_finding(
            &format!("execute:dup:{dup}"),
            "dup_fn",
            &format!("Unsupported code: \"CODE_{dup}\""),
            &format!("\"CODE_{dup}\""),
        ));
    }
    let lint_diagnostics: Vec<_> = (0..80)
        .map(|line| {
            json!({
                "rule": "E501",
                "message": format!("line {line} too long"),
                "line": line + 1,
                "column": 1,
                "severity": "warning",
            })
        })
        .collect();
    let report = VerificationReport {
        schema_version: REPORT_SCHEMA_VERSION,
        tool: ToolProvenance::default(),
        candidate: CandidateProvenance {
            content_sha256: "a".repeat(64),
            source_file: Some("currency.py".into()),
            source_bytes: Some(128),
            git_commit: None,
            git_dirty: None,
        },
        stages: vec![
            VerificationStage {
                name: "execute".into(),
                status: StageStatus::Failed,
                duration_ms: 10,
                detail: Some(json!({
                    "execution": {
                        "stdout": "x".repeat(200_000),
                        "stderr": "{\"event\":\"target_entered\",\"surface_id\":\"fn_0:1\"}\n".repeat(500),
                    },
                    "findings": findings,
                    "suppressed_findings": [],
                    "findings_summary": {
                        "total": 60,
                        "occurrences": 60,
                        "gating": 60,
                        "advisory": 0,
                        "suppressed": 0
                    },
                    "valid_invocations": 60,
                    "evaluated_oracles": 60,
                    "no_inputs_reached": 0,
                })),
                message: Some(
                    "{\"event\":\"target_entered\",\"surface_id\":\"fn_0:1\"}\nreal failure".into(),
                ),
            },
            VerificationStage {
                name: "lint".into(),
                status: StageStatus::Advisory,
                duration_ms: 2,
                detail: Some(json!({
                    "diagnostics": lint_diagnostics,
                    "runner_diagnostics": [],
                    "runner_failed": false,
                    "unavailable": false,
                })),
                message: None,
            },
        ],
        verdict: VerificationVerdict::Fail,
        strength: VerificationStrength::PropertyChecked,
        summary: ReportSummary {
            functions_analyzed: 41,
            functions_fuzzed: 41,
            functions_skipped: 0,
            functions_blocked_module_load: 0,
            fuzz_pass: 0,
            fuzz_no_inputs_reached: 0,
            findings: FindingsSummary {
                total: 41,
                occurrences: 60,
                gating: 41,
                advisory: 0,
                suppressed: 0,
                ..Default::default()
            },
            suppressed_complexity_violations: 0,
            suppressed_portability_warnings: 0,
            lint_issues: 80,
            lint_runner_failures: 0,
            complexity_violations: 0,
            coverage: CoverageSummary::default(),
            diagnostics: DiagnosticsSummary::default(),
        },
        diagnostics: vec![],
        diagnostics_summary: None,
        report_path: None,
    };

    let minimal = report_json_value(&report, ReportLevel::Minimal);
    assert_eq!(minimal["tool"]["version"], env!("CARGO_PKG_VERSION"));
    let min_exec = minimal["stages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|stage| stage["name"] == "execute")
        .unwrap();
    assert!(min_exec["detail"].get("execution").is_none());
    assert_eq!(min_exec["detail"]["findings"].as_array().unwrap().len(), 16);
    assert_eq!(min_exec["detail"]["findings_omitted"]["active"], 25);
    assert_eq!(min_exec["detail"]["truncated"], true);
    assert_eq!(min_exec["message"], "real failure");

    let min_lint = minimal["stages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|stage| stage["name"] == "lint")
        .unwrap();
    assert_eq!(
        min_lint["detail"]["diagnostics"].as_array().unwrap().len(),
        64
    );
    assert_eq!(min_lint["detail"]["diagnostics_omitted"], 16);
    assert_eq!(min_lint["detail"]["truncated"], true);

    let repair = repair_summary(&report, &Language::Python);
    assert_eq!(repair.tool.version, env!("CARGO_PKG_VERSION"));
    assert_eq!(repair.findings.len(), 32);
    assert_eq!(repair.findings_omitted, 9);
}

fn git(root: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .current_dir(root)
        .args(args)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "git {:?} failed: {}",
        args,
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap().trim().to_string()
}

#[tokio::test]
async fn persisted_minimal_full_repair_and_replay_reports_carry_provenance() {
    let repo = tempfile::tempdir().unwrap();
    let output_dir = tempfile::tempdir().unwrap();
    let root = repo.path();
    git(root, &["init", "--quiet"]);
    git(root, &["config", "user.name", "Tests"]);
    git(root, &["config", "user.email", "tests@example.com"]);

    let source = root.join("target.py");
    let code = "from typing import Literal\ndef first(value: Literal['', 'a']) -> str:\n    return value[0]\n";
    fs::write(&source, code).unwrap();
    git(root, &["add", "target.py"]);
    git(root, &["commit", "--quiet", "-m", "initial"]);
    let head = git(root, &["rev-parse", "HEAD"]);

    let mut opts = default_opts();
    opts.project_dir = root.to_str();
    opts.source_file = source.to_str();
    opts.output_dir = output_dir.path().to_str();
    opts.report_level = ReportLevel::Minimal;
    let clean_report = verify(code, &Language::Python, opts).await;
    assert_eq!(clean_report.tool.name, "court-jester");
    assert_eq!(clean_report.tool.version, env!("CARGO_PKG_VERSION"));
    assert_eq!(clean_report.candidate.source_bytes, Some(code.len()));
    assert_eq!(
        clean_report.candidate.git_commit.as_deref(),
        Some(head.as_str())
    );
    assert_eq!(clean_report.candidate.git_dirty, Some(false));

    let full = report_json_value(&clean_report, ReportLevel::Full);
    let minimal = report_json_value(&clean_report, ReportLevel::Minimal);
    let repair = serde_json::to_value(repair_summary(&clean_report, &Language::Python)).unwrap();
    let report_path = clean_report
        .report_path
        .as_deref()
        .expect("persisted report");
    let persisted: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(report_path).unwrap()).unwrap();
    for view in [&full, &minimal, &repair, &persisted] {
        assert_eq!(view["tool"]["name"], "court-jester");
        assert_eq!(view["tool"]["version"], env!("CARGO_PKG_VERSION"));
        assert_eq!(
            view["candidate"]["content_sha256"].as_str().map(str::len),
            Some(64)
        );
        assert_eq!(view["candidate"]["source_bytes"], code.len());
        assert_eq!(view["candidate"]["git_commit"], head);
        assert_eq!(view["candidate"]["git_dirty"], false);
    }

    let finding_id = persisted["stages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|stage| stage["name"] == "execute")
        .unwrap()["detail"]["findings"][0]["id"]
        .as_str()
        .unwrap()
        .to_string();
    let replay = replay_report(
        report_path,
        &finding_id,
        None,
        RuntimeProfile::LocalTrusted,
        DEFAULT_PYTHON_DOCKER_IMAGE,
        DEFAULT_TYPESCRIPT_DOCKER_IMAGE,
    )
    .await
    .unwrap();
    assert_eq!(replay.outcome, ReplayOutcome::Reproduced);
    assert_eq!(replay.tool.version, env!("CARGO_PKG_VERSION"));

    // Modify file without committing -> git_dirty flips to true and content_sha256 changes.
    let dirty_code = format!("{code}# dirty working tree edit\n");
    fs::write(&source, &dirty_code).unwrap();
    let mut dirty_opts = default_opts();
    dirty_opts.project_dir = root.to_str();
    dirty_opts.source_file = source.to_str();
    let dirty_report = verify(&dirty_code, &Language::Python, dirty_opts).await;
    assert_eq!(dirty_report.candidate.git_dirty, Some(true));
    assert_ne!(
        dirty_report.candidate.content_sha256,
        clean_report.candidate.content_sha256
    );
}

#[tokio::test]
async fn python_replay_bootstrap_preserves_module_spec_and_main_identity() {
    let project = tempfile::tempdir().unwrap();
    let output_dir = tempfile::tempdir().unwrap();
    let pkg = project.path().join("bandit");
    fs::create_dir_all(&pkg).unwrap();
    fs::write(pkg.join("__init__.py"), "from . import features\n").unwrap();
    let source = pkg.join("features.py");
    let code = r#"from typing import Literal
import sys

def inspect(value: Literal["", "ok"]) -> str:
    assert __spec__ is not None, "__spec__ must not be None"
    assert sys.modules[__name__].__spec__ is not None, "module __spec__ must not be None"
    return value[0]
"#;
    fs::write(&source, code).unwrap();

    let mut opts = default_opts();
    opts.project_dir = project.path().to_str();
    opts.source_file = source.to_str();
    opts.output_dir = output_dir.path().to_str();
    opts.report_level = ReportLevel::Minimal;
    let report = verify(code, &Language::Python, opts).await;
    assert_eq!(
        report.verdict,
        VerificationVerdict::Fail,
        "expected IndexError finding, not __spec__ error:\n{}",
        report_human_summary(&report)
    );
    let report_path = report.report_path.as_deref().expect("persisted report");
    let persisted = load_persisted_report(report_path).unwrap();
    let finding = persisted
        .stages
        .iter()
        .find(|stage| stage.name == "execute")
        .and_then(|stage| stage.detail.as_ref())
        .and_then(|detail| detail["findings"].as_array())
        .and_then(|findings| findings.first())
        .expect("persisted finding");
    assert_eq!(finding["error_type"], "IndexError", "{finding:#?}");
    let finding_id = finding["id"].as_str().unwrap();

    let replay = replay_report(
        report_path,
        finding_id,
        None,
        RuntimeProfile::LocalTrusted,
        DEFAULT_PYTHON_DOCKER_IMAGE,
        DEFAULT_TYPESCRIPT_DOCKER_IMAGE,
    )
    .await
    .unwrap();
    assert_eq!(
        replay.outcome,
        ReplayOutcome::Reproduced,
        "package-module replay must preserve __spec__ and reproduce cleanly: {replay:#?}"
    );
    assert!(
        !replay.execution.stderr.contains("__spec__ is None"),
        "stderr must not contain runpy __spec__ error: {}",
        replay.execution.stderr
    );
}

#[tokio::test]
async fn python_package_relative_imports_verify_and_replay_end_to_end() {
    let project = tempfile::tempdir().unwrap();
    let output_dir = tempfile::tempdir().unwrap();
    let pkg = project.path().join("bandit");
    let sub = pkg.join("sub");
    fs::create_dir_all(&sub).unwrap();
    fs::write(
        pkg.join("__init__.py"),
        "from .features import pick_first\n",
    )
    .unwrap();
    fs::write(pkg.join("helper.py"), "PREFIX = \"v:\"\n").unwrap();
    let features = pkg.join("features.py");
    let buggy = r#"from typing import Literal
from .helper import PREFIX

def pick_first(text: Literal["", "ok"]) -> str:
    assert __spec__ is not None
    return PREFIX + text[0]
"#;
    fs::write(&features, buggy).unwrap();

    fs::write(sub.join("__init__.py"), "from .leaf import pick_nested\n").unwrap();
    let leaf = sub.join("leaf.py");
    let buggy_nested = r#"from typing import Literal
from ..helper import PREFIX

def pick_nested(text: Literal["", "ok"]) -> str:
    assert __spec__ is not None
    return PREFIX + text[0]
"#;
    fs::write(&leaf, buggy_nested).unwrap();

    for (target_path, source_code, fixed_code, fn_name) in [
        (
            &features,
            buggy,
            "from typing import Literal\nfrom .helper import PREFIX\n\ndef pick_first(text: Literal[\"\", \"ok\"]) -> str:\n    assert __spec__ is not None\n    return PREFIX + (text[0] if text else \"\")\n",
            "pick_first",
        ),
        (
            &leaf,
            buggy_nested,
            "from typing import Literal\nfrom ..helper import PREFIX\n\ndef pick_nested(text: Literal[\"\", \"ok\"]) -> str:\n    assert __spec__ is not None\n    return PREFIX + (text[0] if text else \"\")\n",
            "pick_nested",
        ),
    ] {
        let mut opts = default_opts();
        opts.project_dir = project.path().to_str();
        opts.source_file = target_path.to_str();
        opts.output_dir = output_dir.path().to_str();
        opts.report_level = ReportLevel::Minimal;
        let report = verify(source_code, &Language::Python, opts).await;
        assert_eq!(
            report.verdict,
            VerificationVerdict::Fail,
            "{fn_name}: expected IndexError finding (not relative-import ImportError):\n{}",
            report_human_summary(&report)
        );
        let report_path = report.report_path.as_deref().expect("persisted report");
        let persisted = load_persisted_report(report_path).unwrap();
        let finding = persisted
            .stages
            .iter()
            .find(|stage| stage.name == "execute")
            .and_then(|stage| stage.detail.as_ref())
            .and_then(|detail| detail["findings"].as_array())
            .and_then(|findings| findings.first())
            .expect("persisted finding");
        assert_eq!(finding["location"]["function"], fn_name, "{finding:#?}");
        assert_eq!(finding["error_type"], "IndexError", "{finding:#?}");
        let finding_id = finding["id"].as_str().unwrap();

        let reproduced = replay_report(
            report_path,
            finding_id,
            None,
            RuntimeProfile::LocalTrusted,
            DEFAULT_PYTHON_DOCKER_IMAGE,
            DEFAULT_TYPESCRIPT_DOCKER_IMAGE,
        )
        .await
        .unwrap();
        assert_eq!(
            reproduced.outcome,
            ReplayOutcome::Reproduced,
            "{fn_name}: replay without --dependency-project-dir must reproduce relative-import package bug: {reproduced:#?}"
        );

        fs::write(target_path, fixed_code).unwrap();
        let resolved = replay_report(
            report_path,
            finding_id,
            None,
            RuntimeProfile::LocalTrusted,
            DEFAULT_PYTHON_DOCKER_IMAGE,
            DEFAULT_TYPESCRIPT_DOCKER_IMAGE,
        )
        .await
        .unwrap();
        assert_eq!(
            resolved.outcome,
            ReplayOutcome::NotReproduced,
            "{fn_name}: replay after fix must report NotReproduced: {resolved:#?}"
        );
        assert_eq!(resolved.check_passed, Some(true), "{resolved:#?}");
    }

    assert!(!pkg.join("_court_jester_generated_verify.py").exists());
    assert!(!pkg.join("_court_jester_generated_entry.py").exists());
    assert!(!sub.join("_court_jester_generated_verify.py").exists());
    assert!(!sub.join("_court_jester_generated_entry.py").exists());
}
