use crate::types::{
    AnalysisResult, FunctionInfo, FuzzFunctionCoverage, FuzzFunctionStatus, FuzzPlan,
    InvocationPath, Language, ParamInfo,
};

use super::properties::{
    has_declared_property, has_http_request_metadata_contract, has_http_response_helpers_contract,
    has_http_static_file_middleware_contract, has_query_nested_brackets_contract,
    has_same_value_zero_contract, infer_ts_contract, is_idempotent_candidate_type,
    likely_simple_helper, supports_implicit_consistency, ts_edge_type_name_for_param, ContractKind,
};
use super::ts_types::{
    is_ts_mapping_type, is_ts_query_parser_return_type, ts_effective_type, ts_generator,
    ts_generator_for_param, ts_params_are_fuzzable, ts_rest_item_annotation, ts_type_check_fn,
    ts_type_is_simple_helper_input, TsNamedTypes,
};
use super::{
    coverage_entry, factory_callable_declaration, find_involution_pairs, has_exported_surface,
    has_nested_children, is_api_surface, rejection_domains, selected_only_mode,
    synth_candidate_functions, unsafe_dependency_reason, PlannedSeedInputs, FUZZ_ITERATIONS,
};

const TYPESCRIPT_FUZZ_PRELUDE: &str = include_str!("typescript/prelude.ts");
const TYPESCRIPT_FUZZ_EPILOGUE: &str = include_str!("typescript/epilogue.ts");

pub(super) fn ts_call_with_args(func: &FunctionInfo, args: &[&str]) -> String {
    let joined = args.join(", ");
    if let Some(target) = func.invocation_target.as_deref() {
        format!("{target}({joined})")
    } else {
        format!("({} as Function)({joined})", func.name)
    }
}

fn ts_call_with_spread(func: &FunctionInfo, spread_args: &str) -> String {
    if let Some(target) = func.invocation_target.as_deref() {
        format!("{target}({spread_args})")
    } else {
        format!("({} as Function)({spread_args})", func.name)
    }
}

fn ts_seed_rows(func: &FunctionInfo, seed_inputs: &PlannedSeedInputs) -> String {
    let Some(rows) = seed_inputs.get(&func.name) else {
        return String::new();
    };
    rows.iter()
        .map(|row| {
            format!(
                "{{ args: [{}], contractValid: {} }}",
                row.arguments
                    .positional
                    .iter()
                    .map(|item| item.expression.as_str())
                    .collect::<Vec<_>>()
                    .join(", "),
                row.contract_valid,
            )
        })
        .collect::<Vec<_>>()
        .join(", ")
}

fn ts_default_omission_rows(params: &[&ParamInfo], generated_parts: &[String]) -> String {
    params
        .iter()
        .enumerate()
        .filter(|(index, param)| {
            param.default_value.is_some() && params[index + 1..].iter().all(|later| later.optional)
        })
        .map(|(index, _)| format!("[{}]", generated_parts[..index].join(", ")))
        .collect::<Vec<_>>()
        .join(", ")
}

fn has_noncheckable_ts_zero_arg_return_contract(func: &FunctionInfo) -> bool {
    let return_type = func.return_type.as_deref().unwrap_or("").trim();
    !return_type.is_empty() && !matches!(return_type, "string" | "number" | "boolean")
}

fn should_fuzz_ts_helper(
    func: &FunctionInfo,
    params: &[&ParamInfo],
    type_defs: &TsNamedTypes<'_>,
    has_exported: bool,
) -> bool {
    if func.is_exported || !has_exported {
        return true;
    }

    if has_http_static_file_middleware_contract(func) {
        return true;
    }

    params.len() == 1
        && likely_simple_helper(&func.name)
        && ts_type_is_simple_helper_input(params[0].type_annotation.as_deref(), type_defs)
}

fn should_inject_ts_edge_cases(
    func: &FunctionInfo,
    params: &[&ParamInfo],
    param_types: &[String],
    ret_type: &str,
    type_defs: &TsNamedTypes<'_>,
) -> bool {
    let contract = infer_ts_contract(func, param_types, ret_type, type_defs);
    is_api_surface(func)
        || contract.is_some()
        || params
            .iter()
            .any(|param| !ts_edge_type_name_for_param(contract, param, type_defs).is_empty())
}

fn known_factory_callable<'a>(
    analysis: &'a AnalysisResult,
    factory: &FunctionInfo,
    callable: &str,
    type_defs: &TsNamedTypes<'_>,
) -> Option<&'a FunctionInfo> {
    factory_callable_declaration(analysis, factory, callable).filter(|candidate| {
        let params = candidate
            .params
            .iter()
            .filter(|param| !param.is_variadic())
            .collect::<Vec<_>>();
        params.iter().all(|param| param.type_annotation.is_some())
            && ts_params_are_fuzzable(candidate, &params, type_defs)
    })
}

