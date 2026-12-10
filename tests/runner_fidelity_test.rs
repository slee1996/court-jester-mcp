//! Integration regression tests for runner fidelity, failure-phase classification,
//! `.mjs`/`.cjs` source mode, Python package replay `__spec__`, and explicit
//! `repo-native` instrumentation hooks (Issues #53, #54, #57, #59, #63, #65, #68).

use std::path::Path;

use court_jester::resolve_execution_context;
use court_jester::tools::sandbox::{
    build_instrumentation_overlay_for_runtime, detect_typescript_test_framework, execute,
    execute_harness, python_test_file_uses_pytest, python_test_file_uses_unittest,
    resolve_authoritative_runner, DetectedTestFramework,
};
use court_jester::types::{
    ContextRequest, DiagnosticComponent, DiagnosticImpact, FailureDomain, FailureKind,
    HarnessArtifact, HarnessKind, HarnessRuntime, HarnessSpec, InstrumentationMode, Language,
    NetworkPolicy, RuntimeProfile, SandboxOptions, SourceMode, TestAdapter, TestRunner,
};

fn base_options<'a>(
    project_dir: Option<&'a str>,
    source_file: Option<&'a str>,
) -> SandboxOptions<'a> {
    SandboxOptions {
        timeout_seconds: 15.0,
        memory_mb: 256,
        runtime_profile: RuntimeProfile::LocalTrusted,
        network_policy: NetworkPolicy::Deny,
        harness_args: &[],
        docker_image: None,
        project_dir,
        source_file,
        instrumentation_target: None,
        instrumented_source: None,
    }
}

#[test]
fn python_runner_resolution_never_downgrades_repo_native_and_detects_pytest_files() {
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("features.py");
    let test = dir.path().join("test_features.py");
    std::fs::write(&target, "def extract(x):\n    return [x]\n").unwrap();
    std::fs::write(&test, "def test_extract():\n    assert True\n").unwrap();

    let context = resolve_execution_context(ContextRequest {
        invocation_dir: dir.path(),
        explicit_project_dir: Some(dir.path()),
        target_file: Some(&target),
        test_file: Some(&test),
        language: Language::Python,
        virtual_file_path: None,
    })
    .unwrap();

    // Issue #63: explicit repo-native MUST select Pytest and keep TestRunner::RepoNative.
    for sample in ["def test_extract():\n    assert True\n", "assert True\n"] {
        let resolved = resolve_authoritative_runner(
            Language::Python,
            TestRunner::RepoNative,
            sample,
            &context,
        );
        assert_eq!(resolved.selected_runner, TestRunner::RepoNative);
        assert_eq!(resolved.runtime, HarnessRuntime::Pytest);
        assert_eq!(resolved.adapter, Some(TestAdapter::Pytest));
        assert!(resolved.unsupported_reason.is_none());
    }

    // Auto mode detects pytest-shaped test files vs self-executing scripts.
    for pytest_code in [
        "import pytest\ndef test_a():\n    assert 1 == 1\n",
        "from pytest import raises\ndef test_err():\n    pass\n",
        "from features import extract\ndef test_extract():\n    assert extract(1) == [1]\n",
        "async def test_async():\n    assert True\n",
        "class TestFeatures:\n    def test_one(self):\n        assert True\n",
    ] {
        assert!(
            python_test_file_uses_pytest(pytest_code),
            "expected pytest detection for:\n{pytest_code}"
        );
        let resolved =
            resolve_authoritative_runner(Language::Python, TestRunner::Auto, pytest_code, &context);
        assert_eq!(resolved.runtime, HarnessRuntime::Pytest);
        assert_eq!(resolved.adapter, Some(TestAdapter::Pytest));
    }

    for script_code in [
        "from features import extract\nassert extract(1) == [1]\n",
        "def test_extract():\n    assert True\ntest_extract()\n",
        "import unittest\nclass TestA(unittest.TestCase):\n    def test_a(self): pass\nif __name__ == '__main__':\n    unittest.main()\n",
    ] {
        assert!(
            !python_test_file_uses_pytest(script_code),
            "expected plain script detection for:\n{script_code}"
        );
        let resolved =
            resolve_authoritative_runner(Language::Python, TestRunner::Auto, script_code, &context);
        assert_eq!(resolved.runtime, HarnessRuntime::Python);
        assert_eq!(resolved.adapter, None);
    }

    // Incompatible explicit JS runners on Python fail closed upfront.
    for invalid in [TestRunner::Node, TestRunner::Bun] {
        let resolved =
            resolve_authoritative_runner(Language::Python, invalid, "assert True\n", &context);
        assert!(resolved.unsupported_reason.is_some());
    }
}

#[tokio::test]
async fn python_pytest_execution_fails_closed_when_missing_and_classifies_outcomes_when_present() {
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("features.py");
    let test = dir.path().join("test_features.py");
    std::fs::write(&target, "def extract(x):\n    return [x]\n").unwrap();
    std::fs::write(
        &test,
        "from features import extract\ndef test_extract():\n    assert extract(2) == [2]\n",
    )
    .unwrap();

    let context = resolve_execution_context(ContextRequest {
        invocation_dir: dir.path(),
        explicit_project_dir: Some(dir.path()),
        target_file: Some(&target),
        test_file: Some(&test),
        language: Language::Python,
        virtual_file_path: None,
    })
    .unwrap();

    // 1. Without pytest installed in the workspace or system Python, running HarnessRuntime::Pytest
    // MUST NOT silently succeed; if pytest is missing it emits a blocking ToolUnavailable diagnostic.
    let system_has_pytest = std::process::Command::new("python3")
        .args(["-m", "pytest", "--version"])
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false);
    if !system_has_pytest {
        let exec = execute_harness(
            &context,
            HarnessSpec {
                kind: HarnessKind::AuthoritativeTest,
                runtime: HarnessRuntime::Pytest,
                test_adapter: Some(TestAdapter::Pytest),
                source_mode: SourceMode::Python,
                artifact: HarnessArtifact::Existing {
                    relative_path: "test_features.py".into(),
                },
                args: Vec::new(),
                network: NetworkPolicy::Deny,
            },
            base_options(dir.path().to_str(), test.to_str()),
        )
        .await;
        assert_ne!(exec.process.exit_code, Some(0));
        assert!(
            exec.diagnostics.iter().any(|d| {
                d.domain == FailureDomain::Environment
                    && d.kind == FailureKind::ToolUnavailable
                    && d.impact == DiagnosticImpact::Blocking
                    && d.message.contains("pytest")
            }),
            "expected ToolUnavailable when pytest is missing: {:#?}",
            exec.diagnostics
        );
    }

    // 2. With a workspace-provided pytest module (`python3 -m pytest`), verify:
    //    (a) passing test runs and preserves owned-workspace target instrumentation
    //    (b) failing assertion -> TargetCode / AssertionFailure / Gating
    //    (c) 0 collected tests (exit 5) -> Environment / HarnessProtocol / Blocking
    //    (d) collection/import error (exit 2) -> Environment / ModuleLoad / Blocking
    let pytest_pkg = dir.path().join("pytest");
    std::fs::create_dir_all(&pytest_pkg).unwrap();
    std::fs::write(pytest_pkg.join("__init__.py"), "").unwrap();
    std::fs::write(
        pytest_pkg.join("__main__.py"),
        r#"import importlib.util, sys
path = sys.argv[-1]
spec = importlib.util.spec_from_file_location("cj_test_mod", path)
mod = importlib.util.module_from_spec(spec)
try:
    spec.loader.exec_module(mod)
except Exception as exc:
    print(f"ERROR collecting {path}")
    print(f"{type(exc).__name__}: {exc}")
    sys.exit(2)
tests = [(name, fn) for name, fn in vars(mod).items() if name.startswith("test_") and callable(fn)]
if not tests:
    print("collected 0 items")
    print("no tests ran in 0.01s")
    sys.exit(5)
failed = 0
for name, fn in tests:
    try:
        fn()
    except Exception as exc:
        failed += 1
        print(f"FAILED {path}::{name} - {type(exc).__name__}: {exc}")
        print(f"E   {type(exc).__name__}: {exc}")
if failed:
    print(f"{failed} failed in 0.01s")
    sys.exit(1)
print(f"{len(tests)} passed in 0.01s")
sys.exit(0)
"#,
    )
    .unwrap();

    // (a) Passing test with owned-workspace target instrumentation.
    let instrumented =
        "def extract(x):\n    print('__COURT_JESTER_TARGET_ENTERED__:extract:1')\n    return [x]\n";
    let mut pass_opts = base_options(dir.path().to_str(), test.to_str());
    pass_opts.instrumentation_target = target.to_str();
    pass_opts.instrumented_source = Some(instrumented);
    let pass = execute_harness(
        &context,
        HarnessSpec {
            kind: HarnessKind::AuthoritativeTest,
            runtime: HarnessRuntime::Pytest,
            test_adapter: Some(TestAdapter::Pytest),
            source_mode: SourceMode::Python,
            artifact: HarnessArtifact::Existing {
                relative_path: "test_features.py".into(),
            },
            args: Vec::new(),
            network: NetworkPolicy::Deny,
        },
        pass_opts,
    )
    .await;
    assert_eq!(
        pass.process.exit_code,
        Some(0),
        "stderr: {}",
        pass.process.stderr
    );
    assert!(pass.diagnostics.is_empty(), "{:#?}", pass.diagnostics);
    assert!(
        pass.process
            .stdout
            .contains("__COURT_JESTER_TARGET_ENTERED__:extract:1"),
        "stdout: {}",
        pass.process.stdout
    );
    // Original source file must remain untouched.
    assert_eq!(
        std::fs::read_to_string(&target).unwrap(),
        "def extract(x):\n    return [x]\n"
    );

    // (b) Failing assertion -> TargetCode / AssertionFailure / Gating.
    let fail_test = dir.path().join("test_fail.py");
    std::fs::write(
        &fail_test,
        "from features import extract\ndef test_wrong():\n    assert extract(2) == [99]\n",
    )
    .unwrap();
    let fail = execute_harness(
        &context,
        HarnessSpec {
            kind: HarnessKind::AuthoritativeTest,
            runtime: HarnessRuntime::Pytest,
            test_adapter: Some(TestAdapter::Pytest),
            source_mode: SourceMode::Python,
            artifact: HarnessArtifact::Existing {
                relative_path: "test_fail.py".into(),
            },
            args: Vec::new(),
            network: NetworkPolicy::Deny,
        },
        base_options(dir.path().to_str(), fail_test.to_str()),
    )
    .await;
    assert_eq!(fail.process.exit_code, Some(1));
    assert!(
        fail.diagnostics.iter().any(|d| {
            d.domain == FailureDomain::TargetCode
                && d.kind == FailureKind::AssertionFailure
                && d.impact == DiagnosticImpact::Gating
                && d.message.contains("test_wrong")
                && d.message.contains("pytest")
        }),
        "expected gating AssertionFailure with test name and command: {:#?}",
        fail.diagnostics
    );

    // (c) Zero collected tests -> Blocking inconclusive, never passing.
    let empty_test = dir.path().join("test_empty.py");
    std::fs::write(&empty_test, "VALUE = 1\n").unwrap();
    let zero = execute_harness(
        &context,
        HarnessSpec {
            kind: HarnessKind::AuthoritativeTest,
            runtime: HarnessRuntime::Pytest,
            test_adapter: Some(TestAdapter::Pytest),
            source_mode: SourceMode::Python,
            artifact: HarnessArtifact::Existing {
                relative_path: "test_empty.py".into(),
            },
            args: Vec::new(),
            network: NetworkPolicy::Deny,
        },
        base_options(dir.path().to_str(), empty_test.to_str()),
    )
    .await;
    assert_eq!(zero.process.exit_code, Some(5));
    assert!(
        zero.diagnostics.iter().any(|d| {
            d.domain == FailureDomain::Environment
                && d.impact == DiagnosticImpact::Blocking
                && d.message.contains("collected 0 tests")
        }),
        "expected blocking zero-test diagnostic: {:#?}",
        zero.diagnostics
    );
    assert!(zero
        .diagnostics
        .iter()
        .all(|d| d.kind != FailureKind::AssertionFailure));

    // (d) Collection/import failure -> Environment / ModuleLoad / Blocking, NOT AssertionFailure.
    let broken_test = dir.path().join("test_broken_import.py");
    std::fs::write(
        &broken_test,
        "import nonexistent_dependency_xyz\ndef test_x(): pass\n",
    )
    .unwrap();
    let broken = execute_harness(
        &context,
        HarnessSpec {
            kind: HarnessKind::AuthoritativeTest,
            runtime: HarnessRuntime::Pytest,
            test_adapter: Some(TestAdapter::Pytest),
            source_mode: SourceMode::Python,
            artifact: HarnessArtifact::Existing {
                relative_path: "test_broken_import.py".into(),
            },
            args: Vec::new(),
            network: NetworkPolicy::Deny,
        },
        base_options(dir.path().to_str(), broken_test.to_str()),
    )
    .await;
    assert_eq!(broken.process.exit_code, Some(2));
    assert!(
        broken.diagnostics.iter().any(|d| {
            d.domain == FailureDomain::Environment
                && d.kind == FailureKind::ModuleLoad
                && d.impact == DiagnosticImpact::Blocking
                && d.message.contains("nonexistent_dependency_xyz")
        }),
        "expected blocking ModuleLoad diagnostic: {:#?}",
        broken.diagnostics
    );
    assert!(broken
        .diagnostics
        .iter()
        .all(|d| d.kind != FailureKind::AssertionFailure));
}

