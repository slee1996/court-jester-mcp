use std::collections::HashMap;

use crate::types::{ClassInfo, FieldInfo, FunctionInfo, ParamInfo, TypeAliasInfo};

use super::properties::{has_query_nested_brackets_contract, ContractKind};
use super::{
    extract_generic_arg, extract_two_generic_args, numeric_literal_expr, strip_quoted_literal,
    TS_TYPE_RECURSION_LIMIT,
};

#[derive(Clone, Copy, Debug)]
pub(super) enum TsNamedTypeRef<'a> {
    Class(&'a ClassInfo),
    Alias(&'a TypeAliasInfo),
}

pub(super) type TsNamedTypes<'a> = HashMap<&'a str, TsNamedTypeRef<'a>>;

pub(super) fn build_ts_named_types<'a>(
    classes: &'a [ClassInfo],
    aliases: &'a [TypeAliasInfo],
) -> TsNamedTypes<'a> {
    let mut defs = HashMap::new();
    for class in classes {
        defs.insert(class.name.as_str(), TsNamedTypeRef::Class(class));
    }
    for alias in aliases {
        defs.entry(alias.name.as_str())
            .or_insert(TsNamedTypeRef::Alias(alias));
    }
    defs
}

pub(super) fn ts_class_def<'a>(name: &str, defs: &'a TsNamedTypes<'a>) -> Option<&'a ClassInfo> {
    match defs.get(name.trim()) {
        Some(TsNamedTypeRef::Class(class)) => Some(*class),
        _ => None,
    }
}

pub(super) fn ts_resolve_alias_text(type_name: &str, defs: &TsNamedTypes<'_>) -> Option<String> {
    fn inner(type_name: &str, defs: &TsNamedTypes<'_>, stack: &mut Vec<String>) -> Option<String> {
        let trimmed = type_name.trim();
        let named = match defs.get(trimmed) {
            Some(TsNamedTypeRef::Alias(alias)) => alias,
            _ => return None,
        };
        if stack.iter().any(|item| item == trimmed) {
            return None;
        }
        stack.push(trimmed.to_string());
        let resolved = inner(&named.type_annotation, defs, stack)
            .unwrap_or_else(|| named.type_annotation.clone());
        stack.pop();
        Some(resolved)
    }

    inner(type_name, defs, &mut vec![])
}

pub(super) fn ts_effective_type(type_name: &str, defs: &TsNamedTypes<'_>) -> String {
    ts_resolve_alias_text(type_name, defs).unwrap_or_else(|| type_name.trim().to_string())
}

pub(super) fn ts_type_seen(stack: &[String], type_name: &str) -> bool {
    stack.iter().any(|item| item == type_name)
}

pub(super) fn strip_balanced_ts_outer_parentheses(mut text: &str) -> &str {
    loop {
        let bytes = text.as_bytes();
        if bytes.len() < 2 || bytes[0] != b'(' || bytes[bytes.len() - 1] != b')' {
            return text;
        }
        let mut depth = 0i32;
        let mut quote = None;
        let mut escaped = false;
        let mut encloses = true;
        for (index, character) in text.char_indices() {
            if let Some(active_quote) = quote {
                if escaped {
                    escaped = false;
                } else if character == '\\' {
                    escaped = true;
                } else if character == active_quote {
                    quote = None;
                }
                continue;
            }
            if matches!(character, '\'' | '"' | '`') {
                quote = Some(character);
                continue;
            }
            match character {
                '(' => depth += 1,
                ')' => {
                    depth -= 1;
                    if depth == 0 && index + character.len_utf8() < text.len() {
                        encloses = false;
                        break;
                    }
                    if depth < 0 {
                        encloses = false;
                        break;
                    }
                }
                _ => {}
            }
        }
        if !encloses || depth != 0 || quote.is_some() {
            return text;
        }
        text = text[1..text.len() - 1].trim();
    }
}

