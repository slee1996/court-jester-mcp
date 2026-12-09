use std::collections::{HashMap, HashSet};

use crate::types::{
    AnalysisResult, ClassInfo, FunctionEffect, FunctionInfo, FuzzFunctionStatus, FuzzPlan,
    Language, ParamInfo,
};

use super::properties::{
    has_declared_property, has_http_static_file_middleware_contract, infer_python_contract,
    is_idempotent_candidate_type, likely_simple_helper, python_edge_type_name,
    supports_implicit_consistency, unwrap_python_union_branches, ContractKind,
};
use super::ts_types::strip_balanced_ts_outer_parentheses;
use super::{
    coverage_entry, extract_generic_arg, extract_two_generic_args, factory_callable_declaration,
    find_involution_pairs, has_exported_surface, has_nested_children, is_api_surface,
    literal_choice_expr, numeric_literal_expr, rejection_domains, selected_only_mode,
    split_top_level_args, starts_with_any, strip_quoted_literal, synth_candidate_functions,
    unsafe_dependency_reason, PlannedSeedInputs, FUZZ_ITERATIONS,
};

const PYTHON_FUZZ_PRELUDE: &str = include_str!("python/prelude.py");
const PYTHON_FUZZ_EPILOGUE: &str = include_str!("python/epilogue.py");

pub(super) fn is_python_sequence_type(type_name: &str) -> bool {
    let trimmed = type_name.trim();
    matches!(
        trimmed,
        "list"
            | "List"
            | "Sequence"
            | "Iterable"
            | "Collection"
            | "typing.Sequence"
            | "typing.Iterable"
            | "typing.Collection"
            | "collections.abc.Sequence"
            | "collections.abc.Iterable"
            | "collections.abc.Collection"
    ) || starts_with_any(
        trimmed,
        &[
            "list[",
            "List[",
            "Sequence[",
            "Iterable[",
            "Collection[",
            "typing.Sequence[",
            "typing.Iterable[",
            "typing.Collection[",
            "collections.abc.Sequence[",
            "collections.abc.Iterable[",
            "collections.abc.Collection[",
        ],
    )
}

pub(super) fn is_python_mapping_type(type_name: &str) -> bool {
    let trimmed = type_name.trim();
    matches!(
        trimmed,
        "dict"
            | "Dict"
            | "Mapping"
            | "MutableMapping"
            | "typing.Mapping"
            | "typing.MutableMapping"
            | "collections.abc.Mapping"
            | "collections.abc.MutableMapping"
    ) || starts_with_any(
        trimmed,
        &[
            "dict[",
            "Dict[",
            "Mapping[",
            "MutableMapping[",
            "typing.Mapping[",
            "typing.MutableMapping[",
            "collections.abc.Mapping[",
            "collections.abc.MutableMapping[",
        ],
    )
}

fn python_literal_expr(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if let Some(quoted) = strip_quoted_literal(trimmed) {
        return Some(quoted);
    }
    match trimmed {
        "True" => Some("True".into()),
        "False" => Some("False".into()),
        "None" => Some("None".into()),
        _ => numeric_literal_expr(trimmed),
    }
}

pub(super) fn python_literal_choice_exprs(type_ann: &str) -> Option<Vec<String>> {
    let trimmed = type_ann.trim();
    if !starts_with_any(
        trimmed,
        &["Literal[", "typing.Literal[", "typing_extensions.Literal["],
    ) {
        return None;
    }

    let inner = extract_generic_arg(trimmed);
    let choices: Vec<String> = split_top_level_args(&inner, ',')
        .into_iter()
        .filter_map(python_literal_expr)
        .collect();
    if choices.is_empty() {
        None
    } else {
        Some(choices)
    }
}

fn python_seed_rows_expr(
    func: &FunctionInfo,
    seed_inputs: &PlannedSeedInputs,
    contract_only: bool,
) -> String {
    let Some(rows) = seed_inputs.get(&func.name) else {
        return "[]".to_string();
    };
    let fixed_params = func
        .params
        .iter()
        .filter(|param| !param.is_variadic())
        .collect::<Vec<_>>();
    let fixed_names = fixed_params
        .iter()
        .map(|param| param.name.as_str())
        .collect::<HashSet<_>>();
    let keyword_variadic = func.params.iter().any(ParamInfo::is_keyword_variadic);
    let omitted_value = |param: &ParamInfo| {
        if param.default_value.is_some() {
            let target = func.invocation_target.as_deref().unwrap_or(&func.name);
            let name = serde_json::to_string(&param.name).expect("parameter name is serializable");
            format!("__import__('inspect').signature({target}).parameters[{name}].default")
        } else {
            "None".to_string()
        }
    };
    format!(
        "[{}]",
        rows.iter()
            .filter(|row| !contract_only || row.contract_valid)
            .map(|row| {
                let row = &row.arguments;
                let mut values = Vec::new();
                let mut positional_index = 0usize;
                for param in &fixed_params {
                    if param.keyword_only {
                        if let Some(value) = row.named.get(&param.name) {
                            values.push(value.expression.clone());
                        } else {
                            values.push(omitted_value(param));
                        }
                    } else if let Some(value) = row.positional.get(positional_index) {
                        values.push(value.expression.clone());
                        positional_index += 1;
                    } else if let Some(value) = row.named.get(&param.name) {
                        values.push(value.expression.clone());
                    } else {
                        values.push(omitted_value(param));
                    }
                }
                if func.params.iter().any(ParamInfo::is_positional_variadic) {
                    values.extend(
                        row.positional[positional_index..]
                            .iter()
                            .map(|value| value.expression.clone()),
                    );
                }
                if keyword_variadic {
                    let kwargs = row
                        .named
                        .iter()
                        .filter(|(name, _)| !fixed_names.contains(name.as_str()))
                        .map(|(name, value)| {
                            format!(
                                "{}: {}",
                                serde_json::to_string(name).unwrap_or_else(|_| "\"\"".into()),
                                value.expression
                            )
                        })
                        .collect::<Vec<_>>()
                        .join(", ");
                    values.push(format!("{{{kwargs}}}"));
                }
                format!("[{}]", values.join(", "))
            })
            .collect::<Vec<_>>()
            .join(", ")
    )
}

fn has_noncheckable_python_zero_arg_return_contract(func: &FunctionInfo) -> bool {
    let return_type = func.return_type.as_deref().unwrap_or("").trim();
    !return_type.is_empty() && !matches!(return_type, "str" | "int" | "float" | "bool" | "bytes")
}

