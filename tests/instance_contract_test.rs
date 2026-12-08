use court_jester::tools::analyze::analyze;
use court_jester::tools::domain::build_verification_plan;
use court_jester::tools::synthesize::{
    synthesize_native_fuzz, synthesize_plan, synthesize_plan_for_verification,
};
use court_jester::types::{
    DomainLiteral, FuzzFunctionStatus, InputClassification, Language, NativeFuzzEngine,
    PlannedArguments, PlannedInput,
};

const SOURCE: &str = r#"
DIGITS = 'ab'
class Codec:
    def __init__(self, alphabet, *, signed=True):
        self.alphabet = alphabet
        self.signed = signed
        self.calls = 0
    def render(self, value: bool, *, enabled: bool = True) -> str:
        assert self.calls == 0, 'receiver was reused across independent inputs'
        self.calls += 1
        return self.alphabet[int(value)] if enabled else ''
    def _internal(self, value: bool) -> str:
        return self.alphabet[int(value)]
codec = Codec(DIGITS, signed=False)
"#;

#[test]
fn module_instance_methods_keep_signature_and_explicit_constructor_recipe() {
    let analysis = analyze(SOURCE, &Language::Python);
    let method = analysis
        .functions
        .iter()
        .find(|function| function.name == "codec.render")
        .unwrap();
    assert!(method.is_exported && method.is_method && !method.is_nested);
    let target = method.invocation_target.as_deref().unwrap();
    let temp = tempfile::tempdir().unwrap();
    let script = temp.path().join("declared_recipe.py");
    std::fs::write(
        &script,
        format!(
            "{SOURCE}\nassert {target}(True, enabled=True) == 'b'\nassert {target}(False) == 'a'\n"
        ),
    )
    .unwrap();
    let output = std::process::Command::new("python3")
        .arg(script)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(method.params.len(), 2);
    assert_eq!(method.params[0].name, "value");
    assert_eq!(method.params[0].type_annotation.as_deref(), Some("bool"));
    assert!(method.params[1].keyword_only);
    assert_eq!(method.params[1].default_value.as_deref(), Some("True"));
    assert_eq!(method.return_type.as_deref(), Some("str"));
    assert!(!analysis
        .functions
        .iter()
        .any(|function| function.name == "codec._internal"));
    let plan = build_verification_plan(
        &analysis.functions,
        &analysis.classes,
        &analysis.aliases,
        &Language::Python,
        &[],
        &[],
        &[],
    );
    assert!(plan
        .surfaces
        .iter()
        .any(|surface| surface.symbol == "codec.render" && surface.invocable && surface.exported));
}

#[test]
fn generated_instance_harness_executes_bound_keyword_methods_on_fresh_receivers() {
    let analysis = analyze(SOURCE, &Language::Python);
    let plan = synthesize_plan(&analysis, &Language::Python);
    assert!(plan
        .coverage
        .iter()
        .any(|surface| surface.function == "codec.render"
            && surface.status == FuzzFunctionStatus::CheckedDirect));
    let temp = tempfile::tempdir().unwrap();
    let script = temp.path().join("instance_harness.py");
    std::fs::write(&script, format!("{SOURCE}\n{}", plan.code)).unwrap();
    let output = std::process::Command::new("python3")
        .arg(script)
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success(),
        "{stdout}\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(stdout.contains("FUZZ codec.render:"), "{stdout}");
    assert!(!stdout.contains("unclassified"), "{stdout}");
    assert!(!stdout.contains("CRASHED"), "{stdout}");
}

#[test]
fn unsupported_constructor_expressions_are_visible_but_never_guessed() {
    let source = r#"
def make_alphabet():
    raise RuntimeError('must not be invoked by analysis')
class Codec:
    def __init__(self, alphabet):
        self.alphabet = alphabet
    def render(self, value: bool) -> str:
        return str(value)
codec = Codec(make_alphabet())
"#;
    let analysis = analyze(source, &Language::Python);
    let method = analysis
        .functions
        .iter()
        .find(|function| function.name == "codec.render")
        .unwrap();
    assert!(method.is_exported && method.is_method);
    assert!(method.invocation_target.is_none());
    let plan = build_verification_plan(
        &analysis.functions,
        &analysis.classes,
        &analysis.aliases,
        &Language::Python,
        &[],
        &[],
        &[],
    );
    assert!(plan
        .surfaces
        .iter()
        .any(|surface| surface.symbol == "codec.render" && !surface.invocable));
    let generated = synthesize_plan(&analysis, &Language::Python);
    let skipped = generated
        .coverage
        .iter()
        .find(|surface| surface.function == "codec.render")
        .unwrap();
    assert_eq!(skipped.status, FuzzFunctionStatus::SkippedMethod);
    assert!(skipped
        .reason
        .as_deref()
        .unwrap()
        .contains("no constructor was guessed"));
    let source = source.replace("codec = Codec(make_alphabet())", "");
    assert!(!analyze(&source, &Language::Python)
        .functions
        .iter()
        .any(|function| function.name == "codec.render"));
}

