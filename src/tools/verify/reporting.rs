//! JSON and human report views, test-quality summaries, and report persistence.

use super::report_text::{
    clip_report_text, sanitize_report_text, sanitize_report_value, strip_internal_protocol_lines,
    MAX_REPORT_MESSAGE_CHARS,
};
use crate::types::{
    Language, PersistedReport, ReportLevel, ReportMeta, StageStatus, ToolProvenance,
    VerificationFinding, VerificationReport, VerificationStage, VerificationVerdict,
    REPORT_SCHEMA_VERSION,
};
use serde::Serialize;
use std::fmt::Write as _;

const MAX_MINIMAL_FINDINGS_PER_GROUP: usize = 16;
const MAX_MINIMAL_LINT_DIAGNOSTICS: usize = 64;
const MAX_MINIMAL_SAMPLE_INPUTS: usize = 3;

fn resolved_tool_provenance(tool: &ToolProvenance) -> ToolProvenance {
    if tool.is_empty() {
        ToolProvenance::current()
    } else {
        tool.clone()
    }
}

fn finding_function_name(finding: &serde_json::Value) -> &str {
    finding
        .pointer("/location/function")
        .and_then(serde_json::Value::as_str)
        .filter(|value| !value.is_empty())
        .or_else(|| {
            finding
                .pointer("/repro/function")
                .and_then(serde_json::Value::as_str)
                .filter(|value| !value.is_empty())
        })
        .or_else(|| {
            finding
                .get("function")
                .and_then(serde_json::Value::as_str)
                .filter(|value| !value.is_empty())
        })
        .unwrap_or("<unknown>")
}

fn execute_severity_count(detail: &serde_json::Value, severity: &str) -> u64 {
    if let Some(count) = detail
        .pointer(&format!("/findings_summary/by_severity/{severity}"))
        .and_then(serde_json::Value::as_u64)
    {
        return count;
    }
    if let Some(count) = detail
        .get("finding_counts")
        .and_then(|counts| counts.get(severity))
        .and_then(serde_json::Value::as_u64)
    {
        return count;
    }
    detail
        .get("findings")
        .and_then(serde_json::Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter(|item| {
                    item.get("severity").and_then(serde_json::Value::as_str) == Some(severity)
                })
                .count() as u64
        })
        .unwrap_or(0)
}

fn bounded_minimal_findings(raw: Option<&serde_json::Value>) -> (Vec<serde_json::Value>, usize) {
    let Some(items) = raw.and_then(serde_json::Value::as_array) else {
        return (Vec::new(), 0);
    };
    let parsed: Option<Vec<VerificationFinding>> = items
        .iter()
        .map(|item| serde_json::from_value::<VerificationFinding>(item.clone()).ok())
        .collect();
    let ordered: Vec<serde_json::Value> = if let Some(findings) = parsed {
        let mut coalesced = super::coalesce_equivalent_findings(findings);
        coalesced.sort_by_key(super::repair_priority);
        coalesced
            .into_iter()
            .filter_map(|mut finding| {
                finding.sample_inputs.truncate(MAX_MINIMAL_SAMPLE_INPUTS);
                serde_json::to_value(finding).ok()
            })
            .collect()
    } else {
        items.clone()
    };
    let omitted = ordered.len().saturating_sub(MAX_MINIMAL_FINDINGS_PER_GROUP);
    let kept = ordered
        .into_iter()
        .take(MAX_MINIMAL_FINDINGS_PER_GROUP)
        .collect();
    (kept, omitted)
}

fn coverage_functions(report: &VerificationReport) -> impl Iterator<Item = &serde_json::Value> {
    report
        .stages
        .iter()
        .filter(|stage| stage.name == "coverage")
        .filter_map(|stage| stage.detail.as_ref()?.get("functions")?.as_array())
        .flatten()
}

fn surface_action(status: &str) -> (&'static str, &'static str) {
    match status {
        "skipped_method" => (
            "add_constructor_recipe",
            "Provide a reviewed constructor/setup recipe and a contract that invokes this method.",
        ),
        "blocked_module_load" => (
            "fix_module_load",
            "Resolve the reported module-load blocker, then rerun checking for this callable.",
        ),
        "skipped_internal_helper" | "skipped_nested" | "skipped_private_name"
        | "skipped_diff_filtered" => (
            "none",
            "Excluded from the selected callable scope; no behavioral checking is claimed.",
        ),
        _ => (
            "add_reviewed_contract",
            "Provide a reviewed contract with admitted inputs and an assertion, or an authoritative test that enters this callable.",
        ),
    }
}

