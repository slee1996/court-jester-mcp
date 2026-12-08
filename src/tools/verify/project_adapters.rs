//! Framework/project adapters (React/Nuxt/Vitest), coverage accounting, and suppressions.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use serde::Deserialize;
use tree_sitter::Parser;

use crate::tools::{analyze, sandbox};
use crate::types::*;

use super::differential::function_key;

pub(super) fn test_code_has_imports(code: &str, language: &Language) -> bool {
    code.lines().any(|line| {
        let trimmed = line.trim_start();
        match language {
            Language::Python => {
                trimmed.starts_with("import ")
                    || trimmed.starts_with("from ")
                    || trimmed.contains("importlib.import_module(")
            }
            Language::TypeScript => {
                trimmed.starts_with("import ")
                    || trimmed.starts_with("export ")
                    || trimmed.contains("require(")
            }
        }
    })
}

fn typescript_code_imports_react_runtime(code: &str) -> bool {
    code.lines().any(|line| {
        let statement = line.split_once("//").map_or(line, |(code, _)| code).trim();
        let is_import_statement = statement.starts_with("import ")
            || statement.starts_with("export ")
            || statement.starts_with("} from ");
        is_import_statement
            && [
                "from \"react\"",
                "from 'react'",
                "\"react/",
                "'react/",
                "react-query",
            ]
            .iter()
            .any(|module| statement.contains(module))
    })
}

pub(super) fn react_hook_surface_ids(code: &str, functions: &[FunctionInfo]) -> HashSet<String> {
    if !typescript_code_imports_react_runtime(code) {
        return HashSet::new();
    }
    functions
        .iter()
        .filter(|function| {
            function
                .name
                .strip_prefix("use")
                .and_then(|tail| tail.chars().next())
                .is_some_and(char::is_uppercase)
        })
        .map(|function| format!("{}:{}", function.name, function.line))
        .collect()
}

pub(super) fn exclude_context_dependent_surfaces(
    plan: &mut VerificationPlan,
    surface_ids: &HashSet<String>,
) {
    for surface in &mut plan.surfaces {
        if surface_ids.contains(&surface.id) {
            surface.invocable = false;
        }
    }
    plan.inputs
        .retain(|input| !surface_ids.contains(&input.surface_id));
    plan.execution_units
        .retain(|unit| !surface_ids.contains(&unit.surface_id));
}

pub(super) fn apply_context_dependent_coverage(
    coverage: &mut [FuzzFunctionCoverage],
    surface_ids: &HashSet<String>,
) {
    for entry in coverage {
        let surface_id = format!("{}:{}", entry.function, entry.line);
        if surface_ids.contains(&surface_id) {
            entry.status = FuzzFunctionStatus::SkippedNoFuzzableSurface;
            entry.reason =
                Some("React hooks require an authoritative renderer and provider context".into());
        }
    }
}

fn context_declares_vitest(context: &ExecutionContext) -> bool {
    sandbox::context_declares_vitest(context)
}

const NUXT_CONFIG_FILENAMES: &[&str] = &[
    "nuxt.config.ts",
    "nuxt.config.js",
    "nuxt.config.mjs",
    "nuxt.config.cjs",
];

const NUXT_GENERATED_IMPORT_FILES: &[&str] = &[".nuxt/imports.d.ts", ".nuxt/types/imports.d.ts"];

