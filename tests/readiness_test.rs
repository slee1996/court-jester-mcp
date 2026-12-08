#![cfg(unix)]

use serde_json::Value;
use std::path::Path;
use std::process::{Command, Output};

fn check<'a>(report: &'a Value, name: &str) -> &'a Value {
    report["checks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|check| check["name"] == name)
        .unwrap_or_else(|| panic!("missing {name}: {report:#}"))
}

fn sterile_project(root: &Path) {
    let output = Command::new("python3")
        .args(["-m", "venv", "--without-pip"])
        .arg(root.join(".venv"))
        .output()
        .unwrap();
    assert!(output.status.success(), "venv setup failed: {output:?}");
    std::fs::write(
        root.join("target.py"),
        "raise RuntimeError('readiness must never load the target')\n",
    )
    .unwrap();
}

fn doctor(root: &Path, extra: &[&str]) -> (Output, Value) {
    let output = Command::new(env!("CARGO_BIN_EXE_court-jester"))
        .args([
            "doctor",
            "--language",
            "python",
            "--no-repo-config",
            "--project-dir",
        ])
        .arg(root)
        .arg("--file")
        .arg(root.join("target.py"))
        .args(extra)
        .env_remove("VIRTUAL_ENV")
        .env_remove("PYTHONPATH")
        .output()
        .unwrap();
    let report = serde_json::from_slice(&output.stdout)
        .unwrap_or_else(|_| panic!("stdout={:?}, stderr={:?}", output.stdout, output.stderr));
    (output, report)
}

#[test]
fn missing_engines_are_advisory_unless_explicitly_required() {
    let root = tempfile::tempdir().unwrap();
    sterile_project(root.path());
    let (output, report) = doctor(root.path(), &[]);
    assert!(output.status.success(), "{report:#}");
    let runtime = check(&report, "runtime");
    assert_eq!(runtime["status"], "passed", "{runtime:#}");
    assert_eq!(
        runtime["detail"]["environment"]["prefix"],
        root.path()
            .join(".venv")
            .canonicalize()
            .unwrap()
            .to_str()
            .unwrap()
    );
    assert!(!runtime["detail"]["environment"]["architecture"]
        .as_str()
        .unwrap()
        .is_empty());
    assert_eq!(runtime["detail"]["target_imports_checked"], false);
    for engine in ["hypothesis", "atheris"] {
        let capability = check(&report, engine);
        assert_eq!(capability["status"], "advisory", "{capability:#}");
        assert_eq!(capability["detail"]["available"], false);
        assert_eq!(capability["detail"]["coverage_checked"], false);
        assert!(
            capability["detail"]["execution"]["exit_code"]
                .as_i64()
                .unwrap()
                != 0
        );
        let (output, report) = doctor(root.path(), &["--require-capability", engine]);
        assert_eq!(output.status.code(), Some(1), "{report:#}");
        assert_eq!(check(&report, engine)["status"], "failed");
        assert_eq!(check(&report, engine)["detail"]["required"], true);
    }
}

#[test]
fn installed_metadata_without_successful_import_is_not_readiness() {
    let root = tempfile::tempdir().unwrap();
    sterile_project(root.path());
    // A real interpreter discovers distribution metadata, then attempts to load
    // a broken local extension/package. No executable fabricates probe records.
    let metadata = root.path().join("atheris-0.0.0.dist-info");
    std::fs::create_dir(&metadata).unwrap();
    std::fs::write(
        metadata.join("METADATA"),
        "Metadata-Version: 2.1\nName: atheris\nVersion: 0.0.0\n",
    )
    .unwrap();
    std::fs::write(
        root.path().join("atheris.py"),
        "raise ImportError('native ABI fixture is incompatible')\n",
    )
    .unwrap();
    let (output, report) = doctor(root.path(), &["--require-capability", "atheris"]);
    assert_eq!(output.status.code(), Some(1), "{report:#}");
    let engine = check(&report, "atheris");
    assert_eq!(engine["status"], "failed");
    assert_eq!(engine["detail"]["available"], false);
    assert_eq!(engine["detail"]["installed_metadata"]["version"], "0.0.0");
    assert_eq!(
        engine["detail"]["installed_metadata"]["start_checked"],
        false
    );
    assert!(engine["detail"]["execution"]["stderr"]
        .as_str()
        .unwrap()
        .contains("native ABI fixture is incompatible"));
}

