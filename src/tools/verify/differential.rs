//! Differential baseline-vs-candidate verification probes, snapshots, and findings.

use std::collections::HashMap;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use crate::tools::{analyze, domain};
use crate::types::*;

use super::execute_stage::execute_generated_harness;
use super::native_fuzz::planned_closed_input_classification;
use super::project_adapters::nuxt_runtime_prelude;
use super::provenance::{stable_digest, tree_digest};
use super::VerifyOptions;

pub(super) fn function_key(func: &FunctionInfo) -> (String, usize) {
    (func.name.clone(), func.line)
}

pub(super) fn compatible_surface(candidate: &FunctionInfo, baseline: &FunctionInfo) -> bool {
    candidate.name == baseline.name
        && candidate.is_exported
        && baseline.is_exported
        && (!candidate.is_method || candidate.invocation_target.is_some())
        && (!baseline.is_method || baseline.invocation_target.is_some())
        && !candidate.is_nested
        && !baseline.is_nested
        && candidate.return_type == baseline.return_type
        && candidate.params.len() == baseline.params.len()
        && candidate
            .params
            .iter()
            .zip(&baseline.params)
            .all(|(left, right)| {
                left.name == right.name
                    && left.keyword_only == right.keyword_only
                    && left.type_annotation == right.type_annotation
            })
}

#[derive(Debug, Clone)]
enum DifferentialBinding {
    Positional,
    PythonKeyword(String),
}

#[derive(Debug, Clone)]
struct DifferentialArgument {
    value: ReproValue,
    binding: DifferentialBinding,
}

#[derive(Debug, Clone)]
pub(super) struct DifferentialCase {
    arguments: Vec<DifferentialArgument>,
}

impl DifferentialCase {
    pub(super) fn repro_arguments(&self) -> Vec<ReproValue> {
        self.arguments
            .iter()
            .map(|argument| argument.value.clone())
            .collect()
    }
}

pub(super) fn differential_case_from_arguments(
    function: &FunctionInfo,
    arguments: &[ReproValue],
    language: &Language,
) -> Option<DifferentialCase> {
    let params = function
        .params
        .iter()
        .filter(|param| !param.is_variadic())
        .collect::<Vec<_>>();
    if params.len() != arguments.len() {
        return None;
    }
    Some(DifferentialCase {
        arguments: params
            .into_iter()
            .zip(arguments)
            .map(|(param, value)| DifferentialArgument {
                value: value.clone(),
                binding: if matches!(language, Language::Python) && param.keyword_only {
                    DifferentialBinding::PythonKeyword(param.name.clone())
                } else {
                    DifferentialBinding::Positional
                },
            })
            .collect(),
    })
}

pub(super) fn differential_case(
    function: &FunctionInfo,
    language: &Language,
    plan: &VerificationPlan,
) -> Option<DifferentialCase> {
    if function.params.iter().any(ParamInfo::is_variadic) {
        return None;
    }
    let surface_id = format!("{}:{}", function.name, function.line);
    let arguments = function
        .params
        .iter()
        .enumerate()
        .map(|(index, param)| {
            let domain = plan.parameter_domains.iter().find(|domain| {
                domain.surface_id == surface_id
                    && domain.index == index
                    && domain.parameter == param.name
            })?;
            let literal = domain::representative_domain_literal(&domain.domain, language)?;
            Some(ReproValue {
                expression: literal.expression,
                json_value: literal.json_value,
            })
        })
        .collect::<Option<Vec<_>>>()?;
    differential_case_from_arguments(function, &arguments, language)
}

