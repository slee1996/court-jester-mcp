use serde_json::Value;
use std::process::Command;

#[test]
fn shared_method_body_credits_only_the_exported_receiver_actually_called() {
    let project = tempfile::tempdir().unwrap();
    let source = project.path().join("library.py");
    let tests = project.path().join("check.py");
    let code = "class Renderer:\n    def __init__(self, prefix): self.prefix = prefix\n    def render(self, value: bool) -> str: return self.prefix + str(value)\nfirst = Renderer('A:')\nsecond = Renderer('B:')\n";
    std::fs::write(&source, code).unwrap();
    let run = || {
        let output = Command::new(env!("CARGO_BIN_EXE_court-jester"))
            .args([
                "verify",
                "--language",
                "python",
                "--no-repo-config",
                "--tests-only",
                "--file",
            ])
            .arg(&source)
            .arg("--project-dir")
            .arg(project.path())
            .arg("--test-file")
            .arg(&tests)
            .output()
            .unwrap();
        let report: Value = serde_json::from_slice(&output.stdout)
            .unwrap_or_else(|_| panic!("{}", String::from_utf8_lossy(&output.stderr)));
        (output.status.code(), report)
    };
    std::fs::write(
        &tests,
        "from library import first\nassert first.render(True) == 'A:True'\n",
    )
    .unwrap();
    let (exit, partial) = run();
    assert_eq!(exit, Some(3), "{partial:#}");
    assert_eq!(partial["summary"]["coverage"]["required"], 2);
    assert_eq!(
        partial["summary"]["coverage"]["behaviorally_checked"], 1,
        "{partial:#}"
    );
    let test_stage = partial["stages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|stage| stage["name"] == "test")
        .unwrap();
    assert_eq!(test_stage["status"], "passed", "{partial:#}");
    std::fs::write(&tests, "from library import first, second\nassert first.render(True) == 'A:True'\nassert second.render(False) == 'B:False'\n").unwrap();
    let (exit, complete) = run();
    assert_eq!(exit, Some(0), "{complete:#}");
    assert_eq!(complete["summary"]["coverage"]["behaviorally_checked"], 2);
    assert_eq!(std::fs::read_to_string(&source).unwrap(), code);
}