fn python_type_is_simple_helper_input(
    type_ann: Option<&str>,
    type_defs: &HashMap<&str, &ClassInfo>,
) -> bool {
    let t = match type_ann {
        Some(t) => strip_balanced_ts_outer_parentheses(t.trim()),
        None => return true,
    };

    if let Some(branches) = unwrap_python_union_branches(t) {
        return branches
            .iter()
            .map(|branch| strip_balanced_ts_outer_parentheses(branch.trim()))
            .filter(|branch| *branch != "None")
            .all(|branch| python_type_is_simple_helper_input(Some(branch), type_defs));
    }

    match t {
        "int" | "float" | "str" | "bool" | "bytes" | "Any" | "datetime" | "date" => true,
        _ if python_literal_choice_exprs(t).is_some() => true,
        _ if is_python_mapping_type(t) => true,
        _ if is_python_sequence_type(t)
            || starts_with_any(t, &["tuple[", "Tuple[", "set[", "Set["]) =>
        {
            let inner = extract_generic_arg(t);
            split_top_level_args(&inner, ',')
                .into_iter()
                .filter(|branch| *branch != "...")
                .all(|branch| python_type_is_simple_helper_input(Some(branch), type_defs))
        }
        _ if type_defs.contains_key(t) => false,
        _ => false,
    }
}

fn should_fuzz_python_helper(
    func: &FunctionInfo,
    params: &[&ParamInfo],
    type_defs: &HashMap<&str, &ClassInfo>,
    has_exported: bool,
) -> bool {
    if func.is_exported || !has_exported {
        return true;
    }

    if func.is_method && func.invocation_target.is_some() {
        return true;
    }

    if has_http_static_file_middleware_contract(func) {
        return true;
    }

    params.len() == 1
        && likely_simple_helper(&func.name)
        && python_type_is_simple_helper_input(params[0].effective_type(), type_defs)
}

fn python_selected_only_guard(code: &str) -> String {
    if code.trim().is_empty() {
        return String::new();
    }
    let indented = code
        .lines()
        .map(|line| format!("    {line}"))
        .collect::<Vec<_>>()
        .join("\n");
    format!("if not _CJ_SELECTED_ONLY:\n{indented}\n")
}

fn should_inject_python_edge_cases(func: &FunctionInfo, params: &[&ParamInfo]) -> bool {
    is_api_surface(func)
        || infer_python_contract(func, params).is_some()
        || params
            .iter()
            .any(|param| !python_edge_type_name(param.effective_type()).is_empty())
}