const NUXT_BUILTIN_AUTO_IMPORTS: &[&str] = &[
    "computed",
    "customRef",
    "effectScope",
    "inject",
    "isProxy",
    "isReactive",
    "isReadonly",
    "isRef",
    "markRaw",
    "nextTick",
    "onActivated",
    "onBeforeMount",
    "onBeforeUnmount",
    "onBeforeUpdate",
    "onDeactivated",
    "onErrorCaptured",
    "onMounted",
    "onServerPrefetch",
    "onUnmounted",
    "onUpdated",
    "provide",
    "reactive",
    "readonly",
    "ref",
    "shallowReactive",
    "shallowReadonly",
    "shallowRef",
    "toRaw",
    "toRef",
    "toRefs",
    "triggerRef",
    "unref",
    "watch",
    "watchEffect",
    "watchPostEffect",
    "watchSyncEffect",
    "useAsyncData",
    "useCookie",
    "useError",
    "useFetch",
    "useHead",
    "useHydration",
    "useLazyAsyncData",
    "useLazyFetch",
    "useNuxtApp",
    "useRequestEvent",
    "useRequestHeaders",
    "useRoute",
    "useRouter",
    "useRuntimeConfig",
    "useSeoMeta",
    "useState",
];

fn package_json_declares_nuxt(path: &Path) -> bool {
    let Ok(text) = std::fs::read_to_string(path) else {
        return false;
    };
    let Ok(package) = serde_json::from_str::<serde_json::Value>(&text) else {
        return false;
    };
    [
        "dependencies",
        "devDependencies",
        "peerDependencies",
        "optionalDependencies",
    ]
    .iter()
    .any(|section| {
        package
            .get(section)
            .and_then(serde_json::Value::as_object)
            .is_some_and(|dependencies| dependencies.contains_key("nuxt"))
    })
}

fn nuxt_context_root(context: &ExecutionContext) -> Option<PathBuf> {
    let start = context
        .target_source
        .source_file
        .as_deref()
        .and_then(Path::parent)
        .unwrap_or(context.target_package_root.as_path());
    for directory in start.ancestors() {
        if !directory.starts_with(&context.workspace_root) {
            break;
        }
        if NUXT_CONFIG_FILENAMES
            .iter()
            .any(|name| directory.join(name).is_file())
            || package_json_declares_nuxt(&directory.join("package.json"))
        {
            return Some(directory.to_path_buf());
        }
        if directory == context.workspace_root {
            break;
        }
    }
    None
}
fn context_has_node_package(context: &ExecutionContext, package: &str) -> bool {
    std::iter::once(&context.target_package_root)
        .chain(context.dependency_roots.iter())
        .chain(std::iter::once(&context.workspace_root))
        .any(|root| {
            root.join("node_modules")
                .join(package)
                .join("package.json")
                .is_file()
        })
}

pub(super) fn nuxt_runtime_prelude(context: &ExecutionContext) -> Option<&'static str> {
    nuxt_context_root(context)?;
    context_has_node_package(context, "vue").then_some(
        "import * as __court_jester_vue_runtime from \"vue\";\n\
         Object.assign(globalThis, __court_jester_vue_runtime);\n",
    )
}

pub(super) fn project_adapter_contract(context: &ExecutionContext) -> ProjectAdapterContract {
    let nuxt_root = nuxt_context_root(context);
    let root = nuxt_root
        .clone()
        .unwrap_or_else(|| context.target_package_root.clone());
    let effective_config = [
        root.join(".nuxt/tsconfig.json"),
        root.join("tsconfig.json"),
        root.join("pyproject.toml"),
        root.join("package.json"),
    ]
    .into_iter()
    .find(|path| path.is_file())
    .map(|path| path.to_string_lossy().into_owned());
    let selected_runner = if nuxt_root.is_some() {
        ProjectRuntimeAdapterKind::Nuxt
    } else {
        match context.target_source.language {
            Language::Python => ProjectRuntimeAdapterKind::PlainPython,
            Language::TypeScript if context_declares_vitest(context) => {
                ProjectRuntimeAdapterKind::VitestVite
            }
            Language::TypeScript => ProjectRuntimeAdapterKind::PlainTypeScript,
        }
    };
    ProjectAdapterContract {
        kind: if nuxt_root.is_some() {
            ProjectAdapterKind::Nuxt
        } else {
            ProjectAdapterKind::Standalone
        },
        root: root.to_string_lossy().into_owned(),
        package_root: context.target_package_root.to_string_lossy().into_owned(),
        workspace_root: context.workspace_root.to_string_lossy().into_owned(),
        dependency_roots: context
            .dependency_roots
            .iter()
            .map(|path| path.to_string_lossy().into_owned())
            .collect(),
        effective_config,
        selected_runner: Some(selected_runner),
        rationale: if nuxt_root.is_some() {
            vec!["Nuxt package metadata or configuration selected the Nuxt/Vite adapter".into()]
        } else {
            vec!["language and project package metadata selected the standalone adapter".into()]
        },
        capabilities: ProjectAdapterCapabilities {
            authoritative_source_overlay: context.target_source.source_file.is_some(),
            package_runtime: context.target_package_root.is_dir(),
            project_test_runner: context.test_source.is_some() || context_declares_vitest(context),
            framework_auto_import_runtime: nuxt_runtime_prelude(context).is_some(),
        },
    }
}