/// Explain attributed callable checking without granting credit for a green test
/// stage alone. Counts retain reached-only, skipped, blocked and no-input evidence
/// separately; `CoverageSummary::behaviorally_checked` remains gate-scoped.
pub fn behavioral_checking_summary(report: &VerificationReport) -> serde_json::Value {
    let mut checked = 0usize;
    let mut reached_only = 0usize;
    let mut skipped = 0usize;
    let mut blocked = 0usize;
    let mut has_functions = false;
    let mut affected = Vec::new();
    for function in coverage_functions(report) {
        has_functions = true;
        let status = function
            .get("status")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("unknown");
        if matches!(
            status,
            "checked_direct"
                | "checked_via_factory"
                | "checked_via_caller"
                | "checked_via_authoritative_test"
        ) {
            checked += 1;
            continue;
        }
        if status.starts_with("reached_") {
            reached_only += 1;
        } else if status.starts_with("skipped_") {
            skipped += 1;
        } else if status == "blocked_module_load" {
            blocked += 1;
        }
        let (action, guidance) = surface_action(status);
        affected.push(serde_json::json!({
            "function": function.get("function"),
            "line": function.get("line"),
            "status": status,
            "required": function.get("required").and_then(serde_json::Value::as_bool).unwrap_or(false),
            "reason": function.get("reason"),
            "recommended_action": action,
            "guidance": guidance,
        }));
    }
    // Reports produced before callable details were retained may have only
    // counts. Do not fill missing credit from authoritative-test stage status.
    if !has_functions {
        checked = report.summary.coverage.behaviorally_checked;
        reached_only = report.summary.coverage.reached_only;
        skipped = report.summary.coverage.skipped;
        blocked = report.summary.coverage.blocked;
        for counts in report
            .stages
            .iter()
            .filter(|stage| stage.name == "coverage")
            .filter_map(|stage| stage.detail.as_ref()?.get("counts")?.as_object())
        {
            checked = counts
                .iter()
                .filter(|(key, _)| key.starts_with("checked_"))
                .map(|(_, value)| value.as_u64().unwrap_or(0) as usize)
                .sum();
            reached_only = counts
                .iter()
                .filter(|(key, _)| key.starts_with("reached_"))
                .map(|(_, value)| value.as_u64().unwrap_or(0) as usize)
                .sum();
            skipped = counts
                .iter()
                .filter(|(key, _)| key.starts_with("skipped_"))
                .map(|(_, value)| value.as_u64().unwrap_or(0) as usize)
                .sum();
            blocked = counts
                .get("blocked_module_load")
                .and_then(serde_json::Value::as_u64)
                .unwrap_or(0) as usize;
        }
    }
    let actionable = affected
        .iter()
        .any(|surface| surface["recommended_action"] != "none");
    let no_inputs_reached = report.summary.coverage.no_inputs_reached;
    let status = if checked == 0 {
        "zero"
    } else if actionable
        || no_inputs_reached > 0
        || report.summary.coverage.required > report.summary.coverage.behaviorally_checked
    {
        "partial"
    } else {
        "checked"
    };
    let (action, guidance) = if status == "checked" {
        (
            "none",
            "Checking credit is limited to the attributed callable surfaces.",
        )
    } else if blocked > 0 {
        surface_action("blocked_module_load")
    } else if affected
        .iter()
        .any(|surface| surface["recommended_action"] == "add_constructor_recipe")
    {
        surface_action("skipped_method")
    } else {
        surface_action("reached_direct")
    };
    let message = if checked == 0 {
        format!("Zero callable surfaces behaviorally checked; {reached_only} reached-only, {skipped} skipped, {blocked} module-load blocked, {no_inputs_reached} with no inputs reached. {guidance}")
    } else {
        format!("{checked} callable surfaces behaviorally checked; {reached_only} reached-only, {skipped} skipped, {blocked} module-load blocked, {no_inputs_reached} with no inputs reached. {guidance}")
    };
    serde_json::json!({
        "status": status,
        "reason": match status {
            "zero" => "no_behavioral_checks",
            "partial" => "unchecked_surfaces",
            _ => "attributed_behavioral_checks",
        },
        "checked": checked,
        "reached_only": reached_only,
        "skipped": skipped,
        "blocked": blocked,
        "no_inputs_reached": no_inputs_reached,
        "affected_surfaces": affected,
        "recommended_action": action,
        "guidance": guidance,
        "message": message,
    })
}

