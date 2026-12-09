//! Sandbox orchestration for standalone, generated-verifier, and authoritative-test
//! harnesses across local-trusted and isolated Docker profiles.

use std::collections::BTreeMap;
#[allow(unused_imports)]
use std::time::Instant;

mod docker;
mod docker_lifecycle;
mod events;
mod instrumentation;
mod network_guard;
mod node_resolver;
mod ownership;
mod process;
mod test_runners;
mod ts_imports;

#[cfg(test)]
mod tests;

pub use docker::{
    docker_daemon_ready, docker_daemon_ready_with_limits, docker_image_id,
    docker_image_id_with_limits,
};
pub use docker_lifecycle::wait_for_docker_cleanup;
pub use events::{
    parse_harness_events, HarnessEventSummary, HarnessSurfaceEvidence,
    HARNESS_EVENT_MAX_LINE_BYTES, HARNESS_EVENT_MAX_RECORDS, HARNESS_EVENT_PROTOCOL_VERSION,
    HARNESS_EVENT_SENTINEL,
};
pub use instrumentation::{
    build_instrumentation_overlay, build_instrumentation_overlay_for_runtime,
};
pub use ownership::{copy_owned_source_tree, write_owned_file, OwnedWorkspace};
pub(crate) use process::run_command_with_limits;
pub use test_runners::{
    context_declares_jest, context_declares_vitest, detect_repo_typescript_runner,
    detect_typescript_test_framework, python_test_file_uses_pytest, python_test_file_uses_unittest,
    resolve_authoritative_runner, test_output_line, typescript_code_requires_bun_runtime,
    DetectedTestFramework, ResolvedAuthoritativeRunner,
};

#[cfg(all(test, target_os = "macos"))]
use docker::docker_runtime_user;
#[cfg(test)]
use docker::{
    append_docker_node_preload, configure_docker_node_loader, configure_docker_typescript_loader,
    copy_materialization_tree, docker_dependency_mapping, docker_image_for_harness, docker_output,
    docker_path_mapping, docker_project_module_path, insert_docker_environment,
};
#[allow(unused_imports)]
use docker::{
    docker_command_succeeded, docker_lifecycle_failure, docker_program_output,
    materialization_entry_is_ignored, materialization_path_is_allowed,
    native_dependency_load_failed, run_harness_in_docker,
};
#[allow(unused_imports)]
use docker_lifecycle::{supervise_docker_lifecycle, DockerLifecycle};
#[allow(unused_imports)]
use instrumentation::{
    harness_extension_compatible, incompatible_extension_message, is_valid_python_module_name,
    module_run_for_python_source, normalize_harness_path, python_package_generated_relative_path,
    resolve_harness_arg,
};
#[allow(unused_imports)]
use network_guard::{
    apply_network_guard, create_network_guard, vitest_project_entrypoint, NetworkGuard,
};
#[allow(unused_imports)]
use node_resolver::{
    create_node_package_resolver, node_dependency_paths, tsx_project_import_path,
    NodePackageResolver,
};
#[allow(unused_imports)]
use process::{launch_failure, run_launch_command, termination};
#[allow(unused_imports)]
use test_runners::{harness_diagnostics, harness_diagnostics_with_command};
#[cfg(test)]
use ts_imports::{
    has_typescript_type_only_relative_imports, resolve_typescript_runtime_reexport,
    typescript_virtual_type_imports,
};
use ts_imports::{
    isolated_failure_package_name, isolated_typescript_barrel_redirects,
    isolated_virtual_type_import_candidate_from_failure, isolated_virtual_type_import_candidates,
    resolve_generated_typescript_relative_imports, strip_typescript_type_only_imports,
};

use crate::types::*;

const OWNED_RESOLUTION_PATH: &str = ".court-jester/owned-resolution.cjs";
const OWNED_RESOLUTION_SOURCE: &str = include_str!("sandbox/owned_resolution.cjs");

/// Find a binary on the given PATH, returning its absolute path if found.
fn which_binary(path_env: &str, binary: &str) -> Option<String> {
    for dir in path_env.split(':') {
        let candidate = std::path::Path::new(dir).join(binary);
        if candidate.exists() {
            return Some(candidate.to_string_lossy().to_string());
        }
    }
    None
}

fn source_matches_disk(code: &str, source_file: Option<&str>) -> Option<std::path::PathBuf> {
    let source_file = source_file?;
    let disk_code = std::fs::read_to_string(source_file).ok()?;
    if disk_code != code {
        return None;
    }
    Some(
        std::fs::canonicalize(source_file)
            .unwrap_or_else(|_| std::path::PathBuf::from(source_file)),
    )
}

pub fn runtime_tempdir(
    _runtime_profile: crate::types::RuntimeProfile,
) -> std::io::Result<tempfile::TempDir> {
    #[cfg(target_os = "macos")]
    if _runtime_profile == crate::types::RuntimeProfile::Isolated {
        if let Some(home) = std::env::var_os("HOME").filter(|home| !home.is_empty()) {
            let parent = std::path::PathBuf::from(home).join("Library/Caches/court-jester/runtime");
            if std::fs::create_dir_all(&parent).is_ok() {
                if let Ok(directory) = tempfile::Builder::new()
                    .prefix("court-jester-")
                    .tempdir_in(parent)
                {
                    return Ok(directory);
                }
            }
        }
    }
    tempfile::tempdir()
}

fn standalone_runtime_tempdir(
    runtime_profile: crate::types::RuntimeProfile,
) -> std::io::Result<tempfile::TempDir> {
    runtime_tempdir(runtime_profile)
}

/// Execute code using the shared context, materialization, and harness launcher.
pub async fn execute(
    code: &str,
    language: &Language,
    options: SandboxOptions<'_>,
) -> ExecutionResult {
    execute_standalone(code, language, options, None).await
}