fn factory_callable_coverage(
    analysis: &AnalysisResult,
    selected_functions: &[&FunctionInfo],
    type_defs: &TsNamedTypes<'_>,
) -> Vec<FuzzFunctionCoverage> {
    let mut coverage = Vec::new();
    for func in selected_functions {
        if func.returned_callables.is_empty() {
            continue;
        }
        for callable in &func.returned_callables {
            // Match by returned property name inside the factory source range.
            // Prefer the declaration nearest the returned object so shadowed
            // shorthand names and object methods retain a stable source line.
            let nested = factory_callable_declaration(analysis, func, callable);
            let known = known_factory_callable(analysis, func, callable, type_defs).is_some();
            let status = if known {
                FuzzFunctionStatus::CheckedViaFactory
            } else {
                FuzzFunctionStatus::ReachedViaFactory
            };
            let reason = if known {
                Some(format!(
                    "planned typed invocation through factory return surface of {}; runtime target proof is required",
                    func.name
                ))
            } else {
                Some(format!(
                    "factory returned callable {} but its signature/domain is unknown",
                    callable
                ))
            };
            coverage.push(FuzzFunctionCoverage {
                function: format!("{}().{}", func.name, callable),
                line: nested.map(|entry| entry.line).unwrap_or(func.line),
                end_line: nested.map(|entry| entry.end_line).unwrap_or(func.end_line),
                status,
                required: func.is_exported,
                invocation_path: InvocationPath::Factory {
                    factory: func.name.clone(),
                    callable: callable.clone(),
                },
                is_exported: func.is_exported,
                reason,
            });
        }
    }
    coverage
}

