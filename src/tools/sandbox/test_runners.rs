//! Shared authoritative test-runner resolution and structured failure classification
//! for Python (`pytest` / plain script) and JS/TS (`node:test`, `bun:test`, Vitest, Jest).

use std::path::{Path, PathBuf};

use crate::types::{
    DiagnosticComponent, DiagnosticImpact, ExecutionContext, ExecutionLimits, ExecutionResult,
    FailureDiagnostic, FailureDomain, FailureKind, HarnessRuntime, Language, NetworkPolicy,
    ProcessTerminationKind, TestAdapter, TestRunner,
};

use super::docker::DOCKER_DEPENDENCY_WORKSPACE;

const VITEST_CONFIG_FILENAMES: &[&str] = &[
    "vitest.config.ts",
    "vitest.config.tsx",
    "vitest.config.js",
    "vitest.config.mjs",
    "vitest.config.cjs",
    "vitest.config.mts",
    "vitest.config.cts",
];

const JEST_CONFIG_FILENAMES: &[&str] = &[
    "jest.config.ts",
    "jest.config.mts",
    "jest.config.cts",
    "jest.config.js",
    "jest.config.mjs",
    "jest.config.cjs",
    "jest.config.json",
];

/// Explicit test framework detected directly from a test file's imports or structure.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DetectedTestFramework {
    NodeTest,
    BunTest,
    Vitest,
    Jest,
    Pytest,
    Unittest,
}

/// Resolved authoritative test runner plan returned by [`resolve_authoritative_runner`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedAuthoritativeRunner {
    pub selected_runner: TestRunner,
    pub runtime: HarnessRuntime,
    pub adapter: Option<TestAdapter>,
    /// Present when the requested runner cannot be honored cleanly (fail closed upfront).
    pub unsupported_reason: Option<String>,
}

pub fn typescript_code_requires_bun_runtime(code: &str) -> bool {
    code.lines().any(|line| {
        let trimmed = line.trim();
        trimmed.contains("Bun.")
            || trimmed.contains("typeof Bun")
            || trimmed.contains("instanceof Bun")
            || trimmed.contains("from \"bun\"")
            || trimmed.contains("from 'bun'")
            || trimmed.contains("from \"bun:")
            || trimmed.contains("from 'bun:")
            || trimmed.contains("import \"bun\"")
            || trimmed.contains("import 'bun'")
            || trimmed.contains("require(\"bun\")")
            || trimmed.contains("require('bun')")
    })
}

fn dir_declares_bun_package_manager(dir: &Path) -> bool {
    let package_json = dir.join("package.json");
    std::fs::read_to_string(package_json)
        .map(|text| text.contains("\"packageManager\"") && text.contains("bun@"))
        .unwrap_or(false)
}

pub fn detect_repo_typescript_runner(
    project_dir: Option<&str>,
    source_file: Option<&str>,
) -> Option<String> {
    let mut starts = Vec::new();
    if let Some(dir) = project_dir {
        starts.push(PathBuf::from(dir));
    }
    if let Some(source_file) = source_file {
        if let Some(parent) = Path::new(source_file).parent() {
            starts.push(parent.to_path_buf());
        }
    }

    for start in starts {
        let mut dir = start.as_path();
        loop {
            if dir.join("bun.lock").exists()
                || dir.join("bun.lockb").exists()
                || dir_declares_bun_package_manager(dir)
            {
                return Some("bun".into());
            }
            match dir.parent() {
                Some(parent) if parent != dir => dir = parent,
                _ => break,
            }
        }
    }

    None
}

/// Strip `//` line comments and `/* ... */` block comments from JS/TS source while
/// preserving string literals (`'...'`, `"..."`, `` `...` ``).
fn strip_js_comments(code: &str) -> String {
    let bytes = code.as_bytes();
    let mut out = String::with_capacity(code.len());
    let mut i = 0;
    let mut quote: Option<u8> = None;
    while i < bytes.len() {
        let b = bytes[i];
        if let Some(q) = quote {
            let ch = code[i..].chars().next().unwrap();
            out.push(ch);
            if b == b'\\' && i + 1 < bytes.len() {
                i += ch.len_utf8();
                let next = code[i..].chars().next().unwrap();
                out.push(next);
                i += next.len_utf8();
                continue;
            }
            if b == q {
                quote = None;
            }
            i += ch.len_utf8();
            continue;
        }
        if b == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'/' {
            i += 2;
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        if b == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'*' {
            i += 2;
            while i + 1 < bytes.len() && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                if bytes[i] == b'\n' {
                    out.push('\n');
                }
                i += 1;
            }
            i = (i + 2).min(bytes.len());
            out.push(' ');
            continue;
        }
        if b == b'"' || b == b'\'' || b == b'`' {
            quote = Some(b);
            out.push(b as char);
            i += 1;
            continue;
        }
        let ch = code[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn is_js_ident_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b == b'$'
}

fn previous_word(slice: &str) -> Option<&str> {
    let trimmed = slice.trim_end();
    if trimmed.is_empty() {
        return None;
    }
    let bytes = trimmed.as_bytes();
    let end = bytes.len();
    let mut start = end;
    while start > 0 && is_js_ident_byte(bytes[start - 1]) {
        start -= 1;
    }
    (start < end).then(|| &trimmed[start..end])
}

/// Inspect exact JS/TS test-file imports across ESM `import` (single- and multi-line),
/// side-effect `import`, CommonJS `require(...)`, and dynamic `import(...)`.
///
/// Explicit test-file framework imports take precedence over repository-level runner
/// configuration so a `node:test` file in a Vitest workspace is never misrouted.
pub fn detect_typescript_test_framework(code: &str) -> Option<DetectedTestFramework> {
    let stripped = strip_js_comments(code);
    let bytes = stripped.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if b == b'`' {
            i += 1;
            while i < bytes.len() {
                if bytes[i] == b'\\' {
                    i = (i + 2).min(bytes.len());
                    continue;
                }
                if bytes[i] == b'`' {
                    i += 1;
                    break;
                }
                i += 1;
            }
            continue;
        }
        if b == b'"' || b == b'\'' {
            let quote = b;
            let start = i;
            i += 1;
            let content_start = i;
            while i < bytes.len() {
                if bytes[i] == b'\\' {
                    i = (i + 2).min(bytes.len());
                    continue;
                }
                if bytes[i] == quote {
                    break;
                }
                i += 1;
            }
            if i >= bytes.len() {
                break;
            }
            let specifier = &stripped[content_start..i];
            i += 1;

            let framework = match specifier {
                "node:test" => Some(DetectedTestFramework::NodeTest),
                "bun:test" => Some(DetectedTestFramework::BunTest),
                "vitest" => Some(DetectedTestFramework::Vitest),
                s if s.starts_with("vitest/") => Some(DetectedTestFramework::Vitest),
                "@jest/globals" => Some(DetectedTestFramework::Jest),
                _ => None,
            };
            let Some(framework) = framework else {
                continue;
            };

            let before = stripped[..start].trim_end();
            let is_import_site = if let Some(before_paren) = before.strip_suffix('(') {
                matches!(previous_word(before_paren), Some("require" | "import"))
            } else {
                matches!(previous_word(before), Some("from" | "import"))
            };
            if is_import_site {
                return Some(framework);
            }
            continue;
        }
        let ch = stripped[i..].chars().next().unwrap();
        i += ch.len_utf8();
    }
    None
}

fn package_json_declares_tool(path: &Path, tool: &str) -> bool {
    let Ok(text) = std::fs::read_to_string(path) else {
        return false;
    };
    let Ok(package) = serde_json::from_str::<serde_json::Value>(&text) else {
        return false;
    };
    let dependency_declares = [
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
            .is_some_and(|dependencies| dependencies.contains_key(tool))
    });
    let script_runs = package
        .get("scripts")
        .and_then(serde_json::Value::as_object)
        .is_some_and(|scripts| {
            scripts.values().any(|script| {
                script
                    .as_str()
                    .is_some_and(|command| command.split_whitespace().any(|word| word == tool))
            })
        });
    dependency_declares || script_runs
}

fn context_test_search_start(context: &ExecutionContext) -> &Path {
    context
        .test_source
        .as_ref()
        .and_then(|source| source.source_file.as_deref())
        .and_then(Path::parent)
        .or(context.test_package_root.as_deref())
        .unwrap_or(context.target_package_root.as_path())
}

pub fn context_declares_vitest(context: &ExecutionContext) -> bool {
    let start = context_test_search_start(context);
    for directory in start.ancestors() {
        if !directory.starts_with(&context.workspace_root) {
            break;
        }
        if VITEST_CONFIG_FILENAMES
            .iter()
            .any(|name| directory.join(name).is_file())
            || package_json_declares_tool(&directory.join("package.json"), "vitest")
        {
            return true;
        }
        if directory == context.workspace_root {
            break;
        }
    }
    false
}

pub fn context_declares_jest(context: &ExecutionContext) -> bool {
    let start = context_test_search_start(context);
    for directory in start.ancestors() {
        if !directory.starts_with(&context.workspace_root) {
            break;
        }
        if JEST_CONFIG_FILENAMES
            .iter()
            .any(|name| directory.join(name).is_file())
            || package_json_declares_tool(&directory.join("package.json"), "jest")
        {
            return true;
        }
        if directory == context.workspace_root {
            break;
        }
    }
    false
}

#[derive(Debug, Default)]
struct PythonTestFileAnalysis {
    imports_pytest: bool,
    defined_test_fns: Vec<String>,
    has_test_class: bool,
    has_unittest_testcase_class: bool,
    has_main_guard: bool,
    has_unittest_main: bool,
    has_top_level_assert: bool,
    calls_defined_test_directly: bool,
}

impl PythonTestFileAnalysis {
    fn is_self_executing(&self) -> bool {
        self.has_main_guard
            || self.has_unittest_main
            || self.has_top_level_assert
            || self.calls_defined_test_directly
    }

    fn is_pure_unittest_structure(&self) -> bool {
        !self.imports_pytest && self.defined_test_fns.is_empty() && self.has_unittest_testcase_class
    }

    fn uses_pytest(&self) -> bool {
        if self.imports_pytest {
            return true;
        }
        if self.is_pure_unittest_structure() {
            return false;
        }
        if self.defined_test_fns.is_empty() && !self.has_test_class {
            return false;
        }
        !self.is_self_executing()
    }

    fn uses_unittest(&self) -> bool {
        self.is_pure_unittest_structure() && !self.is_self_executing()
    }
}

fn python_class_bases_include_testcase(bases_text: &str) -> bool {
    bases_text.split(',').any(|raw_base| {
        let candidate = raw_base.trim();
        if candidate.is_empty() || candidate.contains('=') {
            return false;
        }
        let base_no_generics = candidate.split('[').next().unwrap_or(candidate).trim();
        let last_segment = base_no_generics
            .rsplit('.')
            .next()
            .unwrap_or(base_no_generics)
            .trim();
        !last_segment.is_empty()
            && (last_segment == "TestCase"
                || last_segment == "IsolatedAsyncioTestCase"
                || last_segment.ends_with("TestCase"))
    })
}