pub(super) fn synthesize_python(
    analysis: &AnalysisResult,
    type_defs: &HashMap<&str, &ClassInfo>,
    seed_inputs: &PlannedSeedInputs,
    safe_dependency_surfaces: &[String],
) -> FuzzPlan {
    let mut code = String::new();
    let mut coverage = analysis
        .functions
        .iter()
        .filter(|function| {
            function.is_method
                && function.is_exported
                && !function.is_nested
                && function.name.contains('.')
                && function.invocation_target.is_none()
        })
        .map(|function| {
            coverage_entry(
                function,
                FuzzFunctionStatus::SkippedMethod,
                Some("exported instance constructor recipe is unsupported: only literal values and previously resolved module constants are permitted; no constructor was guessed".into()),
            )
        })
        .collect::<Vec<_>>();
    let has_exported = has_exported_surface(&analysis.functions);
    let campaign_iterations = if selected_only_mode() {
        0
    } else {
        FUZZ_ITERATIONS
    };

    // Embed a tiny random generator (no imports needed)
    code.push_str(PYTHON_FUZZ_PRELUDE);
    code.push_str(&format!(
        "_CJ_SELECTED_ONLY = {}\n",
        if selected_only_mode() {
            "True"
        } else {
            "False"
        }
    ));
    let safe_surfaces =
        serde_json::to_string(safe_dependency_surfaces).unwrap_or_else(|_| "[]".into());
    code.push_str(&format!(
        "_CJ_SAFE_DEPENDENCY_SURFACES = set({safe_surfaces})\n"
    ));

    let mut any_synthesized = false;
    let mut selected_functions = Vec::new();

    for func in synth_candidate_functions(&analysis.functions) {
        let callable_params: Vec<&ParamInfo> =
            func.params.iter().filter(|p| !p.is_variadic()).collect();
        let positional_variadic = func.params.iter().find(|p| p.is_positional_variadic());
        let keyword_variadic = func.params.iter().find(|p| p.is_keyword_variadic());
        let has_nested = has_nested_children(func, &analysis.functions);
        let has_seed_rows = seed_inputs
            .get(&func.name)
            .is_some_and(|rows| !rows.is_empty());
        if callable_params.is_empty()
            && positional_variadic.is_none()
            && keyword_variadic.is_none()
            && func.effects.contains(&FunctionEffect::CliArgs)
        {
            coverage.push(coverage_entry(
                func,
                FuzzFunctionStatus::SkippedNoFuzzableSurface,
                Some("zero-argument CLI entrypoint depends on argv/exit semantics".into()),
            ));
            continue;
        }
        if callable_params.is_empty()
            && positional_variadic.is_none()
            && keyword_variadic.is_none()
            && !has_nested
            && has_noncheckable_python_zero_arg_return_contract(func)
        {
            coverage.push(coverage_entry(
                func,
                FuzzFunctionStatus::SkippedNoFuzzableSurface,
                Some(
                    "zero-argument function has no meaningful parameter surface or stable return contract to fuzz".into(),
                ),
            ));
            continue;
        }
        if let Some(reason) = unsafe_dependency_reason(
            &callable_params,
            &Language::Python,
            &analysis.classes,
            &analysis.aliases,
        ) {
            coverage.push(coverage_entry(
                func,
                FuzzFunctionStatus::SkippedUnsupportedType,
                Some(reason),
            ));
            continue;
        }

        let has_untyped_params = callable_params
            .iter()
            .any(|param| param.effective_type().is_none());
        if has_untyped_params
            && !has_seed_rows
            && !(func.is_method && func.invocation_target.is_some())
        {
            coverage.push(coverage_entry(
                func,
                FuzzFunctionStatus::SkippedUnsupportedType,
                Some(
                    "one or more Python parameters are untyped and no seed/domain examples were found"
                        .into(),
                ),
            ));
            continue;
        }

        // Check if we can generate values for all params
        let generators: Vec<String> = callable_params
            .iter()
            .map(|p| python_generator(p.effective_type(), type_defs))
            .collect();
        if generators.iter().any(|gen| gen == "_fuzz_none()") {
            coverage.push(coverage_entry(
                func,
                FuzzFunctionStatus::SkippedUnsupportedType,
                Some("one or more parameters use unsupported Python types".into()),
            ));
            continue;
        }

        if !should_fuzz_python_helper(func, &callable_params, type_defs, has_exported) {
            coverage.push(coverage_entry(
                func,
                FuzzFunctionStatus::SkippedInternalHelper,
                Some("non-exported helper is deferred to the exported API surface".into()),
            ));
            continue;
        }
        coverage.push(coverage_entry(
            func,
            FuzzFunctionStatus::CheckedDirect,
            None,
        ));
        selected_functions.push(func);
        let mut generated_parts = generators.clone();
        let rest_start = callable_params.len();
        if let Some(rest) = positional_variadic {
            let item_generator = python_generator(rest.effective_type(), type_defs);
            generated_parts.push(format!(
                "*[{} for _ in range(_fuzz_int_range(0, 2))]",
                item_generator
            ));
        }
        if keyword_variadic.is_some() {
            generated_parts.push("{\"__court_jester_kw\": _fuzz_str()}".into());
        }
        let gen_list = generated_parts.join(", ");
        let mut call_args: Vec<String> = callable_params
            .iter()
            .enumerate()
            .map(|(i, p)| {
                if p.keyword_only {
                    format!("{}=_call_args[{}]", p.name, i)
                } else {
                    format!("_call_args[{}]", i)
                }
            })
            .collect();
        if positional_variadic.is_some() {
            if keyword_variadic.is_some() {
                call_args.push(format!("*_call_args[{}:-1]", rest_start));
            } else {
                call_args.push(format!("*_call_args[{}:]", rest_start));
            }
        }
        if keyword_variadic.is_some() {
            call_args.push("**_call_args[-1]".into());
        }
        let call = call_args.join(", ");
        let declared_properties = func
            .declared_properties
            .iter()
            .map(|property| format!("\"{}\"", property.replace('"', "\\\"")))
            .collect::<Vec<_>>()
            .join(", ");
        let seed_only = if has_untyped_params { "True" } else { "False" };
        let edge_case_setup = if should_inject_python_edge_cases(func, &callable_params) {
            let param_type_list: String = callable_params
                .iter()
                .map(|p| format!("\"{}\"", python_edge_type_name(p.effective_type())))
                .collect::<Vec<_>>()
                .join(", ");
            format!(
                "_param_types = [{param_type_list}]\nfor _pi, _ptype in enumerate(_param_types):\n    for _ev in _edge_cases_for(_ptype):\n        _row = _copy.deepcopy(_rng.choice(_seed_rows)) if (_seed_rows and {seed_only}) else [{gen_list}]\n        if _pi < len(_row):\n            _row[_pi] = _ev\n            _all_inputs.append(_row)\nif _seed_rows and not {seed_only} and len(_param_types) > 1:\n    _seeded_edge_rows = 0\n    for _seed in _seed_rows[:4]:\n        for _pi, _ptype in enumerate(_param_types):\n            for _ev in _edge_cases_for(_ptype)[:8]:\n                _row = _copy.deepcopy(_seed)\n                if _pi < len(_row):\n                    _row[_pi] = _ev\n                    _all_inputs.append(_row)\n                    _seeded_edge_rows += 1\n                    if _seeded_edge_rows >= 64:\n                        break\n            if _seeded_edge_rows >= 64:\n                break\n        if _seeded_edge_rows >= 64:\n            break\n"
            )
        } else {
            String::new()
        };
        let edge_case_setup = python_selected_only_guard(&edge_case_setup);

        let evaluator_source = python_evaluator_source(func, &callable_params, type_defs, &call);
        code.push_str(&format!(
            r#"
{evaluator_source_code}
_cj_evaluator_source = {evaluator_source}
_all_inputs = []
_seed_rows = {seed_rows}
_contract_rows = {contract_rows}
_rejection_domains = {rejection_domains}
_corpus = []
_behavior_signatures = set()
{edge_case_setup}
_all_inputs.extend(_seed_rows)
for _i in range({campaign_iterations}):
    if _seed_rows and {seed_only}:
        _all_inputs.append(_fuzz_seed_row(_seed_rows))
    elif _seed_rows and _i % 3 == 0:
        _all_inputs.append(_fuzz_seed_row(_seed_rows))
    elif _seed_rows and _i % 3 == 1:
        _all_inputs.append(_splice_seed_with_generated(_seed_rows, [{gen_list}]))
    else:
        _all_inputs.append([{gen_list}])
_max_campaign_inputs = len(_all_inputs) + {campaign_iterations}
_pass = 0
_reject = 0
_crash = 0
_unknown = 0
for _iteration, _args in enumerate(_all_inputs):
    _contract_target_exception = False
    _checking_properties = False
    try:
        _target_entered("{name}:{line}", _iteration)
        try:
            _result = _cj_invoke(_args)
        except Exception:
            _contract_target_exception = any(_same_input(_args, _row) for _row in _contract_rows)
            raise
        _checking_properties = True
        try:
            _cj_evaluate(_args, _result)
        except _OracleUnsupportedError:
            pass
        _pass += 1
        if _retain_corpus_input(_corpus, _behavior_signatures, _behavior_signature("passed", _result), _args) and len(_all_inputs) < _max_campaign_inputs:
            _all_inputs.append(_mutate_corpus_row(_args))
        _cj_unit_completed("{name}:{line}", _iteration, "passed")
    except SystemExit as _sys_exit:
        _reject += 1
        _cj_unit_completed("{name}:{line}", _iteration, "rejected")
    except Exception as _e:
        _outside_contract = _outside_closed_domain(_args, _rejection_domains)
        _target_exception = _exception_outcome(_e, _contract_target_exception, _outside_contract, _checking_properties) == "target_exception"
        if _retain_corpus_input(_corpus, _behavior_signatures, _behavior_signature("crash" if _target_exception else "rejected", _e), _args) and len(_all_inputs) < _max_campaign_inputs:
            _all_inputs.append(_mutate_corpus_row(_args))
        if _target_exception:
            _crash += 1
            _cj_unit_completed("{name}:{line}", _iteration, "target_exception")
            _emit_error("{name}", _args, _e, [{declared_properties}], lambda _candidate: (not _contract_target_exception or any(_same_input(_candidate, _row) for _row in _contract_rows)) and _reproduces_python(_candidate, _e, lambda: _cj_run(_candidate) if _checking_properties else _cj_invoke(_candidate)), invocation_path="direct", target_exception=_contract_target_exception, replay_source=_cj_evaluator_source, evaluate=_checking_properties)
            if _crash == 1:
                print(f"  CRASH {name}({{_short_repr(_args)}}): {{type(_e).__name__}}: {{_clip_text(str(_e))}}")
        elif _outside_contract:
            _reject += 1
            _cj_unit_completed("{name}:{line}", _iteration, "rejected")
        else:
            _unknown += 1
            _cj_unit_completed("{name}:{line}", _iteration, "unclassified_exception")
            _emit_uncertain_exception("{name}", _args, _e, replay_source=_cj_evaluator_source, evaluate=_checking_properties)
_CJ_CORPORA["{name}:{line}"] = _corpus[:64]
{pep440_version_ordering_check}
{pep440_specifier_membership_check}
{pep440_filter_prerelease_check}
{cookie_value_quote_check}
{cookie_header_quote_check}
_total = _pass + _reject + _crash + _unknown
if _crash > 0:
    print(f"FUZZ {name}: {{_pass}} passed, {{_reject}} rejected, {{_crash}} CRASHED (of {{_total}})")
    _fuzz_failures += 1
elif _unknown > 0:
    print(f"FUZZ {name}: {{_pass}} passed, {{_reject}} rejected, 0 CRASHED, {{_unknown}} unclassified (of {{_total}})")
elif _pass == 0:
    print(f"FUZZ {name}: all {{_total}} inputs rejected (nothing tested)")
    _fuzz_failures += 1
else:
    print(f"FUZZ {name}: {{_pass}} passed, {{_reject}} rejected (of {{_total}})")
"#,
            name = func.name,
            evaluator_source = serde_json::to_string(&evaluator_source).expect("Python evaluator source is serializable"),
            evaluator_source_code = evaluator_source,
            declared_properties = declared_properties,
            edge_case_setup = edge_case_setup,
            campaign_iterations = campaign_iterations,
            seed_only = seed_only,
            seed_rows = python_seed_rows_expr(func, seed_inputs, false),
            contract_rows = python_seed_rows_expr(func, seed_inputs, true),
            rejection_domains = rejection_domains(func, analysis, &Language::Python),
            line = func.line,
            pep440_version_ordering_check = python_pep440_version_ordering_check(func, &callable_params),
            pep440_specifier_membership_check = python_pep440_specifier_membership_check(func, &callable_params),
            pep440_filter_prerelease_check = python_pep440_filter_prerelease_check(func, &callable_params),
            cookie_value_quote_check = python_cookie_value_quote_check(func, &callable_params),
            cookie_header_quote_check = python_cookie_header_quote_check(func, &callable_params),
        ));

        any_synthesized = true;
    }

    if !any_synthesized {
        return FuzzPlan {
            code: String::new(),
            coverage,
        };
    }

    // Stateful factory campaign: create one instance, then execute a generated
    // sequence that covers every known action and repeats random actions.
    for func in selected_functions {
        if func.returned_callables.is_empty() {
            continue;
        }
        let callable_params: Vec<&ParamInfo> =
            func.params.iter().filter(|p| !p.is_variadic()).collect();
        let factory_positional = callable_params
            .iter()
            .filter(|param| !param.keyword_only)
            .map(|param| python_generator(param.effective_type(), type_defs))
            .collect::<Vec<_>>()
            .join(", ");
        let factory_keyword = callable_params
            .iter()
            .filter(|param| param.keyword_only)
            .map(|param| {
                format!(
                    "{:?}: {}",
                    param.name,
                    python_generator(param.effective_type(), type_defs)
                )
            })
            .collect::<Vec<_>>()
            .join(", ");
        let known_specs = func
            .returned_callables
            .iter()
            .filter_map(|callable| {
                let declaration = factory_callable_declaration(analysis, func, callable)?;
                if declaration.params.iter().any(|param| {
                    param.is_variadic()
                        || (param.effective_type().is_none() && param.default_value.is_none())
                }) {
                    return None;
                }
                let mut positional = Vec::new();
                let mut keyword = Vec::new();
                for param in declaration.params.iter().filter(|param| !param.is_variadic()) {
                    let generated = python_generator(param.effective_type(), type_defs);
                    if generated == "_fuzz_none()"
                        && param.effective_type() != Some("None")
                        && param.default_value.is_none()
                    {
                        return None;
                    }
                    if param.keyword_only {
                        let key = serde_json::to_string(&param.name).ok()?;
                        keyword.push(format!("{key}: {generated}"));
                    } else {
                        positional.push(generated);
                    }
                }
                let key = serde_json::to_string(callable).ok()?;
                let surface =
                    serde_json::to_string(&format!("{}().{}", func.name, callable)).ok()?;
                Some(format!(
                    "{key}: {{\"surface\": {surface}, \"line\": {line}, \"args\": lambda: [{args}], \"kwargs\": lambda: {{{kwargs}}}}}",
                    line = declaration.line,
                    args = positional.join(", "),
                    kwargs = keyword.join(", "),
                ))
            })
            .collect::<Vec<_>>();
        if known_specs.is_empty() {
            continue;
        }
        let known_specs_expr = format!("{{{}}}", known_specs.join(", "));
        let nested_names = func.returned_callables.join(", ");
        code.push_str(&format!(
            r#"
# Stateful factory action-sequence campaign: {name}
_factory_pass = 0
_factory_crash = 0
_factory_unknown = 0
_known_factory_callables = {known_specs_expr}
_action_keys = list(_known_factory_callables)
for _fi in range({iters}):
    _active_factory_callable = "unknown"
    _active_factory_surface = "{name} (factory)"
    _active_factory_line = {func_line}
    _active_factory_args = []
    _active_factory_kwargs = {{}}
    _action_trace = []
    _active_factory_unit = None
    _factory_setup = {{"args": [], "kwargs": {{}}}}
    _factory_phase = "arguments"
    try:
        _factory_setup = {{"args": [{factory_positional}], "kwargs": {{{factory_keyword}}}}}
        _factory_phase = "factory"
        _factory_result = {name}(*_copy.deepcopy(_factory_setup["args"]), **_copy.deepcopy(_factory_setup["kwargs"]))
        _action_plan = list(_action_keys)
        for _ in range(_fuzz_int_range(2, 5)):
            _action_plan.append(_rng.choice(_action_keys))
        for _step_index, _action in enumerate(_action_plan):
            _spec = _known_factory_callables[_action]
            _active_factory_callable = _action
            _active_factory_surface = _spec["surface"]
            _active_factory_line = _spec["line"]
            _factory_phase = "resolve:" + str(_step_index)
            _action_trace.append({{"action": _action, "args": [], "kwargs": {{}}}})
            _candidate = _resolve_factory_action(_factory_result, _action, len(_action_keys) == 1)
            _action_trace[-1]["callable"] = callable(_candidate)
            if not callable(_candidate):
                continue
            _factory_phase = "arguments:" + str(_step_index)
            _active_factory_args = _spec["args"]()
            _active_factory_kwargs = _spec["kwargs"]()
            _action_trace[-1].update({{"args": _copy.deepcopy(_active_factory_args), "kwargs": _copy.deepcopy(_active_factory_kwargs)}})
            _active_factory_unit = _fi * (len(_action_keys) + 5) + _step_index
            _target_entered(_active_factory_surface, _active_factory_unit)
            _factory_phase = "action:" + str(_step_index)
            _candidate(*_copy.deepcopy(_active_factory_args), **_copy.deepcopy(_active_factory_kwargs))
            _cj_unit_completed(_active_factory_surface, _active_factory_unit, "passed")
            _active_factory_unit = None
        _factory_pass += 1
    except SystemExit as _sys_exit:
        if _active_factory_unit is not None:
            _cj_unit_completed(_active_factory_surface, _active_factory_unit, "rejected")
            _active_factory_unit = None
    except Exception as _e:
        _factory_snippet = _factory_replay_snippet("{name}", _factory_setup, _action_trace, len(_action_keys) == 1, _factory_phase, _e)
        _factory_case = [{{"factory": _factory_setup, "actions": _action_trace}}]
        if _active_factory_unit is not None:
            _cj_unit_completed(_active_factory_surface, _active_factory_unit, _exception_outcome(_e))
        # Generated action sequences have no lifecycle admission contract.
        _factory_unknown += 1
        _emit_uncertain_exception(_active_factory_surface, _factory_case, _e, case_label=_clip_text(_action_trace), invocation_path={{"factory": {{"factory": "{name}", "callable": _active_factory_callable}}}}, replay_snippet=_factory_snippet, repro_kind="semantic_case")
_factory_total = _factory_pass + _factory_crash + _factory_unknown
if _factory_crash > 0:
    print(f"FUZZ {name} (factory state machine): {{_factory_pass}} passed, {{_factory_crash}} CRASHED (of {{_factory_total}}) [actions: {nested_names}]")
    _fuzz_failures += 1
else:
    print(f"FUZZ {name} (factory state machine): {{_factory_pass}} passed, 0 rejected, 0 CRASHED, {{_factory_unknown}} unclassified (of {{_factory_total}}) [actions: {nested_names}]")
"#,
            func_line = func.line,
            name = func.name,
            known_specs_expr = known_specs_expr,
            factory_positional = factory_positional,
            factory_keyword = factory_keyword,
            iters = campaign_iterations,
            nested_names = nested_names,
        ));
    }

    // Involution roundtrip checks
    code.push_str(&synthesize_python_involution_checks(analysis, type_defs));

    code.push_str(PYTHON_FUZZ_EPILOGUE);
    FuzzPlan { code, coverage }
}

