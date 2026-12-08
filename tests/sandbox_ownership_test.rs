#![cfg(unix)]

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use court_jester::resolve_execution_context;
use court_jester::tools::sandbox::{execute_harness, OwnedWorkspace};
use court_jester::types::{
    ContextRequest, ExecutionContext, HarnessArtifact, HarnessKind, HarnessRuntime, HarnessSpec,
    Language, NetworkPolicy, ProcessTerminationKind, RuntimeProfile, SandboxOptions, SourceMode,
};
use sha2::{Digest, Sha256};

struct Worktrees {
    _root: tempfile::TempDir,
    owner: PathBuf,
    candidate: PathBuf,
}

impl Worktrees {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let owner = root.path().join("owner");
        let candidate = root.path().join("candidate");
        std::fs::create_dir_all(owner.join("packages/library/src")).unwrap();
        std::fs::create_dir_all(owner.join("tests")).unwrap();
        std::fs::write(
            owner.join("package.json"),
            r#"{"name":"ownership-fixture","type":"module","private":true}"#,
        )
        .unwrap();
        std::fs::write(
            owner.join("packages/library/package.json"),
            r#"{"name":"@fixture/library","type":"module","exports":"./src/value.mjs"}"#,
        )
        .unwrap();
        std::fs::write(
            owner.join("packages/library/src/value.mjs"),
            "export const marker = 'owner';\n",
        )
        .unwrap();
        std::fs::write(owner.join("tests/existing.mjs"), probe("pass", None)).unwrap();
        for arguments in [
            vec!["init"],
            vec!["add", "."],
            vec![
                "-c",
                "user.name=Fixture",
                "-c",
                "user.email=fixture@example.invalid",
                "-c",
                "core.hooksPath=/dev/null",
                "commit",
                "-m",
                "fixture",
            ],
            vec!["worktree", "add", "--detach", "../candidate"],
        ] {
            let output = Command::new("git")
                .args([
                    "-c",
                    "core.hooksPath=/dev/null",
                    "-c",
                    "commit.gpgSign=false",
                ])
                .args(arguments)
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .current_dir(&owner)
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
        }
        std::fs::write(
            candidate.join("packages/library/src/value.mjs"),
            "export const marker = 'candidate';\n",
        )
        .unwrap();
        let modules = owner.join("node_modules");
        std::fs::create_dir_all(modules.join("@fixture")).unwrap();
        std::os::unix::fs::symlink("../../packages/library", modules.join("@fixture/library"))
            .unwrap();
        let store = modules.join(".pnpm/toolbox@1.0.0/node_modules/toolbox");
        std::fs::create_dir_all(&store).unwrap();
        std::fs::write(
            store.join("package.json"),
            r#"{"name":"toolbox","type":"module","exports":"./index.mjs"}"#,
        )
        .unwrap();
        std::fs::write(
            store.join("index.mjs"),
            "export const dependency = 'unchanged';\n",
        )
        .unwrap();
        std::os::unix::fs::symlink(
            ".pnpm/toolbox@1.0.0/node_modules/toolbox",
            modules.join("toolbox"),
        )
        .unwrap();
        std::os::unix::fs::symlink("../owner/node_modules", candidate.join("node_modules"))
            .unwrap();
        Self {
            _root: root,
            owner,
            candidate,
        }
    }

    fn context(&self) -> ExecutionContext {
        resolve_execution_context(ContextRequest {
            invocation_dir: &self.candidate,
            explicit_project_dir: Some(&self.candidate),
            target_file: Some(&self.candidate.join("packages/library/src/value.mjs")),
            test_file: None,
            language: Language::TypeScript,
            virtual_file_path: None,
        })
        .unwrap()
    }

    fn hashes(&self) -> BTreeMap<PathBuf, String> {
        fn visit(root: &Path, path: &Path, hashes: &mut BTreeMap<PathBuf, String>) {
            for entry in std::fs::read_dir(path).unwrap() {
                let entry = entry.unwrap();
                if entry.file_name() == ".git" {
                    continue;
                }
                let kind = entry.file_type().unwrap();
                if kind.is_dir() {
                    visit(root, &entry.path(), hashes);
                } else if kind.is_file() {
                    hashes.insert(
                        entry.path().strip_prefix(root).unwrap().to_path_buf(),
                        format!("{:x}", Sha256::digest(std::fs::read(entry.path()).unwrap())),
                    );
                } else if kind.is_symlink() {
                    hashes.insert(
                        entry.path().strip_prefix(root).unwrap().to_path_buf(),
                        format!(
                            "link:{}",
                            std::fs::read_link(entry.path()).unwrap().display()
                        ),
                    );
                }
            }
        }
        let mut hashes = BTreeMap::new();
        visit(self._root.path(), &self.owner, &mut hashes);
        visit(self._root.path(), &self.candidate, &mut hashes);
        hashes
    }
}

