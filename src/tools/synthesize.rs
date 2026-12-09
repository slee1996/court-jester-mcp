//! Fuzz harness synthesis facade and shared planning helpers.
//!
//! Language-specific campaign synthesis lives in [`python`], [`typescript`],
//! [`ts_types`], [`properties`], and [`native`].

mod native;
mod properties;
mod python;
mod ts_types;
mod typescript;

use std::collections::{HashMap, HashSet};

use crate::tools::domain;
use crate::types::*;

pub use native::{synthesize_native_fuzz, NativeFuzzPlan};

/// Number of random inputs to generate per function.
const FUZZ_ITERATIONS: usize = 30;
const TS_TYPE_RECURSION_LIMIT: usize = 16;

const INVOLUTION_PAIRS: &[(&str, &str)] = &[
    ("encode", "decode"),
    ("encrypt", "decrypt"),
    ("serialize", "deserialize"),
    ("pack", "unpack"),
    ("compress", "decompress"),
    ("marshal", "unmarshal"),
];

pub fn bind_argument_slots(
    signature: &[ParameterDomain],
    slots: PlannedArgumentSlots,
) -> Result<PlannedArguments, BindingError> {
    domain::bind_argument_slots(signature, slots)
}

/// Generate a property-based fuzz harness that tests each function with
/// random and edge-case inputs and checks:
/// 1. No crashes on any valid input
/// 2. Return type matches annotation (where checkable)
/// 3. Declared `court-jester-properties` contracts
/// 4. Consistency for statically effect-free callables (same input -> same output)
pub fn synthesize_calls(analysis: &AnalysisResult, language: &Language) -> String {
    synthesize_plan(analysis, language).code
}

pub fn synthesize_plan(analysis: &AnalysisResult, language: &Language) -> FuzzPlan {
    synthesize_plan_for(
        &analysis.functions,
        &analysis.classes,
        &analysis.aliases,
        language,
    )
}

pub fn synthesize_calls_for(
    functions: &[FunctionInfo],
    classes: &[ClassInfo],
    aliases: &[TypeAliasInfo],
    language: &Language,
) -> String {
    synthesize_plan_for(functions, classes, aliases, language).code
}

#[derive(Clone)]
struct PlannedSeedInput {
    arguments: PlannedArguments,
    contract_valid: bool,
    supports_type_fallback: bool,
}

type PlannedSeedInputs = HashMap<String, Vec<PlannedSeedInput>>;

pub fn synthesize_plan_for(
    functions: &[FunctionInfo],
    classes: &[ClassInfo],
    aliases: &[TypeAliasInfo],
    language: &Language,
) -> FuzzPlan {
    let plan =
        domain::build_verification_plan(functions, classes, aliases, language, &[], &[], &[]);
    synthesize_plan_for_verification(functions, classes, aliases, language, &plan)
}

/// Render one repository-derived verification plan.
pub fn synthesize_plan_for_verification(
    functions: &[FunctionInfo],
    classes: &[ClassInfo],
    aliases: &[TypeAliasInfo],
    language: &Language,
    plan: &VerificationPlan,
) -> FuzzPlan {
    // Invocation selection must not erase declaration context. Nested functions
    // are not direct execution units, but their signatures belong to the factory
    // that returns them. The renderers exclude nested declarations from direct
    // calls and resolve them within their owning factory's source range.
    let synthesis_functions = functions
        .iter()
        .filter(|function| {
            function.is_nested
                || (function.is_method
                    && function.is_exported
                    && function.name.contains('.')
                    && function.invocation_target.is_none())
                || plan.surfaces.iter().any(|surface| {
                    surface.invocable
                        && surface.symbol == function.name
                        && surface.line == function.line
                })
        })
        .cloned()
        .collect::<Vec<_>>();
    let mut seed_inputs: PlannedSeedInputs = HashMap::new();
    let mut safe_dependency_surfaces = HashSet::new();
    for input in &plan.inputs {
        if input.classification == InputClassification::Invalid {
            continue;
        }
        if input
            .sources
            .iter()
            .any(|source| source.kind == DomainSourceKind::SafeDependencySubstitute)
        {
            safe_dependency_surfaces.insert(input.surface_id.clone());
        }
        let domains = plan
            .parameter_domains
            .iter()
            .filter(|domain| domain.surface_id == input.surface_id)
            .collect::<Vec<_>>();
        if matches!(language, Language::Python)
            && domain::classify_input(
                &input.arguments,
                &domains
                    .iter()
                    .map(|domain| (*domain).clone())
                    .collect::<Vec<_>>(),
            ) == InputClassification::Invalid
        {
            continue;
        }
        let closed_domain = !domains.is_empty() && domains.iter().all(|domain| domain.closed);
        // Predicate-derived examples explore branches, including rejection
        // branches. Their provenance is not an input-admission contract.
        let contract_valid = input.classification == InputClassification::Valid && closed_domain;
        seed_inputs
            .entry(
                input
                    .surface_id
                    .split(':')
                    .next()
                    .unwrap_or(&input.surface_id)
                    .to_string(),
            )
            .or_default()
            .push(PlannedSeedInput {
                arguments: input.arguments.clone(),
                contract_valid,
                supports_type_fallback: input.sources.iter().any(|source| {
                    matches!(
                        source.kind,
                        DomainSourceKind::ObservedCall
                            | DomainSourceKind::JsonFixture
                            | DomainSourceKind::ValidationGuard
                            | DomainSourceKind::SafeDependencySubstitute
                            | DomainSourceKind::CoverageCorpus
                            | DomainSourceKind::TypescriptEnum
                            | DomainSourceKind::TypescriptConstTuple
                    )
                }),
            });
    }
    let safe_dependency_surfaces = safe_dependency_surfaces.into_iter().collect::<Vec<_>>();
    synthesize_plan_legacy(
        &synthesis_functions,
        classes,
        aliases,
        language,
        &seed_inputs,
        &safe_dependency_surfaces,
    )
}