pub(super) fn generated_target_source(code: &str, language: &Language) -> String {
    match language {
        Language::Python => {
            let source_literal =
                serde_json::to_string(code).expect("serializing a Rust string cannot fail");
            format!(
                r#"import importlib.machinery as __court_jester_bootstrap_machinery, sys as __court_jester_bootstrap_sys, types as __court_jester_bootstrap_types
__court_jester_bootstrap_name = ((__package__ + ".") if __package__ else "") + "__court_jester_target__"
__court_jester_bootstrap_module = __court_jester_bootstrap_types.ModuleType(__court_jester_bootstrap_name)
__court_jester_bootstrap_module.__file__ = __file__
__court_jester_bootstrap_module.__package__ = __package__
__court_jester_bootstrap_module.__spec__ = __court_jester_bootstrap_machinery.ModuleSpec(__court_jester_bootstrap_name, loader=None, origin=__file__)
__court_jester_bootstrap_sys.modules[__court_jester_bootstrap_name] = __court_jester_bootstrap_module
exec(compile({source_literal}, __file__, "exec"), __court_jester_bootstrap_module.__dict__, __court_jester_bootstrap_module.__dict__)
globals().update({{k: v for k, v in __court_jester_bootstrap_module.__dict__.items() if k not in ("__name__", "__spec__", "__loader__", "__package__", "__file__", "__cached__", "__builtins__")}})
del __court_jester_bootstrap_machinery, __court_jester_bootstrap_sys, __court_jester_bootstrap_types, __court_jester_bootstrap_name, __court_jester_bootstrap_module
"#
            )
        }
        Language::TypeScript => code.to_string(),
    }
}

pub(super) fn generated_typescript_target_import(
    context: &ExecutionContext,
    functions: &[FunctionInfo],
    classes: &[ClassInfo],
    coverage: &[FuzzFunctionCoverage],
) -> Option<String> {
    let can_bind_selected_surfaces = coverage
        .iter()
        .filter(|entry| entry.status == FuzzFunctionStatus::CheckedDirect)
        .all(|entry| {
            functions.iter().any(|function| {
                function.name == entry.function
                    && function.line == entry.line
                    && (function.is_exported || function.invocation_target.is_some())
            })
        });
    if !can_bind_selected_surfaces {
        return None;
    }

    let source = context.target_source.source_file.as_deref()?;
    let filename = source.file_name()?.to_str()?;
    let specifier = serde_json::to_string(&format!("./{filename}")).ok()?;
    let mut symbols = functions
        .iter()
        .filter(|function| function.is_exported && !function.is_method && !function.is_nested)
        .map(|function| function.name.as_str())
        .chain(classes.iter().map(|class| class.name.as_str()))
        .filter(|symbol| {
            let mut characters = symbol.chars();
            characters
                .next()
                .is_some_and(|character| character == '_' || character.is_ascii_alphabetic())
                && characters.all(|character| character == '_' || character.is_ascii_alphanumeric())
                && *symbol != "default"
        })
        .collect::<Vec<_>>();
    symbols.sort_unstable();
    symbols.dedup();

    let runtime_prelude = nuxt_runtime_prelude(context).unwrap_or_default();
    let mut prelude = format!(
        "{runtime_prelude}\
         const __court_jester_target = await import({specifier});\n\
         const __court_jester_exports = __court_jester_target as Record<string, any>;\n"
    );
    for symbol in symbols {
        let property = serde_json::to_string(symbol).ok()?;
        let _ = writeln!(
            prelude,
            "const {symbol} = __court_jester_exports[{property}] ?? __court_jester_exports.default;"
        );
    }
    Some(prelude)
}

pub(super) fn generated_verifier_source(
    context: &ExecutionContext,
    code: &str,
    language: &Language,
    functions: &[FunctionInfo],
    classes: &[ClassInfo],
    coverage: &[FuzzFunctionCoverage],
    verifier: &str,
) -> String {
    let mut full_code = match language {
        Language::TypeScript => {
            generated_typescript_target_import(context, functions, classes, coverage)
                .unwrap_or_else(|| generated_target_source(code, language))
        }
        Language::Python => generated_target_source(code, language),
    };
    full_code.push('\n');
    full_code.push_str(verifier);
    full_code
}