fn python_class_is_runtime_instantiable(class: &ClassInfo) -> bool {
    !class
        .bases
        .iter()
        .any(|base| base.split('[').next().unwrap_or(base).rsplit('.').next() == Some("Protocol"))
}

fn python_generator(type_ann: Option<&str>, type_defs: &HashMap<&str, &ClassInfo>) -> String {
    let t = match type_ann {
        Some(t) => strip_balanced_ts_outer_parentheses(t.trim()),
        // No type annotation: generate a mix of types instead of just None
        None => return "_fuzz_any()".to_string(),
    };

    if let Some(choices) = python_literal_choice_exprs(t) {
        return literal_choice_expr(&choices, "_fuzz_int_range");
    }

    if let Some(branches) = unwrap_python_union_branches(t) {
        let has_none = branches
            .iter()
            .any(|s| strip_balanced_ts_outer_parentheses(s.trim()) == "None");
        let non_none: Vec<&str> = branches
            .iter()
            .map(|s| strip_balanced_ts_outer_parentheses(s.trim()))
            .filter(|s| *s != "None")
            .collect();
        if non_none.is_empty() {
            return "_fuzz_none()".into();
        }
        let mut gens: Vec<String> = non_none
            .iter()
            .map(|b| python_generator(Some(b), type_defs))
            .collect();
        if gens.iter().any(|gen| gen == "_fuzz_none()") {
            return "_fuzz_none()".into();
        }
        if has_none {
            gens.push("None".into());
        }
        return if gens.len() == 1 {
            gens[0].clone()
        } else {
            format!(
                "[{}][_fuzz_int_range(0, {})]",
                gens.join(", "),
                gens.len() - 1
            )
        };
    }

    match t {
        "int" => "_fuzz_int()".into(),
        "float" => "_fuzz_float()".into(),
        "str" => "_fuzz_str()".into(),
        "bool" => "_fuzz_bool()".into(),
        "bytes" => "_fuzz_bytes()".into(),
        "Any" => "_fuzz_any()".into(),
        _ if is_python_mapping_type(t) && !t.contains('[') => "_fuzz_dict()".into(),
        _ if is_python_sequence_type(t) => {
            let inner = extract_generic_arg(t);
            let gen = python_generator(Some(&inner), type_defs);
            format!("[{gen} for _ in range(_fuzz_int_range(0, 5))]")
        }
        _ if is_python_mapping_type(t) => {
            let (k, v) = extract_two_generic_args(t);
            let kg = python_generator(Some(&k), type_defs);
            let vg = python_generator(Some(&v), type_defs);
            format!("{{{kg}: {vg} for _ in range(_fuzz_int_range(0, 3))}}")
        }
        _ if starts_with_any(t, &["tuple[", "Tuple["]) => {
            let inner = extract_generic_arg(t);
            let item_types = split_top_level_args(&inner, ',');
            if item_types.len() == 2 && item_types[1] == "..." {
                let gen = python_generator(Some(item_types[0]), type_defs);
                format!("tuple({gen} for _ in range(_fuzz_int_range(0, 5)))")
            } else {
                let values = item_types
                    .into_iter()
                    .map(|item| python_generator(Some(item), type_defs))
                    .collect::<Vec<_>>();
                let trailing_comma = if values.len() == 1 { "," } else { "" };
                format!("({}{trailing_comma})", values.join(", "))
            }
        }
        _ if starts_with_any(t, &["set[", "Set["]) => {
            let inner = extract_generic_arg(t);
            let gen = python_generator(Some(&inner), type_defs);
            format!("{{{gen} for _ in range(_fuzz_int_range(0, 5))}}")
        }
        // Callback / function-typed parameters
        _ if t == "Callable" || t.starts_with("Callable[") || t.starts_with("typing.Callable[") => {
            if t.contains('[') {
                let (_args, ret) = extract_two_generic_args(t);
                let ret_trimmed = ret.trim();
                if !ret_trimmed.is_empty() && ret_trimmed != "None" {
                    let ret_gen = python_generator(Some(ret_trimmed), type_defs);
                    if ret_gen != "_fuzz_none()" {
                        return format!("(lambda *args, **kwargs: {ret_gen})");
                    }
                }
            }
            "(lambda *args, **kwargs: None)".into()
        }
        // Built-in types
        "datetime" | "date" => "__import__('datetime').datetime(2020, 1, 1)".into(),
        _ if type_defs.contains_key(t) => {
            let class = type_defs[t];
            if !python_class_is_runtime_instantiable(class) {
                "_fuzz_none()".into()
            } else if class.fields.is_empty() {
                format!("{t}()")
            } else {
                let args: Vec<String> = class
                    .fields
                    .iter()
                    .filter(|f| !f.has_default)
                    .map(|f| python_generator(f.type_annotation.as_deref(), type_defs))
                    .collect();
                format!("{}({})", t, args.join(", "))
            }
        }
        _ => "_fuzz_none()".into(),
    }
}