fn minimal_plan_counts(detail: &serde_json::Value) -> serde_json::Value {
    let plan = detail
        .get("verification_plan")
        .unwrap_or(&serde_json::Value::Null);
    let parameter_domains = plan
        .get("parameter_domains")
        .and_then(|value| value.as_array())
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    let inputs = plan
        .get("inputs")
        .and_then(|value| value.as_array())
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    let mut source_kind_counts = serde_json::Map::new();
    for parameter in parameter_domains {
        for source in parameter
            .get("sources")
            .and_then(|value| value.as_array())
            .map(Vec::as_slice)
            .unwrap_or(&[])
        {
            if let Some(kind) = source.get("kind").and_then(|value| value.as_str()) {
                let count = source_kind_counts
                    .get(kind)
                    .and_then(|value| value.as_u64())
                    .unwrap_or(0);
                source_kind_counts.insert(kind.to_string(), serde_json::Value::from(count + 1));
            }
        }
    }
    serde_json::json!({
        "domain_param_count": parameter_domains.len(),
        "closed_domain_param_count": parameter_domains.iter().filter(|parameter| parameter.get("closed").and_then(|value| value.as_bool()).unwrap_or(false)).count(),
        "valid_case_count": inputs.iter().filter(|input| input.get("classification").and_then(|value| value.as_str()) == Some("valid")).count(),
        "invalid_case_count": inputs.iter().filter(|input| input.get("classification").and_then(|value| value.as_str()) == Some("invalid")).count(),
        "source_kind_counts": source_kind_counts,
    })
}