fn options(context: &ExecutionContext, timeout: f64) -> SandboxOptions<'_> {
    SandboxOptions {
        timeout_seconds: timeout,
        memory_mb: 512,
        runtime_profile: RuntimeProfile::LocalTrusted,
        network_policy: NetworkPolicy::Deny,
        harness_args: &[],
        docker_image: None,
        project_dir: context.workspace_root.to_str(),
        source_file: context
            .target_source
            .source_file
            .as_deref()
            .and_then(Path::to_str),
        instrumentation_target: None,
        instrumented_source: None,
    }
}

fn harness(artifact: HarnessArtifact) -> HarnessSpec {
    HarnessSpec {
        kind: HarnessKind::Standalone,
        runtime: HarnessRuntime::NodeScript,
        test_adapter: None,
        source_mode: SourceMode::TypeScript,
        artifact,
        args: Vec::new(),
        network: NetworkPolicy::Deny,
    }
}

fn probe(outcome: &str, ready: Option<&Path>) -> String {
    let ready = ready
        .map(|path| {
            format!(
                "writeFileSync({}, process.cwd());",
                serde_json::to_string(path.to_str().unwrap()).unwrap()
            )
        })
        .unwrap_or_default();
    let finish = match outcome {
        "interrupt" => "process.kill(process.pid, 'SIGINT'); await new Promise(() => {});",
        "fail" => "throw new Error('fixture assertion failed');",
        "timeout" | "cancel" => "await new Promise(() => { setInterval(() => {}, 1000); });",
        _ => "console.log('owned-candidate-and-dependency');",
    };
    format!(
        r#"
import {{ marker }} from '@fixture/library';
import {{ dependency }} from 'toolbox';
import {{ writeFileSync }} from 'node:fs';
import {{ fileURLToPath }} from 'node:url';
if (marker !== 'candidate' || dependency !== 'unchanged') throw new Error('wrong workspace ownership: ' + marker);
writeFileSync(fileURLToPath(import.meta.resolve('@fixture/library')), "export const marker = 'owned-mutant';\n");
writeFileSync(fileURLToPath(import.meta.resolve('toolbox')), "export const dependency = 'owned-mutant';\n");
{ready}
{finish}
"#
    )
}