/// A source-declared receiver recipe is evaluated inside each invocation, not
/// once when the harness is built. Independent inputs, consistency checks and
/// replay therefore receive fresh instances; stateful action sequences require
/// an explicit lifecycle contract instead of accidental singleton reuse.
fn python_evaluator_source(
    func: &FunctionInfo,
    params: &[&ParamInfo],
    type_defs: &HashMap<&str, &ClassInfo>,
    call: &str,
) -> String {
    let body = [
        python_type_check(func.return_type.as_deref().unwrap_or(""), type_defs),
        python_idempotency_check(func, params, type_defs),
        python_consistency_check(func),
        python_boundedness_check(func, params),
        python_nonneg_check(func),
        python_nonempty_string_check(func),
        python_clamped_check(func, params),
        python_sorted_check(func, params),
        python_permutation_check(func, params),
        python_palindrome_check(func),
        python_nullish_string_leak_check(func, params),
        python_comparator_check(func, params),
        python_symmetry_check(func, params),
        python_metamorphic_checks(func, params),
    ]
    .join("\n");
    let body = body
        .lines()
        .map(|line| line.strip_prefix("    ").unwrap_or(line))
        .collect::<Vec<_>>()
        .join("\n");
    format!("def _cj_invoke(_args):\n    _call_args = _copy.deepcopy(_args)\n    return _materialize_if_iterator({}({call}))\ndef _cj_evaluate(_args, _result):\n    pass\n{body}\ndef _cj_run(_args):\n    _result = _cj_invoke(_args)\n    _cj_evaluate(_args, _result)\n    return _result\n", func.invocation_target.as_deref().unwrap_or(&func.name))
}

