//! Generated fuzz execution, finding coalescing, portability checks, and repair summaries.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::time::Instant;

use serde::Serialize;

use crate::tools::{sandbox, synthesize};
use crate::types::*;

use super::corpus::{parse_corpus, persist_corpus};
use super::decisions::{is_typescript_module_load_error, is_typescript_portability_error};
use super::differential::{generated_verifier_source, run_differential_comparison};
use super::instrumentation::apply_runtime_coverage_proof;
use super::native_fuzz::{native_fuzz_config, run_native_fuzz_stage};
use super::plateau::run_llm_plateau_stage;
use super::project_adapters::{
    apply_context_dependent_coverage, apply_nuxt_runtime_coverage, coverage_counts,
    finalize_fuzz_coverage, normalize_nuxt_runtime_stdout, split_findings, suppression_matches,
    surface_execution_plans, take_nuxt_runtime_failures, SuppressionContext, SuppressionsFile,
};
use super::report_text::{
    clip_report_text, sanitize_report_text, strip_internal_protocol_lines, MAX_REPORT_MESSAGE_CHARS,
};
use super::reporting::behavioral_checking_summary;
use super::seeds::{build_seeded_verification_plan, ObservedCall};
use super::{execute_timeout_for, generated_harness_filename, sandbox_options, VerifyOptions};

fn portability_reason(stderr: &str) -> &'static str {
    if stderr.contains("ERR_IMPORT_ATTRIBUTE_MISSING")
        || stderr.contains("needs an import attribute of \"type: json\"")
    {
        "err_import_attribute_missing"
    } else if stderr.contains("Cannot find module 'bun'")
        || stderr.contains("Cannot find package 'bun'")
        || stderr.contains("Bun is not defined")
    {
        "bun_runtime_dependency"
    } else if stderr.contains("ERR_MODULE_NOT_FOUND") {
        "err_module_not_found"
    } else {
        "unknown_portability_error"
    }
}

fn collect_portability_imports(stderr: &str) -> Vec<String> {
    let mut imports = Vec::new();
    for prefix in ["Cannot find module '", "Cannot find package '"] {
        for section in stderr.split(prefix).skip(1) {
            if let Some((candidate, _)) = section.split_once('\'') {
                let candidate = candidate.trim();
                if !candidate.is_empty() && !imports.iter().any(|item| item == candidate) {
                    imports.push(candidate.to_string());
                }
            }
        }
    }
    imports
}

fn portability_fix_hint(reason: &str) -> &'static str {
    match reason {
        "err_module_not_found" => {
            "Add explicit Node ESM file extensions for relative imports, or rely on the repo-native runtime when the repo is intentionally Bun-specific."
        }
        "err_import_attribute_missing" => {
            "Add the required import attribute for JSON modules, for example `with { type: \"json\" }` in Node ESM."
        }
        "bun_runtime_dependency" => {
            "The file depends on Bun-only globals or packages. Keep portability advisory-only, or run the repo-native runtime for behavior checks."
        }
        _ => "Review the Node stderr to see which import or runtime assumption blocks strict Node execution.",
    }
}

pub(super) fn build_portability_detail(
    repo_runtime: &str,
    node_result: &ExecutionResult,
    repo_result: &ExecutionResult,
    suppressions: &SuppressionsFile,
    source_file: Option<&str>,
    suppression_source: Option<&str>,
) -> (serde_json::Value, bool) {
    let reason = portability_reason(&node_result.stderr).to_string();
    let failing_imports = collect_portability_imports(&node_result.stderr);
    let behavior_executed = repo_result.exit_code == Some(0)
        && !repo_result.timed_out
        && !repo_result.memory_error
        && parse_fuzz_outcomes(&repo_result.stdout)
            .iter()
            .any(|outcome| {
                matches!(
                    outcome.status,
                    FuzzOutcomeStatus::Passed | FuzzOutcomeStatus::Crashed
                )
            });
    let suppressed = suppressions.rules.iter().any(|rule| {
        suppression_matches(
            rule,
            SuppressionContext {
                source_file,
                stage: "portability",
                function: None,
                severity: None,
                error_type: None,
                reason: Some(reason.as_str()),
            },
        )
    });

    (
        serde_json::json!({
            "reason": reason,
            "failing_imports": failing_imports,
            "fix_hint": portability_fix_hint(portability_reason(&node_result.stderr)),
            "suppressed": suppressed,
            "suppression_source": suppression_source,
            "repo_runtime": repo_runtime,
            "behavior_executed": behavior_executed,
            "node_result": serde_json::to_value(node_result).unwrap(),
            "repo_result": serde_json::to_value(repo_result).unwrap(),
        }),
        suppressed,
    )
}