pub(super) fn synthesize_typescript(
    analysis: &AnalysisResult,
    type_defs: &TsNamedTypes<'_>,
    seed_inputs: &PlannedSeedInputs,
    safe_dependency_surfaces: &[String],
) -> FuzzPlan {
    let mut code = String::new();
    let mut coverage = Vec::new();
    let has_exported = has_exported_surface(&analysis.functions);
    let campaign_iterations = if selected_only_mode() {
        0
    } else {
        FUZZ_ITERATIONS
    };

    code.push_str(TYPESCRIPT_FUZZ_PRELUDE);
    code.push_str(&format!("_CJ_SELECTED_ONLY = {};\n", selected_only_mode()));
    let safe_surfaces =
        serde_json::to_string(safe_dependency_surfaces).unwrap_or_else(|_| "[]".into());
    code.push_str(&format!(
        "const _CJ_SAFE_DEPENDENCY_SURFACES = new Set({safe_surfaces});\n"
    ));

    let mut any_synthesized = false;
    let mut selected_functions = Vec::new();

    for func in synth_candidate_functions(&analysis.functions) {
        let callable_params: Vec<&ParamInfo> =
            func.params.iter().filter(|p| !p.is_variadic()).collect();
        let positional_variadic = func.params.iter().find(|p| p.is_positional_variadic());
        let has_nested = has_nested_children(func, &analysis.functions);
        let has_seed_rows = seed_inputs
            .get(&func.name)
            .is_some_and(|rows| !rows.is_empty());
        // Automatic domain/omission rows do not implement an unsupported type's
        // generator. Only independently supplied seed evidence permits fallback.
        let has_fallback_seeds = seed_inputs
            .get(&func.name)
            .is_some_and(|rows| rows.iter().any(|row| row.supports_type_fallback));
        if callable_params.is_empty()
            && positional_variadic.is_none()
            && !has_nested
            && has_noncheckable_ts_zero_arg_return_contract(func)
            && !has_seed_rows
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
            &Language::TypeScript,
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
            .any(|param| param.type_annotation.is_none());
        if has_untyped_params && !has_seed_rows {
            coverage.push(coverage_entry(
                func,
                FuzzFunctionStatus::SkippedUnsupportedType,
                Some(
                    "one or more TypeScript parameters are untyped and no seed/domain examples were found"
                        .into(),
                ),
            ));
            continue;
        }

        let params_natively_fuzzable = ts_params_are_fuzzable(func, &callable_params, type_defs);
        if !has_fallback_seeds && !params_natively_fuzzable {
            coverage.push(coverage_entry(
                func,
                FuzzFunctionStatus::SkippedUnsupportedType,
                Some(
                    "one or more parameters use unsupported or unresolved TypeScript types".into(),
                ),
            ));
            continue;
        }

        if !should_fuzz_ts_helper(func, &callable_params, type_defs, has_exported) {
            coverage.push(coverage_entry(
                func,
                FuzzFunctionStatus::SkippedInternalHelper,
                Some("non-exported helper is deferred to the exported API surface".into()),
            ));
            continue;
        }
        let ret_type = func.return_type.as_deref().unwrap_or("");

        let param_types: Vec<String> = callable_params
            .iter()
            .map(|p| {
                p.type_annotation
                    .as_deref()
                    .map(|t| ts_effective_type(t, type_defs))
                    .unwrap_or_default()
            })
            .collect();
        let contract = infer_ts_contract(func, &param_types, ret_type, type_defs);

        let Some(mut generated_parts) = callable_params
            .iter()
            .enumerate()
            .map(|(idx, p)| {
                ts_generator_for_param(contract, p.type_annotation.as_deref(), type_defs, idx, func)
                    .or_else(|| has_fallback_seeds.then(|| "_fuzzAny()".to_string()))
            })
            .collect::<Option<Vec<_>>>()
        else {
            coverage.push(coverage_entry(
                func,
                FuzzFunctionStatus::SkippedUnsupportedType,
                Some(
                    "one or more parameters use unsupported or unresolved TypeScript types".into(),
                ),
            ));
            continue;
        };
        if let Some(rest) = positional_variadic {
            let rest_annotation = rest.type_annotation.as_deref().map(ts_rest_item_annotation);
            let Some(item_generator) =
                ts_generator_for_param(contract, rest_annotation.as_deref(), type_defs, 0, func)
            else {
                coverage.push(coverage_entry(
                    func,
                    FuzzFunctionStatus::SkippedUnsupportedType,
                    Some(
                        "one or more parameters use unsupported or unresolved TypeScript types"
                            .into(),
                    ),
                ));
                continue;
            };
            generated_parts.push(format!(
                "...Array.from({{ length: _fuzzIntRange(0, 2) }}, () => {})",
                item_generator
            ));
        }
        coverage.push(coverage_entry(
            func,
            FuzzFunctionStatus::CheckedDirect,
            None,
        ));
        selected_functions.push(func);
        let gen_list = generated_parts.join(", ");

        let mut properties: Vec<&str> = vec![];
        let mut push_property = |property: &'static str| {
            if !properties.contains(&property) {
                properties.push(property);
            }
        };
        if supports_implicit_consistency(func) {
            push_property("consistent");
        }

        if callable_params.len() == 1
            && !param_types[0].is_empty()
            && param_types[0].as_str() == ret_type
            && !ret_type.contains("null")
            && !ret_type.contains("undefined")
            && is_idempotent_candidate_type(ret_type)
            && has_declared_property(func, "idempotent")
        {
            push_property("idempotent");
        }
        if callable_params.len() == 1
            && ((param_types[0].as_str() == "string" && ret_type == "string")
                || (param_types[0].ends_with("[]") && ret_type.ends_with("[]")))
            && has_declared_property(func, "bounded")
        {
            push_property("bounded");
        }
        if ret_type == "number" && has_declared_property(func, "nonneg") {
            push_property("nonneg");
        }
        if ret_type == "string" && has_declared_property(func, "nonempty_string") {
            push_property("nonempty_string");
        }
        if callable_params.len() == 1
            && ret_type == "string"
            && is_ts_mapping_type(&param_types[0], type_defs)
            && has_declared_property(func, "no_nullish_string")
        {
            push_property("no_nullish_string");
        }
        if infer_ts_contract(func, &param_types, ret_type, type_defs)
            == Some(ContractKind::Comparator)
            || has_declared_property(func, "antisymmetric")
        {
            push_property("comparator");
        }
        if callable_params.len() == 2
            && !param_types[0].is_empty()
            && param_types[0] == param_types[1]
            && has_declared_property(func, "symmetric")
        {
            push_property("symmetric");
        }
        if has_declared_property(func, "sorted") {
            push_property("sorted");
        }
        if has_declared_property(func, "permutation") {
            push_property("permutation");
        }
        if has_declared_property(func, "clamped") {
            push_property("clamped");
        }
        if callable_params.len() == 1
            && !param_types[0].is_empty()
            && param_types[0] == ret_type
            && has_declared_property(func, "involution")
        {
            push_property("involution");
        }
        if callable_params.len() == 1
            && param_types[0] == "number"
            && ret_type == "number"
            && has_declared_property(func, "monotonic")
        {
            push_property("monotonic");
        }
        if callable_params.len() == 1
            && (param_types[0].ends_with("[]")
                || param_types[0].starts_with("Array<")
                || param_types[0].starts_with("ReadonlyArray<"))
            && has_declared_property(func, "order_invariant")
        {
            push_property("order_invariant");
        }

        let properties_list: String = properties
            .iter()
            .map(|p| format!("\"{}\"", p))
            .collect::<Vec<_>>()
            .join(", ");
        let declared_properties_list = func
            .declared_properties
            .iter()
            .map(|property| format!("\"{}\"", property.replace('"', "\\\"")))
            .collect::<Vec<_>>()
            .join(", ");

        let param_type_list: String = if should_inject_ts_edge_cases(
            func,
            &callable_params,
            &param_types,
            ret_type,
            type_defs,
        ) {
            callable_params
                .iter()
                .map(|p| {
                    format!(
                        "\"{}\"",
                        ts_edge_type_name_for_param(contract, p, type_defs)
                    )
                })
                .collect::<Vec<_>>()
                .join(", ")
        } else {
            String::new()
        };

        let query_string_semantic_check =
            ts_query_string_semantic_check(func, &param_types, ret_type, type_defs);
        let query_string_parser_semantic_check =
            ts_query_string_parser_semantic_check(func, &param_types, ret_type, type_defs);
        let same_value_zero_semantic_check =
            ts_same_value_zero_semantic_check(func, &param_types, ret_type);
        let request_metadata_semantic_check =
            ts_http_request_metadata_semantic_check(func, &param_types);
        let response_helpers_semantic_check =
            ts_http_response_helpers_semantic_check(func, &param_types);
        let static_file_semantic_check = ts_http_static_file_semantic_check(func, &param_types);

        let mut seed_rows = ts_seed_rows(func, seed_inputs);
        if has_declared_property(func, "sorted")
            && param_types.first().is_some_and(|type_name| {
                type_name.ends_with("[]")
                    || type_name.starts_with("Array<")
                    || type_name.starts_with("ReadonlyArray<")
            })
        {
            let mut property_row = generated_parts.clone();
            if let Some(first) = property_row.first_mut() {
                *first = if param_types[0].contains("string") {
                    "[\"b\", \"a\"]".into()
                } else {
                    "[2, 1]".into()
                };
            }
            let property_row = format!(
                "{{ args: [{}], contractValid: false }}",
                property_row.join(", ")
            );
            seed_rows = if seed_rows.is_empty() {
                property_row
            } else {
                format!("{property_row}, {seed_rows}")
            };
        }
        let default_omission_rows = ts_default_omission_rows(&callable_params, &generated_parts);
        let seed_only = has_untyped_params || !params_natively_fuzzable;

        code.push_str(&format!(
            r#"
{{
  _fuzzOne("{name}", {iters}, () => [{gen_list}], (args: unknown[]) => {call_expr}, {typecheck}, [{param_type_list}], [{properties_list}], [{seed_rows}], [{default_omission_rows}], [{declared_properties_list}], {source_line}, {rejection_domains}, {seed_only});
{query_string_semantic_check}
{query_string_parser_semantic_check}
{same_value_zero_semantic_check}
{request_metadata_semantic_check}
{response_helpers_semantic_check}
{static_file_semantic_check}
}}
"#,
            name = func.name,
            iters = campaign_iterations,
            call_expr = ts_call_with_spread(func, "...args"),
            typecheck = ts_type_check_fn(ret_type),
            seed_rows = seed_rows,
            default_omission_rows = default_omission_rows,
            query_string_semantic_check = query_string_semantic_check,
            query_string_parser_semantic_check = query_string_parser_semantic_check,
            same_value_zero_semantic_check = same_value_zero_semantic_check,
            request_metadata_semantic_check = request_metadata_semantic_check,
            response_helpers_semantic_check = response_helpers_semantic_check,
            static_file_semantic_check = static_file_semantic_check,
            declared_properties_list = declared_properties_list,
            source_line = func.line,
            rejection_domains = rejection_domains(func, analysis, &Language::TypeScript),
            seed_only = seed_only,
        ));

        any_synthesized = true;
    }

    if !any_synthesized {
        return FuzzPlan {
            code: String::new(),
            coverage,
        };
    }

    // Factory exercise: for functions that contain nested functions,
    // call the factory and fuzz the returned object's methods
    coverage.extend(factory_callable_coverage(
        analysis,
        &selected_functions,
        type_defs,
    ));
    code.push_str(&synthesize_typescript_factory_exercise(
        analysis,
        &selected_functions,
        type_defs,
    ));

    // Involution roundtrip checks
    code.push_str(&synthesize_typescript_involution_checks(
        analysis, type_defs,
    ));
    code.push_str(TYPESCRIPT_FUZZ_EPILOGUE);
    FuzzPlan { code, coverage }
}