#[test]
fn typescript_exact_file_imports_override_repo_vitest_configuration() {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("src/panel.ts");
    let test = dir.path().join("src/panel.test.ts");
    std::fs::create_dir_all(src.parent().unwrap()).unwrap();
    std::fs::write(
        dir.path().join("package.json"),
        r#"{"devDependencies":{"vitest":"^3.2.0"},"scripts":{"test":"vitest run"}}"#,
    )
    .unwrap();
    std::fs::write(dir.path().join("vitest.config.ts"), "export default {};\n").unwrap();
    std::fs::write(&src, "export function count(x: number) { return x; }\n").unwrap();
    std::fs::write(&test, "import test from 'node:test';\n").unwrap();

    let context = resolve_execution_context(ContextRequest {
        invocation_dir: dir.path(),
        explicit_project_dir: Some(dir.path()),
        target_file: Some(&src),
        test_file: Some(&test),
        language: Language::TypeScript,
        virtual_file_path: None,
    })
    .unwrap();

    // Issue #59: every form of node:test import MUST route to NodeTest even in a Vitest repo.
    for node_test_code in [
        "import test from \"node:test\";\n",
        "import {\n  describe,\n  it,\n} from 'node:test'\n",
        "const { test } = require(\"node:test\");\n",
        "const runner = await import('node:test');\n",
        "import \"node:test\"\n",
        "// import { describe } from \"vitest\";\n/* import 'vitest' */\nimport test from 'node:test';\n",
    ] {
        assert_eq!(
            detect_typescript_test_framework(node_test_code),
            Some(DetectedTestFramework::NodeTest),
            "code:\n{node_test_code}"
        );
        let resolved = resolve_authoritative_runner(
            Language::TypeScript,
            TestRunner::Auto,
            node_test_code,
            &context,
        );
        assert_eq!(resolved.selected_runner, TestRunner::Node);
        assert_eq!(resolved.runtime, HarnessRuntime::NodeTest);
        assert_eq!(resolved.adapter, Some(TestAdapter::NodeTap));
    }

    // Adjacent variants in the same Vitest workspace.
    let bun_resolved = resolve_authoritative_runner(
        Language::TypeScript,
        TestRunner::Auto,
        "import { test, expect } from \"bun:test\";\n",
        &context,
    );
    assert_eq!(bun_resolved.selected_runner, TestRunner::Bun);
    assert_eq!(bun_resolved.runtime, HarnessRuntime::BunTest);
    assert_eq!(bun_resolved.adapter, Some(TestAdapter::BunJunit));

    let jest_resolved = resolve_authoritative_runner(
        Language::TypeScript,
        TestRunner::Auto,
        "import { describe, it, expect } from '@jest/globals';\n",
        &context,
    );
    assert_eq!(jest_resolved.runtime, HarnessRuntime::Jest);
    assert_eq!(jest_resolved.adapter, Some(TestAdapter::JestJson));

    let vitest_explicit = resolve_authoritative_runner(
        Language::TypeScript,
        TestRunner::Auto,
        "import { describe, it, expect } from 'vitest';\n",
        &context,
    );
    assert_eq!(vitest_explicit.runtime, HarnessRuntime::Vitest);
    assert_eq!(vitest_explicit.adapter, Some(TestAdapter::VitestJson));

    // Global tests with no explicit framework import fall back to the repo's Vitest config.
    let vitest_fallback = resolve_authoritative_runner(
        Language::TypeScript,
        TestRunner::Auto,
        "describe('panel', () => { it('works', () => expect(1).toBe(1)); });\n",
        &context,
    );
    assert_eq!(vitest_fallback.runtime, HarnessRuntime::Vitest);
    assert_eq!(vitest_fallback.adapter, Some(TestAdapter::VitestJson));
}