fn analyze_python_test_file(code: &str) -> PythonTestFileAnalysis {
    let mut analysis = PythonTestFileAnalysis::default();
    let mut top_level_exprs: Vec<&str> = Vec::new();
    let mut in_triple_quote: Option<&str> = None;
    let lines: Vec<&str> = code.lines().collect();
    let mut idx = 0usize;

    while idx < lines.len() {
        let raw_line = lines[idx];
        idx += 1;

        if let Some(delim) = in_triple_quote {
            if raw_line.contains(delim) {
                in_triple_quote = None;
            }
            continue;
        }

        let trimmed_start = raw_line.trim_start();
        if trimmed_start.is_empty() || trimmed_start.starts_with('#') {
            continue;
        }

        // Track standalone triple-quoted strings (e.g. module/function docstrings).
        for delim in ["\"\"\"", "'''"] {
            if trimmed_start.starts_with(delim) {
                let rest = &trimmed_start[3..];
                if !rest.contains(delim) {
                    in_triple_quote = Some(delim);
                }
                break;
            }
        }
        if in_triple_quote.is_some() {
            continue;
        }

        // Strip trailing inline comment outside quotes for import/keyword inspection.
        let code_line = strip_python_comment(raw_line);
        let trimmed = code_line.trim();
        if trimmed.is_empty() {
            continue;
        }

        if python_line_imports_pytest(trimmed) {
            analysis.imports_pytest = true;
            return analysis;
        }

        let is_top_level = !code_line.starts_with([' ', '\t']);
        if !is_top_level {
            continue;
        }

        if let Some(rest) = trimmed
            .strip_prefix("def ")
            .or_else(|| trimmed.strip_prefix("async def "))
        {
            let name = rest
                .split(['(', ':'])
                .next()
                .map(str::trim)
                .unwrap_or_default();
            if name.starts_with("test_") {
                analysis.defined_test_fns.push(name.to_string());
            }
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix("class ") {
            let name = rest
                .split(['(', ':'])
                .next()
                .map(str::trim)
                .unwrap_or_default();
            if name.starts_with("Test")
                && name
                    .as_bytes()
                    .get(4)
                    .is_none_or(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || *b == b'_')
            {
                analysis.has_test_class = true;
            }
            if let Some(open_idx) = rest.find('(') {
                let mut bases_buf = rest[open_idx + 1..].to_string();
                let mut lookahead = 0usize;
                while !bases_buf.contains(')') && idx + lookahead < lines.len() && lookahead < 8 {
                    let next_code = strip_python_comment(lines[idx + lookahead]).trim();
                    bases_buf.push(' ');
                    bases_buf.push_str(next_code);
                    lookahead += 1;
                }
                let bases_slice = bases_buf.split(')').next().unwrap_or(&bases_buf);
                if python_class_bases_include_testcase(bases_slice) {
                    analysis.has_unittest_testcase_class = true;
                }
            }
            continue;
        }
        if trimmed.starts_with('@')
            || trimmed.starts_with("import ")
            || trimmed.starts_with("from ")
        {
            continue;
        }

        if trimmed.starts_with("if ")
            && trimmed.contains("__name__")
            && (trimmed.contains("\"__main__\"") || trimmed.contains("'__main__'"))
        {
            analysis.has_main_guard = true;
            continue;
        }
        if trimmed.contains("unittest.main(") {
            analysis.has_unittest_main = true;
        }
        if trimmed.starts_with("assert ") || trimmed.starts_with("assert(") {
            analysis.has_top_level_assert = true;
        }
        top_level_exprs.push(trimmed);
    }

    analysis.calls_defined_test_directly = top_level_exprs.iter().any(|line| {
        analysis
            .defined_test_fns
            .iter()
            .any(|name| line.contains(&format!("{name}(")))
    });
    analysis
}

/// Detect whether a Python test file requires pytest execution rather than plain
/// script execution (`python3 <file>`) or `python3 -m unittest`.
///
/// Returns `true` when the file imports `pytest` OR defines top-level `def test_*` /
/// `async def test_*` / plain pytest `class Test*` (not a pure `unittest.TestCase`
/// file) without executing them at module top level (no `if __name__ == "__main__"`,
/// `unittest.main(...)`, top-level `assert`, or top-level invocation of a defined
/// test function).
pub fn python_test_file_uses_pytest(code: &str) -> bool {
    analyze_python_test_file(code).uses_pytest()
}

/// Detect whether a Python test file is a pure `unittest.TestCase` test suite that
/// requires `python3 -m unittest` execution rather than plain script execution
/// (`python3 <file>` would silently execute 0 tests without `unittest.main()`).
pub fn python_test_file_uses_unittest(code: &str) -> bool {
    analyze_python_test_file(code).uses_unittest()
}

fn strip_python_comment(line: &str) -> &str {
    let bytes = line.as_bytes();
    let mut quote: Option<u8> = None;
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if let Some(q) = quote {
            if b == b'\\' {
                i = (i + 2).min(bytes.len());
                continue;
            }
            if b == q {
                quote = None;
            }
        } else if b == b'\'' || b == b'"' {
            quote = Some(b);
        } else if b == b'#' {
            return &line[..i];
        }
        i += 1;
    }
    line
}

fn python_line_imports_pytest(trimmed: &str) -> bool {
    if let Some(rest) = trimmed.strip_prefix("from ") {
        let module = rest.split_whitespace().next().unwrap_or_default();
        return module == "pytest" || module.starts_with("pytest.");
    }
    if let Some(rest) = trimmed.strip_prefix("import ") {
        return rest.split(',').any(|entry| {
            let module = entry.split_whitespace().next().unwrap_or_default();
            module == "pytest" || module.starts_with("pytest.")
        });
    }
    false
}

/// Resolve the authoritative test runner, runtime, and adapter from one shared boundary.
///
/// Invariants:
/// - Python `TestRunner::RepoNative` ALWAYS selects `HarnessRuntime::Pytest` /
///   `TestAdapter::Pytest` (never downgrades to plain Python script execution).
/// - Python `TestRunner::Auto` routes pytest-shaped test files to `HarnessRuntime::Pytest`
///   and keeps plain executable scripts on `HarnessRuntime::Python`.
/// - TypeScript exact test-file imports (`node:test`, `bun:test`, `vitest`, `@jest/globals`)
///   ALWAYS beat repository-level Vitest/Jest/Bun markers.
/// - TypeScript `TestRunner::RepoNative` resolves a concrete instrumented runner when the
///   file or repository declares Bun, Node test, Vitest, or Jest, and fails closed upfront
///   with an actionable `unsupported_reason` when only an uninstrumentable opaque runner exists.
fn context_is_django_runtests_repo(context: &ExecutionContext) -> bool {
    if !context.workspace_root.join("tests/runtests.py").is_file() {
        return false;
    }
    let Some(test_path) = context
        .test_source
        .as_ref()
        .and_then(|source| source.source_file.as_deref())
    else {
        return false;
    };
    if super::django_runtests_label(test_path, &context.workspace_root).is_some() {
        return true;
    }
    if let (Ok(canon_test), Ok(canon_root)) = (
        std::fs::canonicalize(test_path),
        std::fs::canonicalize(&context.workspace_root),
    ) {
        return super::django_runtests_label(&canon_test, &canon_root).is_some();
    }
    false
}

fn context_is_sympy_test_repo(context: &ExecutionContext) -> bool {
    let runner = context.workspace_root.join("bin/test");
    if !runner.is_file() {
        return false;
    }
    let Ok(bytes) = std::fs::read(&runner) else {
        return false;
    };
    let prefix = String::from_utf8_lossy(&bytes[..bytes.len().min(2048)]);
    let has_python_shebang = prefix
        .lines()
        .next()
        .is_some_and(|line| line.starts_with("#!") && line.contains("python"));
    has_python_shebang
        || prefix.contains("sympy.test")
        || prefix.contains("from sympy")
        || prefix.contains("runtests")
}

pub fn resolve_authoritative_runner(
    language: Language,
    requested: TestRunner,
    test_code: &str,
    context: &ExecutionContext,
) -> ResolvedAuthoritativeRunner {
    match language {
        Language::Python => {
            let python_analysis = analyze_python_test_file(test_code);
            let is_django = context_is_django_runtests_repo(context)
                && !python_analysis.imports_pytest
                && !python_analysis.is_self_executing();
            let is_sympy = context_is_sympy_test_repo(context)
                && python_analysis.uses_pytest()
                && !python_analysis.imports_pytest;
            match requested {
                TestRunner::RepoNative => {
                    if is_django {
                        ResolvedAuthoritativeRunner {
                            selected_runner: TestRunner::RepoNative,
                            runtime: HarnessRuntime::DjangoRuntests,
                            adapter: Some(TestAdapter::Unittest),
                            unsupported_reason: None,
                        }
                    } else if is_sympy {
                        ResolvedAuthoritativeRunner {
                            selected_runner: TestRunner::RepoNative,
                            runtime: HarnessRuntime::SympyTest,
                            adapter: Some(TestAdapter::SympyTest),
                            unsupported_reason: None,
                        }
                    } else if python_analysis.is_pure_unittest_structure() {
                        ResolvedAuthoritativeRunner {
                            selected_runner: TestRunner::RepoNative,
                            runtime: HarnessRuntime::Unittest,
                            adapter: Some(TestAdapter::Unittest),
                            unsupported_reason: None,
                        }
                    } else {
                        ResolvedAuthoritativeRunner {
                            selected_runner: TestRunner::RepoNative,
                            runtime: HarnessRuntime::Pytest,
                            adapter: Some(TestAdapter::Pytest),
                            unsupported_reason: None,
                        }
                    }
                }
                TestRunner::Auto => {
                    if is_django {
                        ResolvedAuthoritativeRunner {
                            selected_runner: TestRunner::Auto,
                            runtime: HarnessRuntime::DjangoRuntests,
                            adapter: Some(TestAdapter::Unittest),
                            unsupported_reason: None,
                        }
                    } else if is_sympy {
                        ResolvedAuthoritativeRunner {
                            selected_runner: TestRunner::Auto,
                            runtime: HarnessRuntime::SympyTest,
                            adapter: Some(TestAdapter::SympyTest),
                            unsupported_reason: None,
                        }
                    } else if python_analysis.uses_pytest() {
                        ResolvedAuthoritativeRunner {
                            selected_runner: TestRunner::Auto,
                            runtime: HarnessRuntime::Pytest,
                            adapter: Some(TestAdapter::Pytest),
                            unsupported_reason: None,
                        }
                    } else if python_analysis.uses_unittest() {
                        ResolvedAuthoritativeRunner {
                            selected_runner: TestRunner::Auto,
                            runtime: HarnessRuntime::Unittest,
                            adapter: Some(TestAdapter::Unittest),
                            unsupported_reason: None,
                        }
                    } else {
                        ResolvedAuthoritativeRunner {
                            selected_runner: TestRunner::Auto,
                            runtime: HarnessRuntime::Python,
                            adapter: None,
                            unsupported_reason: None,
                        }
                    }
                }
                TestRunner::Node | TestRunner::Bun => ResolvedAuthoritativeRunner {
                    selected_runner: requested,
                    runtime: HarnessRuntime::Python,
                    adapter: None,
                    unsupported_reason: Some(format!(
                        "test runner '{}' is not supported for Python; use --test-runner auto or repo-native",
                        match requested {
                            TestRunner::Node => "node",
                            TestRunner::Bun => "bun",
                            _ => unreachable!(),
                        }
                    )),
                },
            }
        }
        Language::TypeScript => match requested {
            TestRunner::Node => ResolvedAuthoritativeRunner {
                selected_runner: TestRunner::Node,
                runtime: HarnessRuntime::NodeTest,
                adapter: Some(TestAdapter::NodeTap),
                unsupported_reason: None,
            },
            TestRunner::Bun => ResolvedAuthoritativeRunner {
                selected_runner: TestRunner::Bun,
                runtime: HarnessRuntime::BunTest,
                adapter: Some(TestAdapter::BunJunit),
                unsupported_reason: None,
            },
            TestRunner::Auto => match detect_typescript_test_framework(test_code) {
                Some(DetectedTestFramework::NodeTest) => ResolvedAuthoritativeRunner {
                    selected_runner: TestRunner::Node,
                    runtime: HarnessRuntime::NodeTest,
                    adapter: Some(TestAdapter::NodeTap),
                    unsupported_reason: None,
                },
                Some(DetectedTestFramework::BunTest) => ResolvedAuthoritativeRunner {
                    selected_runner: TestRunner::Bun,
                    runtime: HarnessRuntime::BunTest,
                    adapter: Some(TestAdapter::BunJunit),
                    unsupported_reason: None,
                },
                Some(DetectedTestFramework::Vitest) => ResolvedAuthoritativeRunner {
                    selected_runner: TestRunner::Auto,
                    runtime: HarnessRuntime::Vitest,
                    adapter: Some(TestAdapter::VitestJson),
                    unsupported_reason: None,
                },
                Some(DetectedTestFramework::Jest) => ResolvedAuthoritativeRunner {
                    selected_runner: TestRunner::Auto,
                    runtime: HarnessRuntime::Jest,
                    adapter: Some(TestAdapter::JestJson),
                    unsupported_reason: None,
                },
                Some(DetectedTestFramework::Pytest | DetectedTestFramework::Unittest) | None => {
                    if typescript_code_requires_bun_runtime(test_code) {
                        ResolvedAuthoritativeRunner {
                            selected_runner: TestRunner::Bun,
                            runtime: HarnessRuntime::BunTest,
                            adapter: Some(TestAdapter::BunJunit),
                            unsupported_reason: None,
                        }
                    } else if context_declares_vitest(context) {
                        ResolvedAuthoritativeRunner {
                            selected_runner: TestRunner::Auto,
                            runtime: HarnessRuntime::Vitest,
                            adapter: Some(TestAdapter::VitestJson),
                            unsupported_reason: None,
                        }
                    } else if context_declares_jest(context) {
                        ResolvedAuthoritativeRunner {
                            selected_runner: TestRunner::Auto,
                            runtime: HarnessRuntime::Jest,
                            adapter: Some(TestAdapter::JestJson),
                            unsupported_reason: None,
                        }
                    } else {
                        ResolvedAuthoritativeRunner {
                            selected_runner: TestRunner::Auto,
                            runtime: HarnessRuntime::NodeScript,
                            adapter: Some(TestAdapter::Opaque),
                            unsupported_reason: None,
                        }
                    }
                }
            },
            TestRunner::RepoNative => {
                let source_file = context
                    .test_source
                    .as_ref()
                    .and_then(|source| source.source_file.as_deref())
                    .or(context.target_source.source_file.as_deref())
                    .and_then(Path::to_str);
                let repo_bun =
                    detect_repo_typescript_runner(context.workspace_root.to_str(), source_file)
                        .as_deref()
                        == Some("bun");
                match detect_typescript_test_framework(test_code) {
                    Some(DetectedTestFramework::BunTest) => ResolvedAuthoritativeRunner {
                        selected_runner: TestRunner::RepoNative,
                        runtime: HarnessRuntime::BunTest,
                        adapter: Some(TestAdapter::BunJunit),
                        unsupported_reason: None,
                    },
                    Some(DetectedTestFramework::NodeTest) => ResolvedAuthoritativeRunner {
                        selected_runner: TestRunner::RepoNative,
                        runtime: HarnessRuntime::NodeTest,
                        adapter: Some(TestAdapter::NodeTap),
                        unsupported_reason: None,
                    },
                    Some(DetectedTestFramework::Vitest) => ResolvedAuthoritativeRunner {
                        selected_runner: TestRunner::RepoNative,
                        runtime: HarnessRuntime::Vitest,
                        adapter: Some(TestAdapter::VitestJson),
                        unsupported_reason: None,
                    },
                    Some(DetectedTestFramework::Jest) => ResolvedAuthoritativeRunner {
                        selected_runner: TestRunner::RepoNative,
                        runtime: HarnessRuntime::Jest,
                        adapter: Some(TestAdapter::JestJson),
                        unsupported_reason: None,
                    },
                    Some(DetectedTestFramework::Pytest | DetectedTestFramework::Unittest)
                    | None => {
                        if repo_bun || typescript_code_requires_bun_runtime(test_code) {
                            ResolvedAuthoritativeRunner {
                                selected_runner: TestRunner::RepoNative,
                                runtime: HarnessRuntime::BunTest,
                                adapter: Some(TestAdapter::BunJunit),
                                unsupported_reason: None,
                            }
                        } else if context_declares_vitest(context) {
                            ResolvedAuthoritativeRunner {
                                selected_runner: TestRunner::RepoNative,
                                runtime: HarnessRuntime::Vitest,
                                adapter: Some(TestAdapter::VitestJson),
                                unsupported_reason: None,
                            }
                        } else if context_declares_jest(context) {
                            ResolvedAuthoritativeRunner {
                                selected_runner: TestRunner::RepoNative,
                                runtime: HarnessRuntime::Jest,
                                adapter: Some(TestAdapter::JestJson),
                                unsupported_reason: None,
                            }
                        } else {
                            ResolvedAuthoritativeRunner {
                                selected_runner: TestRunner::RepoNative,
                                runtime: HarnessRuntime::RepoTest,
                                adapter: Some(TestAdapter::Opaque),
                                unsupported_reason: Some(
                                    "repo-native TypeScript runner does not expose a module transform hook for unrecognized scripts; use a recognized repo runner (bun, vitest, jest, or node:test) or pass --test-runner auto, node, or bun"
                                        .into(),
                                ),
                            }
                        }
                    }
                }
            }
        },
    }
}

