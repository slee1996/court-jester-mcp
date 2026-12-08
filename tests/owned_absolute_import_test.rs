use court_jester::resolve_execution_context;
use court_jester::tools::sandbox::execute_harness;
use court_jester::types::*;

async fn absolute_import(runtime: HarnessRuntime, commonjs: bool, profile: RuntimeProfile) {
    let root = tempfile::tempdir().unwrap();
    let extension = if commonjs { "cjs" } else { "mjs" };
    let source = root.path().join(format!("library.{extension}"));
    let original = if commonjs {
        "module.exports = {marker: 'candidate', owner: __filename};\n"
    } else {
        "export const marker = 'candidate'; export const owner = new URL(import.meta.url);\n"
    };
    std::fs::write(&source, original).unwrap();
    let canonical = source.canonicalize().unwrap();
    let context = resolve_execution_context(ContextRequest {
        invocation_dir: root.path(),
        explicit_project_dir: Some(root.path()),
        target_file: Some(&source),
        test_file: None,
        language: Language::TypeScript,
        virtual_file_path: None,
    })
    .unwrap();
    let literal = serde_json::to_string(&canonical.to_string_lossy()).unwrap();
    let code = if commonjs {
        format!("const fs = require('node:fs'); const target = require({literal}); if (target !== require('./library.cjs')) throw new Error('split module identity'); try {{ fs.writeFileSync(target.owner, 'owned mutation'); }} catch(error) {{ if (error.code !== 'EROFS' && error.code !== 'EACCES') throw error; }} console.log(target.marker);\n")
    } else {
        format!("import {{writeFileSync}} from 'node:fs'; import {{pathToFileURL}} from 'node:url'; const target = await import(pathToFileURL({literal}).href); if (target !== await import('./library.mjs')) throw new Error('split module identity'); try {{ writeFileSync(target.owner, 'owned mutation'); }} catch(error) {{ if (error.code !== 'EROFS' && error.code !== 'EACCES') throw error; }} console.log(target.marker);\n")
    };
    let source_name = canonical.to_str().unwrap();
    let result = execute_harness(
        &context,
        HarnessSpec {
            kind: HarnessKind::Standalone,
            runtime,
            test_adapter: None,
            source_mode: SourceMode::TypeScript,
            artifact: HarnessArtifact::Generated {
                code,
                relative_path: format!("probe.{extension}").into(),
            },
            args: vec![],
            network: NetworkPolicy::Deny,
        },
        SandboxOptions {
            timeout_seconds: 20.0,
            memory_mb: 512,
            runtime_profile: profile,
            network_policy: NetworkPolicy::Deny,
            harness_args: &[],
            docker_image: (profile == RuntimeProfile::Isolated)
                .then_some(DEFAULT_TYPESCRIPT_DOCKER_IMAGE),
            project_dir: root.path().to_str(),
            source_file: Some(source_name),
            instrumentation_target: None,
            instrumented_source: None,
        },
    )
    .await
    .process;
    assert_eq!(result.exit_code, Some(0), "{result:#?}");
    assert_eq!(result.stdout.trim(), "candidate");
    assert_eq!(
        std::fs::read_to_string(&source).unwrap(),
        original,
        "absolute import wrote to the caller's source instead of the owned source"
    );
}

#[tokio::test]
async fn node_esm_and_commonjs_absolute_imports_are_owned() {
    absolute_import(
        HarnessRuntime::NodeScript,
        false,
        RuntimeProfile::LocalTrusted,
    )
    .await;
    absolute_import(
        HarnessRuntime::NodeScript,
        true,
        RuntimeProfile::LocalTrusted,
    )
    .await;
}

#[tokio::test]
#[ignore = "requires a real installed Bun runtime"]
async fn bun_absolute_imports_are_owned() {
    absolute_import(
        HarnessRuntime::BunScript,
        false,
        RuntimeProfile::LocalTrusted,
    )
    .await;
    absolute_import(
        HarnessRuntime::BunScript,
        true,
        RuntimeProfile::LocalTrusted,
    )
    .await;
}

#[tokio::test]
#[ignore = "requires Docker and node:24-bookworm-slim"]
async fn isolated_absolute_imports_map_host_source_identity_to_the_owned_mount() {
    absolute_import(HarnessRuntime::NodeScript, false, RuntimeProfile::Isolated).await;
    absolute_import(HarnessRuntime::NodeScript, true, RuntimeProfile::Isolated).await;
}