fn minimal_stage_view(stage: &VerificationStage) -> serde_json::Value {
    let mut value = serde_json::json!({
        "name": stage.name,
        "status": stage.status,
        "duration_ms": stage.duration_ms,
    });
    if let Some(message) = &stage.message {
        let cleaned = strip_internal_protocol_lines(message);
        if !cleaned.is_empty() {
            value["message"] =
                serde_json::Value::String(clip_report_text(&cleaned, MAX_REPORT_MESSAGE_CHARS));
        }
    }
    if let Some(detail) = &stage.detail {
        let trimmed = match stage.name.as_str() {
            "complexity" => Some(serde_json::json!({
                "threshold": detail.get("threshold").cloned().unwrap_or(serde_json::Value::Null),
                "metric": detail.get("metric").cloned().unwrap_or(serde_json::Value::Null),
                "checked_functions": detail.get("checked_functions").cloned().unwrap_or(serde_json::Value::Null),
                "diff_scoped": detail.get("diff_scoped").cloned().unwrap_or(serde_json::Value::Null),
                "violations": detail.get("violations").cloned().unwrap_or_else(|| serde_json::json!([])),
                "suppressed_violations": detail.get("suppressed_violations").cloned().unwrap_or_else(|| serde_json::json!([])),
                "source_directive_functions": detail.get("source_directive_functions").cloned().unwrap_or_else(|| serde_json::json!([])),
                "source_directive_suppression_count": detail.get("source_directive_suppression_count").cloned().unwrap_or_else(|| serde_json::Value::from(0)),
            })),
            "coverage" => Some(serde_json::json!({
                "counts": detail.get("counts").cloned().unwrap_or(serde_json::json!({})),
                "functions": detail.get("functions").cloned().unwrap_or_else(|| serde_json::json!([])),
                "no_inputs_reached": detail.get("no_inputs_reached").cloned().unwrap_or_else(|| serde_json::Value::from(0)),
                "diff_scoped": detail.get("diff_scoped").cloned().unwrap_or(serde_json::Value::Null),
                "seed_input_count": detail.get("seed_input_count").cloned().unwrap_or_else(|| serde_json::Value::from(0)),
                "seeded_functions": detail.get("seeded_functions").cloned().unwrap_or_else(|| serde_json::Value::from(0)),
                "seed_sources": detail.get("seed_sources").cloned().unwrap_or_else(|| serde_json::json!([])),
                "inferred_context_properties": detail.get("inferred_context_properties").cloned().unwrap_or_else(|| serde_json::json!({})),
                "plan": minimal_plan_counts(detail),
            })),
            // The reviewed contract protocol owns its replay and admitted-domain
            // metadata; omit raw process stdout/stderr blobs in minimal views.
            "contract" => {
                let mut compact = detail.clone();
                if let Some(object) = compact.as_object_mut() {
                    object.remove("stdout");
                    object.remove("stderr");
                }
                Some(compact)
            }
            "execute" => {
                let (findings, active_omitted) = bounded_minimal_findings(detail.get("findings"));
                let (suppressed_findings, suppressed_omitted) =
                    bounded_minimal_findings(detail.get("suppressed_findings"));
                let truncated = active_omitted > 0 || suppressed_omitted > 0;
                Some(serde_json::json!({
                    "runtime": detail.get("runtime").cloned().unwrap_or(serde_json::Value::Null),
                    "skipped": detail.get("skipped").cloned().unwrap_or(serde_json::Value::Bool(false)),
                    "reason": detail.get("reason").cloned().unwrap_or(serde_json::Value::Null),
                    "generated_cases": detail.get("generated_cases").cloned().unwrap_or(serde_json::Value::Null),
                    "valid_invocations": detail.get("valid_invocations").cloned().unwrap_or_else(|| serde_json::Value::from(0)),
                    "evaluated_oracles": detail.get("evaluated_oracles").cloned().unwrap_or_else(|| serde_json::Value::from(0)),
                    "no_inputs_reached": detail.get("no_inputs_reached").cloned().unwrap_or_else(|| serde_json::Value::from(0)),
                    "findings": findings,
                    "suppressed_findings": suppressed_findings,
                    "findings_summary": detail.get("findings_summary").cloned().unwrap_or_else(|| serde_json::json!({})),
                    "plan": minimal_plan_counts(detail),
                    "truncated": truncated,
                    "findings_omitted": {
                        "active": active_omitted,
                        "suppressed": suppressed_omitted,
                    },
                }))
            }
            "test_quality" => Some(serde_json::json!({
                "experimental": false,
                "mode": "advisory",
                "max_mutants": detail.get("max_mutants").cloned().unwrap_or_else(|| serde_json::Value::from(0)),
                "baseline_eligible": detail.get("baseline_eligible").cloned().unwrap_or(serde_json::Value::Bool(false)),
                "counts": detail.get("counts").cloned().unwrap_or_else(|| serde_json::json!({})),
                "mutants": detail.get("mutants").cloned().unwrap_or_else(|| serde_json::json!([])),
                "coupling_findings": detail.get("coupling_findings").cloned().unwrap_or_else(|| serde_json::json!([])),
                "planning_error": detail.get("planning_error").cloned().unwrap_or(serde_json::Value::Null),
                "coupling_error": detail.get("coupling_error").cloned().unwrap_or(serde_json::Value::Null),
            })),
            "lint" => {
                let diagnostics = detail
                    .get("diagnostics")
                    .and_then(serde_json::Value::as_array);
                let runner_diagnostics = detail
                    .get("runner_diagnostics")
                    .and_then(serde_json::Value::as_array);
                let diagnostics_omitted = diagnostics
                    .map(|items| items.len().saturating_sub(MAX_MINIMAL_LINT_DIAGNOSTICS))
                    .unwrap_or(0);
                let runner_omitted = runner_diagnostics
                    .map(|items| items.len().saturating_sub(MAX_MINIMAL_LINT_DIAGNOSTICS))
                    .unwrap_or(0);
                Some(serde_json::json!({
                    "diagnostics": diagnostics
                        .map(|items| items.iter().take(MAX_MINIMAL_LINT_DIAGNOSTICS).cloned().collect::<Vec<_>>())
                        .unwrap_or_default(),
                    "runner_diagnostics": runner_diagnostics
                        .map(|items| items.iter().take(MAX_MINIMAL_LINT_DIAGNOSTICS).cloned().collect::<Vec<_>>())
                        .unwrap_or_default(),
                    "diagnostics_omitted": diagnostics_omitted,
                    "runner_diagnostics_omitted": runner_omitted,
                    "truncated": diagnostics_omitted > 0 || runner_omitted > 0,
                    "runner_failed": detail.get("runner_failed").cloned().unwrap_or(serde_json::Value::Bool(false)),
                    "unavailable": detail.get("unavailable").cloned().unwrap_or(serde_json::Value::Bool(false)),
                }))
            }
            "portability" => Some(serde_json::json!({
                "reason": detail.get("reason").cloned().unwrap_or(serde_json::Value::Null),
                "failing_imports": detail.get("failing_imports").cloned().unwrap_or_else(|| serde_json::json!([])),
                "fix_hint": detail.get("fix_hint").cloned().unwrap_or(serde_json::Value::Null),
                "suppressed": detail.get("suppressed").cloned().unwrap_or(serde_json::Value::Bool(false)),
                "repo_runtime": detail.get("repo_runtime").cloned().unwrap_or(serde_json::Value::Null),
                "node_result": serde_json::json!({
                    "stderr": detail
                        .get("node_result")
                        .and_then(|node| node.get("stderr"))
                        .and_then(serde_json::Value::as_str)
                        .map(|stderr| serde_json::Value::String(clip_report_text(
                            &strip_internal_protocol_lines(stderr),
                            MAX_REPORT_MESSAGE_CHARS,
                        )))
                        .unwrap_or(serde_json::Value::Null),
                }),
            })),
            _ => None,
        };
        if let Some(trimmed) = trimmed {
            value["detail"] = trimmed;
        }
    }
    value
}

