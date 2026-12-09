//! Advisory mutation-testing and test-coupling verification stage.

use std::path::{Path, PathBuf};
use std::time::Instant;

use crate::tools::{analyze, diff, test_quality};
use crate::types::*;

use super::authoritative::{
    run_authoritative_test, source_mode_for_path, AuthoritativeTestOutcome,
};
use super::report_text::{clipped_test_failure, sanitize_report_text};
use super::{test_timeout, VerifyOptions};

fn unqualified_function_name(name: &str) -> &str {
    name.rsplit(['.', '#']).next().unwrap_or(name)
}

pub(super) fn test_quality_functions(
    analysis: &AnalysisResult,
    source_file: Option<&str>,
    diff_text: Option<&str>,
) -> Vec<FunctionInfo> {
    let candidates = if let Some(diff_text) = diff_text {
        let ranges = source_file
            .map(|path| diff::parse_changed_lines_for_file(diff_text, path))
            .unwrap_or_else(|| diff::parse_changed_lines(diff_text));
        analyze::filter_changed_functions(analysis, &ranges)
    } else {
        analysis.functions.clone()
    };
    if diff_text.is_some() {
        let non_nested = candidates
            .into_iter()
            .filter(|function| !function.is_nested)
            .collect::<Vec<_>>();
        let bound_keys = non_nested
            .iter()
            .filter(|function| function.invocation_target.is_some())
            .map(|function| {
                (
                    function.line,
                    unqualified_function_name(&function.name).to_string(),
                )
            })
            .collect::<std::collections::HashSet<_>>();
        return non_nested
            .into_iter()
            .filter(|function| {
                function.invocation_target.is_some()
                    || !bound_keys.contains(&(
                        function.line,
                        unqualified_function_name(&function.name).to_string(),
                    ))
            })
            .collect();
    }
    candidates
        .into_iter()
        .filter(|function| {
            function.is_exported
                && !function.is_nested
                && (!function.is_method
                    || function
                        .invocation_target
                        .as_deref()
                        .is_some_and(|target| !target.trim().is_empty()))
        })
        .collect()
}

pub fn test_quality_candidate_count(
    code: &str,
    language: &Language,
    source_mode: SourceMode,
    source_file: Option<&str>,
    diff: Option<&str>,
) -> Result<usize, String> {
    let context = SourceContext {
        language: *language,
        mode: source_mode,
        source_file: source_file.map(PathBuf::from),
        virtual_file_path: None,
    };
    let analysis = analyze::analyze_with_context(code, &context);
    if analysis.parse_error {
        let message = analysis
            .parse_diagnostics
            .first()
            .map(|diagnostic| diagnostic.message.as_str())
            .unwrap_or("test-quality source analysis failed");
        return Err(sanitize_report_text(message));
    }
    let functions = test_quality_functions(&analysis, source_file, diff);
    let required_functions = functions.iter().collect::<Vec<_>>();
    let changed_ranges = diff.map(|diff_text| {
        source_file
            .map(|path| diff::parse_changed_lines_for_file(diff_text, path))
            .unwrap_or_else(|| diff::parse_changed_lines(diff_text))
    });
    test_quality::plan_mutations_prioritized(
        code,
        *language,
        source_mode,
        &required_functions,
        usize::MAX,
        changed_ranges.as_deref(),
    )
    .map(|planned| planned.len())
}

pub(super) fn skipped_test_quality_stage(
    max_mutants: usize,
    reason: impl Into<String>,
) -> VerificationStage {
    VerificationStage {
        name: "test_quality".into(),
        status: StageStatus::Skipped,
        duration_ms: 0,
        detail: Some(serde_json::json!({
            "experimental": false,
            "mode": "advisory",
            "max_mutants": max_mutants,
            "baseline_eligible": false,
            "planning_error": null,
            "counts": {
                "planned": 0,
                "killed": 0,
                "survived": 0,
                "invalid": 0,
                "blocked": 0,
                "no_coverage": 0,
            },
            "mutants": [],
            "coupling_findings": [],
            "coupling_error": null,
        })),
        message: Some(reason.into()),
    }
}

