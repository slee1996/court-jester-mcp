//! Bounded capability smoke probes using the same runtime launch path as verification.
//!
//! A successful probe proves only that the engine imports and invokes a synthetic
//! callback in the selected environment. It never proves target import or coverage.
use crate::types::*;

const MARKER: &str = "__COURT_JESTER_CAPABILITY__";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Capability {
    Hypothesis,
    Atheris,
    Jazzer,
    Ruff,
    Biome,
}

impl Capability {
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "hypothesis" => Some(Self::Hypothesis),
            "atheris" => Some(Self::Atheris),
            "jazzer" => Some(Self::Jazzer),
            "ruff" => Some(Self::Ruff),
            "biome" => Some(Self::Biome),
            _ => None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Hypothesis => "hypothesis",
            Self::Atheris => "atheris",
            Self::Jazzer => "jazzer",
            Self::Ruff => "ruff",
            Self::Biome => "biome",
        }
    }

    pub fn language(self) -> Language {
        match self {
            Self::Hypothesis | Self::Atheris | Self::Ruff => Language::Python,
            Self::Jazzer | Self::Biome => Language::TypeScript,
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct ProbeOptions<'a> {
    pub timeout_seconds: f64,
    pub memory_mb: u64,
    pub runtime_profile: RuntimeProfile,
    pub docker_image: Option<&'a str>,
    /// Optional tools become gating failures only when explicitly required.
    pub required: bool,
}

fn evidence(process: &ExecutionResult, engine: &str) -> Option<serde_json::Value> {
    if process.exit_code != Some(0) || process.timed_out || process.memory_error {
        return None;
    }
    let mut records = process
        .stdout
        .lines()
        .filter_map(|line| line.strip_prefix(MARKER));
    let value: serde_json::Value = serde_json::from_str(records.next()?).ok()?;
    if records.next().is_some()
        || value["capability"] != engine
        || value["import_checked"] != true
        || value["start_checked"] != true
        || value["callbacks"].as_u64().unwrap_or(0) == 0
        || value["version"]
            .as_str()
            .is_none_or(|v| v.trim().is_empty())
        || value["executable"]
            .as_str()
            .is_none_or(|v| v.trim().is_empty())
    {
        return None;
    }
    Some(value)
}

fn python_engine(capability: Capability) -> String {
    let name = capability.name();
    let common = format!(
        r#"import json, sys, platform
from importlib.metadata import version
_version = version('{name}')
print('__COURT_JESTER_CAPABILITY_METADATA__' + json.dumps({{'capability': '{name}', 'version': _version, 'executable': sys.executable, 'interpreter_version': platform.python_version(), 'prefix': sys.prefix, 'base_prefix': sys.base_prefix, 'architecture': platform.machine(), 'platform': sys.platform, 'import_checked': False, 'start_checked': False}}), flush=True)
import {name} as engine
_count = 0
def emit():
    print('{MARKER}' + json.dumps({{'capability': '{name}', 'version': _version, 'executable': sys.executable, 'interpreter_version': platform.python_version(), 'prefix': sys.prefix, 'base_prefix': sys.base_prefix, 'architecture': platform.machine(), 'platform': sys.platform, 'module_file': engine.__file__, 'import_checked': True, 'start_checked': True, 'callbacks': _count}}), flush=True)
"#
    );
    match capability {
        Capability::Hypothesis => format!(
            r#"{common}
from hypothesis import given, settings, strategies as st
@settings(max_examples=3, database=None, derandomize=True, deadline=None)
@given(st.integers(min_value=0, max_value=2))
def smoke(value):
    global _count
    _count += 1
    assert isinstance(value, int)
smoke()
assert _count > 0
emit()
"#
        ),
        Capability::Atheris => format!(
            r#"{common}
def smoke(data):
    global _count
    _count += 1
    engine.FuzzedDataProvider(data).ConsumeIntInRange(0, 2)
    if _count == 1:
        emit()
engine.Setup([sys.argv[0], '-atheris_runs=1'], smoke)
engine.Fuzz()
"#
        ),
        _ => unreachable!("Python engine capability"),
    }
}

const JAZZER: &str = r#"import * as fs from 'node:fs';
import * as path from 'node:path';
import {createRequire} from 'node:module';
const cjRequire = createRequire(path.join(process.cwd(), 'package.json'));
let packageDir = path.dirname(cjRequire.resolve('@jazzer.js/core'));
let metadata;
while (true) {
  const file = path.join(packageDir, 'package.json');
  if (fs.existsSync(file)) {
    const candidate = JSON.parse(fs.readFileSync(file, 'utf8'));
    if (candidate.name === '@jazzer.js/core') { metadata = candidate; break; }
  }
  const parent = path.dirname(packageDir);
  if (parent === packageDir) throw new Error('Cannot locate @jazzer.js/core version metadata');
  packageDir = parent;
}
console.log('__COURT_JESTER_CAPABILITY_METADATA__' + JSON.stringify({capability: 'jazzer', version: metadata.version, executable: process.execPath, interpreter_version: process.versions.node, architecture: process.arch, platform: process.platform, module_file: packageDir, import_checked: false, start_checked: false}));
cjRequire('@jazzer.js/core');
let count = 0;
export function fuzz(data) {
  count += 1;
  if (count === 1) console.log('__COURT_JESTER_CAPABILITY__' + JSON.stringify({capability: 'jazzer', version: metadata.version, executable: process.execPath, interpreter_version: process.versions.node, architecture: process.arch, platform: process.platform, module_file: packageDir, import_checked: true, start_checked: true, callbacks: count}));
}
"#;

/// Probe actual import and one synthetic engine invocation, never user entrypoints.
/// Runtime selection (including virtualenv, uv, dependency roots and Docker) is
/// delegated to execute_harness; readiness must not maintain its own PATH policy.
pub async fn probe_capability(
    context: &ExecutionContext,
    capability: Capability,
    options: ProbeOptions<'_>,
) -> DoctorCheck {
    if matches!(capability, Capability::Ruff | Capability::Biome)
        && options.runtime_profile == RuntimeProfile::LocalTrusted
    {
        let language = capability.language();
        let program = super::lint::resolve_linter(&language, context.workspace_root.to_str());
        let version = match program.as_deref() {
            Some(program) => {
                super::lint::probe_linter_version(
                    program,
                    &context.target_package_root,
                    options.timeout_seconds,
                )
                .await
            }
            None => Err(format!(
                "Install {} in the selected project environment",
                capability.name()
            )),
        };
        return DoctorCheck {
            name: capability.name().into(),
            language: Some(language),
            status: if version.is_ok() {
                StageStatus::Passed
            } else if options.required {
                StageStatus::Failed
            } else {
                StageStatus::Advisory
            },
            detail: serde_json::json!({"available": version.is_ok(), "required": options.required, "program": program, "version": version.as_ref().ok(), "unsupported_reason": version.as_ref().err(), "runtime_profile": options.runtime_profile, "workspace_root": context.workspace_root, "target_package_root": context.target_package_root, "probe_kind": "version_smoke", "target_imports_checked": false, "entrypoint_checked": false, "coverage_checked": false}),
            message: version.err(),
        };
    }
    let (runtime, mode, extension, code, args) = match capability {
        Capability::Hypothesis | Capability::Atheris => (
            HarnessRuntime::Python,
            SourceMode::Python,
            "py",
            python_engine(capability),
            Vec::new(),
        ),
        Capability::Jazzer => (
            HarnessRuntime::Jazzer,
            SourceMode::TypeScript,
            "ts",
            JAZZER.into(),
            vec![
                HarnessArg::Literal {
                    literal: "--".into(),
                },
                HarnessArg::Literal {
                    literal: "-runs=1".into(),
                },
            ],
        ),
        Capability::Ruff => (
            HarnessRuntime::Python,
            SourceMode::Python,
            "py",
            format!(
                r#"import json, shutil, subprocess, sys
program = shutil.which('ruff')
if not program: raise RuntimeError('Install Ruff in the selected image')
result = subprocess.run([program, '--version'], check=True, capture_output=True, text=True)
print('{MARKER}' + json.dumps({{'capability': 'ruff', 'version': result.stdout.strip(), 'executable': program, 'import_checked': True, 'start_checked': True, 'callbacks': 1}}))
"#
            ),
            Vec::new(),
        ),
        Capability::Biome => (
            HarnessRuntime::NodeScript,
            SourceMode::TypeScript,
            "ts",
            format!(
                r#"import {{execFileSync}} from 'node:child_process';
import * as fs from 'node:fs';
import * as path from 'node:path';
const program = (process.env.PATH ?? '').split(path.delimiter).map(dir => path.resolve(dir, 'biome')).find(candidate => {{ try {{ fs.accessSync(candidate, fs.constants.X_OK); return fs.statSync(candidate).isFile(); }} catch {{ return false; }} }});
if (!program) throw new Error('Install Biome in the selected image');
const version = execFileSync(program, ['--version'], {{encoding: 'utf8'}}).trim();
console.log('{MARKER}' + JSON.stringify({{capability: 'biome', version, executable: program, import_checked: true, start_checked: true, callbacks: 1}}));
"#
            ),
            Vec::new(),
        ),
    };
    let process = super::sandbox::execute_harness(
        context,
        HarnessSpec {
            kind: HarnessKind::Standalone,
            runtime,
            source_mode: mode,
            test_adapter: None,
            artifact: HarnessArtifact::Generated {
                code,
                relative_path: format!(".court-jester/readiness-{}.{extension}", capability.name())
                    .into(),
            },
            args,
            network: NetworkPolicy::Deny,
        },
        SandboxOptions {
            timeout_seconds: options.timeout_seconds,
            memory_mb: options.memory_mb,
            runtime_profile: options.runtime_profile,
            network_policy: NetworkPolicy::Deny,
            harness_args: &[],
            docker_image: options.docker_image,
            project_dir: None,
            source_file: None,
            instrumentation_target: None,
            instrumented_source: None,
        },
    )
    .await
    .process;
    let record = evidence(&process, capability.name());
    let available = record.is_some();
    let metadata = process
        .stdout
        .lines()
        .filter_map(|line| line.strip_prefix("__COURT_JESTER_CAPABILITY_METADATA__"))
        .find_map(|line| serde_json::from_str::<serde_json::Value>(line).ok());
    let unsupported_reason = if available {
        None
    } else {
        let kind = if process.timed_out {
            "probe_timed_out"
        } else if process.memory_error {
            "memory_limit"
        } else if process.stderr.contains("PackageNotFoundError")
            || process.stderr.contains("ModuleNotFoundError")
            || process.stderr.contains("Cannot find module")
            || process.stderr.contains("Cannot find package")
        {
            "not_installed_in_selected_environment"
        } else if process.stderr.contains("required runtime")
            && process.stderr.contains("unavailable")
        {
            "executable_not_found"
        } else if process.exit_code == Some(0) {
            "missing_callback_evidence"
        } else {
            "import_or_start_failed"
        };
        Some(serde_json::json!({"kind": kind, "cause": process.stderr,
            "action": "Install a compatible build in the selected project environment or isolated image; inspect the captured execution and rerun the required capability smoke"}))
    };
    DoctorCheck {
        name: capability.name().into(),
        language: Some(capability.language()),
        status: if available {
            StageStatus::Passed
        } else if options.required {
            StageStatus::Failed
        } else {
            StageStatus::Advisory
        },
        detail: serde_json::json!({"available": available, "required": options.required, "unsupported_reason": unsupported_reason, "probe_kind": if matches!(capability, Capability::Ruff | Capability::Biome) { "version_smoke" } else { "synthetic_engine_callback" }, "evidence": record, "installed_metadata": metadata, "execution": process, "runtime_profile": options.runtime_profile, "image": options.docker_image, "workspace_root": context.workspace_root, "target_package_root": context.target_package_root, "requested_source_mode": context.target_source.mode, "target_imports_checked": false, "entrypoint_checked": false, "coverage_checked": false, "host_architecture": std::env::consts::ARCH, "host_os": std::env::consts::OS, "constraints": {"native_abi": "Native engine build must match the selected interpreter/Node, OS and architecture; actual callback startup is probed", "isolated": "Only engines installed inside the selected image are available in isolated profile", "source_load": "Synthetic Python/TypeScript callback only; TSX, application imports and framework loaders are not certified"}}),
        message: if available {
            Some("Synthetic capability smoke only; target imports, entrypoint execution and target coverage were not checked".into())
        } else {
            Some(format!("{} is unavailable or could not start in the selected {:?} environment. Install a compatible {} build for that interpreter/Node version, OS and architecture{}; inspect execution.stderr for import, native-loader or timeout errors. Target coverage was not checked.", capability.name(), options.runtime_profile, capability.name(), if options.runtime_profile == RuntimeProfile::Isolated { " inside the selected image (host installations are not used)" } else { " in the selected project environment" }))
        },
    }
}
