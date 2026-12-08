//! Verification pipeline facade, shared options/timeouts, and public re-exports.

use std::path::Path;

use crate::types::*;

mod authoritative;
mod contract;
mod corpus;
mod decisions;
mod differential;
mod execute_stage;
mod instrumentation;
mod native_fuzz;
mod native_minimization;
mod pipeline;
mod plateau;
mod project_adapters;
mod provenance;
mod regression;
mod replay;
mod report_text;
mod reporting;
mod seeds;
mod test_quality_stage;

pub use authoritative::{probe_authoritative_entrypoint, EntrypointProbeOptions};
pub use decisions::{final_verdict, stage_diagnostics};
pub use execute_stage::{parse_findings, repair_summary};
pub use project_adapters::validate_suppressions;
pub use regression::{
    prepare_regression_export, prepare_regression_export_with_candidate, write_regression_export,
    RegressionExportPlan,
};
pub use replay::{
    load_persisted_report, replay_launch_context, replay_report,
    replay_report_with_candidate_options, replay_report_with_options,
};
pub use reporting::{
    behavioral_checking_summary, report_human_summary, report_json_value, test_quality_summary,
    TestQualitySummary,
};
pub use test_quality_stage::test_quality_candidate_count;

// Internal re-exports shared across sibling verify submodules.
use differential::{
    compatible_surface, differential_binding_failure, differential_case_from_arguments,
    differential_probe, differential_snapshot, generated_target_source,
};
use execute_stage::{
    coalesce_equivalent_findings, execute_generated_harness, findings_from_stages,
    findings_summary, repair_priority,
};
use instrumentation::err_execution_result;
use native_fuzz::planned_closed_input_classification;
use project_adapters::{coverage_counts, coverage_entry_for_verify};
use provenance::{stable_digest, tree_digest};

pub struct VerifyOptions<'a> {
    pub test_code: Option<&'a str>,
    pub test_source_file: Option<&'a str>,
    pub test_runner: TestRunner,
    pub tests_only: bool,
    pub test_quality_max_mutants: Option<usize>,
    pub complexity_threshold: Option<usize>,
    pub complexity_metric: ComplexityMetric,
    pub project_dir: Option<&'a str>,
    pub lint_config_path: Option<&'a str>,
    pub lint_virtual_file_path: Option<&'a str>,
    pub diff: Option<&'a str>,
    pub suppressions: Option<&'a str>,
    pub suppression_source: Option<&'a str>,
    pub auto_seed: bool,
    pub source_file: Option<&'a str>,
    pub base_code: Option<&'a str>,
    pub base_source_file: Option<&'a str>,
    pub base_project_dir: Option<&'a str>,
    pub output_dir: Option<&'a str>,
    pub report_level: ReportLevel,
    pub execute_gate: ExecuteGate,
    pub coverage_gate: CoverageGate,
    pub inferred_oracle_gate: InferredOracleGate,
    pub runtime_profile: RuntimeProfile,
    pub memory_mb: u64,
    pub network: NetworkPolicy,
    pub harness_args: Vec<HarnessArg>,
    pub python_docker_image: &'a str,
    pub typescript_docker_image: &'a str,
}

pub(super) fn generated_harness_filename(role: &str, mode: SourceMode) -> String {
    match mode {
        SourceMode::Python => format!("_court_jester_generated_{role}.py"),
        SourceMode::TypeScript => {
            let slug = role.replace('_', "-");
            format!(".court-jester-generated-{slug}.ts")
        }
        SourceMode::Tsx => {
            let slug = role.replace('_', "-");
            format!(".court-jester-generated-{slug}.tsx")
        }
    }
}

fn sandbox_options<'a>(
    opts: &'a VerifyOptions<'a>,
    language: &Language,
    timeout_seconds: f64,
    memory_mb: u64,
    project_dir: Option<&'a str>,
    source_file: Option<&'a str>,
) -> SandboxOptions<'a> {
    let docker_image = if opts.runtime_profile == RuntimeProfile::Isolated {
        Some(match language {
            Language::Python => opts.python_docker_image,
            Language::TypeScript => opts.typescript_docker_image,
        })
    } else {
        None
    };
    SandboxOptions {
        timeout_seconds,
        memory_mb,
        runtime_profile: opts.runtime_profile,
        network_policy: opts.network,
        harness_args: opts.harness_args.as_slice(),
        docker_image,
        project_dir,
        source_file,
        instrumentation_target: None,
        instrumented_source: None,
    }
}