/// Decode a reporter's line envelope without interpreting its payload.
pub fn test_output_line(line: &str, adapter: Option<TestAdapter>) -> &str {
    let line = line.trim();
    if adapter == Some(TestAdapter::NodeTap) {
        line.strip_prefix("# ").unwrap_or(line)
    } else {
        line
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum StructuredTestFailure {
    Assertion(Option<String>),
    Initialization(String),
    ProcessSpawnDenied,
}

pub(super) fn structured_test_failure(
    output: &str,
    _recognize_missing_vitest_globals: bool,
) -> Option<StructuredTestFailure> {
    const MAX_SCAN_BYTES: usize = 16 * 1024 * 1024;
    const MAX_DOCUMENT_BYTES: usize = 16 * 1024 * 1024;
    const MAX_JSON_DEPTH: usize = 256;
    const MAX_REPORTER_CANDIDATES: usize = 16;

    fn contains_failure(value: &serde_json::Value) -> bool {
        match value {
            serde_json::Value::Array(values) => values.iter().any(contains_failure),
            serde_json::Value::Object(fields) => fields.iter().any(|(key, value)| {
                matches!(
                    (key.as_str(), value),
                    ("status", serde_json::Value::String(status)) if status == "failed"
                ) || matches!(
                    (key.as_str(), value),
                    ("pass", serde_json::Value::Bool(false))
                ) || contains_failure(value)
            }),
            _ => false,
        }
    }

    fn contains_process_spawn_denial(value: &serde_json::Value) -> bool {
        match value {
            serde_json::Value::String(message) => {
                message.contains("court-jester process spawn denied")
            }
            serde_json::Value::Array(values) => values.iter().any(contains_process_spawn_denial),
            serde_json::Value::Object(fields) => fields.values().any(contains_process_spawn_denial),
            _ => false,
        }
    }

    fn extract_failed_assertion_detail(
        fields: &serde_json::Map<String, serde_json::Value>,
    ) -> Option<String> {
        let results = fields.get("testResults")?.as_array()?;
        for result in results {
            let Some(assertions) = result
                .get("assertionResults")
                .and_then(serde_json::Value::as_array)
            else {
                continue;
            };
            for assertion in assertions {
                let failed = assertion.get("status").and_then(serde_json::Value::as_str)
                    == Some("failed")
                    || assertion.get("pass").and_then(serde_json::Value::as_bool) == Some(false);
                if !failed {
                    continue;
                }
                let name = assertion
                    .get("fullName")
                    .or_else(|| assertion.get("title"))
                    .and_then(serde_json::Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                let failure_msg = assertion
                    .get("failureMessages")
                    .and_then(serde_json::Value::as_array)
                    .and_then(|msgs| {
                        msgs.iter().find_map(|m| {
                            m.as_str().and_then(|text| {
                                text.lines().map(str::trim).find(|l| !l.is_empty())
                            })
                        })
                    });
                return match (name, failure_msg) {
                    (Some(name), Some(msg)) => Some(format!("'{name}': {msg}")),
                    (Some(name), None) => Some(format!("'{name}'")),
                    (None, Some(msg)) => Some(msg.to_string()),
                    (None, None) => None,
                };
            }
        }
        None
    }

    fn has_executed_failed_assertion(fields: &serde_json::Map<String, serde_json::Value>) -> bool {
        if fields
            .get("numFailedTests")
            .and_then(serde_json::Value::as_u64)
            .is_some_and(|count| count > 0)
        {
            return true;
        }
        fields
            .get("testResults")
            .and_then(serde_json::Value::as_array)
            .is_some_and(|results| {
                results.iter().any(|result| {
                    result
                        .get("assertionResults")
                        .and_then(serde_json::Value::as_array)
                        .is_some_and(|assertions| {
                            assertions.iter().any(|assertion| {
                                assertion.get("status").and_then(serde_json::Value::as_str)
                                    == Some("failed")
                                    || assertion.get("pass").and_then(serde_json::Value::as_bool)
                                        == Some(false)
                            })
                        })
                })
            })
    }

    fn extract_suite_message(fields: &serde_json::Map<String, serde_json::Value>) -> &str {
        fields
            .get("testResults")
            .and_then(serde_json::Value::as_array)
            .and_then(|results| {
                results.iter().find_map(|result| {
                    result
                        .get("message")
                        .and_then(serde_json::Value::as_str)
                        .map(str::trim)
                        .filter(|message| !message.is_empty())
                })
            })
            .or_else(|| {
                fields
                    .get("message")
                    .and_then(serde_json::Value::as_str)
                    .map(str::trim)
                    .filter(|message| !message.is_empty())
            })
            .unwrap_or("test runner failed before collecting any tests")
    }

    fn reporter_failure(value: &serde_json::Value) -> Option<StructuredTestFailure> {
        let fields = value.as_object()?;
        let has_test_results = fields
            .get("testResults")
            .is_some_and(serde_json::Value::is_array);
        let has_summary = fields
            .get("success")
            .is_some_and(serde_json::Value::is_boolean)
            && [
                "numTotalTests",
                "numPassedTests",
                "numFailedTests",
                "numTotalTestSuites",
                "numPassedTestSuites",
                "numFailedTestSuites",
            ]
            .iter()
            .any(|key| fields.get(*key).is_some_and(serde_json::Value::is_number));
        if !has_test_results && !has_summary {
            return None;
        }
        let reported_failure = fields.get("success").and_then(serde_json::Value::as_bool)
            == Some(false)
            || ["numFailedTests", "numFailedTestSuites"].iter().any(|key| {
                fields
                    .get(*key)
                    .and_then(serde_json::Value::as_u64)
                    .is_some_and(|count| count > 0)
            })
            || contains_failure(value);
        if !reported_failure {
            return None;
        }
        if contains_process_spawn_denial(value) {
            return Some(StructuredTestFailure::ProcessSpawnDenied);
        }

        let zero_total_tests = fields
            .get("numTotalTests")
            .and_then(serde_json::Value::as_u64)
            == Some(0);
        let no_executed_failed_assertion = !has_executed_failed_assertion(fields);
        let suite_level_only_failure = no_executed_failed_assertion
            && (fields
                .get("numFailedTestSuites")
                .and_then(serde_json::Value::as_u64)
                .is_some_and(|count| count > 0)
                || fields
                    .get("testResults")
                    .and_then(serde_json::Value::as_array)
                    .is_some_and(|results| {
                        results.iter().any(|r| {
                            r.get("assertionResults")
                                .and_then(serde_json::Value::as_array)
                                .is_some_and(Vec::is_empty)
                                && r.get("message")
                                    .and_then(serde_json::Value::as_str)
                                    .is_some_and(|m| !m.trim().is_empty())
                        })
                    }));

        if zero_total_tests || suite_level_only_failure {
            return Some(StructuredTestFailure::Initialization(
                extract_suite_message(fields).to_string(),
            ));
        }

        Some(StructuredTestFailure::Assertion(
            extract_failed_assertion_detail(fields),
        ))
    }

    let mut scan_start = output.len().saturating_sub(MAX_SCAN_BYTES);
    while !output.is_char_boundary(scan_start) {
        scan_start += 1;
    }
    let output = &output[scan_start..];
    let bytes = output.as_bytes();
    let mut stack: Vec<(u8, usize, bool)> = Vec::new();
    let mut in_string = false;
    let mut escaped = false;
    let mut string_start = 0;
    let mut reporter_candidates = 0;

    for (index, byte) in bytes.iter().copied().enumerate() {
        if in_string {
            if escaped {
                escaped = false;
            } else if byte == b'\\' {
                escaped = true;
            } else if byte == b'"' {
                in_string = false;
                let token = &bytes[string_start..index];
                if matches!(
                    token,
                    b"testResults" | b"numFailedTests" | b"numFailedTestSuites"
                ) {
                    if let Some(frame) = stack.last_mut() {
                        frame.2 = true;
                    }
                }
            }
            continue;
        }

        match byte {
            b'"' if !stack.is_empty() => {
                in_string = true;
                string_start = index + 1;
            }
            b'{' | b'[' => {
                if stack.len() == MAX_JSON_DEPTH {
                    stack.clear();
                } else {
                    stack.push((byte, index, false));
                }
            }
            b'}' | b']' => {
                let expected = if byte == b'}' { b'{' } else { b'[' };
                let Some(&(opening, start, has_reporter_marker)) = stack.last() else {
                    continue;
                };
                if opening != expected {
                    stack.clear();
                    continue;
                }
                stack.pop();

                let document_len = index + 1 - start;
                if opening != b'{'
                    || !has_reporter_marker
                    || document_len > MAX_DOCUMENT_BYTES
                    || reporter_candidates == MAX_REPORTER_CANDIDATES
                {
                    continue;
                }
                let candidate = &output[start..=index];
                reporter_candidates += 1;
                if let Ok(value) = serde_json::from_str(candidate) {
                    if let Some(failure) = reporter_failure(&value) {
                        return Some(failure);
                    }
                }
            }
            _ => {}
        }
    }

    None
}

fn is_js_module_load_error_code(code: &str) -> bool {
    matches!(
        code,
        "ERR_MODULE_NOT_FOUND"
            | "MODULE_NOT_FOUND"
            | "ERR_UNKNOWN_FILE_EXTENSION"
            | "ERR_UNSUPPORTED_DIR_IMPORT"
            | "ERR_PACKAGE_PATH_NOT_EXPORTED"
            | "ERR_INVALID_PACKAGE_CONFIG"
            | "ERR_REQUIRE_ESM"
            | "ERR_UNSUPPORTED_NODE_MODULES_TYPE_STRIPPING"
            | "ERR_INVALID_TYPESCRIPT_SYNTAX"
            | "ERR_UNSUPPORTED_ESM_URL_SCHEME"
            | "ERR_IMPORT_ATTRIBUTE_MISSING"
            | "ERR_IMPORT_ATTRIBUTE_UNSUPPORTED"
    )
}

fn detect_js_module_load_line(text: &str) -> Option<String> {
    const MARKERS: &[&str] = &[
        "ERR_MODULE_NOT_FOUND",
        "MODULE_NOT_FOUND",
        "ERR_UNKNOWN_FILE_EXTENSION",
        "ERR_UNSUPPORTED_DIR_IMPORT",
        "ERR_PACKAGE_PATH_NOT_EXPORTED",
        "ERR_INVALID_PACKAGE_CONFIG",
        "ERR_REQUIRE_ESM",
        "ERR_UNSUPPORTED_NODE_MODULES_TYPE_STRIPPING",
        "ERR_INVALID_TYPESCRIPT_SYNTAX",
        "ERR_UNSUPPORTED_ESM_URL_SCHEME",
        "Cannot find package ",
        "Cannot find module ",
        "failed to resolve \"extends\"",
        "No test suite found",
        "SyntaxError",
    ];
    text.lines().find_map(|line| {
        let trimmed = line.trim();
        MARKERS
            .iter()
            .any(|marker| trimmed.contains(marker))
            .then(|| bounded_excerpt(trimmed, 240))
    })
}

fn bounded_excerpt(text: &str, max_chars: usize) -> String {
    let collapsed = text
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .take(3)
        .collect::<Vec<_>>()
        .join(" | ");
    if collapsed.chars().count() <= max_chars {
        collapsed
    } else {
        let truncated: String = collapsed.chars().take(max_chars).collect();
        format!("{truncated}...")
    }
}

fn format_command_suffix(command: Option<&str>) -> String {
    match command.map(str::trim).filter(|s| !s.is_empty()) {
        Some(cmd) => format!(" [cmd: {}]", bounded_excerpt(cmd, 180)),
        None => String::new(),
    }
}

#[derive(Debug, Default)]
struct TapNotOkEntry {
    name: String,
    entry_type: Option<String>,
    failure_type: Option<String>,
    exit_code: Option<i32>,
    error: Option<String>,
    code: Option<String>,
    name_field: Option<String>,
    operator: Option<String>,
    expected: Option<String>,
    actual: Option<String>,
    has_stack: bool,
}

#[derive(Debug)]
struct TapParsedOutput {
    has_tap_version: bool,
    passed_tests: usize,
    not_ok_entries: Vec<TapNotOkEntry>,
    child_comments: Vec<String>,
}

fn strip_yaml_quotes(value: &str) -> String {
    let trimmed = value.trim();
    if trimmed.len() >= 2
        && ((trimmed.starts_with('\'') && trimmed.ends_with('\''))
            || (trimmed.starts_with('"') && trimmed.ends_with('"')))
    {
        trimmed[1..trimmed.len() - 1].to_string()
    } else {
        trimmed.to_string()
    }
}

fn is_tap_summary_comment(comment: &str) -> bool {
    const PREFIXES: &[&str] = &[
        "Subtest:",
        "tests ",
        "suites ",
        "pass ",
        "fail ",
        "cancelled ",
        "skipped ",
        "todo ",
        "duration_ms ",
    ];
    PREFIXES.iter().any(|prefix| comment.starts_with(prefix))
}

fn parse_tap_output(stdout: &str, stderr: &str) -> TapParsedOutput {
    let lines: Vec<&str> = stdout.lines().collect();
    let has_tap_version = stdout.contains("TAP version");
    let mut passed_tests = 0usize;
    let mut not_ok_entries = Vec::new();
    let mut child_comments = Vec::new();

    let mut i = 0;
    while i < lines.len() {
        let raw = lines[i];
        let trimmed = raw.trim();

        if let Some(comment) = trimmed.strip_prefix("# ") {
            if let Some(count) = comment
                .strip_prefix("pass ")
                .and_then(|rest| rest.trim().parse::<usize>().ok())
            {
                passed_tests = passed_tests.max(count);
            } else if !is_tap_summary_comment(comment) && !comment.trim().is_empty() {
                child_comments.push(comment.trim().to_string());
            }
            i += 1;
            continue;
        }

        if let Some(rest) = trimmed.strip_prefix("not ok") {
            let name = rest
                .trim()
                .trim_start_matches(|c: char| c.is_ascii_digit())
                .trim()
                .trim_start_matches('-')
                .trim()
                .to_string();
            let mut entry = TapNotOkEntry {
                name,
                ..Default::default()
            };
            let entry_indent = raw.len() - raw.trim_start().len();
            i += 1;

            // Optional YAML diagnostic block (`  ---` ... `  ...`).
            if i < lines.len() {
                let next_raw = lines[i];
                let next_indent = next_raw.len() - next_raw.trim_start().len();
                if next_indent >= entry_indent && next_raw.trim() == "---" {
                    let yaml_indent = next_indent;
                    i += 1;
                    while i < lines.len() {
                        let yraw = lines[i];
                        let ytrimmed = yraw.trim();
                        if ytrimmed == "..." {
                            i += 1;
                            break;
                        }
                        let yindent = yraw.len() - yraw.trim_start().len();
                        if yindent < yaml_indent && !ytrimmed.is_empty() {
                            break;
                        }
                        if let Some((key, raw_val)) = ytrimmed.split_once(':') {
                            let key = key.trim();
                            let val = raw_val.trim();
                            if val == "|-" || val == "|" || val == ">-" || val == ">" {
                                let mut block_lines = Vec::new();
                                i += 1;
                                while i < lines.len() {
                                    let braw = lines[i];
                                    let btrimmed = braw.trim();
                                    let bindent = braw.len() - braw.trim_start().len();
                                    if btrimmed == "..."
                                        || (!btrimmed.is_empty() && bindent <= yindent)
                                    {
                                        break;
                                    }
                                    if !btrimmed.is_empty() {
                                        block_lines.push(btrimmed);
                                    }
                                    i += 1;
                                }
                                let joined = block_lines.join(" | ");
                                match key {
                                    "error" | "message" if entry.error.is_none() => {
                                        entry.error = Some(joined);
                                    }
                                    "stack" => entry.has_stack = true,
                                    _ => {}
                                }
                                continue;
                            } else {
                                let clean = strip_yaml_quotes(val);
                                match key {
                                    "type" => entry.entry_type = Some(clean),
                                    "failureType" => entry.failure_type = Some(clean),
                                    "exitCode" => entry.exit_code = clean.parse::<i32>().ok(),
                                    "error" | "message" => {
                                        if !clean.is_empty() && clean != "~" {
                                            entry.error = Some(clean);
                                        }
                                    }
                                    "code" => {
                                        if !clean.is_empty() && clean != "~" {
                                            entry.code = Some(clean);
                                        }
                                    }
                                    "name" => {
                                        if !clean.is_empty() && clean != "~" {
                                            entry.name_field = Some(clean);
                                        }
                                    }
                                    "operator" => {
                                        if !clean.is_empty() && clean != "~" {
                                            entry.operator = Some(clean);
                                        }
                                    }
                                    "expected" => {
                                        if !clean.is_empty() && clean != "~" {
                                            entry.expected = Some(clean);
                                        }
                                    }
                                    "actual" => {
                                        if !clean.is_empty() && clean != "~" {
                                            entry.actual = Some(clean);
                                        }
                                    }
                                    "stack" => entry.has_stack = !clean.is_empty() && clean != "~",
                                    _ => {}
                                }
                            }
                        }
                        i += 1;
                    }
                }
            }
            not_ok_entries.push(entry);
            continue;
        }
        i += 1;
    }

    // Also include non-empty raw stderr lines if TAP emitted entries outside stdout.
    if not_ok_entries.is_empty() && stderr.contains("not ok") {
        for line in stderr.lines() {
            let trimmed = line.trim();
            if let Some(rest) = trimmed.strip_prefix("not ok") {
                let name = rest
                    .trim()
                    .trim_start_matches(|c: char| c.is_ascii_digit())
                    .trim()
                    .trim_start_matches('-')
                    .trim()
                    .to_string();
                not_ok_entries.push(TapNotOkEntry {
                    name,
                    ..Default::default()
                });
            }
        }
    }

    TapParsedOutput {
        has_tap_version,
        passed_tests,
        not_ok_entries,
        child_comments,
    }
}

fn best_error_line_from_comments(comments: &[String], stderr: &str) -> Option<String> {
    let combined_iter = comments
        .iter()
        .map(String::as_str)
        .chain(stderr.lines().map(str::trim));
    let mut fallback: Option<String> = None;
    for line in combined_iter {
        if line.is_empty()
            || line.starts_with("at ")
            || line.starts_with("Node.js v")
            || line.starts_with('^')
            || line == "{"
            || line == "}"
            || line.starts_with("__COURT_JESTER_")
        {
            continue;
        }
        if line.contains("Error")
            || line.contains("ERR_")
            || line.contains("Cannot find ")
            || line.contains("failed to resolve")
        {
            return Some(bounded_excerpt(line, 240));
        }
        if fallback.is_none() {
            fallback = Some(bounded_excerpt(line, 240));
        }
    }
    fallback
}

fn classify_node_tap_failure(
    process: &ExecutionResult,
    limits: &ExecutionLimits,
    command: Option<&str>,
) -> FailureDiagnostic {
    let parsed = parse_tap_output(&process.stdout, &process.stderr);
    let cmd_suffix = format_command_suffix(command);
    let child_text = format!("{}\n{}", parsed.child_comments.join("\n"), process.stderr);

    // Pick the leaf test failure rather than an enclosing suite summary (`subtestsFailed`).
    let primary = parsed
        .not_ok_entries
        .iter()
        .find(|entry| {
            entry.entry_type.as_deref() != Some("suite")
                && entry.failure_type.as_deref() != Some("subtestsFailed")
        })
        .or_else(|| parsed.not_ok_entries.first());

    if let Some(entry) = primary {
        let is_explicit_assertion = entry.code.as_deref() == Some("ERR_ASSERTION")
            || entry.name_field.as_deref() == Some("AssertionError")
            || entry.operator.is_some()
            || child_text.contains("AssertionError")
            || child_text.contains("ERR_ASSERTION");

        let loader_code_error = entry
            .code
            .as_deref()
            .is_some_and(is_js_module_load_error_code);
        let entry_error_module_load = entry.error.as_deref().and_then(detect_js_module_load_line);
        let child_module_load = detect_js_module_load_line(&child_text);

        if !is_explicit_assertion
            && (loader_code_error
                || entry_error_module_load.is_some()
                || child_module_load.is_some())
        {
            let detail = entry_error_module_load
                .or(child_module_load)
                .or_else(|| entry.error.clone())
                .unwrap_or_else(|| "module loading failed".into());
            let target_label = if entry.name.is_empty() {
                String::new()
            } else {
                format!(" '{}'", entry.name)
            };
            return FailureDiagnostic {
                domain: FailureDomain::Environment,
                kind: FailureKind::ModuleLoad,
                component: DiagnosticComponent::ModuleLoader,
                impact: DiagnosticImpact::Blocking,
                message: format!(
                    "TAP test{target_label} failed during module_load: {detail}{cmd_suffix}"
                ),
                process: process.termination.clone(),
                limits: Some(limits.clone()),
            };
        }

        // File-level child worker crash before any test body executed:
        // Node TAP sets `exitCode`, omits `stack`, and uses placeholder `error: 'test failed'`.
        let has_non_crash_leaf = parsed.not_ok_entries.iter().any(|e| {
            e.entry_type.as_deref() != Some("suite")
                && e.failure_type.as_deref() != Some("subtestsFailed")
                && e.exit_code.is_none()
        });
        let is_file_level_bootstrap_crash = entry.exit_code.is_some()
            && !entry.has_stack
            && !is_explicit_assertion
            && parsed.passed_tests == 0
            && !has_non_crash_leaf;

        if is_file_level_bootstrap_crash {
            let detail = best_error_line_from_comments(&parsed.child_comments, &process.stderr)
                .unwrap_or_else(|| {
                    format!(
                        "test file exited with code {} before executing any test assertions",
                        entry.exit_code.unwrap_or(1)
                    )
                });
            let target_label = if entry.name.is_empty() {
                String::new()
            } else {
                format!(" '{}'", entry.name)
            };
            return FailureDiagnostic {
                domain: FailureDomain::Environment,
                kind: FailureKind::ModuleLoad,
                component: DiagnosticComponent::ModuleLoader,
                impact: DiagnosticImpact::Blocking,
                message: format!(
                    "TAP test{target_label} failed during setup_or_load (exit_code={}): {detail}{cmd_suffix}",
                    entry.exit_code.unwrap_or(1)
                ),
                process: process.termination.clone(),
                limits: Some(limits.clone()),
            };
        }

        // Genuine target test failure (assertion or in-test exception).
        let phase = if is_explicit_assertion {
            "assertion_failure"
        } else {
            "test_execution"
        };
        let test_label = if entry.name.is_empty() {
            String::new()
        } else {
            format!(" '{}'", entry.name)
        };
        let mut details = Vec::new();
        if let Some(error) = entry
            .error
            .as_deref()
            .filter(|e| !e.is_empty() && *e != "test failed")
        {
            details.push(bounded_excerpt(error, 240));
        } else if let Some(comment_err) =
            best_error_line_from_comments(&parsed.child_comments, &process.stderr)
        {
            details.push(comment_err);
        }
        if let Some(operator) = entry.operator.as_deref() {
            let mut op_parts = vec![format!("operator={operator}")];
            if let Some(actual) = entry.actual.as_deref() {
                op_parts.push(format!("actual={actual}"));
            }
            if let Some(expected) = entry.expected.as_deref() {
                op_parts.push(format!("expected={expected}"));
            }
            details.push(format!("({})", op_parts.join(", ")));
        }
        let detail_suffix = if details.is_empty() {
            String::new()
        } else {
            format!(": {}", details.join(" "))
        };
        return FailureDiagnostic {
            domain: FailureDomain::TargetCode,
            kind: FailureKind::AssertionFailure,
            component: DiagnosticComponent::AuthoritativeTestRunner,
            impact: DiagnosticImpact::Gating,
            message: format!(
                "authoritative TAP test{test_label} failed (phase={phase}){detail_suffix}{cmd_suffix}"
            ),
            process: process.termination.clone(),
            limits: Some(limits.clone()),
        };
    }

    // No `not ok` record found: distinguish module-load error from TAP protocol failure.
    if let Some(module_err) =
        detect_js_module_load_line(&format!("{}\n{}", process.stderr, process.stdout))
    {
        return FailureDiagnostic {
            domain: FailureDomain::Environment,
            kind: FailureKind::ModuleLoad,
            component: DiagnosticComponent::ModuleLoader,
            impact: DiagnosticImpact::Blocking,
            message: format!(
                "Node test runner failed during module_load before TAP output: {module_err}{cmd_suffix}"
            ),
            process: process.termination.clone(),
            limits: Some(limits.clone()),
        };
    }

    let excerpt =
        best_error_line_from_comments(&parsed.child_comments, &process.stderr).or_else(|| {
            let s = bounded_excerpt(&process.stdout, 200);
            (!s.is_empty()).then_some(s)
        });
    let detail_suffix = excerpt.map(|text| format!(": {text}")).unwrap_or_default();
    let headline = if !parsed.has_tap_version {
        "Node test runner did not emit valid TAP output"
    } else {
        "Node test runner exited nonzero without a failing TAP test record"
    };
    FailureDiagnostic {
        domain: FailureDomain::VerifierHarness,
        kind: FailureKind::HarnessProtocol,
        component: DiagnosticComponent::AuthoritativeTestRunner,
        impact: DiagnosticImpact::Blocking,
        message: format!("{headline}{detail_suffix}{cmd_suffix}"),
        process: process.termination.clone(),
        limits: Some(limits.clone()),
    }
}

fn classify_bun_failure(
    process: &ExecutionResult,
    limits: &ExecutionLimits,
    command: Option<&str>,
) -> FailureDiagnostic {
    let cmd_suffix = format_command_suffix(command);
    let combined = format!("{}\n{}", process.stdout, process.stderr);
    let failing_line = combined
        .lines()
        .map(str::trim)
        .find(|line| line.starts_with("(fail)") || line.starts_with("(error)"));
    let reported_fail_count = combined.lines().any(|line| {
        let line = line.trim();
        [" fail", " error"].iter().any(|suffix| {
            line.strip_suffix(suffix)
                .and_then(|count| count.trim().parse::<usize>().ok())
                .is_some_and(|count| count > 0)
        })
    });
    let zero_ran = combined.contains("0 pass") && combined.contains("0 fail");

    if failing_line.is_none() && (!reported_fail_count || zero_ran) {
        if let Some(module_err) = detect_js_module_load_line(&combined) {
            return FailureDiagnostic {
                domain: FailureDomain::Environment,
                kind: FailureKind::ModuleLoad,
                component: DiagnosticComponent::ModuleLoader,
                impact: DiagnosticImpact::Blocking,
                message: format!(
                    "Bun test runner failed during module_load: {module_err}{cmd_suffix}"
                ),
                process: process.termination.clone(),
                limits: Some(limits.clone()),
            };
        }
    }

    if failing_line.is_some() || reported_fail_count {
        let detail = failing_line
            .map(|line| format!(": {}", bounded_excerpt(line, 240)))
            .unwrap_or_default();
        FailureDiagnostic {
            domain: FailureDomain::TargetCode,
            kind: FailureKind::AssertionFailure,
            component: DiagnosticComponent::AuthoritativeTestRunner,
            impact: DiagnosticImpact::Gating,
            message: format!("authoritative Bun test failed{detail}{cmd_suffix}"),
            process: process.termination.clone(),
            limits: Some(limits.clone()),
        }
    } else {
        let excerpt = bounded_excerpt(&process.stderr, 200);
        let detail = if excerpt.is_empty() {
            String::new()
        } else {
            format!(": {excerpt}")
        };
        FailureDiagnostic {
            domain: FailureDomain::VerifierHarness,
            kind: FailureKind::HarnessProtocol,
            component: DiagnosticComponent::AuthoritativeTestRunner,
            impact: DiagnosticImpact::Blocking,
            message: format!(
                "Bun test runner did not emit a recognized failure result{detail}{cmd_suffix}"
            ),
            process: process.termination.clone(),
            limits: Some(limits.clone()),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PytestSection {
    Preamble,
    Errors,
    Failures,
    ShortSummary,
    Other,
}

fn pytest_section_banner(trimmed: &str) -> Option<PytestSection> {
    if !(trimmed.starts_with("===") && trimmed.ends_with("===")) {
        return None;
    }
    let inner = trimmed.trim_matches('=').trim();
    if inner.eq_ignore_ascii_case("ERRORS") {
        Some(PytestSection::Errors)
    } else if inner.eq_ignore_ascii_case("FAILURES") {
        Some(PytestSection::Failures)
    } else if inner.eq_ignore_ascii_case("short test summary info") {
        Some(PytestSection::ShortSummary)
    } else if inner.eq_ignore_ascii_case("test session starts")
        || inner.eq_ignore_ascii_case("warnings summary")
        || inner.starts_with("PASSES")
    {
        Some(PytestSection::Other)
    } else {
        None
    }
}

fn is_pytest_missing_fixture_line(trimmed: &str) -> bool {
    (trimmed.contains("fixture '") || trimmed.contains("fixture \""))
        && trimmed.contains(" not found")
}

fn is_pytest_setup_error_line(trimmed: &str) -> bool {
    trimmed.contains("ERROR at setup of ")
        || (trimmed.starts_with("ERROR ") && trimmed.contains("::"))
}

fn is_pytest_conftest_import_error(trimmed: &str) -> bool {
    trimmed.contains("ImportError while loading conftest")
}

fn is_pytest_plugin_error(trimmed: &str) -> bool {
    trimmed.contains("PluginValidationError")
}

fn pytest_summary_has_failed_count(trimmed: &str) -> bool {
    if !(trimmed.contains(" failed") && (trimmed.starts_with("===") || trimmed.contains(" in "))) {
        return false;
    }
    let tokens: Vec<&str> = trimmed.trim_matches('=').split_whitespace().collect();
    tokens.windows(2).any(|pair| {
        let word = pair[1].trim_end_matches([',', '.']);
        word == "failed" && pair[0].parse::<usize>().is_ok_and(|count| count > 0)
    })
}

fn strip_pytest_e_prefix(trimmed: &str) -> Option<&str> {
    trimmed
        .strip_prefix("E   ")
        .map(str::trim_start)
        .filter(|rest| !rest.is_empty())
}

fn normalize_pytest_excerpt_line(line: &str) -> &str {
    let trimmed = line.trim();
    if trimmed.starts_with("___") && trimmed.ends_with("___") {
        trimmed.trim_matches('_').trim()
    } else {
        trimmed
    }
}

#[derive(Debug, Default)]
struct PytestOutputAnalysis<'a> {
    has_failed_item: bool,
    has_test_body_assertion: bool,
    has_conftest_import_error: bool,
    has_plugin_error: bool,
    has_missing_fixture: bool,
    has_setup_error: bool,
    has_collection_error: bool,
    has_import_or_syntax_error: bool,
    failed_item_lines: Vec<&'a str>,
    test_body_assertion_lines: Vec<&'a str>,
    test_body_error_lines: Vec<&'a str>,
    env_primary_lines: Vec<&'a str>,
    env_secondary_lines: Vec<&'a str>,
}

impl PytestOutputAnalysis<'_> {
    fn has_failed_test(&self) -> bool {
        self.has_failed_item || self.has_test_body_assertion
    }
}

fn is_pytest_session_start_banner(trimmed: &str) -> bool {
    trimmed.ends_with("===")
        && trimmed.find("===").is_some_and(|start| {
            trimmed[start..]
                .trim_matches('=')
                .trim()
                .eq_ignore_ascii_case("test session starts")
        })
}

fn is_pytest_session_end_banner(trimmed: &str) -> bool {
    if !(trimmed.starts_with("===") && trimmed.ends_with("===")) {
        return false;
    }
    let inner = trimmed.trim_matches('=').trim();
    if inner.is_empty() {
        return false;
    }
    let lower = inner.to_ascii_lowercase();
    let has_outcome_word = [
        " passed",
        " failed",
        " error",
        " errors",
        " skipped",
        " xfailed",
        " xpassed",
        " deselected",
        "no tests ran",
    ]
    .iter()
    .any(|word| lower.contains(word));
    has_outcome_word
        && lower.contains(" in ")
        && lower
            .split_whitespace()
            .last()
            .is_some_and(|tok| tok.ends_with('s') || tok.ends_with(')'))
}

fn analyze_pytest_output(combined: &str) -> PytestOutputAnalysis<'_> {
    let mut analysis = PytestOutputAnalysis::default();
    let mut section = PytestSection::Preamble;
    let mut in_error_block = false;
    let mut saw_outer_session_start = false;
    let mut nested_session_depth = 0usize;

    for trimmed in combined.lines().map(str::trim) {
        if trimmed.is_empty() {
            continue;
        }
        if is_pytest_session_start_banner(trimmed) {
            if !saw_outer_session_start {
                saw_outer_session_start = true;
                section = PytestSection::Other;
                in_error_block = false;
            } else {
                nested_session_depth += 1;
            }
            continue;
        }
        if nested_session_depth > 0 {
            if is_pytest_session_end_banner(trimmed) {
                nested_session_depth -= 1;
            }
            continue;
        }
        if let Some(next_section) = pytest_section_banner(trimmed) {
            section = next_section;
            in_error_block = section == PytestSection::Errors;
            continue;
        }
        if is_pytest_conftest_import_error(trimmed) {
            analysis.has_conftest_import_error = true;
            in_error_block = true;
            analysis.env_primary_lines.push(trimmed);
            continue;
        }
        if is_pytest_plugin_error(trimmed) {
            analysis.has_plugin_error = true;
            in_error_block = true;
            analysis.env_primary_lines.push(trimmed);
            continue;
        }
        if is_pytest_missing_fixture_line(trimmed) {
            analysis.has_missing_fixture = true;
            analysis.env_primary_lines.push(trimmed);
            continue;
        }
        if trimmed.contains("ERROR collecting ") {
            analysis.has_collection_error = true;
            in_error_block = true;
            analysis
                .env_secondary_lines
                .push(normalize_pytest_excerpt_line(trimmed));
            continue;
        }
        if is_pytest_setup_error_line(trimmed) {
            analysis.has_setup_error = true;
            if trimmed.contains("ERROR at setup of ") {
                in_error_block = true;
            }
            analysis
                .env_secondary_lines
                .push(normalize_pytest_excerpt_line(trimmed));
            continue;
        }
        if trimmed.starts_with("FAILED ") {
            analysis.has_failed_item = true;
            in_error_block = false;
            analysis.failed_item_lines.push(trimmed);
            continue;
        }
        if pytest_summary_has_failed_count(trimmed) {
            analysis.has_failed_item = true;
            continue;
        }
        if trimmed.contains("ModuleNotFoundError:")
            || trimmed.contains("ImportError:")
            || trimmed.contains("SyntaxError:")
        {
            analysis.has_import_or_syntax_error = true;
            if section == PytestSection::Failures {
                analysis.test_body_error_lines.push(trimmed);
            } else {
                analysis.env_primary_lines.push(trimmed);
            }
            continue;
        }
        if trimmed.contains("AssertionError") {
            if section == PytestSection::Errors || in_error_block {
                analysis.env_secondary_lines.push(trimmed);
            } else {
                analysis.has_test_body_assertion = true;
                analysis.test_body_assertion_lines.push(trimmed);
            }
            continue;
        }
        if trimmed.starts_with("ERROR ") || trimmed.starts_with("ERROR:") {
            analysis.env_secondary_lines.push(trimmed);
            continue;
        }
        if strip_pytest_e_prefix(trimmed).is_some() {
            if section == PytestSection::Errors || in_error_block {
                analysis.env_secondary_lines.push(trimmed);
            } else {
                analysis.test_body_error_lines.push(trimmed);
            }
        }
    }

    analysis
}

fn pytest_collected_zero_tests(combined: &str) -> bool {
    let lower = combined.to_ascii_lowercase();
    (lower.contains("no tests ran") || lower.contains("collected 0 items"))
        && !lower.contains(" passed")
        && !lower.contains(" failed")
        && !lower.contains(" error")
        && !lower.contains("importerror while loading conftest")
        && !lower.contains("pluginvalidationerror")
}

fn push_unique_pytest_excerpt<'a>(parts: &mut Vec<&'a str>, candidate: &'a str) {
    let candidate = normalize_pytest_excerpt_line(candidate);
    if candidate.is_empty() {
        return;
    }
    let normalized_body = strip_pytest_e_prefix(candidate).unwrap_or(candidate);
    let already_represented = parts.iter().any(|existing| {
        *existing == candidate
            || existing.contains(candidate)
            || (existing.starts_with("FAILED ") && existing.contains(normalized_body))
    });
    if !already_represented {
        parts.push(candidate);
    }
}

#[cfg(test)]
pub(super) fn extract_pytest_failure_excerpt(combined: &str) -> Option<String> {
    let analysis = analyze_pytest_output(combined);
    extract_pytest_failure_excerpt_from_analysis(&analysis, combined)
}

fn extract_pytest_failure_excerpt_from_analysis(
    analysis: &PytestOutputAnalysis<'_>,
    combined: &str,
) -> Option<String> {
    let mut parts: Vec<&str> = Vec::new();
    if analysis.has_failed_test() {
        // Prioritize real test failures (`FAILED ` items and test-body assertions/errors)
        // and never backfill the excerpt with fixture/setup `ERROR` noise once a real
        // test failure line has been captured.
        'target_failures: for source in [
            &analysis.failed_item_lines,
            &analysis.test_body_assertion_lines,
            &analysis.test_body_error_lines,
        ] {
            for line in source {
                push_unique_pytest_excerpt(&mut parts, line);
                if parts.len() == 2 {
                    break 'target_failures;
                }
            }
        }
    }
    if parts.is_empty() {
        'env_failures: for source in [
            &analysis.env_primary_lines,
            &analysis.env_secondary_lines,
            &analysis.failed_item_lines,
            &analysis.test_body_assertion_lines,
            &analysis.test_body_error_lines,
        ] {
            for line in source {
                push_unique_pytest_excerpt(&mut parts, line);
                if parts.len() == 2 {
                    break 'env_failures;
                }
            }
        }
    }

    if parts.is_empty() {
        let fallback = bounded_excerpt(combined, 220);
        (!fallback.is_empty()).then_some(fallback)
    } else {
        Some(bounded_excerpt(&parts.join(" | "), 240))
    }
}

