//! Coverage-guided native fuzzing (Atheris / Jazzer.js) stage and protocol parsing.

use std::path::{Path, PathBuf};
use std::time::Instant;

use serde::Deserialize;

use crate::tools::{domain, sandbox, synthesize};
use crate::types::*;

use super::differential::{generated_target_source, generated_typescript_target_import};
use super::execute_stage::finding_fails_execute_gate;
use super::native_minimization;
use super::project_adapters::{split_findings, SuppressionsFile};
use super::replay;
use super::{generated_harness_filename, sandbox_options, VerifyOptions};

const DEFAULT_NATIVE_FUZZ_RUNS: usize = 1_000;

#[derive(Debug, Clone, Copy)]
pub(super) struct NativeFuzzConfig {
    pub(super) engine: NativeFuzzEngine,
    pub(super) runs: usize,
}

pub(super) fn native_fuzz_config() -> NativeFuzzConfig {
    let engine = std::env::var("COURT_JESTER_NATIVE_FUZZ_ENGINE")
        .ok()
        .as_deref()
        .and_then(NativeFuzzEngine::parse)
        .unwrap_or_default();
    let runs = std::env::var("COURT_JESTER_NATIVE_FUZZ_RUNS")
        .ok()
        .and_then(|value| value.parse::<usize>().ok())
        .filter(|runs| (1..=1_000_000).contains(runs))
        .unwrap_or(DEFAULT_NATIVE_FUZZ_RUNS);
    NativeFuzzConfig { engine, runs }
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn execute_native_fuzz_harness<'a>(
    context: &ExecutionContext,
    code: String,
    plan: &synthesize::NativeFuzzPlan,
    runs: usize,
    opts: &VerifyOptions<'a>,
    language: &Language,
    timeout_seconds: f64,
    project_dir: Option<&'a str>,
    source_file: Option<&'a str>,
) -> HarnessExecution {
    let source_mode = context.target_source.mode;
    let (runtime, extension, args) = match plan.engine {
        NativeFuzzEngine::Atheris => (
            HarnessRuntime::Python,
            "py",
            vec![HarnessArg::Literal {
                literal: format!("-atheris_runs={runs}"),
            }],
        ),
        NativeFuzzEngine::Jazzer => (
            HarnessRuntime::Jazzer,
            match source_mode {
                SourceMode::Tsx => "tsx",
                _ => "ts",
            },
            vec![
                HarnessArg::Literal {
                    literal: "--".into(),
                },
                HarnessArg::Literal {
                    literal: format!("-runs={runs}"),
                },
            ],
        ),
        NativeFuzzEngine::Off | NativeFuzzEngine::Auto => {
            unreachable!("native fuzz synthesis resolves auto to a concrete engine")
        }
    };
    let filename = generated_harness_filename("native_fuzz", source_mode);
    let relative_path = context
        .target_source
        .source_file
        .as_deref()
        .and_then(|source| source.strip_prefix(&context.workspace_root).ok())
        .and_then(Path::parent)
        .map(|parent| parent.join(&filename))
        .unwrap_or_else(|| {
            PathBuf::from(format!(".court-jester/generated/native-fuzz.{extension}"))
        });
    sandbox::execute_harness(
        context,
        HarnessSpec {
            kind: HarnessKind::Standalone,
            runtime,
            test_adapter: None,
            source_mode,
            artifact: HarnessArtifact::Generated {
                code,
                relative_path,
            },
            args,
            network: opts.network,
        },
        sandbox_options(
            opts,
            language,
            timeout_seconds,
            opts.memory_mb,
            project_dir,
            source_file,
        ),
    )
    .await
}

pub(super) const NATIVE_FINDING_MARKER: &str = "__COURT_JESTER_NATIVE_FINDING__";

#[derive(Debug, Deserialize)]
struct NativeFindingRecord {
    #[serde(default)]
    protocol_version: Option<u32>,
    #[serde(default)]
    argument_snapshots: Option<Vec<ReproValue>>,
    #[serde(default)]
    replay_snippet: Option<String>,
    #[serde(default)]
    replay_body: Option<String>,
    function: String,
    line: usize,
    #[serde(default)]
    arguments: Vec<serde_json::Value>,
    input: String,
    #[serde(default)]
    error_type: Option<String>,
    message: String,
}

