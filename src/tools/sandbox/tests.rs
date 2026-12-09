#[test]
fn docker_instrumentation_preload_preserves_loader_options_and_image_position() {
    for existing in [
        None,
        Some("--experimental-loader=/court-jester/resolver.mjs"),
    ] {
        let mut create = vec![
            "create".into(),
            "-e".into(),
            "HOME=/tmp".into(),
            "image".into(),
        ];
        if let Some(options) = existing {
            super::insert_docker_environment(&mut create, format!("NODE_OPTIONS={options}"));
        }
        super::append_docker_node_preload(&mut create, "/court-jester/instrumentation.cjs");
        assert_eq!(create.last().unwrap(), "image");
        let options = create
            .iter()
            .filter(|value| value.starts_with("NODE_OPTIONS="))
            .collect::<Vec<_>>();
        assert_eq!(options.len(), 1);
        assert!(options[0].ends_with("--require=/court-jester/instrumentation.cjs"));
        if let Some(existing) = existing {
            assert!(options[0].contains(existing));
        }
        assert!(create.iter().any(|value| value == "HOME=/tmp"));
    }
}
#[cfg(target_os = "macos")]
use super::docker_runtime_user;
use super::{
    active_python_env_bins, configure_docker_node_loader, configure_docker_typescript_loader,
    copy_materialization_tree, create_network_guard, create_node_package_resolver,
    docker_dependency_mapping, docker_image_for_harness, docker_path_mapping,
    docker_project_module_path, harness_diagnostics, harness_extension_compatible,
    has_typescript_type_only_relative_imports, insert_docker_environment,
    isolated_typescript_barrel_redirects, python_thread_env_vars,
    resolve_typescript_runtime_reexport, test_runners::extract_pytest_failure_excerpt,
    typescript_virtual_type_imports, uv_python_runtime, virtual_env_bin, vitest_project_entrypoint,
    which_binary,
};
use crate::types::{
    DiagnosticComponent, DiagnosticImpact, ExecutionContext, ExecutionLimits, ExecutionResult,
    FailureDomain, FailureKind, NetworkPolicy, RuntimeProfile, SourceContext, SourceMode,
    TestAdapter,
};

#[test]
fn default_typescript_image_selects_bun_for_bun_harnesses() {
    assert_eq!(
        docker_image_for_harness(
            crate::types::DEFAULT_TYPESCRIPT_DOCKER_IMAGE,
            &crate::types::HarnessRuntime::BunTest,
        ),
        crate::types::DEFAULT_BUN_DOCKER_IMAGE
    );
    assert_eq!(
        docker_image_for_harness(
            "custom-typescript:latest",
            &crate::types::HarnessRuntime::BunTest,
        ),
        "custom-typescript:latest"
    );
    assert_eq!(
        docker_image_for_harness(
            crate::types::DEFAULT_TYPESCRIPT_DOCKER_IMAGE,
            &crate::types::HarnessRuntime::NodeScript,
        ),
        crate::types::DEFAULT_TYPESCRIPT_DOCKER_IMAGE
    );
}

#[cfg(target_os = "macos")]
#[test]
fn docker_node_dependency_bind_uses_read_only_root_access_on_macos() {
    assert_eq!(docker_runtime_user(true), "0:0");
    assert_ne!(docker_runtime_user(false), "0:0");
}

#[cfg(target_os = "macos")]
#[test]
fn isolated_runtime_temporary_directories_use_docker_shared_home() {
    let Some(home) = std::env::var_os("HOME").filter(|home| !home.is_empty()) else {
        return;
    };
    let directory = super::runtime_tempdir(RuntimeProfile::Isolated).unwrap();
    let expected_parent =
        std::path::PathBuf::from(home).join("Library/Caches/court-jester/runtime");

    assert!(directory.path().starts_with(expected_parent));
    assert!(directory.path().is_dir());
}

#[cfg(target_os = "macos")]
#[test]
fn isolated_standalone_temporary_directories_use_docker_shared_home() {
    let Some(home) = std::env::var_os("HOME").filter(|home| !home.is_empty()) else {
        return;
    };
    let directory = super::standalone_runtime_tempdir(RuntimeProfile::Isolated).unwrap();
    let expected_parent =
        std::path::PathBuf::from(home).join("Library/Caches/court-jester/runtime");

    assert!(directory.path().starts_with(expected_parent));
    assert!(directory.path().is_dir());
}

#[test]
fn typescript_loader_supplies_json_module_semantics_without_import_attributes() {
    let project = tempfile::tempdir().unwrap();
    let entrypoint = project.path().join("entry.mjs");
    let data = project.path().join("tenant.json");
    let typescript = project.path().join("typescript.mjs");
    std::fs::write(
        &entrypoint,
        "import tenant from './tenant.json';\nconsole.log(tenant.marker);\n",
    )
    .unwrap();
    std::fs::write(&data, r#"{"marker":"loader-json-ok"}"#).unwrap();
    std::fs::write(
        &typescript,
        "export default { findConfigFile() {}, sys: {}, ModuleKind: {}, ScriptTarget: {}, ModuleResolutionKind: {}, ImportsNotUsedAsValues: {}, transpileModule(source) { return { outputText: source }; } };\n",
    )
    .unwrap();
    let guard = create_network_guard(RuntimeProfile::LocalTrusted, None).unwrap();

    let output = std::process::Command::new("node")
        .arg("--no-warnings")
        .arg("--experimental-loader")
        .arg(&guard.typescript_loader)
        .arg(&entrypoint)
        .env("COURT_JESTER_TYPESCRIPT_MODULE", &typescript)
        .output()
        .unwrap();

    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&output.stdout).trim(),
        "loader-json-ok"
    );
}

#[test]
fn combined_project_loaders_preserve_nested_json_without_import_attributes() {
    let project = tempfile::tempdir().unwrap();
    let overlay = project.path().join("overlay");
    let entrypoint = overlay.join("packages/app/entry.mjs");
    let nested_module = overlay.join("packages/config/index.mjs");
    let data = overlay.join("packages/config/tenant.json");
    let typescript = project.path().join("typescript.mjs");
    for path in [&entrypoint, &nested_module, &data, &typescript] {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    }
    std::fs::write(
        &entrypoint,
        "import { marker } from '../config/index.mjs';\nconsole.log(marker);\n",
    )
    .unwrap();
    std::fs::write(
        &nested_module,
        "import tenant from './tenant.json';\nexport const marker = tenant.marker;\n",
    )
    .unwrap();
    std::fs::write(&data, r#"{"marker":"nested-loader-json-ok"}"#).unwrap();
    std::fs::write(
        &typescript,
        "export default { findConfigFile() {}, sys: {}, ModuleKind: {}, ScriptTarget: {}, ModuleResolutionKind: {}, ImportsNotUsedAsValues: {}, transpileModule(source) { return { outputText: source }; } };\n",
    )
    .unwrap();
    let resolver = create_node_package_resolver(RuntimeProfile::LocalTrusted).unwrap();
    let guard = create_network_guard(RuntimeProfile::LocalTrusted, None).unwrap();

    let output = std::process::Command::new("node")
        .arg("--no-warnings")
        .arg("--experimental-loader")
        .arg(&guard.typescript_loader)
        .arg("--experimental-loader")
        .arg(&resolver.loader)
        .arg(&entrypoint)
        .env("COURT_JESTER_TYPESCRIPT_MODULE", &typescript)
        .env("COURT_JESTER_NODE_RESOLUTION_MODE", "generated")
        .env("COURT_JESTER_NODE_OVERLAY_ROOT", &overlay)
        .env("COURT_JESTER_NODE_SOURCE_ROOT", &overlay)
        .env(
            "COURT_JESTER_NODE_TARGET_ROOT",
            overlay.join("packages/app"),
        )
        .env(
            "COURT_JESTER_NODE_OVERLAY_TARGET_ROOT",
            overlay.join("packages/app"),
        )
        .env("COURT_JESTER_NODE_GENERATED_ARTIFACT", &entrypoint)
        .output()
        .unwrap();

    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&output.stdout).trim(),
        "nested-loader-json-ok"
    );
}

#[cfg(unix)]
#[test]
fn vitest_project_entrypoint_uses_manifest_ownership_for_npm_alias() {
    let dir = tempfile::tempdir().unwrap();
    let node_modules = dir.path().join("node_modules");
    let package_dir = node_modules.join("vitest-alias");
    let tool_dir = node_modules.join(".bin");
    std::fs::create_dir_all(package_dir.join("dist")).unwrap();
    std::fs::create_dir_all(&tool_dir).unwrap();
    std::fs::write(
        package_dir.join("package.json"),
        r#"{"name":"vitest","version":"3.2.4","bin":{"vitest":"./dist/vitest.mjs"}}"#,
    )
    .unwrap();
    std::fs::write(package_dir.join("dist/vitest.mjs"), "process.exit(0);\n").unwrap();
    let launcher = tool_dir.join("vitest");
    std::os::unix::fs::symlink("../vitest-alias/dist/vitest.mjs", &launcher).unwrap();

    let (entrypoint, legacy_threads) = vitest_project_entrypoint(&launcher).unwrap();

    assert_eq!(
        entrypoint,
        std::fs::canonicalize(package_dir.join("dist/vitest.mjs")).unwrap()
    );
    assert!(!legacy_threads);

    std::fs::write(
        package_dir.join("package.json"),
        r#"{"name":"not-vitest","version":"3.2.4","bin":{"vitest":"./dist/vitest.mjs"}}"#,
    )
    .unwrap();
    assert!(
        vitest_project_entrypoint(&launcher).is_err(),
        "the manifest name must establish Vitest package ownership"
    );
}

#[test]
fn vitest_pretty_printed_json_failure_is_a_target_assertion() {
    let process = ExecutionResult {
        stdout: r#"{
  "testResults": [
{
  "assertionResults": [
    {
      "status": "failed"
    }
  ]
}
  ]
}"#
        .into(),
        stderr: String::new(),
        exit_code: Some(1),
        duration_ms: 1,
        timed_out: false,
        memory_error: false,
        termination: None,
        diagnostics: Vec::new(),
    };
    let limits = ExecutionLimits {
        timeout_seconds: 1.0,
        memory_mb: 128,
        runtime_profile: RuntimeProfile::LocalTrusted,
        network_policy: NetworkPolicy::Allow,
    };

    let diagnostics = harness_diagnostics(Some(TestAdapter::VitestJson), &process, &limits);

    assert_eq!(diagnostics.len(), 1, "{diagnostics:#?}");
    assert_eq!(diagnostics[0].domain, FailureDomain::TargetCode);
    assert_eq!(diagnostics[0].kind, FailureKind::AssertionFailure);
    assert_eq!(
        diagnostics[0].component,
        DiagnosticComponent::AuthoritativeTestRunner
    );
    assert_eq!(diagnostics[0].impact, DiagnosticImpact::Gating);

    let logged_process = ExecutionResult {
        stdout: format!(
            "setup log before reporter\n{}\nwarning after reporter",
            process.stdout
        ),
        ..process.clone()
    };
    for adapter in [TestAdapter::VitestJson, TestAdapter::JestJson] {
        let diagnostics = harness_diagnostics(Some(adapter), &logged_process, &limits);
        assert_eq!(diagnostics.len(), 1, "{diagnostics:#?}");
        assert_eq!(diagnostics[0].domain, FailureDomain::TargetCode);
        assert_eq!(diagnostics[0].kind, FailureKind::AssertionFailure);
        assert_eq!(diagnostics[0].impact, DiagnosticImpact::Gating);
    }

    for stdout in ["not json", r#"{"message":"runner crashed"}"#] {
        let non_result = ExecutionResult {
            stdout: stdout.into(),
            ..process.clone()
        };
        let diagnostics = harness_diagnostics(Some(TestAdapter::VitestJson), &non_result, &limits);

        assert_eq!(diagnostics.len(), 1, "{diagnostics:#?}");
        assert_eq!(diagnostics[0].domain, FailureDomain::VerifierHarness);
        assert_eq!(diagnostics[0].kind, FailureKind::HarnessProtocol);
        assert_eq!(diagnostics[0].impact, DiagnosticImpact::Blocking);
    }
}
#[test]
fn vitest_spawn_policy_denial_is_environmental_but_ordinary_assertions_are_target_code() {
    let reporter_output = |message: &str| {
        serde_json::json!({
            "numTotalTestSuites": 1,
            "numFailedTestSuites": 1,
            "numTotalTests": 1,
            "numFailedTests": 1,
            "success": false,
            "testResults": [{
                "assertionResults": [{
                    "status": "failed",
                    "failureMessages": [message],
                }],
                "status": "failed",
                "message": message,
            }],
        })
        .to_string()
    };
    let process = |message: &str| ExecutionResult {
        stdout: reporter_output(message),
        stderr: String::new(),
        exit_code: Some(1),
        duration_ms: 1,
        timed_out: false,
        memory_error: false,
        termination: None,
        diagnostics: Vec::new(),
    };
    let limits = ExecutionLimits {
        timeout_seconds: 1.0,
        memory_mb: 128,
        runtime_profile: RuntimeProfile::LocalTrusted,
        network_policy: NetworkPolicy::Deny,
    };

    let denied = harness_diagnostics(
        Some(TestAdapter::VitestJson),
        &process("pdf-inspector process could not be started: court-jester process spawn denied"),
        &limits,
    );
    assert_eq!(denied.len(), 1, "{denied:#?}");
    assert_eq!(denied[0].domain, FailureDomain::Environment);
    assert_eq!(denied[0].kind, FailureKind::ProcessSpawnDenied);
    assert_eq!(denied[0].component, DiagnosticComponent::Sandbox);
    assert_eq!(denied[0].impact, DiagnosticImpact::Blocking);

    let assertion = harness_diagnostics(
        Some(TestAdapter::VitestJson),
        &process("AssertionError: expected 1 to be 2"),
        &limits,
    );
    assert_eq!(assertion.len(), 1, "{assertion:#?}");
    assert_eq!(assertion[0].domain, FailureDomain::TargetCode);
    assert_eq!(assertion[0].kind, FailureKind::AssertionFailure);
    assert_eq!(assertion[0].impact, DiagnosticImpact::Gating);
}