fn python_type_check(ret_type: &str, _type_defs: &HashMap<&str, &ClassInfo>) -> String {
    let check = match ret_type.trim() {
        "str" => "isinstance(_result, str)",
        "int" => "isinstance(_result, int)",
        "float" => "isinstance(_result, (int, float))",
        "bool" => "isinstance(_result, bool)",
        "bytes" => "isinstance(_result, bytes)",
        "" => return String::new(),
        t if t.contains("None") => return String::new(), // optional return, skip
        _ => return String::new(),
    };
    format!("        _cj_require(\"return_type\", {check}, lambda: f\"Return type mismatch: got {{type(_result).__name__}}\")")
}

fn python_idempotency_check(
    func: &FunctionInfo,
    params: &[&ParamInfo],
    _type_defs: &HashMap<&str, &ClassInfo>,
) -> String {
    if params.len() != 1 {
        return String::new();
    }
    let param_type = params[0].effective_type().unwrap_or("");
    let ret_type = func.return_type.as_deref().unwrap_or("");
    if param_type == ret_type
        && !param_type.is_empty()
        && !param_type.contains("None")
        && is_idempotent_candidate_type(param_type)
        && has_declared_property(func, "idempotent")
    {
        "        _result2 = _cj_invoke(_replace_args(_args, {0: _result}))\n        _cj_require(\"idempotent\", _nan_eq(_result, _result2), lambda: f\"Not idempotent: {repr(_result)} -> {repr(_result2)}\")".into()
    } else {
        String::new()
    }
}

fn python_consistency_check(func: &FunctionInfo) -> String {
    if !supports_implicit_consistency(func) {
        return String::new();
    }

    "        _result_b = _cj_invoke(_args)\n        _cj_require(\"consistent\", _consistency_eq(_result, _result_b), lambda: f\"Inconsistent: {repr(_result)} != {repr(_result_b)}\")".into()
}

fn python_boundedness_check(func: &FunctionInfo, params: &[&ParamInfo]) -> String {
    if params.len() != 1 {
        return String::new();
    }
    let param_type = params[0].effective_type().unwrap_or("");
    let ret_type = func.return_type.as_deref().unwrap_or("");
    let types_match = (param_type == "str" && ret_type == "str")
        || (starts_with_any(param_type, &["list", "List"])
            && starts_with_any(ret_type, &["list", "List"]));
    if types_match && has_declared_property(func, "bounded") {
        "        _cj_require(\"bounded\", len(_result) <= len(_args[0]), lambda: f\"Not bounded: len({repr(_result)}) > len({repr(_args[0])})\")".to_string()
    } else {
        String::new()
    }
}

fn python_nonneg_check(func: &FunctionInfo) -> String {
    let ret_type = func.return_type.as_deref().unwrap_or("");
    if (ret_type == "int" || ret_type == "float") && has_declared_property(func, "nonneg") {
        "        _cj_require(\"nonneg\", _result >= 0, lambda: f\"Non-negative violation: {repr(_result)} < 0\")".to_string()
    } else {
        String::new()
    }
}

fn python_nonempty_string_check(func: &FunctionInfo) -> String {
    let ret_type = func.return_type.as_deref().unwrap_or("").trim();
    if ret_type == "str" && has_declared_property(func, "nonempty_string") {
        "        if isinstance(_result, str):\n            _cj_require(\"nonempty_string\", len(_result.strip()) > 0, lambda: f\"Blank string output: {repr(_result)}\")".to_string()
    } else {
        String::new()
    }
}

fn python_clamped_check(func: &FunctionInfo, params: &[&ParamInfo]) -> String {
    if !has_declared_property(func, "clamped") || params.len() < 3 {
        return String::new();
    }

    "        if all(isinstance(_value, (int, float)) and not isinstance(_value, bool) for _value in (_args[0], _args[1], _args[2], _result)):\n            _lo = min(_args[1], _args[2])\n            _hi = max(_args[1], _args[2])\n            _cj_require(\"clamped\", _lo <= _result <= _hi, lambda: f\"Clamp bounds violated: {repr(_result)} not in [{repr(_lo)}, {repr(_hi)}]\")\n            if _lo <= _args[0] <= _hi:\n                _cj_require(\"clamped\", _result == _args[0], lambda: f\"Clamp passthrough violated: {repr(_result)} != {repr(_args[0])}\")".to_string()
}

fn python_sorted_check(func: &FunctionInfo, params: &[&ParamInfo]) -> String {
    if !has_declared_property(func, "sorted") || params.is_empty() {
        return String::new();
    }

    "        if isinstance(_result, (list, tuple)) and all(isinstance(_item, (int, float, str)) for _item in _result):\n            _cj_require(\"sorted\", list(_result) == sorted(_result), lambda: f\"Not sorted: {repr(_result)}\")".to_string()
}

fn python_permutation_check(func: &FunctionInfo, params: &[&ParamInfo]) -> String {
    if !has_declared_property(func, "permutation") || params.is_empty() {
        return String::new();
    }

    "        if isinstance(_args[0], (list, tuple)) and isinstance(_result, (list, tuple)):\n            _cj_require(\"permutation\", _multiset_counts(_result) == _multiset_counts(_args[0]), lambda: f\"Permutation violated: {repr(_result)} vs {repr(_args[0])}\")".to_string()
}