/// Default execute-stage timeout for synthesized Python fuzz harnesses (seconds).
/// Overridable via `COURT_JESTER_VERIFY_PYTHON_TIMEOUT_SECONDS`.
const DEFAULT_PYTHON_EXEC_TIMEOUT: f64 = 10.0;

/// Default execute-stage timeout for synthesized TypeScript fuzz harnesses (seconds).
/// TypeScript is slower to boot (Node transform/loader startup plus transpile),
/// so it gets a longer default. Overridable via
/// `COURT_JESTER_VERIFY_TYPESCRIPT_TIMEOUT_SECONDS`.
const DEFAULT_TYPESCRIPT_EXEC_TIMEOUT: f64 = 25.0;

/// Default test-stage timeout (seconds). Overridable via
/// `COURT_JESTER_VERIFY_TEST_TIMEOUT_SECONDS`.
const DEFAULT_TEST_TIMEOUT: f64 = 30.0;

fn env_timeout(key: &str, default: f64) -> f64 {
    std::env::var(key)
        .ok()
        .and_then(|v| v.parse::<f64>().ok())
        .filter(|v| v.is_finite() && *v > 0.0)
        .unwrap_or(default)
}

fn execute_timeout_for(language: &Language) -> f64 {
    match language {
        Language::Python => env_timeout(
            "COURT_JESTER_VERIFY_PYTHON_TIMEOUT_SECONDS",
            DEFAULT_PYTHON_EXEC_TIMEOUT,
        ),
        Language::TypeScript => env_timeout(
            "COURT_JESTER_VERIFY_TYPESCRIPT_TIMEOUT_SECONDS",
            DEFAULT_TYPESCRIPT_EXEC_TIMEOUT,
        ),
    }
}

fn test_timeout() -> f64 {
    env_timeout(
        "COURT_JESTER_VERIFY_TEST_TIMEOUT_SECONDS",
        DEFAULT_TEST_TIMEOUT,
    )
}

/// Effective ordinary verification timeouts after process environment overrides.
/// Native engines and specialized adapters may apply their own minimum budgets.
#[derive(Debug, serde::Serialize)]
pub struct VerificationTimeouts {
    pub python_seconds: f64,
    pub typescript_seconds: f64,
    pub test_seconds: f64,
}

pub fn verification_timeouts() -> VerificationTimeouts {
    VerificationTimeouts {
        python_seconds: execute_timeout_for(&Language::Python),
        typescript_seconds: execute_timeout_for(&Language::TypeScript),
        test_seconds: test_timeout(),
    }
}

fn resolve_verification_contexts(
    opts: &VerifyOptions<'_>,
    language: &Language,
) -> Result<VerificationContext, String> {
    let invocation_dir = std::env::current_dir()
        .map_err(|error| format!("cannot resolve invocation directory: {error}"))?;
    let candidate = ContextRequest {
        invocation_dir: &invocation_dir,
        explicit_project_dir: opts.project_dir.map(Path::new),
        target_file: opts.source_file.map(Path::new),
        test_file: opts.test_source_file.map(Path::new),
        language: *language,
        virtual_file_path: opts.lint_virtual_file_path.map(Path::new),
    };
    let base = (opts.base_code.is_some()
        || opts.base_source_file.is_some()
        || opts.base_project_dir.is_some())
    .then(|| ContextRequest {
        invocation_dir: &invocation_dir,
        explicit_project_dir: opts.base_project_dir.map(Path::new),
        target_file: opts.base_source_file.map(Path::new),
        test_file: None,
        language: *language,
        virtual_file_path: None,
    });
    crate::resolve_verification_context(candidate, base).map_err(|error| error.to_string())
}

/// Run the full verification pipeline: parse -> complexity -> lint -> synthesize+execute -> test.
pub async fn verify(
    code: &str,
    language: &Language,
    opts: VerifyOptions<'_>,
) -> VerificationReport {
    pipeline::verify_impl(code, language, opts, None).await
}