#[test]
fn node_tap_preserves_child_policy_diagnostics_without_assertion_promotion() {
    let limits = ExecutionLimits {
        timeout_seconds: 1.0,
        memory_mb: 128,
        runtime_profile: RuntimeProfile::LocalTrusted,
        network_policy: NetworkPolicy::Deny,
    };
    for (message, expected) in [
        (
            "court-jester process spawn denied",
            FailureKind::ProcessSpawnDenied,
        ),
        (
            "court-jester network access denied",
            FailureKind::NetworkDenied,
        ),
        ("ordinary assertion failure", FailureKind::AssertionFailure),
    ] {
        let process = ExecutionResult {
            stdout: format!("TAP version 13\n# Error: {message}\nnot ok 1 - entrypoint\n"),
            stderr: String::new(),
            exit_code: Some(1),
            duration_ms: 1,
            timed_out: false,
            memory_error: false,
            termination: None,
            diagnostics: vec![],
        };
        let diagnostics = harness_diagnostics(Some(TestAdapter::NodeTap), &process, &limits);
        assert_eq!(diagnostics.len(), 1, "{diagnostics:#?}");
        assert_eq!(diagnostics[0].kind, expected);
        assert_eq!(
            diagnostics[0].impact,
            if expected == FailureKind::AssertionFailure {
                DiagnosticImpact::Gating
            } else {
                DiagnosticImpact::Blocking
            }
        );
        assert!(harness_diagnostics(Some(TestAdapter::Opaque), &process, &limits).is_empty());
        assert!(
            process.stderr.is_empty(),
            "transport decoding must not rewrite recorded raw streams"
        );
    }
}

#[test]
fn vitest_initialization_exception_without_collected_tests_is_environmental() {
    let process = ExecutionResult {
        stdout: r#"{
  "numTotalTestSuites": 1,
  "numFailedTestSuites": 1,
  "numTotalTests": 0,
  "numFailedTests": 0,
  "success": false,
  "testResults": [
{
  "assertionResults": [],
  "status": "passed",
  "message": "Cannot read properties of undefined (reading 'customEqualityTesters')",
  "name": "/workspace/packages/app/src/example.test.ts"
}
  ]
}"#
        .into(),
        stderr: String::new(),
        exit_code: Some(1),
        duration_ms: 1,
        timed_out: false,
        memory_error: false,
        termination: None,
        diagnostics: Vec::new(),
    };
    let limits = ExecutionLimits {
        timeout_seconds: 1.0,
        memory_mb: 128,
        runtime_profile: RuntimeProfile::Isolated,
        network_policy: NetworkPolicy::Deny,
    };

    let diagnostics = harness_diagnostics(Some(TestAdapter::VitestJson), &process, &limits);

    assert_eq!(diagnostics.len(), 1, "{diagnostics:#?}");
    assert_eq!(diagnostics[0].domain, FailureDomain::Environment);
    assert_eq!(diagnostics[0].kind, FailureKind::ModuleLoad);
    assert_eq!(diagnostics[0].component, DiagnosticComponent::ModuleLoader);
    assert_eq!(diagnostics[0].impact, DiagnosticImpact::Blocking);
    assert!(diagnostics[0].message.contains("customEqualityTesters"));
}

#[test]
fn vitest_missing_global_after_config_fallback_is_environmental_only() {
    let process = ExecutionResult {
        stdout: r#"{
  "numTotalTestSuites": 1,
  "numFailedTestSuites": 1,
  "numTotalTests": 0,
  "numFailedTests": 0,
  "success": false,
  "testResults": [{
"assertionResults": [],
"status": "failed",
"message": "ReferenceError: describe is not defined\n    at /workspace/packages/utils/src/featureFlags.test.ts:3:1",
"name": "/workspace/packages/utils/src/featureFlags.test.ts"
  }]
}"#
        .into(),
        stderr: "court-jester project config requires a host-incompatible native dependency; retrying without project config\n".into(),
        exit_code: Some(1),
        duration_ms: 1,
        timed_out: false,
        memory_error: false,
        termination: None,
        diagnostics: Vec::new(),
    };
    let limits = ExecutionLimits {
        timeout_seconds: 1.0,
        memory_mb: 128,
        runtime_profile: RuntimeProfile::Isolated,
        network_policy: NetworkPolicy::Deny,
    };

    let diagnostics = harness_diagnostics(Some(TestAdapter::VitestJson), &process, &limits);

    assert_eq!(diagnostics.len(), 1, "{diagnostics:#?}");
    assert_eq!(diagnostics[0].domain, FailureDomain::Environment);
    assert_eq!(diagnostics[0].kind, FailureKind::ModuleLoad);
    assert_eq!(diagnostics[0].component, DiagnosticComponent::ModuleLoader);
    assert_eq!(diagnostics[0].impact, DiagnosticImpact::Blocking);
    assert!(diagnostics[0].message.contains("describe is not defined"));
    assert!(diagnostics.iter().all(|diagnostic| {
        diagnostic.domain != FailureDomain::TargetCode
            && diagnostic.kind != FailureKind::AssertionFailure
            && diagnostic.impact != DiagnosticImpact::Gating
    }));

    let non_vitest = harness_diagnostics(Some(TestAdapter::JestJson), &process, &limits);
    assert_eq!(non_vitest.len(), 1, "{non_vitest:#?}");
    assert_eq!(non_vitest[0].domain, FailureDomain::Environment);
    assert_eq!(non_vitest[0].kind, FailureKind::ModuleLoad);
    assert_eq!(non_vitest[0].impact, DiagnosticImpact::Blocking);
}

#[test]
fn zero_test_transform_failure_is_environmental() {
    let process = ExecutionResult {
        stdout: r#"{
  "numTotalTestSuites": 1,
  "numFailedTestSuites": 1,
  "numTotalTests": 0,
  "numFailedTests": 0,
  "success": false,
  "testResults": [{
"assertionResults": [],
"status": "failed",
"message": "failed to resolve \"extends\":\"./.nuxt/tsconfig.json\" in /workspace/apps/client-app/tsconfig.json",
"name": "/workspace/packages/db-entities/src/ProductConfiguration.test.ts"
  }]
}"#
        .into(),
        stderr: String::new(),
        exit_code: Some(1),
        duration_ms: 1,
        timed_out: false,
        memory_error: false,
        termination: None,
        diagnostics: Vec::new(),
    };
    let limits = ExecutionLimits {
        timeout_seconds: 1.0,
        memory_mb: 128,
        runtime_profile: RuntimeProfile::Isolated,
        network_policy: NetworkPolicy::Deny,
    };

    let diagnostics = harness_diagnostics(Some(TestAdapter::VitestJson), &process, &limits);

    assert_eq!(diagnostics.len(), 1, "{diagnostics:#?}");
    assert_eq!(diagnostics[0].domain, FailureDomain::Environment);
    assert_eq!(diagnostics[0].kind, FailureKind::ModuleLoad);
    assert_eq!(diagnostics[0].impact, DiagnosticImpact::Blocking);
}

#[test]
fn dependency_permission_error_is_environmental_and_preserves_path() {
    let inaccessible = "/court-jester/dependencies/node_modules/.pnpm/tinypool/dist/worker.js";
    let process = ExecutionResult {
        stdout: r#"{
  "numTotalTestSuites": 1,
  "numFailedTestSuites": 1,
  "numTotalTests": 1,
  "numFailedTests": 1,
  "success": false,
  "testResults": [{
"assertionResults": [{"status": "failed"}],
"status": "failed",
"message": "dependency import failed"
  }]
}"#
        .into(),
        stderr: format!("Error: EACCES: permission denied, open '{inaccessible}'"),
        exit_code: Some(1),
        duration_ms: 1,
        timed_out: false,
        memory_error: false,
        termination: None,
        diagnostics: Vec::new(),
    };
    let limits = ExecutionLimits {
        timeout_seconds: 1.0,
        memory_mb: 128,
        runtime_profile: RuntimeProfile::Isolated,
        network_policy: NetworkPolicy::Deny,
    };

    let diagnostics = harness_diagnostics(Some(TestAdapter::VitestJson), &process, &limits);

    assert_eq!(diagnostics.len(), 1, "{diagnostics:#?}");
    assert_eq!(diagnostics[0].domain, FailureDomain::Environment);
    assert_eq!(diagnostics[0].kind, FailureKind::ModuleLoad);
    assert_eq!(diagnostics[0].component, DiagnosticComponent::ModuleLoader);
    assert_eq!(diagnostics[0].impact, DiagnosticImpact::Blocking);
    assert!(diagnostics[0].message.contains(inaccessible));
}

#[test]
fn generated_harness_resolver_prefers_target_owned_package_over_ambient_ancestor() {
    let directory = tempfile::tempdir().unwrap();
    let target_root = directory.path().join("target-package");
    let project_mirror = directory.path().join("generated-project-mirror");
    let ambient_package = directory.path().join("node_modules/fixture-package");
    let target_package = target_root.join("node_modules/fixture-package");
    let harness = project_mirror.join(".court-jester/generated/execute.mjs");
    std::fs::create_dir_all(&ambient_package).unwrap();
    std::fs::create_dir_all(&target_package).unwrap();
    std::fs::create_dir_all(harness.parent().unwrap()).unwrap();
    for package in [&ambient_package, &target_package] {
        std::fs::write(
            package.join("package.json"),
            r#"{"name":"fixture-package","type":"module","exports":"./index.js"}"#,
        )
        .unwrap();
    }
    std::fs::write(
        ambient_package.join("index.js"),
        "export const marker = 'ambient-ancestor';\n",
    )
    .unwrap();
    std::fs::write(
        target_package.join("index.js"),
        "export const marker = 'target-owned';\n",
    )
    .unwrap();
    std::fs::write(
        &harness,
        "import { marker } from 'fixture-package';\nconsole.log(marker);\n",
    )
    .unwrap();

    let resolver = create_node_package_resolver(RuntimeProfile::LocalTrusted).unwrap();
    let output = std::process::Command::new("node")
        .arg("--no-warnings")
        .arg("--experimental-loader")
        .arg(&resolver.loader)
        .arg(&harness)
        .env("COURT_JESTER_NODE_RESOLUTION_MODE", "generated")
        .env("COURT_JESTER_NODE_OVERLAY_ROOT", &project_mirror)
        .env("COURT_JESTER_NODE_SOURCE_ROOT", directory.path())
        .env("COURT_JESTER_NODE_TARGET_ROOT", &target_root)
        .env("COURT_JESTER_NODE_OVERLAY_TARGET_ROOT", &project_mirror)
        .env("COURT_JESTER_NODE_GENERATED_ARTIFACT", &harness)
        .output()
        .unwrap();

    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&output.stdout).trim(),
        "target-owned",
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}
#[cfg(unix)]
#[test]
fn resolver_supports_extensionless_workspace_package_subpaths_from_dependencies() {
    let directory = tempfile::tempdir().unwrap();
    let workspace = directory.path().join("workspace");
    let overlay = directory.path().join("overlay");
    let ai_package = workspace.join("packages/ai-workflows");
    let db_package = workspace.join("packages/db-entities");
    let entrypoint = ai_package.join("src/entry.mjs");
    let dependency = db_package.join("src/marketplace/AnonymousSearchSession.mjs");
    let package_link = ai_package.join("node_modules/@fixture/db-entities");
    std::fs::create_dir_all(entrypoint.parent().unwrap()).unwrap();
    std::fs::create_dir_all(dependency.parent().unwrap()).unwrap();
    std::fs::create_dir_all(package_link.parent().unwrap()).unwrap();
    std::fs::create_dir_all(&overlay).unwrap();
    std::fs::write(
        &entrypoint,
        "import { marker } from '@fixture/db-entities/src/marketplace/AnonymousSearchSession';\nconsole.log(marker);\n",
    )
    .unwrap();
    std::fs::write(
        &dependency,
        "export const marker = 'workspace-subpath-ok';\n",
    )
    .unwrap();
    std::os::unix::fs::symlink(&db_package, &package_link).unwrap();
    let resolver = create_node_package_resolver(RuntimeProfile::LocalTrusted).unwrap();

    let output = std::process::Command::new("node")
        .arg("--no-warnings")
        .arg("--experimental-loader")
        .arg(&resolver.loader)
        .arg(&entrypoint)
        .env("COURT_JESTER_NODE_RESOLUTION_MODE", "generated")
        .env("COURT_JESTER_NODE_OVERLAY_ROOT", &overlay)
        .env("COURT_JESTER_NODE_SOURCE_ROOT", &workspace)
        .env("COURT_JESTER_NODE_TARGET_ROOT", &ai_package)
        .env("COURT_JESTER_NODE_OVERLAY_TARGET_ROOT", &overlay)
        .env(
            "COURT_JESTER_NODE_GENERATED_ARTIFACT",
            overlay.join("generated.mjs"),
        )
        .output()
        .unwrap();

    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&output.stdout).trim(),
        "workspace-subpath-ok"
    );
}

