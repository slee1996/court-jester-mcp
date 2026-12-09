//! Instrumentation overlay descriptors, extension/source-mode checks, and Python
//! package module path helpers shared across sandbox execution paths.

use std::ffi::OsString;
use std::path::{Component, Path, PathBuf};

use crate::types::{
    HarnessArg, HarnessRuntime, InstrumentationMode, InstrumentationOverlay, Language, SourceMode,
    TestRunner,
};

/// Describe the in-memory instrumentation overlay used for authoritative tests.
/// The original source is never rewritten; unsupported runner/import modes are
/// explicit and must be treated as inconclusive by verification.
pub fn build_instrumentation_overlay(
    language: &Language,
    runner: TestRunner,
    source_file: &str,
    surfaces: &[String],
) -> InstrumentationOverlay {
    let (mode, supported) = match language {
        Language::Python => (InstrumentationMode::PythonSitecustomize, true),
        Language::TypeScript => match runner {
            TestRunner::Bun => (InstrumentationMode::BunPreload, true),
            TestRunner::Node | TestRunner::Auto => (InstrumentationMode::NodeModuleRegister, true),
            TestRunner::RepoNative => (InstrumentationMode::Unsupported, false),
        },
    };
    InstrumentationOverlay {
        mode,
        source_file: source_file.to_string(),
        surfaces: surfaces.to_vec(),
        supported,
        reason: (!supported)
            .then(|| "repo-native runner does not expose a module transform hook".into()),
    }
}

/// Describe the instrumentation overlay for a concrete resolved `HarnessRuntime`.
///
/// Unlike the runner-only overload, this accurately reflects that resolved
/// `repo-native` runtimes (Python `pytest`, TypeScript `bun`, `vitest`, `jest`,
/// and `node:test`) carry full owned-workspace or preload instrumentation, while
/// unresolved opaque `RepoTest` runners fail closed with an actionable capability
/// diagnostic before launching.
pub fn build_instrumentation_overlay_for_runtime(
    language: &Language,
    runtime: HarnessRuntime,
    source_file: &str,
    surfaces: &[String],
    unsupported_reason: Option<&str>,
) -> InstrumentationOverlay {
    if let Some(reason) = unsupported_reason {
        return InstrumentationOverlay {
            mode: InstrumentationMode::Unsupported,
            source_file: source_file.to_string(),
            surfaces: surfaces.to_vec(),
            supported: false,
            reason: Some(reason.to_string()),
        };
    }
    let (mode, supported, reason) = match (language, runtime) {
        (
            Language::Python,
            HarnessRuntime::Python
            | HarnessRuntime::Pytest
            | HarnessRuntime::Unittest
            | HarnessRuntime::DjangoRuntests
            | HarnessRuntime::SympyTest,
        ) => (InstrumentationMode::PythonSitecustomize, true, None),
        (Language::Python, _) => (
            InstrumentationMode::Unsupported,
            false,
            Some("selected test runtime is not supported for Python; use auto or repo-native".into()),
        ),
        (Language::TypeScript, HarnessRuntime::BunTest | HarnessRuntime::BunScript) => {
            (InstrumentationMode::BunPreload, true, None)
        }
        (
            Language::TypeScript,
            HarnessRuntime::NodeTest
            | HarnessRuntime::NodeScript
            | HarnessRuntime::TsxScript
            | HarnessRuntime::Vitest
            | HarnessRuntime::Jest,
        ) => (InstrumentationMode::NodeModuleRegister, true, None),
        (Language::TypeScript, HarnessRuntime::RepoTest) => (
            InstrumentationMode::Unsupported,
            false,
            Some(
                "repo-native runner does not expose a module transform hook; use a recognized repo runner (bun, vitest, jest, or node:test) or select --test-runner auto, node, or bun"
                    .into(),
            ),
        ),
        (Language::TypeScript, _) => (
            InstrumentationMode::Unsupported,
            false,
            Some("selected test runtime is not supported for TypeScript".into()),
        ),
    };
    InstrumentationOverlay {
        mode,
        source_file: source_file.to_string(),
        surfaces: surfaces.to_vec(),
        supported,
        reason,
    }
}

pub(super) fn is_valid_python_module_name(name: &str) -> bool {
    let mut chars = name.chars();
    match chars.next() {
        Some(first) if first == '_' || first.is_ascii_alphabetic() => {}
        _ => return false,
    }
    chars.all(|ch| ch == '_' || ch.is_ascii_alphanumeric())
}

/// Walk up from a directory to find the Python package root.
/// Returns the deepest ancestor that has __init__.py in it,
/// plus the dotted module path from there to the starting dir.
pub(super) fn find_python_package_root(start_dir: &Path) -> Option<(PathBuf, String)> {
    let mut dir = start_dir.to_path_buf();
    let mut parts: Vec<String> = vec![];

    loop {
        if !dir.join("__init__.py").exists() {
            break;
        }
        parts.push(dir.file_name()?.to_str()?.to_string());
        dir = dir.parent()?.to_path_buf();
    }

    if parts.is_empty() {
        return None;
    }

    parts.reverse();
    let module_prefix = parts.join(".");
    Some((dir, module_prefix))
}

pub(super) fn module_run_for_python_source(source_path: &Path) -> Option<(PathBuf, String)> {
    let parent = source_path.parent()?;
    let stem = source_path.file_stem()?.to_str()?;
    if !is_valid_python_module_name(stem) {
        return None;
    }

    let (pkg_root_parent, module_prefix) = find_python_package_root(parent)?;
    Some((pkg_root_parent, format!("{module_prefix}.{stem}")))
}