/// For factory functions (functions containing nested function definitions),
/// call the factory with fuzzed args, then exercise any callable properties
/// on the returned object.
fn synthesize_typescript_factory_exercise(
    analysis: &AnalysisResult,
    selected_functions: &[&FunctionInfo],
    type_defs: &TsNamedTypes<'_>,
) -> String {
    let mut code = String::new();
    let campaign_iterations = if selected_only_mode() {
        0
    } else {
        FUZZ_ITERATIONS
    };

    for func in selected_functions {
        if func.returned_callables.is_empty() {
            continue;
        }

        let callable_params: Vec<&ParamInfo> = func
            .params
            .iter()
            .filter(|param| !param.is_variadic())
            .collect();
        if !ts_params_are_fuzzable(func, &callable_params, type_defs) {
            continue;
        }
        let Some(factory_args) = callable_params
            .iter()
            .map(|param| ts_generator(param.type_annotation.as_deref(), type_defs))
            .collect::<Option<Vec<_>>>()
        else {
            continue;
        };
        let factory_arg_slots = (0..factory_args.len())
            .map(|index| format!("_args[{index}]"))
            .collect::<Vec<_>>();
        let factory_arg_refs = factory_arg_slots
            .iter()
            .map(String::as_str)
            .collect::<Vec<_>>();
        let factory_call = ts_call_with_args(func, &factory_arg_refs);

        let known_specs = func
            .returned_callables
            .iter()
            .filter_map(|callable| {
                let declaration = known_factory_callable(analysis, func, callable, type_defs)?;
                let args = declaration
                    .params
                    .iter()
                    .filter(|param| !param.is_variadic())
                    .map(|param| ts_generator(param.type_annotation.as_deref(), type_defs))
                    .collect::<Option<Vec<_>>>()?
                    .join(", ");
                let key = serde_json::to_string(callable).ok()?;
                let surface =
                    serde_json::to_string(&format!("{}().{}", func.name, callable)).ok()?;
                Some(format!(
                    "{key}: {{ surface: {surface}, line: {line}, args: () => [{args}] }}",
                    line = declaration.line,
                ))
            })
            .collect::<Vec<_>>();
        if known_specs.is_empty() {
            continue;
        }
        let known_specs_expr = format!("{{{}}}", known_specs.join(", "));
        let returned_names = func.returned_callables.join(", ");

        code.push_str(&format!(
            r#"
// Stateful factory action-sequence campaign: {name}
{{
  let _factoryPass = 0, _factoryCrash = 0, _factoryUnknown = 0;
  const _factoryInvoke = (_args: unknown[]) => {factory_call};
  const _knownFactoryCallables: Record<string, {{surface: string; line: number; args: () => unknown[]}}> = {known_specs_expr};
  const _actionKeys = Object.keys(_knownFactoryCallables);
  for (let _fi = 0; _fi < {iters}; _fi++) {{
    let _activeFactoryCallable = "unknown";
    let _activeFactorySurface = "{name} (factory)";
    let _activeFactoryLine = {factory_line};
    let _activeFactoryArgs: unknown[] = [];
    const _actionTrace: Array<{{action: string; expression: string | null; callable?: boolean}}> = [];
    let _setupExpression: string | null = null;
    let _factoryPhase = "arguments";
    try {{
      const _setupArgs = [{factory_args}];
      _setupExpression = _factoryArgumentExpression(_setupArgs);
      _factoryPhase = "factory";
      const _factory = await _factoryInvoke(_setupArgs);
      const _actionPlan = [..._actionKeys];
      for (let _step = 0; _step < _fuzzIntRange(2, 5); _step++) {{
        _actionPlan.push(_actionKeys[_fuzzIntRange(0, _actionKeys.length - 1)]);
      }}
      for (const [_index, _action] of _actionPlan.entries()) {{
        const _spec = _knownFactoryCallables[_action];
        _activeFactoryCallable = _action;
        _activeFactorySurface = _spec.surface;
        _activeFactoryLine = _spec.line;
        _factoryPhase = "resolve:" + _index;
        const _entry: {{action: string; expression: string | null; callable?: boolean}} = {{ action: _action, expression: "[]" }};
        _actionTrace.push(_entry);
        const _candidate = _resolveFactoryAction(_factory, _action, _actionKeys.length === 1);
        _entry.callable = typeof _candidate === "function";
        if (typeof _candidate !== "function") continue;
        _factoryPhase = "arguments:" + _index;
        _activeFactoryArgs = _spec.args();
        _entry.expression = _factoryArgumentExpression(_activeFactoryArgs);
        _targetEntered(_activeFactorySurface);
        _factoryPhase = "action:" + _index;
        await (_candidate as Function).apply(_factory, _activeFactoryArgs);
      }}
      _factoryPass++;
    }} catch (_e: unknown) {{
      const _caseSource = _setupExpression === null || _actionTrace.some(entry => entry.expression === null)
        ? null : "{{factory:" + _setupExpression + ",actions:[" + _actionTrace.map(entry =>
          "{{action:" + JSON.stringify(entry.action) + ",args:" + entry.expression + ",callable:" + String(entry.callable) + "}}").join(",") + "]}}";
      const _snippet = _factoryReplaySnippet(_factoryInvoke, _caseSource, _actionKeys.length === 1, _factoryPhase, _e);
      const _originalCase = {{ arguments: [{{ expression: _caseSource ?? "undefined" }}], input_text: _clipText(_shortJson(_actionTrace)) }};
      // Generated action sequences have no lifecycle admission contract.
      _emitFinding(_activeFactorySurface, [], _e, "crash", "runtime_contract", "observed_call", "low", "exception", null, {{factory: {{factory: "{name}", callable: _activeFactoryCallable}}}}, _clipText(_shortJson(_actionTrace)), _activeFactoryLine, _snippet, "unknown", null, "semantic_case", _originalCase);
      _factoryUnknown++;
    }}
  }}
  const _ftotal = _factoryPass + _factoryCrash + _factoryUnknown;
  if (_factoryCrash > 0) {{
    console.log(`FUZZ {name} (factory state machine): ${{_factoryPass}} passed, ${{_factoryCrash}} CRASHED (of ${{_ftotal}}) [actions: {returned_names}]`);
    _fuzzTotalFailures++;
  }} else {{
    console.log(`FUZZ {name} (factory state machine): ${{_factoryPass}} passed, 0 rejected, 0 CRASHED, ${{_factoryUnknown}} unclassified (of ${{_ftotal}}) [actions: {returned_names}]`);
  }}
}}
"#,
            name = func.name,
            factory_line = func.line,
            factory_call = factory_call,
            factory_args = factory_args.join(", "),
            known_specs_expr = known_specs_expr,
            iters = campaign_iterations,
            returned_names = returned_names,
        ));
    }

    code
}