fn classify_pytest_result(
    process: &ExecutionResult,
    limits: &ExecutionLimits,
    command: Option<&str>,
) -> Option<FailureDiagnostic> {
    let cmd_suffix = format_command_suffix(command);
    let combined = format!("{}\n{}", process.stdout, process.stderr);

    if process.exit_code == Some(0) {
        if pytest_collected_zero_tests(&combined) {
            return Some(FailureDiagnostic {
                domain: FailureDomain::Environment,
                kind: FailureKind::HarnessProtocol,
                component: DiagnosticComponent::AuthoritativeTestRunner,
                impact: DiagnosticImpact::Blocking,
                message: format!(
                    "pytest collected 0 tests; no authoritative tests executed{cmd_suffix}"
                ),
                process: process.termination.clone(),
                limits: Some(limits.clone()),
            });
        }
        return None;
    }

    if combined.contains("No module named pytest") || combined.contains("No module named 'pytest'")
    {
        return Some(FailureDiagnostic {
            domain: FailureDomain::Environment,
            kind: FailureKind::ToolUnavailable,
            component: DiagnosticComponent::AuthoritativeTestRunner,
            impact: DiagnosticImpact::Blocking,
            message: format!(
                "pytest is unavailable in the selected Python environment; install pytest or select an environment that provides it{cmd_suffix}"
            ),
            process: process.termination.clone(),
            limits: Some(limits.clone()),
        });
    }

    if process.exit_code == Some(5) || pytest_collected_zero_tests(&combined) {
        return Some(FailureDiagnostic {
            domain: FailureDomain::Environment,
            kind: FailureKind::HarnessProtocol,
            component: DiagnosticComponent::AuthoritativeTestRunner,
            impact: DiagnosticImpact::Blocking,
            message: format!(
                "pytest collected 0 tests (exit_code={:?}); no authoritative tests executed{cmd_suffix}",
                process.exit_code
            ),
            process: process.termination.clone(),
            limits: Some(limits.clone()),
        });
    }

    let analysis = analyze_pytest_output(&combined);
    let has_failed_test = analysis.has_failed_test();

    if analysis.has_conftest_import_error && !has_failed_test {
        let excerpt = extract_pytest_failure_excerpt_from_analysis(&analysis, &combined)
            .unwrap_or_else(|| "pytest failed while loading conftest.py".into());
        return Some(FailureDiagnostic {
            domain: FailureDomain::Environment,
            kind: FailureKind::ModuleLoad,
            component: DiagnosticComponent::ModuleLoader,
            impact: DiagnosticImpact::Blocking,
            message: format!("pytest failed while loading conftest: {excerpt}{cmd_suffix}"),
            process: process.termination.clone(),
            limits: Some(limits.clone()),
        });
    }

    if analysis.has_plugin_error && !has_failed_test {
        let excerpt = extract_pytest_failure_excerpt_from_analysis(&analysis, &combined)
            .unwrap_or_else(|| "pytest plugin validation failed".into());
        return Some(FailureDiagnostic {
            domain: FailureDomain::Environment,
            kind: FailureKind::InvalidConfiguration,
            component: DiagnosticComponent::AuthoritativeTestRunner,
            impact: DiagnosticImpact::Blocking,
            message: format!("pytest plugin configuration error: {excerpt}{cmd_suffix}"),
            process: process.termination.clone(),
            limits: Some(limits.clone()),
        });
    }

    if (analysis.has_missing_fixture || analysis.has_setup_error) && !has_failed_test {
        let excerpt = extract_pytest_failure_excerpt_from_analysis(&analysis, &combined)
            .unwrap_or_else(|| "pytest test fixture setup failed before test execution".into());
        let headline = if analysis.has_missing_fixture {
            "pytest missing fixture/plugin setup error"
        } else {
            "pytest fixture setup error before test execution"
        };
        return Some(FailureDiagnostic {
            domain: FailureDomain::Environment,
            kind: FailureKind::InvalidConfiguration,
            component: DiagnosticComponent::AuthoritativeTestRunner,
            impact: DiagnosticImpact::Blocking,
            message: format!("{headline}: {excerpt}{cmd_suffix}"),
            process: process.termination.clone(),
            limits: Some(limits.clone()),
        });
    }

    let has_collection_error = process.exit_code == Some(2)
        || analysis.has_collection_error
        || (!has_failed_test && analysis.has_import_or_syntax_error);

    if has_collection_error && !has_failed_test {
        let excerpt = extract_pytest_failure_excerpt_from_analysis(&analysis, &combined)
            .unwrap_or_else(|| "pytest collection or import failed".into());
        return Some(FailureDiagnostic {
            domain: FailureDomain::Environment,
            kind: FailureKind::ModuleLoad,
            component: DiagnosticComponent::ModuleLoader,
            impact: DiagnosticImpact::Blocking,
            message: format!("pytest failed during collection: {excerpt}{cmd_suffix}"),
            process: process.termination.clone(),
            limits: Some(limits.clone()),
        });
    }

    if process.exit_code == Some(4) {
        let excerpt = extract_pytest_failure_excerpt_from_analysis(&analysis, &combined)
            .unwrap_or_else(|| "invalid pytest configuration or invocation".into());
        return Some(FailureDiagnostic {
            domain: FailureDomain::Environment,
            kind: FailureKind::InvalidConfiguration,
            component: DiagnosticComponent::AuthoritativeTestRunner,
            impact: DiagnosticImpact::Blocking,
            message: format!("pytest configuration error: {excerpt}{cmd_suffix}"),
            process: process.termination.clone(),
            limits: Some(limits.clone()),
        });
    }

    if process.exit_code == Some(3) {
        let excerpt = extract_pytest_failure_excerpt_from_analysis(&analysis, &combined)
            .unwrap_or_else(|| "pytest internal error".into());
        return Some(FailureDiagnostic {
            domain: FailureDomain::VerifierHarness,
            kind: FailureKind::ToolFailure,
            component: DiagnosticComponent::AuthoritativeTestRunner,
            impact: DiagnosticImpact::Blocking,
            message: format!("pytest internal error: {excerpt}{cmd_suffix}"),
            process: process.termination.clone(),
            limits: Some(limits.clone()),
        });
    }

    if process.exit_code == Some(1) && has_failed_test {
        let detail = extract_pytest_failure_excerpt_from_analysis(&analysis, &combined)
            .map(|text| format!(": {text}"))
            .unwrap_or_default();
        return Some(FailureDiagnostic {
            domain: FailureDomain::TargetCode,
            kind: FailureKind::AssertionFailure,
            component: DiagnosticComponent::AuthoritativeTestRunner,
            impact: DiagnosticImpact::Gating,
            message: format!("authoritative pytest test failed{detail}{cmd_suffix}"),
            process: process.termination.clone(),
            limits: Some(limits.clone()),
        });
    }

    let detail = extract_pytest_failure_excerpt_from_analysis(&analysis, &combined)
        .map(|text| format!(": {text}"))
        .unwrap_or_default();
    Some(FailureDiagnostic {
        domain: FailureDomain::VerifierHarness,
        kind: FailureKind::HarnessProtocol,
        component: DiagnosticComponent::AuthoritativeTestRunner,
        impact: DiagnosticImpact::Blocking,
        message: format!(
            "pytest exited {:?} without a recognized test result{detail}{cmd_suffix}",
            process.exit_code
        ),
        process: process.termination.clone(),
        limits: Some(limits.clone()),
    })
}