#[tokio::test]
async fn real_node_tap_distinguishes_assertions_from_module_load_and_preserves_diagnostics() {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("src/calc.ts");
    let passing_test = dir.path().join("src/calc.pass.test.ts");
    let failing_test = dir.path().join("src/calc.fail.test.ts");
    let missing_pkg_test = dir.path().join("src/calc.missing.test.ts");
    let setup_crash_test = dir.path().join("src/calc.setup.test.ts");
    std::fs::create_dir_all(src.parent().unwrap()).unwrap();
    std::fs::write(
        dir.path().join("package.json"),
        r#"{"type":"module","devDependencies":{"vitest":"^3.2.0"}}"#,
    )
    .unwrap();
    std::fs::write(dir.path().join("vitest.config.ts"), "export default {};\n").unwrap();
    std::fs::write(
        &src,
        "export function add(a: number, b: number): number { return a + b; }\n",
    )
    .unwrap();
    let pass_code = r#"import { describe, it } from "node:test";
import assert from "node:assert/strict";
import { add } from "./calc.ts";
describe("calc", () => {
  it("adds two numbers", () => assert.strictEqual(add(2, 3), 5));
});
"#;
    std::fs::write(&passing_test, pass_code).unwrap();
    std::fs::write(
        &failing_test,
        r#"import { describe, it } from "node:test";
import assert from "node:assert/strict";
import { add } from "./calc.ts";
describe("calc", () => {
  it("passes first", () => assert.strictEqual(add(1, 1), 2));
  it("detects wrong sum", () => assert.strictEqual(add(2, 3), 99));
});
"#,
    )
    .unwrap();
    std::fs::write(
        &missing_pkg_test,
        r#"import test from "node:test";
import { missing } from "@missing-workspace/contracts";
test("uses missing", () => { console.log(missing); });
"#,
    )
    .unwrap();
    std::fs::write(
        &setup_crash_test,
        r#"import test from "node:test";
throw new Error("missing fixture database url during module init");
"#,
    )
    .unwrap();

    let context = resolve_execution_context(ContextRequest {
        invocation_dir: dir.path(),
        explicit_project_dir: Some(dir.path()),
        target_file: Some(&src),
        test_file: Some(&passing_test),
        language: Language::TypeScript,
        virtual_file_path: None,
    })
    .unwrap();

    // 1. Passing node:test file inside a Vitest repo executes cleanly via NodeTap (#59).
    let resolved =
        resolve_authoritative_runner(Language::TypeScript, TestRunner::Auto, pass_code, &context);
    assert_eq!(resolved.runtime, HarnessRuntime::NodeTest);
    assert_eq!(resolved.adapter, Some(TestAdapter::NodeTap));

    let pass_exec = execute_harness(
        &context,
        HarnessSpec {
            kind: HarnessKind::AuthoritativeTest,
            runtime: resolved.runtime,
            test_adapter: resolved.adapter,
            source_mode: SourceMode::TypeScript,
            artifact: HarnessArtifact::Existing {
                relative_path: "src/calc.pass.test.ts".into(),
            },
            args: Vec::new(),
            network: NetworkPolicy::Deny,
        },
        base_options(dir.path().to_str(), passing_test.to_str()),
    )
    .await;
    assert_eq!(
        pass_exec.process.exit_code,
        Some(0),
        "stderr: {}",
        pass_exec.process.stderr
    );
    assert!(
        pass_exec.diagnostics.is_empty(),
        "{:#?}",
        pass_exec.diagnostics
    );

    // 2. Real assertion failure preserves leaf test name, phase, operator/actual/expected, and cmd (#68).
    let fail_exec = execute_harness(
        &context,
        HarnessSpec {
            kind: HarnessKind::AuthoritativeTest,
            runtime: HarnessRuntime::NodeTest,
            test_adapter: Some(TestAdapter::NodeTap),
            source_mode: SourceMode::TypeScript,
            artifact: HarnessArtifact::Existing {
                relative_path: "src/calc.fail.test.ts".into(),
            },
            args: Vec::new(),
            network: NetworkPolicy::Deny,
        },
        base_options(dir.path().to_str(), failing_test.to_str()),
    )
    .await;
    assert_eq!(fail_exec.process.exit_code, Some(1));
    let assertion = fail_exec
        .diagnostics
        .iter()
        .find(|d| d.kind == FailureKind::AssertionFailure)
        .unwrap_or_else(|| panic!("expected AssertionFailure: {:#?}", fail_exec.diagnostics));
    assert_eq!(assertion.domain, FailureDomain::TargetCode);
    assert_eq!(
        assertion.component,
        DiagnosticComponent::AuthoritativeTestRunner
    );
    assert_eq!(assertion.impact, DiagnosticImpact::Gating);
    assert!(
        assertion.message.contains("detects wrong sum"),
        "expected leaf test name in: {}",
        assertion.message
    );
    assert!(
        assertion.message.contains("phase=assertion_failure"),
        "expected phase in: {}",
        assertion.message
    );
    assert!(
        assertion.message.contains("strictEqual")
            && assertion.message.contains("actual=5")
            && assertion.message.contains("expected=99"),
        "expected assertion details in: {}",
        assertion.message
    );
    assert!(
        assertion.message.contains("[cmd: node"),
        "expected command summary in: {}",
        assertion.message
    );

    // 3. Missing workspace package under Node TAP MUST be Environment/ModuleLoad, NOT AssertionFailure (#57/#68).
    let missing_exec = execute_harness(
        &context,
        HarnessSpec {
            kind: HarnessKind::AuthoritativeTest,
            runtime: HarnessRuntime::NodeTest,
            test_adapter: Some(TestAdapter::NodeTap),
            source_mode: SourceMode::TypeScript,
            artifact: HarnessArtifact::Existing {
                relative_path: "src/calc.missing.test.ts".into(),
            },
            args: Vec::new(),
            network: NetworkPolicy::Deny,
        },
        base_options(dir.path().to_str(), missing_pkg_test.to_str()),
    )
    .await;
    assert_eq!(missing_exec.process.exit_code, Some(1));
    assert!(
        missing_exec
            .diagnostics
            .iter()
            .all(|d| d.kind != FailureKind::AssertionFailure),
        "module load error must never become AssertionFailure: {:#?}",
        missing_exec.diagnostics
    );
    assert!(
        missing_exec.diagnostics.iter().any(|d| {
            d.domain == FailureDomain::Environment
                && d.kind == FailureKind::ModuleLoad
                && d.impact == DiagnosticImpact::Blocking
                && d.message.contains("@missing-workspace/contracts")
                && d.message.contains("module_load")
                && d.message.contains("[cmd: node")
        }),
        "expected blocking ModuleLoad with package name and command: {:#?}",
        missing_exec.diagnostics
    );

    // 4. Top-level setup crash with 0 executed tests MUST be Environment/ModuleLoad, NOT AssertionFailure (#57).
    let setup_exec = execute_harness(
        &context,
        HarnessSpec {
            kind: HarnessKind::AuthoritativeTest,
            runtime: HarnessRuntime::NodeTest,
            test_adapter: Some(TestAdapter::NodeTap),
            source_mode: SourceMode::TypeScript,
            artifact: HarnessArtifact::Existing {
                relative_path: "src/calc.setup.test.ts".into(),
            },
            args: Vec::new(),
            network: NetworkPolicy::Deny,
        },
        base_options(dir.path().to_str(), setup_crash_test.to_str()),
    )
    .await;
    assert_eq!(setup_exec.process.exit_code, Some(1));
    assert!(
        setup_exec
            .diagnostics
            .iter()
            .all(|d| d.kind != FailureKind::AssertionFailure),
        "setup crash before any test must not be AssertionFailure: {:#?}",
        setup_exec.diagnostics
    );
    assert!(
        setup_exec.diagnostics.iter().any(|d| {
            d.domain == FailureDomain::Environment
                && d.kind == FailureKind::ModuleLoad
                && d.impact == DiagnosticImpact::Blocking
                && d.message.contains("missing fixture database url")
        }),
        "expected blocking setup_or_load diagnostic: {:#?}",
        setup_exec.diagnostics
    );
}

#[tokio::test]
async fn mjs_and_cjs_execute_and_instrument_cleanly_in_jsx_workspace_and_invalid_ext_fails_clearly()
{
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("tsconfig.json"),
        r#"{"compilerOptions":{"jsx":"react-jsx"}}"#,
    )
    .unwrap();
    std::fs::create_dir_all(dir.path().join("scripts")).unwrap();

    let mjs_target = dir.path().join("scripts/preview.mjs");
    let mjs_test = dir.path().join("scripts/preview.test.mjs");
    std::fs::write(
        &mjs_target,
        "export function formatUrl(slug) { return `https://preview.example/${slug}`; }\n",
    )
    .unwrap();
    std::fs::write(
        &mjs_test,
        "import test from 'node:test';\nimport assert from 'node:assert/strict';\nimport { formatUrl } from './preview.mjs';\ntest('formats preview url', () => assert.strictEqual(formatUrl('abc'), 'https://preview.example/abc'));\n",
    )
    .unwrap();

    let cjs_target = dir.path().join("scripts/legacy.cjs");
    let cjs_test = dir.path().join("scripts/legacy.test.cjs");
    std::fs::write(
        &cjs_target,
        "module.exports = { double(n) { return n * 2; } };\n",
    )
    .unwrap();
    std::fs::write(
        &cjs_test,
        "const test = require('node:test');\nconst assert = require('node:assert/strict');\nconst { double } = require('./legacy.cjs');\ntest('doubles number', () => assert.strictEqual(double(21), 42));\n",
    )
    .unwrap();

    let mjs_ctx = resolve_execution_context(ContextRequest {
        invocation_dir: dir.path(),
        explicit_project_dir: Some(dir.path()),
        target_file: Some(&mjs_target),
        test_file: Some(&mjs_test),
        language: Language::TypeScript,
        virtual_file_path: None,
    })
    .unwrap();
    assert_eq!(mjs_ctx.target_source.mode, SourceMode::TypeScript);
    assert_eq!(
        mjs_ctx.test_source.as_ref().unwrap().mode,
        SourceMode::TypeScript
    );

    let instrumented_mjs = "export function formatUrl(slug) { console.log('__COURT_JESTER_TARGET_ENTERED__:formatUrl:1'); return `https://preview.example/${slug}`; }\n";
    let mut mjs_opts = base_options(dir.path().to_str(), mjs_test.to_str());
    mjs_opts.instrumentation_target = mjs_target.to_str();
    mjs_opts.instrumented_source = Some(instrumented_mjs);
    let mjs_exec = execute_harness(
        &mjs_ctx,
        HarnessSpec {
            kind: HarnessKind::AuthoritativeTest,
            runtime: HarnessRuntime::NodeTest,
            test_adapter: Some(TestAdapter::NodeTap),
            source_mode: mjs_ctx.test_source.as_ref().unwrap().mode,
            artifact: HarnessArtifact::Existing {
                relative_path: "scripts/preview.test.mjs".into(),
            },
            args: Vec::new(),
            network: NetworkPolicy::Deny,
        },
        mjs_opts,
    )
    .await;
    assert_eq!(
        mjs_exec.process.exit_code,
        Some(0),
        "stdout:\n{}\nstderr:\n{}\ndiagnostics:\n{:#?}",
        mjs_exec.process.stdout,
        mjs_exec.process.stderr,
        mjs_exec.diagnostics
    );
    assert!(
        mjs_exec.diagnostics.is_empty(),
        "{:#?}",
        mjs_exec.diagnostics
    );
    assert!(
        mjs_exec
            .process
            .stdout
            .contains("__COURT_JESTER_TARGET_ENTERED__:formatUrl:1"),
        "expected target entry marker in stdout: {}",
        mjs_exec.process.stdout
    );

    let cjs_ctx = resolve_execution_context(ContextRequest {
        invocation_dir: dir.path(),
        explicit_project_dir: Some(dir.path()),
        target_file: Some(&cjs_target),
        test_file: Some(&cjs_test),
        language: Language::TypeScript,
        virtual_file_path: None,
    })
    .unwrap();
    assert_eq!(cjs_ctx.target_source.mode, SourceMode::TypeScript);
    let cjs_exec = execute_harness(
        &cjs_ctx,
        HarnessSpec {
            kind: HarnessKind::AuthoritativeTest,
            runtime: HarnessRuntime::NodeTest,
            test_adapter: Some(TestAdapter::NodeTap),
            source_mode: SourceMode::TypeScript,
            artifact: HarnessArtifact::Existing {
                relative_path: "scripts/legacy.test.cjs".into(),
            },
            args: Vec::new(),
            network: NetworkPolicy::Deny,
        },
        base_options(dir.path().to_str(), cjs_test.to_str()),
    )
    .await;
    assert_eq!(
        cjs_exec.process.exit_code,
        Some(0),
        "stderr: {}",
        cjs_exec.process.stderr
    );
    assert!(cjs_exec.diagnostics.is_empty());

    // Unsupported extension fails closed with structured UnsupportedSourceMode and supported list.
    let bad = dir.path().join("scripts/notes.txt");
    std::fs::write(&bad, "not javascript").unwrap();
    let bad_exec = execute_harness(
        &mjs_ctx,
        HarnessSpec {
            kind: HarnessKind::AuthoritativeTest,
            runtime: HarnessRuntime::NodeScript,
            test_adapter: Some(TestAdapter::Opaque),
            source_mode: SourceMode::TypeScript,
            artifact: HarnessArtifact::Existing {
                relative_path: "scripts/notes.txt".into(),
            },
            args: Vec::new(),
            network: NetworkPolicy::Deny,
        },
        base_options(dir.path().to_str(), bad.to_str()),
    )
    .await;
    assert!(bad_exec.process.exit_code.is_none());
    assert!(
        bad_exec.diagnostics.iter().any(|d| {
            d.kind == FailureKind::UnsupportedSourceMode
                && d.impact == DiagnosticImpact::Blocking
                && d.message.contains(".txt")
                && d.message.contains(".mjs")
        }),
        "expected actionable UnsupportedSourceMode diagnostic: {:#?}",
        bad_exec.diagnostics
    );
}