pub(super) fn surface_execution_plans(
    functions: &[FunctionInfo],
    adapter: &ProjectAdapterContract,
    planned_coverage: &[FuzzFunctionCoverage],
    tests_only: bool,
    has_authoritative_test: bool,
) -> Vec<SurfaceExecutionPlan> {
    let planned = planned_coverage
        .iter()
        .map(|entry| ((entry.function.as_str(), entry.line), entry))
        .collect::<HashMap<_, _>>();
    functions
        .iter()
        .filter(|function| function.is_exported)
        .map(|function| {
            let generated_supported = planned
                .get(&(function.name.as_str(), function.line))
                .is_some_and(|entry| {
                    matches!(
                        entry.status,
                        FuzzFunctionStatus::CheckedDirect
                            | FuzzFunctionStatus::CheckedViaFactory
                            | FuzzFunctionStatus::CheckedViaCaller
                    )
                });
            let strategy = if tests_only
                || (adapter.kind == ProjectAdapterKind::Nuxt && has_authoritative_test)
                || (!generated_supported && has_authoritative_test)
            {
                SurfaceExecutionStrategy::AuthoritativeProjectRunner
            } else if adapter.kind == ProjectAdapterKind::Nuxt {
                SurfaceExecutionStrategy::FrameworkRuntime
            } else if generated_supported {
                SurfaceExecutionStrategy::GeneratedHarness
            } else {
                SurfaceExecutionStrategy::StaticOnly
            };
            let unsupported_requirements =
                if matches!(strategy, SurfaceExecutionStrategy::StaticOnly) {
                    vec![planned
                        .get(&(function.name.as_str(), function.line))
                        .and_then(|entry| entry.reason.clone())
                        .unwrap_or_else(|| {
                            "no safe generated, project-test, or framework runner is available"
                                .into()
                        })]
                } else {
                    Vec::new()
                };
            SurfaceExecutionPlan {
                surface_id: format!("{}:{}", function.name, function.line),
                strategy,
                unsupported_requirements,
                expected_evidence: match strategy {
                    SurfaceExecutionStrategy::GeneratedHarness => "property_checked",
                    SurfaceExecutionStrategy::AuthoritativeProjectRunner => "authoritative_tests",
                    SurfaceExecutionStrategy::FrameworkRuntime => "runtime_smoke",
                    SurfaceExecutionStrategy::StaticOnly => "static_checked",
                }
                .into(),
            }
        })
        .collect()
}
fn nuxt_config_disables_auto_imports(root: &Path) -> bool {
    fn object_disables_auto_imports(node: tree_sitter::Node<'_>, source: &str) -> bool {
        if node.kind() != "object" {
            return false;
        }
        let mut cursor = node.walk();
        let disabled = node.named_children(&mut cursor).any(|property| {
            if property.kind() != "pair" {
                return false;
            }
            let key = property
                .child_by_field_name("key")
                .and_then(|key| key.utf8_text(source.as_bytes()).ok())
                .map(|key| key.trim_matches(['\'', '"']));
            key == Some("autoImport")
                && property
                    .child_by_field_name("value")
                    .is_some_and(|value| value.kind() == "false")
        });
        disabled
    }

    fn config_disables_auto_imports(node: tree_sitter::Node<'_>, source: &str) -> bool {
        if node.kind() == "pair" {
            let key = node
                .child_by_field_name("key")
                .and_then(|key| key.utf8_text(source.as_bytes()).ok())
                .map(|key| key.trim_matches(['\'', '"']));
            if key == Some("imports")
                && node
                    .child_by_field_name("value")
                    .is_some_and(|value| object_disables_auto_imports(value, source))
            {
                return true;
            }
        }
        let mut cursor = node.walk();
        let disabled = node
            .named_children(&mut cursor)
            .any(|child| config_disables_auto_imports(child, source));
        disabled
    }

    let mut parser = Parser::new();
    let grammar = tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into();
    if parser.set_language(&grammar).is_err() {
        return false;
    }
    NUXT_CONFIG_FILENAMES.iter().any(|filename| {
        let Ok(source) = std::fs::read_to_string(root.join(filename)) else {
            return false;
        };
        parser
            .parse(&source, None)
            .is_some_and(|tree| config_disables_auto_imports(tree.root_node(), &source))
    })
}

