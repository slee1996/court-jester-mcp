//! Consumer-visible reviewed contract execution, not harness string snapshots.
use serde_json::{json, Value};
use std::path::Path;
use std::process::{Command, Output};

fn invoke(root: &Path, action: &str, extra: &[&str]) -> (Output, Value) {
    let output = Command::new(env!("CARGO_BIN_EXE_court-jester"))
        .current_dir(root)
        .args([
            "contract",
            action,
            "--file",
            "library.py",
            "--language",
            "python",
            "--project-dir",
            ".",
            "--contract-file",
            "contract.json",
            "--no-repo-config",
            "--timeout-seconds",
            "20",
            "--memory-mb",
            "512",
        ])
        .args(extra)
        .output()
        .expect("run CLI");
    let report = serde_json::from_slice(&output.stdout).unwrap_or_else(|error| {
        panic!(
            "invalid CLI JSON: {error}; stdout={} stderr={}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        )
    });
    (output, report)
}

fn write_contract(root: &Path, callables: Value) {
    std::fs::write(
        root.join("contract.json"),
        json!({"schema_version":1,"approved":true,"callables":callables}).to_string(),
    )
    .unwrap();
}

#[test]
fn init_extracts_real_examples_without_importing_and_requires_review() {
    let project = tempfile::tempdir().unwrap();
    std::fs::write(project.path().join("library.py"), "\"\"\"\n>>> converter.encode(3)\n'xx3'\n\"\"\"\nfrom pathlib import Path\nPath('IMPORTED').write_text('unsafe-init')\nclass Converter:\n    def __init__(self, prefix): self.prefix = prefix\n    def encode(self, number): return self.prefix + str(number)\nconverter = Converter('xx')\n").unwrap();
    let (output, report) = invoke(project.path(), "init", &[]);
    assert_eq!(output.status.code(), Some(3));
    assert_eq!(report["approved"], false);
    assert!(!project.path().join("IMPORTED").exists());
    let draft: Value =
        serde_json::from_slice(&std::fs::read(project.path().join("contract.json")).unwrap())
            .unwrap();
    let entry = draft["callables"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["path"] == "converter.encode")
        .unwrap();
    assert_eq!(entry["examples"][0]["args"], json!([3]));
    assert_eq!(entry["examples"][0]["expected"], json!({"value":"xx3"}));
    let (output, refused) = invoke(project.path(), "run", &[]);
    assert_eq!(output.status.code(), Some(3));
    assert_eq!(refused["calls"], 0);
    assert!(!project.path().join("IMPORTED").exists());
}

#[test]
fn deterministic_shrinks_and_replays_current_candidate() {
    let project = tempfile::tempdir().unwrap();
    std::fs::write(
        project.path().join("library.py"),
        "def transform(number):\n    return 1 if number >= 9 else 0\n",
    )
    .unwrap();
    write_contract(
        project.path(),
        json!([{"path":"transform","domains":[{"type":"integer","min":0,"max":1000}],"oracle":{"kind":"equals","value":0}}]),
    );
    let (output, report) = invoke(
        project.path(),
        "run",
        &["--max-calls", "100", "--seed", "42"],
    );
    assert_eq!(output.status.code(), Some(1));
    assert_eq!(report["failure"]["args"], json!([9]));
    assert_eq!(report["failure"]["admission"], "in_domain");
    assert_eq!(report["failure"]["minimized"], true);
    assert_eq!(report["surfaces"][0]["firstlineno"], 1);
    assert_eq!(report["surfaces"][0]["defined_in_target"], true);
    let witness = json!({"path":"transform","args":report["failure"]["args"]}).to_string();
    let (_, replay) = invoke(project.path(), "run", &["--replay-json", &witness]);
    assert_eq!(replay["verdict"], "fail");
    assert_eq!(replay["evaluated_oracles"], 1);
    std::fs::write(
        project.path().join("library.py"),
        "def transform(number):\n    return 0\n",
    )
    .unwrap();
    let (output, repaired) = invoke(project.path(), "run", &["--replay-json", &witness]);
    assert_eq!(output.status.code(), Some(0));
    assert_eq!(repaired["verdict"], "pass");
}

#[test]
fn structured_admission_excludes_out_of_domain_exceptions() {
    let project = tempfile::tempdir().unwrap();
    std::fs::write(project.path().join("library.py"), "def consume(record):\n    assert record['items'] and all(item >= 100000000000000000000 for item in record['items'])\n    return record['text']\n").unwrap();
    write_contract(
        project.path(),
        json!([{"path":"consume","domains":[{"type":"object","properties":{"items":{"type":"array","min_size":1,"max_size":3,"items":{"type":"integer","min":"100000000000000000000","max":"100000000000000000010"}},"text":{"type":"string","alphabet":"x","min_size":1,"max_size":3}}}],"oracle":{"kind":"examples"},"examples":[{"args":[{"items":[{"$integer":"100000000000000000000"}],"text":"x"}],"expected":{"value":"x"}},{"args":[{"items":[],"text":"x"}],"expected":{"value":"wrong"}}]}]),
    );
    let (output, report) = invoke(project.path(), "run", &["--max-calls", "20"]);
    assert_eq!(output.status.code(), Some(0));
    assert!(report["rejected_calls"].as_u64().unwrap() > 0);
    assert_eq!(report["failure"], Value::Null);
    let invalid = json!({"path":"consume","args":[{"items":[],"text":"x"}]}).to_string();
    let (output, report) = invoke(project.path(), "run", &["--replay-json", &invalid]);
    assert_eq!(output.status.code(), Some(3));
    assert_eq!(report["evaluated_oracles"], 0);
}

#[test]
fn differential_preserves_singleton_and_custom_constructor_and_exact_errors() {
    let project = tempfile::tempdir().unwrap();
    let reference = tempfile::tempdir().unwrap();
    let source = "class Converter:\n    def __init__(self, alphabet, sign='-'): self.alphabet, self.sign = alphabet, sign\n    def encode(self, number):\n        if number < 0: raise ValueError(self.sign + str(number))\n        return self.alphabet + ':' + str(number)\ncustom = Converter('ZQ', sign='!')\n";
    std::fs::write(project.path().join("library.py"), source).unwrap();
    std::fs::write(reference.path().join("reference.py"), source).unwrap();
    write_contract(
        project.path(),
        json!([
            {"path":"custom.encode","domains":[{"type":"integer","min":"-1000000000000000000000000000000","max":"1000000000000000000000000000000"}],"oracle":{"kind":"differential"}},
            {"path":"encode","constructor":{"path":"Converter","args":["abc"],"kwargs":{"sign":"~"}},"domains":[{"type":"integer","min":-30,"max":30}],"oracle":{"kind":"differential"}}
        ]),
    );
    let base = reference.path().join("reference.py");
    let (output, report) = invoke(
        project.path(),
        "run",
        &[
            "--base-file",
            base.to_str().unwrap(),
            "--base-project-dir",
            reference.path().to_str().unwrap(),
            "--max-calls",
            "40",
        ],
    );
    assert_eq!(output.status.code(), Some(0));
    assert!(report["surfaces"]
        .as_array()
        .unwrap()
        .iter()
        .all(|surface| surface["evaluated_oracles"].as_u64().unwrap() > 0));
    assert!(report["base_tree_sha256"].as_str().is_some());
    assert_eq!(std::fs::read_to_string(base).unwrap(), source);
}

#[test]
fn import_and_binding_failures_are_inconclusive_not_gating() {
    let project = tempfile::tempdir().unwrap();
    std::fs::write(
        project.path().join("library.py"),
        "raise RuntimeError('module setup failed')\ndef transform(number): return 0\n",
    )
    .unwrap();
    write_contract(
        project.path(),
        json!([{"path":"transform","domains":[{"type":"integer"}],"oracle":{"kind":"equals","value":0}}]),
    );
    let (output, report) = invoke(project.path(), "run", &["--max-calls", "4"]);
    assert_eq!(output.status.code(), Some(3));
    assert_eq!(report["failure"], Value::Null);
    assert_eq!(report["evaluated_oracles"], 0);
    std::fs::write(
        project.path().join("library.py"),
        "def transform(required, second): return 0\n",
    )
    .unwrap();
    let (output, report) = invoke(project.path(), "run", &["--max-calls", "4"]);
    assert_eq!(output.status.code(), Some(3));
    assert!(report["reason"].as_str().unwrap().contains("bind"));
    assert_eq!(report["completed_invocations"], 0);
    assert_eq!(report["surfaces"][0]["completed_invocations"], 0);
}

#[test]
fn native_engines_never_fallback_and_available_hypothesis_really_shrinks() {
    let project = tempfile::tempdir().unwrap();
    std::fs::write(
        project.path().join("library.py"),
        "def transform(number):\n    return number < 9\n",
    )
    .unwrap();
    write_contract(
        project.path(),
        json!([{"path":"transform","domains":[{"type":"integer","min":0,"max":1000}],"oracle":{"kind":"equals","value":true}}]),
    );
    for engine in ["hypothesis", "atheris"] {
        let (output, report) = invoke(
            project.path(),
            "run",
            &["--engine", engine, "--max-calls", "500", "--seed", "42"],
        );
        assert_eq!(report["engine"]["requested"], engine);
        match report["verdict"].as_str().unwrap() {
            "inconclusive" => {
                assert_eq!(output.status.code(), Some(3));
                assert!(
                    report["reason"].as_str().is_some() || report["process"]["timed_out"] == true
                );
                assert_ne!(report["engine"]["version"], "cj-contract-v1");
            }
            "fail" => {
                assert_eq!(output.status.code(), Some(1));
                assert!(report["engine"]["version"].as_str().is_some());
                assert!(report["failure"]["args"][0].as_i64().unwrap() >= 9);
                if engine == "hypothesis" && report["failure"]["minimized"] == true {
                    assert_eq!(report["failure"]["args"], json!([9]));
                    assert_eq!(report["failure"]["minimizer"], "hypothesis.find");
                }
                if engine == "atheris" {
                    assert!(
                        report["engine"]["instrumented_target_functions"]
                            .as_u64()
                            .unwrap()
                            > 0
                    );
                }
            }
            other => panic!("engine lost an easily reachable reviewed mismatch: {other}: {report}"),
        }
    }
}

#[test]
fn unknown_constraints_and_unsupported_engines_do_not_gate() {
    let project = tempfile::tempdir().unwrap();
    std::fs::write(
        project.path().join("library.py"),
        "def transform(number): return 0\n",
    )
    .unwrap();
    write_contract(
        project.path(),
        json!([{"path":"transform","domains":[{"type":"integer","minimum":5}],"oracle":{"kind":"equals","value":1}}]),
    );
    let (output, report) = invoke(project.path(), "run", &[]);
    assert_eq!(output.status.code(), Some(3));
    assert_eq!(report["evaluated_oracles"], 0);
    assert!(report["reason"]
        .as_str()
        .unwrap()
        .contains("unknown domain constraint"));
    let (output, report) = invoke(project.path(), "run", &["--engine", "not-an-engine"]);
    assert_eq!(output.status.code(), Some(3));
    assert_eq!(report["calls"], 0);
    assert!(report["reason"].as_str().unwrap().contains("unsupported"));
}

#[test]
fn changed_reference_snapshot_invalidates_evidence_without_mutating_original() {
    let project = tempfile::tempdir().unwrap();
    let reference = tempfile::tempdir().unwrap();
    let reference_source = "def transform(number):\n    with open(__file__, 'a') as stream: stream.write('\\n# runtime mutation')\n    return 0\n";
    std::fs::write(
        project.path().join("library.py"),
        "def transform(number): return 0\n",
    )
    .unwrap();
    let base = reference.path().join("reference.py");
    std::fs::write(&base, reference_source).unwrap();
    write_contract(
        project.path(),
        json!([{"path":"transform","domains":[{"type":"integer","min":0,"max":3}],"oracle":{"kind":"differential"}}]),
    );
    let (output, report) = invoke(
        project.path(),
        "run",
        &[
            "--base-file",
            base.to_str().unwrap(),
            "--base-project-dir",
            reference.path().to_str().unwrap(),
            "--max-calls",
            "4",
        ],
    );
    assert_eq!(output.status.code(), Some(3));
    assert_eq!(report["failure"], Value::Null);
    assert!(report["reason"]
        .as_str()
        .unwrap()
        .contains("snapshot was modified"));
    assert_eq!(std::fs::read_to_string(base).unwrap(), reference_source);
}

#[test]
fn nested_source_and_reference_resolve_relative_and_sibling_imports_independently() {
    let project = tempfile::tempdir().unwrap();
    let reference = tempfile::tempdir().unwrap();
    for root in [project.path(), reference.path()] {
        std::fs::create_dir(root.join("src")).unwrap();
        std::fs::write(root.join("src/library.py"), "from .sibling import increment\nfrom sibling import increment as absolute_increment\ndef transform(number):\n    return increment(number) + absolute_increment(number)\n").unwrap();
        std::fs::write(
            root.join("src/sibling.py"),
            "def increment(number): return number + 1\n",
        )
        .unwrap();
    }
    write_contract(
        project.path(),
        json!([{"path":"transform","domains":[{"type":"integer","min":-3,"max":3}],"oracle":{"kind":"differential"}}]),
    );
    let base = reference.path().join("src/library.py");
    let extra = [
        "--file",
        "src/library.py",
        "--base-file",
        base.to_str().unwrap(),
        "--base-project-dir",
        reference.path().to_str().unwrap(),
        "--max-calls",
        "8",
    ];
    let (output, report) = invoke(project.path(), "run", &extra);
    assert_eq!(output.status.code(), Some(0), "{report}");
    assert_eq!(report["completed_invocations"], 8);
    assert_eq!(report["evaluated_oracles"], 8);
    // A same-named namespace/sibling module from the candidate must never leak
    // into the pinned reference import cache.
    std::fs::write(
        project.path().join("src/sibling.py"),
        "def increment(number): return number + 2\n",
    )
    .unwrap();
    let (output, report) = invoke(project.path(), "run", &extra);
    assert_eq!(output.status.code(), Some(1), "{report}");
    assert_eq!(report["failure"]["admission"], "in_domain");
}

#[test]
fn native_large_integer_domains_start_near_zero_and_preserve_admission() {
    let project = tempfile::tempdir().unwrap();
    std::fs::write(
        project.path().join("library.py"),
        "def transform(number): return number != 0\n",
    )
    .unwrap();
    write_contract(
        project.path(),
        json!([{"path":"transform","domains":[{"type":"integer","min":"-10000000000000000000000000000000000000000","max":"10000000000000000000000000000000000000000"}],"oracle":{"kind":"equals","value":true}}]),
    );
    let (output, report) = invoke(
        project.path(),
        "run",
        &["--engine", "atheris", "--seed", "1", "--max-calls", "20"],
    );
    if report["engine"]["version"].is_null() {
        assert_eq!(output.status.code(), Some(3));
        assert!(
            report["reason"]
                .as_str()
                .unwrap_or("")
                .contains("ModuleNotFoundError"),
            "{report}"
        );
        return;
    }
    assert_eq!(output.status.code(), Some(1), "{report}");
    assert_eq!(report["failure"]["args"], json!([0]));
    assert_eq!(report["failure"]["admission"], "in_domain");
    assert_eq!(report["engine"]["coverage_registered_before_setup"], true);
    assert!(report["completed_invocations"].as_u64().unwrap() > 0);
    for (minimum, maximum) in [
        (
            "10000000000000000000000000000000000000000",
            "10000000000000000000000000000000000000100",
        ),
        (
            "-10000000000000000000000000000000000000100",
            "-10000000000000000000000000000000000000000",
        ),
    ] {
        std::fs::write(
            project.path().join("library.py"),
            format!("def transform(number): return {minimum} <= number <= {maximum}\n"),
        )
        .unwrap();
        write_contract(
            project.path(),
            json!([{"path":"transform","domains":[{"type":"integer","min":minimum,"max":maximum}],"oracle":{"kind":"equals","value":true}}]),
        );
        let (output, bounded) = invoke(
            project.path(),
            "run",
            &["--engine", "atheris", "--seed", "1", "--max-calls", "20"],
        );
        assert_eq!(output.status.code(), Some(0), "{bounded}");
        assert!(bounded["evaluated_oracles"].as_u64().unwrap() > 0);
        assert_eq!(bounded["rejected_calls"], 0);
    }
}

#[test]
fn mutable_arguments_are_independent_and_failure_replays_the_original_domain() {
    let project = tempfile::tempdir().unwrap();
    let reference = tempfile::tempdir().unwrap();
    let clean = "def transform(items):\n    items.append(1)\n    return len(items)\n";
    std::fs::write(project.path().join("library.py"), clean).unwrap();
    let base = reference.path().join("library.py");
    std::fs::write(&base, clean).unwrap();
    write_contract(
        project.path(),
        json!([{"path":"transform","domains":[{"type":"array","items":{"type":"integer"},"min_size":0,"max_size":0}],"oracle":{"kind":"differential"}}]),
    );
    let extra = [
        "--base-file",
        base.to_str().unwrap(),
        "--base-project-dir",
        reference.path().to_str().unwrap(),
        "--max-calls",
        "8",
    ];
    let (output, clean_report) = invoke(project.path(), "run", &extra);
    assert_eq!(output.status.code(), Some(0), "{clean_report}");
    assert_eq!(clean_report["evaluated_oracles"], 8);
    std::fs::write(
        project.path().join("library.py"),
        "def transform(items):\n    items.extend([1, 2])\n    return len(items)\n",
    )
    .unwrap();
    let (output, fault) = invoke(project.path(), "run", &extra);
    assert_eq!(output.status.code(), Some(1), "{fault}");
    assert_eq!(fault["failure"]["args"], json!([[]]));
    assert_eq!(fault["failure"]["admission"], "in_domain");
    let witness = json!({"path":"transform","args":fault["failure"]["args"]}).to_string();
    let mut replay_args = extra.to_vec();
    replay_args.extend(["--replay-json", witness.as_str()]);
    let (output, replay) = invoke(project.path(), "run", &replay_args);
    assert_eq!(output.status.code(), Some(1), "{replay}");
    assert_eq!(replay["failure"]["args"], json!([[]]));
    assert_eq!(replay["evaluated_oracles"], 1);
}

#[test]
fn property_oracles_receive_original_arguments_after_candidate_mutation() {
    let project = tempfile::tempdir().unwrap();
    std::fs::write(project.path().join("library.py"), "def transform(items):\n    items.append(1)\n    return len(items)\ndef check(original, result):\n    return original == [] and result == 1\n").unwrap();
    let domain = json!({"type":"array","items":{"type":"integer"},"min_size":0,"max_size":0});
    write_contract(
        project.path(),
        json!([{"path":"transform","domains":[domain],"oracle":{"kind":"predicate","path":"check"}}]),
    );
    let (output, predicate) = invoke(project.path(), "run", &["--max-calls", "5"]);
    assert_eq!(output.status.code(), Some(0), "{predicate}");
    std::fs::write(project.path().join("library.py"), "def transform(items):\n    items.append(1)\n    return items\ndef inverse(items):\n    items.pop()\n    return items\n").unwrap();
    write_contract(
        project.path(),
        json!([{"path":"transform","domains":[{"type":"array","items":{"type":"integer"},"min_size":0,"max_size":0}],"oracle":{"kind":"round_trip","inverse":"inverse"}}]),
    );
    let (output, round_trip) = invoke(project.path(), "run", &["--max-calls", "5"]);
    assert_eq!(output.status.code(), Some(0), "{round_trip}");
}

#[test]
fn one_sided_extreme_integer_domains_generate_offsets_inside_the_bound() {
    let project = tempfile::tempdir().unwrap();
    // 10**700 exceeds 2**2048 and the deterministic random span.
    let bound = format!("1{}", "0".repeat(700));
    for negative in [false, true] {
        let domain = if negative {
            json!({"type":"integer","max":format!("-{bound}")})
        } else {
            json!({"type":"integer","min":bound})
        };
        let predicate = if negative {
            format!("number <= -{bound}")
        } else {
            format!("number >= {bound}")
        };
        std::fs::write(
            project.path().join("library.py"),
            format!("def transform(number): return {predicate}\n"),
        )
        .unwrap();
        write_contract(
            project.path(),
            json!([{"path":"transform","domains":[domain],"oracle":{"kind":"equals","value":true}}]),
        );
        let (output, report) = invoke(
            project.path(),
            "run",
            &["--max-calls", "16", "--seed", "17"],
        );
        assert_eq!(output.status.code(), Some(0), "{report}");
        assert_eq!(report["evaluated_oracles"], 16);
        assert_eq!(report["rejected_calls"], 0);
    }
}

#[test]
fn owned_helpers_shadow_runner_cached_names_without_cross_tree_contamination() {
    let project = tempfile::tempdir().unwrap();
    let reference = tempfile::tempdir().unwrap();
    for root in [project.path(), reference.path()] {
        std::fs::write(
            root.join("library.py"),
            "from random import answer\ndef transform(number): return answer + number\n",
        )
        .unwrap();
        std::fs::write(root.join("random.py"), "answer = 7\n").unwrap();
    }
    let base = reference.path().join("library.py");
    write_contract(
        project.path(),
        json!([{"path":"transform","domains":[{"type":"integer","min":0,"max":3}],"oracle":{"kind":"differential"}}]),
    );
    let extra = [
        "--base-file",
        base.to_str().unwrap(),
        "--base-project-dir",
        reference.path().to_str().unwrap(),
        "--max-calls",
        "5",
    ];
    let (output, clean) = invoke(project.path(), "run", &extra);
    assert_eq!(output.status.code(), Some(0), "{clean}");
    std::fs::write(project.path().join("random.py"), "answer = 8\n").unwrap();
    let (output, fault) = invoke(project.path(), "run", &extra);
    assert_eq!(output.status.code(), Some(1), "{fault}");
    assert_eq!(fault["failure"]["admission"], "in_domain");
}

#[test]
fn must_raise_catches_silent_return_omission_bug_and_passes_when_fixed() {
    let project = tempfile::tempdir().unwrap();
    // Mimics a real omission bug where malformed input silently returns a
    // non-JSON-encodable object (re.Pattern) instead of raising SystemExit.
    std::fs::write(
        project.path().join("library.py"),
        "import re\ndef compile_regex_csv(value):\n    return [re.compile('ok')]\n",
    )
    .unwrap();
    write_contract(
        project.path(),
        json!([{
            "path": "compile_regex_csv",
            "domains": [{"type": "string", "alphabet": "([a-z", "min_size": 1, "max_size": 12}],
            "examples": [{"args": ["(unclosed"]}],
            "oracle": {"kind": "must_raise", "exception_types": ["SystemExit"]}
        }]),
    );
    let (output, report) = invoke(project.path(), "run", &["--max-calls", "16"]);
    assert_eq!(output.status.code(), Some(1), "{report}");
    assert_eq!(report["verdict"], "fail");
    assert_eq!(report["failure"]["oracle"], "must_raise");
    assert_eq!(report["failure"]["expected"], "raises SystemExit");
    assert!(report["failure"]["actual"]["value"].is_string(), "{report}");
    assert!(
        report["failure"]["reason"]
            .as_str()
            .unwrap_or("")
            .contains("did not raise expected SystemExit"),
        "{report}"
    );
    // Generated-domain search without explicit examples also catches the omission bug
    // and minimizes the counterexample within the admitted domain.
    write_contract(
        project.path(),
        json!([{
            "path": "compile_regex_csv",
            "domains": [{"type": "string", "alphabet": "([", "min_size": 1, "max_size": 6}],
            "oracle": {"kind": "must_raise", "exception_types": ["SystemExit"]}
        }]),
    );
    let (output, generated_fault) = invoke(project.path(), "run", &["--max-calls", "16"]);
    assert_eq!(output.status.code(), Some(1), "{generated_fault}");
    assert_eq!(generated_fault["failure"]["oracle"], "must_raise");
    assert_eq!(generated_fault["failure"]["minimized"], true);
    assert_eq!(
        generated_fault["failure"]["args"][0]
            .as_str()
            .unwrap()
            .len(),
        1
    );
    // Fixing the omission bug to raise SystemExit passes across the full negative domain.
    std::fs::write(
        project.path().join("library.py"),
        concat!(
            "import re\n",
            "def compile_regex_csv(value):\n",
            "    try:\n",
            "        return [re.compile(value)]\n",
            "    except re.error as err:\n",
            "        raise SystemExit(f'invalid regex: {err}')\n",
        ),
    )
    .unwrap();
    let (output, fixed) = invoke(project.path(), "run", &["--max-calls", "16"]);
    assert_eq!(output.status.code(), Some(0), "{fixed}");
    assert_eq!(fixed["verdict"], "pass");
    assert_eq!(fixed["evaluated_oracles"], 16);
}

#[test]
fn must_raise_validates_subclass_inheritance_wrong_type_match_and_invalid_specs() {
    let project = tempfile::tempdir().unwrap();
    std::fs::write(
        project.path().join("library.py"),
        concat!(
            "import argparse\n",
            "class CustomParseError(ValueError):\n",
            "    pass\n",
            "def parse_value(raw):\n",
            "    if raw == 'arg':\n",
            "        raise argparse.ArgumentTypeError('bad flag syntax')\n",
            "    if raw == 'custom':\n",
            "        raise CustomParseError('bad custom token')\n",
            "    if raw == 'wrong':\n",
            "        raise KeyError('unexpected key')\n",
            "    return raw\n",
        ),
    )
    .unwrap();
    // Subclass inheritance (CustomParseError -> ValueError -> Exception) and class name matching
    // (ArgumentTypeError / argparse.ArgumentTypeError) with regex match all pass.
    write_contract(
        project.path(),
        json!([{
            "path": "parse_value",
            "domains": [{"type": "enum", "values": ["arg", "custom"]}],
            "oracle": {
                "kind": "must_raise",
                "exception_types": ["ArgumentTypeError", "Exception"],
                "match": "bad (flag|custom)"
            }
        }]),
    );
    let (output, pass_report) = invoke(project.path(), "run", &["--max-calls", "8"]);
    assert_eq!(output.status.code(), Some(0), "{pass_report}");
    assert_eq!(pass_report["verdict"], "pass");

    // Wrong exception type fails with clear expected-vs-actual diagnostics.
    write_contract(
        project.path(),
        json!([{
            "path": "parse_value",
            "domains": [{"type": "enum", "values": ["wrong"]}],
            "oracle": {"kind": "must_raise", "exception_types": ["ValueError"]}
        }]),
    );
    let (output, wrong_type) = invoke(project.path(), "run", &["--max-calls", "4"]);
    assert_eq!(output.status.code(), Some(1), "{wrong_type}");
    assert_eq!(wrong_type["failure"]["oracle"], "must_raise");
    assert_eq!(wrong_type["failure"]["expected"], "raises ValueError");
    assert_eq!(wrong_type["failure"]["actual"]["error"]["type"], "KeyError");
    assert!(
        wrong_type["failure"]["reason"]
            .as_str()
            .unwrap_or("")
            .contains("raised KeyError instead of expected ValueError"),
        "{wrong_type}"
    );

    // Matching exception type whose message fails `match` regex fails crisply.
    write_contract(
        project.path(),
        json!([{
            "path": "parse_value",
            "domains": [{"type": "enum", "values": ["custom"]}],
            "oracle": {
                "kind": "must_raise",
                "exception_types": ["ValueError"],
                "match": "unterminated regex"
            }
        }]),
    );
    let (output, wrong_match) = invoke(project.path(), "run", &["--max-calls", "4"]);
    assert_eq!(output.status.code(), Some(1), "{wrong_match}");
    assert_eq!(wrong_match["failure"]["oracle"], "must_raise");
    assert!(
        wrong_match["failure"]["reason"]
            .as_str()
            .unwrap_or("")
            .contains("did not match"),
        "{wrong_match}"
    );

    // Invalid regex or empty exception_types is rejected as inconclusive, never a bug.
    write_contract(
        project.path(),
        json!([{
            "path": "parse_value",
            "domains": [{"type": "enum", "values": ["custom"]}],
            "oracle": {"kind": "must_raise", "exception_types": ["ValueError"], "match": "[unclosed"}
        }]),
    );
    let (output, bad_regex) = invoke(project.path(), "run", &["--max-calls", "4"]);
    assert_eq!(output.status.code(), Some(3), "{bad_regex}");
    assert_eq!(bad_regex["verdict"], "inconclusive");
    assert!(
        bad_regex["reason"]
            .as_str()
            .unwrap_or("")
            .contains("invalid must_raise match regex"),
        "{bad_regex}"
    );

    write_contract(
        project.path(),
        json!([{
            "path": "parse_value",
            "domains": [{"type": "enum", "values": ["custom"]}],
            "oracle": {"kind": "must_raise", "exception_types": []}
        }]),
    );
    let (output, empty_types) = invoke(project.path(), "run", &["--max-calls", "4"]);
    assert_eq!(output.status.code(), Some(3), "{empty_types}");
    assert_eq!(empty_types["verdict"], "inconclusive");
}

#[test]
fn examples_oracle_supports_per_example_raises_alongside_value_examples() {
    let project = tempfile::tempdir().unwrap();
    std::fs::write(
        project.path().join("library.py"),
        "def parse_port(raw):\n    return int(raw) if raw.isdigit() else 0\n",
    )
    .unwrap();
    write_contract(
        project.path(),
        json!([{
            "path": "parse_port",
            "domains": [{"type": "string", "min_size": 1, "max_size": 16}],
            "examples": [
                {"args": ["8080"], "expected": {"value": 8080}},
                {"args": ["not-a-port"], "expected": {"raises": {"exception_types": ["ValueError"], "match": "invalid port"}}}
            ],
            "oracle": {"kind": "examples"}
        }]),
    );
    let (output, buggy) = invoke(project.path(), "run", &["--max-calls", "10"]);
    assert_eq!(output.status.code(), Some(1), "{buggy}");
    assert_eq!(buggy["failure"]["oracle"], "must_raise");
    assert_eq!(buggy["failure"]["args"], json!(["not-a-port"]));
    assert_eq!(buggy["failure"]["actual"], json!({"value": 0}));

    std::fs::write(
        project.path().join("library.py"),
        "def parse_port(raw):\n    if not raw.isdigit():\n        raise ValueError(f'invalid port: {raw}')\n    return int(raw)\n",
    )
    .unwrap();
    let (output, fixed) = invoke(project.path(), "run", &["--max-calls", "10"]);
    assert_eq!(output.status.code(), Some(0), "{fixed}");
    assert_eq!(fixed["verdict"], "pass");
    assert!(fixed["evaluated_oracles"].as_u64().unwrap() >= 2);
}