async fn execute_standalone(
    code: &str,
    language: &Language,
    options: SandboxOptions<'_>,
    runtime_override: Option<HarnessRuntime>,
) -> ExecutionResult {
    if let Err(message) = options.validate() {
        return launch_failure(message);
    }
    let invocation_dir = match std::env::current_dir() {
        Ok(path) => path,
        Err(error) => {
            return launch_failure(format!("cannot resolve invocation directory: {error}"))
        }
    };
    let standalone_root = if options.project_dir.is_none() && options.source_file.is_none() {
        Some(match standalone_runtime_tempdir(options.runtime_profile) {
            Ok(root) => root,
            Err(error) => {
                return launch_failure(format!("failed to create standalone workspace: {error}"));
            }
        })
    } else {
        None
    };
    let context = if let Some(root) = standalone_root.as_ref() {
        let root = root.path().to_path_buf();
        ExecutionContext {
            invocation_dir: root.clone(),
            workspace_root: root.clone(),
            target_package_root: root,
            materialization_source_root: None,
            test_package_root: None,
            dependency_roots: Vec::new(),
            target_source: SourceContext {
                language: *language,
                mode: if *language == Language::Python {
                    SourceMode::Python
                } else {
                    SourceMode::TypeScript
                },
                source_file: None,
                virtual_file_path: None,
            },
            test_source: None,
        }
    } else {
        match crate::resolve_execution_context(crate::types::ContextRequest {
            invocation_dir: &invocation_dir,
            explicit_project_dir: options.project_dir.map(std::path::Path::new),
            target_file: options.source_file.map(std::path::Path::new),
            test_file: None,
            language: *language,
            virtual_file_path: None,
        }) {
            Ok(context) => context,
            Err(error) => {
                return launch_failure(format!("cannot resolve execution context: {error}"));
            }
        }
    };
    let target_path = context.target_source.source_file.as_deref();
    let target_path_string = target_path.and_then(|path| path.to_str());
    let mode = context.target_source.mode;
    let extension = match mode {
        SourceMode::Python => "py",
        SourceMode::TypeScript => "ts",
        SourceMode::Tsx => "tsx",
    };
    let relative_entry = target_path
        .and_then(|path| path.strip_prefix(&context.workspace_root).ok())
        .filter(|path| !path.as_os_str().is_empty())
        .map(std::path::Path::to_path_buf)
        .unwrap_or_else(|| std::path::PathBuf::from(format!(".court-jester-execute.{extension}")));
    let executable_code = if *language == Language::TypeScript {
        strip_typescript_type_only_imports(code, target_path_string)
    } else {
        code.to_string()
    };
    let existing = target_path_string
        .filter(|path| source_matches_disk(&executable_code, Some(path)).is_some())
        .is_some();
    let artifact = if existing {
        HarnessArtifact::Existing {
            relative_path: relative_entry,
        }
    } else {
        HarnessArtifact::Generated {
            code: executable_code,
            relative_path: relative_entry,
        }
    };
    let runtime = runtime_override.unwrap_or_else(|| match language {
        Language::Python => HarnessRuntime::Python,
        Language::TypeScript => {
            let source = target_path.and_then(|path| path.to_str());
            let repo_runner =
                detect_repo_typescript_runner(context.workspace_root.to_str(), source);
            let path = std::env::var("PATH").unwrap_or_default();
            if repo_runner.as_deref() == Some("bun") {
                HarnessRuntime::BunScript
            } else if which_binary(&path, "node").is_some() {
                HarnessRuntime::NodeScript
            } else {
                HarnessRuntime::BunScript
            }
        }
    });
    let harness = HarnessSpec {
        kind: HarnessKind::Standalone,
        runtime,
        test_adapter: None,
        source_mode: mode,
        artifact,
        args: Vec::new(),
        network: options.network_policy,
    };
    let project_dir_owned = context.workspace_root.to_string_lossy().into_owned();
    let source_file_owned = target_path.map(|path| path.to_string_lossy().into_owned());
    let limits = SandboxOptions {
        timeout_seconds: options.timeout_seconds,
        memory_mb: options.memory_mb,
        runtime_profile: options.runtime_profile,
        network_policy: options.network_policy,
        harness_args: options.harness_args,
        docker_image: options.docker_image,
        project_dir: Some(project_dir_owned.as_str()),
        source_file: source_file_owned.as_deref(),
        instrumentation_target: None,
        instrumented_source: None,
    };
    execute_harness(&context, harness, limits).await.process
}

pub async fn execute_typescript_node(code: &str, options: SandboxOptions<'_>) -> ExecutionResult {
    execute_standalone(
        code,
        &Language::TypeScript,
        options,
        Some(HarnessRuntime::NodeScript),
    )
    .await
}

pub async fn execute_typescript_bun(code: &str, options: SandboxOptions<'_>) -> ExecutionResult {
    execute_standalone(
        code,
        &Language::TypeScript,
        options,
        Some(HarnessRuntime::BunScript),
    )
    .await
}

pub async fn execute_typescript_bun_test(
    code: &str,
    options: SandboxOptions<'_>,
) -> ExecutionResult {
    execute_standalone(
        code,
        &Language::TypeScript,
        options,
        Some(HarnessRuntime::BunTest),
    )
    .await
}

pub async fn execute_typescript_repo_native(
    code: &str,
    options: SandboxOptions<'_>,
) -> Option<ExecutionResult> {
    detect_repo_typescript_runner(options.project_dir, options.source_file)?;
    Some(
        execute_standalone(
            code,
            &Language::TypeScript,
            options,
            Some(HarnessRuntime::BunScript),
        )
        .await,
    )
}

pub async fn execute_typescript_repo_native_test(
    code: &str,
    options: SandboxOptions<'_>,
) -> Option<ExecutionResult> {
    detect_repo_typescript_runner(options.project_dir, options.source_file)?;
    Some(
        execute_standalone(
            code,
            &Language::TypeScript,
            options,
            Some(HarnessRuntime::BunTest),
        )
        .await,
    )
}

const PYTHON_THREAD_ENV_DEFAULTS: &[(&str, &str)] = &[
    ("OPENBLAS_NUM_THREADS", "1"),
    ("OMP_NUM_THREADS", "1"),
    ("MKL_NUM_THREADS", "1"),
    ("NUMEXPR_NUM_THREADS", "1"),
    ("VECLIB_MAXIMUM_THREADS", "1"),
];

fn virtual_env_bin(virtual_env: Option<&std::ffi::OsStr>) -> Option<std::path::PathBuf> {
    virtual_env.filter(|root| !root.is_empty()).map(|root| {
        std::path::PathBuf::from(root).join(if cfg!(windows) { "Scripts" } else { "bin" })
    })
}

fn active_python_env_bins(
    virtual_env: Option<&std::ffi::OsStr>,
    conda_prefix: Option<&std::ffi::OsStr>,
) -> Vec<std::path::PathBuf> {
    let mut bins = Vec::new();
    if let Some(bin) = virtual_env_bin(virtual_env) {
        bins.push(bin);
    }
    if let Some(bin) = virtual_env_bin(conda_prefix) {
        if !bins.contains(&bin) {
            bins.push(bin);
        }
    }
    bins
}