fn text_contains_identifier(text: &str, identifier: &str) -> bool {
    text.match_indices(identifier).any(|(start, _)| {
        let identifier_byte =
            |byte: u8| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'$';
        let before = start
            .checked_sub(1)
            .and_then(|index| text.as_bytes().get(index));
        let after = text.as_bytes().get(start + identifier.len());
        before.is_none_or(|byte| !identifier_byte(*byte))
            && after.is_none_or(|byte| !identifier_byte(*byte))
    })
}

fn nuxt_generated_import_declares(root: &Path, identifier: &str) -> bool {
    NUXT_GENERATED_IMPORT_FILES.iter().any(|relative| {
        std::fs::read_to_string(root.join(relative))
            .is_ok_and(|text| text_contains_identifier(&text, identifier))
    })
}

fn nuxt_auto_import_source_exists(directory: &Path, identifier: &str, depth: usize) -> bool {
    if depth == 0 {
        return false;
    }
    let Ok(entries) = std::fs::read_dir(directory) else {
        return false;
    };
    entries.flatten().any(|entry| {
        let Ok(file_type) = entry.file_type() else {
            return false;
        };
        let path = entry.path();
        if file_type.is_dir() {
            return nuxt_auto_import_source_exists(&path, identifier, depth - 1);
        }
        if !file_type.is_file()
            || !matches!(
                path.extension().and_then(|extension| extension.to_str()),
                Some("ts" | "tsx" | "js" | "jsx" | "mjs" | "cjs")
            )
        {
            return false;
        }
        let stem_matches = path.file_stem().and_then(|stem| stem.to_str()) == Some(identifier);
        let index_parent_matches = path.file_stem().and_then(|stem| stem.to_str()) == Some("index")
            && path
                .parent()
                .and_then(Path::file_name)
                .and_then(|name| name.to_str())
                == Some(identifier);
        stem_matches || index_parent_matches
    })
}

fn nuxt_project_auto_import_declares(root: &Path, identifier: &str) -> bool {
    ["composables", "utils"]
        .iter()
        .any(|directory| nuxt_auto_import_source_exists(&root.join(directory), identifier, 8))
}

fn missing_reference_identifier(message: &str) -> Option<&str> {
    let identifier = message.strip_suffix(" is not defined")?;
    (!identifier.is_empty()
        && identifier
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'$'))
    .then_some(identifier)
}

fn missing_reference_global(finding: &VerificationFinding) -> Option<&str> {
    if finding.severity != FindingSeverity::Crash
        || finding.error_type.as_deref() != Some("ReferenceError")
    {
        return None;
    }
    missing_reference_identifier(&finding.message)
}

fn missing_reference_global_in_stderr(stderr: &str) -> Option<&str> {
    stderr.lines().find_map(|line| {
        let (_, message) = line.split_once("ReferenceError:")?;
        missing_reference_identifier(message.trim())
    })
}

