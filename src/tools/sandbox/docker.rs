//! Isolated Docker harness execution, image/daemon readiness probes,
//! dependency mount mapping, and container lifecycle supervision.

use std::collections::HashSet;
use std::time::Instant;
use tokio::process::Command;

use crate::types::*;

use super::docker_lifecycle::{supervise_docker_lifecycle, DockerLifecycle};
use super::instrumentation::normalize_harness_path;
use super::network_guard::NetworkGuard;
use super::node_resolver::{
    create_node_package_resolver_with_virtual_type_imports, node_package_resolver_roots,
};
use super::process::{launch_failure, run_command_with_limits, termination};
use super::{runtime_tempdir, which_binary, OWNED_RESOLUTION_PATH};

pub(super) fn materialization_entry_is_ignored(
    source_root: &std::path::Path,
    source: &std::path::Path,
    name: &std::ffi::OsStr,
) -> bool {
    if matches!(
        name.to_str(),
        Some(
            ".git"
                | ".hg"
                | ".svn"
                | "target"
                | "node_modules"
                | "__pycache__"
                | ".pytest_cache"
                | ".mypy_cache"
                | ".venv"
                | "venv"
                | ".ruff_cache"
                | "dist"
                | "build"
        )
    ) {
        return true;
    }
    name == std::ffi::OsStr::new("results")
        && source.strip_prefix(source_root).ok() == Some(std::path::Path::new("bench"))
}

pub(super) fn copy_materialization_tree(
    source: &std::path::Path,
    destination: &std::path::Path,
    trusted_source_root: Option<&std::path::Path>,
) -> std::io::Result<()> {
    let source_root = std::fs::canonicalize(source)?;
    let trusted_source_root = trusted_source_root.map(std::fs::canonicalize).transpose()?;
    let mut active_directories = HashSet::new();
    copy_materialization_tree_inner(
        source,
        destination,
        &source_root,
        trusted_source_root.as_deref(),
        &mut active_directories,
    )
}

pub(super) fn materialization_path_is_allowed(
    path: &std::path::Path,
    source_root: &std::path::Path,
    trusted_source_root: Option<&std::path::Path>,
) -> bool {
    path.starts_with(source_root)
        || trusted_source_root.is_some_and(|trusted| path.starts_with(trusted))
}

fn copy_materialization_tree_inner(
    source: &std::path::Path,
    destination: &std::path::Path,
    source_root: &std::path::Path,
    trusted_source_root: Option<&std::path::Path>,
    active_directories: &mut HashSet<std::path::PathBuf>,
) -> std::io::Result<()> {
    let canonical_source = std::fs::canonicalize(source)?;
    if !materialization_path_is_allowed(&canonical_source, source_root, trusted_source_root)
        || !active_directories.insert(canonical_source.clone())
    {
        return Ok(());
    }
    let result = (|| {
        std::fs::create_dir_all(destination)?;
        for entry in std::fs::read_dir(source)? {
            let entry = entry?;
            if materialization_entry_is_ignored(source_root, &canonical_source, &entry.file_name())
            {
                continue;
            }
            let source_path = entry.path();
            let destination_path = destination.join(entry.file_name());
            let file_type = entry.file_type()?;
            if file_type.is_symlink() {
                let resolved = match std::fs::canonicalize(&source_path) {
                    Ok(resolved) => resolved,
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
                    Err(error) => return Err(error),
                };
                if !materialization_path_is_allowed(&resolved, source_root, trusted_source_root) {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::PermissionDenied,
                        format!(
                            "materialization symlink escapes source root: {}",
                            source_path.display()
                        ),
                    ));
                }
                if resolved.is_dir() {
                    copy_materialization_tree_inner(
                        &resolved,
                        &destination_path,
                        source_root,
                        trusted_source_root,
                        active_directories,
                    )?;
                } else if resolved.is_file() {
                    std::fs::copy(resolved, destination_path)?;
                }
            } else if file_type.is_dir() {
                copy_materialization_tree_inner(
                    &source_path,
                    &destination_path,
                    source_root,
                    trusted_source_root,
                    active_directories,
                )?;
            } else if file_type.is_file() {
                std::fs::copy(&source_path, destination_path)?;
            }
        }
        Ok(())
    })();
    active_directories.remove(&canonical_source);
    result
}

pub(super) fn docker_image_for_harness<'a>(
    configured_image: &'a str,
    runtime: &crate::types::HarnessRuntime,
) -> &'a str {
    if matches!(
        runtime,
        crate::types::HarnessRuntime::BunScript | crate::types::HarnessRuntime::BunTest
    ) && configured_image == crate::types::DEFAULT_TYPESCRIPT_DOCKER_IMAGE
    {
        crate::types::DEFAULT_BUN_DOCKER_IMAGE
    } else {
        configured_image
    }
}