fn python_thread_env_vars<F>(mut host_lookup: F) -> Vec<(String, String)>
where
    F: FnMut(&str) -> Option<String>,
{
    PYTHON_THREAD_ENV_DEFAULTS
        .iter()
        .map(|&(name, default)| {
            let value = host_lookup(name)
                .filter(|value| !value.trim().is_empty())
                .unwrap_or_else(|| default.to_string());
            (name.to_string(), value)
        })
        .collect()
}

fn project_python_available(context: &ExecutionContext) -> bool {
    context.dependency_roots.iter().any(|root| {
        [".venv", "venv"].iter().any(|directory| {
            let bin = root
                .join(directory)
                .join(if cfg!(windows) { "Scripts" } else { "bin" });
            let executable = if cfg!(windows) {
                bin.join("python.exe")
            } else {
                bin.join("python3")
            };
            executable.is_file()
        })
    })
}

fn uv_python_runtime(
    path_env: &str,
    context: &ExecutionContext,
    active_virtual_env: bool,
) -> Option<(std::path::PathBuf, Vec<std::ffi::OsString>)> {
    if active_virtual_env || project_python_available(context) {
        return None;
    }
    let project_root = std::iter::once(&context.target_package_root)
        .chain(context.dependency_roots.iter())
        .find(|root| root.join("pyproject.toml").is_file() && root.join("uv.lock").is_file())?;
    let uv = which_binary(path_env, "uv")?;
    Some((
        uv.into(),
        vec![
            "run".into(),
            "--isolated".into(),
            "--frozen".into(),
            "--offline".into(),
            "--project".into(),
            project_root.as_os_str().to_owned(),
            "python3".into(),
        ],
    ))
}

fn is_python_runtime(runtime: HarnessRuntime) -> bool {
    matches!(
        runtime,
        HarnessRuntime::Python
            | HarnessRuntime::Pytest
            | HarnessRuntime::Unittest
            | HarnessRuntime::DjangoRuntests
            | HarnessRuntime::SympyTest
    )
}

pub(super) fn django_runtests_label(
    test_file: &std::path::Path,
    workspace_root: &std::path::Path,
) -> Option<String> {
    let tests_root = workspace_root.join("tests");
    let rel = test_file.strip_prefix(&tests_root).ok()?;
    let rel_str = rel.to_string_lossy().replace('\\', "/");
    let stripped = rel_str.strip_suffix(".py")?;
    if stripped.is_empty() || stripped == "runtests" {
        return None;
    }
    let dotted = stripped.trim_matches('/').replace('/', ".");
    (!dotted.is_empty()).then_some(dotted)
}

fn pytest_launch_cwd(
    host_artifact: &std::path::Path,
    default_cwd: &std::path::Path,
    workspace_root: &std::path::Path,
) -> std::path::PathBuf {
    let canonical_workspace =
        std::fs::canonicalize(workspace_root).unwrap_or_else(|_| workspace_root.to_path_buf());
    let canonical_cwd =
        std::fs::canonicalize(default_cwd).unwrap_or_else(|_| default_cwd.to_path_buf());
    let canonical_artifact =
        std::fs::canonicalize(host_artifact).unwrap_or_else(|_| host_artifact.to_path_buf());
    if !canonical_artifact.starts_with(&canonical_cwd) {
        return canonical_workspace;
    }
    if let Some(parent) = canonical_artifact.parent() {
        for ancestor in parent.ancestors() {
            if !ancestor.starts_with(&canonical_workspace) {
                break;
            }
            if !ancestor.starts_with(&canonical_cwd)
                && [
                    "conftest.py",
                    "pytest.ini",
                    "pyproject.toml",
                    "setup.cfg",
                    "tox.ini",
                ]
                .iter()
                .any(|marker| ancestor.join(marker).is_file())
            {
                return canonical_workspace;
            }
            if ancestor == canonical_workspace {
                break;
            }
        }
    }
    default_cwd.to_path_buf()
}

fn unittest_launch_target(
    host_artifact: &std::path::Path,
    workspace_root: &std::path::Path,
) -> (std::path::PathBuf, std::ffi::OsString) {
    let canonical_workspace =
        std::fs::canonicalize(workspace_root).unwrap_or_else(|_| workspace_root.to_path_buf());
    let canonical_artifact =
        std::fs::canonicalize(host_artifact).unwrap_or_else(|_| host_artifact.to_path_buf());
    let candidate_base = if canonical_workspace.join("__init__.py").is_file() {
        canonical_workspace
            .parent()
            .unwrap_or(&canonical_workspace)
            .to_path_buf()
    } else {
        canonical_workspace.clone()
    };
    if let Ok(relative) = canonical_artifact.strip_prefix(&candidate_base) {
        let has_hidden_component = relative.components().any(|component| {
            component
                .as_os_str()
                .to_str()
                .is_some_and(|name| name.starts_with('.'))
        });
        if !relative.as_os_str().is_empty() && !has_hidden_component {
            return (candidate_base, relative.as_os_str().to_os_string());
        }
    }
    let fallback_cwd = canonical_artifact
        .parent()
        .unwrap_or(&canonical_workspace)
        .to_path_buf();
    let fallback_arg = canonical_artifact
        .file_name()
        .map(std::ffi::OsStr::to_os_string)
        .unwrap_or_else(|| canonical_artifact.into_os_string());
    (fallback_cwd, fallback_arg)
}

fn format_command_summary(
    executable: &std::path::Path,
    args: &[std::ffi::OsString],
    workspace_root: &std::path::Path,
) -> String {
    let program = executable
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or_else(|| executable.to_str().unwrap_or("runtime"));
    let mut parts = vec![program.to_string()];
    let mut skip_next = false;
    for arg in args {
        if skip_next {
            skip_next = false;
            continue;
        }
        let text = arg.to_string_lossy();
        if text == "--experimental-loader" || text == "--preload" {
            skip_next = true;
            continue;
        }
        let path = std::path::Path::new(text.as_ref());
        if let Ok(relative) = path.strip_prefix(workspace_root) {
            parts.push(relative.to_string_lossy().into_owned());
        } else {
            parts.push(text.into_owned());
        }
    }
    parts.join(" ")
}

