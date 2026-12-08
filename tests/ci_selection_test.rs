use serde_json::Value;
use std::fs;
use std::path::Path;
use std::process::{Command, Output};

fn git(root: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .current_dir(root)
        .args(args)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "git {:?} failed: {}",
        args,
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap().trim().to_string()
}

fn init_repo() -> (tempfile::TempDir, String) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    git(root, &["init", "--quiet"]);
    git(root, &["config", "user.name", "Tests"]);
    git(root, &["config", "user.email", "tests@example.com"]);
    fs::write(
        root.join("clean.py"),
        "from typing import Literal\ndef ok(flag: Literal[True, False]) -> bool:\n    return flag\n",
    )
    .unwrap();
    fs::write(
        root.join("clean.ts"),
        "export function ok(flag: boolean): boolean {\n  return flag;\n}\n",
    )
    .unwrap();
    fs::write(root.join("README.md"), "# Fixture\n").unwrap();
    git(root, &["add", "."]);
    git(root, &["commit", "--quiet", "-m", "initial"]);
    let base = git(root, &["rev-parse", "HEAD"]);
    (dir, base)
}

fn run_ci(root: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_court-jester"))
        .current_dir(root)
        .args(args)
        .output()
        .unwrap()
}

#[test]
fn working_tree_ci_discovers_unstaged_and_staged_modifications_against_head() {
    let (dir, base) = init_repo();
    let root = dir.path();

    // Unstaged working-tree bug in Python + staged working-tree clean edit in TypeScript.
    fs::write(
        root.join("clean.py"),
        "from typing import Literal\ndef ok(flag: Literal['', 'x']) -> str:\n    return flag[0]\n",
    )
    .unwrap();
    fs::write(
        root.join("clean.ts"),
        "export function ok(flag: boolean): boolean {\n  return !flag;\n}\n",
    )
    .unwrap();
    git(root, &["add", "clean.ts"]);

    let output = run_ci(
        root,
        &[
            "ci",
            "--base",
            &base,
            "--candidate-state",
            "working-tree",
            "--report",
            "json",
        ],
    );
    assert_eq!(
        output.status.code(),
        Some(1),
        "working-tree bug must fail CI, never pass with 0 files:\nstdout={}\nstderr={}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["tool"]["version"], env!("CARGO_PKG_VERSION"));
    assert_eq!(report["changed_files"], 2);
    assert_eq!(report["checked_files"], 2);
    assert_eq!(report["verdict"], "fail");
    assert_eq!(
        report["selection"]["tracked_worktree_files"],
        serde_json::json!(["clean.py", "clean.ts"])
    );
    assert_eq!(
        report["selection"]["eligible_files"],
        serde_json::json!(["clean.py", "clean.ts"])
    );
    assert!(report.get("no_work_reason").is_none());
}

#[test]
fn working_tree_ci_discovers_untracked_eligible_files_and_verifies_full_file() {
    let (dir, base) = init_repo();
    let root = dir.path();

    // Brand-new untracked Python file with a real bug + untracked TypeScript file.
    fs::write(
        root.join("new_bug.py"),
        "from typing import Literal\ndef broken(code: Literal['', 'a']) -> str:\n    return code[0]\n",
    )
    .unwrap();
    fs::write(
        root.join("new_clean.ts"),
        "export function toggle(flag: boolean): boolean {\n  return !flag;\n}\n",
    )
    .unwrap();

    let output = run_ci(
        root,
        &[
            "ci",
            "--base",
            &base,
            "--candidate-state",
            "working-tree",
            "--report",
            "json",
        ],
    );
    assert_eq!(
        output.status.code(),
        Some(1),
        "untracked buggy file must be discovered and fail CI:\nstdout={}\nstderr={}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["changed_files"], 2);
    assert_eq!(report["checked_files"], 2);
    assert_eq!(
        report["selection"]["untracked_eligible_files"],
        serde_json::json!(["new_bug.py", "new_clean.ts"])
    );
    let py_file = report["files"]
        .as_array()
        .unwrap()
        .iter()
        .find(|file| file["file"] == "new_bug.py")
        .unwrap();
    assert_eq!(py_file["verdict"], "fail");
    let ts_file = report["files"]
        .as_array()
        .unwrap()
        .iter()
        .find(|file| file["file"] == "new_clean.ts")
        .unwrap();
    assert_eq!(ts_file["verdict"], "pass");
}

#[test]
fn working_tree_ci_accounts_separately_for_committed_worktree_untracked_unsupported_and_excluded() {
    let (dir, base) = init_repo();
    let root = dir.path();

    // 1. Committed change
    fs::write(
        root.join("clean.py"),
        "from typing import Literal\ndef ok(flag: Literal[True, False]) -> bool:\n    return not flag\n",
    )
    .unwrap();
    git(root, &["add", "clean.py"]);
    git(root, &["commit", "--quiet", "-m", "committed edit"]);

    // 2. Tracked worktree edit + untracked eligible + unsupported docs/json + excluded .d.ts
    fs::write(
        root.join("clean.ts"),
        "export function ok(flag: boolean): boolean {\n  return !flag;\n}\n",
    )
    .unwrap();
    fs::write(
        root.join("untracked_util.py"),
        "def identity(flag: bool) -> bool:\n    return flag\n",
    )
    .unwrap();
    fs::write(root.join("README.md"), "# Updated docs\n").unwrap();
    fs::write(root.join("notes.json"), "{}\n").unwrap();
    fs::write(root.join("types.d.ts"), "export type Id = string;\n").unwrap();

    let output = run_ci(root, &["ci", "--base", &base, "--report", "json"]);
    assert_eq!(
        output.status.code(),
        Some(0),
        "all 3 eligible files should pass:\nstdout={}\nstderr={}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["changed_files"], 3);
    assert_eq!(report["checked_files"], 3);
    assert_eq!(report["discovered_changed_paths"], 6);
    assert_eq!(
        report["selection"]["committed_diff_files"],
        serde_json::json!(["clean.py"])
    );
    assert_eq!(
        report["selection"]["tracked_worktree_files"],
        serde_json::json!(["README.md", "clean.ts"])
    );
    assert_eq!(
        report["selection"]["untracked_eligible_files"],
        serde_json::json!(["untracked_util.py"])
    );
    assert_eq!(
        report["unsupported_changed_files"],
        serde_json::json!(["README.md", "notes.json"])
    );
    assert_eq!(report["excluded_files"], serde_json::json!(["types.d.ts"]));
}

#[test]
fn working_tree_ci_returns_inconclusive_with_explicit_accounting_on_docs_only_and_clean_tree() {
    let (dir, base) = init_repo();
    let root = dir.path();

    // 1. Clean repo (zero changes anywhere) -> Inconclusive (exit 3), no_changed_files.
    let clean = run_ci(root, &["ci", "--base", &base, "--report", "json"]);
    assert_eq!(
        clean.status.code(),
        Some(3),
        "zero-work clean tree must not claim behavioral pass:\n{}",
        String::from_utf8_lossy(&clean.stdout)
    );
    let clean_report: Value = serde_json::from_slice(&clean.stdout).unwrap();
    assert_eq!(clean_report["verdict"], "inconclusive");
    assert_eq!(clean_report["checked_files"], 0);
    assert_eq!(clean_report["no_work_reason"], "no_changed_files");
    assert!(clean_report["no_work_guidance"]
        .as_str()
        .is_some_and(|text| !text.is_empty()));

    // 2. Docs/config-only working-tree edits -> Inconclusive (exit 3), no_eligible_source_files.
    fs::write(root.join("README.md"), "# Changed docs\n").unwrap();
    fs::write(root.join("settings.toml"), "flag = true\n").unwrap();
    fs::write(root.join("ambient.d.ts"), "export type X = number;\n").unwrap();
    let docs_only = run_ci(root, &["ci", "--base", &base, "--report", "json"]);
    assert_eq!(
        docs_only.status.code(),
        Some(3),
        "unsupported-only changes must return inconclusive:\n{}",
        String::from_utf8_lossy(&docs_only.stdout)
    );
    let docs_report: Value = serde_json::from_slice(&docs_only.stdout).unwrap();
    assert_eq!(docs_report["verdict"], "inconclusive");
    assert_eq!(docs_report["changed_files"], 0);
    assert_eq!(docs_report["checked_files"], 0);
    assert_eq!(docs_report["discovered_changed_paths"], 3);
    assert_eq!(docs_report["no_work_reason"], "no_eligible_source_files");
    assert_eq!(
        docs_report["unsupported_changed_files"],
        serde_json::json!(["README.md", "settings.toml"])
    );
    assert_eq!(
        docs_report["excluded_files"],
        serde_json::json!(["ambient.d.ts"])
    );

    // Human and GitHub outputs also surface the explicit no-work reason.
    let human = run_ci(root, &["ci", "--base", &base, "--report", "human"]);
    assert_eq!(human.status.code(), Some(3));
    let human_text = String::from_utf8(human.stdout).unwrap();
    assert!(human_text.contains("CI: INCONCLUSIVE"), "{human_text}");
    assert!(
        human_text.contains("No-work reason: no_eligible_source_files"),
        "{human_text}"
    );
    let github = run_ci(root, &["ci", "--base", &base, "--report", "github"]);
    assert_eq!(github.status.code(), Some(3));
    let github_text = String::from_utf8(github.stdout).unwrap();
    assert!(
        github_text.contains("::warning ::no_eligible_source_files:"),
        "{github_text}"
    );
}

#[test]
fn committed_ci_ignores_dirty_working_tree_and_untracked_files() {
    let (dir, base) = init_repo();
    let root = dir.path();

    // Commit a clean edit to clean.py.
    fs::write(
        root.join("clean.py"),
        "from typing import Literal\ndef ok(flag: Literal[True, False]) -> bool:\n    return not flag\n",
    )
    .unwrap();
    git(root, &["add", "clean.py"]);
    git(root, &["commit", "--quiet", "-m", "clean change"]);

    // Dirty the working tree with a broken tracked edit and broken untracked file.
    fs::write(root.join("clean.py"), "def broken(:\n    pass\n").unwrap();
    fs::write(root.join("untracked_broken.py"), "def broken(:\n    pass\n").unwrap();

    let output = run_ci(
        root,
        &[
            "ci",
            "--base",
            &base,
            "--candidate-state",
            "committed",
            "--output-dir",
            "reports",
            "--report",
            "json",
        ],
    );
    assert_eq!(
        output.status.code(),
        Some(0),
        "committed CI must ignore dirty working tree:\nstdout={}\nstderr={}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["changed_files"], 1);
    assert_eq!(report["checked_files"], 1);
    assert!(report["selection"]["tracked_worktree_files"]
        .as_array()
        .unwrap()
        .is_empty());
    assert!(report["selection"]["untracked_eligible_files"]
        .as_array()
        .unwrap()
        .is_empty());
}

#[test]
fn working_tree_ci_discovers_and_verifies_mjs_module() {
    let (dir, base) = init_repo();
    let root = dir.path();
    fs::write(
        root.join("tsconfig.json"),
        r#"{"compilerOptions":{"jsx":"react-jsx"}}"#,
    )
    .unwrap();
    fs::write(
        root.join("helper.mjs"),
        "export function negate(flag) { return !flag; }\n",
    )
    .unwrap();

    let output = run_ci(
        root,
        &[
            "ci",
            "--base",
            &base,
            "--candidate-state",
            "working-tree",
            "--gate",
            "parse",
            "--report",
            "json",
        ],
    );
    assert_eq!(
        output.status.code(),
        Some(0),
        ".mjs file in JSX repo should be discovered and parsed cleanly:\nstdout={}\nstderr={}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["changed_files"], 1);
    assert_eq!(report["checked_files"], 1);
    assert_eq!(report["files"][0]["file"], "helper.mjs");
}