#[test]
fn resolver_preserves_package_exports_for_workspace_dependencies() {
    let directory = tempfile::tempdir().unwrap();
    let workspace = directory.path().join("workspace");
    let overlay = directory.path().join("overlay");
    let package = workspace.join("packages/provider");
    let dependency = package.join("node_modules/eventsource-parser");
    let entrypoint = package.join("src/entry.mjs");
    std::fs::create_dir_all(entrypoint.parent().unwrap()).unwrap();
    std::fs::create_dir_all(dependency.join("dist")).unwrap();
    std::fs::create_dir_all(&overlay).unwrap();
    std::fs::write(
        &entrypoint,
        "import { marker } from 'eventsource-parser/stream';\nconsole.log(marker);\n",
    )
    .unwrap();
    std::fs::write(
        dependency.join("package.json"),
        r#"{"type":"module","exports":{"./stream":{"import":"./dist/stream.js"}}}"#,
    )
    .unwrap();
    std::fs::write(
        dependency.join("stream.js"),
        "export const marker = 'incorrect-compatibility-shim';\n",
    )
    .unwrap();
    std::fs::write(
        dependency.join("dist/stream.js"),
        "export const marker = 'package-exports-ok';\n",
    )
    .unwrap();
    let resolver = create_node_package_resolver(RuntimeProfile::LocalTrusted).unwrap();

    let output = std::process::Command::new("node")
        .arg("--no-warnings")
        .arg("--experimental-loader")
        .arg(&resolver.loader)
        .arg(&entrypoint)
        .env("COURT_JESTER_NODE_RESOLUTION_MODE", "generated")
        .env("COURT_JESTER_NODE_OVERLAY_ROOT", &overlay)
        .env("COURT_JESTER_NODE_SOURCE_ROOT", &workspace)
        .env("COURT_JESTER_NODE_TARGET_ROOT", &package)
        .env("COURT_JESTER_NODE_OVERLAY_TARGET_ROOT", &overlay)
        .env(
            "COURT_JESTER_NODE_GENERATED_ARTIFACT",
            overlay.join("generated.mjs"),
        )
        .output()
        .unwrap();

    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&output.stdout).trim(),
        "package-exports-ok"
    );
}

#[test]
fn node_dependency_loader_retries_transient_access_denial() {
    let directory = tempfile::tempdir().unwrap();
    let workspace = directory.path().join("workspace");
    let dependency = workspace.join("node_modules/transient-dependency/index.mjs");
    let harness = workspace.join("harness.mjs");
    let flaky_loader = directory.path().join("flaky-loader.mjs");
    let attempt_counter = directory.path().join("attempts");
    std::fs::create_dir_all(dependency.parent().unwrap()).unwrap();
    std::fs::write(&dependency, "export const marker = 'readable';\n").unwrap();
    std::fs::write(
        &harness,
        "import { marker } from './node_modules/transient-dependency/index.mjs';\nconsole.log(marker);\n",
    )
    .unwrap();
    std::fs::write(
        &flaky_loader,
        r#"
import fs from "node:fs";
export async function load(url, context, nextLoad) {
  if (!url.endsWith("/transient-dependency/index.mjs")) {
return nextLoad(url, context);
  }
  const counter = process.env.COURT_JESTER_FLAKY_COUNTER;
  const attempt = fs.existsSync(counter) ? Number(fs.readFileSync(counter, "utf8")) : 0;
  if (attempt < 2) {
fs.writeFileSync(counter, String(attempt + 1));
const error = new Error(`EACCES: permission denied, open '${url}'`);
error.code = "EACCES";
throw error;
  }
  return nextLoad(url, context);
}
"#,
    )
    .unwrap();

    let resolver = create_node_package_resolver(RuntimeProfile::LocalTrusted).unwrap();
    let output = std::process::Command::new("node")
        .arg("--no-warnings")
        .arg("--experimental-loader")
        .arg(&flaky_loader)
        .arg("--experimental-loader")
        .arg(&resolver.loader)
        .arg(&harness)
        .env("COURT_JESTER_FLAKY_COUNTER", &attempt_counter)
        .env("COURT_JESTER_NODE_RESOLUTION_MODE", "existing")
        .env("COURT_JESTER_NODE_OVERLAY_ROOT", &workspace)
        .env("COURT_JESTER_NODE_SOURCE_ROOT", &workspace)
        .env("COURT_JESTER_NODE_TARGET_ROOT", &workspace)
        .env("COURT_JESTER_NODE_OVERLAY_TARGET_ROOT", &workspace)
        .env("COURT_JESTER_NODE_GENERATED_ARTIFACT", &harness)
        .output()
        .unwrap();

    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), "readable");
    assert_eq!(std::fs::read_to_string(attempt_counter).unwrap(), "2");
}

#[cfg(unix)]
#[test]
fn docker_paths_accept_lexical_alias_for_generated_overlay() {
    let directory = tempfile::tempdir().unwrap();
    let source_root = directory.path().join("source");
    let alias_root = directory.path().join("alias");
    std::fs::create_dir(&source_root).unwrap();
    std::os::unix::fs::symlink(&source_root, &alias_root).unwrap();
    let artifact = alias_root.join(".court-jester/doctor.py");
    std::fs::create_dir_all(artifact.parent().unwrap()).unwrap();
    std::fs::write(&artifact, "print('ok')\n").unwrap();

    let mapping = docker_path_mapping(&alias_root, &alias_root, &artifact, &alias_root).unwrap();

    assert_eq!(mapping.project_root, alias_root);
    assert_eq!(
        mapping.container_artifact,
        std::path::Path::new("/workspace/.court-jester/doctor.py")
    );
    assert_eq!(mapping.container_cwd, std::path::Path::new("/workspace"));
}

#[cfg(unix)]
#[test]
fn docker_paths_reject_artifact_symlink_escape() {
    let directory = tempfile::tempdir().unwrap();
    let source_root = directory.path().join("source");
    let outside_root = directory.path().join("outside");
    std::fs::create_dir(&source_root).unwrap();
    std::fs::create_dir(&outside_root).unwrap();
    let source_root = std::fs::canonicalize(source_root).unwrap();
    let outside_root = std::fs::canonicalize(outside_root).unwrap();
    std::fs::write(outside_root.join("doctor.py"), "print('escaped')\n").unwrap();
    std::os::unix::fs::symlink(&outside_root, source_root.join("escaped")).unwrap();
    let artifact = source_root.join("escaped/doctor.py");

    let error =
        docker_path_mapping(&source_root, &source_root, &artifact, &source_root).unwrap_err();

    assert_eq!(
        error,
        "docker harness artifact is outside the project mirror"
    );
}

#[test]
fn docker_dependencies_share_one_workspace_topology() {
    let directory = tempfile::tempdir().unwrap();
    let workspace = directory.path().join("workspace");
    let package = workspace.join("packages/app");
    std::fs::create_dir_all(package.join("node_modules")).unwrap();
    std::fs::create_dir_all(
        workspace.join("node_modules/.pnpm/example@1.0.0/node_modules/example"),
    )
    .unwrap();

    let mapping =
        docker_dependency_mapping(&workspace, &[package.clone(), workspace.clone()]).unwrap();

    assert_eq!(
        mapping.workspace_root,
        std::fs::canonicalize(&workspace).unwrap()
    );
    assert_eq!(
        mapping.container_roots,
        vec![
            "/court-jester/dependencies/packages/app".to_string(),
            "/court-jester/dependencies".to_string(),
        ]
    );
    assert_eq!(
        mapping.node_paths,
        vec![
            "/court-jester/dependencies/packages/app/node_modules".to_string(),
            "/court-jester/dependencies/node_modules".to_string(),
        ]
    );
    assert_eq!(
        mapping.node_bin_paths,
        vec![
            "/court-jester/dependencies/packages/app/node_modules/.bin".to_string(),
            "/court-jester/dependencies/node_modules/.bin".to_string(),
        ]
    );
}
#[test]
fn typescript_source_mode_accepts_module_extensions() {
    for path in [
        "target.ts",
        "target.mts",
        "target.cts",
        "target.js",
        "target.mjs",
        "target.cjs",
    ] {
        assert!(
            harness_extension_compatible(std::path::Path::new(path), SourceMode::TypeScript),
            "{path}"
        );
    }
    assert!(!harness_extension_compatible(
        std::path::Path::new("target.py"),
        SourceMode::TypeScript
    ));
}

#[test]
fn docker_project_module_path_prefers_package_local_dependency() {
    let directory = tempfile::tempdir().unwrap();
    let workspace = directory.path().join("workspace");
    let package = workspace.join("packages/app");
    let package_module = package.join("node_modules/vitest/dist/node.mjs");
    let workspace_module = workspace.join("node_modules/vitest/dist/node.mjs");
    for module in [&package_module, &workspace_module] {
        std::fs::create_dir_all(module.parent().unwrap()).unwrap();
        std::fs::write(module, "export const marker = true;\n").unwrap();
    }

    let module_path = docker_project_module_path(
        &workspace,
        &package,
        &[workspace.clone(), package.clone()],
        &[std::path::Path::new("vitest/dist/node.mjs")],
    );

    assert_eq!(
        module_path.as_deref(),
        Some("/court-jester/dependencies/packages/app/node_modules/vitest/dist/node.mjs")
    );
}

