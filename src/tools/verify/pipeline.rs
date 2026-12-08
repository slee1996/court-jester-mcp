//! Top-level verification pipeline orchestrating parse, static, execution, and test stages.

use std::time::Instant;

use crate::tools::{analyze, diff, lint};
use crate::types::*;

use super::authoritative::{
    authoritative_test_stage, build_tests_only_coverage_stage, reconcile_authoritative_coverage,
    run_authoritative_test,
};
use super::contract;
use super::decisions::build_report;
use super::execute_stage::{run_generated_execute_stage, skipped_execute_stage};
use super::project_adapters::{
    parse_suppressions, project_adapter_contract, split_complexity_violations, SuppressionsFile,
};
use super::reporting::write_report;
use super::seeds::discover_seed_files;
use super::test_quality_stage::{
    ensure_test_quality_stage, run_test_quality_stage, test_quality_functions,
};
use super::{resolve_verification_contexts, test_timeout, VerifyOptions};

fn finalize_report(
    mut report: VerificationReport,
    output_dir: Option<&str>,
    source_file: Option<&str>,
    language: &Language,
    report_level: ReportLevel,
) -> VerificationReport {
    if let Some(dir) = output_dir {
        report.report_path = write_report(dir, &report, source_file, language, report_level);
    }
    report
}

fn run_complexity_stage(
    code: &str,
    language: &Language,
    analysis: &AnalysisResult,
    suppressions: &SuppressionsFile,
    candidate_source_file: Option<&str>,
    opts: &VerifyOptions<'_>,
    threshold: usize,
) -> VerificationStage {
    let start = Instant::now();
    let (functions_checked, diff_scoped) = if let Some(diff_str) = opts.diff {
        let changed_ranges = candidate_source_file
            .map(|path| diff::parse_changed_lines_for_file(diff_str, path))
            .unwrap_or_else(|| diff::parse_changed_lines(diff_str));
        (
            analyze::filter_changed_functions(analysis, &changed_ranges),
            true,
        )
    } else {
        (analysis.functions.clone(), false)
    };
    let (violations, suppressed_violations, source_directive_functions) =
        split_complexity_violations(
            analyze::check_complexity_threshold_for_functions_with_metric(
                &functions_checked,
                threshold,
                opts.complexity_metric,
            ),
            suppressions,
            candidate_source_file,
            code,
            language,
        );
    let complexity_ms = start.elapsed().as_millis() as u64;
    let complexity_ok = violations.is_empty();
    VerificationStage {
        name: "complexity".into(),
        status: if complexity_ok {
            StageStatus::Passed
        } else {
            StageStatus::Failed
        },
        duration_ms: complexity_ms,
        detail: Some(serde_json::json!({
            "violations": serde_json::to_value(&violations).unwrap(),
            "suppressed_violations": serde_json::to_value(&suppressed_violations).unwrap(),
            "threshold": threshold,
            "metric": serde_json::to_value(opts.complexity_metric).unwrap(),
            "checked_functions": functions_checked.len(),
            "diff_scoped": diff_scoped,
            "complexity_ok": complexity_ok,
            "suppression_source": opts.suppression_source,
            "source_directive_functions": serde_json::to_value(&source_directive_functions).unwrap(),
            "source_directive_suppression_count": source_directive_functions.len(),
        })),
        message: (!complexity_ok).then(|| {
            format!(
                "{} function(s) exceed complexity threshold {}",
                violations.len(),
                threshold,
            )
        }),
    }
}