pub fn report_json_value(
    report: &VerificationReport,
    report_level: ReportLevel,
) -> serde_json::Value {
    let tool = resolved_tool_provenance(&report.tool);
    let mut value = match report_level {
        ReportLevel::Minimal => serde_json::json!({
            "schema_version": report.schema_version,
            "tool": tool,
            "candidate": report.candidate,
            "verdict": report.verdict,
            "strength": report.strength,
            "summary": report.summary,
            "diagnostics": report.diagnostics,
            "diagnostics_summary": report.diagnostics_summary,
            "report_path": report.report_path,
            "stages": report
                .stages
                .iter()
                .map(minimal_stage_view)
                .collect::<Vec<_>>(),
        }),
        ReportLevel::Full => {
            let mut full = serde_json::to_value(report).unwrap_or_else(|_| serde_json::json!({}));
            full["tool"] = serde_json::to_value(&tool).unwrap_or_else(|_| serde_json::json!({}));
            full
        }
    };
    value["behavioral_checking"] = behavioral_checking_summary(report);
    sanitize_report_value(&mut value);
    value
}

fn clip_human(text: &str, limit: usize) -> String {
    let sanitized = sanitize_report_text(text);
    let collapsed = sanitized.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.chars().count() <= limit {
        return collapsed;
    }
    let clipped: String = collapsed.chars().take(limit).collect();
    format!("{clipped}...")
}

fn human_number(detail: &serde_json::Value, key: &str) -> usize {
    detail
        .get(key)
        .and_then(|value| value.as_u64())
        .unwrap_or(0) as usize
}

#[derive(Debug, Clone, Copy, Default, Serialize, PartialEq, Eq)]
pub struct TestQualitySummary {
    pub planned: usize,
    pub killed: usize,
    pub survived: usize,
    pub invalid: usize,
    pub blocked: usize,
    pub no_coverage: usize,
    pub unjudged: usize,
    pub coupling: usize,
}

impl TestQualitySummary {
    pub fn add(&mut self, other: Self) {
        self.planned += other.planned;
        self.killed += other.killed;
        self.survived += other.survived;
        self.invalid += other.invalid;
        self.blocked += other.blocked;
        self.no_coverage += other.no_coverage;
        self.unjudged = self.invalid + self.blocked + self.no_coverage;
        self.coupling += other.coupling;
    }
}

pub fn test_quality_summary(report: &VerificationReport) -> Option<TestQualitySummary> {
    let detail = report
        .stages
        .iter()
        .find(|stage| stage.name == "test_quality")?
        .detail
        .as_ref()?;
    let counts = detail.get("counts");
    let count = |key: &str| {
        counts
            .and_then(|counts| counts.get(key))
            .and_then(serde_json::Value::as_u64)
            .and_then(|value| usize::try_from(value).ok())
            .unwrap_or(0)
    };
    let invalid = count("invalid");
    let blocked = count("blocked");
    let no_coverage = count("no_coverage");
    Some(TestQualitySummary {
        planned: count("planned"),
        killed: count("killed"),
        survived: count("survived"),
        invalid,
        blocked,
        no_coverage,
        unjudged: invalid + blocked + no_coverage,
        coupling: detail
            .get("coupling_findings")
            .and_then(serde_json::Value::as_array)
            .map(Vec::len)
            .unwrap_or(0),
    })
}
fn stage_status_text(status: StageStatus) -> &'static str {
    match status {
        StageStatus::Passed => "PASS",
        StageStatus::Failed => "FAIL",
        StageStatus::Inconclusive => "INCONCLUSIVE",
        StageStatus::Advisory => "ADVISORY",
        StageStatus::Skipped => "SKIPPED",
    }
}

fn format_human_contract_value(value: &serde_json::Value, prefix_returned: bool) -> String {
    if let Some(text) = value.as_str() {
        return text.to_string();
    }
    if let Some(object) = value.as_object() {
        if object.len() == 1 {
            if let Some(inner) = object.get("value") {
                return if prefix_returned {
                    format!("returned {inner}")
                } else {
                    inner.to_string()
                };
            }
        }
        if let Some(err) = object.get("error").and_then(serde_json::Value::as_object) {
            let err_type = err
                .get("type")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("Error");
            let err_msg = err
                .get("message")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("")
                .trim();
            return if err_msg.is_empty() {
                err_type.to_string()
            } else {
                format!("{err_type}: {err_msg}")
            };
        }
    }
    value.to_string()
}