#[tokio::test]
async fn python_package_generated_replay_preserves_spec_and_avoids_double_execution() {
    let dir = tempfile::tempdir().unwrap();
    let pkg = dir.path().join("bandit");
    std::fs::create_dir_all(&pkg).unwrap();
    // Eagerly re-exporting .features from __init__.py is the exact trigger for Issue #65.
    std::fs::write(
        pkg.join("__init__.py"),
        "from .features import feature_vector\n",
    )
    .unwrap();
    std::fs::write(pkg.join("helper.py"), "SCALE = 10\n").unwrap();
    let features = pkg.join("features.py");
    std::fs::write(
        &features,
        "from .helper import SCALE\ndef feature_vector(x: int) -> list[int]:\n    return [x * SCALE]\n",
    )
    .unwrap();

    // Simulate a generated replay harness that runs in the package context of bandit/features.py
    // and checks that both the harness module and bandit.features retain valid __spec__ metadata.
    let replay_code = r#"import importlib.machinery, sys, types
from .helper import SCALE
import bandit.features as _real_features

assert __package__ == "bandit", f"bad package: {__package__!r}"
assert __spec__ is not None, "__spec__ must not be None"
assert __spec__.name.startswith("bandit."), f"bad spec name: {__spec__.name!r}"
assert _real_features.__spec__ is not None, "target module __spec__ must not be None"
assert _real_features.feature_vector(3) == [30]
print("REPLAY_OK", SCALE)
"#;

    let result = execute(
        replay_code,
        &Language::Python,
        base_options(dir.path().to_str(), features.to_str()),
    )
    .await;

    assert_eq!(
        result.exit_code,
        Some(0),
        "stdout:\n{}\nstderr:\n{}",
        result.stdout,
        result.stderr
    );
    assert!(
        !result.stderr.contains("__spec__ is None") && !result.stderr.contains("RuntimeWarning"),
        "unexpected stderr: {}",
        result.stderr
    );
    let matches = result
        .stdout
        .lines()
        .filter(|line| line.trim() == "REPLAY_OK 10")
        .count();
    assert_eq!(
        matches, 1,
        "generated replay harness must execute exactly once, stdout:\n{}",
        result.stdout
    );
    // No leftover generated sibling files in the caller's package directory.
    assert!(!pkg.join("_court_jester_generated_entry.py").exists());

    // Direct execute_harness callers with dotted/hyphenated generated stems (e.g.
    // `bandit/.court-jester-generated-verify.py`) or colliding module paths
    // (`bandit/features.py`) MUST ALSO preserve __package__, relative imports, and __spec__.
    let context = resolve_execution_context(ContextRequest {
        invocation_dir: dir.path(),
        explicit_project_dir: Some(dir.path()),
        target_file: Some(&features),
        test_file: None,
        language: Language::Python,
        virtual_file_path: None,
    })
    .unwrap();
    for requested_rel in [
        "bandit/.court-jester-generated-verify.py",
        "bandit/_court_jester_generated_verify.py",
        "bandit/features.py",
    ] {
        let exec = execute_harness(
            &context,
            HarnessSpec {
                kind: HarnessKind::Standalone,
                runtime: HarnessRuntime::Python,
                test_adapter: None,
                source_mode: SourceMode::Python,
                artifact: HarnessArtifact::Generated {
                    code: replay_code.to_string(),
                    relative_path: Path::new(requested_rel).to_path_buf(),
                },
                args: Vec::new(),
                network: NetworkPolicy::Deny,
            },
            base_options(dir.path().to_str(), features.to_str()),
        )
        .await;
        assert_eq!(
            exec.process.exit_code,
            Some(0),
            "requested={requested_rel}\nstdout:\n{}\nstderr:\n{}",
            exec.process.stdout,
            exec.process.stderr
        );
        assert!(
            !exec.process.stderr.contains("__spec__ is None")
                && !exec.process.stderr.contains("RuntimeWarning"),
            "requested={requested_rel} unexpected stderr: {}",
            exec.process.stderr
        );
        let count = exec
            .process
            .stdout
            .lines()
            .filter(|line| line.trim() == "REPLAY_OK 10")
            .count();
        assert_eq!(
            count, 1,
            "requested={requested_rel} must run once, stdout:\n{}",
            exec.process.stdout
        );
    }
}