fn unittest_ran_zero_tests(combined: &str) -> bool {
    let lower = combined.to_ascii_lowercase();
    (lower.contains("ran 0 tests") || lower.contains("no tests ran"))
        && !lower.contains("failed (")
        && !lower.contains("unittest.loader._failedtest")
}

fn is_python_exception_summary_line(trimmed: &str) -> bool {
    if trimmed.starts_with("File ")
        || trimmed.starts_with("Traceback")
        || trimmed.starts_with("ERROR")
        || trimmed.starts_with("FAIL")
    {
        return false;
    }
    let head = trimmed.split(':').next().unwrap_or(trimmed).trim();
    if head.is_empty() || head.contains(char::is_whitespace) {
        return false;
    }
    let valid_dotted = head.split('.').all(|segment| {
        !segment.is_empty()
            && segment
                .chars()
                .all(|ch| ch.is_ascii_alphanumeric() || ch == '_')
            && segment
                .chars()
                .next()
                .is_some_and(|ch| ch == '_' || ch.is_ascii_alphabetic())
    });
    if !valid_dotted {
        return false;
    }
    let last = head.rsplit('.').next().unwrap_or(head);
    last.ends_with("Error")
        || last.ends_with("Exception")
        || last.ends_with("Warning")
        || last == "SystemExit"
}