pub(super) fn classify_type_signature_findings(
    findings: &mut [VerificationFinding],
    observed_calls: &[ObservedCall],
    language: &Language,
) {
    if !matches!(language, Language::TypeScript) {
        return;
    }
    let mut by_function: HashMap<&str, Vec<&ObservedCall>> = HashMap::new();
    for observed in observed_calls {
        by_function
            .entry(observed.function.as_str())
            .or_default()
            .push(observed);
    }
    for finding in findings.iter_mut() {
        if finding.severity != FindingSeverity::Crash || finding.classification.is_some() {
            continue;
        }
        let Some(observed) = by_function.get(finding.location.function.as_str()) else {
            continue;
        };
        for (index, arg) in finding.repro.arguments.iter().enumerate() {
            let Some(failing_number) = arg.json_value.as_ref().and_then(|v| v.as_f64()) else {
                continue;
            };
            let mut observed_numbers = Vec::new();
            let mut saw_non_numeric = false;
            for call in observed {
                match call
                    .args
                    .get(index)
                    .and_then(|item| item.literal_value.as_ref())
                {
                    Some(value) if value.is_number() => {
                        if let Some(number) = value.as_f64() {
                            observed_numbers.push(number);
                        }
                    }
                    Some(_) | None => {
                        saw_non_numeric = true;
                        break;
                    }
                }
            }
            if saw_non_numeric || observed_numbers.is_empty() || observed_numbers.len() > 8 {
                continue;
            }
            if observed_numbers
                .iter()
                .any(|value| (*value - failing_number).abs() < f64::EPSILON)
            {
                continue;
            }
            let mut preview = observed_numbers
                .iter()
                .map(|value| {
                    if value.fract() == 0.0 {
                        format!("{}", *value as i64)
                    } else {
                        value.to_string()
                    }
                })
                .collect::<Vec<_>>();
            preview.sort();
            preview.dedup();
            finding.classification = Some("type_signature_wider_than_usage".into());
            finding.suggestion = Some(format!("Observed static call sites only pass literal values like {} for parameter {}. Consider narrowing the declared type before adding a runtime guard.", preview.join(", "), index + 1));
            break;
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(super) enum FuzzOutcomeStatus {
    Passed,
    Crashed,
    NoInputsReached,
}

#[derive(Debug, Clone, Serialize)]
struct FuzzOutcome {
    function: String,
    status: FuzzOutcomeStatus,
    pass_count: usize,
    reject_count: usize,
    crash_count: usize,
    total_count: usize,
}

fn parse_leading_usize(raw: &str, suffix: &str) -> Option<usize> {
    raw.trim()
        .strip_suffix(suffix)?
        .trim()
        .parse::<usize>()
        .ok()
}

fn parse_fuzz_outcomes(stdout: &str) -> Vec<FuzzOutcome> {
    let mut outcomes = Vec::new();

    for line in stdout.lines() {
        let Some(rest) = line.strip_prefix("FUZZ ") else {
            continue;
        };
        let Some((function, result)) = rest.split_once(": ") else {
            continue;
        };

        if let Some(total) = result
            .strip_prefix("all ")
            .and_then(|value| value.strip_suffix(" inputs rejected (nothing tested)"))
            .and_then(|value| value.parse::<usize>().ok())
        {
            outcomes.push(FuzzOutcome {
                function: function.to_string(),
                status: FuzzOutcomeStatus::NoInputsReached,
                pass_count: 0,
                reject_count: total,
                crash_count: 0,
                total_count: total,
            });
            continue;
        }

        let core = result.split(" [exercises: ").next().unwrap_or(result);
        let total_count = core
            .rsplit_once("(of ")
            .and_then(|(_, tail)| tail.strip_suffix(')'))
            .and_then(|value| value.parse::<usize>().ok())
            .unwrap_or(0);
        let parts: Vec<&str> = core.split(", ").map(|part| part.trim()).collect();
        if parts.len() < 2 {
            continue;
        }

        let pass_count = parse_leading_usize(parts[0], " passed").unwrap_or(0);
        let reject_count = parts
            .get(1)
            .and_then(|part| part.split(" (of ").next())
            .and_then(|part| parse_leading_usize(part, " rejected"))
            .unwrap_or(0);
        let crash_count = parts
            .get(2)
            .and_then(|part| part.split(" (of ").next())
            .and_then(|part| parse_leading_usize(part, " CRASHED"))
            .unwrap_or(0);
        let status = if crash_count > 0 {
            FuzzOutcomeStatus::Crashed
        } else if pass_count > 0 {
            FuzzOutcomeStatus::Passed
        } else {
            FuzzOutcomeStatus::NoInputsReached
        };

        outcomes.push(FuzzOutcome {
            function: function.to_string(),
            status,
            pass_count,
            reject_count,
            crash_count,
            total_count,
        });
    }

    outcomes
}
const MAX_FINDING_INPUT_SAMPLES: usize = 3;
const MAX_REPAIR_FINDINGS: usize = 32;

fn finding_repro_case(finding: &VerificationFinding) -> &ReproCase {
    finding
        .minimization
        .minimized
        .as_ref()
        .unwrap_or(&finding.minimization.original)
}

fn is_quoted_literal(text: &str) -> bool {
    let bytes = text.as_bytes();
    bytes.len() >= 2
        && ((bytes[0] == b'\'' && bytes[bytes.len() - 1] == b'\'')
            || (bytes[0] == b'"' && bytes[bytes.len() - 1] == b'"')
            || (bytes[0] == b'`' && bytes[bytes.len() - 1] == b'`'))
}

fn replace_token_bounded(haystack: &str, needle: &str, replacement: &str) -> String {
    if needle.is_empty() || !haystack.contains(needle) {
        return haystack.to_string();
    }
    let bytes = haystack.as_bytes();
    let mut out = String::with_capacity(haystack.len());
    let mut cursor = 0;
    while let Some(rel) = haystack[cursor..].find(needle) {
        let start = cursor + rel;
        let end = start + needle.len();
        let left_ok = start == 0 || !bytes[start - 1].is_ascii_alphanumeric();
        let right_ok = end == bytes.len() || !bytes[end].is_ascii_alphanumeric();
        if left_ok && right_ok {
            out.push_str(&haystack[cursor..start]);
            out.push_str(replacement);
            cursor = end;
        } else {
            let step = haystack[start..].chars().next().map_or(1, char::len_utf8);
            out.push_str(&haystack[cursor..start + step]);
            cursor = start + step;
        }
    }
    out.push_str(&haystack[cursor..]);
    out
}

fn normalized_finding_message(finding: &VerificationFinding) -> String {
    let mut needles = Vec::<String>::new();
    let collect_arg = |arg: &ReproValue, needles: &mut Vec<String>| {
        let expr = arg.expression.trim();
        if !expr.is_empty() {
            needles.push(expr.to_string());
        }
        match arg.json_value.as_ref() {
            Some(serde_json::Value::String(text)) => {
                if !text.is_empty() {
                    needles.push(text.clone());
                }
                needles.push(format!("'{text}'"));
                needles.push(format!("\"{text}\""));
            }
            Some(serde_json::Value::Number(num)) => {
                needles.push(num.to_string());
            }
            _ => {}
        }
    };
    for arg in &finding.minimization.original.arguments {
        collect_arg(arg, &mut needles);
    }
    if let Some(minimized) = &finding.minimization.minimized {
        for arg in &minimized.arguments {
            collect_arg(arg, &mut needles);
        }
    }
    for arg in &finding.repro.arguments {
        collect_arg(arg, &mut needles);
    }
    needles.sort_by(|left, right| right.len().cmp(&left.len()).then_with(|| left.cmp(right)));
    needles.dedup();

    let mut normalized = finding.message.clone();
    for needle in needles {
        if needle.is_empty() {
            continue;
        }
        if is_quoted_literal(&needle) || needle.len() >= 4 {
            normalized = normalized.replace(&needle, "<arg>");
        } else {
            normalized = replace_token_bounded(&normalized, &needle, "<arg>");
        }
    }
    normalized
}

pub(super) fn coalesce_equivalent_findings(
    findings: Vec<VerificationFinding>,
) -> Vec<VerificationFinding> {
    let mut coalesced = Vec::<VerificationFinding>::new();
    let mut fingerprints = HashMap::<String, usize>::new();
    for mut finding in findings {
        let message_template = normalized_finding_message(&finding);
        let fingerprint = serde_json::json!({
            "source_file": finding.location.source_file,
            "function": finding.location.function,
            "line": finding.location.line,
            "invocation_path": finding.location.invocation_path,
            "severity": finding.severity,
            "confidence": finding.confidence,
            "category": finding.category,
            "oracle_id": finding.oracle.id,
            "oracle_kind": finding.oracle.kind,
            "oracle_provenance": finding.oracle.provenance,
            "input_classification": finding.input_classification,
            "error_type": finding.error_type,
            "message": message_template,
            "classification": finding.classification,
        })
        .to_string();
        let sample = finding_repro_case(&finding).clone();
        if let Some(index) = fingerprints.get(&fingerprint).copied() {
            let existing = &mut coalesced[index];
            existing.occurrences = existing
                .occurrences
                .saturating_add(finding.occurrences.max(1));
            if existing.sample_inputs.len() < MAX_FINDING_INPUT_SAMPLES
                && !existing.sample_inputs.contains(&sample)
            {
                existing.sample_inputs.push(sample);
            }
            continue;
        }
        finding.occurrences = finding.occurrences.max(1);
        if finding.sample_inputs.is_empty() {
            finding.sample_inputs.push(sample);
        } else {
            finding.sample_inputs.truncate(MAX_FINDING_INPUT_SAMPLES);
        }
        fingerprints.insert(fingerprint, coalesced.len());
        coalesced.push(finding);
    }
    coalesced
}

pub(super) fn findings_summary(
    findings: &[VerificationFinding],
    suppressed: &[VerificationFinding],
    inferred_gate: InferredOracleGate,
) -> FindingsSummary {
    let mut summary = FindingsSummary {
        total: findings.len() + suppressed.len(),
        occurrences: findings
            .iter()
            .chain(suppressed)
            .map(|finding| finding.occurrences.max(1))
            .sum(),
        gating: 0,
        advisory: suppressed.len(),
        suppressed: suppressed.len(),
        by_severity: BTreeMap::new(),
        by_oracle_kind: BTreeMap::new(),
    };
    for finding in findings {
        let advisory = finding.input_classification != InputClassification::Valid
            || finding.confidence == FindingConfidence::Low
                && inferred_gate == InferredOracleGate::Advisory;
        if advisory {
            summary.advisory += 1;
        } else {
            summary.gating += 1;
        }
        let severity = serde_json::to_string(&finding.severity)
            .unwrap_or_default()
            .trim_matches('"')
            .to_string();
        *summary.by_severity.entry(severity).or_default() += 1;
        let oracle = serde_json::to_string(&finding.oracle.kind)
            .unwrap_or_default()
            .trim_matches('"')
            .to_string();
        *summary.by_oracle_kind.entry(oracle).or_default() += 1;
    }
    summary
}

pub(super) fn execute_gate_failed(
    gate: ExecuteGate,
    findings: &[VerificationFinding],
    inferred_gate: InferredOracleGate,
) -> bool {
    findings
        .iter()
        .any(|finding| finding_fails_execute_gate(gate, finding, inferred_gate))
}

pub(super) fn finding_fails_execute_gate(
    gate: ExecuteGate,
    finding: &VerificationFinding,
    inferred_gate: InferredOracleGate,
) -> bool {
    gate != ExecuteGate::None
        && finding.input_classification == InputClassification::Valid
        && !(finding.confidence == FindingConfidence::Low
            && inferred_gate == InferredOracleGate::Advisory)
        && (gate == ExecuteGate::All
            || (gate == ExecuteGate::Crash && finding.severity == FindingSeverity::Crash))
}

pub(super) fn execute_stage_ok(
    result: &ExecutionResult,
    gate: ExecuteGate,
    inferred_gate: InferredOracleGate,
    active_findings: &[VerificationFinding],
    suppressed_findings: &[VerificationFinding],
    module_load_blocked: bool,
) -> bool {
    if result.timed_out || result.memory_error || result.exit_code.is_none() || module_load_blocked
    {
        return false;
    }
    if active_findings
        .iter()
        .any(|finding| finding.input_classification == InputClassification::Unknown)
    {
        return false;
    }
    if execute_gate_failed(gate, active_findings, inferred_gate) {
        return false;
    }
    !active_findings.is_empty() || !suppressed_findings.is_empty() || result.exit_code == Some(0)
}

pub(super) fn generated_harness_runtime(
    mode: SourceMode,
) -> (HarnessRuntime, &'static str, &'static str) {
    match mode {
        SourceMode::Python => (HarnessRuntime::Python, "python", "py"),
        SourceMode::TypeScript => (HarnessRuntime::NodeScript, "node", "ts"),
        SourceMode::Tsx => (HarnessRuntime::TsxScript, "tsx", "tsx"),
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn execute_generated_harness<'a>(
    context: &ExecutionContext,
    code: String,
    kind: HarnessKind,
    opts: &VerifyOptions<'a>,
    language: &Language,
    timeout_seconds: f64,
    project_dir: Option<&'a str>,
    source_file: Option<&'a str>,
) -> HarnessExecution {
    // A resolved cwd is not an explicitly declared dependency project. Inline
    // code without source/project context needs an empty owned execution root,
    // not a copy of the caller's entire checkout.
    let project_dir = if context.target_source.source_file.is_none()
        && opts.source_file.is_none()
        && opts.project_dir.is_none()
    {
        None
    } else {
        project_dir
    };
    let source_mode = context.target_source.mode;
    let (runtime, _runtime_name, extension) = generated_harness_runtime(source_mode);
    let filename = generated_harness_filename("verify", source_mode);
    let relative_path = context
        .target_source
        .source_file
        .as_deref()
        .and_then(|source| source.strip_prefix(&context.workspace_root).ok())
        .and_then(Path::parent)
        .map(|parent| parent.join(&filename))
        .unwrap_or_else(|| PathBuf::from(format!(".court-jester/generated/verify.{extension}")));
    sandbox::execute_harness(
        context,
        HarnessSpec {
            kind,
            runtime,
            test_adapter: None,
            source_mode,
            artifact: HarnessArtifact::Generated {
                code,
                relative_path,
            },
            args: Vec::new(),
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

pub(super) fn skipped_execute_stage(reason: &str, message: &str) -> VerificationStage {
    VerificationStage {
        name: "execute".into(),
        status: StageStatus::Skipped,
        duration_ms: 0,
        detail: Some(serde_json::json!({
            "skipped": true,
            "reason": reason,
            "generated_cases": 0,
            "valid_invocations": 0,
            "evaluated_oracles": 0,
            "no_inputs_reached": 0,
            "findings": [],
            "suppressed_findings": [],
        })),
        message: Some(message.into()),
    }
}

/// independently framed result.
pub fn parse_findings(stdout: &str) -> Option<Vec<VerificationFinding>> {
    if stdout.contains(sandbox::HARNESS_EVENT_SENTINEL) {
        if let Ok(summary) = sandbox::parse_harness_events(stdout) {
            if !summary.findings.is_empty() {
                return Some(summary.findings);
            }
        }
    }

    let marker = "__COURT_JESTER_FINDINGS_JSON__";
    let idx = stdout.rfind(marker)?;
    let json_str = stdout[idx + marker.len()..].trim();
    serde_json::from_str(json_str).ok()
}

pub(super) fn findings_from_stages(stages: &[VerificationStage]) -> Vec<VerificationFinding> {
    let mut findings = Vec::new();
    for stage in stages {
        // Differential findings are also attached to execute so the existing
        // report summary/gating path sees them. Do not surface the dedicated
        // diagnostic-stage copy as a second replay finding.
        if stage.name == "differential" {
            continue;
        }
        let Some(detail) = stage.detail.as_ref() else {
            continue;
        };
        for key in ["findings", "suppressed_findings"] {
            let Some(items) = detail.get(key).and_then(|value| value.as_array()) else {
                continue;
            };
            for item in items {
                if let Ok(finding) = serde_json::from_value::<VerificationFinding>(item.clone()) {
                    findings.push(finding);
                }
            }
        }
    }
    findings
}

pub(super) fn repair_priority(finding: &VerificationFinding) -> u8 {
    if finding.suppressed {
        return u8::MAX;
    }
    match (
        finding.severity,
        finding.confidence,
        finding.oracle.kind,
        finding.input_classification,
    ) {
        (_, FindingConfidence::Authoritative, _, _) | (_, _, OracleKind::AuthoritativeTest, _) => 0,
        (FindingSeverity::Crash, FindingConfidence::High, _, InputClassification::Valid) => 1,
        (_, _, OracleKind::DeclaredProperty | OracleKind::TypeContract, _) => 2,
        (_, _, OracleKind::SeedRegression | OracleKind::Differential, _) => 3,
        (_, _, OracleKind::GenericProperty, _) => 4,
        (_, FindingConfidence::Low, OracleKind::InferredSemantic, _) => 5,
        (FindingSeverity::Infrastructure, _, _, _) => 6,
        _ => 7,
    }
}

fn sanitize_repair_finding(mut finding: VerificationFinding) -> VerificationFinding {
    finding.message = clip_report_text(
        &sanitize_report_text(&strip_internal_protocol_lines(&finding.message)),
        MAX_REPORT_MESSAGE_CHARS,
    );
    if let Some(expected) = finding.oracle.expected.as_deref() {
        finding.oracle.expected = Some(clip_report_text(
            &sanitize_report_text(expected),
            MAX_REPORT_MESSAGE_CHARS,
        ));
    }
    if let Some(actual) = finding.oracle.actual.as_deref() {
        finding.oracle.actual = Some(clip_report_text(
            &sanitize_report_text(actual),
            MAX_REPORT_MESSAGE_CHARS,
        ));
    }
    if let Some(input_text) = finding.repro.input_text.as_deref() {
        finding.repro.input_text = Some(clip_report_text(
            &sanitize_report_text(input_text),
            MAX_REPORT_MESSAGE_CHARS,
        ));
    }
    if let Some(input_text) = finding.minimization.original.input_text.as_deref() {
        finding.minimization.original.input_text = Some(clip_report_text(
            &sanitize_report_text(input_text),
            MAX_REPORT_MESSAGE_CHARS,
        ));
    }
    if let Some(minimized) = finding.minimization.minimized.as_mut() {
        if let Some(input_text) = minimized.input_text.as_deref() {
            minimized.input_text = Some(clip_report_text(
                &sanitize_report_text(input_text),
                MAX_REPORT_MESSAGE_CHARS,
            ));
        }
    }
    finding.sample_inputs.truncate(MAX_FINDING_INPUT_SAMPLES);
    for sample in &mut finding.sample_inputs {
        if let Some(input_text) = sample.input_text.as_deref() {
            sample.input_text = Some(clip_report_text(
                &sanitize_report_text(input_text),
                MAX_REPORT_MESSAGE_CHARS,
            ));
        }
    }
    finding
}

/// Build the stable, agent-facing repair view from a verification report.
pub fn repair_summary(report: &VerificationReport, language: &Language) -> RepairSummary {
    let mut findings = coalesce_equivalent_findings(findings_from_stages(&report.stages));
    findings.sort_by_key(repair_priority);
    let findings_omitted = findings.len().saturating_sub(MAX_REPAIR_FINDINGS);
    findings.truncate(MAX_REPAIR_FINDINGS);
    let findings = findings
        .into_iter()
        .map(sanitize_repair_finding)
        .collect::<Vec<_>>();
    let primary_finding = findings.iter().find(|finding| !finding.suppressed).cloned();
    let behavioral_checking = behavioral_checking_summary(report);
    let contract = report
        .stages
        .iter()
        .find(|stage| stage.name == "contract")
        .and_then(|stage| stage.detail.as_ref())
        .map(|detail| {
            let mut repair = serde_json::Map::new();
            for key in [
                "schema_version",
                "verdict",
                "reason",
                "phase",
                "engine",
                "calls",
                "admitted_calls",
                "completed_invocations",
                "rejected_calls",
                "evaluated_oracles",
                "failure",
                "replay_argv",
                "contract_sha256",
                "base_tree_sha256",
            ] {
                if let Some(value) = detail.get(key) {
                    repair.insert(key.to_string(), value.clone());
                }
            }
            serde_json::Value::Object(repair)
        });
    let recommended_action = match report.verdict {
        VerificationVerdict::Pass => "none",
        VerificationVerdict::Fail => {
            if report.diagnostics.iter().any(|diagnostic| {
                diagnostic.domain == FailureDomain::TargetCode
                    && diagnostic.impact == DiagnosticImpact::Gating
            }) {
                "repair"
            } else {
                "inspect_environment"
            }
        }
        VerificationVerdict::Inconclusive => {
            let non_target_blocker = report.diagnostics.iter().any(|diagnostic| {
                diagnostic.impact == DiagnosticImpact::Blocking
                    && diagnostic.domain != FailureDomain::TargetCode
                    && !matches!(
                        diagnostic.kind,
                        FailureKind::ContractViolation
                            | FailureKind::AmbiguousGeneratedInput
                            | FailureKind::InvalidGeneratedInput
                    )
            });
            let infrastructure = non_target_blocker
                || findings.iter().any(|finding| {
                    !finding.suppressed && finding.severity == FindingSeverity::Infrastructure
                });
            if infrastructure {
                "inspect_environment"
            } else if behavioral_checking["status"] != "checked" {
                behavioral_checking["recommended_action"]
                    .as_str()
                    .unwrap_or("add_reviewed_contract")
            } else {
                "inspect_environment"
            }
        }
    }
    .to_string();
    let tool = if report.tool.is_empty() {
        ToolProvenance::current()
    } else {
        report.tool.clone()
    };
    RepairSummary {
        schema_version: report.schema_version,
        behavioral_checking,
        contract,
        tool,
        candidate: report.candidate.clone(),
        meta: ReportMeta {
            source_file: report.candidate.source_file.clone(),
            language: match language {
                Language::Python => "python",
                Language::TypeScript => "typescript",
            }
            .into(),
            timestamp: chrono::Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string(),
            duration_ms: report.stages.iter().map(|stage| stage.duration_ms).sum(),
        },
        verdict: report.verdict,
        strength: report.strength,
        summary: report.summary.clone(),
        recommended_action,
        primary_finding,
        findings,
        findings_omitted,
        coverage: report.summary.coverage.clone(),
        diagnostics: report.diagnostics.clone(),
        diagnostics_summary: report.diagnostics_summary.clone(),
    }
}

#[allow(clippy::too_many_arguments)]
async fn run_portability_stage(
    language: &Language,
    verification_context: &VerificationContext,
    opts: &VerifyOptions<'_>,
    execute_timeout: f64,
    candidate_project_dir: &str,
    candidate_source_file: Option<&str>,
    exec_result: &ExecutionResult,
    suppressions: &SuppressionsFile,
) -> Option<VerificationStage> {
    if !matches!(language, Language::TypeScript)
        || candidate_source_file.is_none()
        || verification_context.candidate.target_source.mode != SourceMode::TypeScript
    {
        return None;
    }
    let portability_context = &verification_context.candidate;
    let relative_path = portability_context
        .target_source
        .source_file
        .as_deref()
        .and_then(|source| {
            Path::new(source)
                .strip_prefix(&portability_context.workspace_root)
                .ok()
                .map(Path::to_path_buf)
        });
    let node_result = if let Some(relative_path) = relative_path {
        sandbox::execute_harness(
            portability_context,
            HarnessSpec {
                kind: HarnessKind::PortabilityProbe,
                runtime: HarnessRuntime::NodeScript,
                test_adapter: None,
                source_mode: SourceMode::TypeScript,
                artifact: HarnessArtifact::Existing { relative_path },
                args: Vec::new(),
                network: opts.network,
            },
            sandbox_options(
                opts,
                language,
                execute_timeout,
                opts.memory_mb,
                Some(candidate_project_dir),
                candidate_source_file,
            ),
        )
        .await
        .process
    } else {
        ExecutionResult {
            stdout: String::new(),
            stderr: "TypeScript portability source is outside the workspace".into(),
            exit_code: None,
            duration_ms: 0,
            timed_out: false,
            memory_error: false,
            termination: Some(ProcessTermination {
                kind: ProcessTerminationKind::LaunchFailed,
                exit_code: None,
                signal: None,
                signal_name: None,
            }),
            diagnostics: vec![],
        }
    };
    if !is_typescript_portability_error(&node_result.stderr) {
        return None;
    }
    let repo_runtime = opts
        .project_dir
        .map(Path::new)
        .filter(|project| project.join("bun.lock").is_file() || project.join("bun.lockb").is_file())
        .map(|_| "bun")
        .unwrap_or("node");
    let (detail, suppressed) = build_portability_detail(
        repo_runtime,
        &node_result,
        exec_result,
        suppressions,
        candidate_source_file,
        opts.suppression_source,
    );
    Some(VerificationStage {
        name: "portability".into(),
        status: if suppressed {
            StageStatus::Passed
        } else {
            StageStatus::Advisory
        },
        duration_ms: 0,
        detail: Some(detail),
        message: Some(
            "Node portability check reported a repo-runtime compatibility warning".into(),
        ),
    })
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn run_generated_execute_stage(
    code: &str,
    language: &Language,
    analysis: &AnalysisResult,
    verification_context: &VerificationContext,
    project_adapter: &ProjectAdapterContract,
    defer_generated_execution_to_project_runner: bool,
    suppressions: &SuppressionsFile,
    opts: &VerifyOptions<'_>,
    candidate_project_dir: &str,
    candidate_source_file: Option<&str>,
    effective_test_code: Option<&str>,
    candidate_test_source_file: Option<&str>,
    base_project_dir: Option<&str>,
    base_source_file: Option<&str>,
) -> Vec<VerificationStage> {
    let mut stages = Vec::new();
    let planned = build_seeded_verification_plan(
        code,
        language,
        analysis,
        verification_context,
        opts,
        candidate_project_dir,
        candidate_source_file,
        effective_test_code,
        candidate_test_source_file,
    );
    let synth_start = Instant::now();
    let fuzz_plan = synthesize::synthesize_plan_for_verification(
        &planned.functions_to_fuzz,
        &planned.all_classes,
        &planned.all_aliases,
        language,
        &planned.verification_plan,
    );
    let coverage_ms = synth_start.elapsed().as_millis() as u64;
    let native_config = native_fuzz_config();
    let mut corpus_retained_count = planned.corpus_loaded_count;
    let execution_plans = surface_execution_plans(
        &analysis.functions,
        project_adapter,
        &fuzz_plan.coverage,
        opts.tests_only,
        effective_test_code.is_some(),
    );
    stages.push(VerificationStage {
        name: "project_adapter".into(),
        status: StageStatus::Passed,
        duration_ms: 0,
        detail: Some(serde_json::json!({
            "adapter": project_adapter,
            "surfaces": execution_plans,
        })),
        message: None,
    });

    if defer_generated_execution_to_project_runner {
        let mut coverage = finalize_fuzz_coverage(
            &analysis.functions,
            &planned.functions_to_fuzz,
            &fuzz_plan.coverage,
            false,
        );
        apply_context_dependent_coverage(&mut coverage, &planned.context_dependent_surfaces);
        for function in &mut coverage {
            if matches!(
                function.status,
                FuzzFunctionStatus::CheckedDirect
                    | FuzzFunctionStatus::ReachedViaFactory
                    | FuzzFunctionStatus::CheckedViaFactory
                    | FuzzFunctionStatus::CheckedViaCaller
            ) {
                function.status = FuzzFunctionStatus::SkippedNoFuzzableSurface;
                function.reason = Some("surface delegated to the Nuxt project test runner".into());
            }
        }
        stages.push(VerificationStage {
            name: "coverage".into(),
            status: StageStatus::Inconclusive,
            duration_ms: coverage_ms,
            detail: Some(serde_json::json!({
                "functions": serde_json::to_value(&coverage).unwrap(),
                "counts": coverage_counts(&coverage),
                "diff_scoped": opts.diff.is_some(),
                "seed_input_count": planned.seed_input_count,
                "seeded_functions": planned.seeded_function_count,
                "seed_sources": planned.seed_sources,
                "inferred_fixture_properties": planned.inferred_fixture_properties,
                "inferred_context_properties": planned.inferred_context_properties,
                "auto_seed": opts.auto_seed,
                "verification_plan": &planned.verification_plan,
                "corpus_loaded": planned.corpus_loaded_count,
                "corpus_retained": corpus_retained_count,
            })),
            message: Some("generated execution deferred to the Nuxt project test runner".into()),
        });
        stages.push(skipped_execute_stage(
            "project_runner_selected",
            "Generated execution skipped because the Nuxt project runner owns this surface",
        ));
        return stages;
    }

    if fuzz_plan.code.is_empty()
        && native_config.engine == NativeFuzzEngine::Off
        && opts.base_code.is_none()
    {
        let mut coverage = finalize_fuzz_coverage(
            &analysis.functions,
            &planned.functions_to_fuzz,
            &fuzz_plan.coverage,
            false,
        );
        apply_context_dependent_coverage(&mut coverage, &planned.context_dependent_surfaces);
        stages.push(VerificationStage {
            name: "coverage".into(),
            status: StageStatus::Passed,
            duration_ms: coverage_ms,
            detail: Some(serde_json::json!({
                "functions": serde_json::to_value(&coverage).unwrap(),
                "counts": coverage_counts(&coverage),
                "diff_scoped": opts.diff.is_some(),
                "seed_input_count": planned.seed_input_count,
                "seeded_functions": planned.seeded_function_count,
                "seed_sources": planned.seed_sources,
                "inferred_fixture_properties": planned.inferred_fixture_properties,
                "inferred_context_properties": planned.inferred_context_properties,
                "auto_seed": opts.auto_seed,
                "verification_plan": &planned.verification_plan,
            })),
            message: None,
        });
        stages.push(skipped_execute_stage(
            "no_fuzzable_targets",
            "Execution skipped because no fuzzable targets produced runnable cases",
        ));
        return stages;
    }

    let full_code = generated_verifier_source(
        &verification_context.candidate,
        code,
        language,
        &planned.functions_to_fuzz,
        &analysis.classes,
        &fuzz_plan.coverage,
        &fuzz_plan.code,
    );
    let execute_timeout = execute_timeout_for(language);
    let start = Instant::now();
    let (_, runtime_name, _) =
        generated_harness_runtime(verification_context.candidate.target_source.mode);
    let mut exec_runtime = Some(runtime_name.to_string());
    let harness_execution = if fuzz_plan.code.is_empty() {
        // Native and differential campaigns own their cases. A missing ordinary
        // campaign must not suppress an independently requested campaign or
        // count as a successful generated invocation.
        exec_runtime = None;
        HarnessExecution {
            process: ExecutionResult {
                stdout: String::new(),
                stderr: String::new(),
                exit_code: None,
                duration_ms: 0,
                timed_out: false,
                memory_error: false,
                termination: None,
                diagnostics: Vec::new(),
            },
            diagnostics: Vec::new(),
        }
    } else {
        execute_generated_harness(
            &verification_context.candidate,
            full_code,
            HarnessKind::GeneratedVerifier,
            opts,
            language,
            execute_timeout,
            Some(candidate_project_dir),
            candidate_source_file,
        )
        .await
    };
    let mut harness_diagnostics = harness_execution.diagnostics;
    let mut exec_result = harness_execution.process;
    let mut generated_failures = parse_findings(&exec_result.stdout).unwrap_or_default();
    let mut corpus_update = parse_corpus(&exec_result.stdout);
    corpus_retained_count = persist_corpus(planned.corpus_path.as_deref(), &corpus_update);
    let nuxt_runtime_blocker = take_nuxt_runtime_failures(
        &verification_context.candidate,
        &mut generated_failures,
        &exec_result.stderr,
    );
    if let Some(blocker) = &nuxt_runtime_blocker {
        harness_diagnostics.retain(|diagnostic| {
            !matches!(
                diagnostic.kind,
                FailureKind::HarnessProtocol | FailureKind::NonzeroExit
            )
        });
        exec_result.diagnostics.retain(|diagnostic| {
            !matches!(
                diagnostic.kind,
                FailureKind::HarnessProtocol | FailureKind::NonzeroExit
            )
        });
        exec_result.stdout =
            normalize_nuxt_runtime_stdout(&exec_result.stdout, &generated_failures, blocker);
        let diagnostic = blocker.diagnostic();
        exec_result.diagnostics.push(diagnostic.clone());
        harness_diagnostics.push(diagnostic);
    }
    let exec_ms = start.elapsed().as_millis() as u64;
    let launch_runtime = match exec_runtime.as_deref() {
        Some("bun") | Some("bun-test") => HarnessRuntime::BunScript,
        Some("tsx") | Some("tsx-script") => HarnessRuntime::TsxScript,
        Some("vitest") => HarnessRuntime::Vitest,
        Some("jest") => HarnessRuntime::Jest,
        Some("node") | Some("node-script") => HarnessRuntime::NodeScript,
        Some("python") | Some("python3") => HarnessRuntime::Python,
        _ => match language {
            Language::Python => HarnessRuntime::Python,
            Language::TypeScript => HarnessRuntime::NodeScript,
        },
    };
    let launch_context = ReproLaunchContext {
        limits: ExecutionLimits {
            timeout_seconds: execute_timeout,
            memory_mb: opts.memory_mb,
            runtime_profile: opts.runtime_profile,
            network_policy: opts.network,
        },
        source_mode: verification_context.candidate.target_source.mode,
        runtime: launch_runtime,
        base_source_mode: verification_context
            .base
            .as_ref()
            .map(|context| context.target_source.mode),
        base_runtime: None,
        harness_args: opts.harness_args.clone(),
        docker_image: (opts.runtime_profile == RuntimeProfile::Isolated).then(|| match language {
            Language::Python => opts.python_docker_image.to_string(),
            Language::TypeScript => opts.typescript_docker_image.to_string(),
        }),
    };
    let module_load_blocked = nuxt_runtime_blocker
        .as_ref()
        .is_some_and(|blocker| blocker.blocked_before_harness)
        || (matches!(language, Language::TypeScript)
            && is_typescript_module_load_error(&exec_result.stderr)
            && !exec_result
                .stdout
                .lines()
                .any(|line| line.starts_with("FUZZ ")));
    let mut coverage = finalize_fuzz_coverage(
        &analysis.functions,
        &planned.functions_to_fuzz,
        &fuzz_plan.coverage,
        module_load_blocked,
    );
    apply_context_dependent_coverage(&mut coverage, &planned.context_dependent_surfaces);
    apply_runtime_coverage_proof(&mut coverage, &exec_result);
    if let Some(blocker) = &nuxt_runtime_blocker {
        apply_nuxt_runtime_coverage(&mut coverage, blocker);
    }
    stages.push(VerificationStage {
        name: "coverage".into(),
        status: StageStatus::Passed,
        duration_ms: coverage_ms,
        detail: Some(serde_json::json!({
            "functions": serde_json::to_value(&coverage).unwrap(),
            "counts": coverage_counts(&coverage),
            "diff_scoped": opts.diff.is_some(),
            "seed_input_count": planned.seed_input_count,
            "seeded_functions": planned.seeded_function_count,
            "seed_sources": &planned.seed_sources,
            "inferred_fixture_properties": &planned.inferred_fixture_properties,
            "inferred_context_properties": &planned.inferred_context_properties,
            "auto_seed": opts.auto_seed,
            "verification_plan": &planned.verification_plan,
            "corpus_loaded": planned.corpus_loaded_count,
            "corpus_retained": corpus_retained_count,
            "corpus_novel": corpus_retained_count.saturating_sub(planned.corpus_loaded_count),
        })),
        message: None,
    });

    let (differential_findings, differential_detail) = run_differential_comparison(
        code,
        language,
        analysis,
        verification_context,
        &planned.verification_plan,
        opts,
        execute_timeout,
        candidate_project_dir,
        candidate_source_file,
        base_project_dir,
        base_source_file,
    )
    .await;
    if opts.base_code.is_some() {
        stages.push(VerificationStage {
            name: "differential".into(),
            status: StageStatus::Advisory,
            duration_ms: 0,
            detail: Some(serde_json::json!({
                "findings": &differential_findings,
                "comparison": &differential_detail,
            })),
            message: None,
        });
    }

    if let Some(stage) = run_llm_plateau_stage(
        code,
        language,
        verification_context,
        &planned.functions_to_fuzz,
        &planned.all_classes,
        &planned.all_aliases,
        &planned.verification_plan,
        &planned.persistent_corpus,
        planned.corpus_path.as_deref(),
        planned.corpus_loaded_count,
        &mut corpus_retained_count,
        &mut corpus_update,
        &mut generated_failures,
        opts,
        execute_timeout,
        candidate_project_dir,
        candidate_source_file,
    )
    .await
    {
        stages.push(stage);
    }

    let (native_findings, native_stage) = run_native_fuzz_stage(
        code,
        language,
        analysis,
        &planned.functions_to_fuzz,
        &fuzz_plan.coverage,
        verification_context,
        &planned.verification_plan,
        suppressions,
        native_config,
        opts,
        execute_timeout,
        candidate_project_dir,
        candidate_source_file,
    )
    .await;
    if let Some(stage) = native_stage {
        stages.push(stage);
    }

    let mut failures = generated_failures;
    failures.extend(differential_findings);
    failures.extend(native_findings);
    for finding in &mut failures {
        finding.launch_context = Some(launch_context.clone());
    }
    classify_type_signature_findings(&mut failures, &planned.observed_calls, language);
    for finding in &mut failures {
        if finding.location.source_file.is_empty() {
            finding.location.source_file = candidate_source_file.unwrap_or("<inline>").to_string();
        }
        if finding.location.line == 0 {
            if let Some(function) = analysis
                .functions
                .iter()
                .find(|function| function.name == finding.location.function)
            {
                finding.location.line = function.line;
            }
        }
    }
    let mut failures = coalesce_equivalent_findings(failures);
    let mut finding_ordinals: HashMap<String, usize> = HashMap::new();
    for finding in &mut failures {
        let symbol: String = finding
            .location
            .function
            .chars()
            .map(|character| {
                if character.is_ascii_alphanumeric() {
                    character
                } else {
                    '_'
                }
            })
            .collect();
        let ordinal = finding_ordinals.entry(symbol.clone()).or_default();
        *ordinal += 1;
        finding.id = format!("execute:{symbol}:{}", *ordinal);
    }
    let (failures, suppressed_failures) =
        split_findings(failures, suppressions, candidate_source_file);
    let summary = findings_summary(&failures, &suppressed_failures, opts.inferred_oracle_gate);
    let unclassified_exceptions = failures
        .iter()
        .filter(|finding| finding.input_classification == InputClassification::Unknown)
        .map(|finding| finding.occurrences.max(1))
        .sum::<usize>();
    if unclassified_exceptions > 0 {
        harness_diagnostics.push(FailureDiagnostic {
            domain: FailureDomain::VerifierHarness,
            kind: FailureKind::AmbiguousGeneratedInput,
            component: DiagnosticComponent::FuzzHarness,
            impact: DiagnosticImpact::Blocking,
            message: "exception observed without evidence establishing whether the input should be accepted or rejected; add a contract or authoritative test".into(),
            process: None,
            limits: None,
        });
        if let Some(finding) = failures.iter().find(|finding| {
            finding_fails_execute_gate(opts.execute_gate, finding, opts.inferred_oracle_gate)
        }) {
            harness_diagnostics.push(FailureDiagnostic {
                domain: FailureDomain::TargetCode,
                kind: if finding.category == FindingCategory::Property {
                    FailureKind::AssertionFailure
                } else {
                    FailureKind::TargetException
                },
                component: DiagnosticComponent::Target,
                impact: DiagnosticImpact::Gating,
                message: finding.message.clone(),
                process: None,
                limits: None,
            });
        }
    }
    let fuzz_outcomes = parse_fuzz_outcomes(&exec_result.stdout);
    let functions_with_valid_invocations = fuzz_outcomes
        .iter()
        .filter(|outcome| {
            matches!(
                outcome.status,
                FuzzOutcomeStatus::Passed | FuzzOutcomeStatus::Crashed
            ) && !nuxt_runtime_blocker
                .as_ref()
                .is_some_and(|blocker| blocker.blocks_surface(&outcome.function))
        })
        .count();
    let invocation_events = sandbox::parse_harness_events(&exec_result.stdout).ok();
    let surface_evidence = invocation_events
        .as_ref()
        .into_iter()
        .flat_map(|events| events.surfaces.iter())
        .filter(|(surface, _)| {
            !nuxt_runtime_blocker.as_ref().is_some_and(|blocker| {
                blocker.blocks_surface(
                    surface
                        .rsplit_once(':')
                        .map_or(surface.as_str(), |(name, _)| name),
                )
            })
        })
        .map(|(_, evidence)| evidence)
        .collect::<Vec<_>>();
    let valid_invocations = surface_evidence
        .iter()
        .map(|evidence| evidence.valid_completed)
        .sum::<usize>();
    let evaluated_oracles = surface_evidence
        .iter()
        .map(|evidence| evidence.passed_oracles + evidence.failed_oracles)
        .sum::<usize>();
    let no_inputs_reached = fuzz_outcomes
        .iter()
        .filter(|outcome| outcome.status == FuzzOutcomeStatus::NoInputsReached)
        .count();
    let exec_ok = execute_stage_ok(
        &exec_result,
        opts.execute_gate,
        opts.inferred_oracle_gate,
        &failures,
        &suppressed_failures,
        module_load_blocked,
    ) && no_inputs_reached == 0;
    let harness_event_detail = {
        let combined = format!("{}\n{}", exec_result.stdout, exec_result.stderr);
        if combined.contains(sandbox::HARNESS_EVENT_SENTINEL) {
            match sandbox::parse_harness_events(&combined) {
                Ok(summary) => serde_json::json!({
                    "records": summary.records.len(),
                    "completed_units": summary.completed_units,
                    "runner_started": summary.runner_started,
                    "target_resolved": summary.target_resolved,
                    "target_ready": summary.target_ready,
                    "harness_completed": summary.harness_completed,
                    "surfaces": summary.surfaces,
                }),
                Err(error) => {
                    let diagnostic = FailureDiagnostic {
                        domain: FailureDomain::VerifierHarness,
                        kind: FailureKind::HarnessProtocol,
                        component: DiagnosticComponent::FuzzHarness,
                        impact: DiagnosticImpact::Blocking,
                        message: error,
                        process: exec_result.termination.clone(),
                        limits: Some(ExecutionLimits {
                            timeout_seconds: execute_timeout,
                            memory_mb: opts.memory_mb,
                            runtime_profile: opts.runtime_profile,
                            network_policy: opts.network,
                        }),
                    };
                    serde_json::json!({
                        "diagnostics": [diagnostic],
                    })
                }
            }
        } else {
            serde_json::Value::Null
        }
    };
    let portability_stage = run_portability_stage(
        language,
        verification_context,
        opts,
        execute_timeout,
        candidate_project_dir,
        candidate_source_file,
        &exec_result,
        suppressions,
    )
    .await;
    if portability_stage.as_ref().is_some_and(|stage| {
        stage
            .detail
            .as_ref()
            .and_then(|detail| detail.get("repo_runtime"))
            .and_then(|value| value.as_str())
            == Some("bun")
    }) {
        exec_runtime = Some("bun".into());
    }
    if let Some(stage) = portability_stage {
        stages.push(stage);
    }
    let environment_setup = nuxt_runtime_blocker.as_ref().map(|blocker| {
        serde_json::json!({
            "framework": "nuxt",
            "classification": "missing_nuxt_auto_import_runtime",
            "missing_globals": blocker.missing_globals,
            "affected_findings": blocker.affected_findings,
        })
    });
    let mut detail = serde_json::json!({
        "execution": exec_result,
        "generated_campaign_ran": !fuzz_plan.code.is_empty(),
        "runtime": exec_runtime,
        "module_load_blocked": module_load_blocked,
        "environment_setup": environment_setup,
        "valid_invocations": valid_invocations,
        "functions_with_valid_invocations": functions_with_valid_invocations,
        "evaluated_oracles": evaluated_oracles,
        "unclassified_exceptions": unclassified_exceptions,
        "no_inputs_reached": no_inputs_reached,
        "findings": failures,
        "suppressed_findings": suppressed_failures,
        "findings_summary": summary,
        "verification_plan": &planned.verification_plan,
        "seed_input_count": planned.seed_input_count,
        "seeded_functions": planned.seeded_function_count,
        "seed_sources": &planned.seed_sources,
        "inferred_fixture_properties": &planned.inferred_fixture_properties,
        "inferred_context_properties": &planned.inferred_context_properties,
        "differential": differential_detail,
        "harness_events": harness_event_detail,
        "diagnostics": harness_diagnostics,
    });
    if let Some(diagnostics) = detail
        .get("harness_events")
        .and_then(|value| value.get("diagnostics"))
        .cloned()
    {
        detail["diagnostics"] = diagnostics;
    }
    let clean_harness_completion = invocation_events
        .as_ref()
        .is_some_and(|events| events.harness_completed)
        && !module_load_blocked
        && !harness_diagnostics.iter().any(|diagnostic| {
            diagnostic.impact == DiagnosticImpact::Blocking
                && diagnostic.kind != FailureKind::NonzeroExit
                && matches!(
                    diagnostic.domain,
                    FailureDomain::Environment | FailureDomain::Resource
                )
        });
    let execute_message = if exec_ok {
        None
    } else if let Some(blocker) = &nuxt_runtime_blocker {
        Some(blocker.diagnostic().message)
    } else if clean_harness_completion && !failures.is_empty() {
        Some(format!(
            "{} execute finding(s) ({} gating, {} advisory)",
            summary.total, summary.gating, summary.advisory
        ))
    } else {
        let cleaned_stderr = strip_internal_protocol_lines(&exec_result.stderr);
        if !cleaned_stderr.is_empty() {
            Some(sanitize_report_text(&cleaned_stderr))
        } else if !failures.is_empty() {
            Some(format!(
                "{} execute finding(s) ({} gating, {} advisory)",
                summary.total, summary.gating, summary.advisory
            ))
        } else if no_inputs_reached > 0 {
            Some(format!(
                "{no_inputs_reached} surface(s) reached no valid inputs"
            ))
        } else {
            harness_diagnostics
                .first()
                .map(|diagnostic| sanitize_report_text(&diagnostic.message))
        }
    };
    stages.push(VerificationStage {
        name: "execute".into(),
        status: if exec_ok {
            StageStatus::Passed
        } else if execute_gate_failed(opts.execute_gate, &failures, opts.inferred_oracle_gate) {
            StageStatus::Failed
        } else {
            StageStatus::Inconclusive
        },
        duration_ms: exec_ms,
        detail: Some(detail),
        message: execute_message,
    });
    stages
}