fn ts_query_string_semantic_check(
    func: &FunctionInfo,
    param_types: &[String],
    ret_type: &str,
    type_defs: &TsNamedTypes<'_>,
) -> String {
    if !has_query_nested_brackets_contract(func)
        || param_types.is_empty()
        || !is_ts_mapping_type(&param_types[0], type_defs)
        || ret_type.trim() != "string"
    {
        return String::new();
    }
    let query_args: Vec<&str> = if param_types.len() > 1 {
        vec!["_args[0]", "_args[1]"]
    } else {
        vec!["_args[0]"]
    };
    let call = ts_call_with_args(func, &query_args);
    let args = if param_types.len() > 1 {
        "[_queryInput, \"extended\"]"
    } else {
        "[_queryInput]"
    };
    let query_cases = r#"      ["top-level repeated array", { page: 2, tag: ["pro", "beta"] }, [["page", "2"], ["tag", "pro"], ["tag", "beta"]]],
      ["deep object array", { filter: { city: "Paris", tags: ["pro", "beta"] } }, [["filter[city]", "Paris"], ["filter[tags][]", "pro"], ["filter[tags][]", "beta"]]],
      ["empty string and nullish", { filter: { city: "", zip: null } }, [["filter[city]", ""]]],"#;
    format!(
        r#"  {{
    const _cases: Array<[string, Record<string, unknown>, Array<[string, string]>]> = [
{query_cases}
    ];
    for (const [_label, _queryInput, _expectedPairs] of _cases) {{
      _semanticCase("{name}", (_args: unknown[]) => {call}, {args}, _expectedPairs, "query_pairs", "Query semantics (" + _label + ")");
    }}
  }}