/// Compatibility constructor for callers that already extracted literal
/// seeds. It still builds the shared plan before rendering.
pub fn synthesize_plan_for_with_seeds(
    functions: &[FunctionInfo],
    classes: &[ClassInfo],
    aliases: &[TypeAliasInfo],
    language: &Language,
    seed_inputs: &HashMap<String, Vec<Vec<String>>>,
) -> FuzzPlan {
    let mut plan =
        domain::build_verification_plan(functions, classes, aliases, language, &[], &[], &[]);
    plan.inputs.clear();
    for (name, rows) in seed_inputs {
        if let Some(surface) = plan.surfaces.iter().find(|surface| surface.symbol == *name) {
            for row in rows {
                plan.inputs.push(PlannedInput {
                    surface_id: surface.id.clone(),
                    arguments: PlannedArguments {
                        positional: row
                            .iter()
                            .map(|expression| DomainLiteral {
                                expression: expression.clone(),
                                json_value: None,
                            })
                            .collect(),
                        named: std::collections::BTreeMap::new(),
                    },
                    classification: InputClassification::Valid,
                    sources: vec![],
                });
            }
        }
    }
    synthesize_plan_for_verification(functions, classes, aliases, language, &plan)
}

fn synthesize_plan_legacy(
    functions: &[FunctionInfo],
    classes: &[ClassInfo],
    aliases: &[TypeAliasInfo],
    language: &Language,
    seed_inputs: &PlannedSeedInputs,
    safe_dependency_surfaces: &[String],
) -> FuzzPlan {
    let class_defs: HashMap<&str, &ClassInfo> =
        classes.iter().map(|c| (c.name.as_str(), c)).collect();
    let pseudo_analysis = AnalysisResult {
        functions: functions.to_vec(),
        classes: classes.to_vec(),
        aliases: aliases.to_vec(),
        imports: vec![],
        module_bindings: vec![],
        complexity: 1,
        cognitive_complexity: 0,
        max_nesting_depth: 0,
        complexity_breakdown: std::collections::BTreeMap::new(),
        parse_error: false,
        source_mode: SourceMode::for_language(language),
        parse_diagnostics: vec![],
    };
    match language {
        Language::Python => python::synthesize_python(
            &pseudo_analysis,
            &class_defs,
            seed_inputs,
            safe_dependency_surfaces,
        ),
        Language::TypeScript => typescript::synthesize_typescript(
            &pseudo_analysis,
            &ts_types::build_ts_named_types(classes, aliases),
            seed_inputs,
            safe_dependency_surfaces,
        ),
    }
}

fn finite_declared_literals(
    domain: &DomainNode,
    language: &Language,
) -> Option<Vec<DomainLiteral>> {
    match domain {
        DomainNode::Literal(values) if !values.is_empty() => Some(values.clone()),
        DomainNode::Boolean => Some(
            [false, true]
                .into_iter()
                .map(|value| {
                    crate::tools::domain::literal_from_json_value(
                        serde_json::json!(value),
                        language,
                    )
                })
                .collect(),
        ),
        DomainNode::Nullable(inner) => {
            let mut values = finite_declared_literals(inner, language)?;
            values.push(crate::tools::domain::literal_from_json_value(
                serde_json::Value::Null,
                language,
            ));
            Some(values)
        }
        DomainNode::Union(items) => Some(
            items
                .iter()
                .map(|item| finite_declared_literals(item, language))
                .collect::<Option<Vec<_>>>()?
                .into_iter()
                .flatten()
                .collect(),
        ),
        _ => None,
    }
}