pub(super) fn differential_probe(
    code: &str,
    function: &FunctionInfo,
    case: &DifferentialCase,
    language: &Language,
) -> String {
    let arguments = case
        .arguments
        .iter()
        .map(|argument| match &argument.binding {
            DifferentialBinding::Positional => argument.value.expression.clone(),
            DifferentialBinding::PythonKeyword(name) => {
                format!("{name}={}", argument.value.expression)
            }
        })
        .collect::<Vec<_>>()
        .join(", ");
    let mut probe = generated_target_source(code, language);
    let invocation_target = function
        .invocation_target
        .as_deref()
        .unwrap_or(&function.name);
    match language {
        Language::Python => {
            probe.push_str("\nimport contextlib as _cj_contextlib, io as _cj_io, json as _cj_json, math as _cj_math, re as _cj_re\n");
            probe.push_str("class _CJUnsupportedSnapshot(Exception):\n    pass\n");
            probe.push_str("def _cj_address_bearing(value):\n    return isinstance(value, str) and _cj_re.search(r'\\bat 0x[0-9a-fA-F]+\\b', value) is not None\n");
            probe.push_str("def _cj_stable(value, path, active):\n    if value is None or isinstance(value, bool):\n        return value\n    if isinstance(value, str):\n        if _cj_address_bearing(value):\n            raise _CJUnsupportedSnapshot(path + '_address_bearing_string')\n        return value\n    if isinstance(value, int):\n        if abs(value) > 9007199254740991:\n            raise _CJUnsupportedSnapshot(path + '_integer_outside_json_safe_range')\n        return value\n    if isinstance(value, float):\n        if not _cj_math.isfinite(value):\n            raise _CJUnsupportedSnapshot(path + '_non_finite_number')\n        return value\n    if isinstance(value, (list, tuple)):\n        identity = id(value)\n        if identity in active:\n            raise _CJUnsupportedSnapshot(path + '_cyclic_collection')\n        active.add(identity)\n        try:\n            return [_cj_stable(item, path + '_item', active) for item in value]\n        finally:\n            active.remove(identity)\n    if isinstance(value, dict):\n        if not all(isinstance(key, str) for key in value):\n            raise _CJUnsupportedSnapshot(path + '_non_string_map_key')\n        identity = id(value)\n        if identity in active:\n            raise _CJUnsupportedSnapshot(path + '_cyclic_collection')\n        active.add(identity)\n        try:\n            return {key: _cj_stable(value[key], path + '_' + key, active) for key in sorted(value)}\n        finally:\n            active.remove(identity)\n    raise _CJUnsupportedSnapshot(path + '_unsupported_type_' + type(value).__name__)\n");
            probe.push_str("_cj_stdout = _cj_io.StringIO()\n_cj_envelope = None\n");
            let _ = writeln!(probe, "try:\n    with _cj_contextlib.redirect_stdout(_cj_stdout):\n        _cj_value = {invocation_target}({arguments})");
            probe.push_str("    try:\n        _cj_output = _cj_stdout.getvalue()\n        _cj_returned = _cj_stable(_cj_value, 'return', set())\n        _cj_stable(_cj_output, 'stdout', set())\n        _cj_snapshot = {'returned': _cj_returned, 'exception_type': None, 'exception_message': None, 'stdout': _cj_output}\n        _cj_envelope = {'supported': True, 'snapshot': _cj_snapshot}\n    except _CJUnsupportedSnapshot as _cj_unsupported:\n        _cj_envelope = {'supported': False, 'reason': str(_cj_unsupported)}\nexcept Exception as _cj_error:\n    try:\n        _cj_output = _cj_stdout.getvalue()\n        _cj_message = str(_cj_error)\n        _cj_stable(_cj_output, 'stdout', set())\n        _cj_stable(_cj_message, 'exception_message', set())\n        _cj_stable(list(_cj_error.args), 'exception_args', set())\n        _cj_snapshot = {'returned': None, 'exception_type': type(_cj_error).__name__, 'exception_message': _cj_message, 'stdout': _cj_output}\n        _cj_envelope = {'supported': True, 'snapshot': _cj_snapshot}\n    except _CJUnsupportedSnapshot as _cj_unsupported:\n        _cj_envelope = {'supported': False, 'reason': str(_cj_unsupported)}\nprint('__COURT_JESTER_DIFFERENTIAL_JSON__' + _cj_json.dumps(_cj_envelope, allow_nan=False, separators=(',', ':'), sort_keys=True))\n");
        }
        Language::TypeScript => {
            probe.push_str("\nclass _CJUnsupportedSnapshot extends Error {}\n");
            probe.push_str("const _cjAddressBearing = (value: string): boolean => /\\bat 0x[0-9a-f]+\\b/i.test(value);\n");
            probe.push_str("const _cjStable = (value: unknown, path: string, active: Set<object>): unknown => { if (value === null || typeof value === 'boolean') return value; if (typeof value === 'string') { if (_cjAddressBearing(value)) throw new _CJUnsupportedSnapshot(path + '_address_bearing_string'); return value; } if (typeof value === 'number') { if (!Number.isFinite(value) || (Number.isInteger(value) && !Number.isSafeInteger(value))) throw new _CJUnsupportedSnapshot(path + '_non_json_safe_number'); return value; } if (Array.isArray(value)) { if (active.has(value)) throw new _CJUnsupportedSnapshot(path + '_cyclic_collection'); active.add(value); try { return value.map((item) => _cjStable(item, path + '_item', active)); } finally { active.delete(value); } } if (typeof value === 'object') { const object = value as Record<string, unknown>; const prototype = Object.getPrototypeOf(object); if (prototype !== Object.prototype && prototype !== null) throw new _CJUnsupportedSnapshot(path + '_unsupported_object_prototype'); if (active.has(object)) throw new _CJUnsupportedSnapshot(path + '_cyclic_collection'); if (Object.getOwnPropertySymbols(object).length) throw new _CJUnsupportedSnapshot(path + '_symbol_key'); const descriptors = Object.getOwnPropertyDescriptors(object); active.add(object); try { const stable: Record<string, unknown> = {}; for (const key of Object.keys(object).sort()) { const descriptor = descriptors[key]; if (!descriptor || !('value' in descriptor)) throw new _CJUnsupportedSnapshot(path + '_accessor_property'); stable[key] = _cjStable(descriptor.value, path + '_' + key, active); } return stable; } finally { active.delete(object); } } throw new _CJUnsupportedSnapshot(path + '_unsupported_type_' + typeof value); };\n");
            probe.push_str("const _cjOutput: string[] = []; const _cjLog = console.log; console.log = (...values: unknown[]) => { _cjOutput.push(values.map(String).join(' ')); }; let _cjEnvelope: unknown;\n");
            let _ = writeln!(probe, "try {{ const _cjValue = {invocation_target}({arguments}); try {{ const _cjStdout = _cjOutput.length ? _cjOutput.join('\\n') + '\\n' : ''; _cjEnvelope = {{ supported: true, snapshot: {{ returned: _cjStable(_cjValue, 'return', new Set()), exception_type: null, exception_message: null, stdout: _cjStable(_cjStdout, 'stdout', new Set()) }} }}; }} catch (_cjUnsupported) {{ if (!(_cjUnsupported instanceof _CJUnsupportedSnapshot)) throw _cjUnsupported; _cjEnvelope = {{ supported: false, reason: _cjUnsupported.message }}; }} }} catch (_cjError) {{ try {{ const _cjStdout = _cjOutput.length ? _cjOutput.join('\\n') + '\\n' : ''; const _cjType = _cjError instanceof Error ? _cjError.constructor.name : 'unknown'; const _cjMessageValue = _cjError instanceof Error ? _cjError.message : _cjStable(_cjError, 'exception_payload', new Set()); const _cjMessage = typeof _cjMessageValue === 'string' ? _cjMessageValue : JSON.stringify(_cjMessageValue); _cjEnvelope = {{ supported: true, snapshot: {{ returned: null, exception_type: _cjType, exception_message: _cjStable(_cjMessage, 'exception_message', new Set()), stdout: _cjStable(_cjStdout, 'stdout', new Set()) }} }}; }} catch (_cjUnsupported) {{ _cjEnvelope = {{ supported: false, reason: _cjUnsupported instanceof Error ? _cjUnsupported.message : 'exception_payload_unsupported' }}; }} }} finally {{ console.log = _cjLog; }} _cjLog('__COURT_JESTER_DIFFERENTIAL_JSON__' + JSON.stringify(_cjEnvelope));");
        }
    }
    probe
}