"#,
        name = func.name,
    )
}

fn ts_query_string_parser_semantic_check(
    func: &FunctionInfo,
    param_types: &[String],
    ret_type: &str,
    type_defs: &TsNamedTypes<'_>,
) -> String {
    if !has_query_nested_brackets_contract(func)
        || param_types.is_empty()
        || param_types[0].trim() != "string"
        || !is_ts_query_parser_return_type(ret_type, type_defs)
    {
        return String::new();
    }
    let query_args: Vec<&str> = if param_types.len() > 1 {
        vec!["_args[0]", "_args[1]"]
    } else {
        vec!["_args[0]"]
    };
    let call = ts_call_with_args(func, &query_args);
    let args = if param_types.len() > 1 {
        "[_queryInput, \"extended\"]"
    } else {
        "[_queryInput]"
    };
    format!(
        r#"  {{
    const _cases: Array<[string, string, Record<string, unknown>]> = [
      ["repeated scalar", "tag=pro&tag=beta", {{ tag: ["pro", "beta"] }}],
      ["deep object array", "filter[city]=Paris&filter[tags][]=pro&filter[tags][]=beta", {{ filter: {{ city: "Paris", tags: ["pro", "beta"] }} }}],
    ];
    for (const [_label, _queryInput, _expectedObject] of _cases) {{
      _semanticCase("{name}", (_args: unknown[]) => {call}, {args}, _expectedObject, "identity", "Query parse semantics (" + _label + ")");
    }}
  }}