#[tokio::test]
async fn explicit_repo_native_resolves_concrete_instrumented_runners_and_rejects_opaque() {
    // 1. Bun repo with explicit --test-runner repo-native (Issue #54 v0.2.17 recurrence).
    let bun_dir = tempfile::tempdir().unwrap();
    std::fs::write(bun_dir.path().join("bun.lock"), "{}\n").unwrap();
    let currency = bun_dir.path().join("currency.ts");
    let currency_test = bun_dir.path().join("currency.test.ts");
    std::fs::write(
        &currency,
        "export function formatCents(n: number): string { return `$${(n / 100).toFixed(2)}`; }\n",
    )
    .unwrap();
    let bun_test_code = "import { test, expect } from 'bun:test';\nimport { formatCents } from './currency.ts';\ntest('formats cents', () => expect(formatCents(250)).toBe('$2.50'));\n";
    std::fs::write(&currency_test, bun_test_code).unwrap();

    let bun_ctx = resolve_execution_context(ContextRequest {
        invocation_dir: bun_dir.path(),
        explicit_project_dir: Some(bun_dir.path()),
        target_file: Some(&currency),
        test_file: Some(&currency_test),
        language: Language::TypeScript,
        virtual_file_path: None,
    })
    .unwrap();
    let resolved_bun = resolve_authoritative_runner(
        Language::TypeScript,
        TestRunner::RepoNative,
        bun_test_code,
        &bun_ctx,
    );
    assert_eq!(resolved_bun.selected_runner, TestRunner::RepoNative);
    assert_eq!(resolved_bun.runtime, HarnessRuntime::BunTest);
    assert_eq!(resolved_bun.adapter, Some(TestAdapter::BunJunit));
    assert!(resolved_bun.unsupported_reason.is_none());

    let bun_overlay = build_instrumentation_overlay_for_runtime(
        &Language::TypeScript,
        resolved_bun.runtime,
        currency.to_str().unwrap(),
        &["formatCents:1".into()],
        resolved_bun.unsupported_reason.as_deref(),
    );
    assert!(bun_overlay.supported);
    assert_eq!(bun_overlay.mode, InstrumentationMode::BunPreload);

    // If `bun` is installed locally, prove real Bun repo-native execution with instrumentation passes.
    if std::process::Command::new("bun")
        .arg("--version")
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
    {
        let instrumented_currency = "export function formatCents(n: number): string { console.log('__COURT_JESTER_TARGET_ENTERED__:formatCents:1'); return `$${(n / 100).toFixed(2)}`; }\n";
        let mut opts = base_options(bun_dir.path().to_str(), currency_test.to_str());
        opts.instrumentation_target = currency.to_str();
        opts.instrumented_source = Some(instrumented_currency);
        let exec = execute_harness(
            &bun_ctx,
            HarnessSpec {
                kind: HarnessKind::AuthoritativeTest,
                runtime: resolved_bun.runtime,
                test_adapter: resolved_bun.adapter,
                source_mode: SourceMode::TypeScript,
                artifact: HarnessArtifact::Existing {
                    relative_path: "currency.test.ts".into(),
                },
                args: Vec::new(),
                network: NetworkPolicy::Deny,
            },
            opts,
        )
        .await;
        assert_eq!(
            exec.process.exit_code,
            Some(0),
            "stdout:\n{}\nstderr:\n{}",
            exec.process.stdout,
            exec.process.stderr
        );
        assert!(exec.diagnostics.is_empty(), "{:#?}", exec.diagnostics);
        assert!(
            exec.process
                .stdout
                .contains("__COURT_JESTER_TARGET_ENTERED__:formatCents:1")
                || exec
                    .process
                    .stderr
                    .contains("__COURT_JESTER_TARGET_ENTERED__:formatCents:1"),
            "expected instrumentation entry marker; stdout={}, stderr={}",
            exec.process.stdout,
            exec.process.stderr
        );
    }

    // 2. Vitest repo with explicit --test-runner repo-native resolves Vitest + NodeModuleRegister.
    let vitest_dir = tempfile::tempdir().unwrap();
    std::fs::write(
        vitest_dir.path().join("vitest.config.ts"),
        "export default {};\n",
    )
    .unwrap();
    let v_target = vitest_dir.path().join("country.ts");
    let v_test = vitest_dir.path().join("country.test.ts");
    std::fs::write(&v_target, "export const country = () => 'US';\n").unwrap();
    std::fs::write(&v_test, "describe('country', () => {});\n").unwrap();
    let vitest_ctx = resolve_execution_context(ContextRequest {
        invocation_dir: vitest_dir.path(),
        explicit_project_dir: Some(vitest_dir.path()),
        target_file: Some(&v_target),
        test_file: Some(&v_test),
        language: Language::TypeScript,
        virtual_file_path: None,
    })
    .unwrap();
    let resolved_vitest = resolve_authoritative_runner(
        Language::TypeScript,
        TestRunner::RepoNative,
        "describe('country', () => {});\n",
        &vitest_ctx,
    );
    assert_eq!(resolved_vitest.selected_runner, TestRunner::RepoNative);
    assert_eq!(resolved_vitest.runtime, HarnessRuntime::Vitest);
    assert_eq!(resolved_vitest.adapter, Some(TestAdapter::VitestJson));
    assert!(resolved_vitest.unsupported_reason.is_none());
    let vitest_overlay = build_instrumentation_overlay_for_runtime(
        &Language::TypeScript,
        resolved_vitest.runtime,
        v_target.to_str().unwrap(),
        &["country:1".into()],
        resolved_vitest.unsupported_reason.as_deref(),
    );
    assert!(vitest_overlay.supported);
    assert_eq!(vitest_overlay.mode, InstrumentationMode::NodeModuleRegister);

    // 3. Unrecognized opaque repo fails closed upfront with actionable capability diagnostic.
    let opaque_dir = tempfile::tempdir().unwrap();
    std::fs::write(
        opaque_dir.path().join("package.json"),
        r#"{"scripts":{"test":"echo custom"}}"#,
    )
    .unwrap();
    let o_target = opaque_dir.path().join("util.ts");
    let o_test = opaque_dir.path().join("util.test.ts");
    std::fs::write(&o_target, "export const x = 1;\n").unwrap();
    std::fs::write(&o_test, "console.log(1);\n").unwrap();
    let opaque_ctx = resolve_execution_context(ContextRequest {
        invocation_dir: opaque_dir.path(),
        explicit_project_dir: Some(opaque_dir.path()),
        target_file: Some(&o_target),
        test_file: Some(&o_test),
        language: Language::TypeScript,
        virtual_file_path: None,
    })
    .unwrap();
    let resolved_opaque = resolve_authoritative_runner(
        Language::TypeScript,
        TestRunner::RepoNative,
        "console.log(1);\n",
        &opaque_ctx,
    );
    assert_eq!(resolved_opaque.runtime, HarnessRuntime::RepoTest);
    assert!(resolved_opaque.unsupported_reason.is_some());
    let opaque_overlay = build_instrumentation_overlay_for_runtime(
        &Language::TypeScript,
        resolved_opaque.runtime,
        o_target.to_str().unwrap(),
        &["x:1".into()],
        resolved_opaque.unsupported_reason.as_deref(),
    );
    assert!(!opaque_overlay.supported);
    assert_eq!(opaque_overlay.mode, InstrumentationMode::Unsupported);
    assert!(opaque_overlay
        .reason
        .as_deref()
        .is_some_and(|r| r.contains("--test-runner auto")));
}

#[tokio::test]
async fn tsx_node_test_without_tsx_package_fails_closed_with_tool_unavailable() {
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("Panel.tsx");
    let test = dir.path().join("Panel.test.tsx");
    std::fs::write(&target, "export const Panel = () => <div />;\n").unwrap();
    std::fs::write(
        &test,
        "import test from 'node:test';\ntest('x', () => {});\n",
    )
    .unwrap();
    let ctx = resolve_execution_context(ContextRequest {
        invocation_dir: dir.path(),
        explicit_project_dir: Some(dir.path()),
        target_file: Some(&target),
        test_file: Some(&test),
        language: Language::TypeScript,
        virtual_file_path: None,
    })
    .unwrap();
    assert_eq!(ctx.test_source.as_ref().unwrap().mode, SourceMode::Tsx);

    let exec = execute_harness(
        &ctx,
        HarnessSpec {
            kind: HarnessKind::AuthoritativeTest,
            runtime: HarnessRuntime::NodeTest,
            test_adapter: Some(TestAdapter::NodeTap),
            source_mode: SourceMode::Tsx,
            artifact: HarnessArtifact::Existing {
                relative_path: Path::new("Panel.test.tsx").to_path_buf(),
            },
            args: Vec::new(),
            network: NetworkPolicy::Deny,
        },
        base_options(dir.path().to_str(), test.to_str()),
    )
    .await;
    assert!(exec.process.exit_code.is_none());
    assert!(
        exec.diagnostics.iter().any(|d| {
            d.domain == FailureDomain::Environment
                && d.kind == FailureKind::ToolUnavailable
                && d.impact == DiagnosticImpact::Blocking
                && d.message.contains("tsx")
        }),
        "expected ToolUnavailable for TSX node:test without tsx package: {:#?}",
        exec.diagnostics
    );
}