#[test]
fn engine_import_timeout_stops_delayed_runtime_writes() {
    let root = tempfile::tempdir().unwrap();
    sterile_project(root.path());
    let metadata = root.path().join("atheris-0.0.0.dist-info");
    std::fs::create_dir(&metadata).unwrap();
    std::fs::write(
        metadata.join("METADATA"),
        "Metadata-Version: 2.1\nName: atheris\nVersion: 0.0.0\n",
    )
    .unwrap();
    let marker = root.path().join("escaped-import");
    std::fs::write(
        root.path().join("atheris.py"),
        format!(
            "import threading, time\nfrom pathlib import Path\nthreading.Timer(1.2, lambda: Path({:?}).touch()).start()\ntime.sleep(10)\n",
            marker.to_str().unwrap()
        ),
    )
    .unwrap();
    let (output, report) = doctor(
        root.path(),
        &[
            "--require-capability",
            "atheris",
            "--timeout-seconds",
            "0.5",
        ],
    );
    assert_eq!(output.status.code(), Some(1), "{report:#}");
    assert_eq!(
        check(&report, "atheris")["detail"]["execution"]["timed_out"],
        true
    );
    std::thread::sleep(std::time::Duration::from_millis(1400));
    assert!(
        !marker.exists(),
        "timed-out engine import continued writing"
    );
}

#[test]
fn requirements_cannot_be_ignored_by_selecting_another_language() {
    let root = tempfile::tempdir().unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_court-jester"))
        .args([
            "doctor",
            "--language",
            "typescript",
            "--require-capability",
            "hypothesis",
            "--no-repo-config",
            "--project-dir",
        ])
        .arg(root.path())
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&output.stderr).contains("does not match"));
}

/// Real-package CI smoke: prepare a venv with Hypothesis and Atheris, then set
/// COURT_JESTER_ENGINE_ENV and run this ignored test explicitly. Never substitutes
/// fake packages or silently skips a requested engine.
#[test]
#[ignore = "requires COURT_JESTER_ENGINE_ENV with real Hypothesis and Atheris"]
fn installed_python_engines_invoke_real_callbacks() {
    let environment = std::env::var_os("COURT_JESTER_ENGINE_ENV")
        .expect("set COURT_JESTER_ENGINE_ENV to the prepared venv");
    let root = tempfile::tempdir().unwrap();
    std::os::unix::fs::symlink(environment, root.path().join(".venv")).unwrap();
    std::fs::write(
        root.path().join("target.py"),
        "raise RuntimeError('target must not load during readiness')\n",
    )
    .unwrap();
    let (output, report) = doctor(
        root.path(),
        &[
            "--require-capability",
            "hypothesis",
            "--require-capability",
            "atheris",
            "--memory-mb",
            "512",
        ],
    );
    assert!(output.status.success(), "{report:#}");
    for name in ["hypothesis", "atheris"] {
        let engine = check(&report, name);
        assert_eq!(engine["status"], "passed", "{engine:#}");
        assert_eq!(engine["detail"]["available"], true);
        assert_eq!(engine["detail"]["evidence"]["import_checked"], true);
        assert_eq!(engine["detail"]["evidence"]["start_checked"], true);
        assert!(engine["detail"]["evidence"]["callbacks"].as_u64().unwrap() > 0);
        assert!(!engine["detail"]["evidence"]["version"]
            .as_str()
            .unwrap()
            .is_empty());
        assert_eq!(engine["detail"]["target_imports_checked"], false);
        assert_eq!(engine["detail"]["coverage_checked"], false);
    }
}

/// Requires Node >=24 on PATH and an npm project containing the real
/// @jazzer.js/core package, supplied via COURT_JESTER_JAZZER_PROJECT.
#[test]
#[ignore = "requires COURT_JESTER_JAZZER_PROJECT with real Jazzer.js"]
fn installed_jazzer_invokes_a_real_callback() {
    let project = std::env::var_os("COURT_JESTER_JAZZER_PROJECT")
        .expect("set COURT_JESTER_JAZZER_PROJECT to the prepared npm project");
    let root = tempfile::tempdir().unwrap();
    std::os::unix::fs::symlink(
        Path::new(&project).join("node_modules"),
        root.path().join("node_modules"),
    )
    .unwrap();
    std::fs::write(
        root.path().join("target.ts"),
        "throw new Error('target must not load during readiness');\n",
    )
    .unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_court-jester"))
        .args([
            "doctor",
            "--language",
            "typescript",
            "--require-capability",
            "jazzer",
            "--no-repo-config",
            "--timeout-seconds",
            "20",
            "--memory-mb",
            "1024",
            "--project-dir",
        ])
        .arg(root.path())
        .arg("--file")
        .arg(root.path().join("target.ts"))
        .env_remove("VIRTUAL_ENV")
        .output()
        .unwrap();
    let report: Value =
        serde_json::from_slice(&output.stdout).unwrap_or_else(|_| panic!("{output:?}"));
    assert!(output.status.success(), "{report:#}");
    let engine = check(&report, "jazzer");
    assert_eq!(engine["status"], "passed", "{engine:#}");
    assert_eq!(engine["detail"]["evidence"]["import_checked"], true);
    assert_eq!(engine["detail"]["evidence"]["start_checked"], true);
    assert!(engine["detail"]["evidence"]["callbacks"].as_u64().unwrap() > 0);
    assert!(!engine["detail"]["evidence"]["version"]
        .as_str()
        .unwrap()
        .is_empty());
    assert_eq!(engine["detail"]["target_imports_checked"], false);
    assert_eq!(engine["detail"]["coverage_checked"], false);
}