async fn run_lint_stage(
    code: &str,
    language: &Language,
    candidate_project_dir: &str,
    candidate_source_file: Option<&str>,
    candidate_virtual_file_path: Option<&str>,
    opts: &VerifyOptions<'_>,
) -> VerificationStage {
    let start = Instant::now();
    let mut lint_result = lint::lint_with_options(
        code,
        language,
        lint::LintOptions {
            source_file: candidate_source_file,
            project_dir: Some(candidate_project_dir),
            config_path: opts.lint_config_path,
            virtual_file_path: candidate_virtual_file_path,
        },
    )
    .await;
    let lint_ms = start.elapsed().as_millis() as u64;

    // Filter out false positives only when linting anonymous inline snippets.
    if candidate_source_file.is_none() && candidate_virtual_file_path.is_none() {
        lint_result.diagnostics.retain(|d| {
            !matches!(
                d.rule.as_str(),
                "lint/correctness/noUnusedVariables" | "F401" | "F841"
            )
        });
    }

    let lint_runner_failed = lint_result.runner_failed;
    VerificationStage {
        name: "lint".into(),
        status: StageStatus::Advisory,
        duration_ms: lint_ms,
        detail: Some(serde_json::to_value(&lint_result).unwrap()),
        message: lint_runner_failed.then_some(lint_result.error).flatten(),
    }
}