fn nuxt_framework_global(root: &Path, identifier: &str) -> bool {
    NUXT_BUILTIN_AUTO_IMPORTS.contains(&identifier)
        || nuxt_generated_import_declares(root, identifier)
        || nuxt_project_auto_import_declares(root, identifier)
}

#[derive(Debug)]
pub(super) struct NuxtRuntimeBlocker {
    pub(super) missing_globals: Vec<String>,
    affected_surfaces: HashSet<String>,
    pub(super) affected_findings: usize,
    pub(super) blocked_before_harness: bool,
}

impl NuxtRuntimeBlocker {
    pub(super) fn blocks_surface(&self, surface: &str) -> bool {
        if self.blocked_before_harness {
            return true;
        }
        let root = surface
            .strip_suffix(" (factory->nested)")
            .or_else(|| surface.strip_suffix(" (factory)"))
            .unwrap_or(surface);
        self.affected_surfaces
            .iter()
            .any(|affected| affected == root || affected.starts_with(&format!("{root}().")))
    }

    pub(super) fn diagnostic(&self) -> FailureDiagnostic {
        FailureDiagnostic {
            domain: FailureDomain::Environment,
            kind: FailureKind::ContextResolution,
            component: DiagnosticComponent::FuzzHarness,
            impact: DiagnosticImpact::Blocking,
            message: format!(
                "Nuxt auto-import runtime unavailable for generated verification harness: {}. Run the target through a Nuxt test/runtime setup.",
                self.missing_globals.join(", ")
            ),
            process: None,
            limits: None,
        }
    }
}

pub(super) fn take_nuxt_runtime_failures(
    context: &ExecutionContext,
    findings: &mut Vec<VerificationFinding>,
    stderr: &str,
) -> Option<NuxtRuntimeBlocker> {
    let root = nuxt_context_root(context)?;
    if nuxt_config_disables_auto_imports(&root) {
        return None;
    }
    let mut missing_globals = HashSet::new();
    let mut affected_surfaces = HashSet::new();
    let mut affected_findings = 0;
    findings.retain(|finding| {
        let Some(identifier) = missing_reference_global(finding) else {
            return true;
        };
        if !nuxt_framework_global(&root, identifier) {
            return true;
        }
        missing_globals.insert(identifier.to_string());
        affected_surfaces.insert(finding.location.function.clone());
        affected_findings += 1;
        false
    });
    let blocked_before_harness = if affected_findings == 0 {
        let identifier = missing_reference_global_in_stderr(stderr)?;
        if !nuxt_framework_global(&root, identifier) {
            return None;
        }
        missing_globals.insert(identifier.to_string());
        true
    } else {
        false
    };
    let mut missing_globals = missing_globals.into_iter().collect::<Vec<_>>();
    missing_globals.sort();
    Some(NuxtRuntimeBlocker {
        missing_globals,
        affected_surfaces,
        affected_findings,
        blocked_before_harness,
    })
}

pub(super) fn apply_nuxt_runtime_coverage(
    coverage: &mut [FuzzFunctionCoverage],
    blocker: &NuxtRuntimeBlocker,
) {
    for function in coverage {
        let blocked = blocker.blocks_surface(&function.function)
            || matches!(
                &function.invocation_path,
                InvocationPath::Factory { factory, .. } if blocker.blocks_surface(factory)
            );
        if blocked
            && matches!(
                function.status,
                FuzzFunctionStatus::CheckedDirect
                    | FuzzFunctionStatus::ReachedDirect
                    | FuzzFunctionStatus::ReachedViaFactory
                    | FuzzFunctionStatus::CheckedViaFactory
                    | FuzzFunctionStatus::CheckedViaCaller
                    | FuzzFunctionStatus::BlockedModuleLoad
            )
        {
            function.status = FuzzFunctionStatus::SkippedNoFuzzableSurface;
            function.reason = Some(format!(
                "Nuxt auto-import runtime unavailable in generated harness: {}",
                blocker.missing_globals.join(", ")
            ));
        }
    }
}