pub(super) fn ensure_test_quality_stage(
    stages: &mut Vec<VerificationStage>,
    max_mutants: Option<usize>,
    reason: &str,
) {
    if let Some(max_mutants) = max_mutants {
        if !stages.iter().any(|stage| stage.name == "test_quality") {
            stages.push(skipped_test_quality_stage(max_mutants, reason));
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn run_test_quality_stage(
    code: &str,
    tests: &str,
    required_functions: &[&FunctionInfo],
    language: &Language,
    verification_context: &VerificationContext,
    opts: &VerifyOptions<'_>,
    candidate_source_file: Option<&str>,
    candidate_test_source_file: Option<&str>,
    baseline: &AuthoritativeTestOutcome,
    max_mutants: usize,
) -> VerificationStage {
    let started = Instant::now();
    let test_source_mode = candidate_test_source_file
        .map(|path| source_mode_for_path(Path::new(path), *language))
        .unwrap_or_else(|| SourceMode::for_language(language));
    let coupling_result = test_quality::analyze_coupling(
        code,
        tests,
        *language,
        test_source_mode,
        candidate_source_file,
        candidate_test_source_file,
    );
    let (coupling_findings, coupling_error) = match coupling_result {
        Ok(findings) => (findings, None),
        Err(error) => (Vec::new(), Some(sanitize_report_text(&error))),
    };
    let mutation_functions: Vec<&FunctionInfo> = if opts.diff.is_some() && baseline.test_ok {
        let entered = required_functions
            .iter()
            .copied()
            .filter(|function| {
                baseline
                    .entered_surfaces
                    .contains(&format!("{}:{}", function.name, function.line))
            })
            .collect::<Vec<_>>();
        if entered.is_empty() {
            required_functions.to_vec()
        } else {
            entered
        }
    } else {
        required_functions.to_vec()
    };
    let required_covered = if opts.diff.is_some() {
        baseline.covered_required > 0
    } else {
        baseline.covered_required == required_functions.len()
    };
    let baseline_eligible = baseline.overlay.supported
        && baseline.test_ok
        && !baseline.has_non_target_blocker
        && required_covered
        && !mutation_functions.is_empty();
    let unsupported_overlay_reason = (!baseline.overlay.supported).then(|| {
        baseline
            .overlay
            .reason
            .clone()
            .unwrap_or_else(|| "authoritative-test instrumentation is unsupported".into())
    });
    let changed_ranges = opts.diff.map(|diff_text| {
        candidate_source_file
            .map(|path| diff::parse_changed_lines_for_file(diff_text, path))
            .unwrap_or_else(|| diff::parse_changed_lines(diff_text))
    });
    let planning_limit = if max_mutants == 0 { 1 } else { max_mutants };
    let planned = match test_quality::plan_mutations_prioritized(
        code,
        *language,
        verification_context.candidate.target_source.mode,
        &mutation_functions,
        planning_limit,
        changed_ranges.as_deref(),
    ) {
        Ok(planned) => planned,
        Err(error) => {
            let error = sanitize_report_text(&error);
            return VerificationStage {
                name: "test_quality".into(),
                status: StageStatus::Advisory,
                duration_ms: started.elapsed().as_millis() as u64,
                detail: Some(serde_json::json!({
                    "experimental": false,
                    "mode": "advisory",
                    "max_mutants": max_mutants,
                    "baseline_eligible": baseline_eligible,
                    "planning_error": error,
                    "counts": {
                        "planned": 0,
                        "killed": 0,
                        "survived": 0,
                        "invalid": 0,
                        "blocked": 0,
                        "no_coverage": 0,
                    },
                    "mutants": [],
                    "coupling_findings": coupling_findings,
                    "coupling_error": coupling_error,
                })),
                message: Some("Test-quality mutation planning failed".into()),
            };
        }
    };
    if planned.is_empty() {
        return VerificationStage {
            name: "test_quality".into(),
            status: if !baseline.overlay.supported
                || baseline.has_non_target_blocker
                || !coupling_findings.is_empty()
                || coupling_error.is_some()
            {
                StageStatus::Advisory
            } else {
                StageStatus::Skipped
            },
            duration_ms: started.elapsed().as_millis() as u64,
            detail: Some(serde_json::json!({
                "experimental": false,
                "mode": "advisory",
                "max_mutants": max_mutants,
                "baseline_eligible": baseline_eligible,
                "planning_error": null,
                "counts": {
                    "planned": 0,
                    "killed": 0,
                    "survived": 0,
                    "invalid": 0,
                    "blocked": 0,
                    "no_coverage": 0,
                },
                "mutants": [],
                "coupling_findings": coupling_findings,
                "coupling_error": coupling_error,
            })),
            message: Some("no bounded mutation candidates were available".into()),
        };
    }
    if max_mutants == 0 && !planned.is_empty() {
        return VerificationStage {
            name: "test_quality".into(),
            status: if !baseline.overlay.supported
                || baseline.has_non_target_blocker
                || !coupling_findings.is_empty()
                || coupling_error.is_some()
            {
                StageStatus::Advisory
            } else {
                StageStatus::Skipped
            },
            duration_ms: started.elapsed().as_millis() as u64,
            detail: Some(serde_json::json!({
                "experimental": false,
                "mode": "advisory",
                "max_mutants": 0,
                "baseline_eligible": baseline_eligible,
                "planning_error": null,
                "counts": {
                    "planned": 0,
                    "killed": 0,
                    "survived": 0,
                    "invalid": 0,
                    "blocked": 0,
                    "no_coverage": 0,
                },
                "mutants": [],
                "coupling_findings": coupling_findings,
                "coupling_error": coupling_error,
            })),
            message: Some("global CI mutation budget was exhausted before this file".into()),
        };
    }
    if !baseline_eligible {
        let status = if !baseline.overlay.supported
            || baseline.has_non_target_blocker
            || !coupling_findings.is_empty()
            || coupling_error.is_some()
        {
            StageStatus::Advisory
        } else {
            StageStatus::Skipped
        };
        return VerificationStage {
            name: "test_quality".into(),
            status,
            duration_ms: started.elapsed().as_millis() as u64,
            detail: Some(serde_json::json!({
                "experimental": false,
                "mode": "advisory",
                "max_mutants": max_mutants,
                "baseline_eligible": false,
                "planning_error": null,
                "counts": {
                    "planned": 0,
                    "killed": 0,
                    "survived": 0,
                    "invalid": 0,
                    "blocked": 0,
                    "no_coverage": 0,
                },
                "mutants": [],
                "coupling_findings": coupling_findings,
                "coupling_error": coupling_error,
            })),
            message: Some(if let Some(reason) = unsupported_overlay_reason {
                reason
            } else if baseline.has_non_target_blocker {
                "Mutation campaign skipped because the clean baseline was blocked by non-target test infrastructure"
                    .into()
            } else {
                "Mutation campaign skipped because the baseline test did not pass cleanly with complete target entry"
                    .into()
            }),
        };
    }

    let planned_count = planned.len();
    let mut killed = 0usize;
    let mut survived = 0usize;
    let mut invalid = 0usize;
    let mut blocked = 0usize;
    let mut no_coverage = 0usize;
    let mut observations = Vec::with_capacity(planned_count);
    for candidate in planned {
        let validated = match test_quality::validate_mutation(
            code,
            &candidate,
            &verification_context.candidate.target_source,
            &mutation_functions,
        ) {
            Ok(validated) => validated,
            Err(error) => {
                invalid += 1;
                observations.push(serde_json::json!({
                    "mutation": candidate,
                    "outcome": "invalid",
                    "validation_kind": error.kind,
                    "reason": sanitize_report_text(&error.message),
                }));
                continue;
            }
        };
        let mutated_code = validated.code;
        let mutant_functions = validated.required_functions.iter().collect::<Vec<_>>();
        let outcome = run_authoritative_test(
            &mutated_code,
            tests,
            &mutant_functions,
            language,
            verification_context,
            opts,
            candidate_source_file,
            candidate_test_source_file,
            test_timeout(),
        )
        .await;
        let entered_mutated_surface = outcome.entered_surfaces.contains(&candidate.surface_id);
        let (classification, reason) =
            if !outcome.overlay.supported || outcome.has_non_target_blocker {
                blocked += 1;
                (
                    "blocked",
                    outcome
                        .overlay
                        .reason
                        .clone()
                        .unwrap_or_else(|| "test infrastructure blocked mutant execution".into()),
                )
            } else if !entered_mutated_surface {
                no_coverage += 1;
                (
                    "no_coverage",
                    "authoritative test did not enter the mutated surface".into(),
                )
            } else if outcome.test_ok {
                survived += 1;
                (
                    "survived",
                    format!(
                        "test passed after changing `{}` to `{}`; exercise the {}",
                        candidate.original, candidate.replacement, candidate.witness
                    ),
                )
            } else {
                killed += 1;
                (
                    "killed",
                    "authoritative test failed after entering the mutated surface".into(),
                )
            };
        observations.push(serde_json::json!({
            "mutation": candidate,
            "outcome": classification,
            "reason": reason,
            "entered_mutated_surface": entered_mutated_surface,
            "test_status": if outcome.has_non_target_blocker {
                "inconclusive"
            } else if outcome.test_ok {
                "passed"
            } else {
                "failed"
            },
            "exit_code": outcome.result.exit_code,
            "timed_out": outcome.result.timed_out,
            "memory_error": outcome.result.memory_error,
            "assertion_failure": outcome.has_assertion_failure,
            "failure_excerpt": clipped_test_failure(&outcome.result),
            "duration_ms": outcome.duration_ms,
        }));
    }

    let status = if survived > 0
        || !coupling_findings.is_empty()
        || invalid > 0
        || blocked > 0
        || no_coverage > 0
    {
        StageStatus::Advisory
    } else if planned_count > 0 && killed == planned_count {
        StageStatus::Passed
    } else {
        StageStatus::Skipped
    };
    let message = if survived > 0 {
        Some(format!(
            "{survived} behavior-changing mutant{} survived the authoritative test",
            if survived == 1 { "" } else { "s" }
        ))
    } else if !coupling_findings.is_empty() {
        Some(format!(
            "{} implementation-coupling finding{} require review",
            coupling_findings.len(),
            if coupling_findings.len() == 1 {
                ""
            } else {
                "s"
            }
        ))
    } else if invalid > 0 || blocked > 0 || no_coverage > 0 {
        Some("Some mutants could not be judged by the authoritative test".into())
    } else {
        None
    };
    VerificationStage {
        name: "test_quality".into(),
        status,
        duration_ms: started.elapsed().as_millis() as u64,
        detail: Some(serde_json::json!({
            "experimental": false,
            "mode": "advisory",
            "max_mutants": max_mutants,
            "baseline_eligible": true,
            "planning_error": null,
            "counts": {
                "planned": planned_count,
                "killed": killed,
                "survived": survived,
                "invalid": invalid,
                "blocked": blocked,
                "no_coverage": no_coverage,
            },
            "mutants": observations,
            "coupling_findings": coupling_findings,
            "coupling_error": coupling_error,
        })),
        message,
    }
}