pub(super) async fn verify_impl(
    code: &str,
    language: &Language,
    opts: VerifyOptions<'_>,
    reviewed_contract: Option<(&str, &crate::tools::contracts::ContractOptions)>,
) -> VerificationReport {
    let mut stages = vec![];
    let suppressions = match parse_suppressions(opts.suppressions) {
        Ok(suppressions) => suppressions,
        Err(error) => {
            stages.push(VerificationStage {
                name: "configuration".into(),
                status: StageStatus::Inconclusive,
                duration_ms: 0,
                detail: Some(serde_json::json!({
                    "diagnostic": FailureDiagnostic {
                        domain: FailureDomain::Environment,
                        kind: FailureKind::InvalidConfiguration,
                        component: DiagnosticComponent::Configuration,
                        impact: DiagnosticImpact::Blocking,
                        message: error,
                        process: None,
                        limits: None,
                    },
                    "configuration_kind": "suppressions",
                    "suppression_source": opts.suppression_source,
                })),
                message: Some("Invalid suppression configuration; verification did not run".into()),
            });
            if !opts.tests_only {
                stages.push(skipped_execute_stage(
                    "invalid_suppressions",
                    "Execution skipped because suppression configuration is invalid",
                ));
            }
            ensure_test_quality_stage(
                &mut stages,
                opts.test_quality_max_mutants,
                "Mutation campaign skipped because suppression configuration is invalid",
            );
            return finalize_report(
                build_report(stages, opts.coverage_gate, code, opts.source_file),
                opts.output_dir,
                opts.source_file,
                language,
                opts.report_level,
            );
        }
    };
    let verification_context = match resolve_verification_contexts(&opts, language) {
        Ok(context) => context,
        Err(error) => {
            stages.push(VerificationStage {
                name: "context".into(),
                status: StageStatus::Inconclusive,
                duration_ms: 0,
                detail: Some(serde_json::json!({
                    "diagnostic": {
                        "domain": "environment",
                        "kind": "context_resolution",
                        "message": error,
                    }
                })),
                message: Some("Unable to resolve source or project context".into()),
            });
            if !opts.tests_only {
                stages.push(skipped_execute_stage(
                    "context_unavailable",
                    "Execution skipped because verification context could not be resolved",
                ));
            }
            ensure_test_quality_stage(
                &mut stages,
                opts.test_quality_max_mutants,
                "Mutation campaign skipped because verification context was unavailable",
            );
            return finalize_report(
                build_report(stages, opts.coverage_gate, code, opts.source_file),
                opts.output_dir,
                opts.source_file,
                language,
                opts.report_level,
            );
        }
    };

    // All subsequent stages consume the resolved context rather than reinterpreting
    // the caller's possibly-relative paths.
    let candidate_project_dir_owned = verification_context
        .candidate
        .workspace_root
        .to_string_lossy()
        .into_owned();
    let candidate_source_file_owned = verification_context
        .candidate
        .target_source
        .source_file
        .as_ref()
        .map(|path| path.to_string_lossy().into_owned());
    let explicit_test_source_file_owned = verification_context
        .candidate
        .test_source
        .as_ref()
        .and_then(|source| source.source_file.as_ref())
        .map(|path| path.to_string_lossy().into_owned());
    let discovered_test_source_file_owned = (opts.test_code.is_none() && opts.auto_seed)
        .then(|| {
            candidate_source_file_owned
                .as_deref()
                .and_then(|source| discover_seed_files(source, language).into_iter().next())
                .map(|path| path.to_string_lossy().into_owned())
        })
        .flatten();
    let candidate_test_source_file_owned = explicit_test_source_file_owned
        .clone()
        .or(discovered_test_source_file_owned);
    let discovered_test_code_owned = opts
        .test_code
        .is_none()
        .then(|| {
            candidate_test_source_file_owned
                .as_deref()
                .and_then(|path| std::fs::read_to_string(path).ok())
        })
        .flatten();
    let effective_test_code = opts.test_code.or(discovered_test_code_owned.as_deref());
    let candidate_virtual_file_path_owned = verification_context
        .candidate
        .target_source
        .virtual_file_path
        .as_ref()
        .map(|path| path.to_string_lossy().into_owned());
    let base_project_dir_owned = verification_context
        .base
        .as_ref()
        .map(|context| context.workspace_root.to_string_lossy().into_owned());
    let base_source_file_owned = verification_context
        .base
        .as_ref()
        .and_then(|context| context.target_source.source_file.as_ref())
        .map(|path| path.to_string_lossy().into_owned());

    // Stage 1: Parse
    let start = Instant::now();
    let analysis =
        analyze::analyze_with_context(code, &verification_context.candidate.target_source);
    let parse_ms = start.elapsed().as_millis() as u64;
    if analysis.parse_error {
        let unsupported = analysis
            .parse_diagnostics
            .iter()
            .any(|diagnostic| diagnostic.kind == "unsupported");
        let message = analysis
            .parse_diagnostics
            .first()
            .map(|diagnostic| {
                format!(
                    "{} at {}:{}",
                    diagnostic.message, diagnostic.start_line, diagnostic.start_column
                )
            })
            .unwrap_or_else(|| "Code contains syntax errors".into());
        stages.push(VerificationStage {
            name: "parse".into(),
            status: if unsupported {
                StageStatus::Inconclusive
            } else {
                StageStatus::Failed
            },
            duration_ms: parse_ms,
            detail: Some(serde_json::to_value(&analysis).unwrap()),
            message: Some(message),
        });
        if !opts.tests_only {
            stages.push(skipped_execute_stage(
                if unsupported {
                    "analysis_depth_unsupported"
                } else {
                    "parse_failed"
                },
                if unsupported {
                    "Execution skipped because source nesting exceeds the analysis safety limit"
                } else {
                    "Execution skipped because the source did not parse"
                },
            ));
        }
        ensure_test_quality_stage(
            &mut stages,
            opts.test_quality_max_mutants,
            "Mutation campaign skipped because the source did not parse",
        );
        return finalize_report(
            build_report(stages, opts.coverage_gate, code, opts.source_file),
            opts.output_dir,
            opts.source_file,
            language,
            opts.report_level,
        );
    }
    stages.push(VerificationStage {
        name: "parse".into(),
        status: StageStatus::Passed,
        duration_ms: parse_ms,
        detail: Some(serde_json::to_value(&analysis).unwrap()),
        message: None,
    });

    // Stage 2: Complexity (optional)
    if let Some(threshold) = opts.complexity_threshold {
        stages.push(run_complexity_stage(
            code,
            language,
            &analysis,
            &suppressions,
            candidate_source_file_owned.as_deref(),
            &opts,
            threshold,
        ));
    }

    // Stage 3: Lint (advisory)
    stages.push(
        run_lint_stage(
            code,
            language,
            &candidate_project_dir_owned,
            candidate_source_file_owned.as_deref(),
            candidate_virtual_file_path_owned.as_deref(),
            &opts,
        )
        .await,
    );

    let project_adapter = project_adapter_contract(&verification_context.candidate);
    let defer_generated_execution_to_project_runner =
        project_adapter.kind == ProjectAdapterKind::Nuxt && effective_test_code.is_some();

    if opts.tests_only && effective_test_code.is_none() {
        stages.push(VerificationStage {
            name: "test".into(),
            status: StageStatus::Inconclusive,
            duration_ms: 0,
            detail: None,
            message: Some("tests_only mode requires an authoritative test".into()),
        });
        ensure_test_quality_stage(
            &mut stages,
            opts.test_quality_max_mutants,
            "Mutation campaign skipped because no authoritative test was available",
        );
        return finalize_report(
            build_report(stages, opts.coverage_gate, code, opts.source_file),
            opts.output_dir,
            opts.source_file,
            language,
            opts.report_level,
        );
    }

    // Stage 4: Reviewed Contract or Synthesize + Execute
    if let Some((contract_file, contract_options)) = reviewed_contract {
        stages.extend(
            contract::run_reviewed_contract(
                code,
                language,
                &analysis,
                &verification_context,
                &opts,
                contract_file,
                contract_options,
            )
            .await,
        );
    } else if !opts.tests_only && !analysis.functions.is_empty() {
        stages.extend(
            run_generated_execute_stage(
                code,
                language,
                &analysis,
                &verification_context,
                &project_adapter,
                defer_generated_execution_to_project_runner,
                &suppressions,
                &opts,
                &candidate_project_dir_owned,
                candidate_source_file_owned.as_deref(),
                effective_test_code,
                candidate_test_source_file_owned.as_deref(),
                base_project_dir_owned.as_deref(),
                base_source_file_owned.as_deref(),
            )
            .await,
        );
    } else if !opts.tests_only {
        stages.push(skipped_execute_stage(
            "no_analyzed_functions",
            "Execution skipped because no functions were available to fuzz",
        ));
    }

    // Stage 5: Authoritative Tests & Optional Test-Quality Campaign
    if let Some(tests) = effective_test_code {
        let required_candidates =
            test_quality_functions(&analysis, candidate_source_file_owned.as_deref(), opts.diff);
        let required_functions = required_candidates.iter().collect::<Vec<_>>();
        let baseline_test = run_authoritative_test(
            code,
            tests,
            &required_functions,
            language,
            &verification_context,
            &opts,
            candidate_source_file_owned.as_deref(),
            candidate_test_source_file_owned.as_deref(),
            test_timeout(),
        )
        .await;
        stages.push(authoritative_test_stage(&baseline_test, &opts));

        if opts.tests_only {
            stages.push(build_tests_only_coverage_stage(
                &required_functions,
                &baseline_test,
                candidate_test_source_file_owned.as_deref(),
            ));
        } else {
            reconcile_authoritative_coverage(
                &mut stages,
                &baseline_test,
                candidate_test_source_file_owned.as_deref(),
            );
        }

        if opts.test_code.is_some() {
            if let Some(max_mutants) = opts.test_quality_max_mutants {
                stages.push(
                    run_test_quality_stage(
                        code,
                        tests,
                        &required_functions,
                        language,
                        &verification_context,
                        &opts,
                        candidate_source_file_owned.as_deref(),
                        candidate_test_source_file_owned.as_deref(),
                        &baseline_test,
                        max_mutants,
                    )
                    .await,
                );
            }
        }
    }

    ensure_test_quality_stage(
        &mut stages,
        opts.test_quality_max_mutants,
        "Mutation campaign skipped because no explicit authoritative test entrypoint was available",
    );
    finalize_report(
        build_report(stages, opts.coverage_gate, code, opts.source_file),
        opts.output_dir,
        opts.source_file,
        language,
        opts.report_level,
    )
}