#[tokio::test]
async fn python_unittest_runner_routes_pure_testcase_files_and_classifies_outcomes() {
    let dir = tempfile::tempdir().unwrap();
    let pkg_dir = dir.path().join("pkg");
    let tests_dir = dir.path().join("tests");
    std::fs::create_dir_all(&pkg_dir).unwrap();
    std::fs::create_dir_all(&tests_dir).unwrap();
    std::fs::write(pkg_dir.join("__init__.py"), "").unwrap();
    let target = pkg_dir.join("calc.py");
    let test = tests_dir.join("test_calc.py");
    std::fs::write(&target, "def divide(a, b):\n    return a / b\n").unwrap();
    let pass_test_code = concat!(
        "import unittest\n",
        "from pkg.calc import divide\n",
        "\n",
        "class CalcChecks(unittest.TestCase):\n",
        "    def test_divide_ok(self):\n",
        "        self.assertEqual(divide(6, 2), 3.0)\n",
    );
    std::fs::write(&test, pass_test_code).unwrap();

    let context = resolve_execution_context(ContextRequest {
        invocation_dir: dir.path(),
        explicit_project_dir: Some(dir.path()),
        target_file: Some(&target),
        test_file: Some(&test),
        language: Language::Python,
        virtual_file_path: None,
    })
    .unwrap();

    // 1. Routing checks: pure unittest.TestCase files route to HarnessRuntime::Unittest
    // under both Auto and RepoNative, without regressing pytest or unittest.mock-only files.
    for unittest_sample in [
        pass_test_code,
        "from unittest import TestCase\nclass TestMath(TestCase):\n    def test_ok(self):\n        self.assertTrue(True)\n",
        "from unittest import IsolatedAsyncioTestCase\nclass AsyncChecks(\n    IsolatedAsyncioTestCase,\n):\n    async def test_ok(self):\n        self.assertTrue(True)\n",
    ] {
        assert!(
            python_test_file_uses_unittest(unittest_sample),
            "expected unittest detection for:\n{unittest_sample}"
        );
        assert!(
            !python_test_file_uses_pytest(unittest_sample),
            "expected pure unittest file not to route to pytest:\n{unittest_sample}"
        );
        let auto_resolved = resolve_authoritative_runner(
            Language::Python,
            TestRunner::Auto,
            unittest_sample,
            &context,
        );
        assert_eq!(auto_resolved.runtime, HarnessRuntime::Unittest);
        assert_eq!(auto_resolved.adapter, Some(TestAdapter::Unittest));

        let repo_resolved = resolve_authoritative_runner(
            Language::Python,
            TestRunner::RepoNative,
            unittest_sample,
            &context,
        );
        assert_eq!(repo_resolved.runtime, HarnessRuntime::Unittest);
        assert_eq!(repo_resolved.adapter, Some(TestAdapter::Unittest));
    }

    // Files importing pytest, defining top-level def test_*, or only importing unittest.mock
    // remain on Pytest.
    for pytest_sample in [
        "import pytest\nimport unittest\nclass TestMixed(unittest.TestCase):\n    def test_x(self):\n        assert True\n",
        "import unittest\nclass TestA(unittest.TestCase):\n    def test_a(self):\n        self.assertTrue(True)\ndef test_extra():\n    assert True\n",
        "from unittest.mock import patch\nclass TestMocked:\n    def test_x(self):\n        assert True\n",
    ] {
        assert!(!python_test_file_uses_unittest(pytest_sample));
        assert!(python_test_file_uses_pytest(pytest_sample));
    }

    // 2. Passing unittest.TestCase file executes real tests and preserves owned-workspace instrumentation.
    let instrumented = concat!(
        "def divide(a, b):\n",
        "    print('__COURT_JESTER_TARGET_ENTERED__:divide:1')\n",
        "    return a / b\n",
    );
    let mut pass_opts = base_options(dir.path().to_str(), test.to_str());
    pass_opts.instrumentation_target = target.to_str();
    pass_opts.instrumented_source = Some(instrumented);
    let pass = execute_harness(
        &context,
        HarnessSpec {
            kind: HarnessKind::AuthoritativeTest,
            runtime: HarnessRuntime::Unittest,
            test_adapter: Some(TestAdapter::Unittest),
            source_mode: SourceMode::Python,
            artifact: HarnessArtifact::Existing {
                relative_path: Path::new("tests/test_calc.py").to_path_buf(),
            },
            args: Vec::new(),
            network: NetworkPolicy::Deny,
        },
        pass_opts,
    )
    .await;
    assert_eq!(
        pass.process.exit_code,
        Some(0),
        "stderr: {}",
        pass.process.stderr
    );
    assert!(pass.diagnostics.is_empty(), "{:#?}", pass.diagnostics);
    assert!(
        pass.process
            .stdout
            .contains("__COURT_JESTER_TARGET_ENTERED__:divide:1"),
        "stdout: {}",
        pass.process.stdout
    );
    assert_eq!(
        std::fs::read_to_string(&target).unwrap(),
        "def divide(a, b):\n    return a / b\n"
    );

    // 3. Failing assertion -> TargetCode / AssertionFailure / Gating.
    let fail_test = tests_dir.join("test_fail.py");
    std::fs::write(
        &fail_test,
        concat!(
            "import unittest\n",
            "from pkg.calc import divide\n",
            "class CalcFail(unittest.TestCase):\n",
            "    def test_wrong(self):\n",
            "        self.assertEqual(divide(6, 2), 99)\n",
        ),
    )
    .unwrap();
    let fail = execute_harness(
        &context,
        HarnessSpec {
            kind: HarnessKind::AuthoritativeTest,
            runtime: HarnessRuntime::Unittest,
            test_adapter: Some(TestAdapter::Unittest),
            source_mode: SourceMode::Python,
            artifact: HarnessArtifact::Existing {
                relative_path: Path::new("tests/test_fail.py").to_path_buf(),
            },
            args: Vec::new(),
            network: NetworkPolicy::Deny,
        },
        base_options(dir.path().to_str(), fail_test.to_str()),
    )
    .await;
    assert_ne!(fail.process.exit_code, Some(0));
    assert!(
        fail.diagnostics.iter().any(|d| {
            d.domain == FailureDomain::TargetCode
                && d.kind == FailureKind::AssertionFailure
                && d.impact == DiagnosticImpact::Gating
                && d.message.contains("AssertionError")
        }),
        "{:#?}",
        fail.diagnostics
    );

    // 4. Test-body runtime error -> TargetCode / AssertionFailure / Gating.
    let err_test = tests_dir.join("test_err.py");
    std::fs::write(
        &err_test,
        concat!(
            "import unittest\n",
            "from pkg.calc import divide\n",
            "class CalcErr(unittest.TestCase):\n",
            "    def test_zero(self):\n",
            "        divide(1, 0)\n",
        ),
    )
    .unwrap();
    let err = execute_harness(
        &context,
        HarnessSpec {
            kind: HarnessKind::AuthoritativeTest,
            runtime: HarnessRuntime::Unittest,
            test_adapter: Some(TestAdapter::Unittest),
            source_mode: SourceMode::Python,
            artifact: HarnessArtifact::Existing {
                relative_path: Path::new("tests/test_err.py").to_path_buf(),
            },
            args: Vec::new(),
            network: NetworkPolicy::Deny,
        },
        base_options(dir.path().to_str(), err_test.to_str()),
    )
    .await;
    assert_ne!(err.process.exit_code, Some(0));
    assert!(
        err.diagnostics.iter().any(|d| {
            d.domain == FailureDomain::TargetCode
                && d.kind == FailureKind::AssertionFailure
                && d.impact == DiagnosticImpact::Gating
                && d.message.contains("ZeroDivisionError")
        }),
        "{:#?}",
        err.diagnostics
    );

    // 5. Zero tests -> Environment / HarnessProtocol / Blocking (never silently passes).
    let zero_test = tests_dir.join("test_zero.py");
    std::fs::write(
        &zero_test,
        "import unittest\nclass EmptyChecks(unittest.TestCase):\n    pass\n",
    )
    .unwrap();
    let zero = execute_harness(
        &context,
        HarnessSpec {
            kind: HarnessKind::AuthoritativeTest,
            runtime: HarnessRuntime::Unittest,
            test_adapter: Some(TestAdapter::Unittest),
            source_mode: SourceMode::Python,
            artifact: HarnessArtifact::Existing {
                relative_path: Path::new("tests/test_zero.py").to_path_buf(),
            },
            args: Vec::new(),
            network: NetworkPolicy::Deny,
        },
        base_options(dir.path().to_str(), zero_test.to_str()),
    )
    .await;
    assert!(
        zero.diagnostics.iter().any(|d| {
            d.domain == FailureDomain::Environment
                && d.kind == FailureKind::HarnessProtocol
                && d.impact == DiagnosticImpact::Blocking
                && d.message.contains("0 tests")
        }),
        "{:#?}",
        zero.diagnostics
    );

    // 6. Module import error -> Environment / ModuleLoad / Blocking (never AssertionFailure).
    let import_err_test = tests_dir.join("test_import_err.py");
    std::fs::write(
        &import_err_test,
        "import nonexistent_pkg_for_cj_test_999\nimport unittest\nclass Checks(unittest.TestCase):\n    def test_x(self): pass\n",
    )
    .unwrap();
    let import_err = execute_harness(
        &context,
        HarnessSpec {
            kind: HarnessKind::AuthoritativeTest,
            runtime: HarnessRuntime::Unittest,
            test_adapter: Some(TestAdapter::Unittest),
            source_mode: SourceMode::Python,
            artifact: HarnessArtifact::Existing {
                relative_path: Path::new("tests/test_import_err.py").to_path_buf(),
            },
            args: Vec::new(),
            network: NetworkPolicy::Deny,
        },
        base_options(dir.path().to_str(), import_err_test.to_str()),
    )
    .await;
    assert!(
        import_err.diagnostics.iter().any(|d| {
            d.domain == FailureDomain::Environment
                && d.kind == FailureKind::ModuleLoad
                && d.impact == DiagnosticImpact::Blocking
        }),
        "{:#?}",
        import_err.diagnostics
    );
    assert!(
        !import_err
            .diagnostics
            .iter()
            .any(|d| d.kind == FailureKind::AssertionFailure),
        "{:#?}",
        import_err.diagnostics
    );
}

#[tokio::test]
async fn python_pytest_preserves_ancestor_conftest_files_and_workspace_root_cwd() {
    let dir = tempfile::tempdir().unwrap();
    // Classic Python repo with setup.py (no pyproject.toml), root conftest.py,
    // tests/conftest.py, and nested tests/unit/test_mod.py.
    std::fs::write(
        dir.path().join("setup.py"),
        "from setuptools import setup\n",
    )
    .unwrap();
    std::fs::write(dir.path().join("conftest.py"), "ROOT_FIXTURE = 'root_ok'\n").unwrap();
    let pkg_dir = dir.path().join("pkg");
    let tests_unit_dir = dir.path().join("tests").join("unit");
    std::fs::create_dir_all(&pkg_dir).unwrap();
    std::fs::create_dir_all(&tests_unit_dir).unwrap();
    std::fs::write(pkg_dir.join("__init__.py"), "").unwrap();
    let target = pkg_dir.join("mod.py");
    std::fs::write(&target, "def label(x):\n    return f'val:{x}'\n").unwrap();
    std::fs::write(dir.path().join("tests").join("__init__.py"), "").unwrap();
    std::fs::write(
        dir.path().join("tests").join("conftest.py"),
        "TESTS_FIXTURE = 'tests_ok'\n",
    )
    .unwrap();
    let test = tests_unit_dir.join("test_mod.py");
    std::fs::write(
        &test,
        "from pkg.mod import label\ndef test_label():\n    assert label('a') == 'val:a'\n",
    )
    .unwrap();

    // Workspace-provided pytest runner verifies cwd has root conftest.py and both
    // ancestor conftest.py files were preserved inside the owned snapshot.
    let pytest_pkg = dir.path().join("pytest");
    std::fs::create_dir_all(&pytest_pkg).unwrap();
    std::fs::write(pytest_pkg.join("__init__.py"), "").unwrap();
    std::fs::write(
        pytest_pkg.join("__main__.py"),
        r#"import importlib.util, os, sys
cwd = os.path.realpath(os.getcwd())
path = os.path.realpath(sys.argv[-1])
assert os.path.isfile(os.path.join(cwd, "conftest.py")), f"missing root conftest.py in {cwd}"
assert os.path.isfile(os.path.join(cwd, "tests", "conftest.py")), f"missing tests/conftest.py in {cwd}"
assert os.path.isfile(os.path.join(cwd, "tests", "__init__.py")), f"missing tests/__init__.py in {cwd}"
spec = importlib.util.spec_from_file_location("cj_test_mod", path)
mod = importlib.util.module_from_spec(spec)
spec.loader.exec_module(mod)
mod.test_label()
print("1 passed in 0.01s")
sys.exit(0)
"#,
    )
    .unwrap();

    // Without explicit --project-dir, setup.py anchors workspace_root & target_package_root to repo root.
    let context = resolve_execution_context(ContextRequest {
        invocation_dir: dir.path(),
        explicit_project_dir: None,
        target_file: Some(&target),
        test_file: Some(&test),
        language: Language::Python,
        virtual_file_path: None,
    })
    .unwrap();
    let canonical_root = std::fs::canonicalize(dir.path()).unwrap();
    assert_eq!(context.workspace_root, canonical_root);
    assert_eq!(context.target_package_root, canonical_root);

    let exec = execute_harness(
        &context,
        HarnessSpec {
            kind: HarnessKind::AuthoritativeTest,
            runtime: HarnessRuntime::Pytest,
            test_adapter: Some(TestAdapter::Pytest),
            source_mode: SourceMode::Python,
            artifact: HarnessArtifact::Existing {
                relative_path: Path::new("tests/unit/test_mod.py").to_path_buf(),
            },
            args: Vec::new(),
            network: NetworkPolicy::Deny,
        },
        base_options(None, test.to_str()),
    )
    .await;
    assert_eq!(
        exec.process.exit_code,
        Some(0),
        "stdout: {}\nstderr: {}",
        exec.process.stdout,
        exec.process.stderr
    );
    assert!(exec.diagnostics.is_empty(), "{:#?}", exec.diagnostics);

    // Even when target_package_root is a subdirectory (no setup.py/pyproject.toml at repo root),
    // Pytest launches from workspace_root so root and tests/ conftest.py remain visible.
    std::fs::remove_file(dir.path().join("setup.py")).unwrap();
    let no_marker_ctx = resolve_execution_context(ContextRequest {
        invocation_dir: dir.path(),
        explicit_project_dir: Some(dir.path()),
        target_file: Some(&target),
        test_file: Some(&test),
        language: Language::Python,
        virtual_file_path: None,
    })
    .unwrap();
    assert_eq!(
        no_marker_ctx.target_package_root,
        canonical_root.join("pkg")
    );
    let exec_no_marker = execute_harness(
        &no_marker_ctx,
        HarnessSpec {
            kind: HarnessKind::AuthoritativeTest,
            runtime: HarnessRuntime::Pytest,
            test_adapter: Some(TestAdapter::Pytest),
            source_mode: SourceMode::Python,
            artifact: HarnessArtifact::Existing {
                relative_path: Path::new("tests/unit/test_mod.py").to_path_buf(),
            },
            args: Vec::new(),
            network: NetworkPolicy::Deny,
        },
        base_options(dir.path().to_str(), test.to_str()),
    )
    .await;
    assert_eq!(
        exec_no_marker.process.exit_code,
        Some(0),
        "stdout: {}\nstderr: {}",
        exec_no_marker.process.stdout,
        exec_no_marker.process.stderr
    );
    assert!(
        exec_no_marker.diagnostics.is_empty(),
        "{:#?}",
        exec_no_marker.diagnostics
    );
}

