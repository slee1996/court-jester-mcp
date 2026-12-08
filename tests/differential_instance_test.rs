use serde_json::Value;
use std::process::Command;

fn module(prefix: &str) -> String {
    format!("class Renderer:\n    def __init__(self, prefix):\n        self.prefix = prefix\n    def render(self, value: bool) -> str:\n        return self.prefix + str(value)\nrenderer = Renderer({prefix:?})\n")
}

#[test]
fn differential_instances_bind_each_tree_and_replay_after_repair() {
    let candidate = tempfile::tempdir().unwrap();
    let baseline = tempfile::tempdir().unwrap();
    let reports = tempfile::tempdir().unwrap();
    let source = candidate.path().join("render.py");
    let base_source = baseline.path().join("render.py");
    std::fs::write(&source, module("candidate:")).unwrap();
    std::fs::write(&base_source, module("reference:")).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_court-jester"))
        .args([
            "verify",
            "--language",
            "python",
            "--no-repo-config",
            "--file",
        ])
        .arg(&source)
        .arg("--project-dir")
        .arg(candidate.path())
        .arg("--base-file")
        .arg(&base_source)
        .arg("--base-project-dir")
        .arg(baseline.path())
        .arg("--output-dir")
        .arg(reports.path())
        .output()
        .unwrap();
    let report: Value = serde_json::from_slice(&output.stdout)
        .unwrap_or_else(|_| panic!("{}", String::from_utf8_lossy(&output.stderr)));
    let differential = report["stages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|stage| stage["name"] == "execute")
        .unwrap_or_else(|| panic!("{report:#}"));
    let finding = differential["detail"]["findings"]
        .as_array()
        .unwrap()
        .iter()
        .find(|finding| {
            finding["location"]["function"] == "renderer.render"
                && finding["category"] == "differential"
        })
        .unwrap_or_else(|| panic!("{differential:#}"));
    let expected: Value =
        serde_json::from_str(finding["oracle"]["expected"].as_str().unwrap()).unwrap();
    let actual: Value =
        serde_json::from_str(finding["oracle"]["actual"].as_str().unwrap()).unwrap();
    assert_eq!(expected["returned"], "reference:False");
    assert_eq!(actual["returned"], "candidate:False");
    let replay = |current: bool| {
        let mut command = Command::new(env!("CARGO_BIN_EXE_court-jester"));
        command.args([
            "replay",
            "--report",
            report["report_path"].as_str().unwrap(),
            "--finding",
            finding["id"].as_str().unwrap(),
        ]);
        if current {
            command.arg("--candidate-project-dir").arg(candidate.path());
        }
        let output = command.output().unwrap();
        serde_json::from_slice::<Value>(&output.stdout)
            .unwrap_or_else(|_| panic!("{}", String::from_utf8_lossy(&output.stderr)))
    };
    assert_eq!(replay(false)["outcome"], "reproduced");
    std::fs::write(&source, module("reference:")).unwrap();
    let repaired = replay(true);
    assert_eq!(repaired["outcome"], "not_reproduced", "{repaired:#}");
    assert_eq!(repaired["check_passed"], true, "{repaired:#}");
    assert_eq!(
        std::fs::read_to_string(&base_source).unwrap(),
        module("reference:")
    );
}