pub fn report_human_summary(report: &VerificationReport) -> String {
    let mut out = String::new();
    let checking = behavioral_checking_summary(report);
    if checking["status"] != "checked" {
        let _ = writeln!(
            out,
            "Behavioral checking: {}",
            clip_human(checking["message"].as_str().unwrap_or_default(), 1_000)
        );
        if let Some(surfaces) = checking["affected_surfaces"].as_array() {
            for surface in surfaces {
                let _ = writeln!(
                    out,
                    "  {}:{} [{}] -> {}",
                    clip_human(surface["function"].as_str().unwrap_or("<unknown>"), 160),
                    surface["line"].as_u64().unwrap_or(0),
                    surface["status"].as_str().unwrap_or("unknown"),
                    surface["recommended_action"]
                        .as_str()
                        .unwrap_or("add_reviewed_contract"),
                );
            }
        }
    }
    let _ = writeln!(out, "Overall: {:?} ({:?})", report.verdict, report.strength);
    if let Some(path) = &report.report_path {
        let _ = writeln!(out, "Report Path: {path}");
    }

    let summary = &report.summary;
    let _ = writeln!(
        out,
        "Coverage: {} checked, {} reached-only, {} skipped, {} no-input surfaces, {} module-load blocked ({} analyzed)",
        checking["checked"],
        checking["reached_only"],
        checking["skipped"],
        checking["no_inputs_reached"],
        checking["blocked"],
        summary.functions_analyzed
    );
    let _ = writeln!(
        out,
        "Execute: {} findings ({} gating, {} advisory, {} suppressed)",
        summary.findings.total,
        summary.findings.gating,
        summary.findings.advisory,
        summary.findings.suppressed
    );
    let _ = writeln!(
        out,
        "Lint: {} issues, {} runner failures",
        summary.lint_issues, summary.lint_runner_failures
    );
    let _ = writeln!(
        out,
        "Complexity: {} violations, {} suppressed",
        summary.complexity_violations, summary.suppressed_complexity_violations
    );
    if !report.diagnostics.is_empty() {
        let _ = writeln!(out, "Diagnostics: {}", report.diagnostics.len());
        for diagnostic in &report.diagnostics {
            let _ = writeln!(
                out,
                "  {:?}/{:?} ({:?}, {:?}): {}",
                diagnostic.domain,
                diagnostic.kind,
                diagnostic.component,
                diagnostic.impact,
                clip_human(&strip_internal_protocol_lines(&diagnostic.message), 160)
            );
        }
    } else if report.verdict == VerificationVerdict::Inconclusive {
        let fallback = checking["message"]
            .as_str()
            .filter(|message| !message.trim().is_empty())
            .unwrap_or(
                "Verification ended inconclusive without completing required behavioral checks.",
            );
        let _ = writeln!(out, "Inconclusive: {}", clip_human(fallback, 240));
    }

    let _ = writeln!(out);
    let _ = writeln!(out, "Stages:");
    for stage in &report.stages {
        let mut extra = String::new();
        if let Some(detail) = &stage.detail {
            match stage.name.as_str() {
                "contract" => {
                    extra = format!(
                        "valid_invocations={}, evaluated_oracles={}",
                        human_number(detail, "valid_invocations"),
                        human_number(detail, "evaluated_oracles"),
                    );
                }
                "execute" => {
                    let crash = execute_severity_count(detail, "crash");
                    let property = execute_severity_count(detail, "property_violation");
                    let no_inputs = human_number(detail, "no_inputs_reached");
                    extra = format!("crash={crash}, property={property}, no_inputs={no_inputs}");
                }
                "coverage" => {
                    let counts = detail.get("counts").cloned().unwrap_or_default();
                    let checked = [
                        "checked_direct",
                        "checked_via_factory",
                        "checked_via_caller",
                        "checked_via_authoritative_test",
                    ]
                    .iter()
                    .map(|key| {
                        counts
                            .get(*key)
                            .and_then(|value| value.as_u64())
                            .unwrap_or(0)
                    })
                    .sum::<u64>();
                    let factory = counts
                        .get("checked_via_factory")
                        .and_then(|value| value.as_u64())
                        .unwrap_or(0);
                    let reached = counts
                        .as_object()
                        .map(|counts| {
                            counts
                                .iter()
                                .filter(|(key, _)| key.starts_with("reached_"))
                                .map(|(_, value)| value.as_u64().unwrap_or(0))
                                .sum::<u64>()
                        })
                        .unwrap_or(0);
                    let skipped = counts
                        .as_object()
                        .map(|obj| {
                            obj.iter()
                                .filter(|(key, _)| key.starts_with("skipped_"))
                                .map(|(_, value)| value.as_u64().unwrap_or(0))
                                .sum()
                        })
                        .unwrap_or(0);
                    let blocked = human_number(&counts, "blocked_module_load");
                    let no_inputs = human_number(detail, "no_inputs_reached");
                    extra = format!("checked={checked}, factory={factory}, reached_only={reached}, skipped={skipped}, blocked={blocked}, no_inputs={no_inputs}");
                }
                "test_quality" => {
                    let quality = test_quality_summary(report).unwrap_or_default();
                    extra = format!(
                        "planned={}, killed={}, survived={}, unjudged={}, coupling={}",
                        quality.planned,
                        quality.killed,
                        quality.survived,
                        quality.unjudged,
                        quality.coupling
                    );
                }
                "lint" => {
                    let issues = detail
                        .get("diagnostics")
                        .and_then(|value| value.as_array())
                        .map(|arr| arr.len())
                        .unwrap_or(0);
                    let runner_failures = detail
                        .get("runner_diagnostics")
                        .and_then(|value| value.as_array())
                        .map(|arr| arr.len())
                        .unwrap_or(0);
                    let unavailable = detail
                        .get("unavailable")
                        .and_then(|value| value.as_bool())
                        .unwrap_or(false);
                    extra = format!(
                        "issues={issues}, runner_failures={runner_failures}, unavailable={unavailable}"
                    );
                }
                "complexity" => {
                    let violations = detail
                        .get("violations")
                        .and_then(|value| value.as_array())
                        .map(|arr| arr.len())
                        .unwrap_or(0);
                    let threshold = human_number(detail, "threshold");
                    extra = format!("violations={violations}, threshold={threshold}");
                }
                _ => {}
            }
        }
        let status = if stage.name == "coverage"
            && stage.status == StageStatus::Passed
            && checking["status"] == "zero"
        {
            "NOT_CHECKED"
        } else {
            stage_status_text(stage.status)
        };
        let _ = if extra.is_empty() {
            writeln!(
                out,
                "  {:<12} {:<4} {:>5} ms",
                stage.name, status, stage.duration_ms
            )
        } else {
            writeln!(
                out,
                "  {:<12} {:<4} {:>5} ms  {}",
                stage.name, status, stage.duration_ms, extra
            )
        };
        if let Some(message) = &stage.message {
            let cleaned = strip_internal_protocol_lines(message);
            if !cleaned.is_empty() {
                let _ = writeln!(out, "    {}", clip_human(&cleaned, 160));
            }
        }
    }

    if let Some(complexity_stage) = report
        .stages
        .iter()
        .find(|stage| stage.name == "complexity")
    {
        if let Some(violations) = complexity_stage
            .detail
            .as_ref()
            .and_then(|detail| detail.get("violations"))
            .and_then(|value| value.as_array())
        {
            if !violations.is_empty() {
                let _ = writeln!(out);
                let _ = writeln!(out, "Top Complexity Offenders:");
                for (idx, violation) in violations.iter().take(5).enumerate() {
                    let function = violation
                        .get("function")
                        .and_then(|value| value.as_str())
                        .unwrap_or("<unknown>");
                    let line = violation
                        .get("line")
                        .and_then(|value| value.as_u64())
                        .unwrap_or(0);
                    let cyclomatic = violation
                        .get("complexity")
                        .and_then(|value| value.as_u64())
                        .unwrap_or(0);
                    let cognitive = violation
                        .get("cognitive_complexity")
                        .and_then(|value| value.as_u64())
                        .unwrap_or(0);
                    let _ = writeln!(
                        out,
                        "  {}. {} (line {}) cyclomatic={} cognitive={}",
                        idx + 1,
                        function,
                        line,
                        cyclomatic,
                        cognitive
                    );
                }
            }
        }
    }

    if let Some(execute_stage) = report.stages.iter().find(|stage| stage.name == "execute") {
        if let Some(failures) = execute_stage
            .detail
            .as_ref()
            .and_then(|detail| detail.get("findings"))
            .and_then(|value| value.as_array())
        {
            if !failures.is_empty() {
                let _ = writeln!(out);
                let _ = writeln!(out, "Top Execute Findings:");
                for (idx, failure) in failures.iter().take(5).enumerate() {
                    let function = finding_function_name(failure);
                    let severity = failure
                        .get("severity")
                        .and_then(|value| value.as_str())
                        .unwrap_or("unknown");
                    let occurrences = failure
                        .get("occurrences")
                        .and_then(|value| value.as_u64())
                        .unwrap_or(1);
                    let message = failure
                        .get("message")
                        .and_then(|value| value.as_str())
                        .unwrap_or("");
                    if occurrences > 1 {
                        let _ = writeln!(
                            out,
                            "  {}. {} [{}] ({occurrences}x) {}",
                            idx + 1,
                            function,
                            severity,
                            clip_human(message, 140)
                        );
                    } else {
                        let _ = writeln!(
                            out,
                            "  {}. {} [{}] {}",
                            idx + 1,
                            function,
                            severity,
                            clip_human(message, 140)
                        );
                    }
                }
            }
        }
    }

    if let Some(contract_stage) = report.stages.iter().find(|stage| stage.name == "contract") {
        if let Some(failure) = contract_stage
            .detail
            .as_ref()
            .and_then(|detail| detail.get("failure"))
            .filter(|value| value.is_object())
        {
            let path = failure
                .get("path")
                .and_then(|value| value.as_str())
                .unwrap_or("<unknown>");
            let oracle = failure
                .get("oracle")
                .and_then(|value| value.as_str())
                .unwrap_or("unknown");
            let args = failure
                .get("args")
                .map(serde_json::Value::to_string)
                .unwrap_or_else(|| "[]".into());
            let _ = writeln!(out);
            let _ = writeln!(out, "Contract Failure:");
            let _ = writeln!(
                out,
                "  {} args={} [oracle={}]",
                clip_human(path, 120),
                clip_human(&args, 180),
                clip_human(oracle, 40)
            );
            if let Some(expected) = failure.get("expected") {
                let expected_text = format_human_contract_value(expected, false);
                let _ = writeln!(out, "  Expected: {}", clip_human(&expected_text, 180));
            }
            if let Some(actual) = failure.get("actual") {
                let actual_text = format_human_contract_value(actual, oracle == "must_raise");
                let _ = writeln!(out, "  Actual:   {}", clip_human(&actual_text, 180));
            }
            if let Some(reason) = failure.get("reason").and_then(|value| value.as_str()) {
                if !reason.trim().is_empty() {
                    let _ = writeln!(out, "  Reason:   {}", clip_human(reason, 200));
                }
            }
        }
    }

    out.trim_end().to_string()
}