#[tokio::test]
async fn python_django_runtests_and_sympy_bin_test_route_execute_and_mutate() {
    use court_jester::tools::verify::{verify, VerifyOptions};
    use court_jester::types::{
        ComplexityMetric, CoverageGate, ExecuteGate, InferredOracleGate, ReportLevel,
        VerificationVerdict, DEFAULT_PYTHON_DOCKER_IMAGE, DEFAULT_TYPESCRIPT_DOCKER_IMAGE,
    };

    let make_verify_opts = |test_code: &'static str| VerifyOptions {
        test_code: Some(test_code),
        test_source_file: None,
        base_code: None,
        base_source_file: None,
        base_project_dir: None,
        test_runner: TestRunner::Auto,
        tests_only: false,
        test_quality_max_mutants: None,
        complexity_threshold: None,
        complexity_metric: ComplexityMetric::Cyclomatic,
        project_dir: None,
        lint_config_path: None,
        lint_virtual_file_path: None,
        diff: None,
        suppressions: None,
        suppression_source: None,
        auto_seed: true,
        source_file: None,
        output_dir: None,
        report_level: ReportLevel::Full,
        execute_gate: ExecuteGate::All,
        coverage_gate: CoverageGate::ChangedExports,
        inferred_oracle_gate: InferredOracleGate::Advisory,
        runtime_profile: RuntimeProfile::LocalTrusted,
        python_docker_image: DEFAULT_PYTHON_DOCKER_IMAGE,
        typescript_docker_image: DEFAULT_TYPESCRIPT_DOCKER_IMAGE,
        memory_mb: 512,
        network: NetworkPolicy::Deny,
        harness_args: vec![],
    };

    // 1. Django-style repo (`tests/runtests.py` + `tests/test_sqlite.py`)
    let django_dir = tempfile::tempdir().unwrap();
    let app_dir = django_dir.path().join("myweb");
    let tests_dir = django_dir.path().join("tests").join("migrations");
    std::fs::create_dir_all(&app_dir).unwrap();
    std::fs::create_dir_all(&tests_dir).unwrap();
    std::fs::write(app_dir.join("__init__.py"), "").unwrap();
    std::fs::write(
        django_dir.path().join("tests").join("test_sqlite.py"),
        "DEBUG = True\n",
    )
    .unwrap();
    std::fs::write(
        django_dir.path().join("tests").join("runtests.py"),
        concat!(
            "import argparse, os, sys, unittest\n",
            "sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.abspath(__file__))))\n",
            "sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))\n",
            "p = argparse.ArgumentParser()\n",
            "p.add_argument('--verbosity', type=int, default=1)\n",
            "p.add_argument('--parallel', type=int, default=1)\n",
            "p.add_argument('--settings', default='')\n",
            "p.add_argument('labels', nargs='+')\n",
            "ns = p.parse_args()\n",
            "assert ns.settings == 'test_sqlite', f'unexpected settings: {ns.settings}'\n",
            "suite = unittest.TestLoader().loadTestsFromNames(ns.labels)\n",
            "res = unittest.TextTestRunner(verbosity=ns.verbosity).run(suite)\n",
            "sys.exit(0 if res.wasSuccessful() else 1)\n",
        ),
    )
    .unwrap();
    let django_src = app_dir.join("executor.py");
    let django_src_code = concat!(
        "class Executor:\n",
        "    def __init__(self, conn):\n",
        "        self.conn = conn\n",
        "    def should_apply(self, version: int) -> bool:\n",
        "        return version >= self.conn['min_ver']\n",
    );
    std::fs::write(&django_src, django_src_code).unwrap();
    let django_test = tests_dir.join("test_executor.py");
    let django_test_code = concat!(
        "import unittest\n",
        "from myweb.executor import Executor\n",
        "class ExecutorTests(unittest.TestCase):\n",
        "    def test_apply_and_prints_assertion_text(self):\n",
        "        print('simulated nested AssertionError log')\n",
        "        ex = Executor({'min_ver': 5})\n",
        "        self.assertTrue(ex.should_apply(10))\n",
    );
    std::fs::write(&django_test, django_test_code).unwrap();

    let django_ctx = resolve_execution_context(ContextRequest {
        invocation_dir: django_dir.path(),
        explicit_project_dir: Some(django_dir.path()),
        target_file: Some(&django_src),
        test_file: Some(&django_test),
        language: Language::Python,
        virtual_file_path: None,
    })
    .unwrap();
    let django_resolved = resolve_authoritative_runner(
        Language::Python,
        TestRunner::Auto,
        django_test_code,
        &django_ctx,
    );
    assert_eq!(django_resolved.runtime, HarnessRuntime::DjangoRuntests);
    assert_eq!(django_resolved.adapter, Some(TestAdapter::Unittest));

    let django_diff = concat!(
        "diff --git a/myweb/executor.py b/myweb/executor.py\n",
        "--- a/myweb/executor.py\n",
        "+++ b/myweb/executor.py\n",
        "@@ -4,2 +4,2 @@\n",
        "     def should_apply(self, version: int) -> bool:\n",
        "-        return version > self.conn['min_ver']\n",
        "+        return version >= self.conn['min_ver']\n",
    );
    let mut django_opts = make_verify_opts(django_test_code);
    django_opts.project_dir = django_dir.path().to_str();
    django_opts.source_file = django_src.to_str();
    django_opts.test_source_file = django_test.to_str();
    django_opts.diff = Some(django_diff);
    django_opts.test_quality_max_mutants = Some(2);
    let django_report = verify(django_src_code, &Language::Python, django_opts).await;
    assert_eq!(
        django_report.verdict,
        VerificationVerdict::Pass,
        "passing Django runtests printing 'AssertionError' text must pass: {django_report:#?}"
    );
    let django_tq = django_report
        .stages
        .iter()
        .find(|s| s.name == "test_quality")
        .and_then(|s| s.detail.as_ref())
        .expect("django test_quality detail");
    assert_eq!(
        django_tq["baseline_eligible"].as_bool(),
        Some(true),
        "{django_tq:#?}"
    );
    assert_eq!(django_tq["counts"]["planned"].as_u64(), Some(1));
    assert_eq!(django_tq["counts"]["survived"].as_u64(), Some(1));

    // 2. SymPy-style repo (`bin/test -C --verbose <relpath>`)
    let sympy_dir = tempfile::tempdir().unwrap();
    let bin_dir = sympy_dir.path().join("bin");
    let pkg_dir = sympy_dir.path().join("sympkg").join("printing");
    let pkg_tests_dir = pkg_dir.join("tests");
    std::fs::create_dir_all(&bin_dir).unwrap();
    std::fs::create_dir_all(&pkg_tests_dir).unwrap();
    std::fs::write(sympy_dir.path().join("sympkg").join("__init__.py"), "").unwrap();
    std::fs::write(pkg_dir.join("__init__.py"), "").unwrap();
    std::fs::write(
        bin_dir.join("test"),
        concat!(
            "#!/usr/bin/env python3\n",
            "# sympy runtests runner\n",
            "import importlib.util, os, sys\n",
            "sys.stderr.write('sympkg/core/basic.py:3: DeprecationWarning: legacy collections import\\n  from collections import Mapping\\n')\n",
            "top = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))\n",
            "sys.path.insert(0, top)\n",
            "target = [a for a in sys.argv[1:] if not a.startswith('-')][0]\n",
            "spec = importlib.util.spec_from_file_location('sym_t', os.path.join(top, target))\n",
            "mod = importlib.util.module_from_spec(spec)\n",
            "spec.loader.exec_module(mod)\n",
            "passed = failed = 0\n",
            "for name in sorted(dir(mod)):\n",
            "    if name.startswith('test_') and callable(getattr(mod, name)):\n",
            "        try:\n",
            "            getattr(mod, name)()\n",
            "            passed += 1\n",
            "        except Exception as exc:\n",
            "            failed += 1\n",
            "            print(f'___ {target}:{name} ___')\n",
            "            print(f'{type(exc).__name__}: {exc}')\n",
            "print(f'tests finished: {passed} passed, {failed} failed, in 0.01 seconds')\n",
            "if failed:\n",
            "    print('DO *NOT* COMMIT!')\n",
            "    sys.exit(1)\n",
        ),
    )
    .unwrap();
    let sympy_src = pkg_dir.join("latex.py");
    let sympy_src_code =
        "def fmt_limit(n: int) -> str:\n    return 'big' if n >= 10 else 'small'\n";
    std::fs::write(&sympy_src, sympy_src_code).unwrap();
    let sympy_test = pkg_tests_dir.join("test_latex.py");
    let sympy_test_code = concat!(
        "from sympkg.printing.latex import fmt_limit\n",
        "def test_fmt():\n",
        "    assert fmt_limit(10) == 'big'\n",
        "    assert fmt_limit(2) == 'small'\n",
    );
    std::fs::write(&sympy_test, sympy_test_code).unwrap();

    let sympy_ctx = resolve_execution_context(ContextRequest {
        invocation_dir: sympy_dir.path(),
        explicit_project_dir: Some(sympy_dir.path()),
        target_file: Some(&sympy_src),
        test_file: Some(&sympy_test),
        language: Language::Python,
        virtual_file_path: None,
    })
    .unwrap();
    let sympy_resolved = resolve_authoritative_runner(
        Language::Python,
        TestRunner::Auto,
        sympy_test_code,
        &sympy_ctx,
    );
    assert_eq!(sympy_resolved.runtime, HarnessRuntime::SympyTest);
    assert_eq!(sympy_resolved.adapter, Some(TestAdapter::SympyTest));

    let sympy_diff = concat!(
        "diff --git a/sympkg/printing/latex.py b/sympkg/printing/latex.py\n",
        "--- a/sympkg/printing/latex.py\n",
        "+++ b/sympkg/printing/latex.py\n",
        "@@ -1,2 +1,2 @@\n",
        " def fmt_limit(n: int) -> str:\n",
        "-    return 'big' if n > 10 else 'small'\n",
        "+    return 'big' if n >= 10 else 'small'\n",
    );
    let mut sympy_opts = make_verify_opts(sympy_test_code);
    sympy_opts.project_dir = sympy_dir.path().to_str();
    sympy_opts.source_file = sympy_src.to_str();
    sympy_opts.test_source_file = sympy_test.to_str();
    sympy_opts.diff = Some(sympy_diff);
    sympy_opts.test_quality_max_mutants = Some(2);
    let sympy_report = verify(sympy_src_code, &Language::Python, sympy_opts).await;
    assert_eq!(
        sympy_report.verdict,
        VerificationVerdict::Pass,
        "{sympy_report:#?}"
    );
    let sympy_tq = sympy_report
        .stages
        .iter()
        .find(|s| s.name == "test_quality")
        .and_then(|s| s.detail.as_ref())
        .expect("sympy test_quality detail");
    assert_eq!(
        sympy_tq["baseline_eligible"].as_bool(),
        Some(true),
        "{sympy_tq:#?}"
    );
    assert_eq!(sympy_tq["counts"]["planned"].as_u64(), Some(1));
    assert_eq!(sympy_tq["counts"]["killed"].as_u64(), Some(1));

    // Failing SymPy test classifies cleanly as TargetCode / AssertionFailure / Gating.
    let failing_sympy_test = "from sympkg.printing.latex import fmt_limit\ndef test_fmt():\n    assert fmt_limit(10) == 'wrong'\n";
    std::fs::write(&sympy_test, failing_sympy_test).unwrap();
    let mut fail_opts = make_verify_opts(failing_sympy_test);
    fail_opts.project_dir = sympy_dir.path().to_str();
    fail_opts.source_file = sympy_src.to_str();
    fail_opts.test_source_file = sympy_test.to_str();
    fail_opts.diff = Some(sympy_diff);
    let fail_report = verify(sympy_src_code, &Language::Python, fail_opts).await;
    assert_eq!(
        fail_report.verdict,
        VerificationVerdict::Fail,
        "{fail_report:#?}"
    );
    assert!(
        fail_report.diagnostics.iter().any(|d| {
            d.domain == FailureDomain::TargetCode
                && d.kind == FailureKind::AssertionFailure
                && d.impact == DiagnosticImpact::Gating
                && d.message.contains("test_fmt")
                && d.message.contains("AssertionError")
                && !d.message.contains("DeprecationWarning")
        }),
        "{fail_report:#?}"
    );
    let fail_test_stage = fail_report
        .stages
        .iter()
        .find(|s| s.name == "test")
        .expect("sympy fail test stage");
    let fail_msg = fail_test_stage.message.as_deref().unwrap_or("");
    assert!(
        fail_msg.contains("test_fmt") && fail_msg.contains("AssertionError"),
        "expected structured test failure rather than stderr DeprecationWarning noise: {fail_msg}"
    );
    assert!(
        !fail_msg.contains("DeprecationWarning"),
        "warning-only stderr must not drown structured failure message: {fail_msg}"
    );
}