pub(super) fn normalize_nuxt_runtime_stdout(
    stdout: &str,
    retained_findings: &[VerificationFinding],
    blocker: &NuxtRuntimeBlocker,
) -> String {
    let mut retained_lines = Vec::new();
    let mut lines = stdout.lines();
    while let Some(line) = lines.next() {
        if line.starts_with(sandbox::HARNESS_EVENT_SENTINEL) {
            continue;
        }
        if line == "__COURT_JESTER_FINDINGS_JSON__" {
            let _ = lines.next();
            continue;
        }
        let target_crash_summary = line
            .strip_prefix("FUZZ ")
            .and_then(|rest| rest.split_once(':').map(|(surface, _)| surface))
            .is_some_and(|surface| blocker.blocks_surface(surface));
        let repeated_crash = line.trim_start().starts_with("CRASH ")
            && blocker
                .missing_globals
                .iter()
                .any(|global| line.contains(&format!("{global} is not defined")));
        if !target_crash_summary && !repeated_crash {
            retained_lines.push(line.to_string());
        }
    }
    retained_lines.push(format!(
        "ENVIRONMENT Nuxt auto-import runtime unavailable: {}",
        blocker.missing_globals.join(", ")
    ));
    if !retained_findings.is_empty() {
        retained_lines.push("__COURT_JESTER_FINDINGS_JSON__".into());
        retained_lines.push(
            serde_json::to_string(retained_findings)
                .expect("verification findings always serialize"),
        );
    }
    retained_lines.join("\n")
}

pub(super) fn coverage_counts(entries: &[FuzzFunctionCoverage]) -> serde_json::Value {
    let mut counts = serde_json::Map::new();
    for status in [
        FuzzFunctionStatus::CheckedDirect,
        FuzzFunctionStatus::ReachedDirect,
        FuzzFunctionStatus::ReachedViaFactory,
        FuzzFunctionStatus::ReachedViaAuthoritativeTest,
        FuzzFunctionStatus::CheckedViaFactory,
        FuzzFunctionStatus::CheckedViaCaller,
        FuzzFunctionStatus::CheckedViaAuthoritativeTest,
        FuzzFunctionStatus::SkippedNoFuzzableSurface,
        FuzzFunctionStatus::SkippedUnsupportedType,
        FuzzFunctionStatus::SkippedInternalHelper,
        FuzzFunctionStatus::SkippedMethod,
        FuzzFunctionStatus::SkippedNested,
        FuzzFunctionStatus::SkippedPrivateName,
        FuzzFunctionStatus::SkippedDiffFiltered,
        FuzzFunctionStatus::BlockedModuleLoad,
    ] {
        let key = serde_json::to_value(&status)
            .ok()
            .and_then(|value| value.as_str().map(ToOwned::to_owned))
            .unwrap_or_else(|| "unknown".into());
        let count = entries
            .iter()
            .filter(|entry| entry.status == status)
            .count();
        counts.insert(key, serde_json::Value::from(count));
    }
    serde_json::Value::Object(counts)
}