#[cfg(unix)]
#[test]
fn docker_project_module_path_resolves_pnpm_symlink_targets() {
    use std::os::unix::fs::symlink;

    let directory = tempfile::tempdir().unwrap();
    let workspace = directory.path().join("workspace");
    let package = workspace.join("packages/app");
    let store_package =
        workspace.join("node_modules/.pnpm/typescript@5.1.6/node_modules/typescript");
    std::fs::create_dir_all(store_package.join("lib")).unwrap();
    std::fs::create_dir_all(workspace.join("node_modules")).unwrap();
    std::fs::create_dir_all(&package).unwrap();
    std::fs::write(
        store_package.join("lib/typescript.js"),
        "export const version = '5.1.6';\n",
    )
    .unwrap();
    symlink(
        ".pnpm/typescript@5.1.6/node_modules/typescript",
        workspace.join("node_modules/typescript"),
    )
    .unwrap();

    let module_path = docker_project_module_path(
        &workspace,
        &package,
        &[workspace.clone()],
        &[std::path::Path::new("typescript/lib/typescript.js")],
    );

    assert_eq!(
        module_path.as_deref(),
        Some(
            "/court-jester/dependencies/node_modules/.pnpm/typescript@5.1.6/node_modules/typescript/lib/typescript.js"
        )
    );
}
#[test]
fn portable_vitest_uses_matching_runner_after_native_toolchain_failure() {
    let directory = tempfile::tempdir().unwrap();
    let package_modules = directory
        .path()
        .join("node_modules/.pnpm/vitest@3.1.3/node_modules");
    let vitest_root = package_modules.join("vitest");
    let runner_root = vitest_root.join("node_modules/@vitest/runner");
    let vitest_module = vitest_root.join("dist/node.js");
    let runner_module = runner_root.join("dist/index.js");
    let typescript_module = directory.path().join("typescript.mjs");
    let test_file = directory.path().join("example.test.mjs");
    for root in [&vitest_root, &runner_root] {
        std::fs::create_dir_all(root.join("dist")).unwrap();
        std::fs::write(root.join("package.json"), r#"{"type":"module"}"#).unwrap();
    }
    std::fs::write(
        &vitest_module,
        r#"
export const version = "3.1.3";
export async function startVitest() {
  throw new Error("Cannot find module '@rollup/rollup-linux-arm64-gnu'");
}
"#,
    )
    .unwrap();
    std::fs::write(
        &runner_module,
        r#"
export async function startTests(files, runner) {
  await runner.importFile(files[0]);
  process.stderr.write("runner=matching-vitest\n");
  return [{
name: files[0],
type: "suite",
mode: "run",
result: { state: "pass", duration: 1 },
tasks: [{
  name: "uses the owning package graph",
  type: "test",
  mode: "run",
  result: { state: "pass", duration: 1 },
}],
  }];
}
"#,
    )
    .unwrap();
    std::fs::write(
        &typescript_module,
        r#"
export default {
  findConfigFile() { return undefined; },
  sys: { fileExists() { return false; }, readFile() { return ""; } },
  ModuleKind: { ESNext: 99 },
  ScriptTarget: { ES2022: 99 },
  ModuleResolutionKind: { Bundler: 99 },
  ImportsNotUsedAsValues: { Remove: 0 },
};
"#,
    )
    .unwrap();
    std::fs::write(&test_file, "globalThis.portableVitestTestRan = true;\n").unwrap();
    let guard = create_network_guard(RuntimeProfile::LocalTrusted, None).unwrap();

    let output = std::process::Command::new("node")
        .arg(&guard.portable_vitest_coordinator)
        .arg(&vitest_module)
        .arg(&typescript_module)
        .arg(&test_file)
        .arg(&guard.node_preload)
        .arg(&guard.instrumentation_preload)
        .current_dir(directory.path())
        .output()
        .unwrap();

    assert!(
        output.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(String::from_utf8_lossy(&output.stderr).contains("runner=matching-vitest"));
    let summary: serde_json::Value =
        serde_json::from_slice(&output.stdout).expect("portable runner JSON summary");
    assert_eq!(summary["success"], true);
    assert_eq!(summary["numTotalTests"], 1);
    assert_eq!(summary["numPassedTests"], 1);

    std::fs::write(
        &runner_module,
        r#"
export async function startTests(files) {
  return [{
name: files[0],
type: "suite",
mode: "run",
result: { state: "pass", duration: 1 },
tasks: [{
  name: "beforeAll lifecycle",
  type: "suite",
  mode: "run",
  result: { state: "fail", duration: 1 },
  tasks: [{
    name: "test body",
    type: "test",
    mode: "run",
    result: { state: "pass", duration: 1 },
  }],
}],
  }];
}
"#,
    )
    .unwrap();
    let suite_failure = std::process::Command::new("node")
        .arg(&guard.portable_vitest_coordinator)
        .arg(&vitest_module)
        .arg(&typescript_module)
        .arg(&test_file)
        .arg(&guard.node_preload)
        .arg(&guard.instrumentation_preload)
        .current_dir(directory.path())
        .output()
        .unwrap();
    assert!(!suite_failure.status.success());
    let failure_summary: serde_json::Value =
        serde_json::from_slice(&suite_failure.stdout).expect("suite failure JSON summary");
    assert_eq!(failure_summary["success"], false);
    assert_eq!(failure_summary["numFailedTestSuites"], 1);
    assert!(failure_summary["testResults"][0]["message"]
        .as_str()
        .is_some_and(|message| message.contains("beforeAll lifecycle")));

    let filtered = std::process::Command::new("node")
        .arg(&guard.portable_vitest_coordinator)
        .arg(&vitest_module)
        .arg(&typescript_module)
        .arg(&test_file)
        .arg(&guard.node_preload)
        .arg(&guard.instrumentation_preload)
        .arg("--grep")
        .arg("focused case")
        .current_dir(directory.path())
        .output()
        .unwrap();
    assert!(!filtered.status.success());
    let filtered_summary: serde_json::Value =
        serde_json::from_slice(&filtered.stdout).expect("filtered failure JSON summary");
    assert!(filtered_summary["testResults"][0]["message"]
        .as_str()
        .is_some_and(|message| message.contains("cannot preserve Vitest filters")));
}

#[test]
fn portable_vitest_preserves_mocked_workspace_package_identity() {
    let directory = tempfile::tempdir().unwrap();
    let workspace = directory.path().join("workspace");
    let package = workspace.join("packages/ai-workflows");
    let vitest_root = directory.path().join("node_modules/vitest");
    let vitest_module = vitest_root.join("dist/node.js");
    let typescript_module = directory.path().join("typescript.mjs");
    let test_file = workspace.join("target.test.ts");
    let target_file = workspace.join("packages/app/target.ts");
    std::fs::create_dir_all(package.join("src")).unwrap();
    std::fs::create_dir_all(vitest_root.join("dist")).unwrap();
    std::fs::create_dir_all(target_file.parent().unwrap()).unwrap();
    std::fs::write(
        package.join("package.json"),
        r#"{"name":"@fixture/ai-workflows","source":"src/index.ts"}"#,
    )
    .unwrap();
    std::fs::write(
        package.join("src/index.ts"),
        "export function generateTypedObject() { return 'real'; }\n",
    )
    .unwrap();
    std::fs::write(
        &test_file,
        "vi.mock('@fixture/ai-workflows', async () => ({ generateTypedObject: vi.fn() }));\n",
    )
    .unwrap();
    std::fs::write(vitest_root.join("package.json"), r#"{"type":"module"}"#).unwrap();
    std::fs::write(
        &vitest_module,
        r#"
export const version = "3.1.3";
export async function startVitest(_kind, _filters, _options, overrides) {
  const transform = overrides.plugins.find(
(plugin) => plugin.name === "court-jester-typescript-transform",
  );
  const source = "import { generateTypedObject } from '@fixture/ai-workflows';\n";
  const result = transform.transform(source, process.env.COURT_JESTER_TEST_TARGET);
  if (!result.code.includes("@fixture/ai-workflows")) {
throw new Error(`mocked package identity was rewritten: ${result.code}`);
  }
  process.stdout.write(JSON.stringify({
numTotalTestSuites: 1,
numPassedTestSuites: 1,
numFailedTestSuites: 0,
numTotalTests: 1,
numPassedTests: 1,
numFailedTests: 0,
success: true,
testResults: [],
  }) + "\n");
  return true;
}
"#,
    )
    .unwrap();
    std::fs::write(
        &typescript_module,
        r#"
const ExportKeyword = 1;
function importStatement(source) {
  const moduleName = source.match(/from\s+['"]([^'"]+)['"]/)[1];
  const importedName = source.match(/import\s*\{\s*([A-Za-z0-9_]+)/)[1];
  return {
kind: "import",
moduleSpecifier: { kind: "string", text: moduleName },
importClause: {
  isTypeOnly: false,
  namedBindings: {
    kind: "named-imports",
    elements: [{
      isTypeOnly: false,
      name: { text: importedName },
      propertyName: null,
    }],
  },
},
getStart() { return 0; },
end: source.length,
  };
}
export default {
  findConfigFile() { return undefined; },
  sys: { fileExists() { return false; }, readFile() { return ""; } },
  ModuleKind: { ESNext: 99 },
  ScriptTarget: { Latest: 99, ES2022: 99 },
  ScriptKind: { TS: 1, TSX: 2 },
  ModuleResolutionKind: { Bundler: 99 },
  ImportsNotUsedAsValues: { Remove: 0 },
  SyntaxKind: { ExportKeyword },
  createSourceFile(_filename, source) {
if (source.startsWith("import")) return { statements: [importStatement(source)] };
if (source.includes("export function generateTypedObject")) {
  return {
    statements: [{
      kind: "function",
      name: { text: "generateTypedObject" },
      modifiers: [{ kind: ExportKeyword }],
    }],
  };
}
return { statements: [] };
  },
  isImportDeclaration(node) { return node.kind === "import"; },
  isStringLiteral(node) { return node.kind === "string"; },
  isNamedImports(node) { return node.kind === "named-imports"; },
  isFunctionDeclaration(node) { return node.kind === "function"; },
  isClassDeclaration() { return false; },
  isEnumDeclaration() { return false; },
  isVariableStatement() { return false; },
  isExportDeclaration() { return false; },
  transpileModule(source) { return { outputText: source }; },
};
"#,
    )
    .unwrap();
    let guard = create_network_guard(RuntimeProfile::LocalTrusted, None).unwrap();

    let output = std::process::Command::new("node")
        .arg(&guard.portable_vitest_coordinator)
        .arg(&vitest_module)
        .arg(&typescript_module)
        .arg(&test_file)
        .arg(&guard.node_preload)
        .arg(&guard.instrumentation_preload)
        .env("COURT_JESTER_WORKSPACE_ROOT", &workspace)
        .env("COURT_JESTER_TEST_TARGET", &target_file)
        .current_dir(&workspace)
        .output()
        .unwrap();

    assert!(
        output.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let summary: serde_json::Value =
        serde_json::from_slice(&output.stdout).expect("portable runner JSON summary");
    assert_eq!(summary["success"], true);
    assert_eq!(summary["numPassedTests"], 1);
}

#[test]
fn portable_vitest_does_not_drop_project_config_for_target_failure() {
    let directory = tempfile::tempdir().unwrap();
    let vitest_root = directory.path().join("node_modules/vitest");
    let vitest_module = vitest_root.join("dist/node.js");
    let typescript_module = directory.path().join("typescript.mjs");
    let test_file = directory.path().join("target-error.test.mjs");
    std::fs::create_dir_all(vitest_root.join("dist")).unwrap();
    std::fs::write(vitest_root.join("package.json"), r#"{"type":"module"}"#).unwrap();
    std::fs::write(
        &vitest_module,
        r#"
export const version = "3.1.3";
export async function startVitest() {
  process.stdout.write(JSON.stringify({
numTotalTestSuites: 1,
numFailedTestSuites: 1,
numTotalTests: 0,
numFailedTests: 0,
success: false,
testResults: [{
  assertionResults: [],
  status: "failed",
  message: "SyntaxError: Unexpected identifier 'ManyToOneOptions'",
  name: "target-error.test.mjs",
}],
  }) + "\n");
  return false;
}
"#,
    )
    .unwrap();
    std::fs::write(
        &typescript_module,
        r#"
export default {
  findConfigFile() { return undefined; },
  sys: { fileExists() { return false; }, readFile() { return ""; } },
  ModuleKind: { ESNext: 99 },
  ScriptTarget: { ES2022: 99 },
  ModuleResolutionKind: { Bundler: 99 },
  ImportsNotUsedAsValues: { Remove: 0 },
};
"#,
    )
    .unwrap();
    std::fs::write(
        &test_file,
        "throw new Error('must not execute directly');\n",
    )
    .unwrap();
    let guard = create_network_guard(RuntimeProfile::LocalTrusted, None).unwrap();

    let output = std::process::Command::new("node")
        .arg(&guard.portable_vitest_coordinator)
        .arg(&vitest_module)
        .arg(&typescript_module)
        .arg(&test_file)
        .arg(&guard.node_preload)
        .arg(&guard.instrumentation_preload)
        .current_dir(directory.path())
        .output()
        .unwrap();

    assert!(!output.status.success());
    assert!(
        !String::from_utf8_lossy(&output.stderr).contains("retrying without project config"),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let summary: serde_json::Value =
        serde_json::from_slice(&output.stdout).expect("target failure JSON summary");
    assert_eq!(summary["numTotalTests"], 0);
    assert!(summary["testResults"][0]["message"]
        .as_str()
        .is_some_and(|message| message.contains("Unexpected identifier")));

    std::fs::write(
        &vitest_module,
        r#"
export const version = "3.1.3";
let attempt = 0;
export async function startVitest() {
  attempt += 1;
  if (attempt === 1) {
throw new Error("Cannot find module '@rollup/rollup-linux-arm64-gnu'");
  }
  process.stdout.write(JSON.stringify({
numTotalTestSuites: 1,
numFailedTestSuites: 1,
numTotalTests: 0,
numFailedTests: 0,
success: false,
testResults: [{
  assertionResults: [],
  status: "failed",
  message: "Error: Cannot find package 'jsdom' imported from Vitest",
  name: "target-error.test.mjs",
}],
  }) + "\n");
  return false;
}
"#,
    )
    .unwrap();
    let second_failure = std::process::Command::new("node")
        .arg(&guard.portable_vitest_coordinator)
        .arg(&vitest_module)
        .arg(&typescript_module)
        .arg(&test_file)
        .arg(&guard.node_preload)
        .arg(&guard.instrumentation_preload)
        .current_dir(directory.path())
        .output()
        .unwrap();
    assert!(!second_failure.status.success());
    let second_stderr = String::from_utf8_lossy(&second_failure.stderr);
    assert!(second_stderr.contains("retrying without project config"));
    assert!(!second_stderr.contains("using the matching package runner"));
    let second_summary: serde_json::Value = serde_json::from_slice(&second_failure.stdout)
        .expect("config-free environment failure JSON summary");
    assert!(second_summary["testResults"][0]["message"]
        .as_str()
        .is_some_and(|message| message.contains("Cannot find package 'jsdom'")));
}

#[test]
fn typescript_loader_transpiles_instrumented_payload() {
    let directory = tempfile::tempdir().unwrap();
    let target = directory.path().join("target.ts");
    let typescript_module = directory.path().join("typescript.mjs");
    std::fs::write(&target, "throw new Error('original source executed');\n").unwrap();
    std::fs::write(
        &typescript_module,
        r#"
export default {
  findConfigFile() { return undefined; },
  sys: { fileExists() { return false; }, readFile() { return ""; } },
  ModuleKind: { ESNext: 99 },
  ScriptTarget: { ES2022: 99 },
  ModuleResolutionKind: { Bundler: 99 },
  ImportsNotUsedAsValues: { Remove: 0 },
  transpileModule(source) {
return { outputText: source.replace(": number", "") };
  },
};
"#,
    )
    .unwrap();
    let guard = create_network_guard(
        RuntimeProfile::LocalTrusted,
        Some("const value: number = 3;\nconsole.log(value);\n"),
    )
    .unwrap();

    let output = std::process::Command::new("node")
        .arg("--no-warnings")
        .arg("--experimental-loader")
        .arg(&guard.typescript_loader)
        .arg("--require")
        .arg(&guard.instrumentation_preload)
        .arg(&target)
        .env("COURT_JESTER_TYPESCRIPT_MODULE", &typescript_module)
        .env("COURT_JESTER_INSTRUMENT_TARGET", &target)
        .env(
            "COURT_JESTER_INSTRUMENT_PAYLOAD",
            guard.instrumented_source.as_ref().unwrap(),
        )
        .output()
        .unwrap();

    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), "3");
}

#[test]
fn typescript_loader_preserves_instrumented_javascript_payload() {
    let directory = tempfile::tempdir().unwrap();
    let target = directory.path().join("target.mjs");
    let typescript_module = directory.path().join("typescript.mjs");
    std::fs::write(&target, "throw new Error('original source executed');\n").unwrap();
    std::fs::write(
        &typescript_module,
        r#"
export default {
  findConfigFile() { return undefined; },
  sys: { fileExists() { return false; }, readFile() { return ""; } },
  ModuleKind: { ESNext: 99 },
  ScriptTarget: { ES2022: 99 },
  ModuleResolutionKind: { Bundler: 99 },
  ImportsNotUsedAsValues: { Remove: 0 },
};
"#,
    )
    .unwrap();
    let guard = create_network_guard(
        RuntimeProfile::LocalTrusted,
        Some("console.log('instrumented-javascript');\n"),
    )
    .unwrap();

    let output = std::process::Command::new("node")
        .arg("--no-warnings")
        .arg("--experimental-loader")
        .arg(&guard.typescript_loader)
        .arg("--require")
        .arg(&guard.instrumentation_preload)
        .arg(&target)
        .env("COURT_JESTER_TYPESCRIPT_MODULE", &typescript_module)
        .env("COURT_JESTER_INSTRUMENT_TARGET", &target)
        .env(
            "COURT_JESTER_INSTRUMENT_PAYLOAD",
            guard.instrumented_source.as_ref().unwrap(),
        )
        .output()
        .unwrap();

    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&output.stdout).trim(),
        "instrumented-javascript"
    );
}

#[test]
fn typescript_loader_transpiles_instrumented_jsx_payload() {
    let directory = tempfile::tempdir().unwrap();
    let target = directory.path().join("target.jsx");
    let typescript_module = directory.path().join("typescript.mjs");
    std::fs::write(&target, "throw new Error('original source executed');\n").unwrap();
    std::fs::write(
        &typescript_module,
        r#"
export default {
  findConfigFile() { return undefined; },
  sys: { fileExists() { return false; }, readFile() { return ""; } },
  ModuleKind: { ESNext: 99 },
  ScriptTarget: { ES2022: 99 },
  ModuleResolutionKind: { Bundler: 99 },
  ImportsNotUsedAsValues: { Remove: 0 },
  transpileModule(source) {
return { outputText: source.replace("<Widget />", "'jsx'") };
  },
};
"#,
    )
    .unwrap();
    let guard = create_network_guard(
        RuntimeProfile::LocalTrusted,
        Some("console.log(<Widget />);\n"),
    )
    .unwrap();

    let output = std::process::Command::new("node")
        .arg("--no-warnings")
        .arg("--experimental-loader")
        .arg(&guard.typescript_loader)
        .arg("--require")
        .arg(&guard.instrumentation_preload)
        .arg(&target)
        .env("COURT_JESTER_TYPESCRIPT_MODULE", &typescript_module)
        .env("COURT_JESTER_INSTRUMENT_TARGET", &target)
        .env(
            "COURT_JESTER_INSTRUMENT_PAYLOAD",
            guard.instrumented_source.as_ref().unwrap(),
        )
        .output()
        .unwrap();

    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), "jsx");
}

#[test]
fn docker_tsx_loader_uses_node_options_before_cli_startup() {
    let mut command = vec![
        "tsx".to_string(),
        "/workspace/.court-jester/execute.tsx".to_string(),
    ];

    let environment = configure_docker_node_loader(
        crate::types::HarnessRuntime::TsxScript,
        "/court-jester/package-resolver.mjs",
        &mut command,
    );

    assert_eq!(
        environment.as_deref(),
        Some("NODE_OPTIONS=--experimental-loader=/court-jester/package-resolver.mjs")
    );
    assert_eq!(command, vec!["tsx", "/workspace/.court-jester/execute.tsx"]);

    let mut create = vec!["create".to_string(), "node:24-bookworm-slim".to_string()];
    insert_docker_environment(&mut create, environment.unwrap());
    assert_eq!(
        create,
        vec![
            "create",
            "-e",
            "NODE_OPTIONS=--experimental-loader=/court-jester/package-resolver.mjs",
            "node:24-bookworm-slim",
        ]
    );
}

#[test]
fn docker_vitest_loader_wraps_portable_coordinator() {
    let mut command = vec![
        "node".to_string(),
        "/court-jester/portable-vitest-coordinator.mjs".to_string(),
    ];

    let environment = configure_docker_node_loader(
        crate::types::HarnessRuntime::Vitest,
        "/court-jester/package-resolver.mjs",
        &mut command,
    );

    assert_eq!(
        environment.as_deref(),
        Some("NODE_OPTIONS=--experimental-loader=/court-jester/package-resolver.mjs")
    );
    assert_eq!(
        command,
        vec![
            "node",
            "--experimental-loader",
            "/court-jester/package-resolver.mjs",
            "/court-jester/portable-vitest-coordinator.mjs",
        ]
    );
}

#[test]
fn docker_vitest_package_loader_wraps_typescript_loader() {
    let mut command = vec![
        "node".to_string(),
        "/court-jester/portable-vitest-coordinator.mjs".to_string(),
    ];
    configure_docker_node_loader(
        crate::types::HarnessRuntime::Vitest,
        "/court-jester/package-resolver.mjs",
        &mut command,
    );
    configure_docker_typescript_loader("/court-jester/typescript-loader.mjs", &mut command);

    assert_eq!(
        command,
        vec![
            "node",
            "--experimental-loader",
            "/court-jester/typescript-loader.mjs",
            "--experimental-loader",
            "/court-jester/package-resolver.mjs",
            "/court-jester/portable-vitest-coordinator.mjs",
        ]
    );
}

#[test]
fn docker_node_loader_precedes_script_arguments() {
    let mut command = vec![
        "node".to_string(),
        "--no-warnings".to_string(),
        "/workspace/.court-jester/execute.ts".to_string(),
    ];

    let environment = configure_docker_node_loader(
        crate::types::HarnessRuntime::NodeScript,
        "/court-jester/package-resolver.mjs",
        &mut command,
    );

    assert!(environment.is_none());
    assert_eq!(
        command,
        vec![
            "node",
            "--experimental-loader",
            "/court-jester/package-resolver.mjs",
            "--no-warnings",
            "/workspace/.court-jester/execute.ts",
        ]
    );
}

#[test]
fn which_binary_finds_existing_binary_on_path() {
    let path_env = "/missing:/bin:/usr/bin";
    assert_eq!(which_binary(path_env, "sh"), Some("/bin/sh".to_string()));
}

#[test]
fn which_binary_returns_none_for_missing_binary() {
    let path_env = "/missing:/also-missing";
    assert_eq!(which_binary(path_env, "definitely-not-a-real-binary"), None);
}

#[test]
fn detects_type_only_relative_imports() {
    let dir = tempfile::tempdir().unwrap();
    let source_path = dir.path().join("main.ts");
    let helper_path = dir.path().join("internals.ts");
    std::fs::write(
        &helper_path,
        "export type PathValue = string | number;\nexport const value = 7;\n",
    )
    .unwrap();
    std::fs::write(
        &source_path,
        "import { PathValue, value } from \"./internals.ts\";\nconsole.log(value);\n",
    )
    .unwrap();

    let code = std::fs::read_to_string(&source_path).unwrap();
    assert!(has_typescript_type_only_relative_imports(
        &code,
        Some(source_path.to_str().unwrap())
    ));
}

#[test]
fn ignores_plain_value_relative_imports() {
    let dir = tempfile::tempdir().unwrap();
    let source_path = dir.path().join("main.ts");
    let helper_path = dir.path().join("helper.ts");
    std::fs::write(&helper_path, "export const value = 7;\n").unwrap();
    std::fs::write(
        &source_path,
        "import { value } from \"./helper.ts\";\nconsole.log(value);\n",
    )
    .unwrap();

    let code = std::fs::read_to_string(&source_path).unwrap();
    assert!(!has_typescript_type_only_relative_imports(
        &code,
        Some(source_path.to_str().unwrap())
    ));
}

#[test]
fn detects_multiline_type_only_relative_imports() {
    let dir = tempfile::tempdir().unwrap();
    let source_path = dir.path().join("main.ts");
    let helper_path = dir.path().join("internals.ts");
    std::fs::write(&helper_path, "export type PathValue = string | number;\n").unwrap();
    std::fs::write(
        &source_path,
        "import {\n  PathValue,\n} from \"./internals.ts\";\nconsole.log('ok');\n",
    )
    .unwrap();

    let code = std::fs::read_to_string(&source_path).unwrap();
    assert!(has_typescript_type_only_relative_imports(
        &code,
        Some(source_path.to_str().unwrap())
    ));
}

#[test]
fn detects_transitive_type_only_relative_imports() {
    let dir = tempfile::tempdir().unwrap();
    let source_path = dir.path().join("test.ts");
    let object_path = dir.path().join("object.ts");
    let helper_path = dir.path().join("internals.ts");
    std::fs::write(&helper_path, "export type PathValue = string | number;\n").unwrap();
    std::fs::write(
        &object_path,
        "import { PathValue } from \"./internals.ts\";\nexport function pick(path: PathValue): string { return String(path); }\n",
    )
    .unwrap();
    std::fs::write(
        &source_path,
        "import { pick } from \"./object.ts\";\nconsole.log(pick(\"x\"));\n",
    )
    .unwrap();

    let code = std::fs::read_to_string(&source_path).unwrap();
    assert!(has_typescript_type_only_relative_imports(
        &code,
        Some(source_path.to_str().unwrap())
    ));
}

#[test]
fn detects_type_only_relative_reexports() {
    let dir = tempfile::tempdir().unwrap();
    let source_path = dir.path().join("main.ts");
    let index_path = dir.path().join("index.ts");
    let helper_path = dir.path().join("internals.ts");
    std::fs::write(&helper_path, "export type PathValue = string | number;\n").unwrap();
    std::fs::write(
        &index_path,
        "export type { PathValue } from \"./internals.ts\";\n",
    )
    .unwrap();
    std::fs::write(
        &source_path,
        "import { PathValue } from \"./index.ts\";\nconsole.log(String(\"x\" as PathValue));\n",
    )
    .unwrap();

    let code = std::fs::read_to_string(&source_path).unwrap();
    assert!(has_typescript_type_only_relative_imports(
        &code,
        Some(source_path.to_str().unwrap())
    ));
}

#[test]
fn detects_value_reexports_of_type_only_symbols() {
    let dir = tempfile::tempdir().unwrap();
    let source_path = dir.path().join("main.ts");
    let index_path = dir.path().join("index.ts");
    let helper_path = dir.path().join("internals.ts");
    std::fs::write(&helper_path, "export type PathValue = string | number;\n").unwrap();
    std::fs::write(
        &index_path,
        "export { PathValue } from \"./internals.ts\";\n",
    )
    .unwrap();
    std::fs::write(
        &source_path,
        "import { PathValue } from \"./index.ts\";\nconsole.log(String(\"x\" as PathValue));\n",
    )
    .unwrap();

    let code = std::fs::read_to_string(&source_path).unwrap();
    assert!(has_typescript_type_only_relative_imports(
        &code,
        Some(source_path.to_str().unwrap())
    ));
}

#[test]
fn identifies_type_only_bindings_without_dropping_runtime_siblings() {
    let imports = typescript_virtual_type_imports(
        "import { AISettings } from '@resin8/db-entities';\n\
         import { Registration } from './registration';\n\
         import { runtimeValue, RuntimeType } from '@example/runtime';\n\
         export function upload(settings: AISettings, registration: Registration, value: RuntimeType) {\n\
           return runtimeValue(settings, registration, value);\n\
         }\n",
    );

    assert_eq!(
        imports.get("@resin8/db-entities"),
        Some(&vec!["AISettings".to_string()])
    );
    assert_eq!(
        imports.get("./registration"),
        Some(&vec!["Registration".to_string()])
    );
    assert_eq!(
        imports.get("@example/runtime"),
        Some(&vec!["RuntimeType".to_string()])
    );
}

#[test]
fn resolves_selected_runtime_export_through_wildcard_barrel() {
    let dir = tempfile::tempdir().unwrap();
    let barrel = dir.path().join("index.ts");
    let selected = dir.path().join("Selected.ts");
    let unrelated = dir.path().join("Unrelated.ts");
    std::fs::write(
        &barrel,
        "export * from './Unrelated';\nexport * from './Selected';\n",
    )
    .unwrap();
    std::fs::write(&selected, "export const selected = 'ok';\n").unwrap();
    std::fs::write(&unrelated, "export const unrelated = 'skip';\n").unwrap();

    assert_eq!(
        resolve_typescript_runtime_reexport(
            &barrel,
            "selected",
            &mut std::collections::HashSet::new(),
        )
        .unwrap(),
        std::fs::canonicalize(selected).unwrap()
    );
}

#[test]
fn rejects_ambiguous_wildcard_runtime_reexports() {
    let dir = tempfile::tempdir().unwrap();
    let barrel = dir.path().join("index.ts");
    let first = dir.path().join("First.ts");
    let second = dir.path().join("Second.ts");
    std::fs::write(
        &barrel,
        "export * from './First';\nexport * from './Second';\n",
    )
    .unwrap();
    std::fs::write(&first, "export const selected = 'first';\n").unwrap();
    std::fs::write(&second, "export const selected = 'second';\n").unwrap();

    assert_eq!(
        resolve_typescript_runtime_reexport(
            &barrel,
            "selected",
            &mut std::collections::HashSet::new(),
        ),
        None
    );
}

#[test]
fn rejects_barrel_redirects_with_unchecked_specifier_uses() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("main.ts");
    let barrel = dir.path().join("index.ts");
    let selected = dir.path().join("Selected.ts");
    std::fs::write(&barrel, "export * from './Selected';\n").unwrap();
    std::fs::write(&selected, "export const selected = 'ok';\n").unwrap();

    let context = |source_file: &std::path::Path| ExecutionContext {
        invocation_dir: dir.path().to_path_buf(),
        workspace_root: dir.path().to_path_buf(),
        materialization_source_root: None,
        target_package_root: dir.path().to_path_buf(),
        test_package_root: None,
        dependency_roots: Vec::new(),
        target_source: SourceContext {
            language: crate::types::Language::TypeScript,
            mode: SourceMode::TypeScript,
            source_file: Some(source_file.to_path_buf()),
            virtual_file_path: None,
        },
        test_source: None,
    };

    std::fs::write(
        &source,
        "import fallback, { selected } from './index';\nconsole.log(fallback, selected);\n",
    )
    .unwrap();
    assert!(isolated_typescript_barrel_redirects(&context(&source)).is_empty());

    std::fs::write(
        &source,
        "import { selected } from './index';\nvoid import('./index');\nconsole.log(selected);\n",
    )
    .unwrap();
    assert!(isolated_typescript_barrel_redirects(&context(&source)).is_empty());

    std::fs::write(
        &source,
        "import { selected } from './index';\nimport './index';\nconsole.log(selected);\n",
    )
    .unwrap();
    assert!(isolated_typescript_barrel_redirects(&context(&source)).is_empty());
}