pub(super) fn split_ts_top_level(text: &str, separator: char) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut depth = 0i32;
    let mut start = 0usize;

    for (idx, ch) in text.char_indices() {
        match ch {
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

pub(super) fn ts_top_level_arrow_return(type_ann: &str) -> Option<&str> {
    let mut depth = 0i32;
    let mut quote = None;
    let mut escaped = false;
    for (index, ch) in type_ann.char_indices() {
        if let Some(active_quote) = quote {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == active_quote {
                quote = None;
            }
            continue;
        }
        if matches!(ch, '\'' | '"' | '`') {
            quote = Some(ch);
            continue;
        }
        if ch == '=' && depth == 0 && type_ann.as_bytes().get(index + 1).copied() == Some(b'>') {
            return Some(type_ann[index + 2..].trim());
        }
        match ch {
            '{' | '[' | '<' | '(' => depth += 1,
            '}' | ']' | ')' => depth -= 1,
            '>' if type_ann.as_bytes().get(index.wrapping_sub(1)).copied() != Some(b'=') => {
                depth -= 1;
            }
            _ => {}
        }
    }
    None
}

pub(super) fn ts_literal_expr(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if let Some(quoted) = strip_quoted_literal(trimmed) {
        return Some(quoted);
    }
    match trimmed {
        "true" | "false" | "null" | "undefined" => Some(trimmed.to_string()),
        _ => numeric_literal_expr(trimmed),
    }
}

pub(super) fn is_ts_mapping_type(type_name: &str, type_defs: &TsNamedTypes<'_>) -> bool {
    let effective = ts_effective_type(type_name, type_defs);
    let trimmed = effective.trim();
    trimmed.starts_with("Record<") || looks_like_ts_object_type(trimmed)
}

pub(super) fn is_ts_query_parser_return_type(
    type_name: &str,
    type_defs: &TsNamedTypes<'_>,
) -> bool {
    let effective = ts_effective_type(type_name, type_defs);
    let trimmed = effective.trim();
    matches!(trimmed, "unknown" | "any" | "object")
        || trimmed.starts_with("Record<")
        || looks_like_ts_object_type(trimmed)
}

pub(super) fn looks_like_ts_object_type(type_ann: &str) -> bool {
    let trimmed = type_ann.trim();
    trimmed.starts_with('{') && trimmed.ends_with('}')
}

pub(super) fn ts_type_is_simple_helper_input(
    type_ann: Option<&str>,
    type_defs: &TsNamedTypes<'_>,
) -> bool {
    let t = match type_ann {
        Some(t) => ts_effective_type(t.trim(), type_defs),
        None => return true,
    };
    let trimmed = t.trim();

    let union_branches = split_ts_top_level(trimmed, '|');
    if union_branches.len() > 1 {
        return union_branches
            .iter()
            .map(|branch| branch.trim())
            .filter(|branch| !matches!(*branch, "null" | "undefined"))
            .all(|branch| ts_type_is_simple_helper_input(Some(branch), type_defs));
    }

    match trimmed {
        "number" | "string" | "boolean" | "URL" | "URLSearchParams" | "Headers" | "Request"
        | "Response" => true,
        _ if trimmed.ends_with("[]") => {
            let inner = trimmed.trim_end_matches("[]").trim();
            matches!(inner, "string" | "number" | "boolean")
        }
        _ if trimmed.starts_with("Array<") => {
            let inner = extract_generic_arg(trimmed);
            matches!(inner.trim(), "string" | "number" | "boolean")
        }
        _ if trimmed.starts_with("ReadonlyArray<") => {
            let inner = extract_generic_arg(trimmed);
            matches!(inner.trim(), "string" | "number" | "boolean")
        }
        _ if trimmed.starts_with("Set<") || trimmed.starts_with("ReadonlySet<") => {
            let inner = extract_generic_arg(trimmed);
            matches!(inner.trim(), "string" | "number" | "boolean")
        }
        _ if trimmed.starts_with("Map<") || trimmed.starts_with("ReadonlyMap<") => {
            let (key, value) = extract_two_generic_args(trimmed);
            matches!(key.trim(), "string" | "number" | "boolean")
                && matches!(value.trim(), "string" | "number" | "boolean")
        }
        _ if trimmed.starts_with("Record<") => true,
        _ if looks_like_ts_object_type(trimmed) => true,
        _ if ts_class_def(trimmed, type_defs).is_some() => true,
        _ => false,
    }
}

pub(super) fn ts_params_are_fuzzable(
    func: &FunctionInfo,
    params: &[&ParamInfo],
    type_defs: &TsNamedTypes<'_>,
) -> bool {
    if params.iter().all(|param| {
        let resolved = param
            .type_annotation
            .as_deref()
            .map(|annotation| func.resolved_type_annotation(annotation));
        ts_type_is_fuzzable(resolved.as_deref(), type_defs)
    }) {
        return true;
    }

    ts_query_parser_params_are_fuzzable(func, params, type_defs)
}

fn ts_query_parser_params_are_fuzzable(
    func: &FunctionInfo,
    params: &[&ParamInfo],
    type_defs: &TsNamedTypes<'_>,
) -> bool {
    if params.is_empty()
        || !has_query_nested_brackets_contract(func)
        || !is_ts_query_parser_return_type(func.return_type.as_deref().unwrap_or(""), type_defs)
    {
        return false;
    }
    let first = params[0].type_annotation.as_deref().unwrap_or("").trim();
    first == "string"
        && params[1..].iter().all(|param| {
            ts_type_is_fuzzable(param.type_annotation.as_deref(), type_defs)
                || is_ts_parser_setting_type(param.type_annotation.as_deref())
        })
}

fn is_ts_parser_setting_type(type_ann: Option<&str>) -> bool {
    let Some(type_ann) = type_ann else {
        return false;
    };
    let lower = type_ann.trim().to_lowercase();
    lower.contains("setting")
        || lower.contains("mode")
        || lower.contains("option")
        || lower.contains("boolean")
}

pub(super) fn ts_type_is_fuzzable(type_ann: Option<&str>, type_defs: &TsNamedTypes<'_>) -> bool {
    ts_type_is_fuzzable_with_stack(type_ann, type_defs, &mut Vec::new(), 0)
}

fn ts_type_is_fuzzable_with_stack(
    type_ann: Option<&str>,
    type_defs: &TsNamedTypes<'_>,
    stack: &mut Vec<String>,
    depth: usize,
) -> bool {
    let t = match type_ann {
        Some(t) => strip_balanced_ts_outer_parentheses(t.trim()),
        None => return true,
    };
    if depth >= TS_TYPE_RECURSION_LIMIT {
        return false;
    }
    if let Some(TsNamedTypeRef::Alias(alias)) = type_defs.get(t) {
        if ts_type_seen(stack, t) {
            return false;
        }
        stack.push(t.to_string());
        let fuzzable = ts_type_is_fuzzable_with_stack(
            Some(alias.type_annotation.as_str()),
            type_defs,
            stack,
            depth + 1,
        );
        stack.pop();
        return fuzzable;
    }
    if let Some(return_type) = ts_top_level_arrow_return(t) {
        return return_type == "void"
            || ts_type_is_fuzzable_with_stack(Some(return_type), type_defs, stack, depth + 1);
    }

    match t {
        "number" | "string" | "boolean" | "object" | "any" | "unknown" | "null" | "undefined"
        | "Date" | "RegExp" | "Map" | "Set" | "Error" | "Buffer" | "Uint8Array" | "ArrayBuffer"
        | "URL" | "URLSearchParams" | "Request" | "Response" | "Headers" | "FormData"
        | "AbortController" | "Promise" => true,
        _ if t == "typeof fetch" || t.starts_with("keyof ") => true,
        "never[]" => true,
        _ if t.ends_with("[]") => {
            let inner = &t[..t.len() - 2];
            ts_type_is_fuzzable_with_stack(Some(inner), type_defs, stack, depth + 1)
        }
        _ if t.starts_with("Array<") => {
            let inner = extract_generic_arg(t);
            ts_type_is_fuzzable_with_stack(Some(&inner), type_defs, stack, depth + 1)
        }
        _ if t.starts_with("ReadonlyArray<") => {
            let inner = extract_generic_arg(t);
            ts_type_is_fuzzable_with_stack(Some(&inner), type_defs, stack, depth + 1)
        }
        _ if t.starts_with("Set<") || t.starts_with("ReadonlySet<") => {
            let inner = extract_generic_arg(t);
            ts_type_is_fuzzable_with_stack(Some(&inner), type_defs, stack, depth + 1)
        }
        _ if t.starts_with("Map<") || t.starts_with("ReadonlyMap<") => {
            let (key, value) = extract_two_generic_args(t);
            ts_type_is_fuzzable_with_stack(Some(&key), type_defs, stack, depth + 1)
                && ts_type_is_fuzzable_with_stack(Some(&value), type_defs, stack, depth + 1)
        }
        _ if t.starts_with("Record<") => {
            let (k, v) = extract_two_generic_args(t);
            ts_type_is_fuzzable_with_stack(Some(&k), type_defs, stack, depth + 1)
                && ts_type_is_fuzzable_with_stack(Some(&v), type_defs, stack, depth + 1)
        }
        _ if looks_like_ts_object_type(t) => {
            extract_ts_object_type_fields_from_text(t)
                .iter()
                .all(|field| {
                    ts_type_is_fuzzable_with_stack(
                        field.type_annotation.as_deref(),
                        type_defs,
                        stack,
                        depth + 1,
                    )
                })
        }
        _ => {
            let union_branches = split_ts_top_level(t, '|');
            if union_branches.len() > 1 {
                union_branches.iter().all(|branch| {
                    matches!(branch.trim(), "null" | "undefined")
                        || ts_type_is_fuzzable_with_stack(
                            Some(branch.trim()),
                            type_defs,
                            stack,
                            depth + 1,
                        )
                })
            } else if t.contains(" & ") {
                split_ts_top_level(t, '&').iter().all(|branch| {
                    ts_type_is_fuzzable_with_stack(Some(branch.trim()), type_defs, stack, depth + 1)
                })
            } else if t.contains("=>") {
                true
            } else if t.starts_with("Promise<") {
                let inner = extract_generic_arg(t);
                ts_type_is_fuzzable_with_stack(Some(&inner), type_defs, stack, depth + 1)
            } else if let Some(class) = ts_class_def(t, type_defs) {
                if ts_type_seen(stack, t) {
                    return false;
                }
                stack.push(t.to_string());
                let fuzzable = class.fields.iter().all(|field| {
                    ts_type_is_fuzzable_with_stack(
                        field.type_annotation.as_deref(),
                        type_defs,
                        stack,
                        depth + 1,
                    )
                });
                stack.pop();
                fuzzable
            } else {
                ts_literal_expr(t).is_some()
            }
        }
    }
}

pub(super) fn ts_generator(type_ann: Option<&str>, type_defs: &TsNamedTypes<'_>) -> Option<String> {
    if !ts_type_is_fuzzable(type_ann, type_defs) {
        return None;
    }
    Some(ts_generator_with_stack(
        type_ann,
        type_defs,
        &mut Vec::new(),
        0,
    ))
}

fn ts_generator_with_stack(
    type_ann: Option<&str>,
    type_defs: &TsNamedTypes<'_>,
    stack: &mut Vec<String>,
    depth: usize,
) -> String {
    let t = match type_ann {
        Some(t) => strip_balanced_ts_outer_parentheses(t.trim()),
        // No type annotation: generate a mix of types instead of just undefined
        None => return "_fuzzAny()".to_string(),
    };
    if depth >= TS_TYPE_RECURSION_LIMIT {
        return "({})".into();
    }
    if let Some(TsNamedTypeRef::Alias(alias)) = type_defs.get(t) {
        if ts_type_seen(stack, t) {
            return "({})".into();
        }
        stack.push(t.to_string());
        let generated = ts_generator_with_stack(
            Some(alias.type_annotation.as_str()),
            type_defs,
            stack,
            depth + 1,
        );
        stack.pop();
        return generated;
    }
    if let Some(return_type) = ts_top_level_arrow_return(t) {
        let generated = ts_generator_with_stack(Some(return_type), type_defs, stack, depth + 1);
        return format!(
            "(() => {{ const _callbackValue = {generated}; return () => _callbackValue; }})()"
        );
    }
    match t {
        "number" => "_fuzzNum()".into(),
        "string" => "_fuzzStr()".into(),
        "boolean" => "_fuzzBool()".into(),
        "any" | "unknown" => "_fuzzAny()".into(),
        "typeof fetch" => {
            "(async () => ({ ok: false, status: 503, text: async () => \"\", json: async () => ({}) }))"
                .into()
        }
        _ if t.starts_with("keyof ") => "_fuzzAny()".into(),
        "object" => "_fuzzObject()".into(),
        _ if t.ends_with("[]") => {
            let inner = t[..t.len() - 2].trim();
            if inner == "never" {
                "[]".into()
            } else {
                let gen = ts_generator_with_stack(Some(inner), type_defs, stack, depth + 1);
                format!("Array.from({{length: _fuzzIntRange(0,5)}}, () => {gen})")
            }
        }
        _ if t.starts_with("Array<") => {
            let inner = extract_generic_arg(t);
            if inner.trim() == "never" {
                "[]".into()
            } else {
                let gen = ts_generator_with_stack(Some(&inner), type_defs, stack, depth + 1);
                format!("Array.from({{length: _fuzzIntRange(0,5)}}, () => {gen})")
            }
        }
        _ if t.starts_with("ReadonlyArray<") => {
            let inner = extract_generic_arg(t);
            if inner.trim() == "never" {
                "[]".into()
            } else {
                let gen = ts_generator_with_stack(Some(&inner), type_defs, stack, depth + 1);
                format!("Array.from({{length: _fuzzIntRange(0,5)}}, () => {gen})")
            }
        }
        _ if t.starts_with("Set<") || t.starts_with("ReadonlySet<") => {
            let inner = extract_generic_arg(t);
            let gen = ts_generator_with_stack(Some(&inner), type_defs, stack, depth + 1);
            format!("new Set(Array.from({{length: _fuzzIntRange(0,5)}}, () => {gen}))")
        }
        _ if t.starts_with("Map<") || t.starts_with("ReadonlyMap<") => {
            let (key, value) = extract_two_generic_args(t);
            let key_gen = ts_generator_with_stack(Some(&key), type_defs, stack, depth + 1);
            let value_gen = ts_generator_with_stack(Some(&value), type_defs, stack, depth + 1);
            format!(
                "new Map(Array.from({{length: _fuzzIntRange(0,3)}}, () => [{key_gen}, {value_gen}]))"
            )
        }
        _ if t.starts_with("Record<") => {
            let (_k, v) = extract_two_generic_args(t);
            let vg = ts_generator_with_stack(Some(&v), type_defs, stack, depth + 1);
            format!("Object.fromEntries(Array.from({{length: _fuzzIntRange(0,3)}}, (_, i) => [`k${{i}}`, {vg}]))")
        }
        _ if looks_like_ts_object_type(t) => {
            ts_inline_object_generator_with_stack(t, type_defs, stack, depth + 1)
        }
        _ => {
            let union_branches = split_ts_top_level(t, '|');
            if union_branches.len() > 1 {
                let has_null = union_branches.iter().any(|s| s.trim() == "null");
                let has_undefined = union_branches.iter().any(|s| s.trim() == "undefined");
                let branches: Vec<&str> = union_branches
                    .iter()
                    .map(|s| s.trim())
                    .filter(|s| *s != "null" && *s != "undefined")
                    .collect();
                let mut gens: Vec<String> = branches
                    .iter()
                    .map(|b| ts_generator_with_stack(Some(b), type_defs, stack, depth + 1))
                    .collect();
                if has_null {
                    gens.push("null".into());
                }
                if has_undefined {
                    gens.push("undefined".into());
                }
                if gens.is_empty() {
                    "undefined".into()
                } else if gens.len() == 1 {
                    gens[0].clone()
                } else {
                    format!(
                        "[{}][_fuzzIntRange(0, {})]",
                        gens.join(", "),
                        gens.len() - 1
                    )
                }
            } else if let Some(literal) = ts_literal_expr(t) {
                literal
            } else if t.contains(" & ") {
                let intersection = split_ts_top_level(t, '&');
                let first = intersection.first().map(|s| s.trim()).unwrap_or(t);
                ts_generator_with_stack(Some(first), type_defs, stack, depth + 1)
            } else if t.contains("=>") {
                "(() => undefined)".into()
            } else if t == "Date" {
                "new Date(_fuzzNum() * 1e6)".into()
            } else if t == "RegExp" {
                "/test/i".into()
            } else if t == "Map" {
                "new Map()".into()
            } else if t == "Set" {
                "new Set()".into()
            } else if t == "Error" {
                "new Error(_fuzzStr())".into()
            } else if t == "Buffer" {
                "Buffer.from(_fuzzStr())".into()
            } else if t == "Uint8Array" {
                "new Uint8Array(0)".into()
            } else if t == "ArrayBuffer" {
                "new ArrayBuffer(0)".into()
            } else if t == "URL" {
                "new URL('https://example.com/' + _fuzzStr().replace(/[^a-z0-9]/gi, ''))".into()
            } else if t == "URLSearchParams" {
                "_fuzzUrlSearchParams()".into()
            } else if t == "Request" {
                "_fuzzRequest()".into()
            } else if t == "Response" {
                "_fuzzResponse()".into()
            } else if t == "Headers" {
                "_fuzzHeaders()".into()
            } else if t == "FormData" {
                "new FormData()".into()
            } else if t == "AbortController" {
                "new AbortController()".into()
            } else if t.starts_with("Promise<") {
                let inner = extract_generic_arg(t);
                let gen = ts_generator_with_stack(Some(&inner), type_defs, stack, depth + 1);
                format!("Promise.resolve({gen})")
            } else if t == "Promise" {
                "Promise.resolve(_fuzzAny())".into()
            } else if let Some(class) = ts_class_def(t, type_defs) {
                if ts_type_seen(stack, t) {
                    return "({})".into();
                }
                if class.fields.is_empty() {
                    "({})".into()
                } else {
                    stack.push(t.to_string());
                    let props: Vec<String> = class
                        .fields
                        .iter()
                        .map(|f| {
                            let field_gen = ts_field_generator_with_stack(
                                f.name.as_str(),
                                f.type_annotation.as_deref(),
                                type_defs,
                                stack,
                                depth + 1,
                            );
                            let val = if f.optional {
                                format!("_fuzzBool() ? null : {}", field_gen)
                            } else {
                                field_gen
                            };
                            format!("{}: {}", f.name, val)
                        })
                        .collect();
                    stack.pop();
                    format!("({{ {} }})", props.join(", "))
                }
            } else if t.chars().next().is_some_and(|c| c.is_ascii_uppercase()) {
                "({})".into()
            } else {
                "undefined".into()
            }
        }
    }
}

pub(super) fn ts_rest_item_annotation(type_ann: &str) -> String {
    let trimmed = type_ann.trim();
    if let Some(inner) = trimmed.strip_suffix("[]") {
        return inner.trim().to_string();
    }
    if trimmed.starts_with("Array<") && trimmed.ends_with('>') {
        return trimmed[6..trimmed.len() - 1].trim().to_string();
    }
    trimmed.to_string()
}

pub(super) fn ts_generator_for_param(
    contract: Option<ContractKind>,
    type_ann: Option<&str>,
    type_defs: &TsNamedTypes<'_>,
    index: usize,
    func: &FunctionInfo,
) -> Option<String> {
    if has_query_nested_brackets_contract(func) && index > 0 && is_ts_parser_setting_type(type_ann)
    {
        return Some("\"extended\"".to_string());
    }
    if contract == Some(ContractKind::Comparator)
        && is_semver_like_version_type(type_ann, type_defs)
    {
        return Some("_fuzzSemverVersion()".to_string());
    }
    let resolved = type_ann.map(|annotation| func.resolved_type_annotation(annotation));
    ts_generator(resolved.as_deref(), type_defs)
}

pub(super) fn is_semver_like_version_type(
    type_ann: Option<&str>,
    type_defs: &TsNamedTypes<'_>,
) -> bool {
    let resolved = match type_ann {
        Some(t) => ts_effective_type(t, type_defs),
        None => return false,
    };
    let class = match ts_class_def(&resolved, type_defs) {
        Some(class) => class,
        None => return false,
    };

    let mut has_major = false;
    let mut has_minor = false;
    let mut has_patch = false;
    let mut has_prerelease = false;
    let mut prerelease_type_ok = false;

    for field in &class.fields {
        match field.name.as_str() {
            "major" => {
                has_major = field
                    .type_annotation
                    .as_deref()
                    .is_some_and(|ann| ann.trim() == "number");
            }
            "minor" => {
                has_minor = field
                    .type_annotation
                    .as_deref()
                    .is_some_and(|ann| ann.trim() == "number");
            }
            "patch" => {
                has_patch = field
                    .type_annotation
                    .as_deref()
                    .is_some_and(|ann| ann.trim() == "number");
            }
            "prerelease" => {
                has_prerelease = true;
                prerelease_type_ok = field
                    .type_annotation
                    .as_deref()
                    .map(|ann| {
                        let normalized = ann.trim();
                        normalized.starts_with("string[]")
                            || normalized.starts_with("Array<string>")
                    })
                    .unwrap_or(false);
            }
            _ => {}
        }
    }

    has_major && has_minor && has_patch && has_prerelease && prerelease_type_ok
}

fn ts_field_generator_with_stack(
    field_name: &str,
    type_ann: Option<&str>,
    type_defs: &TsNamedTypes<'_>,
    stack: &mut Vec<String>,
    depth: usize,
) -> String {
    if depth >= TS_TYPE_RECURSION_LIMIT {
        return "({})".into();
    }
    if is_semver_part_field(field_name, type_ann) {
        return "_fuzzSemverPart()".into();
    }
    if is_semver_prerelease_field(field_name, type_ann) {
        return "[null, [], [_fuzzSemverIdentifier()], [_fuzzSemverIdentifier(), _fuzzSemverIdentifier()]][_fuzzIntRange(0, 3)]".into();
    }
    ts_generator_with_stack(type_ann, type_defs, stack, depth + 1)
}

fn is_semver_part_field(field_name: &str, type_ann: Option<&str>) -> bool {
    let normalized = field_name.trim().to_ascii_lowercase();
    matches!(normalized.as_str(), "major" | "minor" | "patch")
        && matches!(type_ann.map(|t| t.trim()), Some("number"))
}

fn is_semver_prerelease_field(field_name: &str, type_ann: Option<&str>) -> bool {
    let normalized = field_name.trim().to_ascii_lowercase();
    normalized == "prerelease"
        && type_ann
            .map(|t| {
                let trimmed = t.trim();
                trimmed.contains("string[]") || trimmed.starts_with("Array<string>")
            })
            .unwrap_or(false)
}

fn ts_inline_object_generator_with_stack(
    type_ann: &str,
    type_defs: &TsNamedTypes<'_>,
    stack: &mut Vec<String>,
    depth: usize,
) -> String {
    if depth >= TS_TYPE_RECURSION_LIMIT {
        return "({})".into();
    }
    let fields = extract_ts_object_type_fields_from_text(type_ann);
    if fields.is_empty() {
        return "({})".into();
    }

    let props: Vec<String> = fields
        .iter()
        .map(|field| {
            let field_gen = ts_field_generator_with_stack(
                field.name.as_str(),
                field.type_annotation.as_deref(),
                type_defs,
                stack,
                depth + 1,
            );
            let val = if field.optional {
                format!("_fuzzBool() ? null : {}", field_gen)
            } else {
                field_gen
            };
            format!("{}: {}", field.name, val)
        })
        .collect();

    format!("({{ {} }})", props.join(", "))
}

pub(super) fn extract_ts_object_type_fields_from_text(type_ann: &str) -> Vec<FieldInfo> {
    let trimmed = type_ann.trim();
    if !looks_like_ts_object_type(trimmed) {
        return vec![];
    }

    let inner = &trimmed[1..trimmed.len() - 1];
    let mut segments = Vec::new();
    let mut start = 0usize;
    let mut depth = 0i32;

    for (idx, ch) in inner.char_indices() {
        match ch {
            '{' | '[' | '<' | '(' => depth += 1,
            '}' | ']' | '>' | ')' => depth -= 1,
            ';' | ',' if depth == 0 => {
                let segment = inner[start..idx].trim();
                if !segment.is_empty() {
                    segments.push(segment.to_string());
                }
                start = idx + ch.len_utf8();
            }
            _ => {}
        }
    }

    let tail = inner[start..].trim();
    if !tail.is_empty() {
        segments.push(tail.to_string());
    }

    segments
        .into_iter()
        .filter_map(|segment| {
            let colon_idx = segment.find(':')?;
            let raw_name = segment[..colon_idx].trim();
            let type_part = segment[colon_idx + 1..].trim();
            if raw_name.is_empty() || type_part.is_empty() {
                return None;
            }

            let optional = raw_name.ends_with('?');
            let name = raw_name.trim_end_matches('?').trim().to_string();
            if name.is_empty() {
                return None;
            }

            Some(FieldInfo {
                name,
                type_annotation: Some(type_part.to_string()),
                optional,
                has_default: false,
            })
        })
        .collect()
}

pub(super) fn ts_type_check_fn(ret_type: &str) -> &str {
    match ret_type.trim() {
        "string" => "\"string\"",
        "number" => "\"number\"",
        "boolean" => "\"boolean\"",
        _ => "null",
    }
}

pub(super) fn ts_type_contains_unknown_leaf(type_ann: &str, type_defs: &TsNamedTypes<'_>) -> bool {
    fn inner(
        type_ann: &str,
        type_defs: &TsNamedTypes<'_>,
        stack: &mut Vec<String>,
        depth: usize,
    ) -> bool {
        if depth >= TS_TYPE_RECURSION_LIMIT {
            return false;
        }
        let trimmed = type_ann.trim();
        if matches!(trimmed, "unknown" | "any") {
            return true;
        }
        if let Some(resolved) = ts_resolve_alias_text(trimmed, type_defs) {
            if resolved != trimmed {
                return inner(&resolved, type_defs, stack, depth + 1);
            }
        }
        let union_branches = split_ts_top_level(trimmed, '|');
        if union_branches.len() > 1 {
            return union_branches
                .iter()
                .any(|branch| inner(branch, type_defs, stack, depth + 1));
        }
        if trimmed.ends_with("[]") {
            return inner(
                trimmed.trim_end_matches("[]").trim(),
                type_defs,
                stack,
                depth + 1,
            );
        }
        if trimmed.starts_with("Array<") || trimmed.starts_with("ReadonlyArray<") {
            return inner(&extract_generic_arg(trimmed), type_defs, stack, depth + 1);
        }
        if looks_like_ts_object_type(trimmed) {
            return extract_ts_object_type_fields_from_text(trimmed)
                .iter()
                .any(|field| {
                    field
                        .type_annotation
                        .as_deref()
                        .is_some_and(|field_type| inner(field_type, type_defs, stack, depth + 1))
                });
        }
        if let Some(class) = ts_class_def(trimmed, type_defs) {
            if ts_type_seen(stack, trimmed) {
                return false;
            }
            stack.push(trimmed.to_string());
            let contains = class.fields.iter().any(|field| {
                field
                    .type_annotation
                    .as_deref()
                    .is_some_and(|field_type| inner(field_type, type_defs, stack, depth + 1))
            });
            stack.pop();
            return contains;
        }
        false
    }

    inner(type_ann, type_defs, &mut Vec::new(), 0)
}

pub(super) fn ts_type_contains_literal_domain(
    type_ann: &str,
    type_defs: &TsNamedTypes<'_>,
) -> bool {
    fn inner(
        type_ann: &str,
        type_defs: &TsNamedTypes<'_>,
        stack: &mut Vec<String>,
        depth: usize,
    ) -> bool {
        if depth >= TS_TYPE_RECURSION_LIMIT {
            return false;
        }
        let trimmed = type_ann.trim();
        if let Some(TsNamedTypeRef::Alias(alias)) = type_defs.get(trimmed) {
            if ts_type_seen(stack, trimmed) {
                return false;
            }
            stack.push(trimmed.to_string());
            let contains = inner(&alias.type_annotation, type_defs, stack, depth + 1);
            stack.pop();
            return contains;
        }

        let union_branches = split_ts_top_level(trimmed, '|');
        if union_branches.len() > 1 {
            return union_branches.iter().any(|branch| {
                let branch = branch.trim();
                !matches!(branch, "null" | "undefined")
                    && (ts_literal_expr(branch).is_some()
                        || inner(branch, type_defs, stack, depth + 1))
            });
        }

        if ts_literal_expr(trimmed).is_some() && !matches!(trimmed, "null" | "undefined") {
            return true;
        }
        if trimmed.ends_with("[]") {
            let inner_type = trimmed.trim_end_matches("[]").trim();
            return inner(inner_type, type_defs, stack, depth + 1);
        }
        if trimmed.starts_with("Array<") || trimmed.starts_with("ReadonlyArray<") {
            let inner_type = extract_generic_arg(trimmed);
            return inner(&inner_type, type_defs, stack, depth + 1);
        }
        if looks_like_ts_object_type(trimmed) {
            return extract_ts_object_type_fields_from_text(trimmed)
                .iter()
                .any(|field| {
                    field
                        .type_annotation
                        .as_deref()
                        .is_some_and(|field_type| inner(field_type, type_defs, stack, depth + 1))
                });
        }
        if let Some(class) = ts_class_def(trimmed, type_defs) {
            if ts_type_seen(stack, trimmed) {
                return false;
            }
            stack.push(trimmed.to_string());
            let contains = class.fields.iter().any(|field| {
                field
                    .type_annotation
                    .as_deref()
                    .is_some_and(|field_type| inner(field_type, type_defs, stack, depth + 1))
            });
            stack.pop();
            return contains;
        }
        false
    }

    inner(type_ann, type_defs, &mut vec![], 0)
}

pub(super) fn is_string_array_like_type(type_ann: &str) -> bool {
    let trimmed = type_ann.trim();
    if trimmed.ends_with("[]") {
        let inner = trimmed.trim_end_matches("[]").trim();
        return is_string_like_union(inner);
    }
    if trimmed.starts_with("Array<") || trimmed.starts_with("ReadonlyArray<") {
        let inner = extract_generic_arg(trimmed);
        return is_string_like_union(inner.trim());
    }
    false
}

fn is_string_like_union(type_ann: &str) -> bool {
    let branches = split_ts_top_level(type_ann, '|');
    if branches.is_empty() {
        return false;
    }
    branches
        .iter()
        .all(|branch| matches!(branch.trim(), "string" | "null" | "undefined"))
}