pub(super) fn finalize_fuzz_coverage(
    analysis_functions: &[FunctionInfo],
    allowed_functions: &[FunctionInfo],
    planned_coverage: &[FuzzFunctionCoverage],
    module_load_blocked: bool,
) -> Vec<FuzzFunctionCoverage> {
    let allowed: HashSet<(String, usize)> = allowed_functions.iter().map(function_key).collect();
    let mut planned: HashMap<(String, usize), FuzzFunctionCoverage> = planned_coverage
        .iter()
        .cloned()
        .map(|entry| ((entry.function.clone(), entry.line), entry))
        .collect();

    let mut coverage = Vec::with_capacity(analysis_functions.len());
    for func in analysis_functions {
        let key = function_key(func);
        let mut entry = if !allowed.contains(&key) {
            coverage_entry_for_verify(
                func,
                FuzzFunctionStatus::SkippedDiffFiltered,
                Some("excluded by diff scoping".into()),
            )
        } else if func.is_method && func.invocation_target.is_none() {
            coverage_entry_for_verify(
                func,
                FuzzFunctionStatus::SkippedMethod,
                Some(
                    "method has no safe receiver or supported constructor recipe; supply a reviewed contract with an explicit receiver"
                        .into(),
                ),
            )
        } else if func.is_nested && func.invocation_target.is_none() {
            coverage_entry_for_verify(
                func,
                FuzzFunctionStatus::SkippedNested,
                Some(
                    "nested functions are exercised via their parent factory when possible".into(),
                ),
            )
        } else if func.name.starts_with('_') {
            coverage_entry_for_verify(
                func,
                FuzzFunctionStatus::SkippedPrivateName,
                Some("underscore-prefixed helpers are skipped".into()),
            )
        } else if let Some(mut planned_entry) = planned.remove(&key) {
            if module_load_blocked
                && matches!(
                    planned_entry.status,
                    FuzzFunctionStatus::CheckedDirect | FuzzFunctionStatus::CheckedViaFactory
                )
            {
                planned_entry.status = FuzzFunctionStatus::BlockedModuleLoad;
                planned_entry.reason =
                    Some("module load failed before the fuzz harness ran".into());
            }
            planned_entry
        } else {
            coverage_entry_for_verify(
                func,
                FuzzFunctionStatus::SkippedUnsupportedType,
                Some("function was not selected for fuzzing".into()),
            )
        };
        // Nested closures can be API-visible through a factory, but the exact
        // authoritative-test contract only requires directly exported surfaces.
        entry.required = func.is_exported && !func.is_nested;
        coverage.push(entry);
    }

    let mut synthetic_entries: Vec<_> = planned.into_values().collect();
    synthetic_entries.sort_by(|left, right| {
        left.line
            .cmp(&right.line)
            .then_with(|| left.function.cmp(&right.function))
    });
    coverage.extend(synthetic_entries);

    coverage
}