#[test]
fn ignores_generated_benchmark_results() {
    let source = tempfile::tempdir().unwrap();
    let benchmark_dir = source.path().join("bench");
    let results_dir = benchmark_dir.join("results");
    std::fs::create_dir_all(&results_dir).unwrap();
    std::fs::write(source.path().join("keep.py"), "value = 1\n").unwrap();
    std::fs::write(benchmark_dir.join("keep.py"), "value = 2\n").unwrap();
    std::fs::write(results_dir.join("report.json"), "{}\n").unwrap();

    let destination = tempfile::tempdir().unwrap();
    copy_materialization_tree(source.path(), destination.path(), None).unwrap();

    assert!(destination.path().join("keep.py").is_file());
    assert!(destination.path().join("bench/keep.py").is_file());
    assert!(!destination.path().join("bench/results").exists());
}

#[cfg(unix)]
#[test]
fn ignores_dangling_symlinks_when_materializing_project_overlay() {
    let source = tempfile::tempdir().unwrap();
    std::fs::write(source.path().join("keep.ts"), "export const keep = true;\n").unwrap();
    std::os::unix::fs::symlink(
        source.path().join("missing-target"),
        source.path().join("dangling-link"),
    )
    .unwrap();

    let destination = tempfile::tempdir().unwrap();
    copy_materialization_tree(source.path(), destination.path(), None).unwrap();

    assert!(destination.path().join("keep.ts").is_file());
    assert!(!destination.path().join("dangling-link").exists());
}