/// Normalize a generated Python artifact path inside an owned overlay so that,
/// whenever the artifact resides in a Python package (a directory containing
/// `__init__.py`), it has a valid, non-colliding Python module filename.
///
/// This shared boundary invariant guarantees that every `execute_harness` caller
/// (verify, authoritative tests, replay, standalone, differential) launches
/// package-scoped generated code via `python3 -m <pkg>.<mod>` with intact
/// `__package__`, relative imports, and `importlib` `ModuleSpec` metadata, without
/// overwriting an existing package module or colliding with `__init__.py` imports.
pub(super) fn python_package_generated_relative_path(
    overlay_root: &Path,
    relative_path: &Path,
) -> PathBuf {
    let relative_parent = relative_path.parent().unwrap_or_else(|| Path::new(""));
    let disk_parent = if relative_parent.as_os_str().is_empty() {
        overlay_root.to_path_buf()
    } else {
        overlay_root.join(relative_parent)
    };
    if find_python_package_root(&disk_parent).is_none() {
        return relative_path.to_path_buf();
    }

    let existing_file = overlay_root.join(relative_path).exists();
    let raw_stem = relative_path
        .file_stem()
        .and_then(|stem| stem.to_str())
        .unwrap_or("court_jester_generated_entry");
    let valid_stem = is_valid_python_module_name(raw_stem);
    if valid_stem && !existing_file {
        return relative_path.to_path_buf();
    }

    let mut sanitized = if existing_file && valid_stem {
        // Requested path collides with an existing package module (e.g. `bandit/features.py`);
        // materialize a sibling generated entry instead of overwriting the real module.
        "_court_jester_generated_entry".to_string()
    } else {
        let mut stem: String = raw_stem
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '_' {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        if stem.is_empty() || !is_valid_python_module_name(&stem) {
            stem = format!("_{stem}");
        }
        stem
    };
    if !is_valid_python_module_name(&sanitized) {
        sanitized = "_court_jester_generated_entry".to_string();
    }

    for index in 0..1024usize {
        let filename = if index == 0 {
            format!("{sanitized}.py")
        } else {
            format!("{sanitized}_{index}.py")
        };
        if !disk_parent.join(&filename).exists() {
            return relative_parent.join(filename);
        }
    }
    relative_path.to_path_buf()
}

pub(super) fn normalize_harness_path(path: &Path) -> Result<PathBuf, String> {
    if path.is_absolute() {
        return Err("harness artifact paths must be relative".into());
    }
    let mut normalized = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::Normal(value) => normalized.push(value),
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err("harness artifact path escapes its overlay".into())
            }
        }
    }
    if normalized.as_os_str().is_empty() {
        return Err("harness artifact path must not be empty".into());
    }
    if normalized.to_string_lossy().contains('\0') {
        return Err("harness artifact path contains NUL".into());
    }
    Ok(normalized)
}

pub(super) fn supported_extensions_for_mode(mode: SourceMode) -> &'static [&'static str] {
    match mode {
        SourceMode::Python => &["py"],
        SourceMode::TypeScript => &["ts", "mts", "cts", "js", "mjs", "cjs"],
        SourceMode::Tsx => &["tsx", "jsx"],
    }
}

pub(super) fn harness_extension_compatible(path: &Path, mode: SourceMode) -> bool {
    let extension = path
        .extension()
        .and_then(|extension| extension.to_str())
        .map(|extension| extension.to_ascii_lowercase());
    extension
        .as_deref()
        .is_some_and(|ext| supported_extensions_for_mode(mode).contains(&ext))
}

pub(super) fn incompatible_extension_message(
    kind_label: &str,
    path: &Path,
    mode: SourceMode,
) -> String {
    let actual = path
        .extension()
        .and_then(|ext| ext.to_str())
        .map(|ext| format!(".{ext}"))
        .unwrap_or_else(|| "<none>".to_string());
    let supported = supported_extensions_for_mode(mode)
        .iter()
        .map(|ext| format!(".{ext}"))
        .collect::<Vec<_>>()
        .join(", ");
    format!(
        "{kind_label} artifact '{}' has extension '{}' which is incompatible with source mode {:?} (supported extensions: {})",
        path.display(),
        actual,
        mode,
        supported
    )
}

pub(super) fn resolve_harness_arg(
    argument: &HarnessArg,
    workspace_root: &Path,
) -> Result<OsString, String> {
    match argument {
        HarnessArg::Literal { literal } => {
            if literal.contains('\0') {
                Err("harness literal argument contains NUL".into())
            } else {
                Ok(literal.clone().into())
            }
        }
        HarnessArg::ProjectPath { project_path } => {
            let path = Path::new(project_path);
            if path.is_absolute() {
                return Err("project_path arguments must be relative".into());
            }
            let normalized = normalize_harness_path(path)?;
            let joined = workspace_root.join(normalized);
            let canonical = std::fs::canonicalize(&joined).map_err(|error| {
                format!("project_path '{}' is unavailable: {error}", project_path)
            })?;
            if !canonical.starts_with(workspace_root) {
                return Err(format!(
                    "project_path '{}' escapes workspace root",
                    project_path
                ));
            }
            Ok(canonical.into_os_string())
        }
    }
}
