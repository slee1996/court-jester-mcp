use crate::types::{FunctionInfo, ParamInfo};

use super::python::{is_python_mapping_type, python_literal_choice_exprs};
use super::ts_types::{
    is_semver_like_version_type, is_string_array_like_type, is_ts_mapping_type,
    looks_like_ts_object_type, split_ts_top_level, strip_balanced_ts_outer_parentheses,
    ts_class_def, ts_resolve_alias_text, ts_type_contains_literal_domain,
    ts_type_contains_unknown_leaf, ts_type_seen, TsNamedTypes,
};
use super::{callable_param_count, extract_generic_arg, split_top_level_args, starts_with_any};

const EDGE_TYPE_RECURSION_LIMIT: usize = 16;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ContractKind {
    StringTransform,
    MappingSerializer,
    Comparator,
}

/// Names that suggest comparator-style ordering (antisymmetric, NOT symmetric).
/// Keep this list narrow: generic words like "order" create false positives for
/// ordinary business functions such as average_order_value(total, count).
pub(super) const ANTISYMMETRIC_NAME_CUES: &[&str] = &["compare", "cmp", "sort", "asc", "desc"];

const SIMPLE_HELPER_NAME_CUES: &[&str] = &[
    "parse",
    "read",
    "decode",
    "normalize",
    "trim",
    "split",
    "token",
    "header",
    "query",
    "param",
    "path",
    "slug",
];

pub(super) fn likely_simple_helper(name: &str) -> bool {
    let lower = name.to_lowercase();
    SIMPLE_HELPER_NAME_CUES
        .iter()
        .any(|cue| lower.contains(cue))
}

pub(super) fn likely_intentionally_nondeterministic(func: &FunctionInfo) -> bool {
    if callable_param_count(func) != 0 {
        return false;
    }

    let lower = func
        .name
        .chars()
        .filter(|ch| *ch != '_' && *ch != '-')
        .collect::<String>()
        .to_lowercase();

    lower == "now"
        || lower.ends_with("now")
        || [
            "random",
            "uuid",
            "guid",
            "nonce",
            "token",
            "timestamp",
            "correlationid",
            "requestid",
            "traceid",
            "spanid",
            "sessionid",
            "messageid",
            "clock",
        ]
        .iter()
        .any(|cue| lower.contains(cue))
}

pub(super) fn supports_implicit_consistency(func: &FunctionInfo) -> bool {
    func.effects.is_empty()
        && func.returned_callables.is_empty()
        && !likely_intentionally_nondeterministic(func)
}

pub(super) fn is_idempotent_candidate_type(type_name: &str) -> bool {
    let trimmed = type_name.trim();
    trimmed == "str"
        || trimmed == "string"
        || trimmed == "bytes"
        || starts_with_any(
            trimmed,
            &["list[", "List[", "set[", "Set[", "tuple[", "Tuple["],
        )
        || trimmed.ends_with("[]")
        || trimmed.starts_with("Array<")
}

pub(super) fn has_declared_property(func: &FunctionInfo, property: &str) -> bool {
    func.declared_properties
        .iter()
        .any(|declared| declared == property)
}

pub(super) fn has_query_nested_brackets_contract(func: &FunctionInfo) -> bool {
    has_declared_property(func, "query_nested_brackets")
}

pub(super) fn has_same_value_zero_contract(func: &FunctionInfo) -> bool {
    has_declared_property(func, "same_value_zero")
}

pub(super) fn has_http_request_metadata_contract(func: &FunctionInfo) -> bool {
    has_declared_property(func, "http_request_metadata")
}

pub(super) fn has_http_response_helpers_contract(func: &FunctionInfo) -> bool {
    has_declared_property(func, "http_response_helpers")
}

pub(super) fn has_http_static_file_middleware_contract(func: &FunctionInfo) -> bool {
    has_declared_property(func, "http_static_file_middleware")
}

