use serde_json::{json, Value};
use std::process::Command;

#[test]
fn repair_json_carries_the_contract_witness_and_current_source_replay() {
    let root = tempfile::tempdir().unwrap();
    let source = root.path().join("library.py");
    let contract = root.path().join("reviewed.json");
    std::fs::write(
        &source,
        "def transform(number: int) -> int:\n    return int(number >= 9)\n",
    )
    .unwrap();
    std::fs::write(&contract, json!({"schema_version":1,"approved":true,"callables":[{"path":"transform","domains":[{"type":"integer","min":0,"max":1000}],"oracle":{"kind":"equals","value":0}}]}).to_string()).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_court-jester"))
        .args(["verify", "--file"])
        .arg(&source)
        .args(["--language", "python", "--project-dir"])
        .arg(root.path())
        .arg("--contract-file")
        .arg(&contract)
        .args([
            "--max-calls",
            "100",
            "--summary",
            "repair-json",
            "--no-repo-config",
        ])
        .output()
        .unwrap();
    let repair: Value = serde_json::from_slice(&output.stdout)
        .unwrap_or_else(|_| panic!("{}", String::from_utf8_lossy(&output.stderr)));
    assert_eq!(output.status.code(), Some(1), "{repair:#}");
    assert_eq!(repair["recommended_action"], "repair");
    assert_eq!(repair["contract"]["failure"]["args"], json!([9]));
    assert_eq!(repair["contract"]["failure"]["admission"], "in_domain");
    let argv = repair["contract"]["replay_argv"].as_array().unwrap();
    let replay = || {
        let output = Command::new(env!("CARGO_BIN_EXE_court-jester"))
            .current_dir(root.path())
            .args(argv.iter().skip(1).map(|arg| arg.as_str().unwrap()))
            .output()
            .unwrap();
        let report: Value = serde_json::from_slice(&output.stdout)
            .unwrap_or_else(|_| panic!("{}", String::from_utf8_lossy(&output.stderr)));
        (output.status.code(), report)
    };
    assert_eq!(replay().0, Some(1));
    std::fs::write(
        &source,
        "def transform(number: int) -> int:\n    return 0\n",
    )
    .unwrap();
    let (exit, fixed) = replay();
    assert_eq!(exit, Some(0), "{fixed:#}");
    assert_eq!(fixed["verdict"], "pass");
    assert_eq!(fixed["evaluated_oracles"], 1);
}

#[test]
fn verify_must_raise_contract_surfaces_crisp_failure_in_repair_json_and_human_summary() {
    let root = tempfile::tempdir().unwrap();
    let source = root.path().join("library.py");
    let contract = root.path().join("reviewed.json");
    std::fs::write(
        &source,
        "def parse_regex(pattern: str) -> str:\n    return pattern\n",
    )
    .unwrap();
    std::fs::write(
        &contract,
        json!({
            "schema_version": 1,
            "approved": true,
            "callables": [{
                "path": "parse_regex",
                "domains": [{"type": "enum", "values": ["(unclosed"]}],
                "oracle": {"kind": "must_raise", "exception_types": ["SystemExit"]}
            }]
        })
        .to_string(),
    )
    .unwrap();
    let repair_out = Command::new(env!("CARGO_BIN_EXE_court-jester"))
        .args(["verify", "--file"])
        .arg(&source)
        .args(["--language", "python", "--project-dir"])
        .arg(root.path())
        .arg("--contract-file")
        .arg(&contract)
        .args([
            "--max-calls",
            "10",
            "--summary",
            "repair-json",
            "--no-repo-config",
        ])
        .output()
        .unwrap();
    let repair: Value = serde_json::from_slice(&repair_out.stdout)
        .unwrap_or_else(|_| panic!("{}", String::from_utf8_lossy(&repair_out.stderr)));
    assert_eq!(repair_out.status.code(), Some(1), "{repair:#}");
    assert_eq!(repair["recommended_action"], "repair");
    assert_eq!(repair["contract"]["failure"]["oracle"], "must_raise");
    assert_eq!(
        repair["contract"]["failure"]["expected"],
        "raises SystemExit"
    );
    assert_eq!(
        repair["contract"]["failure"]["actual"],
        json!({"value": "(unclosed"})
    );

    let human_out = Command::new(env!("CARGO_BIN_EXE_court-jester"))
        .args(["verify", "--file"])
        .arg(&source)
        .args(["--language", "python", "--project-dir"])
        .arg(root.path())
        .arg("--contract-file")
        .arg(&contract)
        .args([
            "--max-calls",
            "10",
            "--summary",
            "human",
            "--no-repo-config",
        ])
        .output()
        .unwrap();
    let human = String::from_utf8_lossy(&human_out.stdout);
    assert_eq!(human_out.status.code(), Some(1), "{human}");
    assert!(human.contains("Contract Failure:"), "{human}");
    assert!(human.contains("oracle=must_raise"), "{human}");
    assert!(human.contains("Expected: raises SystemExit"), "{human}");
    assert!(
        human.contains("Actual:   returned \"(unclosed\""),
        "{human}"
    );
    assert!(
        human.contains("Reason:   did not raise expected SystemExit"),
        "{human}"
    );

    let argv = repair["contract"]["replay_argv"].as_array().unwrap();
    std::fs::write(
        &source,
        "def parse_regex(pattern: str) -> str:\n    raise SystemExit('malformed regex')\n",
    )
    .unwrap();
    let replay_out = Command::new(env!("CARGO_BIN_EXE_court-jester"))
        .current_dir(root.path())
        .args(argv.iter().skip(1).map(|arg| arg.as_str().unwrap()))
        .output()
        .unwrap();
    let replayed: Value = serde_json::from_slice(&replay_out.stdout)
        .unwrap_or_else(|_| panic!("{}", String::from_utf8_lossy(&replay_out.stderr)));
    assert_eq!(replay_out.status.code(), Some(0), "{replayed:#}");
    assert_eq!(replayed["verdict"], "pass");
}