#[test]
fn inherited_instance_methods_and_constant_expressions_resolve_without_imports() {
    let source = r#"
FIRST = 'ab'
SECOND = FIRST + 'cd'
class Parent:
    def render(self, value: bool) -> str:
        return self.alphabet[int(value)]
class Child(Parent):
    def __init__(self, alphabet, *, offset=0):
        self.alphabet = alphabet
        self.offset = offset
codec = Child(SECOND, offset=-1)
"#;
    let analysis = analyze(source, &Language::Python);
    let method = analysis
        .functions
        .iter()
        .find(|function| function.name == "codec.render")
        .unwrap();
    let target = method.invocation_target.as_deref().unwrap();
    let temp = tempfile::tempdir().unwrap();
    let script = temp.path().join("inherited_recipe.py");
    std::fs::write(&script, format!("{source}\nassert {target}(True) == 'b'\nassert {target}.__self__.alphabet == 'abcd'\nassert {target}.__self__.offset == -1\n")).unwrap();
    let output = std::process::Command::new("python3")
        .arg(script)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
#[ignore = "requires a real installed Atheris engine"]
fn native_instance_finding_replays_the_bound_method_with_original_arguments() {
    let source = SOURCE.replace(
        "return self.alphabet[int(value)] if enabled else ''",
        "raise ValueError('bound method: ' + self.alphabet + ':' + str(enabled))",
    );
    let analysis = analyze(&source, &Language::Python);
    let selected = analysis
        .functions
        .iter()
        .filter(|function| function.name == "codec.render")
        .collect::<Vec<_>>();
    let native =
        synthesize_native_fuzz(&Language::Python, &selected, NativeFuzzEngine::Atheris).unwrap();
    let temp = tempfile::tempdir().unwrap();
    let script = temp.path().join("native_instance.py");
    std::fs::write(&script, format!("{source}\n{}", native.code)).unwrap();
    let output = std::process::Command::new("python3")
        .arg(&script)
        .args(["-runs=8", "-seed=1"])
        .env("PYTHONUNBUFFERED", "1")
        .current_dir(temp.path())
        .output()
        .unwrap();
    assert!(
        !output.status.success(),
        "the deliberately failing method must produce a finding"
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    let payload = stdout
        .lines()
        .find_map(|line| line.strip_prefix("__COURT_JESTER_NATIVE_FINDING__"))
        .unwrap_or_else(|| {
            panic!(
                "no native finding: {stdout}\n{}",
                String::from_utf8_lossy(&output.stderr)
            )
        });
    let finding: serde_json::Value = serde_json::from_str(payload).unwrap();
    assert_eq!(finding["function"], "codec.render");
    let arguments = finding["argument_snapshots"]
        .as_array()
        .unwrap()
        .iter()
        .map(|value| value["expression"].as_str().unwrap())
        .collect::<Vec<_>>()
        .join(", ");
    let replay = temp.path().join("replay_instance.py");
    std::fs::write(
        &replay,
        format!(
            "{source}\n_cj_args = [{arguments}]\n{}",
            finding["replay_body"].as_str().unwrap()
        ),
    )
    .unwrap();
    let output = std::process::Command::new("python3")
        .arg(replay)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    let result: serde_json::Value = serde_json::from_str(stdout.lines().last().unwrap()).unwrap();
    assert_eq!(result["reproduced"], true);
    assert_eq!(result["check_passed"], false);
}

#[test]
fn dynamic_strings_and_reassigned_constants_never_become_constructor_recipes() {
    for expression in ["f'{runtime}'", "DIGITS", "*['ab']", "**{'alphabet': 'ab'}"] {
        let source = format!("class Codec:\n    def __init__(self, alphabet): pass\n    def render(self, value: bool) -> str: return str(value)\nDIGITS = 'ab'\nDIGITS = runtime\ncodec = Codec({expression})\n");
        let analysis = analyze(&source, &Language::Python);
        let method = analysis
            .functions
            .iter()
            .find(|function| function.name == "codec.render")
            .unwrap();
        assert!(method.invocation_target.is_none(), "{expression}");
    }
}

#[test]
fn named_seed_binding_preserves_class_scoped_method_defaults() {
    let source = format!("_WITNESSES = []\n{}", SOURCE
        .replace("    def render", "    DEFAULT = True\n    def render")
        .replace("enabled: bool = True", "enabled: bool = DEFAULT")
        .replace("return self.alphabet[int(value)] if enabled else ''", "_result = self.alphabet[int(value)] if enabled else ''\n        _WITNESSES.append((value, enabled, _result))\n        return _result"));
    let analysis = analyze(&source, &Language::Python);
    let mut plan = build_verification_plan(
        &analysis.functions,
        &analysis.classes,
        &analysis.aliases,
        &Language::Python,
        &[],
        &[],
        &[],
    );
    let surface = plan
        .surfaces
        .iter()
        .find(|surface| surface.symbol == "codec.render")
        .unwrap();
    plan.inputs = vec![PlannedInput {
        surface_id: surface.id.clone(),
        arguments: PlannedArguments {
            positional: vec![],
            named: std::collections::BTreeMap::from([(
                "value".to_string(),
                DomainLiteral {
                    expression: "True".to_string(),
                    json_value: Some(serde_json::json!(true)),
                },
            )]),
        },
        classification: InputClassification::Valid,
        sources: vec![],
    }];
    let generated = synthesize_plan_for_verification(
        &analysis.functions,
        &analysis.classes,
        &analysis.aliases,
        &Language::Python,
        &plan,
    );
    let temp = tempfile::tempdir().unwrap();
    let script = temp.path().join("default_binding.py");
    std::fs::write(
        &script,
        format!(
            "{source}\n{}\nassert _WITNESSES[0] == (True, True, 'b'), repr(_WITNESSES[0])\n",
            generated.code
        ),
    )
    .unwrap();
    let output = std::process::Command::new("python3")
        .arg(script)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}