"#,
        name = func.name,
    )
}

fn ts_same_value_zero_semantic_check(
    func: &FunctionInfo,
    param_types: &[String],
    ret_type: &str,
) -> String {
    if !has_same_value_zero_contract(func) || param_types.len() != 2 || ret_type.trim() != "boolean"
    {
        return String::new();
    }
    let call = ts_call_with_args(func, &["_args[0]", "_args[1]"]);
    format!(
        r#"  {{
    const _cases: Array<[string, unknown, unknown, boolean]> = [
      ["NaN equals NaN", NaN, NaN, true],
      ["zero sign ignored", 0, -0, true],
      ["same scalar", "a", "a", true],
      ["different scalar", "a", "b", false],
    ];
    for (const [_label, _left, _right, _expected] of _cases) {{
      _semanticCase("{name}", (_args: unknown[]) => {call}, [_left, _right], _expected, "bool", "SameValueZero semantics (" + _label + ")");
      _semanticCase("{name}", (_args: unknown[]) => {call}, [_right, _left], _expected, "bool", "SameValueZero symmetry (" + _label + ")");
    }}
  }}
"#,
        name = func.name,
    )
}

fn ts_http_request_metadata_semantic_check(func: &FunctionInfo, param_types: &[String]) -> String {
    if !has_http_request_metadata_contract(func) || param_types.is_empty() {
        return String::new();
    }
    let first = param_types[0].to_lowercase();
    if !first.contains("request") && !first.contains("req") {
        return String::new();
    }
    let request_call = ts_call_with_args(func, &["_args[0]"]);
    format!(
        r#"  {{
    const _requestArgs = () => [{{
      method: "GET",
      url: "/?user[name]=tj&user[roles][0]=admin",
      headers: {{
        Host: "example.test",
        "X-Requested-With": "XMLHttpRequest",
        "X-Forwarded-Proto": "https, http",
      }},
      app: {{ __settings: new globalThis.Map<string, unknown>([["query parser", "extended"], ["trust proxy", true]]) }},
    }}];
    const _cases: Array<[string, unknown, (_request: any) => unknown]> = [
      ["header lookup", "example.test", (_request: any) => _request.get("host")],
      ["header alias and xhr", ["XMLHttpRequest", true], (_request: any) => [_request.header("x-requested-with"), _request.xhr]],
      ["trusted forwarded protocol", ["https", true], (_request: any) => [_request.protocol, _request.secure]],
      ["extended query decoration", {{ user: {{ name: "tj", roles: ["admin"] }} }}, (_request: any) => _request.query],
    ];
    for (const [_label, _expected, _project] of _cases) {{
      _semanticCase("{name}", (_args: unknown[]) => {{ {request_call}; return _args[0]; }},
        _requestArgs, _expected, _project, "HTTP request metadata (" + _label + ")");
    }}
  }}
"#,
        name = func.name,
    )
}

fn ts_http_response_helpers_semantic_check(func: &FunctionInfo, param_types: &[String]) -> String {
    if !has_http_response_helpers_contract(func) || param_types.is_empty() {
        return String::new();
    }
    let first = param_types[0].to_lowercase();
    if !first.contains("response") && !first.contains("res") {
        return String::new();
    }
    let args: Vec<&str> = if param_types.len() > 1 {
        vec!["_args[0]", "_args[1]"]
    } else {
        vec!["_args[0]"]
    };
    let response_call = ts_call_with_args(func, &args);
    let recipe = if param_types.len() > 1 {
        r#"() => [{}, { method: "GET", headers: { referer: "/from" } }]"#
    } else {
        "() => [{}]"
    };
    format!(
        r#"  {{
    const _responseArgs = {recipe};
    const _cases: Array<[string, unknown, (_response: any, _step: (label: string) => void) => unknown]> = [
      ["location encodes spaces", "/a%20path/with%20spaces", (_response: any, _step: (label: string) => void) => {{
        _step("location"); _response.location("/a path/with spaces");
        _step("getHeader"); return _response.getHeader("Location");
      }}],
      ["vary merges case-insensitively", "Accept-Encoding, Accept", (_response: any, _step: (label: string) => void) => {{
        _step("vary:0"); _response.vary("Accept-Encoding");
        _step("vary:1"); _response.vary("accept-encoding, Accept");
        _step("getHeader"); return _response.getHeader("Vary");
      }}],
      ["sendStatus 204 empty body", [204, ""], (_response: any, _step: (label: string) => void) => {{
        _step("sendStatus"); _response.sendStatus(204);
        _step("read_status_body"); return [_response.statusCode, String(_response.__body ?? "")];
      }}],
    ];
    for (const [_label, _expected, _project] of _cases) {{
      _semanticCase("{name}", (_args: unknown[]) => {{ {response_call}; return _args[0]; }},
        _responseArgs, _expected, _project, "HTTP response helpers (" + _label + ")");
    }}
  }}