fn select_primary_python_exception<'a>(exception_lines: &[&'a str]) -> Option<&'a str> {
    exception_lines
        .iter()
        .copied()
        .find(|line| {
            let head = line.split(':').next().unwrap_or(line).trim();
            let last = head.rsplit('.').next().unwrap_or(head);
            !last.ends_with("Warning")
        })
        .or_else(|| exception_lines.first().copied())
}

fn classify_unittest_result(
    process: &ExecutionResult,
    limits: &ExecutionLimits,
    command: Option<&str>,
) -> Option<FailureDiagnostic> {
    let cmd_suffix = format_command_suffix(command);
    let combined = format!("{}\n{}", process.stdout, process.stderr);

    if process.exit_code == Some(0) {
        if unittest_ran_zero_tests(&combined) {
            return Some(FailureDiagnostic {
                domain: FailureDomain::Environment,
                kind: FailureKind::HarnessProtocol,
                component: DiagnosticComponent::AuthoritativeTestRunner,
                impact: DiagnosticImpact::Blocking,
                message: format!(
                    "unittest collected 0 tests; no authoritative tests executed{cmd_suffix}"
                ),
                process: process.termination.clone(),
                limits: Some(limits.clone()),
            });
        }
        return None;
    }

    if process.exit_code == Some(5) || unittest_ran_zero_tests(&combined) {
        return Some(FailureDiagnostic {
            domain: FailureDomain::Environment,
            kind: FailureKind::HarnessProtocol,
            component: DiagnosticComponent::AuthoritativeTestRunner,
            impact: DiagnosticImpact::Blocking,
            message: format!(
                "unittest collected 0 tests (exit_code={:?}); no authoritative tests executed{cmd_suffix}",
                process.exit_code
            ),
            process: process.termination.clone(),
            limits: Some(limits.clone()),
        });
    }

    let mut real_failure_headers: Vec<&str> = Vec::new();
    let mut loader_error_lines: Vec<&str> = Vec::new();
    let mut exception_lines: Vec<&str> = Vec::new();
    let mut has_loader_error = false;
    let mut has_import_or_syntax_error = false;
    let mut has_loader_traceback = false;
    let mut saw_ran_tests = false;
    let mut saw_failed_summary = false;

    for raw_line in combined.lines() {
        let trimmed = raw_line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if trimmed.starts_with("Ran ") && trimmed.contains(" test") {
            saw_ran_tests = true;
            continue;
        }
        if trimmed.starts_with("FAILED (") {
            saw_failed_summary = true;
            continue;
        }
        if trimmed.starts_with("FAIL: ") {
            real_failure_headers.push(trimmed);
            continue;
        }
        if trimmed.starts_with("ERROR: ") {
            if trimmed.contains("unittest.loader._FailedTest") {
                has_loader_error = true;
                loader_error_lines.push(trimmed);
            } else {
                real_failure_headers.push(trimmed);
            }
            continue;
        }
        if trimmed.contains("unittest.loader._FailedTest")
            || trimmed.starts_with("ImportError: Failed to import test module:")
        {
            has_loader_error = true;
            loader_error_lines.push(trimmed);
            continue;
        }
        if trimmed.contains("unittest/loader.py")
            || trimmed.contains("unittest\\loader.py")
            || trimmed.contains("unittest/main.py")
            || trimmed.contains("unittest\\main.py")
        {
            has_loader_traceback = true;
            continue;
        }
        if trimmed.starts_with("ModuleNotFoundError:")
            || trimmed.starts_with("ImportError:")
            || trimmed.starts_with("SyntaxError:")
            || trimmed.starts_with("IndentationError:")
            || trimmed.starts_with("TabError:")
        {
            has_import_or_syntax_error = true;
            loader_error_lines.push(trimmed);
            exception_lines.push(trimmed);
            continue;
        }
        if is_python_exception_summary_line(trimmed) {
            exception_lines.push(trimmed);
        }
    }

    let has_real_test_failure = !real_failure_headers.is_empty();
    if (has_loader_error || has_import_or_syntax_error || has_loader_traceback)
        && !has_real_test_failure
    {
        let mut parts: Vec<&str> = Vec::new();
        for line in loader_error_lines.iter().chain(exception_lines.iter()) {
            if !parts.contains(line) {
                parts.push(line);
                if parts.len() == 2 {
                    break;
                }
            }
        }
        let excerpt = if parts.is_empty() {
            bounded_excerpt(&combined, 220)
        } else {
            bounded_excerpt(&parts.join(" | "), 240)
        };
        let detail = if excerpt.is_empty() {
            "unittest failed to import or load test module".to_string()
        } else {
            excerpt
        };
        return Some(FailureDiagnostic {
            domain: FailureDomain::Environment,
            kind: FailureKind::ModuleLoad,
            component: DiagnosticComponent::ModuleLoader,
            impact: DiagnosticImpact::Blocking,
            message: format!("unittest failed during test loading: {detail}{cmd_suffix}"),
            process: process.termination.clone(),
            limits: Some(limits.clone()),
        });
    }

    if has_real_test_failure || (saw_ran_tests && saw_failed_summary && !has_loader_error) {
        let mut parts: Vec<&str> = Vec::new();
        if let Some(header) = real_failure_headers.first() {
            parts.push(header);
        }
        if let Some(exc) = select_primary_python_exception(&exception_lines) {
            if !parts.contains(&exc) {
                parts.push(exc);
            }
        }
        let detail = if parts.is_empty() {
            let fallback = bounded_excerpt(&combined, 220);
            if fallback.is_empty() {
                String::new()
            } else {
                format!(": {fallback}")
            }
        } else {
            format!(": {}", bounded_excerpt(&parts.join(" | "), 240))
        };
        return Some(FailureDiagnostic {
            domain: FailureDomain::TargetCode,
            kind: FailureKind::AssertionFailure,
            component: DiagnosticComponent::AuthoritativeTestRunner,
            impact: DiagnosticImpact::Gating,
            message: format!("authoritative unittest test failed{detail}{cmd_suffix}"),
            process: process.termination.clone(),
            limits: Some(limits.clone()),
        });
    }

    let detail = {
        let fallback = bounded_excerpt(&combined, 220);
        if fallback.is_empty() {
            String::new()
        } else {
            format!(": {fallback}")
        }
    };
    Some(FailureDiagnostic {
        domain: FailureDomain::VerifierHarness,
        kind: FailureKind::HarnessProtocol,
        component: DiagnosticComponent::AuthoritativeTestRunner,
        impact: DiagnosticImpact::Blocking,
        message: format!(
            "unittest exited {:?} without a recognized test result{detail}{cmd_suffix}",
            process.exit_code
        ),
        process: process.termination.clone(),
        limits: Some(limits.clone()),
    })
}