/// Every harness, including an existing authoritative test, executes in a
/// disposable source/dependency snapshot. Dropping this future cancels its
/// process owner before the workspace lease can be released.
pub async fn execute_harness(
    context: &ExecutionContext,
    harness: HarnessSpec,
    limits: SandboxOptions<'_>,
) -> HarnessExecution {
    if let Err(error) = limits.validate() {
        let process = launch_failure(error);
        return HarnessExecution {
            diagnostics: process.diagnostics.clone(),
            process,
        };
    }
    let inline = context.target_source.source_file.is_none()
        && context
            .test_source
            .as_ref()
            .and_then(|source| source.source_file.as_ref())
            .is_none()
        && limits.source_file.is_none()
        && limits.project_dir.is_none()
        && matches!(harness.artifact, HarnessArtifact::Generated { .. })
        && !harness
            .args
            .iter()
            .chain(limits.harness_args.iter())
            .any(|argument| matches!(argument, HarnessArg::ProjectPath { .. }));
    let snapshot = if inline {
        OwnedWorkspace::inline(context, limits.runtime_profile)
    } else {
        OwnedWorkspace::new(context, limits.runtime_profile)
    };
    let owned = match snapshot {
        Ok(owned) => owned,
        Err(error) => {
            let process = launch_failure(error);
            return HarnessExecution {
                diagnostics: process.diagnostics.clone(),
                process,
            };
        }
    };
    let map_option = |path: Option<&str>| -> Result<Option<String>, String> {
        path.map(|path| {
            ownership::owned_source_path(context, owned.root(), std::path::Path::new(path))
                .map(|mapped| mapped.to_string_lossy().into_owned())
        })
        .transpose()
    };
    let source = match map_option(limits.source_file) {
        Ok(source) => source,
        Err(error) => {
            let process = launch_failure(error);
            return HarnessExecution {
                diagnostics: process.diagnostics.clone(),
                process,
            };
        }
    };
    let target = match map_option(limits.instrumentation_target) {
        Ok(target) => target,
        Err(error) => {
            let process = launch_failure(error);
            return HarnessExecution {
                diagnostics: process.diagnostics.clone(),
                process,
            };
        }
    };
    let instrumented_source = if is_python_runtime(harness.runtime) {
        if let Some(code) = limits.instrumented_source {
            let installed = target
                .as_deref()
                .ok_or_else(|| "Python instrumentation requires an owned target path".to_string())
                .and_then(|target| {
                    std::path::Path::new(target)
                        .strip_prefix(owned.root())
                        .map_err(|_| "Python instrumentation target escapes owned root".to_string())
                })
                .and_then(|relative| owned.write(relative, code.as_bytes()));
            if let Err(error) = installed {
                let process = launch_failure(error);
                return HarnessExecution {
                    diagnostics: process.diagnostics.clone(),
                    process,
                };
            }
        }
        None
    } else {
        limits.instrumented_source
    };
    // Interpreters are executable capabilities, not resolver source roots.
    // Keep project Python environments usable without putting original project
    // files back on PYTHONPATH or Node's package-resolution path.
    let python_bins = context
        .dependency_roots
        .iter()
        .flat_map(|root| [root.join(".venv/bin"), root.join("venv/bin")])
        .filter(|bin| bin.join("python3").is_file())
        .collect::<Vec<_>>();
    let node_ownership = if !inline && !is_python_runtime(harness.runtime) {
        match owned.node_resolution_mapping().and_then(|policy| {
            owned.write(
                std::path::Path::new(OWNED_RESOLUTION_PATH),
                OWNED_RESOLUTION_SOURCE.as_bytes(),
            )?;
            Ok(policy)
        }) {
            Ok(policy) => Some(policy),
            Err(error) => {
                let process = launch_failure(error);
                return HarnessExecution {
                    diagnostics: process.diagnostics.clone(),
                    process,
                };
            }
        }
    } else {
        None
    };
    let project = owned.root().to_string_lossy().into_owned();
    let limits = SandboxOptions {
        project_dir: Some(&project),
        source_file: source.as_deref(),
        instrumentation_target: instrumented_source.and(target.as_deref()),
        instrumented_source,
        ..limits
    };
    execute_owned_harness(
        owned.context(),
        harness,
        limits,
        owned.lease(),
        &python_bins,
        node_ownership.as_deref(),
    )
    .await
}