fn is_synth_top_level_candidate(func: &FunctionInfo) -> bool {
    !func.name.starts_with('_')
        && !func.is_nested
        && (!func.is_method || func.invocation_target.is_some())
}

fn has_exported_surface(functions: &[FunctionInfo]) -> bool {
    functions
        .iter()
        .any(|func| is_synth_top_level_candidate(func) && func.is_exported)
}

fn callable_param_count(func: &FunctionInfo) -> usize {
    func.params
        .iter()
        .filter(|param| !param.is_variadic())
        .count()
}

fn synth_candidate_functions(functions: &[FunctionInfo]) -> Vec<&FunctionInfo> {
    functions
        .iter()
        .filter(|func| is_synth_top_level_candidate(func))
        .collect()
}

fn is_api_surface(func: &FunctionInfo) -> bool {
    !func.is_nested && func.is_exported && (!func.is_method || func.invocation_target.is_some())
}

fn coverage_entry(
    func: &FunctionInfo,
    status: FuzzFunctionStatus,
    reason: Option<String>,
) -> FuzzFunctionCoverage {
    FuzzFunctionCoverage {
        function: func.name.clone(),
        line: func.line,
        end_line: func.end_line,
        status,
        required: func.is_exported,
        invocation_path: InvocationPath::Direct,
        is_exported: func.is_exported,
        reason,
    }
}

fn factory_callable_declaration<'a>(
    analysis: &'a AnalysisResult,
    factory: &FunctionInfo,
    callable: &str,
) -> Option<&'a FunctionInfo> {
    analysis
        .functions
        .iter()
        .filter(|candidate| {
            candidate.is_nested
                && candidate.name == callable
                && candidate.line >= factory.line
                && candidate.end_line <= factory.end_line
        })
        .max_by_key(|candidate| candidate.line)
}

fn rejection_domains(
    func: &FunctionInfo,
    analysis: &AnalysisResult,
    language: &Language,
) -> String {
    let domains = func
        .params
        .iter()
        .filter(|param| !param.is_variadic())
        .enumerate()
        .filter_map(|(index, param)| {
            let annotation = param
                .type_annotation
                .as_deref()
                .map(|value| func.resolved_type_annotation(value));
            let domain = domain::domain_for_annotation(
                annotation.as_deref(),
                &analysis.aliases,
                &analysis.classes,
                language,
            );
            let mut values = finite_declared_literals(&domain, language)?;
            if matches!(language, Language::TypeScript) && param.optional {
                values.push(DomainLiteral {
                    expression: "undefined".into(),
                    json_value: None,
                });
            }
            let values = values
                .iter()
                .map(|value| value.expression.as_str())
                .collect::<Vec<_>>()
                .join(", ");
            Some(match language {
                Language::Python => format!("({index}, [{values}])"),
                Language::TypeScript => format!("[{index}, [{values}]]"),
            })
        })
        .collect::<Vec<_>>()
        .join(", ");
    format!("[{domains}]")
}

fn has_nested_children(func: &FunctionInfo, all_functions: &[FunctionInfo]) -> bool {
    all_functions.iter().any(|candidate| {
        candidate.is_nested && candidate.line >= func.line && candidate.end_line <= func.end_line
    })
}

fn unsafe_dependency_reason(
    params: &[&ParamInfo],
    language: &Language,
    classes: &[ClassInfo],
    aliases: &[TypeAliasInfo],
) -> Option<String> {
    params.iter().find_map(|param| {
        if !param.optional && param.default_value.is_none() {
            return None;
        }
        if !domain::is_dependency_shaped(param, classes, aliases) {
            return None;
        }
        let reason = domain::safe_dependency_substitute(param, language, classes, aliases).err()?;
        Some(unsafe_default_dependency_reason(&param.name, reason))
    })
}

fn selected_only_mode() -> bool {
    std::env::var("COURT_JESTER_LLM_PLATEAU_SELECTED_ONLY")
        .ok()
        .is_some_and(|value| {
            matches!(
                value.trim().to_ascii_lowercase().as_str(),
                "1" | "true" | "yes"
            )
        })
}