fn set_repro_commands(value: &mut serde_json::Value, report_path: &str) {
    match value {
        serde_json::Value::Object(map) => {
            let finding_id = map
                .get("id")
                .and_then(|value| value.as_str())
                .map(ToOwned::to_owned);
            if let (Some(finding_id), Some(repro)) = (
                finding_id,
                map.get_mut("repro").and_then(|value| value.as_object_mut()),
            ) {
                repro.insert(
                    "command".into(),
                    serde_json::Value::String(format!(
                        "court-jester replay --report {report_path} --finding {finding_id}"
                    )),
                );
            }
            for child in map.values_mut() {
                set_repro_commands(child, report_path);
            }
        }
        serde_json::Value::Array(items) => {
            for child in items {
                set_repro_commands(child, report_path);
            }
        }
        _ => {}
    }
}

pub(super) fn write_report(
    output_dir: &str,
    report: &VerificationReport,
    source_file: Option<&str>,
    language: &Language,
    report_level: ReportLevel,
) -> Option<String> {
    use chrono::Utc;

    let _ = std::fs::create_dir_all(output_dir);
    let total_duration = report
        .stages
        .iter()
        .map(|stage| stage.duration_ms)
        .sum::<u64>();

    let now = Utc::now();
    let timestamp = now.format("%Y-%m-%dT%H:%M:%SZ").to_string();
    let file_timestamp = now.format("%Y%m%dT%H%M%SZ").to_string();

    let persisted = PersistedReport {
        schema_version: REPORT_SCHEMA_VERSION,
        tool: resolved_tool_provenance(&report.tool),
        candidate: report.candidate.clone(),
        meta: ReportMeta {
            source_file: source_file.map(|s| s.to_string()),
            language: format!("{:?}", language).to_lowercase(),
            timestamp,
            duration_ms: total_duration,
        },
        stages: match report_level {
            ReportLevel::Full => report.stages.clone(),
            ReportLevel::Minimal => report
                .stages
                .iter()
                .filter_map(|stage| serde_json::from_value(minimal_stage_view(stage)).ok())
                .collect(),
        },
        verdict: report.verdict,
        strength: report.strength,
        summary: report.summary.clone(),
        diagnostics: report.diagnostics.clone(),
        diagnostics_summary: report.diagnostics_summary.clone(),
    };
    let basename = source_file
        .map(|s| {
            std::path::Path::new(s)
                .file_stem()
                .and_then(|os| os.to_str())
                .unwrap_or("inline")
                .to_string()
        })
        .unwrap_or_else(|| "inline".to_string());

    // Claim an independent staging file, then publish without clobbering another
    // run's evidence. Timestamps and source basenames are not unique identities.
    let mut staging = tempfile::Builder::new()
        .prefix(".report-")
        .suffix(".tmp")
        .tempfile_in(output_dir)
        .ok()?;
    let nonce = staging
        .path()
        .file_stem()?
        .to_str()?
        .strip_prefix(".report-")?;
    let filename = format!("{file_timestamp}-{basename}-{nonce}.json");
    let path = std::path::Path::new(output_dir).join(&filename);

    let mut json_value = serde_json::to_value(&persisted).ok()?;
    json_value["behavioral_checking"] = behavioral_checking_summary(report);
    set_repro_commands(&mut json_value, path.to_string_lossy().as_ref());
    sanitize_report_value(&mut json_value);

    use std::io::Write;
    let json = serde_json::to_string_pretty(&json_value).ok()?;
    staging.write_all(json.as_bytes()).ok()?;
    staging.as_file().sync_all().ok()?;
    staging.persist_noclobber(&path).ok()?;
    Some(path.to_string_lossy().into_owned())
}