pub(super) fn docker_runtime_user(_has_node_dependency_bind: bool) -> String {
    #[cfg(target_os = "macos")]
    if _has_node_dependency_bind {
        // Docker Desktop can transiently expose read-only pnpm store files with
        // host-only modes. Root may read the bind but cannot write it.
        return "0:0".to_string();
    }
    let uid = unsafe { libc::getuid() };
    let gid = unsafe { libc::getgid() };
    format!("{uid}:{gid}")
}

pub async fn docker_daemon_ready() -> Result<(), String> {
    docker_daemon_ready_with_limits(10.0, 128).await
}

pub async fn docker_daemon_ready_with_limits(timeout: f64, memory_mb: u64) -> Result<(), String> {
    docker_readiness_output(&["info"], timeout, memory_mb)
        .await
        .map(|_| ())
}

pub async fn docker_image_id(image: &str) -> Result<String, String> {
    docker_image_id_with_limits(image, 10.0, 128).await
}

pub async fn docker_image_id_with_limits(
    image: &str,
    timeout: f64,
    memory_mb: u64,
) -> Result<String, String> {
    if image.trim().is_empty() || image.starts_with('-') {
        return Err("docker image must be non-empty and must not begin with '-'".into());
    }
    let output = docker_readiness_output(&["image", "inspect", image], timeout, memory_mb).await?;
    serde_json::from_str::<serde_json::Value>(&output)
        .ok()
        .and_then(|v| v.get(0)?.get("Id")?.as_str().map(str::to_owned))
        .ok_or_else(|| "docker image inspect returned no image id".into())
}

async fn docker_readiness_output(
    args: &[&str],
    timeout: f64,
    memory_mb: u64,
) -> Result<String, String> {
    if !timeout.is_finite() || timeout <= 0.0 || memory_mb == 0 {
        return Err("Docker readiness requires finite positive timeout and memory limits".into());
    }
    let result = docker_output(args, timeout, memory_mb).await;
    if !docker_command_succeeded(&result) {
        return Err(format!(
            "Docker {} readiness probe failed (exit {:?}): {}",
            args.join(" "),
            result.exit_code,
            result.stderr.trim()
        ));
    }
    Ok(result.stdout)
}

pub(super) fn docker_command_succeeded(result: &ExecutionResult) -> bool {
    result.exit_code == Some(0) && !result.timed_out && !result.memory_error
}

pub(super) fn docker_lifecycle_failure(
    operation: &str,
    result: ExecutionResult,
    cleanup: Option<&ExecutionResult>,
) -> ExecutionResult {
    let mut failure = launch_failure(format!(
        "Docker {operation} failed (client exit {:?}): {}",
        result.exit_code,
        result.stderr.trim()
    ));
    failure.timed_out = result.timed_out;
    failure.memory_error = result.memory_error;
    failure.duration_ms = result.duration_ms;
    if result.timed_out || result.memory_error {
        failure.termination = result.termination;
        for diagnostic in &mut failure.diagnostics {
            diagnostic.kind = if result.memory_error {
                FailureKind::MemoryLimit
            } else {
                FailureKind::Timeout
            };
            diagnostic.process = failure.termination.clone();
        }
    }
    if let Some(cleanup) = cleanup.filter(|output| !docker_command_succeeded(output)) {
        let message = format!(
            "Container cleanup could not be confirmed: {}",
            cleanup.stderr.trim()
        );
        failure.stderr.push_str(&format!("\n{message}"));
        for diagnostic in &mut failure.diagnostics {
            diagnostic.message.push_str(&format!("; {message}"));
        }
    }
    failure
}

pub(super) async fn docker_output(args: &[&str], timeout: f64, memory_mb: u64) -> ExecutionResult {
    docker_program_output(std::path::Path::new("docker"), args, timeout, memory_mb).await
}

pub(super) async fn docker_program_output(
    program: &std::path::Path,
    args: &[&str],
    timeout: f64,
    memory_mb: u64,
) -> ExecutionResult {
    if timeout <= 0.0 {
        let mut result = launch_failure("Docker lifecycle deadline exhausted");
        result.timed_out = true;
        result.termination = Some(termination(ProcessTerminationKind::TimedOut, None, None));
        return result;
    }
    let mut command = Command::new(program);
    command
        .args(args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true);
    run_command_with_limits(
        command,
        timeout,
        memory_mb,
        RuntimeProfile::LocalTrusted,
        NetworkPolicy::Deny,
        true,
        "docker unavailable",
    )
    .await
}

#[derive(Debug)]
pub(super) struct DockerPathMapping {
    pub(super) project_root: std::path::PathBuf,
    pub(super) container_artifact: std::path::PathBuf,
    pub(super) container_cwd: std::path::PathBuf,
}