pub(super) fn differential_snapshot(result: &ExecutionResult) -> Result<BehaviorSnapshot, String> {
    if result.timed_out {
        return Err("execution_timed_out".into());
    }
    if result.memory_error {
        return Err("execution_memory_error".into());
    }
    if result.exit_code != Some(0) {
        return Err(format!("execution_exit_{:?}", result.exit_code));
    }
    let marker = "__COURT_JESTER_DIFFERENTIAL_JSON__";
    let lines = result
        .stdout
        .lines()
        .filter(|line| line.starts_with(marker))
        .collect::<Vec<_>>();
    if lines.len() != 1 {
        return Err("snapshot_protocol_marker_count".into());
    }
    let envelope: serde_json::Value = serde_json::from_str(lines[0].trim_start_matches(marker))
        .map_err(|_| "snapshot_protocol_invalid_json".to_string())?;
    if envelope
        .get("supported")
        .and_then(serde_json::Value::as_bool)
        != Some(true)
    {
        return Err(envelope
            .get("reason")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("snapshot_unsupported")
            .to_string());
    }
    serde_json::from_value(
        envelope
            .get("snapshot")
            .cloned()
            .ok_or_else(|| "snapshot_protocol_missing_snapshot".to_string())?,
    )
    .map_err(|_| "snapshot_protocol_invalid_snapshot".to_string())
}