pub(super) fn coverage_entry_for_verify(
    func: &FunctionInfo,
    status: FuzzFunctionStatus,
    reason: Option<String>,
) -> FuzzFunctionCoverage {
    FuzzFunctionCoverage {
        function: func.name.clone(),

        line: func.line,
        end_line: func.end_line,
        status,
        required: func.is_exported,
        invocation_path: InvocationPath::Direct,
        is_exported: func.is_exported,
        reason,
    }
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct SuppressionsFile {
    #[serde(default)]
    pub(super) rules: Vec<SuppressionRule>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct SuppressionRule {
    #[serde(default)]
    path: Option<String>,
    #[serde(default)]
    stage: Option<String>,
    #[serde(default)]
    function: Option<String>,
    #[serde(default)]
    severity: Option<FindingSeverity>,
    #[serde(default)]
    error_type: Option<String>,
    #[serde(default)]
    reason: Option<String>,
}

#[derive(Debug, Clone, Copy)]
pub(super) struct SuppressionContext<'a> {
    pub(super) source_file: Option<&'a str>,
    pub(super) stage: &'a str,
    pub(super) function: Option<&'a str>,
    pub(super) severity: Option<FindingSeverity>,
    pub(super) error_type: Option<&'a str>,
    pub(super) reason: Option<&'a str>,
}

pub(super) fn parse_suppressions(raw: Option<&str>) -> Result<SuppressionsFile, String> {
    let Some(raw) = raw else {
        return Ok(SuppressionsFile::default());
    };
    let file: SuppressionsFile = serde_json::from_str(raw).map_err(|error| error.to_string())?;
    for (index, rule) in file.rules.iter().enumerate() {
        let selectors = [
            rule.path.as_deref(),
            rule.stage.as_deref(),
            rule.function.as_deref(),
            rule.error_type.as_deref(),
            rule.reason.as_deref(),
        ];
        if selectors.iter().all(Option::is_none) && rule.severity.is_none() {
            return Err(format!("rules[{index}] requires at least one selector"));
        }
        if selectors
            .iter()
            .flatten()
            .any(|value| value.trim().is_empty())
        {
            return Err(format!("rules[{index}] selectors must not be empty"));
        }
        if rule
            .stage
            .as_deref()
            .is_some_and(|stage| !matches!(stage, "execute" | "complexity" | "portability"))
        {
            return Err(format!(
                "rules[{index}].stage must be execute, complexity, or portability"
            ));
        }
    }
    Ok(file)
}

/// Validate suppression data using the same schema and selectors as verification.
pub fn validate_suppressions(raw: &str) -> Result<(), String> {
    parse_suppressions(Some(raw)).map(|_| ())
}

fn normalize_path(path: &str) -> String {
    path.replace('\\', "/")
}

pub(super) fn suppression_matches(rule: &SuppressionRule, ctx: SuppressionContext<'_>) -> bool {
    if let Some(rule_path) = rule.path.as_deref() {
        let Some(source_file) = ctx.source_file else {
            return false;
        };
        if !normalize_path(source_file).ends_with(normalize_path(rule_path).as_str()) {
            return false;
        }
    }
    if let Some(stage) = rule.stage.as_deref() {
        if stage != ctx.stage {
            return false;
        }
    }
    if let Some(function) = rule.function.as_deref() {
        if Some(function) != ctx.function {
            return false;
        }
    }
    if let Some(severity) = rule.severity {
        if Some(severity) != ctx.severity {
            return false;
        }
    }
    if let Some(error_type) = rule.error_type.as_deref() {
        if Some(error_type) != ctx.error_type {
            return false;
        }
    }
    if let Some(reason) = rule.reason.as_deref() {
        if Some(reason) != ctx.reason {
            return false;
        }
    }
    true
}

pub(super) fn split_findings(
    findings: Vec<VerificationFinding>,
    suppressions: &SuppressionsFile,
    source_file: Option<&str>,
) -> (Vec<VerificationFinding>, Vec<VerificationFinding>) {
    let mut active = Vec::new();
    let mut suppressed = Vec::new();
    for mut finding in findings {
        let ctx = SuppressionContext {
            source_file,
            stage: "execute",
            function: Some(finding.location.function.as_str()),
            severity: Some(finding.severity),
            error_type: finding.error_type.as_deref(),
            reason: finding.classification.as_deref(),
        };
        if suppressions
            .rules
            .iter()
            .any(|rule| suppression_matches(rule, ctx))
        {
            finding.suppressed = true;
            suppressed.push(finding);
        } else {
            active.push(finding);
        }
    }
    (active, suppressed)
}

pub(super) fn split_complexity_violations(
    violations: Vec<ComplexityViolation>,
    suppressions: &SuppressionsFile,
    source_file: Option<&str>,
    code: &str,
    language: &Language,
) -> (
    Vec<ComplexityViolation>,
    Vec<ComplexityViolation>,
    Vec<String>,
) {
    let mut active = Vec::new();
    let mut suppressed = Vec::new();
    let mut source_directive_functions = Vec::new();

    for violation in violations {
        if analyze::source_directive_suppresses_complexity(code, language, violation.line) {
            source_directive_functions.push(violation.function.clone());
            suppressed.push(violation);
            continue;
        }

        let ctx = SuppressionContext {
            source_file,
            stage: "complexity",
            function: Some(violation.function.as_str()),
            severity: None,
            error_type: None,
            reason: None,
        };
        if suppressions
            .rules
            .iter()
            .any(|rule| suppression_matches(rule, ctx))
        {
            suppressed.push(violation);
        } else {
            active.push(violation);
        }
    }

    source_directive_functions.sort();
    source_directive_functions.dedup();

    (active, suppressed, source_directive_functions)
}