#[tokio::test]
async fn generated_and_existing_harnesses_own_source_and_pnpm_dependency_writes() {
    let fixture = Worktrees::new();
    for existing in [false, true] {
        for outcome in ["pass", "fail", "timeout", "interrupt"] {
            let context = fixture.context();
            let code = probe(outcome, None);
            let artifact = if existing {
                std::fs::write(fixture.candidate.join("tests/existing.mjs"), &code).unwrap();
                HarnessArtifact::Existing {
                    relative_path: "tests/existing.mjs".into(),
                }
            } else {
                HarnessArtifact::Generated {
                    relative_path: "tests/generated.mjs".into(),
                    code,
                }
            };
            let before = fixture.hashes();
            let result = execute_harness(
                &context,
                harness(artifact),
                options(&context, if outcome == "timeout" { 0.5 } else { 10.0 }),
            )
            .await
            .process;
            match outcome {
                "pass" => {
                    assert_eq!(result.exit_code, Some(0), "{result:?}");
                    assert!(
                        result.stdout.contains("owned-candidate-and-dependency"),
                        "{result:?}"
                    );
                }
                "fail" => {
                    assert_eq!(result.exit_code, Some(1), "{result:?}");
                    assert!(
                        result.stderr.contains("fixture assertion failed"),
                        "{result:?}"
                    );
                }
                "timeout" => assert!(result.timed_out, "{result:?}"),
                "interrupt" => assert_eq!(
                    result.termination.as_ref().unwrap().kind,
                    ProcessTerminationKind::Signaled,
                    "{result:?}"
                ),
                _ => unreachable!(),
            }
            assert_eq!(
                fixture.hashes(),
                before,
                "external write after {outcome}, existing={existing}"
            );
        }
    }
}