pub(super) fn differential_binding_failure(
    snapshot: &BehaviorSnapshot,
    language: &Language,
) -> bool {
    if !matches!(language, Language::Python)
        || snapshot.exception_type.as_deref() != Some("TypeError")
    {
        return false;
    }
    let message = snapshot.exception_message.as_deref().unwrap_or_default();
    [
        "required positional argument",
        "required keyword-only argument",
        "unexpected keyword argument",
        "multiple values for argument",
        "positional arguments but",
        "takes no arguments",
    ]
    .iter()
    .any(|fragment| message.contains(fragment))
}

pub(super) fn embedded_project_sources(
    project_dir: Option<&str>,
    source_file: Option<&str>,
    entry_code: &str,
    language: &Language,
) -> (String, Vec<EmbeddedSource>) {
    let source_path = source_file.map(PathBuf::from);
    let root = project_dir.map(PathBuf::from).or_else(|| {
        source_path
            .as_ref()
            .and_then(|path| path.parent().map(Path::to_path_buf))
    });
    let relative_entry = match (&root, &source_path) {
        (Some(root), Some(path)) => path
            .strip_prefix(root)
            .ok()
            .unwrap_or(path)
            .to_string_lossy()
            .replace('\\', "/"),
        (_, Some(path)) => path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("entry")
            .to_string(),
        _ => match language {
            Language::Python => "entry.py".into(),
            Language::TypeScript => "entry.ts".into(),
        },
    };
    let mut paths = Vec::new();
    if let Some(root) = root.as_deref() {
        fn visit(root: &Path, directory: &Path, language: &Language, paths: &mut Vec<PathBuf>) {
            if paths.len() >= 80 {
                return;
            }
            let Ok(entries) = std::fs::read_dir(directory) else {
                return;
            };
            let mut entries = entries.flatten().collect::<Vec<_>>();
            entries.sort_by_key(|entry| entry.file_name());
            for entry in entries {
                if paths.len() >= 80 {
                    break;
                }
                let path = entry.path();
                let name = entry.file_name();
                let name = name.to_string_lossy();
                if path.is_dir() {
                    if matches!(
                        name.as_ref(),
                        ".git"
                            | "node_modules"
                            | ".venv"
                            | "venv"
                            | "target"
                            | "dist"
                            | "build"
                            | "__pycache__"
                    ) {
                        continue;
                    }
                    visit(root, &path, language, paths);
                } else {
                    let extension = path
                        .extension()
                        .and_then(|value| value.to_str())
                        .unwrap_or_default();
                    let include = match language {
                        Language::Python => extension == "py" || extension == "json",
                        Language::TypeScript => {
                            matches!(extension, "ts" | "tsx" | "js" | "mjs" | "cjs" | "json")
                        }
                    };
                    if include && path.strip_prefix(root).is_ok() {
                        paths.push(path);
                    }
                }
            }
        }
        visit(root, root, language, &mut paths);
    }
    let mut files = paths
        .into_iter()
        .filter_map(|path| {
            let root = root.as_ref()?;
            let relative_path = path
                .strip_prefix(root)
                .ok()?
                .to_string_lossy()
                .replace('\\', "/");
            let content = if relative_path == relative_entry {
                entry_code.to_string()
            } else {
                std::fs::read_to_string(&path).ok()?
            };
            Some(EmbeddedSource {
                relative_path,
                sha256: stable_digest(&content),
                content,
            })
        })
        .collect::<Vec<_>>();
    if !files
        .iter()
        .any(|source| source.relative_path == relative_entry)
    {
        files.push(EmbeddedSource {
            relative_path: relative_entry.clone(),
            content: entry_code.into(),
            sha256: stable_digest(entry_code),
        });
    }
    files.sort_by(|left, right| left.relative_path.cmp(&right.relative_path));
    (relative_entry, files)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn differential_finding(
    source_file: &str,
    function: &FunctionInfo,
    arguments: Vec<ReproValue>,
    candidate_snapshot: &BehaviorSnapshot,
    baseline_snapshot: &BehaviorSnapshot,
    language: &Language,
    relative_entry: String,
    base_files: Vec<EmbeddedSource>,
    candidate_files: Vec<EmbeddedSource>,
    input_classification: InputClassification,
) -> VerificationFinding {
    let expectation = ReplayExpectation {
        severity: FindingSeverity::BehavioralRegression,
        oracle_kind: OracleKind::Differential,
        category: FindingCategory::Differential,
    };
    let repro = StructuredRepro {
        kind: ReproKind::Differential,
        native_replay: None,
        function: Some(function.name.clone()),
        arguments: arguments.clone(),
        input_text: None,
        case_label: Some("base_candidate_snapshot".into()),
        snippet: "Differential replay materializes both embedded trees, executes this stored case in separate processes, and compares normalized snapshots.".into(),
        command: None,
        expectation,
        differential: Some(DifferentialRepro {
            relative_entry,
            base_tree_sha256: tree_digest(&base_files),
            candidate_tree_sha256: tree_digest(&candidate_files),
            base_files,
            candidate_files,
            dependency_contract: DependencyContract { language: *language, runtime_identity: "local-trusted".into(), lockfiles: Vec::new(), third_party_modules: Vec::new() },
        }),
    };
    VerificationFinding {
        id: format!(
            "differential:{}:1",
            function
                .name
                .replace(|c: char| !c.is_ascii_alphanumeric(), "_")
        ),
        severity: FindingSeverity::BehavioralRegression,
        occurrences: 1,
        sample_inputs: vec![ReproCase {
            arguments: arguments.clone(),
            input_text: None,
        }],
        confidence: FindingConfidence::Low,
        category: FindingCategory::Differential,
        error_type: Some("behavioral_regression".into()),
        message: format!("Differential regression in {}", function.name),
        location: FindingLocation {
            source_file: source_file.into(),
            function: function.name.clone(),
            line: function.line,
            invocation_path: InvocationPath::Direct,
        },
        oracle: OracleInfo {
            id: "differential".into(),
            kind: OracleKind::Differential,
            provenance: OracleProvenance::ObservedCall,
            confidence: FindingConfidence::Low,
            expected: Some(serde_json::to_string(baseline_snapshot).unwrap_or_default()),
            actual: Some(serde_json::to_string(candidate_snapshot).unwrap_or_default()),
        },
        input_classification,
        repro,
        minimization: MinimizationInfo {
            status: MinimizationStatus::NotNeeded,
            attempts: 0,
            original: ReproCase {
                arguments,
                input_text: None,
            },
            minimized: None,
        },
        launch_context: None,
        classification: None,
        suggestion: Some(
            "add an authoritative fixture or test if this divergence is intentional".into(),
        ),
        suppressed: false,
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn run_differential_comparison(
    code: &str,
    language: &Language,
    analysis: &AnalysisResult,
    verification_context: &VerificationContext,
    verification_plan: &VerificationPlan,
    opts: &VerifyOptions<'_>,
    execute_timeout: f64,
    candidate_project_dir: &str,
    candidate_source_file: Option<&str>,
    base_project_dir: Option<&str>,
    base_source_file: Option<&str>,
) -> (Vec<VerificationFinding>, serde_json::Value) {
    let Some(base_code) = opts.base_code else {
        return (
            Vec::new(),
            serde_json::json!({ "enabled": false, "reason": "no_baseline", "units": [] }),
        );
    };
    let baseline_analysis = verification_context
        .base
        .as_ref()
        .map(|context| analyze::analyze_with_context(base_code, &context.target_source))
        .expect("base context is resolved whenever base code is present");
    if baseline_analysis.parse_error {
        return (
            Vec::new(),
            serde_json::json!({
                "enabled": false,
                "reason": "baseline_parse_error",
                "units": []
            }),
        );
    }
    let candidate_embedded_project_dir = candidate_source_file.map(|_| candidate_project_dir);
    let base_embedded_project_dir = base_source_file.and(base_project_dir);
    let (relative_entry, candidate_files) = embedded_project_sources(
        candidate_embedded_project_dir,
        candidate_source_file,
        code,
        language,
    );
    let (base_relative_entry, base_files) = embedded_project_sources(
        base_embedded_project_dir,
        base_source_file,
        base_code,
        language,
    );
    if relative_entry != base_relative_entry {
        return (
            Vec::new(),
            serde_json::json!({
                "enabled": false,
                "reason": "baseline_entry_path_mismatch",
                "candidate_entry": relative_entry,
                "base_entry": base_relative_entry,
                "units": []
            }),
        );
    }
    let baseline_by_name = baseline_analysis
        .functions
        .iter()
        .map(|function| (function.name.as_str(), function))
        .collect::<HashMap<_, _>>();
    let mut findings = Vec::new();
    let mut units = Vec::new();
    let mut differential_diagnostics = Vec::new();
    let base_context = verification_context
        .base
        .as_ref()
        .expect("base context is resolved whenever base code is present");
    for candidate_function in analysis.functions.iter().filter(|function| {
        function.is_exported
            && (!function.is_method || function.invocation_target.is_some())
            && !function.is_nested
    }) {
        let surface = format!("{}:{}", candidate_function.name, candidate_function.line);
        let Some(baseline_function) = baseline_by_name
            .get(candidate_function.name.as_str())
            .copied()
        else {
            units.push(serde_json::json!({
                "surface": surface,
                "status": "disabled",
                "reason": "missing_base_surface"
            }));
            continue;
        };
        if !compatible_surface(candidate_function, baseline_function) {
            units.push(serde_json::json!({
                "surface": surface,
                "status": "disabled",
                "reason": "incompatible_signature"
            }));
            continue;
        }
        let Some(case) = differential_case(candidate_function, language, verification_plan) else {
            units.push(serde_json::json!({
                "surface": surface,
                "status": "disabled",
                "reason": "no_deterministic_valid_case"
            }));
            continue;
        };
        let candidate_probe = differential_probe(code, candidate_function, &case, language);
        let baseline_probe = differential_probe(base_code, baseline_function, &case, language);
        let candidate_execution = execute_generated_harness(
            &verification_context.candidate,
            candidate_probe,
            HarnessKind::Standalone,
            opts,
            language,
            execute_timeout,
            Some(candidate_project_dir),
            candidate_source_file,
        )
        .await;
        differential_diagnostics.extend(candidate_execution.diagnostics);
        let candidate_result = candidate_execution.process;
        let baseline_execution = execute_generated_harness(
            base_context,
            baseline_probe,
            HarnessKind::Standalone,
            opts,
            language,
            execute_timeout,
            base_project_dir,
            base_source_file,
        )
        .await;
        differential_diagnostics.extend(baseline_execution.diagnostics);
        let baseline_result = baseline_execution.process;
        match (
            differential_snapshot(&candidate_result),
            differential_snapshot(&baseline_result),
        ) {
            (Ok(candidate_snapshot), Ok(baseline_snapshot))
                if differential_binding_failure(&candidate_snapshot, language)
                    || differential_binding_failure(&baseline_snapshot, language) =>
            {
                units.push(serde_json::json!({
                    "surface": surface,
                    "status": "disabled",
                    "reason": "invalid_generated_invocation:binding_exception"
                }));
            }
            (Ok(candidate_snapshot), Ok(baseline_snapshot))
                if candidate_snapshot == baseline_snapshot
                    && candidate_snapshot.exception_type.is_some() =>
            {
                units.push(serde_json::json!({
                    "surface": surface,
                    "status": "disabled",
                    "reason": "invalid_generated_invocation:identical_runtime_exception"
                }));
            }
            (Ok(candidate_snapshot), Ok(baseline_snapshot))
                if candidate_snapshot == baseline_snapshot =>
            {
                units.push(serde_json::json!({ "surface": surface, "status": "equal" }));
            }
            (Ok(candidate_snapshot), Ok(baseline_snapshot)) => {
                findings.push(differential_finding(
                    candidate_source_file.unwrap_or("<inline>"),
                    candidate_function,
                    case.repro_arguments(),
                    &candidate_snapshot,
                    &baseline_snapshot,
                    language,
                    relative_entry.clone(),
                    base_files.clone(),
                    candidate_files.clone(),
                    planned_closed_input_classification(
                        &candidate_function.name,
                        candidate_function.line,
                        &case.repro_arguments(),
                        verification_plan,
                    ),
                ));
                units.push(serde_json::json!({ "surface": surface, "status": "different" }));
            }
            (Err(candidate_reason), Err(baseline_reason)) => {
                units.push(serde_json::json!({
                    "surface": surface,
                    "status": "disabled",
                    "reason": format!(
                        "unsupported_snapshot:candidate={candidate_reason};baseline={baseline_reason}"
                    )
                }));
            }
            (Err(candidate_reason), _) => {
                units.push(serde_json::json!({
                    "surface": surface,
                    "status": "disabled",
                    "reason": format!("unsupported_snapshot:candidate={candidate_reason}")
                }));
            }
            (_, Err(baseline_reason)) => {
                units.push(serde_json::json!({
                    "surface": surface,
                    "status": "disabled",
                    "reason": format!("unsupported_snapshot:baseline={baseline_reason}")
                }));
            }
        }
    }
    (
        findings,
        serde_json::json!({
            "enabled": true,
            "relative_entry": relative_entry,
            "units": units,
            "diagnostics": differential_diagnostics,
        }),
    )
}