#[cfg(test)]
pub(super) fn parse_native_findings(output: &str, language: &Language) -> Vec<VerificationFinding> {
    parse_native_findings_with_plan(output, language, None)
}

pub(super) fn planned_closed_input_classification(
    function: &str,
    line: usize,
    arguments: &[ReproValue],
    plan: &VerificationPlan,
) -> InputClassification {
    let surfaces = plan
        .surfaces
        .iter()
        .filter(|surface| surface.symbol == function && surface.line == line)
        .collect::<Vec<_>>();
    let [surface] = surfaces.as_slice() else {
        return InputClassification::Unknown;
    };
    let domains = plan
        .parameter_domains
        .iter()
        .filter(|domain| domain.surface_id == surface.id)
        .cloned()
        .collect::<Vec<_>>();
    if domains.is_empty()
        || domains
            .iter()
            .any(|domain| !domain.closed || domain.variadic.is_some())
    {
        return InputClassification::Unknown;
    }
    let Some(slots) = arguments
        .iter()
        .map(|value| {
            Some(PlannedArgumentSlot::Single(DomainLiteral {
                expression: value.expression.clone(),
                json_value: Some(value.json_value.clone()?),
            }))
        })
        .collect::<Option<Vec<_>>>()
    else {
        return InputClassification::Unknown;
    };
    let Ok(arguments) = domain::bind_argument_slots(&domains, PlannedArgumentSlots { slots })
    else {
        return InputClassification::Unknown;
    };
    domain::classify_input(&arguments, &domains)
}

pub(super) fn parse_native_findings_with_plan(
    output: &str,
    language: &Language,
    plan: Option<&VerificationPlan>,
) -> Vec<VerificationFinding> {
    output
        .lines()
        .filter_map(|line| line.find(NATIVE_FINDING_MARKER).map(|index| &line[index..]))
        .filter_map(|line| {
            serde_json::from_str::<NativeFindingRecord>(&line[NATIVE_FINDING_MARKER.len()..]).ok()
        })
        .filter_map(|record| {
            let arguments = match record.protocol_version {
                Some(2 | 3) => {
                    let snapshots = record.argument_snapshots?;
                    if snapshots.iter().any(|value| value.expression.trim().is_empty()) {
                        return None;
                    }
                    snapshots
                }
                None | Some(1) => record
                .arguments
                .iter()
                .map(|value| ReproValue {
                    expression: serde_json::to_string(value).unwrap_or_else(|_| "null".into()),
                    json_value: Some(value.clone()),
                })
                .collect::<Vec<_>>(),
                Some(_) => return None,
            };
            let original = ReproCase {
                arguments: arguments.clone(),
                input_text: Some(record.input.clone()),
            };
            let native_replay = (record.protocol_version == Some(3)).then(|| record.replay_body.clone())
                .flatten().filter(|body| !body.trim().is_empty())
                .map(|body| NativeReplayContract { schema_version: 1, argument_count: arguments.len(), body });
            let replay_snippet = if let Some(contract) = &native_replay {
                replay::render_native_replay(&arguments, contract, language).ok()
            } else if record.protocol_version == Some(2) {
                record.replay_snippet.filter(|snippet| !snippet.trim().is_empty())
            } else { None };
            let input_classification = if matches!(record.protocol_version, Some(2 | 3)) {
                plan.map(|plan| planned_closed_input_classification(&record.function, record.line, &arguments, plan)).unwrap_or(InputClassification::Unknown)
            } else { InputClassification::Unknown };
            let confidence = if input_classification == InputClassification::Valid { FindingConfidence::High } else { FindingConfidence::Low };
            let expectation = ReplayExpectation {
                severity: FindingSeverity::Crash,
                oracle_kind: OracleKind::RuntimeContract,
                category: FindingCategory::Exception,
            };
            Some(VerificationFinding {
                id: format!("native:{}", record.function),
                severity: FindingSeverity::Crash,
                confidence,
                category: FindingCategory::Exception,
                occurrences: 1,
                sample_inputs: vec![original.clone()],
                location: FindingLocation {
                    source_file: String::new(),
                    function: record.function.clone(),
                    line: record.line,
                    invocation_path: InvocationPath::Direct,
                },
                oracle: OracleInfo {
                    id: format!("native_runtime:{}", record.function),
                    kind: OracleKind::RuntimeContract,
                    provenance: OracleProvenance::ObservedCall,
                    confidence,
                    expected: None,
                    actual: Some(record.message.clone()),
                },
                input_classification,
                repro: StructuredRepro {
                    kind: ReproKind::FunctionCall,
                    function: Some(record.function.clone()),
                    arguments,
                    input_text: Some(record.input),
                    case_label: Some("native_coverage_guided".into()),
                    snippet: replay_snippet.unwrap_or_else(|| match language {
                        Language::Python => "raise RuntimeError('Court Jester native observation has no recorded replay contract')".into(),
                        Language::TypeScript => "throw new Error('Court Jester native observation has no recorded replay contract');".into(),
                    }),
                    command: None,
                    expectation,
                    differential: None,
                    native_replay,
                },
                minimization: MinimizationInfo {
                    status: MinimizationStatus::NotNeeded,
                    attempts: 0,
                    original: original.clone(),
                    minimized: None,
                },
                launch_context: None,
                error_type: record.error_type,
                message: record.message,
                classification: Some("native_coverage_guided".into()),
                suggestion: None,
                suppressed: false,
            })
        })
        .collect()
}