pub(super) fn infer_python_contract(
    func: &FunctionInfo,
    params: &[&ParamInfo],
) -> Option<ContractKind> {
    let ret_type = func.return_type.as_deref().unwrap_or("").trim();
    if params.len() == 1 {
        let param_type = params[0].type_annotation.as_deref().unwrap_or("").trim();
        if param_type == "str" && ret_type == "str" {
            return Some(ContractKind::StringTransform);
        }
        if is_python_mapping_type(param_type) && ret_type == "str" {
            return Some(ContractKind::MappingSerializer);
        }
    }
    if params.len() == 2 {
        let left = params[0].type_annotation.as_deref().unwrap_or("").trim();
        let right = params[1].type_annotation.as_deref().unwrap_or("").trim();
        let lower = func.name.to_lowercase();
        if !left.is_empty()
            && left == right
            && matches!(ret_type, "int" | "float")
            && ANTISYMMETRIC_NAME_CUES
                .iter()
                .any(|cue| lower.contains(cue))
        {
            return Some(ContractKind::Comparator);
        }
    }
    None
}

pub(super) fn infer_ts_contract(
    func: &FunctionInfo,
    param_types: &[String],
    ret_type: &str,
    type_defs: &TsNamedTypes<'_>,
) -> Option<ContractKind> {
    if param_types.len() == 1 {
        let param_type = param_types[0].trim();
        let ret_type = ret_type.trim();
        if param_type == "string" && ret_type == "string" {
            return Some(ContractKind::StringTransform);
        }
        if is_ts_mapping_type(param_type, type_defs) && ret_type == "string" {
            return Some(ContractKind::MappingSerializer);
        }
    }
    if param_types.len() == 2 {
        let left = param_types[0].trim();
        let right = param_types[1].trim();
        let lower = func.name.to_lowercase();
        if !left.is_empty()
            && left == right
            && ret_type.trim() == "number"
            && ANTISYMMETRIC_NAME_CUES
                .iter()
                .any(|cue| lower.contains(cue))
        {
            return Some(ContractKind::Comparator);
        }
    }
    None
}

/// Unwrap Python union/optional annotations into their top-level branch strings.
/// Handles PEP 604 (`str | None`, `str|None`), `Optional[T]`, `typing.Optional[T]`,
/// `Union[A, B]`, `typing.Union[A, B]`, and outer parentheses.
pub(super) fn unwrap_python_union_branches(raw: &str) -> Option<Vec<String>> {
    let trimmed = strip_balanced_ts_outer_parentheses(raw.trim());
    if starts_with_any(
        trimmed,
        &[
            "Optional[",
            "typing.Optional[",
            "typing_extensions.Optional[",
        ],
    ) {
        let inner = extract_generic_arg(trimmed);
        if !inner.is_empty() {
            return Some(vec![inner, "None".to_string()]);
        }
    }
    if starts_with_any(
        trimmed,
        &["Union[", "typing.Union[", "typing_extensions.Union["],
    ) {
        let inner = extract_generic_arg(trimmed);
        let branches: Vec<String> = split_top_level_args(&inner, ',')
            .into_iter()
            .map(str::to_string)
            .collect();
        if !branches.is_empty() {
            return Some(branches);
        }
    }
    let pipe_branches = split_top_level_args(trimmed, '|');
    if pipe_branches.len() > 1 {
        return Some(pipe_branches.into_iter().map(str::to_string).collect());
    }
    None
}

fn push_unique_token(tokens: &mut Vec<&'static str>, token: &'static str) {
    if !token.is_empty() && !tokens.contains(&token) {
        tokens.push(token);
    }
}

fn collect_python_edge_tokens(type_ann: &str, tokens: &mut Vec<&'static str>, depth: usize) {
    if depth >= EDGE_TYPE_RECURSION_LIMIT {
        return;
    }
    let t = strip_balanced_ts_outer_parentheses(type_ann.trim());
    if t.is_empty() || python_literal_choice_exprs(t).is_some() {
        return;
    }
    if let Some(branches) = unwrap_python_union_branches(t) {
        // Respect closed literal unions (e.g. Literal['a', 'b'] | None):
        // domain planning already enumerates all closed rows.
        let non_none: Vec<&str> = branches
            .iter()
            .map(String::as_str)
            .filter(|branch| strip_balanced_ts_outer_parentheses(branch.trim()) != "None")
            .collect();
        if !non_none.is_empty()
            && non_none
                .iter()
                .all(|branch| python_literal_choice_exprs(branch).is_some())
        {
            return;
        }
        for branch in branches {
            collect_python_edge_tokens(&branch, tokens, depth + 1);
        }
        return;
    }
    match t {
        "int" => push_unique_token(tokens, "int"),
        "float" => push_unique_token(tokens, "float"),
        "str" => push_unique_token(tokens, "str"),
        "bytes" => push_unique_token(tokens, "bytes"),
        "None" => push_unique_token(tokens, "none"),
        _ if is_python_mapping_type(t) => push_unique_token(tokens, "dict"),
        _ => {}
    }
}