/// Verify using a reviewed contract as the behavioral execution strategy.
///
/// Parsing, lint, optional authoritative tests, coverage and verdict aggregation
/// retain the ordinary verification pipeline. Contract execution replaces
/// inferred generated execution; unchecked exported surfaces remain unchecked.
pub async fn verify_with_contract(
    code: &str,
    language: &Language,
    opts: VerifyOptions<'_>,
    contract_file: &str,
    contract_options: &crate::tools::contracts::ContractOptions,
) -> VerificationReport {
    pipeline::verify_impl(
        code,
        language,
        opts,
        Some((contract_file, contract_options)),
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::instrumentation::{
        authoritative_output_line, instrument_source_for_surfaces, parse_target_entered_events,
        parse_target_entered_lines,
    };
    use super::native_fuzz::{parse_native_findings, NATIVE_FINDING_MARKER};
    use super::*;
    use crate::tools::{analyze, domain};

    #[test]
    fn surface_event_transport_decoding_is_adapter_scoped() {
        let event = r#"{"event":"target_entered","surface_id":"eligible:1"}"#;
        let tap = format!("  # {event}");
        assert!(parse_target_entered_events(&tap).is_empty());
        for (language, runner, expected) in [
            (Language::TypeScript, TestRunner::Node, 1),
            (Language::TypeScript, TestRunner::Bun, 0),
            (Language::Python, TestRunner::Auto, 0),
        ] {
            let decoded = authoritative_output_line(&tap, &language, runner);
            assert_eq!(
                parse_target_entered_lines(std::iter::once(decoded)).len(),
                expected
            );
        }
        for line in [
            format!("ok 1 - {event}"),
            format!("log {event}"),
            "# {\"event\":\"target_entered\",\"surface_id\":42}".into(),
        ] {
            let decoded = authoritative_output_line(&line, &Language::TypeScript, TestRunner::Node);
            assert!(parse_target_entered_lines(std::iter::once(decoded)).is_empty());
        }
    }

    #[test]
    fn native_admission_requires_complete_matching_bound_values() {
        let analysis = analyze::analyze(
            "def inspect(*, value: bool):\n    return value\n",
            &Language::Python,
        );
        let plan = domain::build_verification_plan(
            &analysis.functions,
            &analysis.classes,
            &analysis.aliases,
            &Language::Python,
            &[],
            &[],
            &[],
        );
        let argument = ReproValue {
            expression: "False".into(),
            json_value: Some(serde_json::json!(false)),
        };
        assert_eq!(
            planned_closed_input_classification(
                "inspect",
                1,
                std::slice::from_ref(&argument),
                &plan
            ),
            InputClassification::Valid
        );
        assert_eq!(
            planned_closed_input_classification(
                "inspect",
                2,
                std::slice::from_ref(&argument),
                &plan
            ),
            InputClassification::Unknown
        );
        assert_eq!(
            planned_closed_input_classification("inspect", 1, &[], &plan),
            InputClassification::Unknown
        );
        assert_eq!(
            planned_closed_input_classification(
                "inspect",
                1,
                &[argument.clone(), argument.clone()],
                &plan
            ),
            InputClassification::Unknown
        );
        let absent = ReproValue {
            expression: "False".into(),
            json_value: None,
        };
        assert_eq!(
            planned_closed_input_classification("inspect", 1, &[absent], &plan),
            InputClassification::Unknown
        );
        let invalid = ReproValue {
            expression: "'false'".into(),
            json_value: Some(serde_json::json!("false")),
        };
        assert_eq!(
            planned_closed_input_classification("inspect", 1, &[invalid], &plan),
            InputClassification::Invalid
        );
    }

    #[test]
    fn native_protocol_requires_versioned_snapshots_before_accepting_replay() {
        let legacy = serde_json::json!({
            "function": "inspect", "line": 1, "arguments": [3], "input": "00",
            "error_type": "ValueError", "message": "failure",
            "replay_snippet": "unversioned replay must not run"
        });
        let parse = |record: &serde_json::Value| {
            parse_native_findings(
                &format!("{NATIVE_FINDING_MARKER}{record}"),
                &Language::Python,
            )
        };
        let findings = parse(&legacy);
        assert_eq!(findings.len(), 1);
        assert!(findings[0]
            .repro
            .snippet
            .contains("no recorded replay contract"));
        assert_eq!(
            findings[0].input_classification,
            InputClassification::Unknown
        );

        let mut versioned = legacy.clone();
        versioned["protocol_version"] = 2.into();
        assert!(parse(&versioned).is_empty());
        versioned["argument_snapshots"] = serde_json::json!([{"expression": "bytearray(b'abc')"}]);
        versioned["replay_snippet"] = "recorded replay".into();
        let findings = parse(&versioned);
        assert_eq!(findings.len(), 1);
        assert_eq!(
            findings[0].repro.arguments[0].expression,
            "bytearray(b'abc')"
        );
        assert!(findings[0].repro.arguments[0].json_value.is_none());
        assert_eq!(findings[0].repro.snippet, "recorded replay");
        assert_eq!(
            findings[0].input_classification,
            InputClassification::Unknown
        );
        versioned["protocol_version"] = 3.into();
        let missing_body = parse(&versioned);
        assert_eq!(missing_body.len(), 1);
        assert!(missing_body[0].repro.native_replay.is_none());
        assert!(missing_body[0]
            .repro
            .snippet
            .contains("no recorded replay contract"));
        versioned["replay_body"] = "inspect(value=_cj_args[0])".into();
        let rebound = parse(&versioned);
        assert_eq!(
            rebound[0]
                .repro
                .native_replay
                .as_ref()
                .unwrap()
                .schema_version,
            1
        );
        assert_eq!(
            rebound[0].repro.snippet,
            "_cj_args = [bytearray(b'abc')]\ninspect(value=_cj_args[0])"
        );
        versioned["replay_body"] = 7.into();
        assert!(parse(&versioned).is_empty());
        versioned.as_object_mut().unwrap().remove("replay_body");
        versioned["protocol_version"] = 99.into();
        assert!(parse(&versioned).is_empty());
        versioned["protocol_version"] = 2.into();
        versioned["argument_snapshots"][0]["expression"] = " ".into();
        assert!(parse(&versioned).is_empty());
        versioned["argument_snapshots"][0]["expression"] = 3.into();
        assert!(parse(&versioned).is_empty());
    }

    #[test]
    fn candidate_count_uses_runtime_surface_eligibility() {
        let code = "export function publicFn(value: number) { return value < 1; }\nfunction internalFn(value: number) { return value > 1; }\n";
        let count = test_quality_candidate_count(
            code,
            &Language::TypeScript,
            SourceMode::TypeScript,
            Some("/repo/source.ts"),
            None,
        )
        .unwrap();
        assert_eq!(count, 1);
    }

    #[test]
    fn same_line_class_methods_are_instrumented_by_qualified_identity() {
        let code = "export class A { same(value: number) { return value < 0; } } export class B { same(value: number) { return value > 0; } }";
        let analysis = analyze::analyze(code, &Language::TypeScript);
        let functions = analysis
            .functions
            .iter()
            .filter(|function| matches!(function.name.as_str(), "A#same" | "B#same"))
            .collect::<Vec<_>>();
        assert_eq!(functions.len(), 2, "{:#?}", analysis.functions);
        let instrumented = instrument_source_for_surfaces(
            code,
            &functions,
            &Language::TypeScript,
            SourceMode::TypeScript,
        )
        .unwrap();
        assert_eq!(instrumented.matches("A#same:1").count(), 1);
        assert_eq!(instrumented.matches("B#same:1").count(), 1);
    }

    #[test]
    fn typescript_surface_events_bypass_captured_console_error() {
        let code = "function parseSort(value) { return value.trim(); }\n";
        let analysis = analyze::analyze(code, &Language::TypeScript);
        let functions = analysis.functions.iter().collect::<Vec<_>>();
        let instrumented = instrument_source_for_surfaces(
            code,
            &functions,
            &Language::TypeScript,
            SourceMode::TypeScript,
        )
        .unwrap();
        let script =
            format!("console.error = () => {{}};\n{instrumented}\nparseSort('name:asc');\n");
        let output = std::process::Command::new("node")
            .args(["--input-type=module", "--eval", &script])
            .output()
            .expect("Node must execute the instrumented target");

        assert!(output.status.success(), "{output:#?}");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            parse_target_entered_events(&stderr).contains("parseSort:1"),
            "surface events must remain observable when a test runner captures console.error: {stderr:?}"
        );
    }
}