#[tokio::test]
async fn python_src_layout_package_imports_owned_instrumented_copy_for_test_quality() {
    use court_jester::tools::verify::{verify, VerifyOptions};
    use court_jester::types::{
        ComplexityMetric, CoverageGate, ExecuteGate, InferredOracleGate, ReportLevel,
        VerificationVerdict, DEFAULT_PYTHON_DOCKER_IMAGE, DEFAULT_TYPESCRIPT_DOCKER_IMAGE,
    };

    let dir = tempfile::tempdir().unwrap();
    let pkg_dir = dir.path().join("src").join("mypkg");
    let tests_dir = dir.path().join("tests");
    std::fs::create_dir_all(&pkg_dir).unwrap();
    std::fs::create_dir_all(&tests_dir).unwrap();
    std::fs::write(
        dir.path().join("pyproject.toml"),
        "[project]\nname = \"mypkg\"\n",
    )
    .unwrap();
    std::fs::write(pkg_dir.join("__init__.py"), "").unwrap();

    let src_file = pkg_dir.join("calc.py");
    let src_code = concat!(
        "def is_adult(age: int) -> bool:\n",
        "    return age >= 18\n",
    );
    std::fs::write(&src_file, src_code).unwrap();

    let test_file = tests_dir.join("test_calc.py");
    let test_code = concat!(
        "import unittest\n",
        "from mypkg.calc import is_adult\n\n",
        "class CalcTests(unittest.TestCase):\n",
        "    def test_adult(self):\n",
        "        self.assertTrue(is_adult(21))\n",
        "        self.assertFalse(is_adult(12))\n",
    );
    std::fs::write(&test_file, test_code).unwrap();

    let diff = concat!(
        "--- a/src/mypkg/calc.py\n",
        "+++ b/src/mypkg/calc.py\n",
        "@@ -1,2 +1,2 @@\n",
        " def is_adult(age: int) -> bool:\n",
        "-    return age > 18\n",
        "+    return age >= 18\n",
    );
    let opts = VerifyOptions {
        test_code: Some(test_code),
        test_source_file: test_file.to_str(),
        base_code: None,
        base_source_file: None,
        base_project_dir: None,
        test_runner: TestRunner::Auto,
        tests_only: false,
        test_quality_max_mutants: Some(2),
        complexity_threshold: None,
        complexity_metric: ComplexityMetric::Cyclomatic,
        project_dir: dir.path().to_str(),
        lint_config_path: None,
        lint_virtual_file_path: None,
        diff: Some(diff),
        suppressions: None,
        suppression_source: None,
        auto_seed: true,
        source_file: src_file.to_str(),
        output_dir: None,
        report_level: ReportLevel::Full,
        execute_gate: ExecuteGate::All,
        coverage_gate: CoverageGate::ChangedExports,
        inferred_oracle_gate: InferredOracleGate::Advisory,
        runtime_profile: RuntimeProfile::LocalTrusted,
        python_docker_image: DEFAULT_PYTHON_DOCKER_IMAGE,
        typescript_docker_image: DEFAULT_TYPESCRIPT_DOCKER_IMAGE,
        memory_mb: 512,
        network: NetworkPolicy::Deny,
        harness_args: vec![],
    };

    let report = verify(src_code, &Language::Python, opts).await;
    assert_eq!(report.verdict, VerificationVerdict::Pass, "{report:#?}");
    let tq = report
        .stages
        .iter()
        .find(|s| s.name == "test_quality")
        .and_then(|s| s.detail.as_ref())
        .expect("src-layout test_quality detail");
    assert_eq!(tq["baseline_eligible"].as_bool(), Some(true), "{tq:#?}");
    assert_eq!(tq["counts"]["planned"].as_u64(), Some(1));
    assert_eq!(tq["counts"]["survived"].as_u64(), Some(1));
}