pub(super) fn python_edge_type_name(type_ann: Option<&str>) -> String {
    let Some(raw) = type_ann else {
        return String::new();
    };
    let mut tokens = Vec::new();
    collect_python_edge_tokens(raw, &mut tokens, 0);
    tokens.join("|")
}

fn collect_ts_edge_tokens(
    type_ann: &str,
    type_defs: &TsNamedTypes<'_>,
    stack: &mut Vec<String>,
    tokens: &mut Vec<&'static str>,
    depth: usize,
) {
    if depth >= EDGE_TYPE_RECURSION_LIMIT {
        return;
    }
    let t = strip_balanced_ts_outer_parentheses(type_ann.trim());
    if t.is_empty() {
        return;
    }
    if let Some(resolved) = ts_resolve_alias_text(t, type_defs) {
        if !ts_type_seen(stack, t) {
            stack.push(t.to_string());
            collect_ts_edge_tokens(&resolved, type_defs, stack, tokens, depth + 1);
            stack.pop();
        }
        return;
    }
    if matches!(t, "unknown" | "any") {
        push_unique_token(tokens, "unknown");
        return;
    }
    if (t.ends_with("[]") || t.starts_with("Array<") || t.starts_with("ReadonlyArray<"))
        && ts_type_contains_unknown_leaf(t, type_defs)
    {
        push_unique_token(tokens, "unknown_array");
        return;
    }
    if (looks_like_ts_object_type(t) || ts_class_def(t, type_defs).is_some())
        && ts_type_contains_unknown_leaf(t, type_defs)
    {
        // The typed generator already varies unknown-valued fields while preserving every
        // required sibling. A shape-blind object edge would also replace required literals
        // and can turn an invalid object into a purportedly valid invocation.
        return;
    }
    if ts_type_contains_literal_domain(t, type_defs) {
        return;
    }
    let union_branches = split_ts_top_level(t, '|');
    if union_branches.len() > 1 {
        for branch in union_branches {
            collect_ts_edge_tokens(branch, type_defs, stack, tokens, depth + 1);
        }
        return;
    }
    match t {
        "number" => push_unique_token(tokens, "number"),
        "string" => push_unique_token(tokens, "string"),
        "null" => push_unique_token(tokens, "null"),
        "undefined" => push_unique_token(tokens, "undefined"),
        "string[]" | "Array<string>" => push_unique_token(tokens, "string_array"),
        _ if is_string_array_like_type(t) => push_unique_token(tokens, "string_array"),
        _ if t.ends_with("[]") || t.starts_with("Array<") || t.starts_with("ReadonlyArray<") => {}
        _ if t.starts_with("Record<") => push_unique_token(tokens, "object"),
        _ if looks_like_ts_object_type(t) || ts_class_def(t, type_defs).is_some() => {}
        _ => {}
    }
}

pub(super) fn ts_edge_type_name(type_ann: Option<&str>, type_defs: &TsNamedTypes<'_>) -> String {
    let Some(raw) = type_ann else {
        return String::new();
    };
    let mut tokens = Vec::new();
    collect_ts_edge_tokens(raw, type_defs, &mut Vec::new(), &mut tokens, 0);
    tokens.join("|")
}

pub(super) fn ts_edge_type_name_for_param(
    contract: Option<ContractKind>,
    param: &ParamInfo,
    type_defs: &TsNamedTypes<'_>,
) -> String {
    let type_ann = param.type_annotation.as_deref();
    if contract == Some(ContractKind::Comparator)
        && is_semver_like_version_type(type_ann, type_defs)
    {
        return "semver_version".to_string();
    }
    let mut name = ts_edge_type_name(type_ann, type_defs);
    if param.optional
        && param.default_value.is_none()
        && !type_ann.is_some_and(|ann| ts_type_contains_literal_domain(ann, type_defs))
        && !name.split('|').any(|part| part == "undefined")
    {
        if name.is_empty() {
            name.push_str("undefined");
        } else {
            name.push_str("|undefined");
        }
    }
    name
}