fn sympy_test_ran_zero_tests(combined: &str) -> bool {
    let lower = combined.to_ascii_lowercase();
    (lower.contains("tests finished: 0 passed") || lower.contains("no tests ran"))
        && !lower.contains(" failed")
        && !lower.contains(" exception")
}

fn sympy_summary_reports_failure(trimmed: &str) -> bool {
    let lower = trimmed.to_ascii_lowercase();
    if !lower.contains("tests finished:") {
        return false;
    }
    let tokens: Vec<&str> = lower.trim_matches('=').split_whitespace().collect();
    tokens.windows(2).any(|pair| {
        let word = pair[1].trim_end_matches([',', '.']);
        matches!(word, "failed" | "exception" | "exceptions")
            && pair[0].parse::<usize>().is_ok_and(|count| count > 0)
    })
}

fn classify_sympy_test_result(
    process: &ExecutionResult,
    limits: &ExecutionLimits,
    command: Option<&str>,
) -> Option<FailureDiagnostic> {
    let cmd_suffix = format_command_suffix(command);
    let combined = format!("{}\n{}", process.stdout, process.stderr);

    if process.exit_code == Some(0) {
        if sympy_test_ran_zero_tests(&combined) {
            return Some(FailureDiagnostic {
                domain: FailureDomain::Environment,
                kind: FailureKind::HarnessProtocol,
                component: DiagnosticComponent::AuthoritativeTestRunner,
                impact: DiagnosticImpact::Blocking,
                message: format!(
                    "sympy bin/test collected 0 tests; no authoritative tests executed{cmd_suffix}"
                ),
                process: process.termination.clone(),
                limits: Some(limits.clone()),
            });
        }
        return None;
    }

    if sympy_test_ran_zero_tests(&combined) {
        return Some(FailureDiagnostic {
            domain: FailureDomain::Environment,
            kind: FailureKind::HarnessProtocol,
            component: DiagnosticComponent::AuthoritativeTestRunner,
            impact: DiagnosticImpact::Blocking,
            message: format!(
                "sympy bin/test collected 0 tests (exit_code={:?}); no authoritative tests executed{cmd_suffix}",
                process.exit_code
            ),
            process: process.termination.clone(),
            limits: Some(limits.clone()),
        });
    }

    let mut failure_headers: Vec<&str> = Vec::new();
    let mut exception_lines: Vec<&str> = Vec::new();
    let mut import_or_syntax_lines: Vec<&str> = Vec::new();
    let mut saw_failed_summary = false;

    for raw_line in combined.lines() {
        let trimmed = raw_line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if sympy_summary_reports_failure(trimmed) || trimmed == "DO *NOT* COMMIT!" {
            saw_failed_summary = true;
            continue;
        }
        if trimmed.starts_with("___") && trimmed.ends_with("___") {
            let inner = trimmed.trim_matches('_').trim();
            if inner.contains(':') && !inner.is_empty() {
                failure_headers.push(inner);
            }
            continue;
        }
        if trimmed.starts_with("ModuleNotFoundError:")
            || trimmed.starts_with("ImportError:")
            || trimmed.starts_with("SyntaxError:")
            || trimmed.starts_with("IndentationError:")
            || trimmed.starts_with("TabError:")
        {
            import_or_syntax_lines.push(trimmed);
            exception_lines.push(trimmed);
            continue;
        }
        if is_python_exception_summary_line(trimmed) {
            exception_lines.push(trimmed);
        }
    }

    let has_real_failure = saw_failed_summary || !failure_headers.is_empty();
    if !import_or_syntax_lines.is_empty() && !has_real_failure {
        let detail = bounded_excerpt(&import_or_syntax_lines.join(" | "), 240);
        return Some(FailureDiagnostic {
            domain: FailureDomain::Environment,
            kind: FailureKind::ModuleLoad,
            component: DiagnosticComponent::ModuleLoader,
            impact: DiagnosticImpact::Blocking,
            message: format!("sympy bin/test failed during test loading: {detail}{cmd_suffix}"),
            process: process.termination.clone(),
            limits: Some(limits.clone()),
        });
    }

    if has_real_failure {
        let mut parts: Vec<&str> = Vec::new();
        if let Some(header) = failure_headers.first() {
            parts.push(header);
        }
        if let Some(exc) = select_primary_python_exception(&exception_lines) {
            if !parts.contains(&exc) {
                parts.push(exc);
            }
        }
        let detail = if parts.is_empty() {
            let fallback = bounded_excerpt(&combined, 220);
            if fallback.is_empty() {
                String::new()
            } else {
                format!(": {fallback}")
            }
        } else {
            format!(": {}", bounded_excerpt(&parts.join(" | "), 240))
        };
        return Some(FailureDiagnostic {
            domain: FailureDomain::TargetCode,
            kind: FailureKind::AssertionFailure,
            component: DiagnosticComponent::AuthoritativeTestRunner,
            impact: DiagnosticImpact::Gating,
            message: format!("authoritative sympy test failed{detail}{cmd_suffix}"),
            process: process.termination.clone(),
            limits: Some(limits.clone()),
        });
    }

    let detail = {
        let fallback = bounded_excerpt(&combined, 220);
        if fallback.is_empty() {
            String::new()
        } else {
            format!(": {fallback}")
        }
    };
    Some(FailureDiagnostic {
        domain: FailureDomain::VerifierHarness,
        kind: FailureKind::HarnessProtocol,
        component: DiagnosticComponent::AuthoritativeTestRunner,
        impact: DiagnosticImpact::Blocking,
        message: format!(
            "sympy bin/test exited {:?} without a recognized test result{detail}{cmd_suffix}",
            process.exit_code
        ),
        process: process.termination.clone(),
        limits: Some(limits.clone()),
    })
}

pub(super) fn harness_diagnostics(
    adapter: Option<TestAdapter>,
    process: &ExecutionResult,
    limits: &ExecutionLimits,
) -> Vec<FailureDiagnostic> {
    harness_diagnostics_with_command(adapter, process, limits, None)
}

