//! Authoritative test execution, entrypoint probing, and surface coverage reconciliation.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::Instant;

use crate::tools::sandbox;
use crate::types::*;

use super::decisions::has_non_target_blocking_diagnostic;
use super::instrumentation::{
    err_execution_result, instrument_source_for_surfaces, parse_target_entered_lines,
};
use super::project_adapters::{coverage_counts, test_code_has_imports};
use super::report_text::{
    sanitize_report_text, sanitize_report_value, strip_internal_protocol_lines,
};
use super::{
    generated_harness_filename, resolve_verification_contexts, sandbox_options, VerifyOptions,
};

pub(super) struct PreparedAuthoritativeTest {
    pub(super) code: String,
    pub(super) project_dir: Option<String>,
    pub(super) source_file: Option<String>,
    pub(super) instrumented_source: Option<String>,
    pub(super) overlay: InstrumentationOverlay,
}

fn absolute_test_path(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| {
        if path.is_absolute() {
            path.to_path_buf()
        } else {
            std::env::current_dir()
                .unwrap_or_else(|_| PathBuf::from("."))
                .join(path)
        }
    })
}

fn common_test_project_root(source_file: &Path, test_source_file: &Path) -> Option<PathBuf> {
    let source_parent = source_file.parent()?;
    let test_parent = test_source_file.parent()?;
    source_parent
        .ancestors()
        .find(|candidate| candidate.parent().is_some() && test_parent.starts_with(candidate))
        .map(Path::to_path_buf)
}