pub(super) fn docker_path_mapping(
    source_root: &std::path::Path,
    project_root: &std::path::Path,
    host_artifact: &std::path::Path,
    launch_cwd: &std::path::Path,
) -> Result<DockerPathMapping, String> {
    let source_root = std::fs::canonicalize(source_root)
        .map_err(|error| format!("docker source root is unavailable: {error}"))?;
    std::fs::canonicalize(project_root)
        .map_err(|error| format!("docker project mirror is unavailable: {error}"))?;
    let host_artifact = std::fs::canonicalize(host_artifact)
        .map_err(|error| format!("docker harness artifact is unavailable: {error}"))?;
    let artifact_relative = host_artifact
        .strip_prefix(&source_root)
        .ok()
        .filter(|path| !path.as_os_str().is_empty())
        .ok_or_else(|| "docker harness artifact is outside the project mirror".to_string())?;
    let artifact_relative = normalize_harness_path(artifact_relative)?;
    let launch_cwd = std::fs::canonicalize(launch_cwd)
        .map_err(|error| format!("docker harness working directory is unavailable: {error}"))?;
    let cwd_relative = launch_cwd
        .strip_prefix(&source_root)
        .map_err(|_| "docker harness working directory is outside the project mirror")?;

    Ok(DockerPathMapping {
        project_root: project_root.to_path_buf(),
        container_artifact: std::path::Path::new("/workspace").join(artifact_relative),
        container_cwd: std::path::Path::new("/workspace").join(cwd_relative),
    })
}

pub(super) const DOCKER_DEPENDENCY_WORKSPACE: &str = "/court-jester/dependencies";

#[derive(Debug, PartialEq, Eq)]
pub(super) struct DockerDependencyMapping {
    pub(super) workspace_root: std::path::PathBuf,
    pub(super) container_roots: Vec<String>,
    pub(super) node_paths: Vec<String>,
    pub(super) node_bin_paths: Vec<String>,
}

pub(super) fn docker_dependency_mapping(
    workspace_root: &std::path::Path,
    dependency_roots: &[std::path::PathBuf],
) -> Result<DockerDependencyMapping, String> {
    let workspace_root = std::fs::canonicalize(workspace_root)
        .map_err(|error| format!("docker dependency workspace is unavailable: {error}"))?;
    let container_workspace = std::path::Path::new(DOCKER_DEPENDENCY_WORKSPACE);
    let mut container_roots = Vec::new();
    let mut node_paths = Vec::new();
    let mut node_bin_paths = Vec::new();

    for dependency in dependency_roots {
        let canonical = match std::fs::canonicalize(dependency) {
            Ok(path) if path.is_dir() => path,
            _ => continue,
        };
        let Ok(relative) = canonical.strip_prefix(&workspace_root) else {
            continue;
        };
        let container_root = if relative.as_os_str().is_empty() {
            container_workspace.to_path_buf()
        } else {
            container_workspace.join(relative)
        };
        let container_root = container_root.to_string_lossy().into_owned();
        if container_roots
            .iter()
            .any(|existing| existing == &container_root)
        {
            continue;
        }
        if canonical.join("node_modules").is_dir() {
            node_paths.push(
                std::path::Path::new(&container_root)
                    .join("node_modules")
                    .to_string_lossy()
                    .into_owned(),
            );
            node_bin_paths.push(
                std::path::Path::new(&container_root)
                    .join("node_modules/.bin")
                    .to_string_lossy()
                    .into_owned(),
            );
        }
        container_roots.push(container_root);
    }

    Ok(DockerDependencyMapping {
        workspace_root,
        container_roots,
        node_paths,
        node_bin_paths,
    })
}

pub(super) fn docker_project_module_path(
    workspace_root: &std::path::Path,
    target_package_root: &std::path::Path,
    dependency_roots: &[std::path::PathBuf],
    package_relative_paths: &[&std::path::Path],
) -> Option<String> {
    let workspace_root = std::fs::canonicalize(workspace_root).ok()?;
    for root in std::iter::once(target_package_root)
        .chain(dependency_roots.iter().map(std::path::PathBuf::as_path))
    {
        let Ok(canonical_root) = std::fs::canonicalize(root) else {
            continue;
        };
        if canonical_root.strip_prefix(&workspace_root).is_err() {
            continue;
        }
        for package_relative_path in package_relative_paths {
            let logical_path = canonical_root
                .join("node_modules")
                .join(package_relative_path);
            let Ok(resolved_path) = std::fs::canonicalize(&logical_path) else {
                continue;
            };
            if !resolved_path.is_file() {
                continue;
            }
            let Ok(resolved_relative) = resolved_path.strip_prefix(&workspace_root) else {
                continue;
            };
            return Some(
                std::path::Path::new(DOCKER_DEPENDENCY_WORKSPACE)
                    .join(resolved_relative)
                    .to_string_lossy()
                    .into_owned(),
            );
        }
    }
    None
}

pub(super) fn insert_docker_environment(create: &mut Vec<String>, value: String) {
    let image_index = create.len() - 1;
    create.splice(image_index..image_index, ["-e".to_string(), value]);
}