pub(super) fn harness_diagnostics_with_command(
    adapter: Option<TestAdapter>,
    process: &ExecutionResult,
    limits: &ExecutionLimits,
    command: Option<&str>,
) -> Vec<FailureDiagnostic> {
    // Node TAP moves child stdout/stderr into comment records. Preserve those
    // child diagnostics for the same classification rules used on raw stderr.
    let mut transported;
    let process = if adapter == Some(TestAdapter::NodeTap) {
        transported = process.clone();
        for line in process
            .stdout
            .lines()
            .filter(|line| line.trim().starts_with("# "))
        {
            transported.stderr.push('\n');
            transported.stderr.push_str(test_output_line(line, adapter));
        }
        &transported
    } else {
        process
    };
    let mut diagnostics = Vec::new();
    if let Some(termination) = process.termination.as_ref() {
        let (domain, kind, message) = match termination.kind {
            ProcessTerminationKind::TimedOut => (
                FailureDomain::Resource,
                FailureKind::Timeout,
                "harness timed out".to_string(),
            ),
            ProcessTerminationKind::MemoryLimit => (
                FailureDomain::Resource,
                FailureKind::MemoryLimit,
                "harness exceeded the memory limit".to_string(),
            ),
            ProcessTerminationKind::Signaled => (
                FailureDomain::Environment,
                FailureKind::Signal,
                termination
                    .signal_name
                    .clone()
                    .unwrap_or_else(|| "harness terminated by signal".into()),
            ),
            ProcessTerminationKind::LaunchFailed => (
                FailureDomain::Environment,
                FailureKind::LauncherFailure,
                process.stderr.clone(),
            ),
            ProcessTerminationKind::WaitFailed => (
                FailureDomain::Environment,
                FailureKind::ToolFailure,
                process.stderr.clone(),
            ),
            ProcessTerminationKind::Exited => {
                if process.exit_code == Some(0) {
                    (
                        FailureDomain::Environment,
                        FailureKind::ToolFailure,
                        String::new(),
                    )
                } else {
                    (
                        FailureDomain::Environment,
                        FailureKind::NonzeroExit,
                        process.stderr.clone(),
                    )
                }
            }
        };
        if !message.is_empty() {
            diagnostics.push(FailureDiagnostic {
                domain,
                kind,
                component: DiagnosticComponent::Sandbox,
                impact: DiagnosticImpact::Blocking,
                message,
                process: Some(termination.clone()),
                limits: Some(limits.clone()),
            });
        }
    }
    const UNSUPPORTED_ALIAS_PREFIX: &str =
        "court-jester unsupported TypeScript path alias configuration:";
    if let Some(message) = process
        .stderr
        .lines()
        .find(|line| line.contains(UNSUPPORTED_ALIAS_PREFIX))
    {
        diagnostics.push(FailureDiagnostic {
            domain: FailureDomain::Environment,
            kind: FailureKind::ModuleLoad,
            component: DiagnosticComponent::ModuleLoader,
            impact: DiagnosticImpact::Blocking,
            message: message.trim_start_matches("Error: ").trim().to_string(),
            process: process.termination.clone(),
            limits: Some(limits.clone()),
        });
    }
    let incompatible_native_dependency = if process
        .stderr
        .contains("Prisma Client could not locate the Query Engine for runtime")
        && process.stderr.contains("the actual deployment required")
    {
        Some(
            "project Prisma Client was generated for a platform incompatible with the selected runtime"
                .to_string(),
        )
    } else if process.stderr.contains("esbuild") && process.stderr.contains("another platform") {
        Some(
            "project esbuild binary is incompatible with the selected runtime platform".to_string(),
        )
    } else {
        None
    };
    if let Some(message) = incompatible_native_dependency {
        diagnostics.push(FailureDiagnostic {
            domain: FailureDomain::Environment,
            kind: FailureKind::ModuleLoad,
            component: DiagnosticComponent::ModuleLoader,
            impact: DiagnosticImpact::Blocking,
            message,
            process: process.termination.clone(),
            limits: Some(limits.clone()),
        });
    }
    if let Some(message) = process
        .stderr
        .lines()
        .chain(process.stdout.lines())
        .find(|line| {
            line.contains("EACCES")
                && line.contains("permission denied")
                && line.contains(DOCKER_DEPENDENCY_WORKSPACE)
        })
    {
        diagnostics.push(FailureDiagnostic {
            domain: FailureDomain::Environment,
            kind: FailureKind::ModuleLoad,
            component: DiagnosticComponent::ModuleLoader,
            impact: DiagnosticImpact::Blocking,
            message: message.trim_start_matches("Error: ").trim().to_string(),
            process: process.termination.clone(),
            limits: Some(limits.clone()),
        });
    }

    // Structured Python test runners (pytest, unittest/runtests.py, SymPy bin/test)
    // capture uncaught test exceptions and render tracebacks onto stdout rather than
    // stderr, so inspect stdout for sandbox policy sentinels on those adapters while
    // keeping Opaque adapter transport strictly stderr-scoped.
    let stdout_transports_python_tracebacks = matches!(
        adapter,
        Some(TestAdapter::Pytest | TestAdapter::Unittest | TestAdapter::SympyTest)
    );
    if limits.network_policy == NetworkPolicy::Deny
        && (process
            .stderr
            .contains("court-jester network access denied")
            || (stdout_transports_python_tracebacks
                && process
                    .stdout
                    .contains("court-jester network access denied")))
    {
        diagnostics.push(FailureDiagnostic {
            domain: FailureDomain::Environment,
            kind: FailureKind::NetworkDenied,
            component: DiagnosticComponent::Sandbox,
            impact: DiagnosticImpact::Blocking,
            message: "network access was denied by the harness sandbox".into(),
            process: process.termination.clone(),
            limits: Some(limits.clone()),
        });
    }
    if limits.network_policy == NetworkPolicy::Deny
        && (process.stderr.contains("court-jester process spawn denied")
            || (stdout_transports_python_tracebacks
                && process.stdout.contains("court-jester process spawn denied")))
    {
        diagnostics.push(FailureDiagnostic {
            domain: FailureDomain::Environment,
            kind: FailureKind::ProcessSpawnDenied,
            component: DiagnosticComponent::Sandbox,
            impact: DiagnosticImpact::Blocking,
            message: "process spawning was denied by the harness sandbox".into(),
            process: process.termination.clone(),
            limits: Some(limits.clone()),
        });
    }

    // Pytest and unittest must verify positive collection even on exit 0
    // (e.g., Python <=3.11 unittest exits 0 on 0 tests; pytest plugins may override exit 5).
    if adapter == Some(TestAdapter::Pytest) && process.exit_code == Some(0) {
        if let Some(diagnostic) = classify_pytest_result(process, limits, command) {
            diagnostics.push(diagnostic);
        }
        return diagnostics;
    }
    if adapter == Some(TestAdapter::Unittest) && process.exit_code == Some(0) {
        if let Some(diagnostic) = classify_unittest_result(process, limits, command) {
            diagnostics.push(diagnostic);
        }
        return diagnostics;
    }
    if adapter == Some(TestAdapter::SympyTest) && process.exit_code == Some(0) {
        if let Some(diagnostic) = classify_sympy_test_result(process, limits, command) {
            diagnostics.push(diagnostic);
        }
        return diagnostics;
    }

    if process.exit_code == Some(0) {
        return diagnostics;
    }
    let has_non_target_blocker = diagnostics.iter().any(|diagnostic| {
        diagnostic.impact == DiagnosticImpact::Blocking
            && diagnostic.domain != FailureDomain::TargetCode
            && diagnostic.kind != FailureKind::NonzeroExit
    });
    match adapter.unwrap_or(TestAdapter::Opaque) {
        TestAdapter::Opaque => {}
        TestAdapter::Pytest => {
            if has_non_target_blocker {
                return diagnostics;
            }
            if let Some(diagnostic) = classify_pytest_result(process, limits, command) {
                diagnostics.push(diagnostic);
            }
        }
        TestAdapter::Unittest => {
            if has_non_target_blocker {
                return diagnostics;
            }
            if let Some(diagnostic) = classify_unittest_result(process, limits, command) {
                diagnostics.push(diagnostic);
            }
        }
        TestAdapter::SympyTest => {
            if has_non_target_blocker {
                return diagnostics;
            }
            if let Some(diagnostic) = classify_sympy_test_result(process, limits, command) {
                diagnostics.push(diagnostic);
            }
        }
        TestAdapter::NodeTap => {
            if has_non_target_blocker {
                return diagnostics;
            }
            diagnostics.push(classify_node_tap_failure(process, limits, command));
        }
        TestAdapter::BunJunit => {
            if has_non_target_blocker {
                return diagnostics;
            }
            diagnostics.push(classify_bun_failure(process, limits, command));
        }
        adapter @ (TestAdapter::VitestJson | TestAdapter::JestJson) => {
            if has_non_target_blocker {
                return diagnostics;
            }
            let cmd_suffix = format_command_suffix(command);
            match structured_test_failure(&process.stdout, adapter == TestAdapter::VitestJson) {
                Some(StructuredTestFailure::Initialization(message)) => {
                    diagnostics.push(FailureDiagnostic {
                        domain: FailureDomain::Environment,
                        kind: FailureKind::ModuleLoad,
                        component: DiagnosticComponent::ModuleLoader,
                        impact: DiagnosticImpact::Blocking,
                        message: format!("{message}{cmd_suffix}"),
                        process: process.termination.clone(),
                        limits: Some(limits.clone()),
                    });
                }
                Some(StructuredTestFailure::ProcessSpawnDenied) => {
                    let spawn_denied = limits.network_policy == NetworkPolicy::Deny;
                    diagnostics.push(FailureDiagnostic {
                        domain: if spawn_denied {
                            FailureDomain::Environment
                        } else {
                            FailureDomain::TargetCode
                        },
                        kind: if spawn_denied {
                            FailureKind::ProcessSpawnDenied
                        } else {
                            FailureKind::AssertionFailure
                        },
                        component: if spawn_denied {
                            DiagnosticComponent::Sandbox
                        } else {
                            DiagnosticComponent::AuthoritativeTestRunner
                        },
                        impact: if spawn_denied {
                            DiagnosticImpact::Blocking
                        } else {
                            DiagnosticImpact::Gating
                        },
                        message: if spawn_denied {
                            "process spawning was denied by the harness sandbox".into()
                        } else {
                            format!("authoritative test assertion failed{cmd_suffix}")
                        },
                        process: process.termination.clone(),
                        limits: Some(limits.clone()),
                    });
                }
                Some(StructuredTestFailure::Assertion(detail)) => {
                    let detail_suffix = detail
                        .map(|text| format!(": {}", bounded_excerpt(&text, 240)))
                        .unwrap_or_default();
                    diagnostics.push(FailureDiagnostic {
                        domain: FailureDomain::TargetCode,
                        kind: FailureKind::AssertionFailure,
                        component: DiagnosticComponent::AuthoritativeTestRunner,
                        impact: DiagnosticImpact::Gating,
                        message: format!(
                            "authoritative test assertion failed{detail_suffix}{cmd_suffix}"
                        ),
                        process: process.termination.clone(),
                        limits: Some(limits.clone()),
                    });
                }
                None => {
                    let combined = format!("{}\n{}", process.stderr, process.stdout);
                    if let Some(module_err) = detect_js_module_load_line(&combined) {
                        diagnostics.push(FailureDiagnostic {
                            domain: FailureDomain::Environment,
                            kind: FailureKind::ModuleLoad,
                            component: DiagnosticComponent::ModuleLoader,
                            impact: DiagnosticImpact::Blocking,
                            message: format!(
                                "test runner failed during setup/module_load before structured output: {module_err}{cmd_suffix}"
                            ),
                            process: process.termination.clone(),
                            limits: Some(limits.clone()),
                        });
                    } else {
                        let excerpt = bounded_excerpt(&process.stderr, 200);
                        let detail_suffix = if excerpt.is_empty() {
                            String::new()
                        } else {
                            format!(": {excerpt}")
                        };
                        diagnostics.push(FailureDiagnostic {
                            domain: FailureDomain::VerifierHarness,
                            kind: FailureKind::HarnessProtocol,
                            component: DiagnosticComponent::AuthoritativeTestRunner,
                            impact: DiagnosticImpact::Blocking,
                            message: format!(
                                "test runner did not emit a recognized structured result{detail_suffix}{cmd_suffix}"
                            ),
                            process: process.termination.clone(),
                            limits: Some(limits.clone()),
                        });
                    }
                }
            }
        }
    }
    diagnostics
}