#[cfg(unix)]
#[test]
fn materializes_only_explicitly_trusted_external_overlay_links() {
    let overlay = tempfile::tempdir().unwrap();
    let workspace = tempfile::tempdir().unwrap();
    let allowed_destination = tempfile::tempdir().unwrap();
    let denied_destination = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(workspace.path().join("packages/app")).unwrap();
    std::fs::write(
        workspace.path().join("packages/app/index.ts"),
        "export const value = 1;\n",
    )
    .unwrap();
    std::os::unix::fs::symlink(
        workspace.path().join("packages"),
        overlay.path().join("packages"),
    )
    .unwrap();

    copy_materialization_tree(
        overlay.path(),
        allowed_destination.path(),
        Some(workspace.path()),
    )
    .unwrap();
    assert!(allowed_destination
        .path()
        .join("packages/app/index.ts")
        .is_file());

    let error =
        copy_materialization_tree(overlay.path(), denied_destination.path(), None).unwrap_err();
    assert_eq!(error.kind(), std::io::ErrorKind::PermissionDenied);
}

#[test]
fn active_virtual_environment_contributes_runtime_bin() {
    let root = std::path::Path::new("/tmp/project-environment");
    assert_eq!(
        virtual_env_bin(Some(root.as_os_str())),
        Some(root.join(if cfg!(windows) { "Scripts" } else { "bin" }))
    );
    assert_eq!(virtual_env_bin(Some(std::ffi::OsStr::new(""))), None);
    assert_eq!(virtual_env_bin(None), None);
}

#[test]
fn conda_prefix_and_virtual_env_resolution_preserves_precedence() {
    let bin_dir = if cfg!(windows) { "Scripts" } else { "bin" };
    let venv = std::path::Path::new("/tmp/venv-env");
    let conda = std::path::Path::new("/opt/miniconda3/envs/testbed");

    assert_eq!(
        active_python_env_bins(None, Some(conda.as_os_str())),
        vec![conda.join(bin_dir)]
    );
    assert_eq!(
        active_python_env_bins(Some(venv.as_os_str()), None),
        vec![venv.join(bin_dir)]
    );
    assert_eq!(
        active_python_env_bins(Some(venv.as_os_str()), Some(conda.as_os_str())),
        vec![venv.join(bin_dir), conda.join(bin_dir)]
    );
    assert_eq!(
        active_python_env_bins(Some(conda.as_os_str()), Some(conda.as_os_str())),
        vec![conda.join(bin_dir)]
    );
    assert!(active_python_env_bins(
        Some(std::ffi::OsStr::new("")),
        Some(std::ffi::OsStr::new(""))
    )
    .is_empty());
    assert!(active_python_env_bins(None, None).is_empty());
}

#[test]
fn python_thread_env_vars_default_to_single_threaded_and_preserve_overrides() {
    let defaults = python_thread_env_vars(|_| None);
    assert_eq!(
        defaults,
        vec![
            ("OPENBLAS_NUM_THREADS".to_string(), "1".to_string()),
            ("OMP_NUM_THREADS".to_string(), "1".to_string()),
            ("MKL_NUM_THREADS".to_string(), "1".to_string()),
            ("NUMEXPR_NUM_THREADS".to_string(), "1".to_string()),
            ("VECLIB_MAXIMUM_THREADS".to_string(), "1".to_string()),
        ]
    );

    let overridden = python_thread_env_vars(|name| match name {
        "OPENBLAS_NUM_THREADS" => Some("4".to_string()),
        "OMP_NUM_THREADS" => Some("2".to_string()),
        "MKL_NUM_THREADS" => Some("   ".to_string()),
        _ => None,
    });
    assert_eq!(
        overridden,
        vec![
            ("OPENBLAS_NUM_THREADS".to_string(), "4".to_string()),
            ("OMP_NUM_THREADS".to_string(), "2".to_string()),
            ("MKL_NUM_THREADS".to_string(), "1".to_string()),
            ("NUMEXPR_NUM_THREADS".to_string(), "1".to_string()),
            ("VECLIB_MAXIMUM_THREADS".to_string(), "1".to_string()),
        ]
    );
}

#[cfg(unix)]
#[test]
fn locked_uv_project_uses_isolated_offline_python_runtime() {
    use std::os::unix::fs::PermissionsExt;

    let project = tempfile::tempdir().unwrap();
    let tools = tempfile::tempdir().unwrap();
    std::fs::write(
        project.path().join("pyproject.toml"),
        "[project]\nname='demo'\n",
    )
    .unwrap();
    std::fs::write(project.path().join("uv.lock"), "version = 1\n").unwrap();
    let uv = tools.path().join("uv");
    std::fs::write(&uv, "#!/bin/sh\n").unwrap();
    let mut permissions = std::fs::metadata(&uv).unwrap().permissions();
    permissions.set_mode(0o755);
    std::fs::set_permissions(&uv, permissions).unwrap();
    let context = ExecutionContext {
        invocation_dir: project.path().to_path_buf(),
        workspace_root: project.path().to_path_buf(),
        materialization_source_root: None,
        target_package_root: project.path().to_path_buf(),
        test_package_root: None,
        dependency_roots: vec![project.path().to_path_buf()],
        target_source: SourceContext {
            language: crate::types::Language::Python,
            mode: SourceMode::Python,
            source_file: Some(project.path().join("target.py")),
            virtual_file_path: None,
        },
        test_source: None,
    };

    let (executable, args) =
        uv_python_runtime(tools.path().to_str().unwrap(), &context, false).unwrap();
    assert_eq!(executable, uv);
    assert_eq!(
        args,
        vec![
            "run",
            "--isolated",
            "--frozen",
            "--offline",
            "--project",
            project.path().to_str().unwrap(),
            "python3",
        ]
        .into_iter()
        .map(std::ffi::OsString::from)
        .collect::<Vec<_>>()
    );

    std::fs::create_dir_all(project.path().join(".venv/bin")).unwrap();
    std::fs::write(project.path().join(".venv/bin/python3"), "").unwrap();
    assert!(uv_python_runtime(tools.path().to_str().unwrap(), &context, false).is_none());
    assert!(uv_python_runtime(tools.path().to_str().unwrap(), &context, true).is_none());
}