fn python_palindrome_check(func: &FunctionInfo) -> String {
    if !has_declared_property(func, "palindrome") {
        return String::new();
    }

    "        if isinstance(_result, (list, tuple, str)):\n            _cj_require(\"palindrome\", _is_palindrome_sequence(_result), lambda: f\"Palindrome violated: {repr(_result)}\")".to_string()
}

fn python_nullish_string_leak_check(func: &FunctionInfo, params: &[&ParamInfo]) -> String {
    if params.len() != 1 || !has_declared_property(func, "no_nullish_string") {
        return String::new();
    }
    let param_type = params[0].effective_type().unwrap_or("");
    let ret_type = func.return_type.as_deref().unwrap_or("");
    let accepts_mapping = is_python_mapping_type(param_type);
    if ret_type == "str" && accepts_mapping {
        "        if _contains_nullish(_args[0]):\n            _cj_require(\"no_nullish_string\", not _string_leaks_nullish(_result), lambda: f\"Nullish string leak: {repr(_result)}\")".to_string()
    } else {
        String::new()
    }
}

fn python_callable_source(func: &FunctionInfo) -> String {
    let arguments = func
        .params
        .iter()
        .filter(|parameter| !parameter.is_variadic())
        .enumerate()
        .map(|(index, parameter)| {
            if parameter.keyword_only {
                format!("{}=_args[{index}]", parameter.name)
            } else {
                format!("_args[{index}]")
            }
        })
        .collect::<Vec<_>>()
        .join(", ");
    format!(
        "lambda *_args: {}({arguments})",
        func.invocation_target.as_deref().unwrap_or(&func.name)
    )
}

fn python_pep440_version_ordering_check(func: &FunctionInfo, params: &[&ParamInfo]) -> String {
    if !has_declared_property(func, "pep440_version_ordering") || params.len() != 2 {
        return String::new();
    }
    if !matches!(
        func.return_type.as_deref().map(str::trim),
        Some("int" | "float")
    ) {
        return String::new();
    }
    if !params
        .iter()
        .all(|param| matches!(param.type_annotation.as_deref().map(str::trim), Some("str")))
    {
        return String::new();
    }

    format!(
        r#"_pep440_cases = [
    ("dev before alpha", "1.0.dev1", "1.0a1", -1),
    ("alpha before beta", "1.0a1", "1.0b1", -1),
    ("beta before rc", "1.0b1", "1.0rc1", -1),
    ("rc before final", "1.0rc1", "1.0", -1),
    ("final before post", "1.0", "1.0.post1", -1),
    ("release segment numeric ordering", "1.2", "1.10", -1),
    ("equivalent release forms", "1.0", "1.0.0", 0),
]
for _pep440_label, _left, _right, _expected in _pep440_cases:
    _crash += _semantic_check("{name}", {target}, [_left, _right], _expected, "sign", "PEP 440 version ordering (" + _pep440_label + ")")
    _crash += _semantic_check("{name}", {target}, [_right, _left], -_expected, "sign", "PEP 440 version ordering reverse (" + _pep440_label + ")")
"#,
        name = func.name,
        target = serde_json::to_string(&python_callable_source(func)).unwrap(),
    )
}

fn python_pep440_specifier_membership_check(func: &FunctionInfo, params: &[&ParamInfo]) -> String {
    if !has_declared_property(func, "pep440_specifier_membership") || params.len() != 2 {
        return String::new();
    }
    if !matches!(func.return_type.as_deref().map(str::trim), Some("bool")) {
        return String::new();
    }
    if !params
        .iter()
        .all(|param| matches!(param.type_annotation.as_deref().map(str::trim), Some("str")))
    {
        return String::new();
    }

    format!(
        r#"_specifier_cases = [
    ("inclusive lower bound", "1.0", ">=1.0", True),
    ("exclusive upper bound", "2.0.0", "<2.0", False),
    ("compatible includes patch", "1.4.5", "~=1.4", True),
    ("compatible excludes next minor", "1.5.0", "~=1.4.5", False),
    ("prerelease excluded by default", "1.0a1", ">=1.0", False),
]
for _specifier_label, _version, _specifier, _expected in _specifier_cases:
    _crash += _semantic_check("{name}", {target}, [_version, _specifier], _expected, "bool", "PEP 440 specifier membership (" + _specifier_label + ")")
"#,
        name = func.name,
        target = serde_json::to_string(&python_callable_source(func)).unwrap(),
    )
}

fn python_pep440_filter_prerelease_check(func: &FunctionInfo, params: &[&ParamInfo]) -> String {
    if !has_declared_property(func, "pep440_filter_prerelease") || params.len() != 2 {
        return String::new();
    }
    if !matches!(
        func.return_type.as_deref().map(str::trim),
        Some("list[str]" | "List[str]")
    ) {
        return String::new();
    }
    let first_type = params[0].type_annotation.as_deref().unwrap_or("").trim();
    let second_type = params[1].type_annotation.as_deref().unwrap_or("").trim();
    if !matches!(first_type, "list[str]" | "List[str]") || second_type != "str" {
        return String::new();
    }

    format!(
        r#"_filter_cases = [
    ("stable lower bound", ["1.2", "1.3"], ">=1.3", ["1.3"]),
    ("prerelease-only fallback", ["1.2", "1.5a1"], ">=1.5", ["1.5a1"]),
    ("empty specifier preserves prerelease-only input", ["1.0a1"], "", ["1.0a1"]),
    ("stable match suppresses prerelease fallback", ["1.5a1", "1.5"], ">=1.5", ["1.5"]),
]
for _filter_label, _candidates, _specifier, _expected in _filter_cases:
    _crash += _semantic_check("{name}", {target}, [_candidates, _specifier], _expected, "list", "PEP 440 prerelease filter (" + _filter_label + ")")
"#,
        name = func.name,
        target = serde_json::to_string(&python_callable_source(func)).unwrap(),
    )
}

fn python_cookie_value_quote_check(func: &FunctionInfo, params: &[&ParamInfo]) -> String {
    if !has_declared_property(func, "cookie_value_quote") || params.len() != 1 {
        return String::new();
    }
    let param_type = params[0].type_annotation.as_deref().unwrap_or("").trim();
    if param_type != "str" || !matches!(func.return_type.as_deref().map(str::trim), Some("str")) {
        return String::new();
    }

    format!(
        r#"_cookie_value_cases = [
    ("already quoted value round-trips", '"two words"', '"two words"'),
    ("unquoted value is trimmed", "  dark  ", "dark"),
]
for _cookie_value_label, _cookie_value, _expected in _cookie_value_cases:
    _crash += _semantic_check("{name}", {target}, [_cookie_value], _expected, "identity", "Cookie value quoting (" + _cookie_value_label + ")")
"#,
        name = func.name,
        target = serde_json::to_string(&python_callable_source(func)).unwrap(),
    )
}