pub(super) fn append_docker_node_preload(create: &mut Vec<String>, preload: &str) {
    let option = format!("--require={preload}");
    for index in 1..create.len() {
        if create[index - 1] == "-e" && create[index].starts_with("NODE_OPTIONS=") {
            create[index].push(' ');
            create[index].push_str(&option);
            return;
        }
    }
    insert_docker_environment(create, format!("NODE_OPTIONS={option}"));
}

pub(super) fn configure_docker_node_loader(
    runtime: crate::types::HarnessRuntime,
    loader: &str,
    command: &mut Vec<String>,
) -> Option<String> {
    match runtime {
        crate::types::HarnessRuntime::NodeScript | crate::types::HarnessRuntime::NodeTest => {
            command.splice(
                1..1,
                ["--experimental-loader".to_string(), loader.to_string()],
            );
            None
        }
        crate::types::HarnessRuntime::Vitest => {
            command.splice(
                1..1,
                ["--experimental-loader".to_string(), loader.to_string()],
            );
            Some(format!("NODE_OPTIONS=--experimental-loader={loader}"))
        }
        crate::types::HarnessRuntime::TsxScript => {
            Some(format!("NODE_OPTIONS=--experimental-loader={loader}"))
        }
        _ => None,
    }
}

pub(super) fn configure_docker_typescript_loader(loader: &str, command: &mut Vec<String>) {
    command.splice(
        1..1,
        ["--experimental-loader".to_string(), loader.to_string()],
    );
}