#[test]
fn vitest_zero_test_no_suite_and_non_json_config_errors_are_environmental_not_assertions() {
    let limits = ExecutionLimits {
        timeout_seconds: 1.0,
        memory_mb: 128,
        runtime_profile: RuntimeProfile::LocalTrusted,
        network_policy: NetworkPolicy::Deny,
    };

    // Issue #59: Vitest reports "No test suite found" with 0 executed tests.
    let no_suite = ExecutionResult {
        stdout: r#"{
  "numTotalTestSuites": 1,
  "numPassedTestSuites": 0,
  "numFailedTestSuites": 1,
  "numTotalTests": 0,
  "numFailedTests": 0,
  "success": false,
  "testResults": [{
    "assertionResults": [],
    "status": "failed",
    "message": "No test suite found in file /workspace/FandomSignalsPanel.test.tsx"
  }]
}"#
        .into(),
        stderr: String::new(),
        exit_code: Some(1),
        duration_ms: 1,
        timed_out: false,
        memory_error: false,
        termination: None,
        diagnostics: Vec::new(),
    };
    let diags = super::harness_diagnostics_with_command(
        Some(TestAdapter::VitestJson),
        &no_suite,
        &limits,
        Some("vitest run --reporter=json FandomSignalsPanel.test.tsx"),
    );
    assert_eq!(diags.len(), 1, "{diags:#?}");
    assert_eq!(diags[0].domain, FailureDomain::Environment);
    assert_eq!(diags[0].kind, FailureKind::ModuleLoad);
    assert_eq!(diags[0].impact, DiagnosticImpact::Blocking);
    assert!(diags[0].message.contains("No test suite found"));
    assert!(diags[0].message.contains("[cmd: vitest run"));

    // Issue #57: suite-level error even if numTotalTests is omitted and assertionResults is empty.
    let omitted_total = ExecutionResult {
        stdout: r#"{
  "numFailedTestSuites": 1,
  "success": false,
  "testResults": [{
    "assertionResults": [],
    "status": "failed",
    "message": "failed to resolve \"extends\":\"./.nuxt/tsconfig.json\""
  }]
}"#
        .into(),
        ..no_suite.clone()
    };
    let diags = super::harness_diagnostics_with_command(
        Some(TestAdapter::VitestJson),
        &omitted_total,
        &limits,
        None,
    );
    assert_eq!(diags.len(), 1, "{diags:#?}");
    assert_eq!(diags[0].domain, FailureDomain::Environment);
    assert_eq!(diags[0].kind, FailureKind::ModuleLoad);
    assert_eq!(diags[0].impact, DiagnosticImpact::Blocking);

    // Issue #57: Vitest crashes before JSON output due to missing tsconfig extends or package.
    let pre_json = ExecutionResult {
        stdout: String::new(),
        stderr: "Error [ERR_MODULE_NOT_FOUND]: Cannot find package '@nuxt/schema' imported from /workspace/vitest.config.ts\n".into(),
        ..no_suite.clone()
    };
    let diags = super::harness_diagnostics_with_command(
        Some(TestAdapter::VitestJson),
        &pre_json,
        &limits,
        Some("vitest run --reporter=json app.test.ts"),
    );
    assert_eq!(diags.len(), 1, "{diags:#?}");
    assert_eq!(diags[0].domain, FailureDomain::Environment);
    assert_eq!(diags[0].kind, FailureKind::ModuleLoad);
    assert_eq!(diags[0].impact, DiagnosticImpact::Blocking);
    assert!(diags[0].message.contains("@nuxt/schema"));

    // Genuine Vitest assertion failure preserves test name, failure message, and command.
    let real_fail = ExecutionResult {
        stdout: r#"{
  "numTotalTests": 1,
  "numFailedTests": 1,
  "success": false,
  "testResults": [{
    "assertionResults": [{
      "fullName": "pricing formats cents",
      "status": "failed",
      "failureMessages": ["AssertionError: expected '$2.00' to be '$2.50'\n    at test.ts:4:1"]
    }]
  }]
}"#
        .into(),
        ..no_suite
    };
    let diags = super::harness_diagnostics_with_command(
        Some(TestAdapter::VitestJson),
        &real_fail,
        &limits,
        Some("vitest run --reporter=json pricing.test.ts"),
    );
    assert_eq!(diags.len(), 1, "{diags:#?}");
    assert_eq!(diags[0].domain, FailureDomain::TargetCode);
    assert_eq!(diags[0].kind, FailureKind::AssertionFailure);
    assert_eq!(diags[0].impact, DiagnosticImpact::Gating);
    assert!(diags[0].message.contains("pricing formats cents"));
    assert!(diags[0].message.contains("expected '$2.00' to be '$2.50'"));
    assert!(diags[0].message.contains("[cmd: vitest run"));
}

#[test]
fn bun_and_pytest_diagnostics_separate_module_load_and_zero_tests_from_assertions() {
    let limits = ExecutionLimits {
        timeout_seconds: 1.0,
        memory_mb: 128,
        runtime_profile: RuntimeProfile::LocalTrusted,
        network_policy: NetworkPolicy::Deny,
    };

    // Bun module-load failure with 0 tests must be Environment/ModuleLoad, not AssertionFailure.
    let bun_missing = ExecutionResult {
        stdout: "0 pass\n0 fail\n".into(),
        stderr: "error: Cannot find package '@workspace/missing' from '/workspace/app.test.ts'\n"
            .into(),
        exit_code: Some(1),
        duration_ms: 1,
        timed_out: false,
        memory_error: false,
        termination: None,
        diagnostics: Vec::new(),
    };
    let diags = super::harness_diagnostics_with_command(
        Some(TestAdapter::BunJunit),
        &bun_missing,
        &limits,
        Some("bun test app.test.ts"),
    );
    assert_eq!(diags.len(), 1, "{diags:#?}");
    assert_eq!(diags[0].domain, FailureDomain::Environment);
    assert_eq!(diags[0].kind, FailureKind::ModuleLoad);
    assert_eq!(diags[0].impact, DiagnosticImpact::Blocking);
    assert!(diags[0].message.contains("@workspace/missing"));

    // Pytest exit 0 with "no tests ran" (e.g. plugin overrides exit 5) must still block.
    let pytest_zero_exit0 = ExecutionResult {
        stdout: "collected 0 items\nno tests ran in 0.01s\n".into(),
        stderr: String::new(),
        exit_code: Some(0),
        duration_ms: 1,
        timed_out: false,
        memory_error: false,
        termination: None,
        diagnostics: Vec::new(),
    };
    let diags = super::harness_diagnostics_with_command(
        Some(TestAdapter::Pytest),
        &pytest_zero_exit0,
        &limits,
        Some("python3 -m pytest -s tests/test_empty.py"),
    );
    assert_eq!(diags.len(), 1, "{diags:#?}");
    assert_eq!(diags[0].domain, FailureDomain::Environment);
    assert_eq!(diags[0].impact, DiagnosticImpact::Blocking);
    assert!(diags[0].message.contains("collected 0 tests"));

    // Pytest config error (exit 4) and internal error (exit 3) are blocking non-target diagnostics.
    for (exit_code, expected_kind) in [
        (4, FailureKind::InvalidConfiguration),
        (3, FailureKind::ToolFailure),
    ] {
        let proc = ExecutionResult {
            stdout: String::new(),
            stderr: "ERROR: unrecognized arguments: --bogus\n".into(),
            exit_code: Some(exit_code),
            ..pytest_zero_exit0.clone()
        };
        let diags = super::harness_diagnostics_with_command(
            Some(TestAdapter::Pytest),
            &proc,
            &limits,
            Some("python3 -m pytest tests/test_x.py"),
        );
        assert_eq!(diags.len(), 1, "{diags:#?}");
        assert_eq!(diags[0].kind, expected_kind);
        assert_eq!(diags[0].impact, DiagnosticImpact::Blocking);
    }
}

#[test]
fn pytest_fixture_conftest_plugin_and_mixed_failures_classify_and_prioritize_excerpts() {
    let limits = ExecutionLimits {
        timeout_seconds: 10.0,
        memory_mb: 512,
        runtime_profile: RuntimeProfile::LocalTrusted,
        network_policy: NetworkPolicy::Deny,
    };
    let make_process = |stdout: &str, stderr: &str, exit_code: i32| ExecutionResult {
        stdout: stdout.into(),
        stderr: stderr.into(),
        exit_code: Some(exit_code),
        duration_ms: 10,
        timed_out: false,
        memory_error: false,
        termination: None,
        diagnostics: Vec::new(),
    };

    // 1. Missing fixture only (no FAILED tests) -> Environment / InvalidConfiguration / Blocking.
    let fixture_only_out = "\
============================= test session starts ==============================
collected 2 items

tests/test_utils.py EE                                                   [100%]

==================================== ERRORS ====================================
___________________ ERROR at setup of test_proxy_headers _______________________
file /workspace/tests/test_utils.py, line 42
  def test_proxy_headers(mocker):
E       fixture 'mocker' not found
>       available fixtures: cache, capfd, monkeypatch, tmp_path
___________________ ERROR at setup of test_other_mocker ________________________
file /workspace/tests/test_utils.py, line 55
  def test_other_mocker(mocker):
E       fixture 'mocker' not found
=========================== short test summary info ============================
ERROR tests/test_utils.py::test_proxy_headers
ERROR tests/test_utils.py::test_other_mocker
============================== 2 errors in 0.05s ===============================
";
    let diags = super::harness_diagnostics_with_command(
        Some(TestAdapter::Pytest),
        &make_process(fixture_only_out, "", 1),
        &limits,
        Some("python3 -m pytest tests/test_utils.py"),
    );
    assert_eq!(diags.len(), 1, "{diags:#?}");
    assert_eq!(diags[0].domain, FailureDomain::Environment);
    assert_eq!(diags[0].kind, FailureKind::InvalidConfiguration);
    assert_eq!(diags[0].impact, DiagnosticImpact::Blocking);
    assert!(
        diags[0].message.contains("fixture 'mocker' not found"),
        "{}",
        diags[0].message
    );
    assert!(
        diags[0]
            .message
            .contains("ERROR at setup of test_proxy_headers"),
        "deduplicated excerpt should include setup target: {}",
        diags[0].message
    );

    // 2. Setup error without missing fixture (even if fixture setup raises AssertionError) -> Environment / InvalidConfiguration / Blocking.
    let setup_assertion_out = "\
==================================== ERRORS ====================================
_____________________ ERROR at setup of test_database __________________________
tests/conftest.py:12: in db_fixture
    assert os.environ.get('DATABASE_URL')
E   AssertionError: assert None
=========================== short test summary info ============================
ERROR tests/test_db.py::test_database
=============================== 1 error in 0.02s ===============================
";
    let diags = super::harness_diagnostics_with_command(
        Some(TestAdapter::Pytest),
        &make_process(setup_assertion_out, "", 1),
        &limits,
        Some("python3 -m pytest tests/test_db.py"),
    );
    assert_eq!(diags.len(), 1, "{diags:#?}");
    assert_eq!(diags[0].domain, FailureDomain::Environment);
    assert_eq!(diags[0].kind, FailureKind::InvalidConfiguration);
    assert_eq!(diags[0].impact, DiagnosticImpact::Blocking);

    // 3. ImportError while loading conftest (exit 4 or 2) -> Environment / ModuleLoad / Blocking.
    let conftest_err = "\
ImportError while loading conftest '/workspace/tests/conftest.py'.
tests/conftest.py:5: in <module>
    import pytest_httpbin
E   ModuleNotFoundError: No module named 'pytest_httpbin'
";
    for exit_code in [4, 2] {
        let diags = super::harness_diagnostics_with_command(
            Some(TestAdapter::Pytest),
            &make_process("", conftest_err, exit_code),
            &limits,
            Some("python3 -m pytest tests/test_requests.py"),
        );
        assert_eq!(diags.len(), 1, "exit_code={exit_code}: {diags:#?}");
        assert_eq!(diags[0].domain, FailureDomain::Environment);
        assert_eq!(diags[0].kind, FailureKind::ModuleLoad);
        assert_eq!(diags[0].component, DiagnosticComponent::ModuleLoader);
        assert_eq!(diags[0].impact, DiagnosticImpact::Blocking);
        assert!(
            diags[0].message.contains("conftest"),
            "{}",
            diags[0].message
        );
        assert!(
            diags[0].message.contains("pytest_httpbin"),
            "{}",
            diags[0].message
        );
    }

    // 4. PluginValidationError (exit 3 or 4) -> Environment / InvalidConfiguration / Blocking.
    let plugin_err = "\
INTERNALERROR> pluggy._manager.PluginValidationError: Plugin 'pytest_mock' could not be loaded: incompatible hookspec
";
    for exit_code in [3, 4] {
        let diags = super::harness_diagnostics_with_command(
            Some(TestAdapter::Pytest),
            &make_process("", plugin_err, exit_code),
            &limits,
            Some("python3 -m pytest tests/test_utils.py"),
        );
        assert_eq!(diags.len(), 1, "exit_code={exit_code}: {diags:#?}");
        assert_eq!(diags[0].domain, FailureDomain::Environment);
        assert_eq!(diags[0].kind, FailureKind::InvalidConfiguration);
        assert_eq!(diags[0].impact, DiagnosticImpact::Blocking);
        assert!(
            diags[0].message.contains("PluginValidationError"),
            "{}",
            diags[0].message
        );
    }

    // 5. Real collection error with "collected 0 items / 1 error" -> Environment / ModuleLoad (not zero-tests HarnessProtocol).
    let collection_with_zero_items = "\
collected 0 items / 1 error

==================================== ERRORS ====================================
____________________ ERROR collecting tests/test_broken.py _____________________
ImportError while importing test module '/workspace/tests/test_broken.py'.
E   ModuleNotFoundError: No module named 'missing_dep'
!!!!!!!!!!!!!!!!!!!! Interrupted: 1 error during collection !!!!!!!!!!!!!!!!!!!!
=============================== 1 error in 0.03s ===============================
";
    let diags = super::harness_diagnostics_with_command(
        Some(TestAdapter::Pytest),
        &make_process(collection_with_zero_items, "", 2),
        &limits,
        Some("python3 -m pytest tests/test_broken.py"),
    );
    assert_eq!(diags.len(), 1, "{diags:#?}");
    assert_eq!(diags[0].domain, FailureDomain::Environment);
    assert_eq!(diags[0].kind, FailureKind::ModuleLoad);
    assert_eq!(diags[0].impact, DiagnosticImpact::Blocking);
    assert!(
        diags[0].message.contains("missing_dep"),
        "{}",
        diags[0].message
    );

    // 6. Mixed fixture errors + genuine FAILED test (psf__requests-6028 shape) -> TargetCode / AssertionFailure
    //    with real FAILED excerpt prioritized and NO fixture 'mocker' not found overshadowing it.
    let mixed_out = "\
============================= test session starts ==============================
collected 5 items

tests/test_utils.py E.F.E                                                [100%]

==================================== ERRORS ====================================
___________________ ERROR at setup of test_uses_mocker_one _____________________
file /workspace/tests/test_utils.py, line 10
  def test_uses_mocker_one(mocker):
E       fixture 'mocker' not found
>       available fixtures: cache, capfd, monkeypatch, tmp_path
___________________ ERROR at setup of test_uses_mocker_two _____________________
file /workspace/tests/test_utils.py, line 20
  def test_uses_mocker_two(mocker):
E       fixture 'mocker' not found
>       available fixtures: cache, capfd, monkeypatch, tmp_path
=================================== FAILURES ===================================
_________________________ test_prepend_scheme_if_needed ________________________
tests/test_utils.py:35: in test_prepend_scheme_if_needed
    assert prepend_scheme_if_needed('example.com:8080', 'http') == 'http://example.com:8080'
E   AssertionError: assert 'http://example.com' == 'http://example.com:8080'
=========================== short test summary info ============================
FAILED tests/test_utils.py::test_prepend_scheme_if_needed - AssertionError: assert 'http://example.com' == 'http://example.com:8080'
ERROR tests/test_utils.py::test_uses_mocker_one
ERROR tests/test_utils.py::test_uses_mocker_two
==================== 1 failed, 2 passed, 2 errors in 0.12s =====================
";
    let excerpt = extract_pytest_failure_excerpt(mixed_out).unwrap();
    assert!(
        excerpt.contains("FAILED tests/test_utils.py::test_prepend_scheme_if_needed"),
        "expected real FAILED line in excerpt: {excerpt}"
    );
    assert!(
        excerpt.contains("AssertionError"),
        "expected AssertionError in excerpt: {excerpt}"
    );
    assert!(
        !excerpt.contains("fixture 'mocker' not found"),
        "fixture noise must not overshadow real FAILED test: {excerpt}"
    );
    assert!(
        !excerpt.contains("test_uses_mocker"),
        "setup error must not leak into real FAILED excerpt: {excerpt}"
    );

    let diags = super::harness_diagnostics_with_command(
        Some(TestAdapter::Pytest),
        &make_process(mixed_out, "", 1),
        &limits,
        Some("python3 -m pytest tests/test_utils.py"),
    );
    assert_eq!(diags.len(), 1, "{diags:#?}");
    assert_eq!(diags[0].domain, FailureDomain::TargetCode);
    assert_eq!(diags[0].kind, FailureKind::AssertionFailure);
    assert_eq!(diags[0].impact, DiagnosticImpact::Gating);
    assert!(
        diags[0]
            .message
            .contains("FAILED tests/test_utils.py::test_prepend_scheme_if_needed"),
        "{}",
        diags[0].message
    );
    assert!(
        !diags[0].message.contains("fixture 'mocker' not found"),
        "{}",
        diags[0].message
    );

    // 7. Mixed fixture error + short FAILED line without inline assertion text includes test-body AssertionError.
    let mixed_short_summary = "\
==================================== ERRORS ====================================
___________________ ERROR at setup of test_uses_mocker _________________________
E       fixture 'mocker' not found
=================================== FAILURES ===================================
_____________________________ test_parse_url ___________________________________
E   AssertionError: assert 'a' == 'b'
=========================== short test summary info ============================
FAILED tests/test_utils.py::test_parse_url
ERROR tests/test_utils.py::test_uses_mocker
========================= 1 failed, 1 error in 0.04s ===========================
";
    let short_excerpt = extract_pytest_failure_excerpt(mixed_short_summary).unwrap();
    assert!(
        short_excerpt.contains("FAILED tests/test_utils.py::test_parse_url")
            && short_excerpt.contains("AssertionError: assert 'a' == 'b'"),
        "expected both FAILED nodeid and AssertionError: {short_excerpt}"
    );
    assert!(
        !short_excerpt.contains("fixture 'mocker' not found"),
        "{short_excerpt}"
    );
}