fn inferred_test_project_root(
    project_dir: Option<&str>,
    source_file: Option<&Path>,
    test_source_file: Option<&Path>,
) -> Option<PathBuf> {
    if let Some(project_dir) = project_dir {
        return Some(absolute_test_path(Path::new(project_dir)));
    }
    match (source_file, test_source_file) {
        (Some(source), Some(test)) => common_test_project_root(source, test),
        (Some(source), None) => source
            .parent()
            .filter(|parent| parent.parent().is_some())
            .map(Path::to_path_buf),
        _ => None,
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn prepare_authoritative_test(
    code: &str,
    tests: &str,
    functions: &[&FunctionInfo],
    language: &Language,
    source_mode: SourceMode,
    resolved: &sandbox::ResolvedAuthoritativeRunner,
    project_dir: Option<&str>,
    source_file: Option<&str>,
    test_source_file: Option<&str>,
) -> PreparedAuthoritativeTest {
    let surfaces = functions
        .iter()
        .map(|function| format!("{}:{}", function.name, function.line))
        .collect::<Vec<_>>();
    let imported = test_code_has_imports(tests, language);
    let mut overlay = sandbox::build_instrumentation_overlay_for_runtime(
        language,
        resolved.runtime,
        source_file.unwrap_or("<inline>"),
        &surfaces,
        resolved.unsupported_reason.as_deref(),
    );
    if !overlay.supported {
        return PreparedAuthoritativeTest {
            code: tests.into(),
            project_dir: project_dir.map(str::to_string),
            source_file: test_source_file.map(str::to_string),
            instrumented_source: None,
            overlay,
        };
    }
    let instrumented = match instrument_source_for_surfaces(code, functions, language, source_mode)
    {
        Ok(instrumented) => instrumented,
        Err(reason) => {
            overlay.supported = false;
            overlay.reason = Some(reason);
            return PreparedAuthoritativeTest {
                code: tests.into(),
                project_dir: project_dir.map(str::to_string),
                source_file: test_source_file.map(str::to_string),
                instrumented_source: None,
                overlay,
            };
        }
    };
    if !imported {
        return PreparedAuthoritativeTest {
            code: format!("{instrumented}\n\n{tests}"),
            project_dir: project_dir.map(str::to_string),
            source_file: source_file.map(str::to_string),
            instrumented_source: None,
            overlay,
        };
    }

    let source_path = source_file.map(|path| absolute_test_path(Path::new(path)));
    let test_path = test_source_file.map(|path| absolute_test_path(Path::new(path)));
    let Some(project) =
        inferred_test_project_root(project_dir, source_path.as_deref(), test_path.as_deref())
    else {
        overlay.supported = false;
        overlay.reason = Some(
            "imported authoritative tests require a source path or explicit project directory"
                .into(),
        );
        return PreparedAuthoritativeTest {
            code: tests.into(),
            project_dir: None,
            source_file: test_source_file.map(str::to_string),
            instrumented_source: None,
            overlay,
        };
    };
    let Some(source_path) = source_path else {
        overlay.supported = false;
        overlay.reason = Some("imported authoritative tests require a target source path".into());
        return PreparedAuthoritativeTest {
            code: tests.into(),
            project_dir: Some(project.to_string_lossy().into_owned()),
            source_file: test_source_file.map(str::to_string),
            instrumented_source: None,
            overlay,
        };
    };
    let target = source_path
        .strip_prefix(&project)
        .ok()
        .map(Path::to_path_buf);
    let test = match test_path.as_deref() {
        Some(test_path) => test_path.strip_prefix(&project).ok().map(Path::to_path_buf),
        None => target.as_ref().map(|target| {
            target
                .parent()
                .unwrap_or_else(|| Path::new(""))
                .join(match language {
                    Language::Python => "court_jester_authoritative_test.py",
                    Language::TypeScript => "court_jester_authoritative_test.ts",
                })
        }),
    };
    let (Some(_target), Some(test)) = (target, test) else {
        overlay.supported = false;
        overlay.reason = Some("target and test paths must be inside the project directory".into());
        return PreparedAuthoritativeTest {
            code: tests.into(),
            project_dir: Some(project.to_string_lossy().into_owned()),
            source_file: test_source_file.map(str::to_string),
            instrumented_source: None,
            overlay,
        };
    };
    // The sandbox owns the only source/dependency snapshot. Carry the target
    // overlay into that boundary instead of copying the entire project here
    // and then copying that copy again for every authoritative mutant.
    PreparedAuthoritativeTest {
        code: tests.into(),
        project_dir: Some(project.to_string_lossy().into_owned()),
        source_file: Some(project.join(test).to_string_lossy().into_owned()),
        instrumented_source: Some(instrumented),
        overlay,
    }
}

pub(super) fn authoritative_execution_context(
    context: &ExecutionContext,
    project_dir: Option<&str>,
    test_file: Option<&str>,
) -> ExecutionContext {
    let Some(project_dir) = project_dir else {
        return context.clone();
    };
    let project = PathBuf::from(project_dir);
    let original_workspace = &context.workspace_root;
    let map_path = |path: Option<&Path>| {
        path.and_then(|path| {
            path.strip_prefix(original_workspace)
                .ok()
                .map(|relative| project.join(relative))
        })
    };
    let target_source_file = map_path(context.target_source.source_file.as_deref());
    let test_source_file = test_file.map(PathBuf::from).or_else(|| {
        map_path(
            context
                .test_source
                .as_ref()
                .and_then(|source| source.source_file.as_deref()),
        )
    });
    let target_package_root = context
        .target_package_root
        .strip_prefix(original_workspace)
        .ok()
        .map(|relative| project.join(relative))
        .unwrap_or_else(|| project.clone());
    let test_package_root = test_source_file
        .as_deref()
        .and_then(Path::parent)
        .map(Path::to_path_buf)
        .or_else(|| Some(target_package_root.clone()));
    let mut dependency_roots = Vec::new();
    for root in &context.dependency_roots {
        if let Ok(relative) = root.strip_prefix(original_workspace) {
            let mapped = project.join(relative);
            if !dependency_roots.iter().any(|existing| existing == &mapped) {
                dependency_roots.push(mapped);
            }
        }
    }
    for root in context
        .dependency_roots
        .iter()
        .chain(std::iter::once(original_workspace))
    {
        if !dependency_roots.iter().any(|existing| existing == root) {
            dependency_roots.push(root.clone());
        }
    }
    let test_source = test_source_file.map(|source_file| SourceContext {
        language: context.target_source.language,
        mode: source_mode_for_path(&source_file, context.target_source.language),
        source_file: Some(source_file),
        virtual_file_path: None,
    });
    let mut resolved = context.clone();
    resolved.invocation_dir = project.clone();
    resolved.materialization_source_root = Some(original_workspace.clone());
    resolved.workspace_root = project;
    resolved.target_package_root = target_package_root;
    resolved.test_package_root = test_package_root;
    resolved.dependency_roots = dependency_roots;
    resolved.target_source.source_file = target_source_file;
    resolved.target_source.virtual_file_path = None;
    resolved.test_source = test_source;
    resolved
}

pub(super) fn source_mode_for_path(path: &Path, language: Language) -> SourceMode {
    if language == Language::Python {
        return SourceMode::Python;
    }
    match path.extension().and_then(|extension| extension.to_str()) {
        Some(extension)
            if extension.eq_ignore_ascii_case("tsx") || extension.eq_ignore_ascii_case("jsx") =>
        {
            SourceMode::Tsx
        }
        _ => SourceMode::TypeScript,
    }
}

pub(super) fn authoritative_artifact_path(
    context: &ExecutionContext,
    project_dir: Option<&str>,
    source_file: Option<&str>,
    mode: SourceMode,
) -> PathBuf {
    let extension = match mode {
        SourceMode::Python => "py",
        SourceMode::TypeScript => "ts",
        SourceMode::Tsx => "tsx",
    };
    let filename = generated_harness_filename("authoritative", mode);
    project_dir
        .and_then(|project| {
            source_file
                .and_then(|source| Path::new(source).strip_prefix(project).ok())
                .and_then(Path::parent)
                .map(|parent| parent.join(&filename))
        })
        .or_else(|| {
            context
                .target_source
                .source_file
                .as_deref()
                .and_then(|source| source.strip_prefix(&context.workspace_root).ok())
                .and_then(Path::parent)
                .map(|parent| parent.join(&filename))
        })
        .unwrap_or_else(|| {
            PathBuf::from(format!(".court-jester/generated/authoritative.{extension}"))
        })
}

pub(super) struct AuthoritativeTestOutcome {
    pub(super) result: ExecutionResult,
    pub(super) overlay: InstrumentationOverlay,
    pub(super) entered_surfaces: HashSet<String>,
    pub(super) has_non_target_blocker: bool,
    pub(super) has_assertion_failure: bool,
    pub(super) test_ok: bool,
    pub(super) covered_required: usize,
    pub(super) duration_ms: u64,
    pub(super) selected_test_runner: TestRunner,
    pub(super) test_adapter: Option<TestAdapter>,
}

pub struct EntrypointProbeOptions<'a> {
    pub source_file: &'a str,
    pub test_source_file: &'a str,
    pub project_dir: Option<&'a str>,
    pub test_runner: TestRunner,
    pub timeout_seconds: f64,
    pub memory_mb: u64,
    pub runtime_profile: RuntimeProfile,
    pub python_docker_image: &'a str,
    pub typescript_docker_image: &'a str,
}

/// Execute only the selected authoritative entrypoint through the selected runtime
/// test adapter. This is an opt-in readiness probe, not fuzzing or a coverage claim.
pub async fn probe_authoritative_entrypoint(
    code: &str,
    tests: &str,
    language: &Language,
    probe: EntrypointProbeOptions<'_>,
) -> Result<VerificationStage, String> {
    if !probe.timeout_seconds.is_finite() || probe.timeout_seconds <= 0.0 || probe.memory_mb == 0 {
        return Err("entrypoint probe requires finite positive timeout and memory limits".into());
    }
    let opts = VerifyOptions {
        test_code: Some(tests),
        test_source_file: Some(probe.test_source_file),
        test_runner: probe.test_runner,
        tests_only: true,
        test_quality_max_mutants: None,
        complexity_threshold: None,
        complexity_metric: ComplexityMetric::Cyclomatic,
        project_dir: probe.project_dir,
        lint_config_path: None,
        lint_virtual_file_path: None,
        diff: None,
        suppressions: None,
        suppression_source: None,
        auto_seed: false,
        source_file: Some(probe.source_file),
        base_code: None,
        base_source_file: None,
        base_project_dir: None,
        output_dir: None,
        report_level: ReportLevel::Full,
        execute_gate: ExecuteGate::None,
        coverage_gate: CoverageGate::None,
        inferred_oracle_gate: InferredOracleGate::Advisory,
        runtime_profile: probe.runtime_profile,
        memory_mb: probe.memory_mb,
        network: NetworkPolicy::Deny,
        harness_args: vec![],
        python_docker_image: probe.python_docker_image,
        typescript_docker_image: probe.typescript_docker_image,
    };
    let context = resolve_verification_contexts(&opts, language)?;
    let nonce = tempfile::Builder::new()
        .prefix("doctor-probe-")
        .tempfile()
        .map_err(|error| error.to_string())?;
    let marker = format!(
        "__COURT_JESTER_ENTRYPOINT_LOADED__:{}",
        nonce.path().file_name().unwrap().to_string_lossy()
    );
    let literal = serde_json::to_string(&marker).map_err(|error| error.to_string())?;
    let instrumented = match language {
        Language::Python => format!("{code}\nimport builtins as _court_jester_probe_builtins\n_court_jester_probe_builtins.print({literal})\n"),
        Language::TypeScript => format!("{code}\nglobalThis.console.log({literal});\n"),
    };
    let source = context
        .candidate
        .target_source
        .source_file
        .as_ref()
        .and_then(|path| path.to_str());
    let test = context
        .candidate
        .test_source
        .as_ref()
        .and_then(|source| source.source_file.as_ref())
        .and_then(|path| path.to_str());
    let outcome = run_authoritative_test(
        &instrumented,
        tests,
        &[],
        language,
        &context,
        &opts,
        source,
        test,
        probe.timeout_seconds,
    )
    .await;
    let loaded = outcome
        .result
        .stdout
        .lines()
        .any(|line| sandbox::test_output_line(line, outcome.test_adapter) == marker);
    let mut stage = authoritative_test_stage(&outcome, &opts);
    let detail = stage.detail.as_mut().unwrap();
    detail["target_module_loaded"] = serde_json::Value::Bool(loaded);
    if stage.status == StageStatus::Passed && !loaded {
        stage.status = StageStatus::Inconclusive;
        let message = "Entrypoint exited successfully without evidence that the selected target module loaded";
        stage.message = Some(message.into());
        detail["diagnostic"] = serde_json::to_value(FailureDiagnostic {
            domain: FailureDomain::VerifierHarness,
            kind: FailureKind::Instrumentation,
            component: DiagnosticComponent::Instrumentation,
            impact: DiagnosticImpact::Blocking,
            message: message.into(),
            process: None,
            limits: None,
        })
        .unwrap();
    }
    Ok(stage)
}

fn is_warning_summary_line(trimmed: &str) -> bool {
    if trimmed.contains("Warning:") {
        return true;
    }
    let head = trimmed.split(':').next().unwrap_or(trimmed).trim();
    let last = head.rsplit('.').next().unwrap_or(head);
    last.ends_with("Warning")
}

fn stderr_is_only_warnings(stderr: &str) -> bool {
    let mut saw_warning = false;
    let mut in_warning_block = false;
    for raw_line in stderr.lines() {
        let trimmed = raw_line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if is_warning_summary_line(trimmed) {
            saw_warning = true;
            in_warning_block = true;
            continue;
        }
        if in_warning_block && (raw_line.starts_with(' ') || raw_line.starts_with('\t')) {
            continue;
        }
        return false;
    }
    saw_warning
}

pub(super) fn authoritative_test_stage(
    outcome: &AuthoritativeTestOutcome,
    opts: &VerifyOptions<'_>,
) -> VerificationStage {
    let mut detail = serde_json::to_value(&outcome.result).unwrap();
    detail["assertion_failure"] = serde_json::Value::Bool(outcome.has_assertion_failure);
    detail["non_target_blocking"] = serde_json::Value::Bool(outcome.has_non_target_blocker);
    detail["instrumentation_overlay"] = serde_json::to_value(&outcome.overlay).unwrap();
    detail["target_entered_surfaces"] = serde_json::to_value(&outcome.entered_surfaces).unwrap();
    detail["authoritative_test_covered_surfaces"] =
        serde_json::Value::from(outcome.covered_required);
    detail["tests_only"] = serde_json::Value::Bool(opts.tests_only);
    detail["test_runner_requested"] = serde_json::to_value(opts.test_runner).unwrap();
    detail["test_runner_selected"] = serde_json::to_value(outcome.selected_test_runner).unwrap();
    sanitize_report_value(&mut detail);
    VerificationStage {
        name: "test".into(),
        status: if !outcome.overlay.supported || outcome.has_non_target_blocker {
            StageStatus::Inconclusive
        } else if outcome.test_ok {
            StageStatus::Passed
        } else {
            StageStatus::Failed
        },
        duration_ms: outcome.duration_ms,
        detail: Some(detail),
        message: if !outcome.overlay.supported {
            outcome.overlay.reason.clone()
        } else if outcome.test_ok {
            None
        } else {
            let cleaned_stderr = strip_internal_protocol_lines(&outcome.result.stderr);
            let structured_diagnostic = outcome
                .result
                .diagnostics
                .iter()
                .find(|diagnostic| {
                    diagnostic.component != DiagnosticComponent::Sandbox
                        || diagnostic.kind != FailureKind::NonzeroExit
                })
                .or_else(|| outcome.result.diagnostics.first())
                .map(|diagnostic| sanitize_report_text(&diagnostic.message));
            if let Some(diagnostic_msg) = structured_diagnostic {
                if !cleaned_stderr.is_empty()
                    && !stderr_is_only_warnings(&cleaned_stderr)
                    && !diagnostic_msg.contains(cleaned_stderr.trim())
                {
                    Some(sanitize_report_text(&format!(
                        "{diagnostic_msg}\n{cleaned_stderr}"
                    )))
                } else {
                    Some(diagnostic_msg)
                }
            } else if !cleaned_stderr.is_empty() {
                Some(sanitize_report_text(&cleaned_stderr))
            } else {
                let stdout = strip_internal_protocol_lines(&outcome.result.stdout);
                (!stdout.is_empty()).then(|| sanitize_report_text(&stdout))
            }
        },
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn run_authoritative_test(
    code: &str,
    tests: &str,
    required_functions: &[&FunctionInfo],
    language: &Language,
    verification_context: &VerificationContext,
    opts: &VerifyOptions<'_>,
    candidate_source_file: Option<&str>,
    candidate_test_source_file: Option<&str>,
    timeout_seconds: f64,
) -> AuthoritativeTestOutcome {
    let runner_probe = if test_code_has_imports(tests, language) {
        tests.to_string()
    } else {
        format!("{code}\n\n{tests}")
    };
    let project_dir = (opts.project_dir.is_some()
        || verification_context
            .candidate
            .target_source
            .source_file
            .is_some()
        || verification_context.candidate.test_source.is_some())
    .then(|| {
        verification_context
            .candidate
            .workspace_root
            .to_string_lossy()
            .into_owned()
    });
    let preview_context = authoritative_execution_context(
        &verification_context.candidate,
        project_dir.as_deref(),
        candidate_test_source_file,
    );
    let resolved = sandbox::resolve_authoritative_runner(
        *language,
        opts.test_runner,
        &runner_probe,
        &preview_context,
    );
    let prepared = prepare_authoritative_test(
        code,
        tests,
        required_functions,
        language,
        verification_context.candidate.target_source.mode,
        &resolved,
        project_dir.as_deref(),
        candidate_source_file,
        candidate_test_source_file,
    );
    let execution_project = prepared.project_dir.as_deref();
    let execution_source = prepared.source_file.as_deref();
    let start = Instant::now();
    let result = if !prepared.overlay.supported {
        err_execution_result(
            prepared
                .overlay
                .reason
                .as_deref()
                .unwrap_or("authoritative-test instrumentation is unsupported"),
        )
    } else {
        let harness_context = authoritative_execution_context(
            &verification_context.candidate,
            execution_project,
            execution_source,
        );
        let source_mode = harness_context
            .test_source
            .as_ref()
            .map(|source| source.mode)
            .unwrap_or(harness_context.target_source.mode);
        let artifact = if let Some(relative_path) = execution_source.and_then(|source| {
            let source = Path::new(source);
            source
                .is_file()
                .then(|| source.strip_prefix(&harness_context.workspace_root).ok())
                .flatten()
                .map(Path::to_path_buf)
        }) {
            HarnessArtifact::Existing { relative_path }
        } else {
            HarnessArtifact::Generated {
                code: prepared.code.clone(),
                relative_path: authoritative_artifact_path(
                    &harness_context,
                    execution_project,
                    execution_source,
                    source_mode,
                ),
            }
        };
        let mut limits = sandbox_options(
            opts,
            language,
            timeout_seconds,
            opts.memory_mb,
            execution_project,
            execution_source,
        );
        limits.instrumentation_target = prepared
            .instrumented_source
            .as_ref()
            .and(candidate_source_file);
        limits.instrumented_source = prepared.instrumented_source.as_deref();
        sandbox::execute_harness(
            &harness_context,
            HarnessSpec {
                kind: HarnessKind::AuthoritativeTest,
                runtime: resolved.runtime,
                test_adapter: resolved.adapter,
                source_mode,
                artifact,
                args: Vec::new(),
                network: opts.network,
            },
            limits,
        )
        .await
        .process
    };
    let duration_ms = start.elapsed().as_millis() as u64;
    let test_output = format!("{}\n{}", result.stdout, result.stderr);
    let entered_surfaces = parse_target_entered_lines(
        test_output
            .lines()
            .map(|line| sandbox::test_output_line(line, resolved.adapter)),
    );
    let has_non_target_blocker = has_non_target_blocking_diagnostic(&result.diagnostics);
    let is_opaque_script = matches!(resolved.adapter, None | Some(TestAdapter::Opaque));
    let has_assertion_failure = !has_non_target_blocker
        && (result.diagnostics.iter().any(|diagnostic| {
            diagnostic.kind == FailureKind::AssertionFailure
                && diagnostic.component == DiagnosticComponent::AuthoritativeTestRunner
        }) || (is_opaque_script
            && (test_output.contains("Assertion failed")
                || (result.exit_code != Some(0) && test_output.contains("AssertionError")))));
    let test_ok = result.exit_code == Some(0)
        && !result.timed_out
        && !result.memory_error
        && !has_non_target_blocker
        && !has_assertion_failure;
    let covered_required = required_functions
        .iter()
        .filter(|function| {
            entered_surfaces.contains(&format!("{}:{}", function.name, function.line))
        })
        .count();
    AuthoritativeTestOutcome {
        result,
        overlay: prepared.overlay,
        entered_surfaces,
        has_non_target_blocker,
        has_assertion_failure,
        test_ok,
        covered_required,
        duration_ms,
        selected_test_runner: resolved.selected_runner,
        test_adapter: resolved.adapter,
    }
}

pub(super) fn reconcile_authoritative_coverage(
    stages: &mut [VerificationStage],
    baseline_test: &AuthoritativeTestOutcome,
    candidate_test_source_file: Option<&str>,
) {
    if !baseline_test.overlay.supported
        || (!baseline_test.test_ok && baseline_test.entered_surfaces.is_empty())
    {
        return;
    }
    let authoritative_source = candidate_test_source_file.unwrap_or("<inline>").to_string();
    let Some(coverage_stage) = stages.iter_mut().find(|stage| stage.name == "coverage") else {
        return;
    };
    let Some(detail) = coverage_stage.detail.as_mut() else {
        return;
    };
    let Some(functions_value) = detail.get("functions").cloned() else {
        return;
    };
    let Ok(mut coverage_functions) =
        serde_json::from_value::<Vec<FuzzFunctionCoverage>>(functions_value)
    else {
        return;
    };
    for function in &mut coverage_functions {
        let surface_id = format!("{}:{}", function.function, function.line);
        if !function.required || !baseline_test.entered_surfaces.contains(&surface_id) {
            continue;
        }
        if baseline_test.test_ok {
            function.status = FuzzFunctionStatus::CheckedViaAuthoritativeTest;
            function.reason = None;
        } else if !matches!(
            function.status,
            FuzzFunctionStatus::CheckedDirect
                | FuzzFunctionStatus::CheckedViaFactory
                | FuzzFunctionStatus::CheckedViaCaller
                | FuzzFunctionStatus::CheckedViaAuthoritativeTest
        ) {
            function.status = FuzzFunctionStatus::ReachedViaAuthoritativeTest;
            function.reason =
                Some("authoritative test reached the exact surface before test completion".into());
        } else {
            continue;
        }
        function.invocation_path = InvocationPath::AuthoritativeTest {
            source_file: authoritative_source.clone(),
        };
    }
    let all_required_checked = coverage_functions
        .iter()
        .filter(|function| function.required)
        .all(|function| {
            matches!(
                function.status,
                FuzzFunctionStatus::CheckedDirect | FuzzFunctionStatus::CheckedViaAuthoritativeTest
            )
        });
    detail["counts"] = serde_json::to_value(coverage_counts(&coverage_functions)).unwrap();
    detail["functions"] = serde_json::to_value(&coverage_functions).unwrap();
    detail["authoritative_test_source"] = serde_json::Value::String(authoritative_source);
    if all_required_checked {
        coverage_stage.status = StageStatus::Passed;
        coverage_stage.message = None;
    }
}

pub(super) fn build_tests_only_coverage_stage(
    required_functions: &[&FunctionInfo],
    baseline_test: &AuthoritativeTestOutcome,
    candidate_test_source_file: Option<&str>,
) -> VerificationStage {
    let authoritative_source = candidate_test_source_file.unwrap_or("<inline>").to_string();
    let entered_surfaces = &baseline_test.entered_surfaces;
    let test_ok = baseline_test.test_ok;
    let covered_required = baseline_test.covered_required;
    let coverage_functions = required_functions
        .iter()
        .map(|function| {
            let surface_id = format!("{}:{}", function.name, function.line);
            let reached = baseline_test.overlay.supported && entered_surfaces.contains(&surface_id);
            let checked = reached && test_ok;
            let status = if checked {
                FuzzFunctionStatus::CheckedViaAuthoritativeTest
            } else if reached {
                FuzzFunctionStatus::ReachedViaAuthoritativeTest
            } else {
                FuzzFunctionStatus::SkippedNoFuzzableSurface
            };
            let reason = if checked {
                None
            } else if reached {
                Some("authoritative test reached the exact surface before test completion".into())
            } else if !baseline_test.overlay.supported {
                Some(
                    baseline_test.overlay.reason.clone().unwrap_or_else(|| {
                        "authoritative-test instrumentation is unsupported".into()
                    }),
                )
            } else if !test_ok {
                Some("authoritative test did not complete successfully".into())
            } else {
                Some("authoritative test did not emit the exact target_entered surface id".into())
            };
            FuzzFunctionCoverage {
                function: function.name.clone(),
                line: function.line,
                end_line: function.end_line,
                status,
                required: true,
                invocation_path: InvocationPath::AuthoritativeTest {
                    source_file: authoritative_source.clone(),
                },
                is_exported: true,
                reason,
            }
        })
        .collect::<Vec<_>>();
    let all_required_checked = !coverage_functions.is_empty()
        && coverage_functions
            .iter()
            .all(|function| function.status == FuzzFunctionStatus::CheckedViaAuthoritativeTest);
    let coverage_message = if !baseline_test.overlay.supported {
        baseline_test.overlay.reason.clone()
    } else if coverage_functions.is_empty() {
        Some("tests-only mode selected no required exported surfaces".into())
    } else if !all_required_checked {
        Some(format!(
            "authoritative test reached {covered_required} of {} required exported surfaces",
            coverage_functions.len()
        ))
    } else {
        None
    };
    VerificationStage {
        name: "coverage".into(),
        status: if all_required_checked {
            StageStatus::Passed
        } else {
            StageStatus::Inconclusive
        },
        duration_ms: 0,
        detail: Some(serde_json::json!({
            "functions": coverage_functions,
            "counts": coverage_counts(&coverage_functions),
            "tests_only": true,
            "required_surface_count": required_functions.len(),
            "observed_required_surface_count": covered_required,
        })),
        message: coverage_message,
    }
}