pub(super) fn native_engine_unavailable(output: &str) -> bool {
    [
        "No module named 'atheris'",
        "No module named atheris",
        "required runtime 'jazzer' is unavailable",
        "Cannot find package '@jazzer.js",
        "Cannot find module '@jazzer.js",
    ]
    .iter()
    .any(|message| output.contains(message))
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn run_native_fuzz_stage(
    code: &str,
    language: &Language,
    analysis: &AnalysisResult,
    functions_to_fuzz: &[FunctionInfo],
    fuzz_coverage: &[FuzzFunctionCoverage],
    verification_context: &VerificationContext,
    verification_plan: &VerificationPlan,
    suppressions: &SuppressionsFile,
    native_config: NativeFuzzConfig,
    opts: &VerifyOptions<'_>,
    execute_timeout: f64,
    candidate_project_dir: &str,
    candidate_source_file: Option<&str>,
) -> (Vec<VerificationFinding>, Option<VerificationStage>) {
    if native_config.engine == NativeFuzzEngine::Off {
        return (Vec::new(), None);
    }
    let selected_refs = functions_to_fuzz.iter().collect::<Vec<_>>();
    let Some(native_plan) =
        synthesize::synthesize_native_fuzz(language, &selected_refs, native_config.engine)
    else {
        return (
            Vec::new(),
            Some(VerificationStage {
                name: "native_fuzz".into(),
                status: StageStatus::Skipped,
                duration_ms: 0,
                detail: Some(serde_json::json!({
                    "engine": native_config.engine,
                    "runs": native_config.runs,
                    "reason": "no_supported_native_targets",
                })),
                message: Some(
                    "No selected function has a native-engine-compatible signature".into(),
                ),
            }),
        );
    };
    if opts.runtime_profile == RuntimeProfile::Isolated {
        return (
            Vec::new(),
            Some(VerificationStage {
                name: "native_fuzz".into(),
                status: StageStatus::Inconclusive,
                duration_ms: 0,
                detail: Some(serde_json::json!({
                    "engine": native_plan.engine,
                    "runs": native_config.runs,
                    "target_count": native_plan.target_count,
                    "reason": "native_engine_requires_local_trusted_profile",
                })),
                message: Some(
                    "Optional native fuzz engines require the local-trusted runtime profile".into(),
                ),
            }),
        );
    }

    let mut native_code = match language {
        Language::TypeScript => generated_typescript_target_import(
            &verification_context.candidate,
            functions_to_fuzz,
            &analysis.classes,
            fuzz_coverage,
        )
        .unwrap_or_else(|| generated_target_source(code, language)),
        Language::Python => generated_target_source(code, language),
    };
    let native_target = native_code.clone();
    native_code.push('\n');
    native_code.push_str(&native_plan.code);
    let native_start = Instant::now();
    let native_execution = execute_native_fuzz_harness(
        &verification_context.candidate,
        native_code,
        &native_plan,
        native_config.runs,
        opts,
        language,
        execute_timeout.max(30.0),
        Some(candidate_project_dir),
        candidate_source_file,
    )
    .await;
    let native_output = format!(
        "{}\n{}",
        native_execution.process.stdout, native_execution.process.stderr
    );
    let mut native_findings =
        parse_native_findings_with_plan(&native_output, language, Some(verification_plan));
    // Stage reduction and aggregate reduction must use the same suppression
    // contract. Keep the observations for reporting, but never count suppressed
    // ones as blockers.
    let (active_native, suppressed_native) =
        split_findings(native_findings, suppressions, candidate_source_file);
    let native_suppressed_count = suppressed_native.len();
    native_findings = active_native.into_iter().chain(suppressed_native).collect();
    let native_minimization = native_minimization::minimize(
        &mut native_findings,
        &verification_context.candidate,
        &native_target,
        verification_plan,
        opts,
        language,
        (execute_timeout.max(30.0) - native_start.elapsed().as_secs_f64()).max(0.0),
        Some(candidate_project_dir),
        candidate_source_file,
    )
    .await;
    let native_ms = native_start.elapsed().as_millis() as u64;
    let native_gating_count = native_findings
        .iter()
        .filter(|finding| !finding.suppressed)
        .filter(|finding| {
            finding_fails_execute_gate(opts.execute_gate, finding, opts.inferred_oracle_gate)
        })
        .count();
    let native_unknown_count = native_findings
        .iter()
        .filter(|finding| {
            !finding.suppressed && finding.input_classification == InputClassification::Unknown
        })
        .count();
    let unavailable = native_engine_unavailable(&native_output);
    let succeeded = native_execution.process.exit_code == Some(0)
        && !native_execution.process.timed_out
        && !native_execution.process.memory_error;
    let (status, message) = if unavailable && native_config.engine == NativeFuzzEngine::Auto {
        (
            StageStatus::Skipped,
            Some("No compatible native fuzz engine is installed".into()),
        )
    } else if unavailable {
        (
            StageStatus::Inconclusive,
            Some(format!(
                "Requested native fuzz engine {:?} is unavailable",
                native_plan.engine
            )),
        )
    } else if native_gating_count > 0 {
        (
            StageStatus::Failed,
            Some(format!(
                "Native engine observed {native_gating_count} admitted-input failure(s)"
            )),
        )
    } else if native_unknown_count > 0 {
        (
            StageStatus::Inconclusive,
            Some(format!(
                "{} observed {} exception input(s) without admission evidence",
                match native_plan.engine {
                    NativeFuzzEngine::Atheris => "Atheris",
                    NativeFuzzEngine::Jazzer => "Jazzer.js",
                    NativeFuzzEngine::Off | NativeFuzzEngine::Auto => "Native engine",
                },
                native_unknown_count
            )),
        )
    } else if native_suppressed_count > 0
        && native_suppressed_count == native_findings.len()
        && !native_execution.process.timed_out
        && !native_execution.process.memory_error
        && native_execution.process.exit_code.is_some()
    {
        (
            StageStatus::Advisory,
            Some("Native observations retained under execute suppressions".into()),
        )
    } else if succeeded {
        (StageStatus::Passed, None)
    } else {
        (
            StageStatus::Inconclusive,
            Some("Native fuzz engine exited without a replayable finding".into()),
        )
    };
    let stage = VerificationStage {
        name: "native_fuzz".into(),
        status,
        duration_ms: native_ms,
        detail: Some(serde_json::json!({
            "engine": native_plan.engine,
            "runs": native_config.runs,
            "target_count": native_plan.target_count,
            "execution": native_execution.process,
            "native_findings": &native_findings,
            "minimization": native_minimization,
            "unknown_finding_count": native_unknown_count,
            "suppressed_finding_count": native_suppressed_count,
            "gating_finding_count": native_gating_count,
            "diagnostics": native_execution.diagnostics,
        })),
        message,
    };
    (native_findings, Some(stage))
}