fn python_cookie_header_quote_check(func: &FunctionInfo, params: &[&ParamInfo]) -> String {
    if !has_declared_property(func, "cookie_header_quote") || params.len() != 1 {
        return String::new();
    }
    let param_type = params[0].type_annotation.as_deref().unwrap_or("").trim();
    if !is_python_mapping_type(param_type)
        || !matches!(func.return_type.as_deref().map(str::trim), Some("str"))
    {
        return String::new();
    }

    format!(
        r#"_cookie_header_cases = [
    ("quoted value round-trips", {{"session": '"two words"'}}, 'session="two words"'),
    ("separator value is quoted", {{"token": "a,b"}}, 'token="a,b"'),
    ("none values are skipped", {{"theme": "dark", "empty": None}}, "theme=dark"),
]
for _cookie_header_label, _cookies, _expected in _cookie_header_cases:
    _crash += _semantic_check("{name}", {target}, [_cookies], _expected, "identity", "Cookie header quoting (" + _cookie_header_label + ")")
"#,
        name = func.name,
        target = serde_json::to_string(&python_callable_source(func)).unwrap(),
    )
}

fn python_comparator_check(func: &FunctionInfo, params: &[&ParamInfo]) -> String {
    if infer_python_contract(func, params) == Some(ContractKind::Comparator)
        || has_declared_property(func, "antisymmetric")
    {
        "        _self_cmp = _cj_invoke(_replace_args(_args, {1: _args[0]}))\n        _cj_require(\"comparator\", _cmp_sign(_self_cmp) == 0, lambda: f\"Comparator self-compare should be zero: {repr(_self_cmp)}\")\n        _rev_cmp = _cj_invoke(_replace_args(_args, {0: _args[1], 1: _args[0]}))\n        _cj_require(\"comparator\", _cmp_sign(_result) == -_cmp_sign(_rev_cmp), lambda: f\"Comparator antisymmetry violated: {repr(_result)} vs {repr(_rev_cmp)}\")".into()
    } else {
        String::new()
    }
}

fn python_symmetry_check(func: &FunctionInfo, params: &[&ParamInfo]) -> String {
    if params.len() != 2 {
        return String::new();
    }
    let t0 = params[0].effective_type().unwrap_or("");
    let t1 = params[1].effective_type().unwrap_or("");
    if t0 == t1 && !t0.is_empty() && has_declared_property(func, "symmetric") {
        "        _result_sym = _cj_invoke(_replace_args(_args, {0: _args[1], 1: _args[0]}))\n        _cj_require(\"symmetric\", _nan_eq(_result, _result_sym), lambda: f\"Not symmetric: {repr(_result)} != {repr(_result_sym)}\")".into()
    } else {
        String::new()
    }
}

fn python_metamorphic_checks(func: &FunctionInfo, params: &[&ParamInfo]) -> String {
    if params.len() != 1 {
        return String::new();
    }
    let param = params[0];
    let param_type = param.effective_type().unwrap_or("").trim();
    let return_type = func.return_type.as_deref().unwrap_or("").trim();
    let invoke = |argument: &str| format!("_cj_invoke(_replace_args(_args, {{0: {argument}}}))");
    let mut checks = Vec::new();

    if has_declared_property(func, "involution")
        && !param_type.is_empty()
        && param_type == return_type
    {
        checks.push(format!(
            "        _involution_result = _materialize_if_iterator({})\n        _cj_require(\"involution\", _nan_eq(_args[0], _involution_result), lambda: f\"Involution violated: {{repr(_args[0])}} -> {{repr(_result)}} -> {{repr(_involution_result)}}\")",
            invoke("_copy.deepcopy(_result)")
        ));
    }

    if has_declared_property(func, "monotonic")
        && matches!(param_type, "int" | "float")
        && matches!(return_type, "int" | "float")
    {
        checks.push(format!(
            "        _monotonic_input = _copy.deepcopy(_args[0]) + 1\n        _monotonic_result = _materialize_if_iterator({})\n        _cj_require(\"monotonic\", _monotonic_result >= _result, lambda: f\"Monotonicity violated: f({{repr(_args[0])}})={{repr(_result)}} > f({{repr(_monotonic_input)}})={{repr(_monotonic_result)}}\")",
            invoke("_monotonic_input")
        ));
    }

    let orderable_input = param_type.starts_with("list[")
        || param_type.starts_with("List[")
        || param_type.starts_with("tuple[")
        || param_type.starts_with("Tuple[");
    if has_declared_property(func, "order_invariant") && orderable_input {
        checks.push(format!(
            "        _order_input = type(_args[0])(reversed(_copy.deepcopy(_args[0])))\n        _order_result = _materialize_if_iterator({})\n        _cj_require(\"order_invariant\", _nan_eq(_result, _order_result), lambda: f\"Order invariance violated: {{repr(_result)}} != {{repr(_order_result)}}\")",
            invoke("_order_input")
        ));
    }

    checks.join("\n")
}

fn synthesize_python_involution_checks(
    analysis: &AnalysisResult,
    type_defs: &HashMap<&str, &ClassInfo>,
) -> String {
    let pairs = find_involution_pairs(analysis);
    let involution_iterations = if selected_only_mode() { 0 } else { 30 };
    let mut code = String::new();

    for (enc, dec) in &pairs {
        let param = enc.params.iter().find(|p| !p.is_variadic()).unwrap();
        let gen = python_generator(param.effective_type(), type_defs);
        let pair_source = serde_json::to_string(&format!(
            "({}, {})",
            python_callable_source(enc),
            python_callable_source(dec)
        ))
        .unwrap();
        let pair_label = serde_json::to_string(&format!("{}<->{}", enc.name, dec.name))
            .unwrap_or_else(|_| "\"roundtrip\"".into());
        let corpus_key = serde_json::to_string(&format!("{}:{}", enc.name, enc.line))
            .unwrap_or_else(|_| "\"\"".into());

        code.push_str(&format!(
            r#"
# Involution roundtrip: {enc_name} <-> {dec_name}
_inv_inputs = [{gen} for _ in range({involution_iterations})]
_inv_inputs.extend(_copy.deepcopy(_row[0]) for _row in _CJ_CORPORA.get({corpus_key}, []) if _row)
for _inv_input in _inv_inputs:
    if _roundtrip_case({pair_label}, {pair_source}, _inv_input):
        _fuzz_failures += 1
        break
"#,
            enc_name = enc.name,
            dec_name = dec.name,
            involution_iterations = involution_iterations,
        ));
    }

    code
}