pub(super) fn native_dependency_load_failed(process: &ExecutionResult) -> bool {
    let output = format!("{}\n{}", process.stderr, process.stdout).to_ascii_lowercase();
    [
        "invalid elf header",
        "exec format error",
        "another platform",
        "could not locate the query engine for runtime",
        "does not provide an export named",
    ]
    .iter()
    .any(|fragment| output.contains(fragment))
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn run_harness_in_docker(
    temporary_lease: Option<std::sync::Arc<tempfile::TempDir>>,
    host_artifact: &std::path::Path,
    launch_cwd: &std::path::Path,
    context: &crate::types::ExecutionContext,
    harness: &crate::types::HarnessSpec,
    network_guard_lease: Option<std::sync::Arc<NetworkGuard>>,
    limits: crate::types::SandboxOptions<'_>,
    isolated_type_import: Option<&str>,
    node_ownership: Option<&str>,
) -> ExecutionResult {
    let root = temporary_lease
        .as_ref()
        .map(|_| context.workspace_root.as_path());
    let network_guard = network_guard_lease.as_deref();
    let image = docker_image_for_harness(limits.docker_image.unwrap_or_default(), &harness.runtime);
    let started = Instant::now();
    let remaining = || (limits.timeout_seconds - started.elapsed().as_secs_f64()).max(0.0);
    let image_check =
        docker_output(&["image", "inspect", image], remaining(), limits.memory_mb).await;
    if !docker_command_succeeded(&image_check) {
        return docker_lifecycle_failure("image inspect", image_check, None);
    }

    let mirror = if root.is_none() {
        match runtime_tempdir(crate::types::RuntimeProfile::Isolated) {
            Ok(directory) => Some(directory),
            Err(error) => {
                return launch_failure(format!(
                    "docker setup failed creating project mirror: {error}"
                ));
            }
        }
    } else {
        None
    };
    if let Some(mirror) = mirror.as_ref() {
        if let Err(error) = copy_materialization_tree(
            &context.workspace_root,
            mirror.path(),
            context.materialization_source_root.as_deref(),
        ) {
            return launch_failure(format!(
                "docker setup failed materializing project mirror: {error}"
            ));
        }
    }
    let source_root = root.unwrap_or(&context.workspace_root);
    let project_root = root
        .or_else(|| mirror.as_ref().map(|directory| directory.path()))
        .unwrap_or(source_root);
    let mapping = match docker_path_mapping(source_root, project_root, host_artifact, launch_cwd) {
        Ok(mapping) => mapping,
        Err(error) => return launch_failure(error),
    };
    let project_root = mapping.project_root;
    let container_artifact = mapping.container_artifact;
    let container_cwd = mapping.container_cwd;

    let container = format!(
        "court-jester-harness-{}-{}",
        std::process::id(),
        started.elapsed().as_nanos()
    );
    let runtime_user = docker_runtime_user(
        context
            .dependency_roots
            .iter()
            .any(|root| root.join("node_modules").is_dir()),
    );
    let mut create = vec![
        "create".to_string(),
        "--name".to_string(),
        container.clone(),
        "--pull=never".to_string(),
        "--network".to_string(),
        "none".to_string(),
        "--cpus".to_string(),
        "1".to_string(),
        "--memory".to_string(),
        format!("{}m", limits.memory_mb),
        "--memory-swap".to_string(),
        format!("{}m", limits.memory_mb),
        "--pids-limit".to_string(),
        "128".to_string(),
        "--read-only".to_string(),
        "--tmpfs".to_string(),
        "/tmp:rw,nosuid,nodev,noexec,size=64m".to_string(),
        "--ulimit".to_string(),
        "fsize=10485760:10485760".to_string(),
        "--user".to_string(),
        runtime_user,
        "-e".to_string(),
        "HOME=/tmp".to_string(),
        "-e".to_string(),
        "PYTHONDONTWRITEBYTECODE=1".to_string(),
        "--mount".to_string(),
        format!(
            "type=bind,src={},dst=/workspace,readonly",
            project_root.display()
        ),
        "--workdir".to_string(),
        container_cwd.to_string_lossy().into_owned(),
        image.to_string(),
    ];

    let dependency_workspace = context
        .materialization_source_root
        .as_deref()
        .unwrap_or(&context.workspace_root);
    let dependency_mapping =
        match docker_dependency_mapping(dependency_workspace, &context.dependency_roots) {
            Ok(mapping) => mapping,
            Err(error) => return launch_failure(error),
        };
    let resolver_roots =
        node_package_resolver_roots(&context.target_package_root, &context.dependency_roots)
            .into_iter()
            .map(std::path::PathBuf::from)
            .collect::<Vec<_>>();
    let resolver_mapping = match docker_dependency_mapping(dependency_workspace, &resolver_roots) {
        Ok(mapping) => mapping,
        Err(error) => return launch_failure(error),
    };
    #[cfg(unix)]
    {
        let mut dependency_links = vec![(
            dependency_workspace.join("node_modules"),
            project_root.join("node_modules"),
            std::path::Path::new(DOCKER_DEPENDENCY_WORKSPACE).join("node_modules"),
        )];
        if let Some(target_relative) = context
            .target_package_root
            .strip_prefix(dependency_workspace)
            .ok()
            .or_else(|| {
                context
                    .target_package_root
                    .strip_prefix(&context.workspace_root)
                    .ok()
            })
            .filter(|relative| !relative.as_os_str().is_empty())
        {
            dependency_links.push((
                dependency_workspace
                    .join(target_relative)
                    .join("node_modules"),
                project_root.join(target_relative).join("node_modules"),
                std::path::Path::new(DOCKER_DEPENDENCY_WORKSPACE)
                    .join(target_relative)
                    .join("node_modules"),
            ));
        }
        for (host_source, host_link, container_target) in dependency_links {
            if !host_source.is_dir() || std::fs::symlink_metadata(&host_link).is_ok() {
                continue;
            }
            if let Some(parent) = host_link.parent() {
                if let Err(error) = std::fs::create_dir_all(parent) {
                    return launch_failure(format!(
                        "docker setup failed preparing project dependency link: {error}"
                    ));
                }
            }
            if let Err(error) = std::os::unix::fs::symlink(container_target, &host_link) {
                return launch_failure(format!(
                    "docker setup failed linking project dependencies: {error}"
                ));
            }
        }
    }
    let portable_typescript = docker_project_module_path(
        dependency_workspace,
        &context.target_package_root,
        &context.dependency_roots,
        &[std::path::Path::new("typescript/lib/typescript.js")],
    );
    let portable_vitest = if harness.runtime == crate::types::HarnessRuntime::Vitest {
        docker_project_module_path(
            dependency_workspace,
            &context.target_package_root,
            &context.dependency_roots,
            &[
                std::path::Path::new("vitest/dist/node.mjs"),
                std::path::Path::new("vitest/dist/node.js"),
            ],
        )
        .zip(portable_typescript.clone())
    } else {
        None
    };
    let use_portable_typescript = portable_typescript.is_some()
        && (matches!(
            harness.runtime,
            crate::types::HarnessRuntime::NodeScript | crate::types::HarnessRuntime::NodeTest
        ) || portable_vitest.is_some());
    let python_paths = dependency_mapping.container_roots;
    let node_paths = dependency_mapping.node_paths;
    let node_bin_paths = dependency_mapping.node_bin_paths;
    let container_node_resolver_roots = resolver_mapping.container_roots;
    if !python_paths.is_empty() || !container_node_resolver_roots.is_empty() {
        create.insert(create.len() - 1, "--mount".to_string());
        create.insert(
            create.len() - 1,
            format!(
                "type=bind,src={},dst={},readonly",
                dependency_mapping.workspace_root.display(),
                DOCKER_DEPENDENCY_WORKSPACE
            ),
        );
    }
    if !python_paths.is_empty() {
        create.insert(create.len() - 1, "-e".to_string());
        create.insert(
            create.len() - 1,
            format!("PYTHONPATH={}", python_paths.join(":")),
        );
    }
    if !node_paths.is_empty() {
        create.insert(create.len() - 1, "-e".to_string());
        create.insert(
            create.len() - 1,
            format!("NODE_PATH={}", node_paths.join(":")),
        );
    }
    if !node_bin_paths.is_empty() {
        create.insert(create.len() - 1, "-e".to_string());
        create.insert(
            create.len() - 1,
            format!(
                "PATH={}:/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin",
                node_bin_paths.join(":")
            ),
        );
    }
    if portable_vitest.is_some() {
        let Some(guard) = network_guard else {
            return launch_failure("portable Vitest execution requires the runtime guard");
        };
        for (source, destination) in [
            (
                &guard.portable_vitest_coordinator,
                "/court-jester/portable-vitest-coordinator.mjs",
            ),
            (&guard.node_preload, "/court-jester/network-guard.cjs"),
            (
                &guard.instrumentation_preload,
                "/court-jester/instrumentation-preload.cjs",
            ),
        ] {
            create.insert(create.len() - 1, "--mount".to_string());
            create.insert(
                create.len() - 1,
                format!(
                    "type=bind,src={},dst={destination},readonly",
                    source.display()
                ),
            );
        }
    }
    if limits.instrumented_source.is_some() && portable_vitest.is_none() {
        let Some(guard) = network_guard else {
            return launch_failure("instrumented execution requires the runtime guard");
        };
        create.insert(create.len() - 1, "--mount".to_string());
        create.insert(
            create.len() - 1,
            format!(
                "type=bind,src={},dst=/court-jester/instrumentation-preload.cjs,readonly",
                guard.instrumentation_preload.display()
            ),
        );
    }
    if let (Some(target), Some(payload)) = (
        limits.instrumentation_target,
        network_guard.and_then(|guard| guard.instrumented_source.as_ref()),
    ) {
        let target = match std::fs::canonicalize(target) {
            Ok(target) => target,
            Err(error) => {
                return launch_failure(format!("instrumentation target is unavailable: {error}"));
            }
        };
        let workspace = std::fs::canonicalize(&context.workspace_root)
            .unwrap_or_else(|_| context.workspace_root.clone());
        let Some(relative) = target
            .strip_prefix(workspace)
            .ok()
            .filter(|relative| !relative.as_os_str().is_empty())
        else {
            return launch_failure("instrumentation target is outside the workspace");
        };
        create.insert(create.len() - 1, "--mount".to_string());
        create.insert(
            create.len() - 1,
            format!(
                "type=bind,src={},dst=/court-jester/instrumented-target.ts,readonly",
                payload.display()
            ),
        );
        for value in [
            format!(
                "COURT_JESTER_INSTRUMENT_TARGET={}",
                std::path::Path::new("/workspace").join(relative).display()
            ),
            "COURT_JESTER_INSTRUMENT_PAYLOAD=/court-jester/instrumented-target.ts".to_string(),
        ] {
            create.insert(create.len() - 1, "-e".to_string());
            create.insert(create.len() - 1, value);
        }
    }
    if use_portable_typescript {
        let Some(guard) = network_guard else {
            return launch_failure("portable TypeScript execution requires the runtime guard");
        };
        create.insert(create.len() - 1, "--mount".to_string());
        create.insert(
            create.len() - 1,
            format!(
                "type=bind,src={},dst=/court-jester/typescript-loader.mjs,readonly",
                guard.typescript_loader.display()
            ),
        );
        create.insert(create.len() - 1, "-e".to_string());
        create.insert(
            create.len() - 1,
            format!(
                "COURT_JESTER_TYPESCRIPT_MODULE={}",
                portable_typescript.as_deref().unwrap_or_default()
            ),
        );
    }

    let virtual_type_imports = isolated_type_import.map(str::to_owned);
    let node_package_resolver = if (matches!(
        harness.runtime,
        crate::types::HarnessRuntime::NodeScript
            | crate::types::HarnessRuntime::NodeTest
            | crate::types::HarnessRuntime::TsxScript
    ) || portable_vitest.is_some())
        && harness.kind != crate::types::HarnessKind::PortabilityProbe
        && !container_node_resolver_roots.is_empty()
    {
        match create_node_package_resolver_with_virtual_type_imports(
            crate::types::RuntimeProfile::Isolated,
            virtual_type_imports.as_deref(),
        ) {
            Ok(resolver) => Some(resolver),
            Err(error) => return launch_failure(error),
        }
    } else {
        None
    };
    let container_package_resolver = "/court-jester/package-resolver.mjs";
    if let Some(resolver) = node_package_resolver.as_ref() {
        create.insert(create.len() - 1, "--mount".to_string());
        create.insert(
            create.len() - 1,
            format!(
                "type=bind,src={},dst={},readonly",
                resolver.loader.display(),
                container_package_resolver
            ),
        );
        let target_relative = context
            .target_package_root
            .strip_prefix(&context.workspace_root)
            .unwrap_or_else(|_| std::path::Path::new(""));
        let container_source_root = std::path::Path::new(DOCKER_DEPENDENCY_WORKSPACE);
        let resolver_environment = [
            format!(
                "COURT_JESTER_NODE_RESOLUTION_MODE={}",
                if root.is_some() {
                    "generated"
                } else {
                    "existing"
                }
            ),
            "COURT_JESTER_NODE_OVERLAY_ROOT=/workspace".to_string(),
            format!(
                "COURT_JESTER_NODE_SOURCE_ROOT={}",
                container_source_root.display()
            ),
            format!(
                "COURT_JESTER_NODE_TARGET_ROOT={}",
                container_source_root.join(target_relative).display()
            ),
            format!(
                "COURT_JESTER_NODE_OVERLAY_TARGET_ROOT={}",
                std::path::Path::new("/workspace")
                    .join(target_relative)
                    .display()
            ),
            format!(
                "COURT_JESTER_NODE_GENERATED_ARTIFACT={}",
                container_artifact.display()
            ),
        ];
        for value in resolver_environment {
            insert_docker_environment(&mut create, value);
        }
        if virtual_type_imports.is_some()
            && root.is_some()
            && harness.kind == crate::types::HarnessKind::GeneratedVerifier
        {
            let Some(source_file) = context.target_source.source_file.as_deref() else {
                return launch_failure("generated target has no source path");
            };
            if source_file.strip_prefix(&context.workspace_root).is_err() {
                return launch_failure(
                    "target source is outside the workspace dependency boundary",
                );
            }
        }
    }

    let artifact = container_artifact.to_string_lossy().into_owned();
    let mut command = match harness.runtime {
        crate::types::HarnessRuntime::Python => vec!["python3".to_string(), artifact],
        crate::types::HarnessRuntime::Pytest => vec![
            "python3".to_string(),
            "-m".to_string(),
            "pytest".to_string(),
            "-s".to_string(),
            "-p".to_string(),
            "no:cacheprovider".to_string(),
            "--tb=short".to_string(),
            artifact,
        ],
        crate::types::HarnessRuntime::Unittest => {
            let unittest_arg = container_artifact
                .strip_prefix(&container_cwd)
                .ok()
                .filter(|rel| {
                    !rel.as_os_str().is_empty()
                        && !rel.components().any(|component| {
                            component
                                .as_os_str()
                                .to_str()
                                .is_some_and(|name| name.starts_with('.'))
                        })
                })
                .map(|rel| rel.to_string_lossy().into_owned())
                .or_else(|| {
                    container_artifact
                        .file_name()
                        .map(|name| name.to_string_lossy().into_owned())
                })
                .unwrap_or(artifact);
            vec![
                "python3".to_string(),
                "-m".to_string(),
                "unittest".to_string(),
                "-v".to_string(),
                unittest_arg,
            ]
        }
        crate::types::HarnessRuntime::DjangoRuntests => {
            let label = super::django_runtests_label(&container_artifact, &container_cwd)
                .unwrap_or_else(|| artifact.clone());
            let mut cmd = vec![
                "python3".to_string(),
                "tests/runtests.py".to_string(),
                "--verbosity".to_string(),
                "2".to_string(),
                "--parallel".to_string(),
                "1".to_string(),
            ];
            if context
                .workspace_root
                .join("tests/test_sqlite.py")
                .is_file()
            {
                cmd.push("--settings=test_sqlite".to_string());
            }
            cmd.push(label);
            cmd
        }
        crate::types::HarnessRuntime::SympyTest => {
            let rel = container_artifact
                .strip_prefix(&container_cwd)
                .ok()
                .map(|path| path.to_string_lossy().into_owned())
                .unwrap_or(artifact);
            vec![
                "python3".to_string(),
                "bin/test".to_string(),
                "-C".to_string(),
                "--verbose".to_string(),
                rel,
            ]
        }
        crate::types::HarnessRuntime::NodeScript => vec![
            "node".to_string(),
            "--no-warnings".to_string(),
            "--experimental-transform-types".to_string(),
            artifact,
        ],
        crate::types::HarnessRuntime::TsxScript => vec!["tsx".to_string(), artifact],
        crate::types::HarnessRuntime::BunScript => {
            vec!["bun".to_string(), "run".to_string(), artifact]
        }
        crate::types::HarnessRuntime::NodeTest => {
            let tsx_import = (harness.source_mode == crate::types::SourceMode::Tsx)
                .then(|| {
                    docker_project_module_path(
                        dependency_workspace,
                        &context.target_package_root,
                        &context.dependency_roots,
                        &[
                            std::path::Path::new("tsx/dist/loader.mjs"),
                            std::path::Path::new("tsx/dist/esm/index.mjs"),
                            std::path::Path::new("tsx/dist/preflight.cjs"),
                        ],
                    )
                })
                .flatten();
            if let Some(tsx_loader) = tsx_import {
                vec![
                    "node".to_string(),
                    "--no-warnings".to_string(),
                    "--import".to_string(),
                    tsx_loader,
                    "--test-reporter=tap".to_string(),
                    "--test".to_string(),
                    artifact,
                ]
            } else {
                vec![
                    "node".to_string(),
                    "--no-warnings".to_string(),
                    "--experimental-transform-types".to_string(),
                    "--test-reporter=tap".to_string(),
                    "--test".to_string(),
                    artifact,
                ]
            }
        }
        crate::types::HarnessRuntime::BunTest => {
            vec!["bun".to_string(), "test".to_string(), artifact]
        }
        crate::types::HarnessRuntime::Vitest => {
            if let Some((vitest_module, typescript_module)) = portable_vitest.as_ref() {
                vec![
                    "node".to_string(),
                    "/court-jester/portable-vitest-coordinator.mjs".to_string(),
                    vitest_module.clone(),
                    typescript_module.clone(),
                    artifact,
                    "/court-jester/network-guard.cjs".to_string(),
                    "/court-jester/instrumentation-preload.cjs".to_string(),
                ]
            } else {
                vec![
                    "vitest".to_string(),
                    "run".to_string(),
                    "--reporter=json".to_string(),
                    artifact,
                ]
            }
        }
        crate::types::HarnessRuntime::Jest => {
            vec!["jest".to_string(), "--json".to_string(), artifact]
        }
        crate::types::HarnessRuntime::RepoTest => vec![
            "npm".to_string(),
            "test".to_string(),
            "--".to_string(),
            artifact,
        ],
        crate::types::HarnessRuntime::Jazzer => vec!["jazzer".to_string(), artifact],
    };
    if limits.instrumented_source.is_some() {
        let preload_index = match harness.runtime {
            crate::types::HarnessRuntime::BunScript | crate::types::HarnessRuntime::BunTest => {
                Some(2)
            }
            _ => None,
        };
        if let Some(index) = preload_index {
            command.splice(
                index..index,
                [
                    "--preload".to_string(),
                    "/court-jester/instrumentation-preload.cjs".to_string(),
                ],
            );
        }
    }
    if node_package_resolver.is_some() {
        if let Some(node_options) =
            configure_docker_node_loader(harness.runtime, container_package_resolver, &mut command)
        {
            insert_docker_environment(&mut create, node_options);
        }
    }
    if use_portable_typescript {
        configure_docker_typescript_loader("/court-jester/typescript-loader.mjs", &mut command);
    }
    if let Some(policy) = node_ownership {
        let helper = format!("/workspace/{OWNED_RESOLUTION_PATH}");
        insert_docker_environment(&mut create, format!("COURT_JESTER_NODE_OWNERSHIP={policy}"));
        insert_docker_environment(
            &mut create,
            "COURT_JESTER_NODE_OVERLAY_ROOT=/workspace".into(),
        );
        insert_docker_environment(
            &mut create,
            format!("COURT_JESTER_NODE_OWNERSHIP_HELPER={helper}"),
        );
        if matches!(
            harness.runtime,
            HarnessRuntime::BunScript | HarnessRuntime::BunTest
        ) {
            command.splice(2..2, ["--preload".into(), helper]);
        } else {
            append_docker_node_preload(&mut create, &helper);
        }
    }
    if limits.instrumented_source.is_some()
        && portable_vitest.is_none()
        && !matches!(
            harness.runtime,
            crate::types::HarnessRuntime::Python
                | crate::types::HarnessRuntime::Pytest
                | crate::types::HarnessRuntime::Unittest
                | crate::types::HarnessRuntime::DjangoRuntests
                | crate::types::HarnessRuntime::SympyTest
                | crate::types::HarnessRuntime::BunScript
                | crate::types::HarnessRuntime::BunTest
        )
    {
        append_docker_node_preload(&mut create, "/court-jester/instrumentation-preload.cjs");
    }
    for argument in harness.args.iter().chain(limits.harness_args.iter()) {
        match argument {
            crate::types::HarnessArg::Literal { literal } => {
                if literal.contains('\0') {
                    return launch_failure("harness literal argument contains NUL");
                }
                command.push(literal.clone());
            }
            crate::types::HarnessArg::ProjectPath { project_path } => {
                let relative = match normalize_harness_path(std::path::Path::new(project_path)) {
                    Ok(path) => path,
                    Err(error) => return launch_failure(error),
                };
                command.push(
                    std::path::Path::new("/workspace")
                        .join(relative)
                        .to_string_lossy()
                        .into_owned(),
                );
            }
        }
    }
    create.extend(command);
    let lifecycle = DockerLifecycle {
        program: which_binary(&std::env::var("PATH").unwrap_or_default(), "docker")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| "docker".into()),
        create,
        container,
        started,
        limits: ExecutionLimits {
            timeout_seconds: limits.timeout_seconds,
            memory_mb: limits.memory_mb,
            runtime_profile: limits.runtime_profile,
            network_policy: NetworkPolicy::Deny,
        },
        adapter: harness.test_adapter,
        _workspace: mirror,
        _generated_workspace: temporary_lease,
        _runtime_guard: network_guard_lease,
        _resolver: node_package_resolver,
    };
    supervise_docker_lifecycle(lifecycle).await
}