fn find_involution_pairs(analysis: &AnalysisResult) -> Vec<(&FunctionInfo, &FunctionInfo)> {
    let candidates = synth_candidate_functions(&analysis.functions);
    let func_map: HashMap<String, &FunctionInfo> = analysis
        .functions
        .iter()
        .map(|f| (f.name.to_lowercase(), f))
        .collect();

    let mut result = vec![];
    let mut seen: Vec<String> = vec![];

    for func in candidates {
        let params: Vec<_> = func.params.iter().filter(|p| !p.is_variadic()).collect();
        if params.len() != 1 {
            continue;
        }

        let lower = func.name.to_lowercase();

        for (enc, dec) in INVOLUTION_PAIRS {
            if !lower.contains(enc) {
                continue;
            }
            let partner_lower = lower.replace(enc, dec);
            if let Some(partner) = func_map.get(&partner_lower) {
                let partner_params: Vec<_> =
                    partner.params.iter().filter(|p| !p.is_variadic()).collect();
                if partner_params.len() != 1 {
                    continue;
                }

                let key = if func.name < partner.name {
                    format!("{}+{}", func.name, partner.name)
                } else {
                    format!("{}+{}", partner.name, func.name)
                };
                if seen.contains(&key) {
                    continue;
                }
                seen.push(key);

                result.push((func, *partner));
            }
        }
    }

    result
}

// ── Shared syntax helpers ────────────────────────────────────────────────────

fn starts_with_any(s: &str, prefixes: &[&str]) -> bool {
    prefixes.iter().any(|p| s.starts_with(p))
}

fn literal_choice_expr(choices: &[String], picker: &str) -> String {
    if choices.is_empty() {
        return "undefined".into();
    }
    if choices.len() == 1 {
        return choices[0].clone();
    }
    format!(
        "[{}][{}(0, {})]",
        choices.join(", "),
        picker,
        choices.len() - 1
    )
}

fn strip_quoted_literal(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    let mut chars = trimmed.chars();
    let quote = chars.next()?;
    if quote != '"' && quote != '\'' {
        return None;
    }
    if !trimmed.ends_with(quote) || trimmed.len() < 2 {
        return None;
    }
    let inner = &trimmed[quote.len_utf8()..trimmed.len() - quote.len_utf8()];
    serde_json::to_string(inner).ok()
}

fn split_top_level_args(text: &str, separator: char) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut depth = 0i32;
    let mut start = 0usize;
    let mut quote: Option<char> = None;
    let mut escaped = false;

    for (idx, ch) in text.char_indices() {
        if let Some(active_quote) = quote {
            if escaped {
                escaped = false;
                continue;
            }
            if ch == '\\' {
                escaped = true;
                continue;
            }
            if ch == active_quote {
                quote = None;
            }
            continue;
        }

        match ch {
            '"' | '\'' => quote = Some(ch),
            '{' | '[' | '<' | '(' => depth += 1,
            '}' | ']' | '>' | ')' => depth -= 1,
            _ if ch == separator && depth == 0 => {
                let part = text[start..idx].trim();
                if !part.is_empty() {
                    parts.push(part);
                }
                start = idx + ch.len_utf8();
            }
            _ => {}
        }
    }

    let tail = text[start..].trim();
    if !tail.is_empty() {
        parts.push(tail);
    }
    parts
}

fn numeric_literal_expr(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed
            .chars()
            .any(|ch| !(ch.is_ascii_digit() || matches!(ch, '-' | '+' | '.' | '_')))
    {
        return None;
    }
    let normalized = trimmed.replace('_', "");
    normalized.parse::<f64>().ok()?;
    Some(normalized)
}

fn extract_generic_arg(t: &str) -> String {
    let start = match t.find('[').or_else(|| t.find('<')) {
        Some(i) => i,
        None => return t.to_string(),
    };
    let open = t.as_bytes()[start];
    let close: u8 = if open == b'[' { b']' } else { b'>' };
    if let Some(end) = t.rfind(close as char) {
        t[start + 1..end].trim().to_string()
    } else {
        t.to_string()
    }
}

fn extract_two_generic_args(t: &str) -> (String, String) {
    let inner = extract_generic_arg(t);
    let mut depth = 0i32;
    for (i, c) in inner.char_indices() {
        match c {
            '[' | '<' | '(' => depth += 1,
            ']' | '>' | ')' => depth -= 1,
            ',' if depth == 0 => {
                return (
                    inner[..i].trim().to_string(),
                    inner[i + 1..].trim().to_string(),
                );
            }
            _ => {}
        }
    }
    (inner, String::new())
}
