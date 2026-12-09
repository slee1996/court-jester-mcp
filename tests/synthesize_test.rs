use court_jester::tools::analyze::analyze;
use court_jester::tools::domain::{build_verification_plan, safe_dependency_substitute};
use court_jester::tools::synthesize::{
    synthesize_calls, synthesize_native_fuzz, synthesize_plan, synthesize_plan_for_verification,
    synthesize_plan_for_with_seeds,
};
use court_jester::types::*;
use std::collections::{BTreeMap, HashMap};

fn make_analysis(functions: Vec<FunctionInfo>, classes: Vec<ClassInfo>) -> AnalysisResult {
    AnalysisResult {
        functions,
        classes,
        aliases: vec![],
        imports: vec![],
        module_bindings: vec![],
        complexity: 1,
        cognitive_complexity: 0,
        max_nesting_depth: 0,
        complexity_breakdown: BTreeMap::new(),
        parse_error: false,
        source_mode: SourceMode::TypeScript,
        parse_diagnostics: vec![],
    }
}

fn func(name: &str, params: Vec<(&str, Option<&str>)>, ret: Option<&str>) -> FunctionInfo {
    FunctionInfo {
        name: name.to_string(),
        params: params
            .into_iter()
            .map(|(n, t)| ParamInfo {
                name: n.to_string(),
                type_annotation: t.map(|s| s.to_string()),
                inferred_type: None,
                default_value: None,
                keyword_only: false,
                optional: false,
                variadic: None,
            })
            .collect(),
        return_type: ret.map(|s| s.to_string()),
        type_parameters: vec![],
        type_parameter_constraints: std::collections::BTreeMap::new(),
        line: 1,
        end_line: 1,
        complexity: 1,
        cognitive_complexity: 0,
        max_nesting_depth: 0,
        complexity_breakdown: BTreeMap::new(),
        is_method: false,
        is_nested: false,
        is_exported: true,
        declared_properties: vec![],
        predicate_seeds: vec![],
        effects: vec![],
        invocation_target: None,
        returned_callables: vec![],
        referenced_module_bindings: vec![],
    }
}

fn kwonly_func(
    name: &str,
    positional: Vec<(&str, Option<&str>)>,
    keyword: Vec<(&str, Option<&str>)>,
    ret: Option<&str>,
) -> FunctionInfo {
    let mut params: Vec<ParamInfo> = positional
        .into_iter()
        .map(|(n, t)| ParamInfo {
            name: n.to_string(),
            type_annotation: t.map(|s| s.to_string()),
            inferred_type: None,
            default_value: None,
            keyword_only: false,
            optional: false,
            variadic: None,
        })
        .collect();
    params.extend(keyword.into_iter().map(|(n, t)| ParamInfo {
        name: n.to_string(),
        type_annotation: t.map(|s| s.to_string()),
        inferred_type: None,
        default_value: None,
        keyword_only: true,
        optional: false,
        variadic: None,
    }));
    FunctionInfo {
        name: name.to_string(),
        params,
        return_type: ret.map(|s| s.to_string()),
        type_parameters: vec![],
        type_parameter_constraints: std::collections::BTreeMap::new(),
        line: 1,
        end_line: 1,
        complexity: 1,
        cognitive_complexity: 0,
        max_nesting_depth: 0,
        complexity_breakdown: BTreeMap::new(),
        is_method: false,
        is_nested: false,
        is_exported: true,
        declared_properties: vec![],
        predicate_seeds: vec![],
        effects: vec![],
        invocation_target: None,
        returned_callables: vec![],
        referenced_module_bindings: vec![],
    }
}

fn synthesize_with_advisory_contract(
    analysis: &AnalysisResult,
    language: &Language,
    function_name: &str,
    contract_id: &str,
) -> (VerificationPlan, String) {
    let function = analysis
        .functions
        .iter()
        .find(|function| function.name == function_name)
        .unwrap_or_else(|| panic!("missing test function {function_name}"));
    let inferred = [InferredProperty {
        target_surface_id: format!("{}:{}", function.name, function.line),
        contract_id: contract_id.to_string(),
        source_file: Some("context-contract.txt".to_string()),
        line: Some(1),
        evidence: CallerEvidence::StaticSyntax,
    }];
    let plan = build_verification_plan(
        &analysis.functions,
        &analysis.classes,
        &analysis.aliases,
        language,
        &[],
        &[],
        &inferred,
    );
    let code = synthesize_plan_for_verification(
        &analysis.functions,
        &analysis.classes,
        &analysis.aliases,
        language,
        &plan,
    )
    .code;
    (plan, code)
}

fn assert_advisory_contract(plan: &VerificationPlan, function_name: &str, contract_id: &str) {
    let contract = plan
        .contracts
        .iter()
        .find(|contract| {
            contract.id == contract_id
                && plan.surfaces.iter().any(|surface| {
                    surface.id == contract.target_surface_id && surface.symbol == function_name
                })
        })
        .unwrap_or_else(|| panic!("missing {contract_id} contract for {function_name}"));
    assert_eq!(contract.oracle_kind, OracleKind::InferredSemantic);
    assert_eq!(contract.provenance, OracleProvenance::NameHeuristic);
    assert_eq!(contract.confidence, FindingConfidence::Low);
}

fn assert_advisory_semantic_probe(code: &str, function_name: &str) {
    let shared_python = code.contains(&format!("_semantic_check(\"{function_name}\""));
    let shared_typescript = code.contains(&format!("_semanticCase(\"{function_name}\""));
    let python_prefix = format!("_emit_finding(\"{function_name}\"");
    let typescript_prefix = format!("_emitFinding(\"{function_name}\"");
    let emission = code
        .lines()
        .find(|line| {
            line.contains(&python_prefix)
                || line.contains(&typescript_prefix)
                || (shared_python && line.contains("_emit_finding(name, original, error"))
                || (shared_typescript && line.contains("_emitFinding(name, original, failure"))
        })
        .unwrap_or_else(|| panic!("missing semantic finding emission for {function_name}"));
    assert!(
        emission.contains("\"inferred_semantic\", \"name_heuristic\", \"low\""),
        "semantic probe must remain a low-confidence name-heuristic advisory: {emission}"
    );
    assert!(
        code.contains("oracle_id = f\"{oracle_kind}:{_sanitize_symbol(function)}\"")
            || code.contains("id: `${oracleKind}:${_sanitizeSymbol(name)}`"),
        "generated finding protocol must derive the stable inferred_semantic:<symbol> oracle id"
    );
}

fn assert_property_is_not_gating(plan: &VerificationPlan, property: &str) {
    assert!(
        plan.contracts.iter().all(|contract| {
            contract.id != property
                || (contract.oracle_kind != OracleKind::DeclaredProperty
                    && contract.confidence == FindingConfidence::Low)
        }),
        "{property} must not become an authoritative/declared gating contract"
    );
}

// ── Python fuzz harness generation ──────────────────────────────────────────

#[test]
fn python_generates_fuzz_harness() {
    let a = make_analysis(
        vec![func("greet", vec![("name", Some("str"))], Some("str"))],
        vec![],
    );
    let code = synthesize_calls(&a, &Language::Python);
    assert!(
        code.contains("_fuzz_str()"),
        "should use fuzz generators, got: {code}"
    );
    assert!(
        code.contains("FUZZ greet"),
        "should have fuzz label, got: {code}"
    );
    assert!(
        code.contains("_fuzz_failures"),
        "should track failures, got: {code}"
    );
    assert!(
        code.contains("_exception_outcome"),
        "should classify exception evidence, got: {code}"
    );
    assert!(
        code.contains("_reject"),
        "should track rejections, got: {code}"
    );
}

#[test]
fn python_seed_rows_shape_fuzz_domain() {
    let functions = vec![func(
        "find_in_sorted",
        vec![("arr", None), ("x", None)],
        None,
    )];
    let mut seeds = HashMap::new();
    seeds.insert(
        "find_in_sorted".to_string(),
        vec![vec!["[1, 2, 3]".to_string(), "2".to_string()]],
    );
    let plan = synthesize_plan_for_with_seeds(&functions, &[], &[], &Language::Python, &seeds);
    assert!(
        plan.code.contains("_seed_rows = [[[1, 2, 3], 2]]"),
        "expected embedded Python seed rows, got: {}",
        plan.code
    );
    assert!(
        plan.code.contains("_fuzz_seed_row(_seed_rows)"),
        "expected seed-shaped fuzzing instead of only broad generators, got: {}",
        plan.code
    );
}

#[test]
fn python_literal_params_generate_declared_domain_values() {
    let functions = vec![func(
        "status_label",
        vec![("status", Some("Literal[\"draft\", \"published\"]"))],
        Some("str"),
    )];
    let plan =
        synthesize_plan_for_with_seeds(&functions, &[], &[], &Language::Python, &HashMap::new());
    assert!(
        plan.code
            .contains("[\"draft\", \"published\"][_fuzz_int_range(0, 1)]"),
        "Literal params should generate declared values, got: {}",
        plan.code
    );
}

#[test]
fn python_nested_literal_list_elements_generate_declared_domain_values() {
    let functions = vec![func(
        "count_billable_actions",
        vec![("actions", Some("list[Literal[\"create\", \"delete\"]]"))],
        Some("int"),
    )];
    let plan =
        synthesize_plan_for_with_seeds(&functions, &[], &[], &Language::Python, &HashMap::new());
    assert!(
        plan.code
            .contains("[\"create\", \"delete\"][_fuzz_int_range(0, 1)] for _ in range"),
        "nested Literal element types should shape collection values, got: {}",
        plan.code
    );
}

#[test]
fn python_untyped_params_without_seed_domain_are_skipped() {
    let functions = vec![func("walk_graph", vec![("node", None)], None)];
    let plan =
        synthesize_plan_for_with_seeds(&functions, &[], &[], &Language::Python, &HashMap::new());
    assert!(
        plan.code.is_empty(),
        "untyped params without domain evidence should not get arbitrary fuzz code: {}",
        plan.code
    );
    assert_eq!(
        plan.coverage[0].status,
        FuzzFunctionStatus::SkippedUnsupportedType
    );
}

#[test]
fn python_idempotency_requires_declared_property() {
    let mut clean_text = func("clean_text", vec![("s", Some("str"))], Some("str"));
    clean_text.declared_properties = vec!["idempotent".into()];
    let a = make_analysis(vec![clean_text], vec![]);
    let code = synthesize_calls(&a, &Language::Python);
    assert!(
        code.contains("idempotent"),
        "declared idempotent str→str should check idempotency, got: {code}"
    );
}

#[test]
fn python_no_idempotency_from_name_only() {
    let a = make_analysis(
        vec![func("clean_text", vec![("s", Some("str"))], Some("str"))],
        vec![],
    );
    let plan = build_verification_plan(
        &a.functions,
        &a.classes,
        &a.aliases,
        &Language::Python,
        &[],
        &[],
        &[],
    );
    let code = synthesize_plan_for_verification(
        &a.functions,
        &a.classes,
        &a.aliases,
        &Language::Python,
        &plan,
    )
    .code;
    assert_property_is_not_gating(&plan, "idempotent");
    assert!(
        code.contains("_result_b = _cj_invoke(_args)"),
        "clean_text should retain the runtime consistency oracle, got: {code}"
    );
    assert!(
        !code.contains("_result2 = clean_text(_result)"),
        "a function name alone must not activate the idempotency oracle, got: {code}"
    );
}