"#,
        name = func.name,
    )
}

fn ts_http_static_file_semantic_check(func: &FunctionInfo, param_types: &[String]) -> String {
    if !has_http_static_file_middleware_contract(func)
        || param_types.is_empty()
        || param_types[0].trim() != "string"
    {
        return String::new();
    }
    let factory_call = ts_call_with_args(func, &["_args[0]"]);

    format!(
        r#"  {{
    const _staticArgs = () => [process.cwd() + "/static"];
    _semanticCase("{name}", (_args: unknown[]) => {factory_call}, _staticArgs,
      [true, false, "hello world\n"], (_handler: any, _step: (label: string) => void) => {{
      _step("handler_shape");
      if (typeof _handler !== "function") {{
        throw new Error("HTTP static file middleware: factory did not return a handler");
      }}
      let _nextCalled = false;
      const _request: any = {{ method: "GET", url: "/hello.txt" }};
      const _response: any = {{
        statusCode: 200,
        headersSent: false,
        __headers: new globalThis.Map<string, string>(),
        setHeader(name: string, value: string) {{ this.__headers.set(name.toLowerCase(), value); }},
        getHeader(name: string) {{ return this.__headers.get(name.toLowerCase()); }},
        end(body?: unknown) {{ this.headersSent = true; this.__body = body ?? ""; }},
        send(body?: unknown) {{ this.end(body ?? ""); return this; }},
      }};
      _step("handler");
      _handler(_request, _response, () => {{ _nextCalled = true; }});
      _step("body");
      const _body = String(_response.__body ?? "");
      _step("headersSent");
      return [Boolean(_response.headersSent), _nextCalled, _body];
    }}, "HTTP static file middleware (serve known file)");
  }}
"#,
        name = func.name,
        factory_call = factory_call,
    )
}

fn synthesize_typescript_involution_checks(
    analysis: &AnalysisResult,
    type_defs: &TsNamedTypes<'_>,
) -> String {
    let pairs = find_involution_pairs(analysis);
    let involution_iterations = if selected_only_mode() { 0 } else { 30 };
    let mut code = String::new();

    for (enc, dec) in &pairs {
        let param = enc.params.iter().find(|p| !p.is_variadic()).unwrap();
        let Some(gen) = ts_generator(param.type_annotation.as_deref(), type_defs) else {
            continue;
        };
        let pair_label = serde_json::to_string(&format!("{}<->{}", enc.name, dec.name))
            .unwrap_or_else(|_| "\"roundtrip\"".into());
        let corpus_key = serde_json::to_string(&format!("{}:{}", enc.name, enc.line))
            .unwrap_or_else(|_| "\"\"".into());
        let encode_call = ts_call_with_args(enc, &["_args[0]"]);
        let decode_call = ts_call_with_args(dec, &["encoded"]);

        code.push_str(&format!(
            r#"
// Involution roundtrip: {enc_name} <-> {dec_name}
{{
  let _invFail = false;
  const _invInputs: unknown[] = Array.from({{ length: {involution_iterations} }}, () => {gen});
  for (const row of _cjCorpora.get({corpus_key}) ?? []) {{
    if (row.length > 0) _invInputs.push(_cloneSeed(row[0]));
  }}
  for (const input of _invInputs) {{
    if (_semanticCase({pair_label}, (_args: unknown[]) => {encode_call}, [input], input,
        (encoded: unknown, _step: (label: string) => void) => {{ _step("decode"); return {decode_call}; }}, "Roundtrip failed", false, "unknown", {source_line})) {{
      console.log("  ROUNDTRIP FAIL {enc_name} <-> {dec_name}");
      _invFail = true;
      break;
    }}
  }}
  if (!_invFail) console.log("FUZZ {enc_name} <-> {dec_name} roundtrip: passed");
}}
"#,
            enc_name = enc.name,
            dec_name = dec.name,
            involution_iterations = involution_iterations,
            source_line = enc.line,
        ));
    }

    code
}