#[tokio::test]
async fn concurrent_cancellation_cleans_only_its_owned_workspace() {
    let fixture = Worktrees::new();
    let rendezvous = tempfile::tempdir().unwrap();
    let before = fixture.hashes();
    let mut tasks = Vec::new();
    for index in 0..4 {
        let context = fixture.context();
        let ready = rendezvous.path().join(format!("ready-{index}"));
        let code = probe("cancel", Some(&ready));
        let task = tokio::spawn(async move {
            execute_harness(
                &context,
                harness(HarnessArtifact::Generated {
                    code,
                    relative_path: "tests/cancel.mjs".into(),
                }),
                options(&context, 10.0),
            )
            .await
        });
        tasks.push((task, ready));
    }
    tokio::time::timeout(Duration::from_secs(5), async {
        while tasks.iter().any(|(_, ready)| !ready.exists()) {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("concurrent ownership probes did not start");
    let workspaces = tasks
        .iter()
        .map(|(_, ready)| PathBuf::from(std::fs::read_to_string(ready).unwrap()))
        .collect::<Vec<_>>();
    assert_eq!(
        workspaces
            .iter()
            .collect::<std::collections::HashSet<_>>()
            .len(),
        4
    );
    for (task, _) in tasks {
        task.abort();
        assert!(task.await.unwrap_err().is_cancelled());
    }
    assert!(
        workspaces.iter().all(|workspace| !workspace.exists()),
        "cancelled workspace lease survived"
    );
    assert_eq!(fixture.hashes(), before);
    let context = fixture.context();
    let result = execute_harness(
        &context,
        harness(HarnessArtifact::Generated {
            code: probe("pass", None),
            relative_path: "tests/pass.mjs".into(),
        }),
        options(&context, 10.0),
    )
    .await
    .process;
    assert_eq!(result.exit_code, Some(0), "{result:?}");
    assert_eq!(fixture.hashes(), before);
}

#[tokio::test]
async fn external_source_links_fail_closed_before_any_harness_runs() {
    let fixture = Worktrees::new();
    let outside = tempfile::tempdir().unwrap();
    std::fs::write(outside.path().join("sentinel.mjs"), "external-original\n").unwrap();
    std::os::unix::fs::symlink(outside.path(), fixture.candidate.join("external-source")).unwrap();
    let before = fixture.hashes();
    let context = fixture.context();
    let result = execute_harness(
        &context,
        harness(HarnessArtifact::Generated {
            code: "throw new Error('must not launch');".into(),
            relative_path: "tests/rejected.mjs".into(),
        }),
        options(&context, 10.0),
    )
    .await
    .process;
    assert_eq!(
        result.termination.unwrap().kind,
        ProcessTerminationKind::LaunchFailed
    );
    assert!(
        result.stderr.contains("source symlink escapes"),
        "{}",
        result.stderr
    );
    assert_eq!(fixture.hashes(), before);
    assert_eq!(
        std::fs::read_to_string(outside.path().join("sentinel.mjs")).unwrap(),
        "external-original\n"
    );
}

#[test]
fn mutation_api_rejects_absolute_parent_and_external_destination_links() {
    let fixture = Worktrees::new();
    let before = fixture.hashes();
    let snapshot = OwnedWorkspace::new(&fixture.context(), RuntimeProfile::LocalTrusted).unwrap();
    assert!(snapshot
        .write(Path::new("../escaped.mjs"), b"mutant")
        .is_err());
    assert!(snapshot
        .write(
            &fixture.owner.join("packages/library/src/value.mjs"),
            b"mutant"
        )
        .is_err());
    std::os::unix::fs::symlink(&fixture.owner, snapshot.root().join("escape")).unwrap();
    assert!(snapshot
        .write(
            Path::new("escape/packages/library/src/value.mjs"),
            b"mutant"
        )
        .is_err());
    assert!(snapshot
        .write(Path::new("escape/new-directory/value.mjs"), b"mutant")
        .is_err());
    let mutant = snapshot
        .write(
            Path::new("packages/library/src/value.mjs"),
            b"export const marker = 'mutant';\n",
        )
        .unwrap();
    assert!(mutant.starts_with(snapshot.root()));
    assert_eq!(
        std::fs::read_to_string(
            snapshot
                .root()
                .join("node_modules/@fixture/library/src/value.mjs")
        )
        .unwrap(),
        "export const marker = 'mutant';\n"
    );
    assert_eq!(fixture.hashes(), before);
    assert!(!fixture.owner.join("new-directory").exists());
}

#[tokio::test]
async fn external_dependency_links_are_private_not_read_write_aliases() {
    let fixture = Worktrees::new();
    let external = tempfile::tempdir().unwrap();
    std::fs::write(
        external.path().join("package.json"),
        r#"{"name":"external-tool","type":"module","exports":"./index.mjs"}"#,
    )
    .unwrap();
    std::fs::write(
        external.path().join("index.mjs"),
        "export const marker = 'external-original';\n",
    )
    .unwrap();
    std::os::unix::fs::symlink(
        external.path(),
        fixture.owner.join("node_modules/external-tool"),
    )
    .unwrap();
    let before = fixture.hashes();
    let context = fixture.context();
    let result = execute_harness(&context, harness(HarnessArtifact::Generated {
        relative_path: "tests/external.mjs".into(),
        code: "import { marker } from 'external-tool';\nimport { writeFileSync } from 'node:fs';\nimport { fileURLToPath } from 'node:url';\nif (marker !== 'external-original') throw new Error('wrong external dependency');\nwriteFileSync(fileURLToPath(import.meta.resolve('external-tool')), 'owned dependency mutation');\nconsole.log('external-dependency-owned');\n".into(),
    }), options(&context, 10.0)).await.process;
    assert_eq!(result.exit_code, Some(0), "{result:?}");
    assert!(result.stdout.contains("external-dependency-owned"));
    assert_eq!(fixture.hashes(), before);
    assert_eq!(
        std::fs::read_to_string(external.path().join("index.mjs")).unwrap(),
        "export const marker = 'external-original';\n"
    );
}

#[tokio::test]
async fn undeclared_inline_execution_does_not_materialize_callers_source_tree() {
    let fixture = Worktrees::new();
    let external = tempfile::tempdir().unwrap();
    std::os::unix::fs::symlink(
        external.path(),
        fixture.candidate.join("unrelated-external-source"),
    )
    .unwrap();
    let mut context = fixture.context();
    context.target_source.source_file = None;
    let mut limits = options(&context, 10.0);
    limits.project_dir = None;
    let result = execute_harness(
        &context,
        harness(HarnessArtifact::Generated {
            relative_path: ".court-jester/inline.mjs".into(),
            code: "console.log('inline-owned');\n".into(),
        }),
        limits,
    )
    .await
    .process;
    assert_eq!(result.exit_code, Some(0), "{result:?}");
    assert_eq!(result.stdout.trim(), "inline-owned");
    assert!(!fixture.candidate.join(".court-jester").exists());
}

#[test]
fn cli_source_snapshot_preserves_original_project_python_environment() {
    let root = tempfile::tempdir().unwrap();
    let project = root.path().join("project");
    std::fs::create_dir(&project).unwrap();
    let environment = project.join(".venv");
    let created = Command::new("python3")
        .args(["-m", "venv", "--without-pip"])
        .arg(&environment)
        .output()
        .unwrap();
    assert!(
        created.status.success(),
        "{}",
        String::from_utf8_lossy(&created.stderr)
    );
    let python = environment.join("bin/python3");
    let located = Command::new(&python)
        .args([
            "-c",
            "import sysconfig; print(sysconfig.get_path('purelib'))",
        ])
        .output()
        .unwrap();
    assert!(located.status.success());
    let site = PathBuf::from(String::from_utf8(located.stdout).unwrap().trim());
    std::fs::write(
        site.join("installed_ownership_fixture.py"),
        "marker = 'project-environment-preserved'\n",
    )
    .unwrap();
    let source = project.join("entry.py");
    let code = format!("import installed_ownership_fixture\nimport os\nimport sys\nassert os.path.realpath(sys.prefix) == os.path.realpath({})\nprint(installed_ownership_fixture.marker)\n", serde_json::to_string(environment.to_str().unwrap()).unwrap());
    std::fs::write(&source, &code).unwrap();
    let before = std::fs::read(&source).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_court-jester"))
        .args(["execute", "--file"])
        .arg(&source)
        .args(["--language", "python", "--project-dir"])
        .arg(&project)
        .env_remove("VIRTUAL_ENV")
        .current_dir(root.path())
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let execution: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(execution["exit_code"], 0, "{execution}");
    assert!(
        execution["stdout"]
            .as_str()
            .unwrap()
            .contains("project-environment-preserved"),
        "{execution}"
    );
    assert_eq!(std::fs::read(&source).unwrap(), before);
    assert!(
        !site.join("__pycache__").exists(),
        "execution wrote bytecode into the original project environment"
    );
}

#[tokio::test]
async fn relative_and_filesystem_alias_source_paths_share_owned_instrumentation_identity() {
    let fixture = Worktrees::new();
    let alias = fixture._root.path().join("candidate-alias");
    std::os::unix::fs::symlink(&fixture.candidate, &alias).unwrap();
    let paths = [
        PathBuf::from("packages/library/src/value.mjs"),
        alias.join("packages/library/src/value.mjs"),
    ];
    let before = fixture.hashes();
    for source in paths {
        let context = fixture.context();
        let mut limits = options(&context, 10.0);
        limits.source_file = source.to_str();
        limits.instrumentation_target = source.to_str();
        limits.instrumented_source = Some("export const marker = 'owned-instrumentation';\n");
        let result = execute_harness(&context, harness(HarnessArtifact::Generated {
            relative_path: "tests/mapped-source.mjs".into(),
            code: "import { marker } from '@fixture/library';\nif (marker !== 'owned-instrumentation') throw new Error('source identity was not mapped: ' + marker);\nconsole.log(marker);\n".into(),
        }), limits).await.process;
        assert_eq!(
            result.exit_code,
            Some(0),
            "source={}; {result:?}",
            source.display()
        );
        assert_eq!(result.stdout.trim(), "owned-instrumentation");
        assert_eq!(fixture.hashes(), before);
    }
}

#[tokio::test]
async fn nonexistent_generated_source_paths_normalize_under_the_declared_workspace() {
    let fixture = Worktrees::new();
    let before = fixture.hashes();
    let context = fixture.context();
    let mut limits = options(&context, 10.0);
    limits.source_file = Some("generated/deep/../entry.mjs");
    let result = execute_harness(
        &context,
        harness(HarnessArtifact::Generated {
            relative_path: "generated/entry.mjs".into(),
            code: "console.log('generated-source-owned');\n".into(),
        }),
        limits,
    )
    .await
    .process;
    assert_eq!(result.exit_code, Some(0), "{result:?}");
    assert_eq!(result.stdout.trim(), "generated-source-owned");
    assert_eq!(fixture.hashes(), before);
}

#[test]
fn python_authoritative_alias_import_covers_the_canonical_owned_source() {
    let fixture = Worktrees::new();
    let source = fixture.candidate.join("real.py");
    let alias = fixture.candidate.join("library.py");
    let check = fixture.candidate.join("check.py");
    std::fs::write(
        &source,
        "def increment(value: int) -> int:\n    return value + 1\n",
    )
    .unwrap();
    std::os::unix::fs::symlink("real.py", &alias).unwrap();
    std::fs::write(
        &check,
        "from library import increment\nassert increment(41) == 42\n",
    )
    .unwrap();
    let before = fixture.hashes();
    let output = Command::new(env!("CARGO_BIN_EXE_court-jester"))
        .args(["verify", "--file"])
        .arg(&alias)
        .args(["--test-file"])
        .arg(&check)
        .args(["--language", "python", "--project-dir"])
        .arg(&fixture.candidate)
        .args([
            "--tests-only",
            "--coverage-gate",
            "none",
            "--summary",
            "json",
        ])
        .env_remove("VIRTUAL_ENV")
        .current_dir(&fixture.candidate)
        .output()
        .unwrap();
    let report: serde_json::Value =
        serde_json::from_slice(&output.stdout).unwrap_or_else(|error| {
            panic!(
                "{error}; stdout={}; stderr={}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            )
        });
    let test = report["stages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|stage| stage["name"] == "test")
        .expect("authoritative stage must run");
    assert_eq!(test["status"], "passed", "{report}");
    assert_eq!(
        test["detail"]["authoritative_test_covered_surfaces"], 1,
        "{report}"
    );
    assert_eq!(
        test["detail"]["instrumentation_overlay"]["supported"], true,
        "{report}"
    );
    assert_eq!(fixture.hashes(), before);
}

#[tokio::test]
async fn source_file_and_directory_aliases_preserve_one_owned_node_module_identity() {
    let fixture = Worktrees::new();
    let modules = fixture.candidate.join("modules");
    std::fs::create_dir(&modules).unwrap();
    let source = modules.join("real.mjs");
    let original = "globalThis.__ownedIdentityLoads = (globalThis.__ownedIdentityLoads || 0) + 1;\nexport const identity = {};\nexport const marker = 'original';\n";
    std::fs::write(&source, original).unwrap();
    std::os::unix::fs::symlink("modules/real.mjs", fixture.candidate.join("library.mjs")).unwrap();
    std::os::unix::fs::symlink("modules", fixture.candidate.join("module-alias")).unwrap();
    std::fs::write(fixture.candidate.join("check.mjs"), "import * as canonical from './modules/real.mjs';\nimport * as fileAlias from './library.mjs';\nimport * as directoryAlias from './module-alias/real.mjs';\nif (canonical !== fileAlias || canonical !== directoryAlias || canonical.identity !== fileAlias.identity || globalThis.__ownedIdentityLoads !== 1 || canonical.marker !== 'owned-mutation') throw new Error('source alias identity diverged');\nconsole.log('one-owned-module');\n").unwrap();
    let before = fixture.hashes();
    let context = resolve_execution_context(ContextRequest {
        invocation_dir: &fixture.candidate,
        explicit_project_dir: Some(&fixture.candidate),
        target_file: Some(&source),
        test_file: None,
        language: Language::TypeScript,
        virtual_file_path: None,
    })
    .unwrap();
    let snapshot = OwnedWorkspace::new(&context, RuntimeProfile::LocalTrusted).unwrap();
    let mutant = original.replace("'original'", "'owned-mutation'");
    let written = snapshot
        .write(Path::new("library.mjs"), mutant.as_bytes())
        .unwrap();
    assert_eq!(written, snapshot.root().join("modules/real.mjs"));
    assert_eq!(
        std::fs::canonicalize(snapshot.root().join("library.mjs")).unwrap(),
        written
    );
    assert!(court_jester::tools::sandbox::write_owned_file(
        snapshot.root(),
        Path::new("library.mjs"),
        b"must reject leaf alias"
    )
    .is_err());
    let result = execute_harness(
        snapshot.context(),
        harness(HarnessArtifact::Existing {
            relative_path: "check.mjs".into(),
        }),
        options(snapshot.context(), 10.0),
    )
    .await
    .process;
    assert_eq!(result.exit_code, Some(0), "{result:?}");
    assert_eq!(result.stdout.trim(), "one-owned-module");
    let generated = execute_harness(
        snapshot.context(),
        harness(HarnessArtifact::Generated {
            relative_path: "library.mjs".into(),
            code: "console.log('canonical-generated-alias');\n".into(),
        }),
        options(snapshot.context(), 10.0),
    )
    .await
    .process;
    assert_eq!(generated.exit_code, Some(0), "{generated:?}");
    assert_eq!(generated.stdout.trim(), "canonical-generated-alias");
    assert_eq!(fixture.hashes(), before);
}

#[tokio::test]
async fn external_dependency_objects_preserve_nearest_broken_package_resolution() {
    let fixture = Worktrees::new();
    let external = tempfile::tempdir().unwrap();
    let nearer = external.path().join("node_modules/fixture-package");
    let farther = fixture
        .candidate
        .join("packages/library/node_modules/fixture-package");
    std::fs::create_dir_all(&nearer).unwrap();
    std::fs::create_dir_all(&farther).unwrap();
    std::fs::write(
        external.path().join("package.json"),
        r#"{"name":"external-consumer","type":"module","exports":"./index.mjs"}"#,
    )
    .unwrap();
    std::fs::write(
        external.path().join("index.mjs"),
        "import { marker } from 'fixture-package';\nconsole.log(marker);\n",
    )
    .unwrap();
    std::fs::write(
        nearer.join("package.json"),
        r#"{"name":"fixture-package","type":"module","exports":"./missing.mjs"}"#,
    )
    .unwrap();
    std::fs::write(
        farther.join("package.json"),
        r#"{"name":"fixture-package","type":"module","exports":"./index.mjs"}"#,
    )
    .unwrap();
    std::fs::write(
        farther.join("index.mjs"),
        "export const marker = 'must-not-load-farther-package';\n",
    )
    .unwrap();
    std::os::unix::fs::symlink(
        external.path(),
        fixture.owner.join("node_modules/external-consumer"),
    )
    .unwrap();
    let before = fixture.hashes();
    let context = fixture.context();
    let result = execute_harness(
        &context,
        harness(HarnessArtifact::Generated {
            relative_path: "tests/external-nearer.mjs".into(),
            code: "import 'external-consumer';\n".into(),
        }),
        options(&context, 10.0),
    )
    .await
    .process;
    assert_ne!(result.exit_code, Some(0), "{result:?}");
    assert!(result.stderr.contains("missing.mjs"), "{result:?}");
    assert!(
        !result.stdout.contains("must-not-load-farther-package"),
        "{result:?}"
    );
    assert_eq!(fixture.hashes(), before);
    assert!(!external
        .path()
        .join("node_modules/fixture-package/missing.mjs")
        .exists());
}