#[test]
fn python_callable_results_do_not_use_object_identity_for_consistency() {
    let source = "def build_tools(world: str) -> list:\n    def search(query: str) -> str:\n        return query\n    return [search]\n";
    let analysis = analyze(source, &Language::Python);
    let code = synthesize_calls(&analysis, &Language::Python);
    assert!(
        code.contains("_cj_require(\"consistent\", _consistency_eq(_result, _result_b),"),
        "implicit consistency must ignore fresh callable identity, got: {code}"
    );

    let temp = tempfile::tempdir().unwrap();
    let script = temp.path().join("callable_consistency.py");
    std::fs::write(&script, format!("{source}\n{code}")).unwrap();
    let output = std::process::Command::new("python3")
        .arg(&script)
        .output()
        .expect("python3 should execute the generated callable-output harness");
    assert!(
        output.status.success(),
        "fresh callable outputs must pass implicit consistency:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn python_set_members_use_semantic_consistency_equality() {
    let source = "def build_members() -> set:\n    def tool() -> str:\n        return \"ok\"\n    return {tool, object()}\n";
    let analysis = analyze(source, &Language::Python);
    let code = synthesize_calls(&analysis, &Language::Python);
    assert!(
        code.contains("_cj_require(\"consistent\", _consistency_eq(_result, _result_b),"),
        "set results must retain semantic consistency checking, got: {code}"
    );

    let temp = tempfile::tempdir().unwrap();
    let script = temp.path().join("set_consistency.py");
    std::fs::write(&script, format!("{source}\n{code}")).unwrap();
    let output = std::process::Command::new("python3")
        .arg(&script)
        .output()
        .expect("python3 should execute the generated set-output harness");
    assert!(
        output.status.success(),
        "fresh callable/object set members must pass semantic consistency:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn python_average_order_value_is_not_treated_as_comparator() {
    let a = make_analysis(
        vec![func(
            "average_order_value",
            vec![("total_cents", Some("int")), ("order_count", Some("int"))],
            Some("float"),
        )],
        vec![],
    );
    let code = synthesize_calls(&a, &Language::Python);
    assert!(
        !code.contains("Comparator self-compare should be zero"),
        "average_order_value should not get comparator checks, got: {code}"
    );
}

#[test]
fn python_query_string_serializer_does_not_fire_without_directive() {
    let a = make_analysis(
        vec![func(
            "canonical_query",
            vec![("params", Some("dict[str, object]"))],
            Some("str"),
        )],
        vec![],
    );
    let code = synthesize_calls(&a, &Language::Python);
    assert!(
        !code.contains("_ascii_fold") && !code.contains("Query semantics"),
        "name-only query serializer must not emit hardcoded accent-fold/query-string heuristics, got: {code}"
    );
    assert!(
        !code.contains("Nullish string leak"),
        "name-only serializer must not emit no_nullish_string without explicit directive, got: {code}"
    );
}

#[test]
fn python_declared_nonempty_and_no_nullish_string_directives_work() {
    let mut display = func("display_name", vec![("value", Some("str"))], Some("str"));
    display.declared_properties = vec!["nonempty_string".into()];
    let mut serializer = func(
        "serialize_params",
        vec![("params", Some("dict[str, str | None]"))],
        Some("str"),
    );
    serializer.declared_properties = vec!["no_nullish_string".into()];
    let a = make_analysis(vec![display, serializer], vec![]);
    let code = synthesize_calls(&a, &Language::Python);
    assert!(
        code.contains("_cj_require(\"nonempty_string\""),
        "explicit nonempty_string directive must emit check in Python, got: {code}"
    );
    assert!(
        code.contains("_cj_require(\"no_nullish_string\""),
        "explicit no_nullish_string directive must emit check in Python, got: {code}"
    );
}

#[test]
fn python_pep440_version_ordering_property_gets_semantic_examples() {
    let mut compare_versions = func(
        "compare_versions",
        vec![("left", Some("str")), ("right", Some("str"))],
        Some("int"),
    );
    compare_versions.declared_properties = vec!["pep440_version_ordering".into()];
    let a = make_analysis(vec![compare_versions], vec![]);
    let (plan, code) = synthesize_with_advisory_contract(
        &a,
        &Language::Python,
        "compare_versions",
        "pep440_version_ordering",
    );
    assert_advisory_contract(&plan, "compare_versions", "pep440_version_ordering");
    assert_advisory_semantic_probe(&code, "compare_versions");
    assert!(
        code.contains("\"1.0rc1\", \"1.0\", -1"),
        "PEP 440 ordering probe must check rc before final, got: {code}"
    );
}

#[test]
fn python_pep440_specifier_property_gets_semantic_examples() {
    let mut allows = func(
        "allows",
        vec![("version", Some("str")), ("specifier", Some("str"))],
        Some("bool"),
    );
    allows.declared_properties = vec!["pep440_specifier_membership".into()];
    let a = make_analysis(vec![allows], vec![]);
    let (plan, code) = synthesize_with_advisory_contract(
        &a,
        &Language::Python,
        "allows",
        "pep440_specifier_membership",
    );
    assert_advisory_contract(&plan, "allows", "pep440_specifier_membership");
    assert_advisory_semantic_probe(&code, "allows");
    assert!(
        code.contains("\"1.5.0\", \"~=1.4.5\", False"),
        "PEP 440 specifier probe must check the compatible upper bound, got: {code}"
    );
}

#[test]
fn python_pep440_filter_property_gets_semantic_examples() {
    let mut filter_versions = func(
        "filter_versions",
        vec![
            ("candidates", Some("list[str]")),
            ("specifier", Some("str")),
        ],
        Some("list[str]"),
    );
    filter_versions.declared_properties = vec!["pep440_filter_prerelease".into()];
    let a = make_analysis(vec![filter_versions], vec![]);
    let (plan, code) = synthesize_with_advisory_contract(
        &a,
        &Language::Python,
        "filter_versions",
        "pep440_filter_prerelease",
    );
    assert_advisory_contract(&plan, "filter_versions", "pep440_filter_prerelease");
    assert_advisory_semantic_probe(&code, "filter_versions");
    assert!(
        code.contains("[\"1.2\", \"1.5a1\"], \">=1.5\", [\"1.5a1\"]"),
        "PEP 440 filter probe must check prerelease-only fallback, got: {code}"
    );
}

#[test]
fn python_cookie_value_quote_property_gets_semantic_examples() {
    let mut format_cookie_value = func(
        "format_cookie_value",
        vec![("value", Some("str"))],
        Some("str"),
    );
    format_cookie_value.declared_properties = vec!["cookie_value_quote".into()];
    let a = make_analysis(vec![format_cookie_value], vec![]);
    let (plan, code) = synthesize_with_advisory_contract(
        &a,
        &Language::Python,
        "format_cookie_value",
        "cookie_value_quote",
    );
    assert_advisory_contract(&plan, "format_cookie_value", "cookie_value_quote");
    assert_advisory_semantic_probe(&code, "format_cookie_value");
    assert!(
        code.contains("'\"two words\"', '\"two words\"'"),
        "cookie-value probe must preserve already-quoted values, got: {code}"
    );
}

#[test]
fn python_cookie_header_quote_property_gets_semantic_examples() {
    let mut build_cookie_header = func(
        "build_cookie_header",
        vec![("cookies", Some("Mapping[str, str | None]"))],
        Some("str"),
    );
    build_cookie_header.declared_properties = vec!["cookie_header_quote".into()];
    let a = make_analysis(vec![build_cookie_header], vec![]);
    let (plan, code) = synthesize_with_advisory_contract(
        &a,
        &Language::Python,
        "build_cookie_header",
        "cookie_header_quote",
    );
    assert_advisory_contract(&plan, "build_cookie_header", "cookie_header_quote");
    assert_advisory_semantic_probe(&code, "build_cookie_header");
    assert!(
        code.contains("'session=\"two words\"'"),
        "cookie-header probe must preserve already-quoted values, got: {code}"
    );
}

#[test]
fn python_non_query_serializer_skips_query_semantics() {
    let a = make_analysis(
        vec![func(
            "serialize_profile",
            vec![("profile", Some("dict[str, object]"))],
            Some("str"),
        )],
        vec![],
    );
    let code = synthesize_calls(&a, &Language::Python);
    assert!(
        !code.contains("query semantics:{_query_label}"),
        "non-query serializer should not get query semantics, got: {code}"
    );
}

#[test]
fn python_mapping_annotation_generates_mapping_input() {
    let a = make_analysis(
        vec![func(
            "build_cookie_header",
            vec![("cookies", Some("Mapping[str, str | None]"))],
            Some("str"),
        )],
        vec![],
    );
    let code = synthesize_calls(&a, &Language::Python);
    assert!(
        code.contains("{_fuzz_str(): [_fuzz_str(), None][_fuzz_int_range(0, 1)]"),
        "Mapping annotations should generate mapping-shaped inputs, got: {code}"
    );
    assert!(
        !code.contains("_call_args = [None]"),
        "non-optional Mapping annotations should not generate None as the container, got: {code}"
    );
}

#[test]
fn python_standard_container_and_scalar_annotations_generate_runnable_inputs() {
    let analysis = make_analysis(
        vec![
            func(
                "consume_sequence",
                vec![("values", Some("Sequence[str]"))],
                Some("int"),
            ),
            func(
                "consume_tuple",
                vec![("value", Some("tuple[str, int]"))],
                Some("str"),
            ),
            func(
                "consume_scalars",
                vec![("enabled", Some("bool")), ("ratio", Some("float"))],
                Some("float"),
            ),
        ],
        vec![],
    );
    let code = synthesize_calls(&analysis, &Language::Python);
    for name in ["consume_sequence", "consume_tuple", "consume_scalars"] {
        assert!(
            code.contains(&format!("_target_entered(\"{name}:1\"")),
            "{name} should have a generated fuzz block:\n{code}"
        );
    }
    assert!(
        code.contains("[_fuzz_str() for _ in range(_fuzz_int_range(0, 5))]")
            && code.contains("(_fuzz_str(), _fuzz_int())")
            && code.contains("[_fuzz_bool(), _fuzz_float()]"),
        "standard annotations must generate matching container and scalar domains:\n{code}"
    );
    assert!(
        !code.contains("_all_inputs.append([None])"),
        "supported standard annotations must not degrade to None-only inputs:\n{code}"
    );
}
#[test]
fn python_protocol_parameters_are_not_instantiated() {
    let code = r#"
from typing import Protocol

class PresignClient(Protocol):
    def presign(self, key: str) -> str: ...

def create_url(client: PresignClient, key: str) -> str:
    return client.presign(key)
"#;
    let analysis = analyze(code, &Language::Python);
    let plan = synthesize_plan(&analysis, &Language::Python);

    assert!(
        !plan.code.contains("PresignClient()"),
        "typing.Protocol classes cannot be instantiated at runtime:\n{}",
        plan.code
    );
    let coverage = plan
        .coverage
        .iter()
        .find(|entry| entry.function == "create_url")
        .expect("create_url coverage");
    assert_eq!(coverage.status, FuzzFunctionStatus::SkippedUnsupportedType);
}

#[test]
fn python_no_idempotency_for_different_types() {
    let a = make_analysis(
        vec![func(
            "normalize_text",
            vec![("s", Some("str"))],
            Some("int"),
        )],
        vec![],
    );
    let plan = build_verification_plan(
        &a.functions,
        &a.classes,
        &a.aliases,
        &Language::Python,
        &[],
        &[],
        &[],
    );
    let code = synthesize_plan_for_verification(
        &a.functions,
        &a.classes,
        &a.aliases,
        &Language::Python,
        &plan,
    )
    .code;
    assert_property_is_not_gating(&plan, "idempotent");
    assert!(
        code.contains("_result_b = _cj_invoke(_args)"),
        "str→int should retain runtime consistency checking, got: {code}"
    );
    assert!(
        !code.contains("_result2 = normalize_text(_result)"),
        "str→int cannot feed its result back into the str input as an idempotency oracle, got: {code}"
    );
}

#[test]
fn python_keyword_only_in_fuzz() {
    let a = make_analysis(
        vec![kwonly_func(
            "process",
            vec![("text", Some("str"))],
            vec![("mode", Some("str"))],
            Some("str"),
        )],
        vec![],
    );
    let code = synthesize_calls(&a, &Language::Python);
    assert!(
        code.contains("process(_call_args[0], mode=_call_args[1])"),
        "initial invocation must bind mode by keyword, got: {code}"
    );
    assert!(
        code.contains("_result_b = _cj_invoke(_args)"),
        "consistency invocation must preserve keyword-only binding, got: {code}"
    );
    assert!(
        code.contains("_cj_run(_candidate) if _checking_properties else _cj_invoke(_candidate)"),
        "minimized repro must reuse the bound invocation and evaluator, got: {code}"
    );
}

#[test]
fn python_skips_private() {
    let a = make_analysis(
        vec![
            func("_private", vec![], None),
            func("public_fn", vec![], None),
        ],
        vec![],
    );
    let code = synthesize_calls(&a, &Language::Python);
    assert!(!code.contains("_private("), "should skip private");
    assert!(code.contains("public_fn"), "should include public");
}

#[test]
fn python_uses_dataclass_fields() {
    let classes = vec![ClassInfo {
        name: "Point".into(),
        bases: vec![],
        line: 1,
        fields: vec![
            FieldInfo {
                name: "x".into(),
                type_annotation: Some("float".into()),
                optional: false,
                has_default: false,
            },
            FieldInfo {
                name: "y".into(),
                type_annotation: Some("float".into()),
                optional: false,
                has_default: false,
            },
        ],
    }];
    let funcs = vec![func("process", vec![("p", Some("Point"))], None)];
    let a = make_analysis(funcs, classes);
    let code = synthesize_calls(&a, &Language::Python);
    assert!(
        code.contains("Point("),
        "should construct Point, got: {code}"
    );
    assert!(
        code.contains("_fuzz_float()"),
        "should use float generators for fields, got: {code}"
    );
}

// ── TypeScript fuzz harness generation ──────────────────────────────────────

#[test]
fn typescript_generates_fuzz_harness() {
    let a = make_analysis(
        vec![func(
            "add",
            vec![("a", Some("number")), ("b", Some("number"))],
            Some("number"),
        )],
        vec![],
    );
    let code = synthesize_calls(&a, &Language::TypeScript);
    assert!(
        code.contains("_fuzzNum()"),
        "should use fuzz generators, got: {code}"
    );
    assert!(
        code.contains("_fuzzOne("),
        "should use fuzz runner, got: {code}"
    );
    assert!(
        code.contains("\"number\""),
        "should check return type, got: {code}"
    );
}

#[test]
fn typescript_literal_defaults_generate_assignable_values_and_omission_cases() {
    let analysis = court_jester::tools::analyze::analyze(
        r#"
export function normalizeName(value = "world"): string {
    return value.trim().toLowerCase();
}
export function literalDefaults(
    count = 3,
    enabled = true,
    tags = ["primary"],
    options = { prefix: "/" },
): unknown {
    return { count, enabled, tags, options };
}
export function unknownDefault(value = makeDefault()): unknown {
    return value;
}
"#,
        &Language::TypeScript,
    );
    let code = synthesize_calls(&analysis, &Language::TypeScript);
    let fuzz_call = code
        .lines()
        .find(|line| line.contains("_fuzzOne(\"normalizeName\""))
        .expect("inferred string default should be fuzzed");

    assert!(
        fuzz_call.contains("_fuzzStr()"),
        "default-inferred string should only use the string generator, got: {fuzz_call}"
    );
    assert!(
        fuzz_call.contains(", [[]],"),
        "trailing default should be exercised by omitting its argument, got: {fuzz_call}"
    );
    let literal_call = code
        .lines()
        .find(|line| line.contains("_fuzzOne(\"literalDefaults\""))
        .expect("primitive, array, and object literal defaults should be fuzzed");
    for generator in [
        "_fuzzNum()",
        "_fuzzBool()",
        "Array.from({length: _fuzzIntRange(0,5)}, () => _fuzzStr())",
        "({ prefix: _fuzzStr() })",
    ] {
        assert!(
            literal_call.contains(generator),
            "default-inferred inputs should remain assignable; missing {generator} in: {literal_call}"
        );
    }
    assert!(
        !code.contains("_fuzzOne(\"unknownDefault\""),
        "unknown default inference should remain inconclusive instead of generating invalid inputs"
    );
}

#[test]
fn typescript_never_array_generates_only_empty_array_and_omission() {
    let analysis = analyze(
        r#"
export function size(values = []): number {
    return values.length;
}
export function impossible(value: never): never {
    return value;
}
"#,
        &Language::TypeScript,
    );
    let plan = synthesize_plan(&analysis, &Language::TypeScript);
    let size_call = plan
        .code
        .lines()
        .find(|line| line.contains("_fuzzOne(\"size\""))
        .expect("an inferred never[] default should be fuzzed");

    assert!(
        size_call.contains("() => [[]]"),
        "never[] must generate only the assignable empty array: {size_call}"
    );
    assert!(
        size_call.contains(", [[]],"),
        "the empty-array default must also be exercised through omission: {size_call}"
    );
    assert!(
        !plan.code.contains("_fuzzOne(\"impossible\""),
        "bare never must remain unfuzzable"
    );
    assert_eq!(
        plan.coverage
            .iter()
            .find(|entry| entry.function == "impossible")
            .expect("bare-never coverage entry")
            .status,
        FuzzFunctionStatus::SkippedUnsupportedType
    );
}

#[test]
fn typescript_bigint_defaults_fail_closed_without_number_inputs() {
    let analysis = analyze(
        r#"
export function increment(value = 1n): bigint {
    return value + 1n;
}
export function decrement(value = -1n): bigint {
    return value - 1n;
}
export function incrementMixed(value = 1n, enabled = true): bigint {
    return enabled ? value + 1n : value;
}
export function incrementNumber(value = 1): number {
    return value + 1;
}
"#,
        &Language::TypeScript,
    );

    for function_name in ["increment", "decrement", "incrementMixed"] {
        let function = analysis
            .functions
            .iter()
            .find(|function| function.name == function_name)
            .expect("bigint-default function should be analyzed");
        assert_eq!(
            function.params[0].type_annotation.as_deref(),
            Some("bigint"),
            "bigint default must retain its unsupported type instead of being inferred as number"
        );
    }
    let plan = synthesize_plan(&analysis, &Language::TypeScript);
    for function_name in ["increment", "decrement", "incrementMixed"] {
        assert!(
            !plan.code.contains(&format!("_fuzzOne(\"{function_name}\"")),
            "unsupported bigint default must not receive generated number inputs"
        );
        let coverage = plan
            .coverage
            .iter()
            .find(|entry| entry.function == function_name)
            .expect("bigint-default function should have coverage");
        assert_eq!(
            coverage.status,
            FuzzFunctionStatus::SkippedUnsupportedType,
            "unsupported bigint default should fail closed"
        );
    }
    let number_call = plan
        .code
        .lines()
        .find(|line| line.contains("_fuzzOne(\"incrementNumber\""))
        .expect("normal numeric default should remain fuzzed");
    assert!(
        number_call.contains("_fuzzNum()"),
        "normal numeric default should remain inferred as number: {number_call}"
    );
}

#[test]
fn typescript_literal_union_params_generate_declared_domain_values() {
    let a = make_analysis(
        vec![func(
            "methodAllowsBody",
            vec![("method", Some("\"GET\" | \"PATCH\""))],
            Some("boolean"),
        )],
        vec![],
    );
    let code = synthesize_calls(&a, &Language::TypeScript);
    assert!(
        code.contains("[\"GET\", \"PATCH\"][_fuzzIntRange(0, 1)]"),
        "literal union params should generate declared values, got: {code}"
    );
}

#[test]
fn typescript_literal_object_fields_generate_declared_domain_values() {
    let a = make_analysis(
        vec![func(
            "queueName",
            vec![(
                "job",
                Some("{ kind: \"email\" | \"digest\"; attempts: number }"),
            )],
            Some("string"),
        )],
        vec![],
    );
    let code = synthesize_calls(&a, &Language::TypeScript);
    assert!(
        code.contains("kind: [\"email\", \"digest\"][_fuzzIntRange(0, 1)]"),
        "literal union object fields should generate declared values, got: {code}"
    );
    let fuzz_call = code
        .lines()
        .find(|line| line.contains("_fuzzOne(\"queueName\""))
        .expect("queueName fuzz call should exist");
    assert!(
        !fuzz_call.contains("\"object\""),
        "closed literal-domain objects should not receive broad object edge cases, got: {fuzz_call}"
    );
}

#[test]
fn typescript_zero_arg_entropy_helper_skips_consistency_property() {
    let a = make_analysis(
        vec![func("generateCorrelationId", vec![], Some("string"))],
        vec![],
    );
    let code = synthesize_calls(&a, &Language::TypeScript);
    let fuzz_call = code
        .lines()
        .find(|line| line.contains("_fuzzOne(\"generateCorrelationId\""))
        .expect("generateCorrelationId fuzz call should exist");
    assert!(
        !fuzz_call.contains("\"consistent\""),
        "entropy helper should not get consistency checks, got: {fuzz_call}"
    );
}

#[test]
fn typescript_lexical_shadowing_retains_implicit_consistency() {
    let analysis = analyze(
        r#"
let value = 0
export function normalizeParam(value: string): string { return value.trim() }
export function normalizeLocal(input: string): string { const value = input; return value.trim() }
"#,
        &Language::TypeScript,
    );
    let code = synthesize_calls(&analysis, &Language::TypeScript);

    for name in ["normalizeParam", "normalizeLocal"] {
        let function = analysis
            .functions
            .iter()
            .find(|function| function.name == name)
            .unwrap_or_else(|| panic!("{name} analysis should exist"));
        assert!(
            function.effects.is_empty(),
            "{name} shadows module state and must remain pure, got: {:?}",
            function.effects
        );
        let fuzz_call = code
            .lines()
            .find(|line| line.contains(&format!("_fuzzOne(\"{name}\"")))
            .unwrap_or_else(|| panic!("{name} fuzz call should exist"));
        assert!(
            fuzz_call.contains("\"consistent\""),
            "{name} must retain implicit consistency, got: {fuzz_call}"
        );
    }
}

#[test]
fn typescript_body_effects_skip_implicit_consistency_while_pure_transforms_keep_it() {
    let analysis = analyze(
        r#"
let lease = 0
export function randomToken(prefix: string): string { return `${prefix}-${Math.random()}` }
export function timestampMetric(name: string): string { return `${name}-${performance.now()}` }
export function currentTimestamp(name: string): string { return `${name}-${Date.now()}` }
export function scheduleMetric(name: string): number { return setTimeout(() => console.log(name), 10) as unknown as number }
export function acquireLease(stream: string): string { lease += 1; return `${stream}-${lease}` }
export async function loadRemote(url: string): Promise<string> { return await fetch(url).then(r => r.text()) }
export function normalizeLabel(label: string): string { return label.trim().toLowerCase() }
"#,
        &Language::TypeScript,
    );
    let effects = |name: &str| {
        analysis
            .functions
            .iter()
            .find(|function| function.name == name)
            .unwrap_or_else(|| panic!("{name} analysis should exist"))
            .effects
            .as_slice()
    };
    assert_eq!(effects("randomToken"), &[FunctionEffect::Randomness]);
    assert_eq!(effects("timestampMetric"), &[FunctionEffect::Time]);
    assert_eq!(effects("currentTimestamp"), &[FunctionEffect::Time]);
    assert_eq!(effects("scheduleMetric"), &[FunctionEffect::Timer]);
    assert_eq!(effects("acquireLease"), &[FunctionEffect::MutableState]);
    assert_eq!(effects("loadRemote"), &[FunctionEffect::Io]);
    assert!(effects("normalizeLabel").is_empty());
    let code = synthesize_calls(&analysis, &Language::TypeScript);
    let fuzz_call = |name: &str| {
        code.lines()
            .find(|line| line.contains(&format!("_fuzzOne(\"{name}\"")))
            .unwrap_or_else(|| panic!("{name} fuzz call should exist"))
    };

    for name in [
        "randomToken",
        "timestampMetric",
        "currentTimestamp",
        "scheduleMetric",
        "acquireLease",
        "loadRemote",
    ] {
        assert!(
            !fuzz_call(name).contains("\"consistent\""),
            "{name} has body effects and must not receive implicit consistency: {}",
            fuzz_call(name)
        );
    }
    assert!(
        fuzz_call("normalizeLabel").contains("\"consistent\""),
        "pure transform must retain implicit consistency: {}",
        fuzz_call("normalizeLabel")
    );
}

#[test]
fn typescript_idempotency_for_normalize() {
    let a = make_analysis(
        vec![func(
            "normalize",
            vec![("s", Some("string"))],
            Some("string"),
        )],
        vec![],
    );
    let code = synthesize_calls(&a, &Language::TypeScript);
    assert!(
        code.contains("true"),
        "normalize string→string should enable idempotency, got: {code}"
    );
}

#[test]
fn typescript_no_idempotency_for_non_idempotent_name() {
    let a = make_analysis(
        vec![func("double", vec![("s", Some("string"))], Some("string"))],
        vec![],
    );
    let code = synthesize_calls(&a, &Language::TypeScript);
    assert!(
        code.contains("false"),
        "double should disable idempotency, got: {code}"
    );
}

#[test]
fn typescript_upper_bound_helper_is_not_treated_as_idempotent() {
    let classes = vec![ClassInfo {
        name: "ParsedVersion".into(),
        bases: vec![],
        line: 1,
        fields: vec![
            FieldInfo {
                name: "major".into(),
                type_annotation: Some("number".into()),
                optional: false,
                has_default: false,
            },
            FieldInfo {
                name: "minor".into(),
                type_annotation: Some("number".into()),
                optional: false,
                has_default: false,
            },
            FieldInfo {
                name: "patch".into(),
                type_annotation: Some("number".into()),
                optional: false,
                has_default: false,
            },
            FieldInfo {
                name: "prerelease".into(),
                type_annotation: Some("string[] | null".into()),
                optional: false,
                has_default: false,
            },
        ],
    }];
    let mut helper = func(
        "caretUpperBound",
        vec![("base", Some("ParsedVersion"))],
        Some("ParsedVersion"),
    );
    helper.is_exported = false;
    let a = make_analysis(vec![helper], classes);
    let code = synthesize_calls(&a, &Language::TypeScript);
    let fuzz_call = code
        .lines()
        .find(|line| line.contains("_fuzzOne(\"caretUpperBound\""))
        .unwrap_or("");
    assert!(
        !fuzz_call.contains("\"idempotent\""),
        "caretUpperBound should not get idempotency checks, got: {fuzz_call}"
    );
}

#[test]
fn typescript_non_exported_string_helper_skips_name_cued_properties() {
    let mut helper = func(
        "normalizeHandle",
        vec![("value", Some("string"))],
        Some("string"),
    );
    helper.is_exported = false;
    let a = make_analysis(vec![helper], vec![]);
    let code = synthesize_calls(&a, &Language::TypeScript);
    let fuzz_call = code
        .lines()
        .find(|line| line.contains("_fuzzOne(\"normalizeHandle\""))
        .unwrap_or("");
    assert!(
        !fuzz_call.contains("\"idempotent\"") && !fuzz_call.contains("\"nonempty_string\""),
        "non-exported helper should not get name-cued semantic properties, got: {fuzz_call}"
    );
}

#[test]
fn typescript_nonempty_string_requires_explicit_directive() {
    let mut helper = func(
        "primaryCity",
        vec![("user", Some("{ city?: string | null } | null"))],
        Some("string"),
    );
    helper.is_exported = false;
    let a = make_analysis(vec![helper.clone()], vec![]);
    let code = synthesize_calls(&a, &Language::TypeScript);
    let fuzz_call = code
        .lines()
        .find(|line| line.contains("_fuzzOne(\"primaryCity\""))
        .unwrap_or("");
    assert!(
        !fuzz_call.contains("\"nonempty_string\""),
        "name cues alone must not trigger nonempty_string, got: {fuzz_call}"
    );

    helper.declared_properties = vec!["nonempty_string".into()];
    let declared_code =
        synthesize_calls(&make_analysis(vec![helper], vec![]), &Language::TypeScript);
    let declared_call = declared_code
        .lines()
        .find(|line| line.contains("_fuzzOne(\"primaryCity\""))
        .unwrap_or("");
    assert!(
        declared_call.contains("\"nonempty_string\""),
        "explicit nonempty_string directive must enable nonempty_string, got: {declared_call}"
    );
}

#[test]
fn typescript_exported_compare_gets_comparator_property() {
    let a = make_analysis(
        vec![func(
            "compareVersions",
            vec![
                ("left", Some("ParsedVersion")),
                ("right", Some("ParsedVersion")),
            ],
            Some("number"),
        )],
        vec![ClassInfo {
            name: "ParsedVersion".into(),
            bases: vec![],
            line: 1,
            fields: vec![],
        }],
    );
    let code = synthesize_calls(&a, &Language::TypeScript);
    let fuzz_call = code
        .lines()
        .find(|line| line.contains("_fuzzOne(\"compareVersions\""))
        .unwrap_or("");
    assert!(
        fuzz_call.contains("\"comparator\""),
        "compareVersions should get comparator contract checks, got: {fuzz_call}"
    );
}

#[test]
fn typescript_uses_interface_fields() {
    let classes = vec![ClassInfo {
        name: "User".into(),
        bases: vec![],
        line: 1,
        fields: vec![
            FieldInfo {
                name: "id".into(),
                type_annotation: Some("number".into()),
                optional: false,
                has_default: false,
            },
            FieldInfo {
                name: "name".into(),
                type_annotation: Some("string".into()),
                optional: false,
                has_default: false,
            },
            FieldInfo {
                name: "email".into(),
                type_annotation: Some("string | null".into()),
                optional: true,
                has_default: false,
            },
        ],
    }];
    let funcs = vec![func("process", vec![("u", Some("User"))], None)];
    let a = make_analysis(funcs, classes);
    let plan = build_verification_plan(
        &a.functions,
        &a.classes,
        &a.aliases,
        &Language::TypeScript,
        &[],
        &[],
        &[],
    );
    let user_domain = &plan.parameter_domains[0].domain;
    assert_eq!(
        user_domain,
        &DomainNode::Object(vec![
            DomainField {
                name: "id".into(),
                domain: DomainNode::Float,
                optional: false,
            },
            DomainField {
                name: "name".into(),
                domain: DomainNode::String,
                optional: false,
            },
            DomainField {
                name: "email".into(),
                domain: DomainNode::Nullable(Box::new(DomainNode::String)),
                optional: true,
            },
        ]),
        "resolved interface fields must define the generated object domain"
    );
    let code = synthesize_plan_for_verification(
        &a.functions,
        &a.classes,
        &a.aliases,
        &Language::TypeScript,
        &plan,
    )
    .code;
    assert!(
        code.contains("id: _fuzzNum()"),
        "number field must use the numeric domain generator, got: {code}"
    );
    assert!(
        code.contains("name: _fuzzStr()"),
        "required string field must use the string domain generator without field-name bias, got: {code}"
    );
    assert!(
        code.contains("email: _fuzzBool() ? null : [_fuzzStr(), null][_fuzzIntRange(0, 1)]"),
        "optional nullable string field must sample null and string domain values, got: {code}"
    );
}

#[test]
fn typescript_query_string_serializer_gets_semantic_examples() {
    let mut stringify = func(
        "stringifyQuery",
        vec![("params", Some("Record<string, unknown>"))],
        Some("string"),
    );
    stringify.declared_properties = vec!["query_nested_brackets".into()];
    let a = make_analysis(vec![stringify], vec![]);
    let (plan, code) = synthesize_with_advisory_contract(
        &a,
        &Language::TypeScript,
        "stringifyQuery",
        "query_nested_brackets",
    );
    assert_advisory_contract(&plan, "stringifyQuery", "query_nested_brackets");
    assert_advisory_semantic_probe(&code, "stringifyQuery");
    assert!(
        code.contains("Array.from(new URLSearchParams(String(value)).entries())"),
        "query-string probe must decode the serialized output, got: {code}"
    );
    assert!(
        code.contains("filter[tags][]"),
        "declared nested-bracket contract must probe nested array encoding, got: {code}"
    );
    assert!(
        !code.contains("[\"accent fold\", { q: \"naïve café\" }"),
        "nested-bracket serialization must not inherit canonical accent folding, got: {code}"
    );
}

#[test]
fn typescript_query_string_serializer_does_not_fire_without_directive() {
    let a = make_analysis(
        vec![func(
            "canonicalQuery",
            vec![("params", Some("Record<string, unknown>"))],
            Some("string"),
        )],
        vec![],
    );
    let code = synthesize_calls(&a, &Language::TypeScript);
    assert!(
        !code.contains("filter[tags][]"),
        "query-string harness should not infer nested bracket semantics without directive, got: {code}"
    );
    assert!(
        !code.contains("_asciiFold") && !code.contains("Query semantics"),
        "name-only query serializer must not inject hardcoded accent-folding heuristics, got: {code}"
    );
    let fuzz_call = code
        .lines()
        .find(|line| line.contains("_fuzzOne(\"canonicalQuery\""))
        .expect("canonicalQuery fuzz call");
    assert!(
        !fuzz_call.contains("\"no_nullish_string\""),
        "name-only query serializer must not enable no_nullish_string without directive, got: {fuzz_call}"
    );
}

#[test]
fn typescript_query_string_parser_gets_semantic_examples() {
    let mut parse = func(
        "parseQuery",
        vec![("query", Some("string"))],
        Some("Record<string, unknown>"),
    );
    parse.declared_properties = vec!["query_nested_brackets".into()];
    let a = make_analysis(vec![parse], vec![]);
    let (plan, code) = synthesize_with_advisory_contract(
        &a,
        &Language::TypeScript,
        "parseQuery",
        "query_nested_brackets",
    );
    assert_advisory_contract(&plan, "parseQuery", "query_nested_brackets");
    assert_advisory_semantic_probe(&code, "parseQuery");
    assert!(
        code.contains("tag=pro&tag=beta"),
        "query parser probe must check repeated keys, got: {code}"
    );
    assert!(
        code.contains("filter[city]=Paris&filter[tags][]=pro&filter[tags][]=beta"),
        "query parser probe must check nested array bracket parsing, got: {code}"
    );
}

#[test]
fn typescript_query_string_parser_setting_param_uses_extended_mode() {
    let mut parse = func(
        "parseQueryString",
        vec![
            ("input", Some("string")),
            ("setting", Some("QueryParserSetting")),
        ],
        Some("unknown"),
    );
    parse.declared_properties = vec!["query_nested_brackets".into()];
    let a = make_analysis(vec![parse], vec![]);
    let code = synthesize_calls(&a, &Language::TypeScript);
    assert!(
        code.contains("(parseQueryString as Function)(_args[0], _args[1])")
            && code.contains("[_queryInput, \"extended\"]"),
        "two-argument query parser semantics should exercise extended mode, got: {code}"
    );
    assert!(
        code.contains("filter[tags][]=pro"),
        "two-argument query parser should still get nested bracket examples, got: {code}"
    );
}

#[test]
fn typescript_same_value_zero_requires_explicit_directive() {
    let mut same_value_zero = func(
        "sameValueZero",
        vec![("left", Some("unknown")), ("right", Some("unknown"))],
        Some("boolean"),
    );
    let name_only_code = synthesize_calls(
        &make_analysis(vec![same_value_zero.clone()], vec![]),
        &Language::TypeScript,
    );
    assert!(
        !name_only_code.contains("SameValueZero semantics"),
        "name-only sameValueZero must not fire without explicit directive, got: {name_only_code}"
    );

    same_value_zero.declared_properties = vec!["same_value_zero".into()];
    let a = make_analysis(vec![same_value_zero], vec![]);
    let (plan, code) = synthesize_with_advisory_contract(
        &a,
        &Language::TypeScript,
        "sameValueZero",
        "same_value_zero",
    );
    assert_advisory_contract(&plan, "sameValueZero", "same_value_zero");
    assert_advisory_semantic_probe(&code, "sameValueZero");
    assert!(
        code.contains("[\"NaN equals NaN\", NaN, NaN, true]"),
        "declared SameValueZero probe must check NaN reflexivity, got: {code}"
    );
    assert!(
        code.contains("[\"zero sign ignored\", 0, -0, true]"),
        "declared SameValueZero probe must check signed-zero equivalence, got: {code}"
    );
}

#[test]
fn typescript_http_request_metadata_property_gets_side_effect_examples() {
    let mut decorate = func(
        "decorateRequest",
        vec![("request", Some("RequestLike"))],
        Some("void"),
    );
    decorate.declared_properties = vec!["http_request_metadata".into()];
    let a = make_analysis(
        vec![decorate],
        vec![ClassInfo {
            name: "RequestLike".into(),
            bases: vec![],
            line: 1,
            fields: vec![FieldInfo {
                name: "headers".into(),
                type_annotation: Some("Record<string, string | undefined>".into()),
                optional: true,
                has_default: false,
            }],
        }],
    );
    let code = synthesize_calls(&a, &Language::TypeScript);
    assert!(
        code.contains("HTTP request metadata"),
        "request metadata property should emit side-effect checks, got: {code}"
    );
    assert!(
        code.contains("X-Forwarded-Proto") && code.contains("extended query decoration"),
        "request metadata should cover forwarded protocol and query decoration, got: {code}"
    );
}

#[test]
fn typescript_http_response_helpers_property_gets_side_effect_examples() {
    let mut decorate = func(
        "decorateResponse",
        vec![
            ("response", Some("ResponseLike")),
            ("request", Some("RequestLike")),
        ],
        Some("void"),
    );
    decorate.declared_properties = vec!["http_response_helpers".into()];
    let a = make_analysis(
        vec![decorate],
        vec![
            ClassInfo {
                name: "ResponseLike".into(),
                bases: vec![],
                line: 1,
                fields: vec![FieldInfo {
                    name: "statusCode".into(),
                    type_annotation: Some("number".into()),
                    optional: true,
                    has_default: false,
                }],
            },
            ClassInfo {
                name: "RequestLike".into(),
                bases: vec![],
                line: 2,
                fields: vec![FieldInfo {
                    name: "headers".into(),
                    type_annotation: Some("Record<string, string | undefined>".into()),
                    optional: true,
                    has_default: false,
                }],
            },
        ],
    );
    let code = synthesize_calls(&a, &Language::TypeScript);
    assert!(
        code.contains("HTTP response helpers"),
        "response helper property should emit side-effect checks, got: {code}"
    );
    assert!(
        code.contains("location encodes spaces") && code.contains("sendStatus 204 empty body"),
        "response helper checks should cover location and empty-body status semantics, got: {code}"
    );
}

#[test]
fn typescript_http_static_file_property_gets_middleware_examples() {
    let mut create_static = func(
        "createStaticMiddleware",
        vec![
            ("root", Some("string")),
            ("options", Some("StaticMiddlewareOptions")),
        ],
        Some("Handler"),
    );
    create_static.declared_properties = vec!["http_static_file_middleware".into()];
    let a = make_analysis(
        vec![create_static],
        vec![ClassInfo {
            name: "StaticMiddlewareOptions".into(),
            bases: vec![],
            line: 1,
            fields: vec![FieldInfo {
                name: "index".into(),
                type_annotation: Some("string | false".into()),
                optional: true,
                has_default: false,
            }],
        }],
    );
    let code = synthesize_calls(&a, &Language::TypeScript);
    assert!(
        code.contains("HTTP static file middleware"),
        "static file middleware property should emit returned-handler checks, got: {code}"
    );
    assert!(
        code.contains("/hello.txt") && code.contains("hello world\\n"),
        "static file middleware should exercise a known project static file, got: {code}"
    );
}

#[test]
fn typescript_retired_benchmark_name_heuristics_do_not_fire() {
    let classes = vec![ClassInfo {
        name: "Config".into(),
        bases: vec![],
        line: 1,
        fields: vec![FieldInfo {
            name: "flags".into(),
            type_annotation: Some("{ betaCheckout?: boolean | null } | null".into()),
            optional: true,
            has_default: false,
        }],
    }];
    let a = make_analysis(
        vec![
            func(
                "betaCheckoutEnabled",
                vec![("config", Some("Config"))],
                Some("boolean"),
            ),
            func(
                "compareVersions",
                vec![("left", Some("string")), ("right", Some("string"))],
                Some("number"),
            ),
            func(
                "matchesCaret",
                vec![("version", Some("string")), ("range", Some("string"))],
                Some("boolean"),
            ),
            func(
                "defaults",
                vec![
                    ("target", Some("Record<string, unknown>")),
                    ("source", Some("Record<string, unknown>")),
                ],
                Some("Record<string, unknown>"),
            ),
        ],
        classes,
    );
    let code = synthesize_calls(&a, &Language::TypeScript);
    for retired in [
        "Feature flag semantics",
        "Semver compare semantics",
        "Semver caret semantics",
        "Defaults semantics",
    ] {
        assert!(
            !code.contains(retired),
            "retired benchmark heuristic {retired:?} must not be synthesized, got: {code}"
        );
    }
    let compare_call = code
        .lines()
        .find(|line| line.contains("_fuzzOne(\"compareVersions\""))
        .expect("compareVersions should still be fuzzed");
    assert!(
        compare_call.contains("\"comparator\""),
        "typed (string, string) -> number comparator must retain universal antisymmetry check, got: {compare_call}"
    );
}

#[test]
fn typescript_defaults_skips_unresolved_imported_uppercase_type() {
    let analysis = analyze(
        r#"
import type { Options } from "typed-lib";

export function defaults(value: Options): Options {
    return { ...value, name: value.name.trim() };
}
"#,
        &Language::TypeScript,
    );

    let plan = synthesize_plan(&analysis, &Language::TypeScript);
    assert!(
        !plan.code.contains("_fuzzOne(\"defaults\""),
        "an unresolved imported type must not receive generic defaults object inputs, got: {}",
        plan.code
    );
    assert_eq!(
        plan.coverage[0].status,
        FuzzFunctionStatus::SkippedUnsupportedType
    );
    assert_eq!(
        plan.coverage[0].reason.as_deref(),
        Some("one or more parameters use unsupported or unresolved TypeScript types")
    );
}

#[test]
fn typescript_prefers_exported_surface_over_internal_helpers() {
    let mut helper = func(
        "encode",
        vec![("key", Some("string")), ("value", Some("string"))],
        Some("string"),
    );
    helper.is_exported = false;
    let api = func(
        "canonicalQuery",
        vec![("params", Some("Record<string, unknown>"))],
        Some("string"),
    );
    let a = make_analysis(vec![helper, api], vec![]);
    let code = synthesize_calls(&a, &Language::TypeScript);
    assert!(
        code.contains("_fuzzOne(\"canonicalQuery\""),
        "exported surface should still be fuzzed, got: {code}"
    );
    assert!(
        !code.contains("_fuzzOne(\"encode\""),
        "internal helper should be skipped when exported surface exists, got: {code}"
    );
}

#[test]
fn typescript_fuzzes_non_exported_parser_helper_with_simple_input() {
    let mut helper = func(
        "parseSignatureHeader",
        vec![("header", Some("string"))],
        Some("Record<string, string>"),
    );
    helper.is_exported = false;
    let api = func(
        "verifyRequest",
        vec![("request", Some("Request"))],
        Some("boolean"),
    );
    let a = make_analysis(vec![helper, api], vec![]);
    let code = synthesize_calls(&a, &Language::TypeScript);
    assert!(
        code.contains("_fuzzOne(\"parseSignatureHeader\""),
        "simple parser helper should now be fuzzed, got: {code}"
    );
    assert!(
        code.contains("_fuzzOne(\"verifyRequest\""),
        "exported surface should remain fuzzed, got: {code}"
    );
}

#[test]
fn typescript_skips_unresolved_alias_params_in_fuzz() {
    let a = make_analysis(
        vec![
            func(
                "flattenPathArgs",
                vec![("paths", Some("Array<PathValue | Array<PathValue>>"))],
                Some("PathValue[]"),
            ),
            func(
                "normalizeHandle",
                vec![("value", Some("string"))],
                Some("string"),
            ),
        ],
        vec![],
    );
    let code = synthesize_calls(&a, &Language::TypeScript);
    assert!(
        !code.contains("_fuzzOne(\"flattenPathArgs\""),
        "functions with unresolved TS aliases should be skipped, got: {code}"
    );
    assert!(
        code.contains("_fuzzOne(\"normalizeHandle\""),
        "supported signatures should still be synthesized, got: {code}"
    );
}

#[test]
fn typescript_skips_aliases_with_unresolved_type_expressions() {
    let mut analysis = make_analysis(
        vec![func(
            "mergeSearchAgentResponses",
            vec![
                ("outer", Some("SearchAgentResponse")),
                ("nested", Some("SearchAgentResponse")),
            ],
            Some("SearchAgentResponse"),
        )],
        vec![],
    );
    analysis.aliases.push(TypeAliasInfo {
        name: "SearchAgentResponse".into(),
        type_annotation: "z.infer<typeof SearchAgentResponseSchema>".into(),
        line: 1,
    });

    let plan = synthesize_plan(&analysis, &Language::TypeScript);
    assert!(
        !plan.code.contains("_fuzzOne(\"mergeSearchAgentResponses\""),
        "an alias whose type expression cannot be synthesized must be skipped, got: {}",
        plan.code
    );
    assert_eq!(
        plan.coverage[0].status,
        FuzzFunctionStatus::SkippedUnsupportedType
    );
    assert_eq!(
        plan.coverage[0].reason.as_deref(),
        Some("one or more parameters use unsupported or unresolved TypeScript types")
    );
}

#[test]
fn typescript_skips_imported_aliases_that_exhaust_recursion_depth() {
    let dir = tempfile::tempdir().unwrap();
    let types_path = dir.path().join("types.ts");
    let mut aliases = (0..32)
        .map(|index| format!("export type Alias{index} = Alias{};\n", index + 1))
        .collect::<String>();
    aliases.push_str("export type Alias32 = { required: string };\n");
    std::fs::write(&types_path, aliases).unwrap();
    let source_path = dir.path().join("main.ts");
    let source = r#"
import type { Alias0 } from "./types";
export function consumeImported(value: Alias0): string {
  return value.required;
}
"#;
    std::fs::write(&source_path, source).unwrap();

    let mut analysis = analyze(source, &Language::TypeScript);
    let imported = court_jester::tools::analyze::resolve_imported_types(
        &analysis,
        source_path.to_str().unwrap(),
        &Language::TypeScript,
    );
    analysis.classes.extend(imported.classes);
    analysis.aliases.extend(imported.aliases);

    let plan = synthesize_plan(&analysis, &Language::TypeScript);
    assert!(
        !plan.code.contains("_fuzzOne(\"consumeImported\""),
        "depth-exhausted imported aliases must be skipped instead of receiving an empty object, got: {}",
        plan.code
    );
    assert_eq!(
        plan.coverage[0].status,
        FuzzFunctionStatus::SkippedUnsupportedType
    );
}

#[test]
fn typescript_fuzzes_resolved_alias_params() {
    let analysis = AnalysisResult {
        functions: vec![func(
            "flattenPathArgs",
            vec![("paths", Some("Array<PathValue | Array<PathValue>>"))],
            Some("PathValue[]"),
        )],
        classes: vec![],
        aliases: vec![TypeAliasInfo {
            name: "PathValue".into(),
            type_annotation: "string | number | Array<string | number>".into(),
            line: 1,
        }],
        imports: vec![],
        module_bindings: vec![],
        complexity: 1,
        cognitive_complexity: 0,
        max_nesting_depth: 0,
        complexity_breakdown: BTreeMap::new(),
        parse_error: false,
        source_mode: SourceMode::TypeScript,
        parse_diagnostics: vec![],
    };
    let code = synthesize_calls(&analysis, &Language::TypeScript);
    assert!(
        code.contains("_fuzzOne(\"flattenPathArgs\""),
        "resolved aliases should keep fuzz coverage, got: {code}"
    );
    assert!(
        code.contains("_fuzzStr()") && code.contains("_fuzzNum()"),
        "resolved alias should expand into concrete generators, got: {code}"
    );
    let fuzz_call = code
        .lines()
        .find(|line| line.contains("_fuzzOne(\"flattenPathArgs\""))
        .expect("flattenPathArgs fuzz call should exist");
    assert!(
        !fuzz_call.contains("[\"object\"]"),
        "resolved alias arrays should not inherit object edge cases, got: {fuzz_call}"
    );
}

#[test]
fn typescript_imported_object_alias_generates_required_fields() {
    let dir = tempfile::tempdir().unwrap();
    let types_path = dir.path().join("model.ts");
    std::fs::write(&types_path, "export type Profile = { name: string; };").unwrap();
    let source_path = dir.path().join("target.ts");
    let source = r#"
import type { Profile } from "./model";
export function displayProfile(profile: Profile): string {
    return profile.name.trim();
}
"#;
    std::fs::write(&source_path, source).unwrap();

    let mut analysis = analyze(source, &Language::TypeScript);
    let referenced =
        court_jester::tools::analyze::referenced_type_names_for_functions(&analysis.functions);
    let imported = court_jester::tools::analyze::resolve_imported_types_for_names(
        &analysis,
        source_path.to_str().unwrap(),
        &Language::TypeScript,
        &referenced,
    );
    analysis.classes.extend(imported.classes);
    analysis.aliases.extend(imported.aliases);

    let code = synthesize_calls(&analysis, &Language::TypeScript);
    let fuzz_call = code
        .lines()
        .find(|line| line.contains("_fuzzOne(\"displayProfile\""))
        .expect("displayProfile fuzz call should exist");
    assert!(
        fuzz_call.contains("({ name:"),
        "resolved object aliases must generate their required fields, got: {fuzz_call}"
    );
    assert!(
        !fuzz_call.contains("[\"object\"]"),
        "required-field aliases must not receive the invalid empty-object edge case, got: {fuzz_call}"
    );
}

#[test]
fn typescript_imported_alias_uses_local_binding_for_fuzz_synthesis() {
    let dir = tempfile::tempdir().unwrap();
    let types_path = dir.path().join("types.ts");
    std::fs::write(
        &types_path,
        "export type PathValue = string | number | ReadonlyArray<string | number>;\n",
    )
    .unwrap();
    let source_path = dir.path().join("target.ts");
    let source = r#"
import type { PathValue as ImportedPathValue } from "./types";
export function flattenPathArgs(values: ReadonlyArray<ImportedPathValue>): string {
    return values.flat().join("/");
}
"#;
    std::fs::write(&source_path, source).unwrap();

    let mut analysis = analyze(source, &Language::TypeScript);
    let referenced =
        court_jester::tools::analyze::referenced_type_names_for_functions(&analysis.functions);
    let imported = court_jester::tools::analyze::resolve_imported_types_for_names(
        &analysis,
        source_path.to_str().unwrap(),
        &Language::TypeScript,
        &referenced,
    );
    analysis.classes.extend(imported.classes);
    analysis.aliases.extend(imported.aliases);

    let code = synthesize_calls(&analysis, &Language::TypeScript);
    let fuzz_call = code
        .lines()
        .find(|line| line.contains("_fuzzOne(\"flattenPathArgs\""))
        .expect("the imported local alias should remain synthesizable");
    assert!(
        fuzz_call.contains("_fuzzStr()") && fuzz_call.contains("_fuzzNum()"),
        "the local alias must expand to its imported domain: {fuzz_call}"
    );
}

#[test]
fn typescript_skips_recursive_alias_params_without_a_terminating_value() {
    let analysis = AnalysisResult {
        functions: vec![func(
            "decorateRequest",
            vec![("request", Some("RequestLike"))],
            Some("void"),
        )],
        classes: vec![],
        aliases: vec![
            TypeAliasInfo {
                name: "RequestLike".into(),
                type_annotation: "{ app: ApplicationLike }".into(),
                line: 1,
            },
            TypeAliasInfo {
                name: "ApplicationLike".into(),
                type_annotation: "{ request: RequestLike }".into(),
                line: 2,
            },
        ],
        imports: vec![],
        module_bindings: vec![],
        complexity: 1,
        cognitive_complexity: 0,
        max_nesting_depth: 0,
        complexity_breakdown: BTreeMap::new(),
        parse_error: false,
        source_mode: SourceMode::TypeScript,
        parse_diagnostics: vec![],
    };
    let plan = synthesize_plan(&analysis, &Language::TypeScript);
    assert!(
        !plan.code.contains("_fuzzOne(\"decorateRequest\""),
        "recursive aliases without a type-correct terminal value must be skipped, got: {}",
        plan.code
    );
    assert_eq!(
        plan.coverage[0].status,
        FuzzFunctionStatus::SkippedUnsupportedType
    );
}

#[test]
fn typescript_semver_fields_use_constrained_generators() {
    let classes = vec![ClassInfo {
        name: "ParsedVersion".into(),
        bases: vec![],
        line: 1,
        fields: vec![
            FieldInfo {
                name: "major".into(),
                type_annotation: Some("number".into()),
                optional: false,
                has_default: false,
            },
            FieldInfo {
                name: "minor".into(),
                type_annotation: Some("number".into()),
                optional: false,
                has_default: false,
            },
            FieldInfo {
                name: "patch".into(),
                type_annotation: Some("number".into()),
                optional: false,
                has_default: false,
            },
            FieldInfo {
                name: "prerelease".into(),
                type_annotation: Some("string[] | null".into()),
                optional: false,
                has_default: false,
            },
        ],
    }];
    let funcs = vec![func(
        "compareVersions",
        vec![
            ("left", Some("ParsedVersion")),
            ("right", Some("ParsedVersion")),
        ],
        Some("number"),
    )];
    let a = make_analysis(funcs, classes);
    let code = synthesize_calls(&a, &Language::TypeScript);
    assert!(
        code.contains("major: _fuzzSemverPart()"),
        "major should use constrained semver part generator, got: {code}"
    );
    assert!(
        code.contains("minor: _fuzzSemverPart()"),
        "minor should use constrained semver part generator, got: {code}"
    );
    assert!(
        code.contains("patch: _fuzzSemverPart()"),
        "patch should use constrained semver part generator, got: {code}"
    );
    assert!(
        code.contains("_fuzzSemverIdentifier()"),
        "prerelease should use constrained semver identifiers, got: {code}"
    );
}

#[test]
fn typescript_comparator_semver_edge_cases_use_semver_version_objects() {
    let classes = vec![ClassInfo {
        name: "ParsedVersion".into(),
        bases: vec![],
        line: 1,
        fields: vec![
            FieldInfo {
                name: "major".into(),
                type_annotation: Some("number".into()),
                optional: false,
                has_default: false,
            },
            FieldInfo {
                name: "minor".into(),
                type_annotation: Some("number".into()),
                optional: false,
                has_default: false,
            },
            FieldInfo {
                name: "patch".into(),
                type_annotation: Some("number".into()),
                optional: false,
                has_default: false,
            },
            FieldInfo {
                name: "prerelease".into(),
                type_annotation: Some("string[] | null".into()),
                optional: false,
                has_default: false,
            },
        ],
    }];
    let funcs = vec![func(
        "compareCore",
        vec![
            ("left", Some("ParsedVersion")),
            ("right", Some("ParsedVersion")),
        ],
        Some("number"),
    )];
    let a = make_analysis(funcs, classes);
    let code = synthesize_calls(&a, &Language::TypeScript);
    assert!(
        code.contains("_fuzzSemverVersion()"),
        "comparator with ParsedVersion should use semver version generator, got: {code}"
    );
    assert!(
        code.contains("\"semver_version\""),
        "comparator with ParsedVersion should pass semver version edge cases, got: {code}"
    );
}

// ── Enhancement 1: Edge case corpus ─────────────────────────────────────────

#[test]
fn python_edge_cases_in_harness() {
    let a = make_analysis(
        vec![func(
            "add",
            vec![("a", Some("int")), ("b", Some("int"))],
            Some("int"),
        )],
        vec![],
    );
    let code = synthesize_calls(&a, &Language::Python);
    assert!(
        code.contains("_EDGE_INTS"),
        "should include edge int array, got: {code}"
    );
    assert!(
        code.contains("_edge_cases_for"),
        "should call edge case builder, got: {code}"
    );
    assert!(
        code.contains("_all_inputs"),
        "should build combined input list, got: {code}"
    );
    assert!(
        code.contains("_nan_eq"),
        "should have NaN-safe equality, got: {code}"
    );
}

#[test]
fn typescript_edge_cases_in_harness() {
    let a = make_analysis(
        vec![func(
            "add",
            vec![("a", Some("number")), ("b", Some("number"))],
            Some("number"),
        )],
        vec![],
    );
    let code = synthesize_calls(&a, &Language::TypeScript);
    assert!(
        code.contains("_EDGE_NUMS"),
        "should include edge num array, got: {code}"
    );
    assert!(
        code.contains("_edgeCasesFor"),
        "should call edge case builder, got: {code}"
    );
    assert!(
        code.contains("_nanSafeEq"),
        "should have NaN-safe equality, got: {code}"
    );
    assert!(
        code.contains("[\"number\", \"number\"]"),
        "should pass param types, got: {code}"
    );
}

#[test]
fn python_edge_str_param_type_list() {
    let a = make_analysis(
        vec![func("clean", vec![("s", Some("str"))], Some("str"))],
        vec![],
    );
    let code = synthesize_calls(&a, &Language::Python);
    assert!(
        code.contains("[\"str\"]"),
        "should have str in param type list, got: {code}"
    );
    assert!(
        code.contains("_EDGE_STRS"),
        "should include edge str array, got: {code}"
    );
}

#[test]
fn verify_catches_empty_string_crash() {
    // A function that crashes on empty string should be caught by edge cases
    let a = make_analysis(
        vec![func("first_char", vec![("s", Some("str"))], Some("str"))],
        vec![],
    );
    let code = synthesize_calls(&a, &Language::Python);
    // Edge cases include "" which would trigger IndexError on s[0]
    assert!(
        code.contains("_EDGE_STRS"),
        "edge strings should be in harness, got: {code}"
    );
    assert!(
        code.contains("\"str\""),
        "param type list should include str, got: {code}"
    );
}

// ── Enhancement 2: Smarter property inference ───────────────────────────────

#[test]
fn python_boundedness_requires_declared_property() {
    let mut normalize_label = func("normalize_label", vec![("s", Some("str"))], Some("str"));
    normalize_label.declared_properties = vec!["bounded".into()];
    let a = make_analysis(vec![normalize_label], vec![]);
    let code = synthesize_calls(&a, &Language::Python);
    assert!(
        code.contains("bounded"),
        "declared bounded str→str should check boundedness, got: {code}"
    );
    assert!(
        code.contains("len(_result) <= len(_args[0])"),
        "should have len check, got: {code}"
    );
}

#[test]
fn python_nonneg_requires_declared_property() {
    let mut count_words = func("count_words", vec![("s", Some("str"))], Some("int"));
    count_words.declared_properties = vec!["nonneg".into()];
    let a = make_analysis(vec![count_words], vec![]);
    let code = synthesize_calls(&a, &Language::Python);
    assert!(
        code.contains(">= 0"),
        "declared nonneg int return should check non-negativity, got: {code}"
    );
}

#[test]
fn python_symmetry_requires_declared_property() {
    let mut distance = func(
        "distance",
        vec![("a", Some("str")), ("b", Some("str"))],
        Some("int"),
    );
    distance.declared_properties = vec!["symmetric".into()];
    let a = make_analysis(vec![distance], vec![]);
    let code = synthesize_calls(&a, &Language::Python);
    assert!(
        code.contains("symmetric"),
        "declared symmetric function should check symmetry, got: {code}"
    );
    assert!(
        code.contains("_replace_args(_args, {0: _args[1], 1: _args[0]})"),
        "should swap args for symmetry check, got: {code}"
    );
}

#[test]
fn python_involution_pair() {
    let a = make_analysis(
        vec![
            func("encode", vec![("s", Some("str"))], Some("str")),
            func("decode", vec![("s", Some("str"))], Some("str")),
        ],
        vec![],
    );
    let code = synthesize_calls(&a, &Language::Python);
    assert!(
        code.contains("Roundtrip"),
        "encode+decode should have roundtrip check, got: {code}"
    );
    assert!(
        code.contains("encode(") && code.contains("decode("),
        "should call both functions, got: {code}"
    );
}

#[test]
fn python_declared_metamorphic_properties_use_campaign_inputs() {
    let mut involution = func("invert", vec![("value", Some("int"))], Some("int"));
    involution.declared_properties = vec!["involution".into(), "monotonic".into()];
    let mut aggregate = func(
        "aggregate",
        vec![("values", Some("list[int]"))],
        Some("int"),
    );
    aggregate.declared_properties = vec!["order_invariant".into()];
    let a = make_analysis(vec![involution, aggregate], vec![]);
    let code = synthesize_calls(&a, &Language::Python);

    assert!(
        code.contains("Involution violated") && code.contains("Monotonicity violated"),
        "declared scalar metamorphic checks should be synthesized, got: {code}"
    );
    assert!(
        code.contains("Order invariance violated") && code.contains("reversed"),
        "declared order invariance should compare a corpus input with its reversal, got: {code}"
    );
}

#[test]
fn typescript_declared_metamorphic_properties_use_campaign_inputs() {
    let mut involution = func("invert", vec![("value", Some("number"))], Some("number"));
    involution.declared_properties = vec!["involution".into(), "monotonic".into()];
    let mut aggregate = func(
        "aggregate",
        vec![("values", Some("number[]"))],
        Some("number"),
    );
    aggregate.declared_properties = vec!["order_invariant".into()];
    let a = make_analysis(vec![involution, aggregate], vec![]);
    let code = synthesize_calls(&a, &Language::TypeScript);

    assert!(
        code.contains("\"involution\"")
            && code.contains("\"monotonic\"")
            && code.contains("\"order_invariant\""),
        "declared metamorphic properties should be passed to the corpus campaign, got: {code}"
    );
}

#[test]
fn inferred_roundtrip_pairs_reuse_retained_corpus_rows() {
    let a = make_analysis(
        vec![
            func("encode", vec![("s", Some("str"))], Some("str")),
            func("decode", vec![("s", Some("str"))], Some("str")),
        ],
        vec![],
    );
    let python = synthesize_calls(&a, &Language::Python);
    assert!(
        python.contains("_CJ_CORPORA.get(\"encode:1\""),
        "Python roundtrip checks should reuse retained encoder corpus rows, got: {python}"
    );

    let typescript_analysis = make_analysis(
        vec![
            func("encode", vec![("s", Some("string"))], Some("string")),
            func("decode", vec![("s", Some("string"))], Some("string")),
        ],
        vec![],
    );
    let typescript = synthesize_calls(&typescript_analysis, &Language::TypeScript);
    assert!(
        typescript.contains("_cjCorpora.get(\"encode:1\""),
        "TypeScript roundtrip checks should reuse retained encoder corpus rows, got: {typescript}"
    );
}

#[test]
fn python_no_boundedness_for_non_matching_name() {
    let a = make_analysis(
        vec![func("transform", vec![("s", Some("str"))], Some("str"))],
        vec![],
    );
    let plan = build_verification_plan(
        &a.functions,
        &a.classes,
        &a.aliases,
        &Language::Python,
        &[],
        &[],
        &[],
    );
    let code = synthesize_plan_for_verification(
        &a.functions,
        &a.classes,
        &a.aliases,
        &Language::Python,
        &plan,
    )
    .code;
    assert_property_is_not_gating(&plan, "bounded");
    assert!(
        code.contains("_result_b = _cj_invoke(_args)"),
        "transform should retain runtime consistency checking, got: {code}"
    );
    assert!(
        !code.contains("assert len(_result) <= len(_args[0])"),
        "transform must not acquire boundedness from a name heuristic, got: {code}"
    );
}

#[test]
fn python_no_nonneg_for_wrong_return_type() {
    let a = make_analysis(
        vec![func("count_words", vec![("s", Some("str"))], Some("str"))],
        vec![],
    );
    let code = synthesize_calls(&a, &Language::Python);
    assert!(
        !code.contains(">= 0"),
        "count→str should NOT check non-negativity, got: {code}"
    );
}

#[test]
fn typescript_boundedness_requires_declared_property() {
    let mut trim_text = func("trim_text", vec![("s", Some("string"))], Some("string"));
    trim_text.declared_properties = vec!["bounded".into()];
    let a = make_analysis(vec![trim_text], vec![]);
    let code = synthesize_calls(&a, &Language::TypeScript);
    assert!(
        code.contains("\"bounded\""),
        "declared bounded string→string should have bounded property, got: {code}"
    );
}

#[test]
fn typescript_nonneg_requires_declared_property() {
    let mut count_items = func("count_items", vec![("s", Some("string"))], Some("number"));
    count_items.declared_properties = vec!["nonneg".into()];
    let a = make_analysis(vec![count_items], vec![]);
    let code = synthesize_calls(&a, &Language::TypeScript);
    assert!(
        code.contains("\"nonneg\""),
        "declared nonneg number return should have nonneg property, got: {code}"
    );
}

#[test]
fn typescript_declared_sorted_and_permutation_properties_are_emitted() {
    let mut reorder = func(
        "reorder",
        vec![("values", Some("string[]"))],
        Some("string[]"),
    );
    reorder.declared_properties = vec!["sorted".into(), "permutation".into()];
    let a = make_analysis(vec![reorder], vec![]);
    let code = synthesize_calls(&a, &Language::TypeScript);
    assert!(
        code.contains("\"sorted\"") && code.contains("\"permutation\""),
        "declared properties should be emitted into the TS harness, got: {code}"
    );
}

#[test]
fn python_declared_clamped_property_is_emitted() {
    let mut clamp_like = func(
        "choose_range",
        vec![
            ("value", Some("int")),
            ("lower", Some("int")),
            ("upper", Some("int")),
        ],
        Some("int"),
    );
    clamp_like.declared_properties = vec!["clamped".into()];
    let a = make_analysis(vec![clamp_like], vec![]);
    let code = synthesize_calls(&a, &Language::Python);
    assert!(
        code.contains("Clamp bounds violated") && code.contains("Clamp passthrough violated"),
        "declared clamped property should emit clamp assertions, got: {code}"
    );
}

#[test]
fn typescript_nonempty_string_for_label_requires_declared_property_for_array_input() {
    let mut secondary_label = func(
        "secondary_label",
        vec![("labels", Some("string[]"))],
        Some("string"),
    );
    secondary_label.declared_properties = vec!["nonempty_string".into()];
    let a = make_analysis(vec![secondary_label], vec![]);
    let code = synthesize_calls(&a, &Language::TypeScript);
    assert!(
        code.contains("\"nonempty_string\""),
        "label→string should have nonempty string property, got: {code}"
    );
}

#[test]
fn typescript_normalize_plan_code_not_nonempty_string() {
    let a = make_analysis(
        vec![func(
            "normalizePlanCode",
            vec![("value", Some("string | null | undefined"))],
            Some("string"),
        )],
        vec![],
    );
    let code = synthesize_calls(&a, &Language::TypeScript);
    let fuzz_call = code
        .lines()
        .find(|line| line.contains("_fuzzOne(\"normalizePlanCode\""))
        .expect("normalizePlanCode fuzz call should exist");
    assert!(
        !fuzz_call.contains("\"nonempty_string\""),
        "normalize helper should not force nonempty_string, got: {fuzz_call}"
    );
}

#[test]
fn typescript_string_array_edge_cases_for_label() {
    let a = make_analysis(
        vec![func(
            "secondary_label",
            vec![("labels", Some("string[]"))],
            Some("string"),
        )],
        vec![],
    );
    let code = synthesize_calls(&a, &Language::TypeScript);
    assert!(
        code.contains("\"string_array\""),
        "string[] params should use string-array edge cases, got: {code}"
    );
    assert!(
        code.contains("[\"primary\", \"   \"]"),
        "string-array edge cases should include blank secondary labels, got: {code}"
    );
}

#[test]
fn typescript_nullable_string_array_uses_string_array_edges() {
    let a = make_analysis(
        vec![func(
            "maxStableVersion",
            vec![("versions", Some("Array<string | null | undefined>"))],
            Some("string | null"),
        )],
        vec![],
    );
    let code = synthesize_calls(&a, &Language::TypeScript);
    let fuzz_call = code
        .lines()
        .find(|line| line.contains("_fuzzOne(\"maxStableVersion\""))
        .expect("maxStableVersion fuzz call should exist");
    assert!(
        fuzz_call.contains("[\"string_array\"]"),
        "nullable string arrays should use string-array edge cases, got: {fuzz_call}"
    );
}

#[test]
fn typescript_symmetry_requires_declared_property() {
    let mut hamming_distance = func(
        "hamming_distance",
        vec![("a", Some("string")), ("b", Some("string"))],
        Some("number"),
    );
    hamming_distance.declared_properties = vec!["symmetric".into()];
    let a = make_analysis(vec![hamming_distance], vec![]);
    let code = synthesize_calls(&a, &Language::TypeScript);
    assert!(
        code.contains("\"symmetric\""),
        "declared symmetric function should have symmetric property, got: {code}"
    );
}

#[test]
fn typescript_involution_pair() {
    let a = make_analysis(
        vec![
            func("base64_encode", vec![("s", Some("string"))], Some("string")),
            func("base64_decode", vec![("s", Some("string"))], Some("string")),
        ],
        vec![],
    );
    let code = synthesize_calls(&a, &Language::TypeScript);
    assert!(
        code.contains("ROUNDTRIP"),
        "encode+decode should have roundtrip check, got: {code}"
    );
    assert!(
        code.contains("base64_encode") && code.contains("base64_decode"),
        "should reference both, got: {code}"
    );
}

#[test]
fn factory_campaigns_generate_repeated_stateful_action_sequences() {
    let typescript_source = r#"
export function createCounter() {
    let count = 0;
    function add(value: number): number { count += value; return count; }
    function reset(): number { count = 0; return count; }
    return { add, reset };
}

"#;
    let typescript_analysis = analyze(typescript_source, &Language::TypeScript);
    let typescript = synthesize_calls(&typescript_analysis, &Language::TypeScript);
    assert!(
        typescript.contains("_actionTrace")
            && typescript.contains("_actionKeys")
            && typescript.contains("_fuzzIntRange(2, 5)"),
        "TypeScript factory campaign should run repeated actions on one instance, got: {typescript}"
    );

    let python_source = "\
def create_counter():
    count = 0
    def add(value: int) -> int:
        nonlocal count
        count += value
        return count
    def reset() -> int:
        nonlocal count
        count = 0
        return count
    return {'add': add, 'reset': reset}
";
    let python_analysis = analyze(python_source, &Language::Python);
    let python = synthesize_calls(&python_analysis, &Language::Python);
    assert!(
        python.contains("_action_trace")
            && python.contains("_action_keys")
            && python.contains("_fuzz_int_range(2, 5)"),
        "Python factory campaign should run repeated actions on one instance, got: {python}"
    );
}

// ── Method skipping (Change 3) ──────────────────────────────────────────────

#[test]
fn selected_factory_keeps_nested_context_without_selecting_sibling_factory() {
    for (language, source, selected, excluded) in [
        (
            Language::Python,
            "def selected():\n    def action(value: int) -> int:\n        return value\n    return {'action': action}\n\ndef excluded():\n    def action(value: str) -> str:\n        return value.strip()\n    return {'action': action}\n",
            "selected",
            "excluded",
        ),
        (
            Language::TypeScript,
            "export function selected() {\n function action(value: number): number { return value; }\n return { action };\n}\nexport function excluded() {\n function action(value: string): string { return value.trim(); }\n return { action };\n}\n",
            "selected",
            "excluded",
        ),
    ] {
        let analysis = analyze(source, &language);
        let mut plan = build_verification_plan(
            &analysis.functions, &analysis.classes, &analysis.aliases, &language,
            &[], &[], &[],
        );
        for surface in &mut plan.surfaces {
            surface.invocable &= surface.symbol == selected;
        }
        let harness = synthesize_plan_for_verification(
            &analysis.functions, &analysis.classes, &analysis.aliases, &language, &plan,
        );
        assert!(harness.code.contains("selected().action"), "selected factory lost its action");
        assert!(!harness.code.contains("excluded().action"), "unselected factory was exercised");
        assert!(!harness.coverage.iter().any(|entry| entry.function == "action"),
            "a nested declaration must not become a standalone invocation");
        assert!(!harness.coverage.iter().any(|entry| entry.function == excluded));
    }
}

#[test]
fn python_skips_methods_in_fuzz() {
    let a = make_analysis(
        vec![
            FunctionInfo {
                name: "bar".to_string(),
                params: vec![ParamInfo {
                    name: "x".to_string(),
                    type_annotation: Some("int".to_string()),
                    inferred_type: None,
                    default_value: None,
                    keyword_only: false,
                    optional: false,
                    variadic: None,
                }],
                return_type: Some("int".to_string()),
                type_parameters: vec![],
                type_parameter_constraints: BTreeMap::new(),
                line: 2,
                end_line: 3,
                complexity: 1,
                cognitive_complexity: 0,
                max_nesting_depth: 0,
                complexity_breakdown: BTreeMap::new(),
                is_method: true,
                is_nested: false,
                is_exported: false,
                declared_properties: vec![],
                predicate_seeds: vec![],
                effects: vec![],
                invocation_target: None,
                returned_callables: vec![],
                referenced_module_bindings: vec![],
            },
            func("standalone", vec![("x", Some("int"))], Some("int")),
        ],
        vec![],
    );
    let code = synthesize_calls(&a, &Language::Python);
    assert!(
        !code.contains("FUZZ bar"),
        "method bar should be skipped, got: {code}"
    );
    assert!(
        code.contains("FUZZ standalone"),
        "free function should be included, got: {code}"
    );
}

// ── Structured fuzz failure reporting (Change 5) ────────────────────────────

#[test]
fn python_fuzz_emits_json_sentinel() {
    let a = make_analysis(
        vec![func("greet", vec![("name", Some("str"))], Some("str"))],
        vec![],
    );
    let code = synthesize_calls(&a, &Language::Python);
    assert!(
        code.contains("__COURT_JESTER_FINDINGS_JSON__"),
        "should contain JSON sentinel, got: {code}"
    );
    assert!(
        code.contains("_FUZZ_RESULTS"),
        "should collect results, got: {code}"
    );
    assert!(
        code.contains("_json.dumps"),
        "should JSON-serialize results, got: {code}"
    );
}

#[test]
fn typescript_fuzz_emits_json_sentinel() {
    let a = make_analysis(
        vec![func(
            "add",
            vec![("a", Some("number")), ("b", Some("number"))],
            Some("number"),
        )],
        vec![],
    );
    let code = synthesize_calls(&a, &Language::TypeScript);
    assert!(
        code.contains("__COURT_JESTER_FINDINGS_JSON__"),
        "should contain JSON sentinel, got: {code}"
    );
    assert!(
        code.contains("_fuzzResults"),
        "should collect results, got: {code}"
    );
    assert!(
        code.contains("JSON.stringify(_fuzzResults)"),
        "should JSON-serialize results, got: {code}"
    );
}

// ── Built-in type and callback generators ────────────────────────────────────

#[test]
fn typescript_date_generator() {
    let a = make_analysis(
        vec![func("process", vec![("d", Some("Date"))], Some("string"))],
        vec![],
    );
    let code = synthesize_calls(&a, &Language::TypeScript);
    assert!(
        code.contains("new Date("),
        "Date should generate new Date(), got: {code}"
    );
}

#[test]
fn typescript_promise_generator() {
    let a = make_analysis(
        vec![func("process", vec![("p", Some("Promise<string>"))], None)],
        vec![],
    );
    let code = synthesize_calls(&a, &Language::TypeScript);
    assert!(
        code.contains("Promise.resolve("),
        "Promise<string> should generate Promise.resolve(), got: {code}"
    );
}

#[test]
fn typescript_web_platform_generators() {
    let a = make_analysis(
        vec![
            func(
                "readHeaders",
                vec![("headers", Some("Headers"))],
                Some("string"),
            ),
            func(
                "readRequest",
                vec![("request", Some("Request"))],
                Some("boolean"),
            ),
            func(
                "rewriteParams",
                vec![("params", Some("URLSearchParams"))],
                Some("string"),
            ),
            func(
                "inspectResponse",
                vec![("response", Some("Response"))],
                Some("number"),
            ),
        ],
        vec![],
    );
    let code = synthesize_calls(&a, &Language::TypeScript);
    assert!(
        code.contains("_fuzzHeaders()"),
        "Headers should use _fuzzHeaders(), got: {code}"
    );
    assert!(
        code.contains("_fuzzRequest()"),
        "Request should use _fuzzRequest(), got: {code}"
    );
    assert!(
        code.contains("_fuzzUrlSearchParams()"),
        "URLSearchParams should use _fuzzUrlSearchParams(), got: {code}"
    );
    assert!(
        code.contains("_fuzzResponse()"),
        "Response should use _fuzzResponse(), got: {code}"
    );
}

#[test]
fn typescript_callback_generator() {
    let a = make_analysis(
        vec![func(
            "process",
            vec![("cb", Some("(value: string) => void"))],
            None,
        )],
        vec![],
    );
    let code = synthesize_calls(&a, &Language::TypeScript);
    assert!(
        code.contains("const _callbackValue = undefined")
            && code.contains("return () => _callbackValue"),
        "callback should generate a stable stub function, got: {code}"
    );
}

#[test]
fn typescript_callback_returning_named_array_preserves_return_shape() {
    let analysis = analyze(
        r#"
type Unit = {
    id: string
    name: string
}
type Specification = {
    id: string
    secondaryUnits?:
        | Unit[]
        | { getItems: () => Unit[] }
}
export function countUnits(specification: Specification): number {
    return specification.id.length
}
"#,
        &Language::TypeScript,
    );
    assert!(
        analysis
            .aliases
            .iter()
            .any(|alias| alias.name == "Unit" && alias.type_annotation.contains("id")),
        "Unit alias should be available to synthesis: {:#?}",
        analysis.aliases
    );
    let code = synthesize_calls(&analysis, &Language::TypeScript);
    assert!(
        code.contains("const _callbackValue = Array.from")
            && code.contains("return () => _callbackValue"),
        "callback return arrays must retain a stable array shape, got: {code}"
    );
}

#[test]
fn safe_dependency_substitution_preserves_return_shape_and_provenance() {
    let typescript = ParamInfo {
        name: "geocoder".into(),
        type_annotation: Some("(city: string) => Promise<string>".into()),
        inferred_type: None,
        default_value: Some("EXTERNAL_DEFAULT_CALLED".into()),
        keyword_only: false,
        optional: true,
        variadic: None,
    };
    let substitute = safe_dependency_substitute(&typescript, &Language::TypeScript, &[], &[])
        .expect("typed async dependency should be safely substituted");
    assert!(substitute.expression.contains("Promise.resolve"));
    assert!(!substitute.expression.contains("EXTERNAL_DEFAULT_CALLED"));

    let python = ParamInfo {
        name: "callback".into(),
        type_annotation: Some("Callable[[str], str]".into()),
        inferred_type: None,
        default_value: Some("external_callback".into()),
        keyword_only: false,
        optional: true,
        variadic: None,
    };
    let python_substitute = safe_dependency_substitute(&python, &Language::Python, &[], &[])
        .expect("Python Callable dependency should be safely substituted");
    assert!(python_substitute.expression.contains("lambda"));
    assert!(python_substitute.expression.contains("\"\""));
}

#[test]
fn safe_service_object_substitution_replaces_callable_members() {
    let service = ClassInfo {
        name: "GeoService".into(),
        bases: vec![],
        line: 1,
        fields: vec![FieldInfo {
            name: "lookup".into(),
            type_annotation: Some("(city: string) => Promise<string>".into()),
            optional: false,
            has_default: false,
        }],
    };
    let parameter = ParamInfo {
        name: "service".into(),
        type_annotation: Some("GeoService".into()),
        inferred_type: None,
        default_value: Some("EXTERNAL_DEFAULT_CALLED".into()),
        keyword_only: false,
        optional: true,
        variadic: None,
    };
    let substitute = safe_dependency_substitute(
        &parameter,
        &Language::TypeScript,
        std::slice::from_ref(&service),
        &[],
    )
    .expect("service object should have a no-I/O substitute");
    assert!(substitute.expression.contains("lookup"));
    assert!(substitute.expression.contains("Promise.resolve"));
    assert!(!substitute.expression.contains("EXTERNAL_DEFAULT_CALLED"));
}

#[test]
fn unsafe_dependency_defaults_are_skipped_with_typed_reason() {
    let mut target = func("load", vec![("service", None)], None);
    target.params[0].default_value = Some("EXTERNAL_DEFAULT_CALLED".into());
    let analysis = make_analysis(vec![target], vec![]);
    let plan = synthesize_plan(&analysis, &Language::Python);
    let entry = plan
        .coverage
        .iter()
        .find(|entry| entry.function == "load")
        .expect("coverage entry");
    assert_eq!(entry.status, FuzzFunctionStatus::SkippedUnsupportedType);
    assert!(entry
        .reason
        .as_deref()
        .is_some_and(|reason| reason.contains("unsafe_default_dependency:service:untyped")));
}

#[test]
fn normalized_dependency_seed_is_not_external_and_marks_harness_origin() {
    let mut target = func(
        "lookup",
        vec![("geocoder", Some("(city: string) => Promise<string>"))],
        None,
    );
    target.params[0].default_value = Some("EXTERNAL_DEFAULT_CALLED".into());
    let caller = CallerExample {
        caller: "public_api".into(),
        target_surface_id: "lookup:1".into(),
        source_file: "caller.ts".into(),
        line: 4,
        arguments: PlannedArguments {
            positional: vec![],
            named: BTreeMap::new(),
        },
        evidence: CallerEvidence::RuntimeConfirmed,
    };
    let plan = build_verification_plan(
        &[target.clone()],
        &[],
        &[],
        &Language::TypeScript,
        &[caller],
        &[],
        &[],
    );
    let input = plan
        .inputs
        .iter()
        .find(|input| input.surface_id == "lookup:1")
        .expect("normalized caller input");
    assert_eq!(input.arguments.positional.len(), 1);
    assert!(!input.arguments.positional[0]
        .expression
        .contains("EXTERNAL_DEFAULT_CALLED"));
    assert!(input
        .sources
        .iter()
        .any(|source| { source.kind == DomainSourceKind::SafeDependencySubstitute }));

    let harness =
        synthesize_plan_for_verification(&[target], &[], &[], &Language::TypeScript, &plan);
    assert!(harness.code.contains("safe_dependency_substitute"));
}

#[test]
fn typescript_map_set_generator() {
    let a = make_analysis(
        vec![func(
            "process",
            vec![("m", Some("Map")), ("s", Some("Set"))],
            None,
        )],
        vec![],
    );
    let code = synthesize_calls(&a, &Language::TypeScript);
    assert!(
        code.contains("new Map()"),
        "Map should generate new Map(), got: {code}"
    );
    assert!(
        code.contains("new Set()"),
        "Set should generate new Set(), got: {code}"
    );
}

#[test]
fn typescript_generic_collection_generators() {
    let a = make_analysis(
        vec![func(
            "process",
            vec![
                ("taken", Some("Set<string>")),
                ("lookup", Some("Map<string, number>")),
            ],
            None,
        )],
        vec![],
    );
    let code = synthesize_calls(&a, &Language::TypeScript);
    assert!(
        code.contains("new Set(Array.from"),
        "Set<string> should generate a populated Set, got: {code}"
    );
    assert!(
        code.contains("new Map(Array.from"),
        "Map<string, number> should generate a populated Map, got: {code}"
    );
}

#[test]
fn typescript_generic_constraint_substitution_preserves_expression_precedence() {
    let mut function = func("consume", vec![("values", Some("T[]"))], None);
    function.type_parameters = vec!["T".into(), "U".into(), "V".into()];
    function
        .type_parameter_constraints
        .insert("T".into(), "string | number".into());
    function
        .type_parameter_constraints
        .insert("U".into(), "Widget".into());
    function
        .type_parameter_constraints
        .insert("V".into(), "Array<string | number>".into());

    for (annotation, expected) in [
        ("T[]", "(string | number)[]"),
        ("Array<T>", "Array<(string | number)>"),
        ("[T, T]", "[(string | number), (string | number)]"),
        ("T | null", "(string | number) | null"),
        ("T & Tagged", "(string | number) & Tagged"),
        (
            "Promise<Map<string, Array<T>>>",
            "Promise<Map<string, Array<(string | number)>>>",
        ),
        ("U[]", "Widget[]"),
        ("V[]", "Array<string | number>[]"),
    ] {
        assert_eq!(
            function.resolved_type_annotation(annotation),
            expected,
            "unexpected substitution for {annotation}"
        );
    }
}

#[test]
fn typescript_constrained_union_array_builds_array_of_union_domain() {
    let mut function = func("consume", vec![("values", Some("T[]"))], None);
    function.type_parameters = vec!["T".into()];
    function
        .type_parameter_constraints
        .insert("T".into(), "string | number".into());

    let plan = build_verification_plan(&[function], &[], &[], &Language::TypeScript, &[], &[], &[]);
    assert_eq!(
        plan.parameter_domains[0].domain,
        DomainNode::Array(Box::new(DomainNode::Union(vec![
            DomainNode::String,
            DomainNode::Float,
        ])))
    );
}

#[test]
fn typescript_constrained_union_array_generator_keeps_union_inside_array() {
    let mut function = func("consume", vec![("values", Some("T[]"))], None);
    function.type_parameters = vec!["T".into()];
    function
        .type_parameter_constraints
        .insert("T".into(), "string | number".into());
    let analysis = make_analysis(vec![function], vec![]);

    let code = synthesize_calls(&analysis, &Language::TypeScript);
    assert!(
        code.contains(
            "Array.from({length: _fuzzIntRange(0,5)}, () => [_fuzzStr(), _fuzzNum()][_fuzzIntRange(0, 1)])"
        ),
        "the union choice must be generated for each array element, got: {code}"
    );
}

#[test]
fn typescript_readonly_array_generator() {
    let a = make_analysis(
        vec![func(
            "joinLabels",
            vec![("labels", Some("ReadonlyArray<string>"))],
            Some("string"),
        )],
        vec![],
    );
    let code = synthesize_calls(&a, &Language::TypeScript);
    assert!(
        code.contains("_fuzzOne(\"joinLabels\""),
        "ReadonlyArray<string> params should remain fuzzable, got: {code}"
    );
    assert!(
        code.contains("Array.from({length: _fuzzIntRange(0,5)}, () => _fuzzStr())"),
        "ReadonlyArray<string> should use array generation, got: {code}"
    );
}

#[test]
fn typescript_set_param_is_no_longer_skipped_as_unsupported() {
    let analysis = make_analysis(
        vec![func(
            "uniqueName",
            vec![("base", Some("string")), ("taken", Some("Set<string>"))],
            Some("string"),
        )],
        vec![],
    );
    let plan = synthesize_plan(&analysis, &Language::TypeScript);
    assert!(
        plan.code.contains("_fuzzOne(\"uniqueName\""),
        "Set<string> params should remain fuzzable, got: {}",
        plan.code
    );
    let coverage = plan
        .coverage
        .iter()
        .find(|entry| entry.function == "uniqueName")
        .expect("coverage entry for uniqueName");
    assert_eq!(coverage.status, FuzzFunctionStatus::CheckedDirect);
}

#[test]
fn python_callable_generator() {
    let a = make_analysis(
        vec![func("process", vec![("cb", Some("Callable"))], None)],
        vec![],
    );
    let code = synthesize_calls(&a, &Language::Python);
    assert!(
        code.contains("lambda"),
        "Callable should generate lambda, got: {code}"
    );
}
#[test]
fn generated_harness_contains_replayable_minimization_protocol() {
    let analysis = make_analysis(
        vec![func(
            "normalize_display_name",
            vec![("value", Some("str"))],
            Some("str"),
        )],
        vec![],
    );
    let code = synthesize_calls(&analysis, &Language::Python);
    assert!(code.contains("__COURT_JESTER_FINDINGS_JSON__"));
    assert!(code.contains("__COURT_JESTER_REPLAY_JSON__"));
    assert!(code.contains("_minimize_failure"));
    assert!(
        code.contains("0.250"),
        "shrinking must carry the bounded time budget"
    );
    assert!(
        code.contains("\\xa0"),
        "the whitespace regression corpus must include NBSP"
    );
}

#[test]
fn generated_domains_do_not_use_removed_business_field_pools() {
    let analysis = make_analysis(
        vec![func(
            "transform",
            vec![("value", Some("object"))],
            Some("object"),
        )],
        vec![],
    );
    let python = synthesize_calls(&analysis, &Language::Python);
    let typescript = synthesize_plan(&analysis, &Language::TypeScript).code;
    for source in [python, typescript] {
        for removed in ["beta_checkout", "support_email", "billing", "preferences"] {
            assert!(
                !source.contains(removed),
                "generic object generation must not embed {removed}"
            );
        }
    }
}

#[test]
fn atheris_adapter_consumes_typed_bytes_and_emits_native_findings() {
    let analysis = make_analysis(
        vec![func(
            "parse_record",
            vec![("name", Some("str")), ("count", Some("int"))],
            Some("str"),
        )],
        vec![],
    );
    let selected = analysis.functions.iter().collect::<Vec<_>>();
    let plan = synthesize_native_fuzz(&Language::Python, &selected, NativeFuzzEngine::Atheris)
        .expect("Atheris plan");

    assert_eq!(plan.engine, NativeFuzzEngine::Atheris);
    assert_eq!(plan.target_count, 1);
    assert!(plan.code.contains("FuzzedDataProvider(data)"));
    assert!(plan.code.contains("ConsumeUnicodeNoSurrogates(64)"));
    assert!(plan.code.contains("ConsumeInt(8)"));
    assert!(plan.code.contains("parse_record(_cj_args[0], _cj_args[1])"));
    assert!(plan.code.contains("__COURT_JESTER_NATIVE_FINDING__"));
}

#[test]
fn jazzer_adapter_exports_async_fuzz_target_for_supported_api_surfaces() {
    let analysis = make_analysis(
        vec![func(
            "decodeValue",
            vec![("value", Some("string")), ("strict", Some("boolean"))],
            Some("string"),
        )],
        vec![],
    );
    let selected = analysis.functions.iter().collect::<Vec<_>>();
    let plan = synthesize_native_fuzz(&Language::TypeScript, &selected, NativeFuzzEngine::Jazzer)
        .expect("Jazzer plan");

    assert_eq!(plan.engine, NativeFuzzEngine::Jazzer);
    assert_eq!(plan.target_count, 1);
    assert!(plan.code.contains("export async function fuzz"));
    assert!(plan.code.contains("_cj_data.string()"));
    assert!(plan.code.contains("_cj_data.boolean()"));
    assert!(plan.code.contains("await (decodeValue as Function)"));
    assert!(plan.code.contains("__COURT_JESTER_NATIVE_FINDING__"));
}

#[test]
fn python_nominal_inputs_do_not_reuse_dictionary_corpus_rows() {
    let analysis = analyze("from dataclasses import dataclass\n@dataclass\nclass Payload:\n    value: int\ndef read(value: Payload) -> int:\n    return value.value\n", &Language::Python);
    let mut plan = build_verification_plan(
        &analysis.functions,
        &analysis.classes,
        &analysis.aliases,
        &Language::Python,
        &[],
        &[],
        &[],
    );
    let surface_id = plan.parameter_domains[0].surface_id.clone();
    plan.inputs.push(PlannedInput {
        surface_id,
        arguments: PlannedArguments {
            positional: vec![DomainLiteral {
                expression: "{'value': 987654321}".into(),
                json_value: Some(serde_json::json!({"value": 987654321})),
            }],
            named: BTreeMap::new(),
        },
        classification: InputClassification::Unknown,
        sources: vec![DomainSource {
            kind: DomainSourceKind::CoverageCorpus,
            symbol: Some("read".into()),
            source_file: None,
            line: None,
        }],
    });
    let generated = synthesize_plan_for_verification(
        &analysis.functions,
        &analysis.classes,
        &analysis.aliases,
        &Language::Python,
        &plan,
    );
    assert!(
        !generated.code.contains("987654321"),
        "dictionary corpus row must not be passed as a nominal instance"
    );
    assert!(
        generated.code.contains("Payload("),
        "nominal construction must remain available"
    );
}

#[test]
fn verification_plan_renders_coverage_corpus_seed() {
    let analysis = analyze(
        "def explode(value: str) -> str:\n    normalized = str(value)\n    score = sum((index + 1) * ord(char) for index, char in enumerate(normalized))\n    if len(normalized) == 10 and score == 5686:\n        raise IndexError('plateau crash')\n    return 'ok'\n",
        &Language::Python,
    );
    let mut plan = build_verification_plan(
        &analysis.functions,
        &analysis.classes,
        &analysis.aliases,
        &Language::Python,
        &[],
        &[],
        &[],
    );
    plan.inputs.insert(
        0,
        PlannedInput {
            surface_id: "explode:1".into(),
            arguments: PlannedArguments {
                positional: vec![DomainLiteral {
                    expression: "\"llm-secret\"".into(),
                    json_value: Some(serde_json::json!("llm-secret")),
                }],
                named: BTreeMap::new(),
            },
            classification: InputClassification::Unknown,
            sources: vec![DomainSource {
                kind: DomainSourceKind::CoverageCorpus,
                symbol: Some("explode".into()),
                source_file: Some("target.py".into()),
                line: None,
            }],
        },
    );
    let code = synthesize_plan_for_verification(
        &analysis.functions,
        &analysis.classes,
        &analysis.aliases,
        &Language::Python,
        &plan,
    )
    .code;

    assert!(
        code.contains("\"llm-secret\""),
        "coverage corpus seed must be rendered: {code}"
    );
}

#[test]
fn python_zero_arg_cli_entrypoints_are_skipped_while_pure_helpers_remain_fuzzed() {
    let code = r#"
import argparse
import sys
from sys import argv

def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--input", required=True)
    args = parser.parse_args()
    return normalize(args.input)

def main_known():
    parser = argparse.ArgumentParser()
    args, _ = parser.parse_known_args()
    return args

def main_sys_argv():
    return sys.argv[1]

def main_imported_argv():
    return argv[1]

def normalize(text: str) -> str:
    return text.strip().lower()
"#;
    let analysis = analyze(code, &Language::Python);
    for cli_name in ["main", "main_known", "main_sys_argv", "main_imported_argv"] {
        let func = analysis
            .functions
            .iter()
            .find(|f| f.name == cli_name)
            .unwrap_or_else(|| panic!("missing function {cli_name}"));
        assert!(
            func.effects.contains(&FunctionEffect::CliArgs),
            "{cli_name} should record FunctionEffect::CliArgs, got {:?}",
            func.effects
        );
    }

    let plan = synthesize_plan(&analysis, &Language::Python);
    for cli_name in ["main", "main_known", "main_sys_argv", "main_imported_argv"] {
        let cov = plan
            .coverage
            .iter()
            .find(|entry| entry.function == cli_name)
            .unwrap_or_else(|| panic!("missing coverage entry for {cli_name}"));
        assert_eq!(
            cov.status,
            FuzzFunctionStatus::SkippedNoFuzzableSurface,
            "{cli_name} should be skipped as SkippedNoFuzzableSurface"
        );
        assert_eq!(
            cov.reason.as_deref(),
            Some("zero-argument CLI entrypoint depends on argv/exit semantics")
        );
    }
    let helper_cov = plan
        .coverage
        .iter()
        .find(|entry| entry.function == "normalize")
        .expect("normalize coverage entry");
    assert_eq!(helper_cov.status, FuzzFunctionStatus::CheckedDirect);
    assert!(
        plan.code.contains("FUZZ normalize:"),
        "pure helper should still be synthesized: {}",
        plan.code
    );
    assert!(
        plan.code.contains("except SystemExit as _sys_exit:"),
        "generated Python fuzz loop must catch SystemExit explicitly: {}",
        plan.code
    );
    assert!(
        plan.code
            .contains("except SystemExit:\n    _check_passed = False")
            || plan
                .code
                .contains("except SystemExit:\\n    _check_passed = False"),
        "Python replay harness must catch SystemExit cleanly: {}",
        plan.code
    );
}

#[test]
fn python_ast_usage_inference_infers_unambiguous_primitives_without_touching_annotations() {
    let code = r#"
import math
import re
from urllib.parse import urlparse

def fibonacci(n):
    if n < 0:
        raise ValueError("n must be non-negative")
    a, b = 0, 1
    for _ in range(n):
        a, b = b, a + b
    return a

def normalize_url(url, scheme):
    cleaned = url.strip()
    if not cleaned.startswith("http"):
        return f"{scheme.lower()}://{cleaned}"
    return cleaned

def parse_url_and_regex(raw, text):
    parsed = urlparse(raw)
    match = re.search(r"\w+", text)
    return parsed.scheme, bool(match)

def bit_and_div(flags, count):
    masked = (flags & 0xFF) << 1
    half = count // 2
    rem = count % 2
    return masked + half + rem

def scale_float(val):
    if val < 0.0:
        return 0.0
    return math.sqrt(val) * 1.5

def defaults_only(count=0, label="", enabled=False, rate=1.5):
    return (count, label, enabled, rate)
"#;
    let analysis = analyze(code, &Language::Python);
    let inferred_for = |fn_name: &str| -> Vec<(String, Option<String>, Option<String>)> {
        analysis
            .functions
            .iter()
            .find(|f| f.name == fn_name)
            .unwrap_or_else(|| panic!("missing function {fn_name}"))
            .params
            .iter()
            .map(|p| {
                (
                    p.name.clone(),
                    p.type_annotation.clone(),
                    p.inferred_type.clone(),
                )
            })
            .collect()
    };

    assert_eq!(
        inferred_for("fibonacci"),
        vec![("n".into(), None, Some("int".into()))]
    );
    assert_eq!(
        inferred_for("normalize_url"),
        vec![
            ("url".into(), None, Some("str".into())),
            ("scheme".into(), None, Some("str".into())),
        ]
    );
    assert_eq!(
        inferred_for("parse_url_and_regex"),
        vec![
            ("raw".into(), None, Some("str".into())),
            ("text".into(), None, Some("str".into())),
        ]
    );
    assert_eq!(
        inferred_for("bit_and_div"),
        vec![
            ("flags".into(), None, Some("int".into())),
            ("count".into(), None, Some("int".into())),
        ]
    );
    assert_eq!(
        inferred_for("scale_float"),
        vec![("val".into(), None, Some("float".into()))]
    );
    assert_eq!(
        inferred_for("defaults_only"),
        vec![
            ("count".into(), None, Some("int".into())),
            ("label".into(), None, Some("str".into())),
            ("enabled".into(), None, Some("bool".into())),
            ("rate".into(), None, Some("float".into())),
        ]
    );

    let plan = synthesize_plan(&analysis, &Language::Python);
    for name in [
        "fibonacci",
        "normalize_url",
        "parse_url_and_regex",
        "bit_and_div",
        "scale_float",
        "defaults_only",
    ] {
        let cov = plan
            .coverage
            .iter()
            .find(|entry| entry.function == name)
            .unwrap_or_else(|| panic!("missing coverage entry for {name}"));
        assert_eq!(
            cov.status,
            FuzzFunctionStatus::CheckedDirect,
            "{name} should be CheckedDirect after AST type inference, got {cov:?}"
        );
    }
    assert!(plan.code.contains("_fuzz_int()"));
    assert!(plan.code.contains("_fuzz_str()"));
    assert!(plan.code.contains("_fuzz_float()"));
    assert!(plan.code.contains("_fuzz_bool()"));
}

#[test]
fn python_ast_usage_inference_fails_closed_on_ambiguous_conflicting_or_object_params() {
    let code = r#"
import math

def no_name_heuristics(n, text, url, flag, rate):
    return (n, text, url, flag, rate)

def handle_ndarray(obj):
    return obj.shape

def handle_stream(stream):
    return stream.read()

def handle_mapping(mapping):
    return mapping.get("key")

def handle_cursor(conn):
    return conn.cursor()

def bad_conflict(x):
    return x.strip() + (x - 1)

def bad_strict_int_and_float(x):
    total = 0
    for _ in range(x):
        total += 1
    return math.sqrt(x) + total

def solve_matrix(grid):
    return grid[0][0]

def dict_key_index(data):
    return data["name"]

def numpy_comparison_method(arr):
    return (arr > 0).sum()

def format_string_percent(value):
    return "hello %s" % value

def nested_shadow(x):
    def inner(x):
        return x.strip()
    return inner("ok"), x

def coerced_before_use(x):
    x = str(x)
    return x.strip()

def mystery(x):
    return x
"#;
    let analysis = analyze(code, &Language::Python);
    for func in &analysis.functions {
        if func.is_nested {
            continue;
        }
        for param in &func.params {
            assert_eq!(
                param.inferred_type, None,
                "parameter '{}' of '{}' must fail closed to inferred_type=None, got {:?}",
                param.name, func.name, param.inferred_type
            );
        }
    }

    let plan = synthesize_plan(&analysis, &Language::Python);
    for cov in &plan.coverage {
        assert_eq!(
            cov.status,
            FuzzFunctionStatus::SkippedUnsupportedType,
            "function '{}' must remain SkippedUnsupportedType, got {:?}",
            cov.function,
            cov
        );
    }
    assert!(
        plan.code.is_empty(),
        "fail-closed functions must not synthesize fuzz code: {}",
        plan.code
    );
}