#[test]
fn unittest_classifier_handles_exit_zero_no_tests_and_loader_errors() {
    let limits = ExecutionLimits {
        timeout_seconds: 15.0,
        memory_mb: 256,
        runtime_profile: RuntimeProfile::LocalTrusted,
        network_policy: NetworkPolicy::Deny,
    };
    let make_process = |stdout: &str, stderr: &str, code: i32| ExecutionResult {
        stdout: stdout.into(),
        stderr: stderr.into(),
        exit_code: Some(code),
        timed_out: false,
        memory_error: false,
        duration_ms: 10,
        termination: Some(crate::types::ProcessTermination {
            kind: crate::types::ProcessTerminationKind::Exited,
            exit_code: Some(code),
            signal: None,
            signal_name: None,
        }),
        diagnostics: vec![],
    };

    // Python <=3.11 unittest exits 0 with "Ran 0 tests" -> must still block.
    let zero_exit0 = super::harness_diagnostics_with_command(
        Some(TestAdapter::Unittest),
        &make_process("", "----------------------------------------------------------------------\nRan 0 tests in 0.000s\n\nOK\n", 0),
        &limits,
        Some("python3 -m unittest -v tests/test_empty.py"),
    );
    assert_eq!(zero_exit0.len(), 1, "{zero_exit0:#?}");
    assert_eq!(zero_exit0[0].domain, FailureDomain::Environment);
    assert_eq!(zero_exit0[0].kind, FailureKind::HarnessProtocol);
    assert_eq!(zero_exit0[0].impact, DiagnosticImpact::Blocking);

    // Passing unittest exits 0 with Ran 1 test -> no diagnostics.
    let pass = super::harness_diagnostics_with_command(
        Some(TestAdapter::Unittest),
        &make_process("", "test_ok (tests.test_calc.CalcChecks.test_ok) ... ok\n\n----------------------------------------------------------------------\nRan 1 test in 0.000s\n\nOK\n", 0),
        &limits,
        Some("python3 -m unittest -v tests/test_calc.py"),
    );
    assert!(pass.is_empty(), "{pass:#?}");

    // Syntax error traceback during unittest loading -> Environment / ModuleLoad / Blocking.
    let syntax = super::harness_diagnostics_with_command(
        Some(TestAdapter::Unittest),
        &make_process(
            "",
            "Traceback (most recent call last):\n  File \"/usr/lib/python3.12/unittest/loader.py\", line 137, in loadTestsFromName\n    module = __import__(module_name)\n  File \"tests/test_bad.py\", line 4\n    return (\n           ^\nSyntaxError: '(' was never closed\n",
            1,
        ),
        &limits,
        Some("python3 -m unittest -v tests/test_bad.py"),
    );
    assert!(
        syntax.iter().any(|d| {
            d.domain == FailureDomain::Environment
                && d.kind == FailureKind::ModuleLoad
                && d.impact == DiagnosticImpact::Blocking
                && d.message.contains("SyntaxError")
        }),
        "{syntax:#?}"
    );
}

#[test]
fn pytest_stdout_sandbox_denials_and_nested_pytester_sessions_do_not_false_gate() {
    let limits = ExecutionLimits {
        timeout_seconds: 10.0,
        memory_mb: 512,
        runtime_profile: RuntimeProfile::LocalTrusted,
        network_policy: NetworkPolicy::Deny,
    };
    let make_process = |stdout: &str, stderr: &str, code: i32| ExecutionResult {
        stdout: stdout.into(),
        stderr: stderr.into(),
        exit_code: Some(code),
        timed_out: false,
        memory_error: false,
        duration_ms: 10,
        termination: Some(crate::types::ProcessTermination {
            kind: crate::types::ProcessTerminationKind::Exited,
            exit_code: Some(code),
            signal: None,
            signal_name: None,
        }),
        diagnostics: vec![],
    };

    // 1. Sandbox process spawn denial printed to pytest stdout (pylint-6528 / pytest-10081 pattern)
    // must classify as Environment / ProcessSpawnDenied (Blocking), NEVER TargetCode / AssertionFailure.
    let spawn_denied_stdout = "\
============================= test session starts ==============================
collected 2 items
tests/test_self.py .F                                                    [100%]
=================================== FAILURES ===================================
___________________________ TestRunTC.test_version _____________________________
E   PermissionError: court-jester process spawn denied
=========================== short test summary info ============================
FAILED tests/test_self.py::TestRunTC::test_version - PermissionError: court-jester process spawn denied
========================= 1 failed, 1 passed in 0.20s ==========================
";
    let spawn_diags = super::harness_diagnostics_with_command(
        Some(TestAdapter::Pytest),
        &make_process(spawn_denied_stdout, "", 1),
        &limits,
        Some("python3 -m pytest -s tests/test_self.py"),
    );
    assert!(
        spawn_diags.iter().any(|d| {
            d.domain == FailureDomain::Environment
                && d.kind == FailureKind::ProcessSpawnDenied
                && d.impact == DiagnosticImpact::Blocking
        }),
        "expected ProcessSpawnDenied diagnostic: {spawn_diags:#?}"
    );
    assert!(
        spawn_diags
            .iter()
            .all(|d| d.kind != FailureKind::AssertionFailure),
        "sandbox process denial must never promote to AssertionFailure: {spawn_diags:#?}"
    );

    // 2. Sandbox network denial printed to pytest stdout (requests-1766/1724 pattern)
    // must classify as Environment / NetworkDenied (Blocking), NEVER AssertionFailure.
    let net_denied_stdout = "\
============================= test session starts ==============================
collected 1 item
test_requests.py F                                                       [100%]
=================================== FAILURES ===================================
_______________________ test_BASICAUTH_TUPLE_HTTP_200 __________________________
E   PermissionError: court-jester network access denied
=========================== short test summary info ============================
FAILED test_requests.py::test_BASICAUTH_TUPLE_HTTP_200 - PermissionError: court-jester network access denied
============================== 1 failed in 0.15s ===============================
";
    let net_diags = super::harness_diagnostics_with_command(
        Some(TestAdapter::Pytest),
        &make_process(net_denied_stdout, "", 1),
        &limits,
        Some("python3 -m pytest -s test_requests.py"),
    );
    assert!(
        net_diags.iter().any(|d| {
            d.domain == FailureDomain::Environment
                && d.kind == FailureKind::NetworkDenied
                && d.impact == DiagnosticImpact::Blocking
        }),
        "expected NetworkDenied diagnostic: {net_diags:#?}"
    );
    assert!(
        net_diags
            .iter()
            .all(|d| d.kind != FailureKind::AssertionFailure),
        "sandbox network denial must never promote to AssertionFailure: {net_diags:#?}"
    );

    // 3. Passing outer pytest run with nested pytester failures printed under `-s`
    // (pytest-5787 pattern) must produce ZERO diagnostics.
    let pytester_pass_stdout = "\
============================= test session starts ==============================
collected 2 items
testing/test_reports.py ============================= test session starts ==============================
collected 2 items
test_inner.py F.                                                         [100%]
=================================== FAILURES ===================================
____________________________________ test_a ____________________________________
>   def test_a(): assert False
E   AssertionError: assert False
========================= 1 failed, 1 passed in 0.01s ==========================
.============================= test session starts ==============================
collected 1 item
test_inner2.py .                                                         [100%]
============================== 1 passed in 0.00s ===============================
.
============================== 2 passed in 0.40s ===============================
";
    let pass_diags = super::harness_diagnostics_with_command(
        Some(TestAdapter::Pytest),
        &make_process(pytester_pass_stdout, "", 0),
        &limits,
        Some("python3 -m pytest -s testing/test_reports.py"),
    );
    assert!(
        pass_diags.is_empty(),
        "passing outer pytest with nested pytester failures must not fail: {pass_diags:#?}"
    );

    // 4. Failing outer pytest after nested pytester failures must report ONLY the outer
    // failure (or outer missing-fixture error), ignoring inner pytester `FAILED` lines.
    let pytester_outer_fixture_err = "\
============================= test session starts ==============================
collected 2 items
testing/test_reports.py ============================= test session starts ==============================
collected 1 item
test_inner.py F                                                          [100%]
=================================== FAILURES ===================================
____________________________________ test_a ____________________________________
E   AssertionError: inner expected fail
FAILED test_inner.py::test_a - AssertionError: inner expected fail
============================== 1 failed in 0.01s ===============================
.E
==================================== ERRORS ====================================
_____________________ ERROR at setup of test_outer_case ________________________
file testing/test_reports.py, line 40
E       fixture 'missing_plugin_fixture' not found
========================= 1 passed, 1 error in 0.25s ===========================
";
    let outer_err_diags = super::harness_diagnostics_with_command(
        Some(TestAdapter::Pytest),
        &make_process(pytester_outer_fixture_err, "", 1),
        &limits,
        Some("python3 -m pytest -s testing/test_reports.py"),
    );
    assert!(
        outer_err_diags.iter().any(|d| {
            d.domain == FailureDomain::Environment
                && d.kind == FailureKind::InvalidConfiguration
                && d.message.contains("missing_plugin_fixture")
        }),
        "inner pytester FAILED must not mask outer missing fixture error: {outer_err_diags:#?}"
    );
    assert!(
        outer_err_diags
            .iter()
            .all(|d| d.kind != FailureKind::AssertionFailure),
        "inner pytester AssertionError must not promote outer setup error to AssertionFailure: {outer_err_diags:#?}"
    );
}