async fn execute_owned_harness(
    context: &ExecutionContext,
    harness: HarnessSpec,
    limits: SandboxOptions<'_>,
    workspace_lease: std::sync::Arc<tempfile::TempDir>,
    python_bins: &[std::path::PathBuf],
    node_ownership: Option<&str>,
) -> HarnessExecution {
    if let Err(error) = limits.validate() {
        let process = launch_failure(error);
        return HarnessExecution {
            diagnostics: process.diagnostics.clone(),
            process,
        };
    }
    let effective_network =
        if limits.network_policy == NetworkPolicy::Deny || harness.network == NetworkPolicy::Deny {
            NetworkPolicy::Deny
        } else {
            NetworkPolicy::Allow
        };
    if limits.runtime_profile == RuntimeProfile::Isolated
        && effective_network == NetworkPolicy::Allow
    {
        let process = launch_failure("isolated harnesses cannot enable network access");
        let diagnostic = FailureDiagnostic {
            domain: FailureDomain::Environment,
            kind: FailureKind::NetworkDenied,
            component: DiagnosticComponent::Sandbox,
            impact: DiagnosticImpact::Blocking,
            message: "network allow is incompatible with isolated execution".into(),
            process: None,
            limits: Some(ExecutionLimits {
                timeout_seconds: limits.timeout_seconds,
                memory_mb: limits.memory_mb,
                runtime_profile: limits.runtime_profile,
                network_policy: effective_network,
            }),
        };
        return HarnessExecution {
            process,
            diagnostics: vec![diagnostic],
        };
    }

    let (temporary, host_artifact, mut launch_cwd) = match harness.artifact.clone() {
        HarnessArtifact::Generated {
            code,
            relative_path,
        } => {
            let relative_path = match normalize_harness_path(&relative_path) {
                Ok(path) => path,
                Err(error) => {
                    let process = launch_failure(error);
                    return HarnessExecution {
                        diagnostics: process.diagnostics.clone(),
                        process,
                    };
                }
            };
            if !harness_extension_compatible(&relative_path, harness.source_mode) {
                let message =
                    incompatible_extension_message("harness", &relative_path, harness.source_mode);
                let process = launch_failure(message.clone());
                return HarnessExecution {
                    diagnostics: vec![FailureDiagnostic {
                        domain: FailureDomain::VerifierHarness,
                        kind: FailureKind::UnsupportedSourceMode,
                        component: DiagnosticComponent::FuzzHarness,
                        impact: DiagnosticImpact::Blocking,
                        message,
                        process: None,
                        limits: None,
                    }],
                    process,
                };
            }
            let overlay_root = &context.workspace_root;
            let package_overlay = harness.source_mode == SourceMode::Python
                && overlay_root.join("__init__.py").is_file();
            let code = match harness.source_mode {
                crate::types::SourceMode::TypeScript | crate::types::SourceMode::Tsx => {
                    resolve_generated_typescript_relative_imports(
                        &code,
                        context.target_source.source_file.as_deref(),
                    )
                }
                crate::types::SourceMode::Python => code,
            };
            let host_artifact = match ownership::owned_source_path(
                context,
                overlay_root,
                &overlay_root.join(&relative_path),
            )
            .and_then(|path| {
                let relative = path
                    .strip_prefix(overlay_root)
                    .map_err(|_| "generated artifact escapes owned workspace".to_string())?;
                let materialized_relative = if harness.source_mode == SourceMode::Python {
                    python_package_generated_relative_path(overlay_root, relative)
                } else {
                    relative.to_path_buf()
                };
                write_owned_file(overlay_root, &materialized_relative, code.as_bytes())
            }) {
                Ok(path) => path,
                Err(error) => {
                    let process = launch_failure(format!("failed to materialize harness: {error}"));
                    return HarnessExecution {
                        diagnostics: process.diagnostics.clone(),
                        process,
                    };
                }
            };
            let package_relative = context
                .target_package_root
                .strip_prefix(&context.workspace_root)
                .unwrap_or_else(|_| std::path::Path::new(""));
            let launch_cwd = if package_overlay {
                overlay_root.parent().unwrap_or(overlay_root).to_path_buf()
            } else {
                overlay_root.join(package_relative)
            };
            if let Err(error) = std::fs::create_dir_all(&launch_cwd) {
                let process = launch_failure(format!(
                    "failed to create harness working directory: {error}"
                ));
                return HarnessExecution {
                    diagnostics: process.diagnostics.clone(),
                    process,
                };
            }
            (Some(workspace_lease.clone()), host_artifact, launch_cwd)
        }
        HarnessArtifact::Existing { relative_path } => {
            let relative_path = match normalize_harness_path(&relative_path) {
                Ok(path) => path,
                Err(error) => {
                    let process = launch_failure(error);
                    return HarnessExecution {
                        diagnostics: process.diagnostics.clone(),
                        process,
                    };
                }
            };
            if !harness_extension_compatible(&relative_path, harness.source_mode) {
                let message =
                    incompatible_extension_message("existing", &relative_path, harness.source_mode);
                let process = launch_failure(message.clone());
                return HarnessExecution {
                    diagnostics: vec![FailureDiagnostic {
                        domain: FailureDomain::VerifierHarness,
                        kind: FailureKind::UnsupportedSourceMode,
                        component: DiagnosticComponent::Sandbox,
                        impact: DiagnosticImpact::Blocking,
                        message,
                        process: None,
                        limits: None,
                    }],
                    process,
                };
            }
            let host_artifact = context.workspace_root.join(&relative_path);
            let workspace_root = std::fs::canonicalize(&context.workspace_root)
                .unwrap_or_else(|_| context.workspace_root.clone());
            let canonical = match std::fs::canonicalize(&host_artifact) {
                Ok(path) if path.starts_with(&workspace_root) => path,
                Ok(_) => {
                    let process = launch_failure("existing harness escapes workspace root");
                    return HarnessExecution {
                        diagnostics: process.diagnostics.clone(),
                        process,
                    };
                }
                Err(error) => {
                    let process =
                        launch_failure(format!("existing harness is unavailable: {error}"));
                    return HarnessExecution {
                        diagnostics: process.diagnostics.clone(),
                        process,
                    };
                }
            };
            (
                Some(workspace_lease.clone()),
                canonical,
                context.target_package_root.clone(),
            )
        }
    };

    let active_python_bins = active_python_env_bins(
        std::env::var_os("VIRTUAL_ENV").as_deref(),
        std::env::var_os("CONDA_PREFIX").as_deref(),
    );
    let path_env = {
        let base = std::env::var("PATH").unwrap_or_default();
        let mut prefixes = Vec::new();
        prefixes.extend(
            active_python_bins
                .iter()
                .map(|bin| bin.to_string_lossy().into_owned()),
        );
        prefixes.extend(
            python_bins
                .iter()
                .map(|bin| bin.to_string_lossy().into_owned()),
        );
        for root in &context.dependency_roots {
            prefixes.push(
                root.join("node_modules/.bin")
                    .to_string_lossy()
                    .into_owned(),
            );
            prefixes.push(root.join(".venv/bin").to_string_lossy().into_owned());
        }
        if prefixes.is_empty() {
            base
        } else if base.is_empty() {
            prefixes.join(":")
        } else {
            format!("{}:{}", prefixes.join(":"), base)
        }
    };
    let executable_name = match harness.runtime {
        HarnessRuntime::Python
        | HarnessRuntime::Pytest
        | HarnessRuntime::Unittest
        | HarnessRuntime::DjangoRuntests
        | HarnessRuntime::SympyTest => "python3",
        HarnessRuntime::NodeScript | HarnessRuntime::NodeTest | HarnessRuntime::TsxScript => {
            if harness.runtime == HarnessRuntime::TsxScript {
                "tsx"
            } else {
                "node"
            }
        }
        HarnessRuntime::BunScript | HarnessRuntime::BunTest => "bun",
        HarnessRuntime::Vitest => "vitest",
        HarnessRuntime::Jest => "jest",
        HarnessRuntime::RepoTest => "npm",
        HarnessRuntime::Jazzer => "jazzer",
    };
    let mut executable = if limits.runtime_profile == RuntimeProfile::Isolated
        && harness.runtime != HarnessRuntime::Vitest
    {
        std::path::PathBuf::from(executable_name)
    } else {
        match which_binary(&path_env, executable_name) {
            Some(path) => std::path::PathBuf::from(path),
            None => {
                let process = launch_failure(format!(
                    "required runtime '{executable_name}' is unavailable"
                ));
                return HarnessExecution {
                    diagnostics: process.diagnostics.clone(),
                    process,
                };
            }
        }
    };
    let mut runtime_prefix_args = Vec::new();
    if limits.runtime_profile == RuntimeProfile::LocalTrusted && is_python_runtime(harness.runtime)
    {
        if let Some((uv, prefix_args)) = uv_python_runtime(
            &path_env,
            context,
            !active_python_bins.is_empty() || !python_bins.is_empty(),
        ) {
            executable = uv;
            runtime_prefix_args = prefix_args;
        }
    }
    let mut args = runtime_prefix_args;
    match harness.runtime {
        HarnessRuntime::Python => {}
        HarnessRuntime::Pytest => {
            args.extend(
                ["-m", "pytest", "-s", "-p", "no:cacheprovider", "--tb=short"].map(Into::into),
            );
        }
        HarnessRuntime::Unittest => {
            args.extend(["-m", "unittest", "-v"].map(Into::into));
        }
        HarnessRuntime::DjangoRuntests => {
            args.extend(
                ["tests/runtests.py", "--verbosity", "2", "--parallel", "1"].map(Into::into),
            );
            if context
                .workspace_root
                .join("tests/test_sqlite.py")
                .is_file()
            {
                args.push("--settings=test_sqlite".into());
            }
        }
        HarnessRuntime::SympyTest => {
            args.extend(["bin/test", "-C", "--verbose"].map(Into::into));
        }
        HarnessRuntime::NodeScript | HarnessRuntime::TsxScript => {
            if harness.runtime == HarnessRuntime::NodeScript {
                args.extend(["--no-warnings", "--experimental-transform-types"].map(Into::into));
            }
        }
        HarnessRuntime::BunScript => {}
        HarnessRuntime::NodeTest => {
            if harness.source_mode == SourceMode::Tsx
                && limits.runtime_profile == RuntimeProfile::LocalTrusted
            {
                let Some(tsx_loader) = tsx_project_import_path(
                    &context.target_package_root,
                    &context.dependency_roots,
                ) else {
                    let message = "running a TSX/JSX node:test file requires the project 'tsx' package in node_modules";
                    let process = launch_failure(message);
                    return HarnessExecution {
                        diagnostics: vec![FailureDiagnostic {
                            domain: FailureDomain::Environment,
                            kind: FailureKind::ToolUnavailable,
                            component: DiagnosticComponent::AuthoritativeTestRunner,
                            impact: DiagnosticImpact::Blocking,
                            message: message.into(),
                            process: process.termination.clone(),
                            limits: None,
                        }],
                        process,
                    };
                };
                args.extend([
                    std::ffi::OsString::from("--no-warnings"),
                    std::ffi::OsString::from("--import"),
                    std::ffi::OsString::from(format!("file://{}", tsx_loader.display())),
                    std::ffi::OsString::from("--test-reporter=tap"),
                    std::ffi::OsString::from("--test"),
                ]);
            } else {
                args.extend(
                    [
                        "--no-warnings",
                        "--experimental-transform-types",
                        "--test-reporter=tap",
                        "--test",
                    ]
                    .map(Into::into),
                );
            }
        }
        HarnessRuntime::BunTest => args.push("test".into()),
        HarnessRuntime::Vitest => args.extend(["run", "--reporter=json"].map(Into::into)),
        HarnessRuntime::Jest => args.extend(["--json"].map(Into::into)),
        HarnessRuntime::RepoTest => args.extend(["test", "--"].map(Into::into)),
        HarnessRuntime::Jazzer => {}
    }
    let python_module = matches!(harness.runtime, HarnessRuntime::Python)
        .then(|| module_run_for_python_source(&host_artifact))
        .flatten();
    if let Some((module_root, module_name)) = python_module {
        launch_cwd = module_root;
        args.extend(["-m".into(), module_name.into()]);
    } else if harness.runtime == HarnessRuntime::Unittest {
        let (unittest_cwd, unittest_target) =
            unittest_launch_target(&host_artifact, &context.workspace_root);
        launch_cwd = unittest_cwd;
        args.push(unittest_target);
    } else if harness.runtime == HarnessRuntime::DjangoRuntests {
        launch_cwd = context.workspace_root.clone();
        let label = django_runtests_label(&host_artifact, &context.workspace_root)
            .unwrap_or_else(|| host_artifact.to_string_lossy().into_owned());
        args.push(label.into());
    } else if harness.runtime == HarnessRuntime::SympyTest {
        launch_cwd = context.workspace_root.clone();
        let rel = host_artifact
            .strip_prefix(&context.workspace_root)
            .ok()
            .map(|path| path.as_os_str().to_os_string())
            .unwrap_or_else(|| host_artifact.clone().into_os_string());
        args.push(rel);
    } else {
        if harness.runtime == HarnessRuntime::Pytest {
            launch_cwd = pytest_launch_cwd(&host_artifact, &launch_cwd, &context.workspace_root);
        }
        args.push(host_artifact.clone().into_os_string());
    }
    for argument in harness.args.iter().chain(limits.harness_args.iter()) {
        match resolve_harness_arg(argument, &context.workspace_root) {
            Ok(value) => args.push(value),
            Err(error) => {
                let process = launch_failure(error);
                return HarnessExecution {
                    diagnostics: process.diagnostics.clone(),
                    process,
                };
            }
        }
    }
    let mut env = Vec::new();
    env.push(("PATH".into(), path_env.clone()));
    if is_python_runtime(harness.runtime) {
        // Project interpreters may read installed packages outside the source
        // snapshot; importing them must not generate bytecode in that owner.
        env.push(("PYTHONDONTWRITEBYTECODE".into(), "1".into()));
        // Keep BLAS/OpenMP thread pools bounded to a single thread by default
        // unless the host explicitly configured them so scientific Python
        // imports (OpenBLAS/NumPy/Pandas/SciPy) stay predictable in sandboxes.
        env.extend(python_thread_env_vars(|name| std::env::var(name).ok()));
        if harness.runtime == HarnessRuntime::SympyTest
            && std::env::var_os("PYTHONWARNINGS").is_none()
        {
            env.push((
                "PYTHONWARNINGS".into(),
                "ignore::UserWarning,ignore::SyntaxWarning".into(),
            ));
        }
    }
    let dependency_roots = context
        .dependency_roots
        .iter()
        .map(|root| root.to_string_lossy().into_owned())
        .collect::<Vec<_>>();
    let node_paths = node_dependency_paths(&context.dependency_roots);
    if !node_paths.is_empty() {
        env.push((
            "NODE_PATH".into(),
            node_paths.join(if cfg!(windows) { ";" } else { ":" }),
        ));
    }
    if !dependency_roots.is_empty() {
        env.push((
            "PYTHONPATH".into(),
            dependency_roots.join(if cfg!(windows) { ";" } else { ":" }),
        ));
    }
    let node_package_resolver = if matches!(
        harness.runtime,
        HarnessRuntime::NodeScript | HarnessRuntime::NodeTest | HarnessRuntime::TsxScript
    ) && harness.kind != HarnessKind::PortabilityProbe
    {
        match create_node_package_resolver(limits.runtime_profile) {
            Ok(resolver) => {
                let package_relative = context
                    .target_package_root
                    .strip_prefix(&context.workspace_root)
                    .unwrap_or_else(|_| std::path::Path::new(""));
                let overlay_root = &context.workspace_root;
                let overlay_target_root = overlay_root.join(package_relative);
                for (name, value) in [
                    (
                        "COURT_JESTER_NODE_RESOLUTION_MODE",
                        if matches!(harness.artifact, HarnessArtifact::Generated { .. }) {
                            "generated"
                        } else {
                            "existing"
                        }
                        .to_string(),
                    ),
                    (
                        "COURT_JESTER_NODE_OVERLAY_ROOT",
                        overlay_root.to_string_lossy().into_owned(),
                    ),
                    (
                        "COURT_JESTER_NODE_SOURCE_ROOT",
                        context.workspace_root.to_string_lossy().into_owned(),
                    ),
                    (
                        "COURT_JESTER_NODE_TARGET_ROOT",
                        context.target_package_root.to_string_lossy().into_owned(),
                    ),
                    (
                        "COURT_JESTER_NODE_OVERLAY_TARGET_ROOT",
                        overlay_target_root.to_string_lossy().into_owned(),
                    ),
                    (
                        "COURT_JESTER_NODE_GENERATED_ARTIFACT",
                        host_artifact.to_string_lossy().into_owned(),
                    ),
                ] {
                    env.push((name.into(), value));
                }
                Some(resolver)
            }
            Err(error) => {
                let process = launch_failure(error);
                return HarnessExecution {
                    diagnostics: process.diagnostics.clone(),
                    process,
                };
            }
        }
    } else {
        None
    };
    if let Some(resolver) = node_package_resolver.as_ref() {
        args.splice(
            0..0,
            [
                std::ffi::OsString::from("--experimental-loader"),
                resolver.loader.clone().into_os_string(),
            ],
        );
    }
    if let Some(policy) = node_ownership {
        let helper = context.workspace_root.join(OWNED_RESOLUTION_PATH);
        env.push(("COURT_JESTER_NODE_OWNERSHIP".into(), policy.into()));
        env.push((
            "COURT_JESTER_NODE_OWNERSHIP_HELPER".into(),
            helper.to_string_lossy().into_owned(),
        ));
        if !env
            .iter()
            .any(|(name, _)| name == "COURT_JESTER_NODE_OVERLAY_ROOT")
        {
            env.push((
                "COURT_JESTER_NODE_OVERLAY_ROOT".into(),
                context.workspace_root.to_string_lossy().into_owned(),
            ));
        }
        let bun_index = match harness.runtime {
            HarnessRuntime::BunScript => Some(0),
            HarnessRuntime::BunTest => Some(1),
            _ => None,
        };
        if let Some(index) = bun_index {
            args.splice(index..index, ["--preload".into(), helper.into_os_string()]);
        } else {
            let preload = format!("--require={}", helper.display());
            if let Some((_, options)) = env.iter_mut().find(|(name, _)| name == "NODE_OPTIONS") {
                *options = format!("{preload} {options}");
            } else {
                env.push(("NODE_OPTIONS".into(), preload));
            }
        }
    }
    let runtime_guard =
        if effective_network == NetworkPolicy::Deny || limits.instrumented_source.is_some() {
            match create_network_guard(limits.runtime_profile, limits.instrumented_source) {
                Ok(guard) => Some(std::sync::Arc::new(guard)),
                Err(error) => {
                    let process = launch_failure(error);
                    return HarnessExecution {
                        diagnostics: process.diagnostics.clone(),
                        process,
                    };
                }
            }
        } else {
            None
        };
    if let Some(guard) = runtime_guard.as_ref() {
        if effective_network == NetworkPolicy::Deny {
            match harness.source_mode {
                SourceMode::Python => apply_network_guard(&mut env, &Language::Python, guard),
                SourceMode::TypeScript | SourceMode::Tsx
                    if harness.runtime != HarnessRuntime::Vitest =>
                {
                    apply_network_guard(&mut env, &Language::TypeScript, guard)
                }
                SourceMode::TypeScript | SourceMode::Tsx => {}
            }
        }
        if let (Some(target), Some(payload)) = (
            limits.instrumentation_target,
            guard.instrumented_source.as_ref(),
        ) {
            env.push(("COURT_JESTER_INSTRUMENT_TARGET".into(), target.into()));
            env.push((
                "COURT_JESTER_INSTRUMENT_PAYLOAD".into(),
                payload.to_string_lossy().into_owned(),
            ));
            if !(matches!(
                harness.runtime,
                HarnessRuntime::BunScript | HarnessRuntime::BunTest
            ) || harness.runtime == HarnessRuntime::Vitest
                && effective_network == NetworkPolicy::Deny)
            {
                let preload = format!("--require={}", guard.instrumentation_preload.display());
                if let Some((_, value)) = env.iter_mut().find(|(name, _)| name == "NODE_OPTIONS") {
                    *value = format!("{preload} {value}");
                } else {
                    env.push(("NODE_OPTIONS".into(), preload));
                }
            }
        }
        let bun_preload_index = match harness.runtime {
            HarnessRuntime::BunScript => Some(0),
            HarnessRuntime::BunTest => Some(1),
            _ => None,
        };
        if let Some(index) = bun_preload_index {
            let mut preloads = Vec::new();
            if effective_network == NetworkPolicy::Deny {
                preloads.extend([
                    std::ffi::OsString::from("--preload"),
                    guard.node_preload.clone().into_os_string(),
                ]);
            }
            if limits.instrumented_source.is_some() {
                preloads.extend([
                    std::ffi::OsString::from("--preload"),
                    guard.instrumentation_preload.clone().into_os_string(),
                ]);
            }
            args.splice(index..index, preloads);
            env.retain(|(name, _)| name != "NODE_OPTIONS");
        }
        if harness.runtime == HarnessRuntime::Vitest && effective_network == NetworkPolicy::Allow {
            if let Ok((_, legacy_threads)) = vitest_project_entrypoint(&executable) {
                if legacy_threads {
                    args.splice(
                        2..2,
                        [
                            std::ffi::OsString::from("--threads"),
                            std::ffi::OsString::from("false"),
                        ],
                    );
                } else {
                    args.splice(
                        2..2,
                        [
                            std::ffi::OsString::from("--pool=forks"),
                            std::ffi::OsString::from("--maxWorkers=1"),
                            std::ffi::OsString::from("--minWorkers=1"),
                        ],
                    );
                }
            }
        }
        if harness.runtime == HarnessRuntime::Vitest && effective_network == NetworkPolicy::Deny {
            let (vitest_entrypoint, legacy_threads) = match vitest_project_entrypoint(&executable) {
                Ok(package) => package,
                Err(error) => {
                    let process = launch_failure(error);
                    return HarnessExecution {
                        diagnostics: process.diagnostics.clone(),
                        process,
                    };
                }
            };
            let Some(node) = which_binary(&path_env, "node") else {
                let process = launch_failure(
                    "required runtime 'node' is unavailable for the Vitest coordinator",
                );
                return HarnessExecution {
                    diagnostics: process.diagnostics.clone(),
                    process,
                };
            };
            executable = node.into();
            if legacy_threads {
                args.splice(
                    2..2,
                    [
                        std::ffi::OsString::from("--threads"),
                        std::ffi::OsString::from("false"),
                    ],
                );
            } else {
                args.splice(
                    2..2,
                    [
                        std::ffi::OsString::from("--pool=forks"),
                        std::ffi::OsString::from("--maxWorkers=1"),
                        std::ffi::OsString::from("--minWorkers=1"),
                    ],
                );
            }
            args.splice(
                0..0,
                [
                    guard.vitest_coordinator.clone().into_os_string(),
                    vitest_entrypoint.into_os_string(),
                    guard.node_preload.clone().into_os_string(),
                    guard.instrumentation_preload.clone().into_os_string(),
                ],
            );
        }
    }
    let command_summary = format_command_summary(&executable, &args, &context.workspace_root);
    let plan = LaunchPlan {
        executable,
        args,
        cwd: launch_cwd,
        env: env
            .into_iter()
            .map(|(name, value)| (name.into(), value.into()))
            .collect(),
        host_artifact,
        container_artifact: None,
    };
    let execution_limits = ExecutionLimits {
        timeout_seconds: limits.timeout_seconds,
        memory_mb: limits.memory_mb,
        runtime_profile: limits.runtime_profile,
        network_policy: effective_network,
    };
    let is_typescript = !matches!(harness.source_mode, SourceMode::Python);
    let mut process = if limits.runtime_profile == RuntimeProfile::Isolated {
        let mut isolated = run_harness_in_docker(
            temporary.clone(),
            &plan.host_artifact,
            &plan.cwd,
            context,
            &harness,
            runtime_guard.clone(),
            limits,
            None,
            node_ownership,
        )
        .await;
        if harness.kind == HarnessKind::GeneratedVerifier
            && is_typescript
            && native_dependency_load_failed(&isolated)
        {
            let Some(target_file) = context.target_source.source_file.as_deref() else {
                return HarnessExecution {
                    process: isolated,
                    diagnostics: Vec::new(),
                };
            };
            let Some(target_relative) =
                target_file
                    .strip_prefix(&context.workspace_root)
                    .ok()
                    .map(|path| {
                        path.to_string_lossy()
                            .replace(std::path::MAIN_SEPARATOR, "/")
                    })
            else {
                return HarnessExecution {
                    process: isolated,
                    diagnostics: Vec::new(),
                };
            };
            let mut candidates = isolated_virtual_type_import_candidates(context);
            if let Some(package_name) = isolated_failure_package_name(context, &isolated) {
                if candidates.contains_key(&package_name) {
                    candidates.retain(|specifier, _| specifier == &package_name);
                }
            }
            let target_redirects = isolated_typescript_barrel_redirects(context);
            let has_redirects = !target_redirects.is_empty();
            let import_redirects = BTreeMap::from([(target_relative.clone(), target_redirects)]);
            let mut retry_candidates = candidates.into_iter().map(Some).collect::<Vec<_>>();
            if has_redirects {
                retry_candidates.insert(0, None);
            }
            'candidate: for candidate in retry_candidates {
                let mut virtual_imports = BTreeMap::new();
                if let Some((specifier, names)) = candidate {
                    virtual_imports.insert(
                        target_relative.clone(),
                        BTreeMap::from([(specifier, names)]),
                    );
                }
                for _ in 0..32 {
                    let configuration = serde_json::json!({
                        "removals": &virtual_imports,
                        "redirects": &import_redirects,
                    });
                    let Some(serialized) = serde_json::to_string(&configuration).ok() else {
                        break;
                    };
                    let retry = run_harness_in_docker(
                        temporary.clone(),
                        &plan.host_artifact,
                        &plan.cwd,
                        context,
                        &harness,
                        runtime_guard.clone(),
                        limits,
                        Some(&serialized),
                        node_ownership,
                    )
                    .await;
                    if !native_dependency_load_failed(&retry) {
                        isolated = retry;
                        break 'candidate;
                    }
                    let Some((importer, specifier, names)) =
                        isolated_virtual_type_import_candidate_from_failure(
                            context,
                            &retry,
                            &virtual_imports,
                        )
                    else {
                        break;
                    };
                    virtual_imports
                        .entry(importer)
                        .or_default()
                        .insert(specifier, names);
                }
            }
        }
        isolated
    } else {
        run_launch_command(
            &plan,
            limits.timeout_seconds,
            limits.memory_mb,
            limits.runtime_profile,
            effective_network,
            is_typescript,
        )
        .await
    };
    let mut diagnostics = harness_diagnostics_with_command(
        harness.test_adapter,
        &process,
        &execution_limits,
        Some(&command_summary),
    );
    if matches!(harness.kind, HarnessKind::GeneratedVerifier)
        && process
            .termination
            .as_ref()
            .is_some_and(|termination| matches!(termination.kind, ProcessTerminationKind::Exited))
        && !diagnostics.iter().any(|diagnostic| {
            diagnostic.domain == FailureDomain::Environment
                && diagnostic.kind == FailureKind::ModuleLoad
        })
    {
        let combined = format!("{}\n{}", process.stdout, process.stderr);
        match parse_harness_events(&combined) {
            Ok(summary) if !summary.harness_completed => diagnostics.push(FailureDiagnostic {
                domain: FailureDomain::VerifierHarness,
                kind: FailureKind::HarnessProtocol,
                component: DiagnosticComponent::FuzzHarness,
                impact: DiagnosticImpact::Blocking,
                message: "generated verifier did not emit harness_completed".into(),
                process: process.termination.clone(),
                limits: Some(execution_limits.clone()),
            }),
            Err(error) => diagnostics.push(FailureDiagnostic {
                domain: FailureDomain::VerifierHarness,
                kind: FailureKind::HarnessProtocol,
                component: DiagnosticComponent::FuzzHarness,
                impact: DiagnosticImpact::Blocking,
                message: error,
                process: process.termination.clone(),
                limits: Some(execution_limits.clone()),
            }),
            _ => {}
        }
    }
    process.diagnostics = diagnostics.clone();
    drop(temporary);
    HarnessExecution {
        process,
        diagnostics,
    }
}
