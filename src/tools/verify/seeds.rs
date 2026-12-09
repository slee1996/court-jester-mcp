//! Seed observation extraction, JSON fixtures, context property inference, and plan input assembly.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};

use tree_sitter::Parser;

use crate::tools::{analyze, diff, domain};
use crate::types::*;

use super::corpus::{
    corpus_inputs, persistent_corpus_path, read_persistent_corpus, PersistentCorpus,
};
use super::project_adapters::{exclude_context_dependent_surfaces, react_hook_surface_ids};
use super::VerifyOptions;

#[derive(Debug, Clone)]
pub(super) struct ObservedArg {
    pub(super) code: String,
    pub(super) literal_value: Option<serde_json::Value>,
}

#[derive(Debug, Clone)]
pub(super) struct ObservedCall {
    pub(super) function: String,
    pub(super) args: Vec<ObservedArg>,
    pub(super) named: BTreeMap<String, ObservedArg>,
    pub(super) receiver_expr: Option<String>,
    pub(super) receiver_class: Option<String>,
    pub(super) receiver_method: Option<String>,
    pub(super) source_label: String,
}
pub(super) fn parser_for_source_mode(source_mode: SourceMode) -> Option<Parser> {
    let mut parser = Parser::new();
    let grammar = match source_mode {
        SourceMode::Python => tree_sitter_python::LANGUAGE.into(),
        SourceMode::TypeScript => tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into(),
        SourceMode::Tsx => tree_sitter_typescript::LANGUAGE_TSX.into(),
    };
    parser.set_language(&grammar).ok()?;
    Some(parser)
}

fn node_text(node: &tree_sitter::Node, source: &[u8]) -> String {
    node.utf8_text(source).unwrap_or("").to_string()
}

fn node_contains_kind(node: &tree_sitter::Node, target_kind: &str) -> bool {
    if node.kind() == target_kind {
        return true;
    }
    let mut cursor = node.walk();
    for child in node.named_children(&mut cursor) {
        if node_contains_kind(&child, target_kind) {
            return true;
        }
    }
    false
}

fn is_plain_python_string(node: &tree_sitter::Node) -> bool {
    match node.kind() {
        "string" => !node_contains_kind(node, "interpolation"),
        "concatenated_string" => {
            let mut cursor = node.walk();
            let mut any = false;
            for child in node.named_children(&mut cursor) {
                any = true;
                if !is_plain_python_string(&child) {
                    return false;
                }
            }
            any
        }
        _ => false,
    }
}

fn primitive_literal_value(
    node: &tree_sitter::Node,
    language: &Language,
    source: &[u8],
) -> Option<Option<serde_json::Value>> {
    let code = node_text(node, source);
    match language {
        Language::TypeScript => match node.kind() {
            "number" => Some(
                code.parse::<f64>()
                    .ok()
                    .and_then(serde_json::Number::from_f64)
                    .map(serde_json::Value::Number),
            ),
            "true" => Some(Some(serde_json::Value::Bool(true))),
            "false" => Some(Some(serde_json::Value::Bool(false))),
            "null" => Some(Some(serde_json::Value::Null)),
            "undefined" | "string" => Some(None),
            _ => None,
        },
        Language::Python => match node.kind() {
            "integer" => Some(
                code.replace('_', "")
                    .parse::<i64>()
                    .ok()
                    .map(serde_json::Value::from),
            ),
            "float" => Some(
                code.replace('_', "")
                    .parse::<f64>()
                    .ok()
                    .and_then(serde_json::Number::from_f64)
                    .map(serde_json::Value::Number),
            ),
            "true" => Some(Some(serde_json::Value::Bool(true))),
            "false" => Some(Some(serde_json::Value::Bool(false))),
            "none" => Some(Some(serde_json::Value::Null)),
            "string" | "concatenated_string" if is_plain_python_string(node) => Some(None),
            _ => None,
        },
    }
}

fn is_literal_like_arg(node: &tree_sitter::Node, language: &Language, source: &[u8]) -> bool {
    if primitive_literal_value(node, language, source).is_some() {
        return true;
    }

    match (language, node.kind()) {
        (Language::TypeScript, "array") | (Language::Python, "list" | "tuple" | "set") => {
            let mut cursor = node.walk();
            let all_literal = node.named_children(&mut cursor).all(|child| {
                !matches!(
                    child.kind(),
                    "spread_element" | "list_splat" | "dictionary_splat"
                ) && is_literal_like_arg(&child, language, source)
            });
            all_literal
        }
        (Language::TypeScript, "object") | (Language::Python, "dictionary") => {
            let mut cursor = node.walk();
            let all_literal = node.named_children(&mut cursor).all(|child| {
                if matches!(
                    child.kind(),
                    "spread_element" | "list_splat" | "dictionary_splat"
                ) {
                    return false;
                }
                if child.kind() == "pair" {
                    return child
                        .child_by_field_name("value")
                        .or_else(|| child.named_child(child.named_child_count().saturating_sub(1)))
                        .is_some_and(|value| is_literal_like_arg(&value, language, source));
                }
                false
            });
            all_literal
        }
        (Language::TypeScript, "unary_expression") | (Language::Python, "unary_operator") => {
            let text = node_text(node, source);
            matches!(text.trim().chars().next(), Some('-' | '+'))
                && node.named_child_count() == 1
                && node.named_child(0).is_some_and(|child| {
                    primitive_literal_value(&child, language, source).is_some()
                })
        }
        _ => false,
    }
}

fn parse_literal_arg(
    node: &tree_sitter::Node,
    language: &Language,
    source: &[u8],
) -> Option<ObservedArg> {
    let code = node_text(node, source);
    let literal_value = primitive_literal_value(node, language, source)
        .or_else(|| is_literal_like_arg(node, language, source).then_some(None))?;
    Some(ObservedArg {
        code,
        literal_value,
    })
}

fn extract_literal_args(
    arguments_node: tree_sitter::Node,
    language: &Language,
    source: &[u8],
) -> Option<Vec<ObservedArg>> {
    let mut args = Vec::new();
    let mut cursor = arguments_node.walk();
    for child in arguments_node.named_children(&mut cursor) {
        match (language, child.kind()) {
            (Language::Python, "keyword_argument")
            | (Language::Python, "list_splat")
            | (Language::TypeScript, "spread_element") => return None,
            _ => {}
        }
        args.push(parse_literal_arg(&child, language, source)?);
    }
    Some(args)
}

fn callee_function_name(
    callee: tree_sitter::Node,
    language: &Language,
    source: &[u8],
) -> Option<String> {
    if callee.kind() == "identifier" {
        return Some(node_text(&callee, source));
    }

    match language {
        Language::TypeScript if callee.kind() == "member_expression" => callee
            .child_by_field_name("property")
            .filter(|property| matches!(property.kind(), "property_identifier" | "identifier"))
            .map(|property| node_text(&property, source)),
        Language::Python if callee.kind() == "attribute" => callee
            .child_by_field_name("attribute")
            .filter(|attribute| attribute.kind() == "identifier")
            .map(|attribute| node_text(&attribute, source)),
        _ => None,
    }
}

fn collect_observed_calls_recursive(
    node: tree_sitter::Node,
    language: &Language,
    source: &[u8],
    function_names: &HashSet<String>,
    source_label: &str,
    out: &mut Vec<ObservedCall>,
) {
    let is_call = matches!(
        (language, node.kind()),
        (Language::Python, "call") | (Language::TypeScript, "call_expression")
    );
    if is_call {
        let callee = node.child_by_field_name("function");
        let arguments = node.child_by_field_name("arguments");
        if let (Some(callee), Some(arguments)) = (callee, arguments) {
            if let Some(name) = callee_function_name(callee, language, source) {
                if function_names.contains(&name) {
                    if let Some(args) = extract_literal_args(arguments, language, source) {
                        out.push(ObservedCall {
                            function: name,
                            args,
                            named: BTreeMap::new(),
                            receiver_expr: None,
                            receiver_class: None,
                            receiver_method: None,
                            source_label: source_label.to_string(),
                        });
                    }
                }
            }
        }
    }

    let mut cursor = node.walk();
    for child in node.named_children(&mut cursor) {
        collect_observed_calls_recursive(
            child,
            language,
            source,
            function_names,
            source_label,
            out,
        );
    }
}

#[derive(Debug, Clone)]
struct PythonTargetClass {
    name: String,
    has_bases: bool,
    is_dataclass: bool,
    init_params: Option<Vec<ParamInfo>>,
    methods: HashMap<String, FunctionInfo>,
}

#[derive(Debug, Default)]
pub(super) struct PythonClassCatalog {
    classes: HashMap<String, PythonTargetClass>,
}

fn build_python_class_catalog(
    code: &str,
    all_analysis_functions: &[FunctionInfo],
    selected_functions: &[FunctionInfo],
) -> PythonClassCatalog {
    let mut catalog = PythonClassCatalog::default();
    let Some(mut parser) = parser_for_source_mode(SourceMode::Python) else {
        return catalog;
    };
    let Some(tree) = parser.parse(code, None) else {
        return catalog;
    };
    let source = code.as_bytes();
    let root = tree.root_node();
    let mut root_cursor = root.walk();
    for child in root.named_children(&mut root_cursor) {
        let mut is_dataclass = false;
        let class_node = if child.kind() == "decorated_definition" {
            let mut dec_cursor = child.walk();
            for dec_child in child.named_children(&mut dec_cursor) {
                if dec_child.kind() == "decorator" {
                    let text = node_text(&dec_child, source);
                    if text.contains("dataclass") {
                        is_dataclass = true;
                    }
                }
            }
            let Some(inner) = child.child_by_field_name("definition") else {
                continue;
            };
            if inner.kind() != "class_definition" {
                continue;
            }
            inner
        } else if child.kind() == "class_definition" {
            child
        } else {
            continue;
        };

        let Some(name_node) = class_node.child_by_field_name("name") else {
            continue;
        };
        let class_name = node_text(&name_node, source);
        if class_name.is_empty() || class_name.starts_with('_') {
            continue;
        }
        let has_bases = class_node
            .child_by_field_name("superclasses")
            .is_some_and(|bases| bases.named_child_count() > 0);
        let Some(body) = class_node.child_by_field_name("body") else {
            continue;
        };

        let mut init_params: Option<Vec<ParamInfo>> = None;
        let mut methods: HashMap<String, FunctionInfo> = HashMap::new();
        let mut body_cursor = body.walk();
        for member in body.named_children(&mut body_cursor) {
            let mut is_property = false;
            let fn_node = if member.kind() == "decorated_definition" {
                let mut dec_cursor = member.walk();
                for dec_child in member.named_children(&mut dec_cursor) {
                    if dec_child.kind() == "decorator" {
                        let dec_text = node_text(&dec_child, source);
                        let trimmed = dec_text.trim();
                        if trimmed == "@property"
                            || trimmed.ends_with(".setter")
                            || trimmed.ends_with(".deleter")
                            || trimmed == "@cached_property"
                            || trimmed.ends_with(".cached_property")
                        {
                            is_property = true;
                        }
                    }
                }
                let Some(inner) = member.child_by_field_name("definition") else {
                    continue;
                };
                if inner.kind() != "function_definition" {
                    continue;
                }
                inner
            } else if member.kind() == "function_definition" {
                member
            } else {
                continue;
            };
            if is_property {
                continue;
            }
            let Some(fn_name_node) = fn_node.child_by_field_name("name") else {
                continue;
            };
            let method_name = node_text(&fn_name_node, source);
            let method_line = fn_node.start_position().row + 1;
            if method_name == "__init__" {
                if let Some(init_fn) = all_analysis_functions
                    .iter()
                    .find(|f| f.is_method && f.name == "__init__" && f.line == method_line)
                {
                    init_params = Some(init_fn.params.clone());
                }
                continue;
            }
            if method_name.starts_with('_') {
                continue;
            }
            if let Some(selected_fn) = selected_functions.iter().find(|f| {
                f.is_method
                    && f.invocation_target.is_none()
                    && f.name == method_name
                    && f.line == method_line
            }) {
                methods.insert(method_name, selected_fn.clone());
            }
        }

        if !methods.is_empty() {
            catalog.classes.insert(
                class_name.clone(),
                PythonTargetClass {
                    name: class_name,
                    has_bases,
                    is_dataclass,
                    init_params,
                    methods,
                },
            );
        }
    }
    catalog
}

#[derive(Debug, Clone)]
struct PythonCtorBinding {
    class_name: String,
    recipe: String,
}

#[derive(Debug, Clone, Default)]
struct PythonScopeFrame {
    literals: HashMap<String, Option<ObservedArg>>,
    ctors: HashMap<String, Option<PythonCtorBinding>>,
}

#[derive(Debug, Clone)]
struct PythonScopeStack {
    frames: Vec<PythonScopeFrame>,
}

impl PythonScopeStack {
    fn new() -> Self {
        Self {
            frames: vec![PythonScopeFrame::default()],
        }
    }

    fn push(&mut self) {
        self.frames.push(PythonScopeFrame::default());
    }

    fn pop(&mut self) {
        if self.frames.len() > 1 {
            self.frames.pop();
        }
    }

    fn bind_literal(&mut self, name: String, value: ObservedArg) {
        if let Some(frame) = self.frames.last_mut() {
            frame.literals.insert(name.clone(), Some(value));
            frame.ctors.insert(name, None);
        }
    }

    fn bind_ctor(&mut self, name: String, ctor: PythonCtorBinding) {
        if let Some(frame) = self.frames.last_mut() {
            frame.ctors.insert(name.clone(), Some(ctor));
            frame.literals.insert(name, None);
        }
    }

    fn invalidate(&mut self, name: &str) {
        if let Some(frame) = self.frames.last_mut() {
            frame.literals.insert(name.to_string(), None);
            frame.ctors.insert(name.to_string(), None);
        }
    }

    fn lookup_literal(&self, name: &str) -> Option<ObservedArg> {
        for frame in self.frames.iter().rev() {
            if let Some(entry) = frame.literals.get(name) {
                return entry.clone();
            }
        }
        None
    }

    fn lookup_ctor(&self, name: &str) -> Option<PythonCtorBinding> {
        for frame in self.frames.iter().rev() {
            if let Some(entry) = frame.ctors.get(name) {
                return entry.clone();
            }
        }
        None
    }

    fn is_bound_locally(&self, name: &str) -> bool {
        self.frames
            .iter()
            .rev()
            .any(|frame| frame.literals.contains_key(name) || frame.ctors.contains_key(name))
    }
}

fn resolve_python_arg(
    node: &tree_sitter::Node,
    scopes: &PythonScopeStack,
    source: &[u8],
) -> Option<ObservedArg> {
    if node.kind() == "parenthesized_expression" && node.named_child_count() == 1 {
        let inner = node.named_child(0)?;
        return resolve_python_arg(&inner, scopes, source);
    }
    if node.kind() == "identifier" {
        let name = node_text(node, source);
        return scopes.lookup_literal(&name);
    }
    if let Some(literal_value) = primitive_literal_value(node, &Language::Python, source) {
        return Some(ObservedArg {
            code: node_text(node, source),
            literal_value,
        });
    }
    match node.kind() {
        "unary_operator" => {
            let text = node_text(node, source);
            let op = text.trim().chars().next()?;
            if !matches!(op, '-' | '+') || node.named_child_count() != 1 {
                return None;
            }
            let inner_node = node.named_child(0)?;
            let inner = resolve_python_arg(&inner_node, scopes, source)?;
            let literal_value = match (&inner.literal_value, op) {
                (Some(serde_json::Value::Number(num)), '-') => num
                    .as_i64()
                    .and_then(|v| v.checked_neg())
                    .map(serde_json::Value::from)
                    .or_else(|| {
                        num.as_f64()
                            .and_then(|v| serde_json::Number::from_f64(-v))
                            .map(serde_json::Value::Number)
                    }),
                (Some(serde_json::Value::Number(_)), '+') => inner.literal_value.clone(),
                _ => None,
            };
            Some(ObservedArg {
                code: format!("{op}{}", inner.code),
                literal_value,
            })
        }
        "list" | "tuple" | "set" => {
            let mut resolved = Vec::new();
            let mut cursor = node.walk();
            for child in node.named_children(&mut cursor) {
                if matches!(child.kind(), "list_splat" | "dictionary_splat") {
                    return None;
                }
                resolved.push(resolve_python_arg(&child, scopes, source)?);
            }
            let joined = resolved
                .iter()
                .map(|arg| arg.code.as_str())
                .collect::<Vec<_>>()
                .join(", ");
            let code = match node.kind() {
                "list" => format!("[{joined}]"),
                "set" => {
                    if resolved.is_empty() {
                        "set()".to_string()
                    } else {
                        format!("{{{joined}}}")
                    }
                }
                "tuple" => {
                    if resolved.len() == 1 {
                        format!("({joined},)")
                    } else {
                        format!("({joined})")
                    }
                }
                _ => unreachable!(),
            };
            Some(ObservedArg {
                code,
                literal_value: None,
            })
        }
        "dictionary" => {
            let mut pairs = Vec::new();
            let mut cursor = node.walk();
            for child in node.named_children(&mut cursor) {
                if matches!(child.kind(), "list_splat" | "dictionary_splat") {
                    return None;
                }
                if child.kind() != "pair" {
                    return None;
                }
                let key_node = child.child_by_field_name("key")?;
                let value_node = child
                    .child_by_field_name("value")
                    .or_else(|| child.named_child(child.named_child_count().saturating_sub(1)))?;
                let key = resolve_python_arg(&key_node, scopes, source)?;
                let value = resolve_python_arg(&value_node, scopes, source)?;
                pairs.push(format!("{}: {}", key.code, value.code));
            }
            Some(ObservedArg {
                code: format!("{{{}}}", pairs.join(", ")),
                literal_value: None,
            })
        }
        _ => None,
    }
}

fn python_default_literal_arg(default_expr: &str) -> Option<ObservedArg> {
    let trimmed = default_expr.trim();
    if trimmed.is_empty() {
        return None;
    }
    let mut parser = parser_for_source_mode(SourceMode::Python)?;
    let tree = parser.parse(trimmed, None)?;
    let root = tree.root_node();
    if root.has_error() || root.named_child_count() != 1 {
        return None;
    }
    let stmt = root.named_child(0)?;
    let expr = if stmt.kind() == "expression_statement" {
        stmt.named_child(0)?
    } else {
        stmt
    };
    let empty_scopes = PythonScopeStack::new();
    resolve_python_arg(&expr, &empty_scopes, trimmed.as_bytes())
}

type RawPythonArgs = (Vec<ObservedArg>, Vec<(String, ObservedArg)>);

fn extract_python_raw_args(
    arguments_node: tree_sitter::Node,
    scopes: &PythonScopeStack,
    source: &[u8],
) -> Option<RawPythonArgs> {
    let mut positional = Vec::new();
    let mut keywords = Vec::new();
    let mut seen_kw = HashSet::new();
    let mut cursor = arguments_node.walk();
    for child in arguments_node.named_children(&mut cursor) {
        match child.kind() {
            "list_splat" | "dictionary_splat" => return None,
            "keyword_argument" => {
                let name_node = child.child_by_field_name("name")?;
                if name_node.kind() != "identifier" {
                    return None;
                }
                let name = node_text(&name_node, source);
                if !seen_kw.insert(name.clone()) {
                    return None;
                }
                let value_node = child.child_by_field_name("value")?;
                let value = resolve_python_arg(&value_node, scopes, source)?;
                keywords.push((name, value));
            }
            _ => {
                if !keywords.is_empty() {
                    return None;
                }
                positional.push(resolve_python_arg(&child, scopes, source)?);
            }
        }
    }
    Some((positional, keywords))
}

fn bind_python_call_args(
    arguments_node: tree_sitter::Node,
    params: &[ParamInfo],
    scopes: &PythonScopeStack,
    source: &[u8],
) -> Option<(Vec<ObservedArg>, BTreeMap<String, ObservedArg>)> {
    let (raw_pos, raw_kw) = extract_python_raw_args(arguments_node, scopes, source)?;
    let pos_params: Vec<&ParamInfo> = params
        .iter()
        .filter(|param| !param.is_variadic() && !param.keyword_only)
        .collect();
    let kwonly_params: Vec<&ParamInfo> = params
        .iter()
        .filter(|param| !param.is_variadic() && param.keyword_only)
        .collect();
    let has_varargs = params.iter().any(ParamInfo::is_positional_variadic);
    let has_varkwargs = params.iter().any(ParamInfo::is_keyword_variadic);

    if raw_pos.len() > pos_params.len() && !has_varargs {
        return None;
    }

    let mut bound_pos: Vec<Option<ObservedArg>> = vec![None; pos_params.len()];
    let mut extra_varargs: Vec<ObservedArg> = Vec::new();
    for (idx, arg) in raw_pos.into_iter().enumerate() {
        if idx < bound_pos.len() {
            bound_pos[idx] = Some(arg);
        } else {
            extra_varargs.push(arg);
        }
    }

    let mut bound_named: BTreeMap<String, ObservedArg> = BTreeMap::new();
    for (kw_name, kw_val) in raw_kw {
        if let Some(pos_idx) = pos_params.iter().position(|param| param.name == kw_name) {
            if bound_pos[pos_idx].is_some() {
                return None;
            }
            bound_pos[pos_idx] = Some(kw_val);
        } else if kwonly_params.iter().any(|param| param.name == kw_name) || has_varkwargs {
            bound_named.insert(kw_name, kw_val);
        } else {
            return None;
        }
    }

    for (idx, param) in pos_params.iter().enumerate() {
        if !param.optional && bound_pos[idx].is_none() {
            return None;
        }
    }
    for param in &kwonly_params {
        if !param.optional && !bound_named.contains_key(&param.name) {
            return None;
        }
    }

    let mut final_pos = Vec::new();
    let mut final_named = bound_named;
    if let Some(last_bound) = bound_pos.iter().rposition(Option::is_some) {
        let mut hit_non_literal_gap = false;
        for idx in 0..=last_bound {
            if hit_non_literal_gap {
                if let Some(arg) = bound_pos[idx].take() {
                    final_named.insert(pos_params[idx].name.clone(), arg);
                }
                continue;
            }
            if let Some(arg) = bound_pos[idx].take() {
                final_pos.push(arg);
            } else if let Some(default_arg) = pos_params[idx]
                .default_value
                .as_deref()
                .and_then(python_default_literal_arg)
            {
                final_pos.push(default_arg);
            } else {
                hit_non_literal_gap = true;
            }
        }
        if !hit_non_literal_gap {
            final_pos.extend(extra_varargs);
        } else if !extra_varargs.is_empty() {
            return None;
        }
    } else {
        final_pos.extend(extra_varargs);
    }

    Some((final_pos, final_named))
}

fn try_resolve_python_ctor(
    call_node: tree_sitter::Node,
    catalog: &PythonClassCatalog,
    scopes: &PythonScopeStack,
    source: &[u8],
) -> Option<PythonCtorBinding> {
    if call_node.kind() != "call" {
        return None;
    }
    let callee = call_node.child_by_field_name("function")?;
    let arguments = call_node.child_by_field_name("arguments")?;
    let class_name = match callee.kind() {
        "identifier" => {
            let name = node_text(&callee, source);
            if scopes.is_bound_locally(&name) {
                return None;
            }
            name
        }
        "attribute" => {
            let obj = callee.child_by_field_name("object")?;
            let attr = callee.child_by_field_name("attribute")?;
            if obj.kind() != "identifier" || attr.kind() != "identifier" {
                return None;
            }
            let obj_name = node_text(&obj, source);
            if scopes.is_bound_locally(&obj_name) {
                return None;
            }
            node_text(&attr, source)
        }
        _ => return None,
    };
    let target_class = catalog.classes.get(&class_name)?;
    let (raw_pos, raw_kw) = extract_python_raw_args(arguments, scopes, source)?;
    if let Some(init_params) = &target_class.init_params {
        bind_python_call_args(arguments, init_params, scopes, source)?;
    } else if !target_class.has_bases
        && !target_class.is_dataclass
        && (!raw_pos.is_empty() || !raw_kw.is_empty())
    {
        return None;
    }
    let mut rendered_args: Vec<String> = raw_pos.into_iter().map(|arg| arg.code).collect();
    for (kw_name, kw_val) in raw_kw {
        rendered_args.push(format!("{kw_name}={}", kw_val.code));
    }
    Some(PythonCtorBinding {
        class_name: target_class.name.clone(),
        recipe: format!("{}({})", target_class.name, rendered_args.join(", ")),
    })
}

fn root_identifier_name(mut node: tree_sitter::Node, source: &[u8]) -> Option<String> {
    loop {
        match node.kind() {
            "identifier" => return Some(node_text(&node, source)),
            "subscript" => {
                node = node.child_by_field_name("value")?;
            }
            "attribute" => {
                node = node.child_by_field_name("object")?;
            }
            _ => return None,
        }
    }
}

fn collect_pattern_identifiers(node: tree_sitter::Node, source: &[u8], out: &mut HashSet<String>) {
    match node.kind() {
        "identifier" => {
            out.insert(node_text(&node, source));
        }
        "default_parameter" | "typed_parameter" | "typed_default_parameter" => {
            if let Some(name) = node.child_by_field_name("name") {
                collect_pattern_identifiers(name, source, out);
            } else if let Some(first) = node.named_child(0) {
                if first.kind() == "identifier" {
                    out.insert(node_text(&first, source));
                }
            }
        }
        "subscript" | "attribute" => {
            if let Some(root) = root_identifier_name(node, source) {
                out.insert(root);
            }
        }
        "as_pattern" => {
            if let Some(alias) = node.child_by_field_name("alias") {
                collect_pattern_identifiers(alias, source, out);
            }
        }
        _ => {
            let mut cursor = node.walk();
            for child in node.named_children(&mut cursor) {
                collect_pattern_identifiers(child, source, out);
            }
        }
    }
}

fn is_python_mutating_method(method: &str) -> bool {
    matches!(
        method,
        "append"
            | "extend"
            | "insert"
            | "pop"
            | "popitem"
            | "remove"
            | "clear"
            | "update"
            | "setdefault"
            | "sort"
            | "reverse"
            | "add"
            | "discard"
    )
}

fn collect_modified_vars_in_subtree(
    node: tree_sitter::Node,
    source: &[u8],
    out: &mut HashSet<String>,
) {
    if matches!(node.kind(), "function_definition" | "class_definition") {
        if let Some(name) = node.child_by_field_name("name") {
            out.insert(node_text(&name, source));
        }
        return;
    }
    match node.kind() {
        "assignment" | "augmented_assignment" => {
            if let Some(left) = node.child_by_field_name("left") {
                collect_pattern_identifiers(left, source, out);
            }
        }
        "delete_statement" => {
            let mut cursor = node.walk();
            for child in node.named_children(&mut cursor) {
                collect_pattern_identifiers(child, source, out);
            }
        }
        "for_statement" => {
            if let Some(left) = node.child_by_field_name("left") {
                collect_pattern_identifiers(left, source, out);
            }
        }
        "call" => {
            if let Some(callee) = node.child_by_field_name("function") {
                if callee.kind() == "attribute" {
                    if let (Some(obj), Some(attr)) = (
                        callee.child_by_field_name("object"),
                        callee.child_by_field_name("attribute"),
                    ) {
                        if is_python_mutating_method(&node_text(&attr, source)) {
                            if let Some(root) = root_identifier_name(obj, source) {
                                out.insert(root);
                            }
                        }
                    }
                }
            }
        }
        _ => {}
    }
    let mut cursor = node.walk();
    for child in node.named_children(&mut cursor) {
        collect_modified_vars_in_subtree(child, source, out);
    }
}

fn with_statement_expects_raises(with_node: tree_sitter::Node, source: &[u8]) -> bool {
    fn contains_raises_call(node: tree_sitter::Node, source: &[u8]) -> bool {
        if node.kind() == "call" {
            if let Some(callee) = node.child_by_field_name("function") {
                if let Some(name) = callee_function_name(callee, &Language::Python, source) {
                    if name.to_ascii_lowercase().contains("raises") {
                        return true;
                    }
                }
            }
        }
        let mut cursor = node.walk();
        for child in node.named_children(&mut cursor) {
            if contains_raises_call(child, source) {
                return true;
            }
        }
        false
    }
    let mut cursor = with_node.walk();
    for child in with_node.named_children(&mut cursor) {
        if child.kind() == "with_clause" && contains_raises_call(child, source) {
            return true;
        }
    }
    false
}

fn inspect_python_call_expression(
    node: tree_sitter::Node,
    source: &[u8],
    top_level_functions: &HashMap<String, &FunctionInfo>,
    catalog: &PythonClassCatalog,
    scopes: &mut PythonScopeStack,
    source_label: &str,
    out: &mut Vec<ObservedCall>,
) {
    if let (Some(callee), Some(arguments)) = (
        node.child_by_field_name("function"),
        node.child_by_field_name("arguments"),
    ) {
        // 1. Direct constructor receiver call: Obj(...).method(...)
        if callee.kind() == "attribute" {
            if let (Some(obj), Some(attr)) = (
                callee.child_by_field_name("object"),
                callee.child_by_field_name("attribute"),
            ) {
                if attr.kind() == "identifier" {
                    let method_name = node_text(&attr, source);
                    if obj.kind() == "call" {
                        if let Some(ctor) = try_resolve_python_ctor(obj, catalog, scopes, source) {
                            if let Some(method_info) = catalog
                                .classes
                                .get(&ctor.class_name)
                                .and_then(|cls| cls.methods.get(&method_name))
                            {
                                if let Some((args, named)) = bind_python_call_args(
                                    arguments,
                                    &method_info.params,
                                    scopes,
                                    source,
                                ) {
                                    out.push(ObservedCall {
                                        function: format!("{}.{method_name}", ctor.class_name),
                                        args,
                                        named,
                                        receiver_expr: Some(ctor.recipe),
                                        receiver_class: Some(ctor.class_name),
                                        receiver_method: Some(method_name),
                                        source_label: source_label.to_string(),
                                    });
                                    return;
                                }
                            }
                        }
                    } else if obj.kind() == "identifier" {
                        let var_name = node_text(&obj, source);
                        if let Some(ctor) = scopes.lookup_ctor(&var_name) {
                            if let Some(method_info) = catalog
                                .classes
                                .get(&ctor.class_name)
                                .and_then(|cls| cls.methods.get(&method_name))
                            {
                                if let Some((args, named)) = bind_python_call_args(
                                    arguments,
                                    &method_info.params,
                                    scopes,
                                    source,
                                ) {
                                    out.push(ObservedCall {
                                        function: format!("{}.{method_name}", ctor.class_name),
                                        args,
                                        named,
                                        receiver_expr: Some(ctor.recipe),
                                        receiver_class: Some(ctor.class_name),
                                        receiver_method: Some(method_name),
                                        source_label: source_label.to_string(),
                                    });
                                    return;
                                }
                            }
                        }
                        if is_python_mutating_method(&method_name) {
                            scopes.invalidate(&var_name);
                        }
                    }
                }
            }
        }

        // 2. Top-level function call: fn(...) or mod.fn(...)
        let is_local_ctor_receiver = callee.kind() == "attribute"
            && callee
                .child_by_field_name("object")
                .filter(|obj| obj.kind() == "identifier")
                .is_some_and(|obj| scopes.lookup_ctor(&node_text(&obj, source)).is_some());
        if !is_local_ctor_receiver {
            if let Some(name) = callee_function_name(callee, &Language::Python, source) {
                if let Some(func) = top_level_functions.get(&name) {
                    if let Some((args, named)) =
                        bind_python_call_args(arguments, &func.params, scopes, source)
                    {
                        out.push(ObservedCall {
                            function: name,
                            args,
                            named,
                            receiver_expr: None,
                            receiver_class: None,
                            receiver_method: None,
                            source_label: source_label.to_string(),
                        });
                    }
                }
            }
        }
    }
}

fn collect_python_observed_calls_node(
    node: tree_sitter::Node,
    source: &[u8],
    top_level_functions: &HashMap<String, &FunctionInfo>,
    catalog: &PythonClassCatalog,
    scopes: &mut PythonScopeStack,
    source_label: &str,
    out: &mut Vec<ObservedCall>,
) {
    match node.kind() {
        "function_definition" => {
            scopes.push();
            if let Some(params) = node.child_by_field_name("parameters") {
                let mut param_names = HashSet::new();
                collect_pattern_identifiers(params, source, &mut param_names);
                for name in param_names {
                    scopes.invalidate(&name);
                }
            }
            if let Some(body) = node.child_by_field_name("body") {
                collect_python_observed_calls_node(
                    body,
                    source,
                    top_level_functions,
                    catalog,
                    scopes,
                    source_label,
                    out,
                );
            }
            scopes.pop();
            return;
        }
        "class_definition" => {
            scopes.push();
            if let Some(body) = node.child_by_field_name("body") {
                collect_python_observed_calls_node(
                    body,
                    source,
                    top_level_functions,
                    catalog,
                    scopes,
                    source_label,
                    out,
                );
            }
            scopes.pop();
            return;
        }
        "with_statement" => {
            if with_statement_expects_raises(node, source) {
                return;
            }
            let mut modified = HashSet::new();
            collect_modified_vars_in_subtree(node, source, &mut modified);
            scopes.push();
            let mut cursor = node.walk();
            for child in node.named_children(&mut cursor) {
                if child.kind() == "with_clause" {
                    let mut aliases = HashSet::new();
                    let mut clause_cursor = child.walk();
                    for item in child.named_children(&mut clause_cursor) {
                        if let Some(val) = item.child_by_field_name("value") {
                            if val.kind() == "as_pattern" {
                                collect_pattern_identifiers(val, source, &mut aliases);
                            }
                        }
                    }
                    for alias in aliases {
                        scopes.invalidate(&alias);
                    }
                } else {
                    collect_python_observed_calls_node(
                        child,
                        source,
                        top_level_functions,
                        catalog,
                        scopes,
                        source_label,
                        out,
                    );
                }
            }
            scopes.pop();
            for name in modified {
                scopes.invalidate(&name);
            }
            return;
        }
        "if_statement" | "while_statement" | "try_statement" => {
            let mut modified = HashSet::new();
            collect_modified_vars_in_subtree(node, source, &mut modified);
            let mut cursor = node.walk();
            for child in node.named_children(&mut cursor) {
                scopes.push();
                collect_python_observed_calls_node(
                    child,
                    source,
                    top_level_functions,
                    catalog,
                    scopes,
                    source_label,
                    out,
                );
                scopes.pop();
            }
            for name in modified {
                scopes.invalidate(&name);
            }
            return;
        }
        "for_statement" => {
            let mut modified = HashSet::new();
            collect_modified_vars_in_subtree(node, source, &mut modified);
            if let Some(right) = node.child_by_field_name("right") {
                collect_python_observed_calls_node(
                    right,
                    source,
                    top_level_functions,
                    catalog,
                    scopes,
                    source_label,
                    out,
                );
            }
            scopes.push();
            if let Some(left) = node.child_by_field_name("left") {
                let mut loop_vars = HashSet::new();
                collect_pattern_identifiers(left, source, &mut loop_vars);
                for name in loop_vars {
                    scopes.invalidate(&name);
                }
            }
            for name in &modified {
                scopes.invalidate(name);
            }
            if let Some(body) = node.child_by_field_name("body") {
                collect_python_observed_calls_node(
                    body,
                    source,
                    top_level_functions,
                    catalog,
                    scopes,
                    source_label,
                    out,
                );
            }
            if let Some(alt) = node.child_by_field_name("alternative") {
                collect_python_observed_calls_node(
                    alt,
                    source,
                    top_level_functions,
                    catalog,
                    scopes,
                    source_label,
                    out,
                );
            }
            scopes.pop();
            for name in modified {
                scopes.invalidate(&name);
            }
            return;
        }
        "except_clause" => {
            scopes.push();
            let mut cursor = node.walk();
            for child in node.named_children(&mut cursor) {
                if child.kind() == "as_pattern" {
                    let mut aliases = HashSet::new();
                    collect_pattern_identifiers(child, source, &mut aliases);
                    for alias in aliases {
                        scopes.invalidate(&alias);
                    }
                } else {
                    collect_python_observed_calls_node(
                        child,
                        source,
                        top_level_functions,
                        catalog,
                        scopes,
                        source_label,
                        out,
                    );
                }
            }
            scopes.pop();
            return;
        }
        "assignment" => {
            let left = node.child_by_field_name("left");
            let right = node.child_by_field_name("right");
            if let Some(rhs) = right {
                collect_python_observed_calls_node(
                    rhs,
                    source,
                    top_level_functions,
                    catalog,
                    scopes,
                    source_label,
                    out,
                );
            }
            if let (Some(lhs), Some(rhs)) = (left, right) {
                if lhs.kind() == "identifier" {
                    let name = node_text(&lhs, source);
                    if let Some(arg) = resolve_python_arg(&rhs, scopes, source) {
                        scopes.bind_literal(name, arg);
                    } else if let Some(ctor) = try_resolve_python_ctor(rhs, catalog, scopes, source)
                    {
                        scopes.bind_ctor(name, ctor);
                    } else {
                        scopes.invalidate(&name);
                    }
                } else {
                    let mut targets = HashSet::new();
                    collect_pattern_identifiers(lhs, source, &mut targets);
                    for target in targets {
                        scopes.invalidate(&target);
                    }
                }
            }
            return;
        }
        "augmented_assignment" => {
            if let Some(rhs) = node.child_by_field_name("right") {
                collect_python_observed_calls_node(
                    rhs,
                    source,
                    top_level_functions,
                    catalog,
                    scopes,
                    source_label,
                    out,
                );
            }
            if let Some(lhs) = node.child_by_field_name("left") {
                let mut targets = HashSet::new();
                collect_pattern_identifiers(lhs, source, &mut targets);
                for target in targets {
                    scopes.invalidate(&target);
                }
            }
            return;
        }
        "delete_statement" => {
            let mut targets = HashSet::new();
            let mut cursor = node.walk();
            for child in node.named_children(&mut cursor) {
                collect_pattern_identifiers(child, source, &mut targets);
            }
            for target in targets {
                scopes.invalidate(&target);
            }
            return;
        }
        "call" => {
            inspect_python_call_expression(
                node,
                source,
                top_level_functions,
                catalog,
                scopes,
                source_label,
                out,
            );
        }
        _ => {}
    }

    let mut cursor = node.walk();
    for child in node.named_children(&mut cursor) {
        collect_python_observed_calls_node(
            child,
            source,
            top_level_functions,
            catalog,
            scopes,
            source_label,
            out,
        );
    }
}

fn collect_python_observed_calls(
    code: &str,
    functions: &[FunctionInfo],
    catalog: &PythonClassCatalog,
    source_label: &str,
) -> Vec<ObservedCall> {
    let Some(mut parser) = parser_for_source_mode(SourceMode::Python) else {
        return Vec::new();
    };
    let Some(tree) = parser.parse(code, None) else {
        return Vec::new();
    };
    let mut top_level_functions: HashMap<String, &FunctionInfo> = HashMap::new();
    for func in functions {
        if !func.is_method || func.invocation_target.is_some() {
            top_level_functions.entry(func.name.clone()).or_insert(func);
        }
    }
    let mut scopes = PythonScopeStack::new();
    let mut observed = Vec::new();
    collect_python_observed_calls_node(
        tree.root_node(),
        code.as_bytes(),
        &top_level_functions,
        catalog,
        &mut scopes,
        source_label,
        &mut observed,
    );
    observed
}

fn collect_observed_calls(
    code: &str,
    language: &Language,
    source_mode: SourceMode,
    functions: &[FunctionInfo],
    python_catalog: &PythonClassCatalog,
    function_names: &HashSet<String>,
    source_label: &str,
) -> Vec<ObservedCall> {
    if matches!(language, Language::Python) {
        return collect_python_observed_calls(code, functions, python_catalog, source_label);
    }
    let Some(mut parser) = parser_for_source_mode(source_mode) else {
        return Vec::new();
    };
    let Some(tree) = parser.parse(code, None) else {
        return Vec::new();
    };
    let mut observed = Vec::new();
    collect_observed_calls_recursive(
        tree.root_node(),
        language,
        code.as_bytes(),
        function_names,
        source_label,
        &mut observed,
    );
    observed
}

pub(super) fn discover_seed_files(source_file: &str, language: &Language) -> Vec<PathBuf> {
    let source_path = Path::new(source_file);
    let Some(stem) = source_path.file_stem().and_then(|value| value.to_str()) else {
        return Vec::new();
    };
    let Some(dir) = source_path.parent() else {
        return Vec::new();
    };
    let parent = dir.parent().unwrap_or(dir);
    let mut candidates = Vec::new();
    match language {
        Language::TypeScript => {
            for name in [format!("{stem}.test.ts"), format!("{stem}.spec.ts")] {
                candidates.push(dir.join(&name));
                candidates.push(dir.join("__tests__").join(&name));
                candidates.push(parent.join("tests").join(&name));
                candidates.push(parent.join("__tests__").join(&name));
            }
        }
        Language::Python => {
            for name in [format!("test_{stem}.py"), format!("{stem}_test.py")] {
                candidates.push(dir.join(&name));
                candidates.push(dir.join("tests").join(&name));
                candidates.push(parent.join("tests").join(&name));
                candidates.push(parent.join("test").join(&name));
                candidates.push(parent.join("tests").join("unit").join(&name));
            }
        }
    }

    let mut seen = HashSet::new();
    candidates
        .into_iter()
        .filter(|path| path.is_file())
        .filter(|path| seen.insert(path.to_string_lossy().to_string()))
        .collect()
}

pub(super) fn json_value_to_literal(value: &serde_json::Value, language: &Language) -> String {
    match language {
        Language::TypeScript => serde_json::to_string(value).unwrap_or_else(|_| "null".into()),
        Language::Python => match value {
            serde_json::Value::Null => "None".into(),
            serde_json::Value::Bool(value) => {
                if *value {
                    "True".into()
                } else {
                    "False".into()
                }
            }
            serde_json::Value::Number(value) => value.to_string(),
            serde_json::Value::String(value) => {
                serde_json::to_string(value).unwrap_or_else(|_| "''".into())
            }
            serde_json::Value::Array(values) => format!(
                "[{}]",
                values
                    .iter()
                    .map(|item| json_value_to_literal(item, language))
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
            serde_json::Value::Object(values) => format!(
                "{{{}}}",
                values
                    .iter()
                    .map(|(key, item)| format!(
                        "{}: {}",
                        serde_json::to_string(key).unwrap_or_else(|_| "''".into()),
                        json_value_to_literal(item, language)
                    ))
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
        },
    }
}

fn candidate_fixture_function_name(
    source_file: &str,
    function_names: &HashSet<String>,
) -> Option<String> {
    let stem = Path::new(source_file)
        .file_stem()
        .and_then(|value| value.to_str())?;
    if function_names.contains(stem) {
        return Some(stem.to_string());
    }
    if function_names.len() == 1 {
        return function_names.iter().next().cloned();
    }
    None
}

fn fixture_json_paths(source_file: &str, project_dir: Option<&str>) -> Vec<PathBuf> {
    let source_path = Path::new(source_file);
    let Some(stem) = source_path.file_stem().and_then(|value| value.to_str()) else {
        return Vec::new();
    };
    let Some(source_dir) = source_path.parent() else {
        return Vec::new();
    };
    let parent = source_dir.parent().unwrap_or(source_dir);
    let filename = format!("{stem}.json");
    let mut candidates = vec![
        source_dir.join(&filename),
        source_dir.join("fixtures").join(&filename),
        source_dir.join("examples").join(&filename),
        source_dir.join("tests").join(&filename),
        parent.join("fixtures").join(&filename),
        parent.join("examples").join(&filename),
        parent.join("tests").join(&filename),
    ];

    if let Some(project_dir) = project_dir {
        let root = Path::new(project_dir);
        let mut stack = vec![root.to_path_buf()];
        while let Some(dir) = stack.pop() {
            let Ok(entries) = std::fs::read_dir(&dir) else {
                continue;
            };
            for entry in entries.flatten() {
                let path = entry.path();
                if path.is_dir() {
                    if !is_ignored_project_seed_dir(&path) {
                        stack.push(path);
                    }
                    continue;
                }
                if path.file_name().and_then(|value| value.to_str()) == Some(filename.as_str()) {
                    candidates.push(path);
                }
            }
        }
    }

    let mut seen = HashSet::new();
    candidates
        .into_iter()
        .filter(|path| path.is_file())
        .filter(|path| path.metadata().map(|meta| meta.len()).unwrap_or(0) <= 512 * 1024)
        .filter(|path| seen.insert(path.to_string_lossy().to_string()))
        .collect()
}

fn display_fixture_path(path: &Path, project_dir: Option<&str>) -> PathBuf {
    let Some(project_dir) = project_dir else {
        return path.to_path_buf();
    };
    let root = Path::new(project_dir);
    let Some(canonical_root) = std::fs::canonicalize(root).ok() else {
        return path.to_path_buf();
    };
    let Some(relative) = path.strip_prefix(&canonical_root).ok() else {
        return path.to_path_buf();
    };
    root.join(relative)
}
pub(super) fn display_seed_source_label(
    label: &str,
    source_file: Option<&str>,
    project_dir: Option<&str>,
) -> String {
    let path = Path::new(label);
    if !path.is_absolute() {
        return label.to_string();
    }
    let Some(root) = project_dir.map(PathBuf::from).or_else(|| {
        source_file.and_then(|source| {
            Path::new(source)
                .parent()
                .and_then(Path::parent)
                .map(Path::to_path_buf)
        })
    }) else {
        return label.to_string();
    };
    let display_root = if root.is_absolute() {
        root
    } else if let Ok(cwd) = std::env::current_dir() {
        cwd.join(&root)
    } else {
        root
    };
    let Ok(canonical_root) = std::fs::canonicalize(&display_root) else {
        return label.to_string();
    };
    let Ok(relative) = path.strip_prefix(canonical_root) else {
        return label.to_string();
    };
    display_root.join(relative).to_string_lossy().into_owned()
}

#[derive(Debug, Clone)]
pub(super) struct JsonFixtureRow {
    pub(super) function: String,
    pub(super) args: Vec<serde_json::Value>,
    pub(super) expected: serde_json::Value,
    pub(super) source_file: String,
    pub(super) line: usize,
}

pub(super) fn json_fixture_rows(
    source_file: &str,
    project_dir: Option<&str>,
    function_names: &HashSet<String>,
) -> Vec<JsonFixtureRow> {
    let Some(function) = candidate_fixture_function_name(source_file, function_names) else {
        return Vec::new();
    };
    let mut rows = Vec::new();
    let mut seen_rows = HashSet::new();
    for path in fixture_json_paths(source_file, project_dir) {
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        for (line_index, line) in text.lines().enumerate() {
            let line = line.trim();
            if line.is_empty() {
                continue;
            }
            let Ok(value) = serde_json::from_str::<serde_json::Value>(line) else {
                continue;
            };
            let serde_json::Value::Array(mut row) = value else {
                continue;
            };
            if row.len() != 2 || !row[0].is_array() {
                continue;
            }
            let expected = row.pop().unwrap_or(serde_json::Value::Null);
            let Some(serde_json::Value::Array(args)) = row.pop() else {
                continue;
            };
            let row_key = format!("{}:{}", function, fixture_row_key(&args, &expected));
            if !seen_rows.insert(row_key) {
                continue;
            }
            rows.push(JsonFixtureRow {
                function: function.clone(),
                args,
                expected,
                source_file: display_fixture_path(&path, project_dir)
                    .to_string_lossy()
                    .to_string(),
                line: line_index + 1,
            });
        }
    }
    rows
}

fn json_value_is_primitive_sortable(value: &serde_json::Value) -> bool {
    value.is_number() || value.is_string() || value.is_boolean()
}

fn json_array_is_sorted_primitive(values: &[serde_json::Value]) -> bool {
    if values.is_empty() {
        return true;
    }
    if values.iter().all(serde_json::Value::is_number) {
        let nums = values
            .iter()
            .filter_map(serde_json::Value::as_f64)
            .collect::<Vec<_>>();
        return nums.len() == values.len()
            && nums
                .windows(2)
                .all(|pair| pair[0].is_finite() && pair[1].is_finite() && pair[0] <= pair[1]);
    }
    if values.iter().all(serde_json::Value::is_string) {
        let strings = values
            .iter()
            .filter_map(serde_json::Value::as_str)
            .collect::<Vec<_>>();
        return strings.windows(2).all(|pair| pair[0] <= pair[1]);
    }
    if values
        .iter()
        .any(|value| !json_value_is_primitive_sortable(value))
    {
        return false;
    }
    let mut rendered = values
        .iter()
        .map(|value| serde_json::to_string(value).unwrap_or_default())
        .collect::<Vec<_>>();
    let original = rendered.clone();
    rendered.sort();
    original == rendered
}

fn json_multiset_key(value: &serde_json::Value) -> String {
    serde_json::to_string(value).unwrap_or_else(|_| "null".into())
}

fn json_arrays_same_multiset(left: &[serde_json::Value], right: &[serde_json::Value]) -> bool {
    let mut counts: HashMap<String, isize> = HashMap::new();
    for value in left {
        *counts.entry(json_multiset_key(value)).or_default() += 1;
    }
    for value in right {
        let entry = counts.entry(json_multiset_key(value)).or_default();
        *entry -= 1;
    }
    counts.values().all(|count| *count == 0)
}

fn json_sequence_is_palindrome(value: &serde_json::Value) -> bool {
    match value {
        serde_json::Value::Array(values) => {
            values.len() > 1 && values.iter().eq(values.iter().rev())
        }
        serde_json::Value::String(value) => {
            value.len() > 1 && value.chars().eq(value.chars().rev())
        }
        _ => false,
    }
}

const MIN_FIXTURE_PROPERTY_SUPPORT: usize = 2;

fn fixture_row_key(args: &[serde_json::Value], expected: &serde_json::Value) -> String {
    let args = serde_json::to_string(args).unwrap_or_else(|_| "[]".into());
    let expected = serde_json::to_string(expected).unwrap_or_else(|_| "null".into());
    format!("{args}=>{expected}")
}

fn fixture_property_support_count<F>(
    rows: &[(Vec<serde_json::Value>, serde_json::Value)],
    predicate: F,
) -> usize
where
    F: Fn(&[serde_json::Value], &serde_json::Value) -> bool,
{
    let mut seen = HashSet::new();
    for (args, expected) in rows {
        if predicate(args, expected) {
            seen.insert(fixture_row_key(args, expected));
        }
    }
    seen.len()
}

fn fixture_property_has_support<F>(
    rows: &[(Vec<serde_json::Value>, serde_json::Value)],
    predicate: F,
) -> bool
where
    F: Fn(&[serde_json::Value], &serde_json::Value) -> bool,
{
    fixture_property_support_count(rows, predicate) >= MIN_FIXTURE_PROPERTY_SUPPORT
}

pub(super) fn infer_fixture_properties(rows: &[JsonFixtureRow]) -> HashMap<String, Vec<String>> {
    let mut grouped: HashMap<String, Vec<(Vec<serde_json::Value>, serde_json::Value)>> =
        HashMap::new();
    for row in rows {
        grouped
            .entry(row.function.clone())
            .or_default()
            .push((row.args.clone(), row.expected.clone()));
    }

    let mut inferred = HashMap::new();
    for (function, rows) in grouped {
        if rows.is_empty() {
            continue;
        }
        let mut properties = Vec::new();
        let sorted_output = |_: &[serde_json::Value], expected: &serde_json::Value| {
            expected
                .as_array()
                .is_some_and(|values| json_array_is_sorted_primitive(values))
        };
        let nontrivial_sorted_output =
            |args: &[serde_json::Value], expected: &serde_json::Value| {
                sorted_output(args, expected)
                    && expected.as_array().is_some_and(|values| values.len() >= 2)
            };
        if rows
            .iter()
            .all(|(args, expected)| sorted_output(args, expected))
            && fixture_property_has_support(&rows, nontrivial_sorted_output)
        {
            properties.push("sorted".to_string());
        }

        let permutation_output = |args: &[serde_json::Value], expected: &serde_json::Value| {
            let Some(input) = args.first().and_then(|value| value.as_array()) else {
                return false;
            };
            let Some(output) = expected.as_array() else {
                return false;
            };
            json_arrays_same_multiset(input, output)
        };
        let nontrivial_permutation_output =
            |args: &[serde_json::Value], expected: &serde_json::Value| {
                let Some(input) = args.first().and_then(|value| value.as_array()) else {
                    return false;
                };
                let Some(output) = expected.as_array() else {
                    return false;
                };
                input.len() >= 2 && output.len() >= 2 && json_arrays_same_multiset(input, output)
            };
        if rows
            .iter()
            .all(|(args, expected)| permutation_output(args, expected))
            && fixture_property_has_support(&rows, nontrivial_permutation_output)
        {
            properties.push("permutation".to_string());
        }

        let nonnegative_output = |_: &[serde_json::Value], expected: &serde_json::Value| {
            expected
                .as_f64()
                .is_some_and(|value| value >= 0.0 && value.is_finite())
        };
        if rows
            .iter()
            .all(|(args, expected)| nonnegative_output(args, expected))
            && fixture_property_has_support(&rows, nonnegative_output)
            && rows.iter().any(|(_, expected)| {
                expected
                    .as_f64()
                    .is_some_and(|value| value > 0.0 && value.is_finite())
            })
        {
            properties.push("nonneg".to_string());
        }

        let palindrome_output = |_: &[serde_json::Value], expected: &serde_json::Value| {
            json_sequence_is_palindrome(expected)
        };
        if function.to_lowercase().contains("palindrome")
            && rows
                .iter()
                .all(|(args, expected)| palindrome_output(args, expected))
            && fixture_property_has_support(&rows, palindrome_output)
        {
            properties.push("palindrome".to_string());
        }
        if !properties.is_empty() {
            inferred.insert(function, properties);
        }
    }
    inferred
}

pub(super) fn apply_inferred_properties(
    functions: &mut [FunctionInfo],
    inferred: &HashMap<String, Vec<String>>,
) {
    for function in functions {
        let Some(properties) = inferred.get(&function.name) else {
            continue;
        };
        for property in properties {
            if !function
                .declared_properties
                .iter()
                .any(|existing| existing == property)
            {
                function.declared_properties.push(property.clone());
            }
        }
    }
}

const QUERY_NESTED_BRACKETS_PROPERTY: &str = "query_nested_brackets";
const SAME_VALUE_ZERO_PROPERTY: &str = "same_value_zero";
const PEP440_VERSION_ORDERING_PROPERTY: &str = "pep440_version_ordering";
const PEP440_SPECIFIER_MEMBERSHIP_PROPERTY: &str = "pep440_specifier_membership";
const PEP440_FILTER_PRERELEASE_PROPERTY: &str = "pep440_filter_prerelease";
const COOKIE_VALUE_QUOTE_PROPERTY: &str = "cookie_value_quote";
const COOKIE_HEADER_QUOTE_PROPERTY: &str = "cookie_header_quote";
const HTTP_REQUEST_METADATA_PROPERTY: &str = "http_request_metadata";
const HTTP_RESPONSE_HELPERS_PROPERTY: &str = "http_response_helpers";
const HTTP_STATIC_FILE_MIDDLEWARE_PROPERTY: &str = "http_static_file_middleware";

fn push_inferred_property(
    inferred: &mut HashMap<String, Vec<String>>,
    function: &str,
    property: &str,
) {
    let properties = inferred.entry(function.to_string()).or_default();
    if !properties.iter().any(|existing| existing == property) {
        properties.push(property.to_string());
    }
}

fn ts_annotation_is_string_like(type_annotation: Option<&str>) -> bool {
    type_annotation
        .map(str::trim)
        .is_some_and(|value| value == "string" || value == "str")
}

fn ts_annotation_is_structured_or_unknown(type_annotation: Option<&str>) -> bool {
    let Some(value) = type_annotation.map(str::trim) else {
        return true;
    };
    matches!(value, "unknown" | "any" | "object")
        || value.starts_with("Record<")
        || value.starts_with("dict[")
        || value.starts_with("Dict[")
        || value.starts_with('{')
}

fn ts_annotation_is_mapping_like(type_annotation: Option<&str>) -> bool {
    let Some(value) = type_annotation.map(str::trim) else {
        return false;
    };
    value.starts_with("Record<")
        || value.starts_with("dict[")
        || value.starts_with("Dict[")
        || value.starts_with('{')
}

fn function_can_accept_query_nested_context(func: &FunctionInfo) -> bool {
    let lower = func.name.to_lowercase();
    let query_name_context = lower.contains("query") || lower.contains("urlencoded");
    if !query_name_context {
        return false;
    }

    let first_param_type = func
        .params
        .iter()
        .find(|param| !param.is_variadic())
        .and_then(|param| param.type_annotation.as_deref());
    let return_type = func.return_type.as_deref();

    let parse_like = (lower.contains("parse") || lower.contains("decode"))
        && ts_annotation_is_string_like(first_param_type)
        && ts_annotation_is_structured_or_unknown(return_type);
    let stringify_like = [
        "stringify",
        "serialize",
        "serialise",
        "canonical",
        "canonicalize",
    ]
    .iter()
    .any(|cue| lower.contains(cue))
        && ts_annotation_is_mapping_like(first_param_type)
        && ts_annotation_is_string_like(return_type);

    parse_like || stringify_like
}

fn text_suggests_query_nested_brackets_contract(text: &str) -> bool {
    let lower = text.to_lowercase();
    let query_context = lower.contains("query")
        || lower.contains("query-string")
        || lower.contains("query string")
        || lower.contains("qs.")
        || lower.contains("urlencoded")
        || lower.contains("url-encoded")
        || lower.contains("urlsearchparams")
        || lower.contains("bracket notation")
        || lower.contains("form parsing")
        || lower.contains("form parser")
        || lower.contains("form body")
        || lower.contains("body parsing")
        || lower.contains("body parser");
    let nested_context = [
        "bracket notation",
        "extended parsing",
        "extended parser",
        "extended urlencoded",
        "nested query",
        "nested queries",
        "nested object",
        "nested objects",
        "nested array",
        "nested arrays",
        "nested form",
        "nested forms",
        "nested collection",
        "nested collections",
        "object-plus-array",
        "larger arrays",
        "arrays of objects",
        "duplicate nested",
        "[] suffix",
        "[tags][]",
        "filter[",
        "%5b",
    ]
    .iter()
    .any(|cue| lower.contains(cue));
    query_context && nested_context
}

fn function_can_accept_http_request_metadata_context(func: &FunctionInfo) -> bool {
    let lower = func.name.to_lowercase();
    if !(lower.contains("request") && (lower.contains("decorate") || lower.contains("metadata"))) {
        return false;
    }
    func.params
        .first()
        .and_then(|param| param.type_annotation.as_deref())
        .map(|annotation| {
            let lower = annotation.to_lowercase();
            lower.contains("request") || lower.contains("req")
        })
        .unwrap_or(false)
}

fn text_suggests_http_request_metadata_contract(text: &str) -> bool {
    let lower = text.to_lowercase();
    let request_context = lower.contains("request metadata")
        || lower.contains("request introspection")
        || lower.contains("request decoration")
        || lower.contains("request helpers")
        || lower.contains("req.get")
        || lower.contains("req.header")
        || lower.contains("req.xhr");
    let behavior_context = [
        "header lookup",
        "xhr detection",
        "trust proxy",
        "forwarded-proto",
        "x-forwarded-proto",
        "protocol",
        "secure",
        "query-parser request decoration",
    ]
    .iter()
    .any(|cue| lower.contains(cue));
    request_context && behavior_context
}

fn function_can_accept_http_response_helpers_context(func: &FunctionInfo) -> bool {
    let lower = func.name.to_lowercase();
    if !(lower.contains("response") && (lower.contains("decorate") || lower.contains("helper"))) {
        return false;
    }
    func.params
        .first()
        .and_then(|param| param.type_annotation.as_deref())
        .map(|annotation| annotation.to_lowercase().contains("response"))
        .unwrap_or(false)
}

fn text_suggests_http_response_helpers_contract(text: &str) -> bool {
    let lower = text.to_lowercase();
    let response_context = lower.contains("response header")
        || lower.contains("response helper")
        || lower.contains("response metadata")
        || lower.contains("status helpers")
        || lower.contains("sendstatus")
        || lower.contains("res.location")
        || lower.contains("res.vary");
    let behavior_context = [
        "location",
        "link header",
        "vary",
        "sendstatus",
        "status helper",
        "empty response body",
        "header composition",
    ]
    .iter()
    .any(|cue| lower.contains(cue));
    response_context && behavior_context
}

fn function_can_accept_http_static_file_context(func: &FunctionInfo) -> bool {
    let lower = func.name.to_lowercase();
    if !(lower.contains("static") && (lower.contains("middleware") || lower.contains("serve"))) {
        return false;
    }
    let first_param_is_root = func
        .params
        .first()
        .and_then(|param| param.type_annotation.as_deref())
        .map(|annotation| annotation.trim() == "string" || annotation.trim() == "str")
        .unwrap_or(false);
    let returns_handler = func
        .return_type
        .as_deref()
        .map(|annotation| {
            let lower = annotation.to_lowercase();
            lower.contains("handler") || lower.contains("middleware") || lower.contains("function")
        })
        .unwrap_or(false);
    first_param_is_root && returns_handler
}

fn text_suggests_http_static_file_contract(text: &str) -> bool {
    let lower = text.to_lowercase();
    let static_context = lower.contains("static-file")
        || lower.contains("static file")
        || lower.contains("static serving")
        || lower.contains("static-file wrapper")
        || lower.contains("static root");
    let file_context = [
        "serve known files",
        "serving a known static file",
        "serving an existing file",
        "serve an existing file",
        "serve known file",
        "static/",
        "hello.txt",
    ]
    .iter()
    .any(|cue| lower.contains(cue));
    static_context && file_context
}

fn text_suggests_same_value_zero_contract(text: &str) -> bool {
    let lower = text.to_lowercase();
    lower.contains("samevaluezero")
        || lower.contains("same value zero")
        || lower.contains("same_value_zero")
}

fn text_suggests_pep440_context(text: &str) -> bool {
    let lower = text.to_lowercase();
    lower.contains("pep 440")
        || lower.contains("pep440")
        || lower.contains("pypa/packaging")
        || lower.contains("packaging.version")
        || lower.contains("packaging specifier")
}

fn text_suggests_pep440_version_ordering(text: &str) -> bool {
    let lower = text.to_lowercase();
    text_suggests_pep440_context(text)
        && (lower.contains("version-ordering")
            || lower.contains("version ordering")
            || lower.contains("compare_versions")
            || lower.contains("test_version.py")
            || (lower.contains("dev releases") && lower.contains("post releases")))
}

fn text_suggests_pep440_specifier_membership(text: &str) -> bool {
    let lower = text.to_lowercase();
    text_suggests_pep440_context(text)
        && (lower.contains("specifier-set")
            || lower.contains("specifier behavior")
            || lower.contains("allows(version")
            || lower.contains("compatible release")
            || lower.contains("~="))
}

fn text_suggests_pep440_filter_prerelease(text: &str) -> bool {
    let lower = text.to_lowercase();
    text_suggests_pep440_context(text)
        && (lower.contains("specifier.filter")
            || lower.contains("filter_versions")
            || lower.contains("prerelease fallback")
            || lower.contains("only matching candidates"))
}

fn source_suggests_cookie_quote_context(source_file: &str, source_text: Option<&str>) -> bool {
    let path = source_file.replace('\\', "/").to_lowercase();
    if path.contains("cookie") || path.ends_with("/_quote.py") || path.ends_with("/quote.py") {
        return true;
    }
    let Some(text) = source_text else {
        return false;
    };
    let lower = text.to_lowercase();
    lower.contains("cookie") && lower.contains("quote")
}

fn push_context_dir_candidates(dir: &Path, candidates: &mut Vec<PathBuf>) {
    for name in [
        "README.md",
        "readme.md",
        "UPSTREAM_NOTES.md",
        "CONTRACT.md",
        "contract.md",
        "API.md",
        "api.md",
    ] {
        candidates.push(dir.join(name));
    }

    let docs = dir.join("docs");
    for name in ["README.md", "readme.md", "CONTRACT.md", "contract.md"] {
        candidates.push(docs.join(name));
    }

    if let Ok(entries) = std::fs::read_dir(dir) {
        for entry in entries.flatten().take(40) {
            let path = entry.path();
            if path.extension().and_then(|value| value.to_str()) == Some("md") {
                candidates.push(path);
            }
        }
    }
}

fn discover_context_contract_files(source_file: &str, project_dir: Option<&str>) -> Vec<PathBuf> {
    let source_path = Path::new(source_file);
    let mut dirs = Vec::new();
    if let Some(dir) = source_path.parent() {
        dirs.push(dir.to_path_buf());
        if let Some(parent) = dir.parent() {
            dirs.push(parent.to_path_buf());
        }
    }
    if let Some(root) = project_dir {
        dirs.push(PathBuf::from(root));
    }

    let mut candidates = Vec::new();
    for dir in dirs {
        push_context_dir_candidates(&dir, &mut candidates);
    }

    let mut seen = HashSet::new();
    candidates
        .into_iter()
        .filter(|path| path.is_file())
        .filter(|path| path.metadata().map(|meta| meta.len()).unwrap_or(0) <= 256 * 1024)
        .filter(|path| seen.insert(path.to_string_lossy().to_string()))
        .collect()
}

pub(super) fn infer_context_properties(
    source_file: &str,
    project_dir: Option<&str>,
    functions: &[FunctionInfo],
) -> HashMap<String, Vec<String>> {
    let query_candidates: Vec<&FunctionInfo> = functions
        .iter()
        .filter(|func| function_can_accept_query_nested_context(func))
        .collect();
    let request_metadata_candidates: Vec<&FunctionInfo> = functions
        .iter()
        .filter(|func| function_can_accept_http_request_metadata_context(func))
        .collect();
    let response_helper_candidates: Vec<&FunctionInfo> = functions
        .iter()
        .filter(|func| function_can_accept_http_response_helpers_context(func))
        .collect();
    let static_file_candidates: Vec<&FunctionInfo> = functions
        .iter()
        .filter(|func| function_can_accept_http_static_file_context(func))
        .collect();
    let source_text = std::fs::read_to_string(source_file).ok();
    let has_pep440_candidate = functions.iter().any(|func| {
        let lower = func.name.to_lowercase();
        (lower.contains("compare") && lower.contains("version"))
            || lower == "allows"
            || (lower.contains("filter") && lower.contains("version"))
    });
    if query_candidates.is_empty()
        && request_metadata_candidates.is_empty()
        && response_helper_candidates.is_empty()
        && static_file_candidates.is_empty()
        && !functions.iter().any(|func| {
            func.name
                .to_lowercase()
                .replace(['_', '-'], "")
                .contains("samevaluezero")
        })
        && !has_pep440_candidate
        && !source_suggests_cookie_quote_context(source_file, source_text.as_deref())
    {
        return HashMap::new();
    }

    let mut inferred = HashMap::new();
    if source_suggests_cookie_quote_context(source_file, source_text.as_deref()) {
        for func in functions {
            match func.name.as_str() {
                "format_cookie_value" => {
                    push_inferred_property(&mut inferred, &func.name, COOKIE_VALUE_QUOTE_PROPERTY)
                }
                "build_cookie_header" => {
                    push_inferred_property(&mut inferred, &func.name, COOKIE_HEADER_QUOTE_PROPERTY)
                }
                _ => {}
            }
        }
    }
    for path in discover_context_contract_files(source_file, project_dir) {
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        let lower = text.to_lowercase();
        if text_suggests_query_nested_brackets_contract(&text) {
            for func in &query_candidates {
                let function_mentioned = lower.contains(&func.name.to_lowercase());
                if function_mentioned || query_candidates.len() == 1 {
                    push_inferred_property(
                        &mut inferred,
                        &func.name,
                        QUERY_NESTED_BRACKETS_PROPERTY,
                    );
                }
            }
        }
        if text_suggests_http_request_metadata_contract(&text) {
            for func in &request_metadata_candidates {
                let function_mentioned = lower.contains(&func.name.to_lowercase());
                if function_mentioned || request_metadata_candidates.len() == 1 {
                    push_inferred_property(
                        &mut inferred,
                        &func.name,
                        HTTP_REQUEST_METADATA_PROPERTY,
                    );
                }
            }
        }
        if text_suggests_http_response_helpers_contract(&text) {
            for func in &response_helper_candidates {
                let function_mentioned = lower.contains(&func.name.to_lowercase());
                if function_mentioned || response_helper_candidates.len() == 1 {
                    push_inferred_property(
                        &mut inferred,
                        &func.name,
                        HTTP_RESPONSE_HELPERS_PROPERTY,
                    );
                }
            }
        }
        if text_suggests_http_static_file_contract(&text) {
            for func in &static_file_candidates {
                let function_mentioned = lower.contains(&func.name.to_lowercase());
                if function_mentioned || static_file_candidates.len() == 1 {
                    push_inferred_property(
                        &mut inferred,
                        &func.name,
                        HTTP_STATIC_FILE_MIDDLEWARE_PROPERTY,
                    );
                }
            }
        }
        if text_suggests_same_value_zero_contract(&text) {
            for func in functions {
                let normalized_name = func.name.to_lowercase().replace(['_', '-'], "");
                if normalized_name.contains("samevaluezero") {
                    push_inferred_property(&mut inferred, &func.name, SAME_VALUE_ZERO_PROPERTY);
                }
            }
        }
        if text_suggests_pep440_version_ordering(&text) {
            for func in functions {
                let lower = func.name.to_lowercase();
                if lower.contains("compare") && lower.contains("version") {
                    push_inferred_property(
                        &mut inferred,
                        &func.name,
                        PEP440_VERSION_ORDERING_PROPERTY,
                    );
                }
            }
        }
        if text_suggests_pep440_specifier_membership(&text) {
            for func in functions {
                let lower = func.name.to_lowercase();
                if lower == "allows" || (lower.contains("allow") && lower.contains("specifier")) {
                    push_inferred_property(
                        &mut inferred,
                        &func.name,
                        PEP440_SPECIFIER_MEMBERSHIP_PROPERTY,
                    );
                }
            }
        }
        if text_suggests_pep440_filter_prerelease(&text) {
            for func in functions {
                let lower = func.name.to_lowercase();
                if lower.contains("filter") && lower.contains("version") {
                    push_inferred_property(
                        &mut inferred,
                        &func.name,
                        PEP440_FILTER_PRERELEASE_PROPERTY,
                    );
                }
            }
        }
    }
    inferred
}

fn is_ignored_project_seed_dir(path: &Path) -> bool {
    path.file_name()
        .and_then(|value| value.to_str())
        .is_some_and(|name| {
            matches!(
                name,
                ".git"
                    | ".hg"
                    | ".svn"
                    | "node_modules"
                    | "target"
                    | "dist"
                    | "build"
                    | "coverage"
                    | "__pycache__"
                    | ".venv"
                    | "venv"
            )
        })
}

fn is_probably_test_seed_file(path: &Path) -> bool {
    let normalized = path.to_string_lossy().replace('\\', "/");
    if normalized.contains("/tests/")
        || normalized.contains("/__tests__/")
        || normalized.contains("/test/")
    {
        return true;
    }
    path.file_name()
        .and_then(|value| value.to_str())
        .is_some_and(|name| {
            name.starts_with("test_")
                || name.ends_with("_test.py")
                || name.contains(".test.")
                || name.contains(".spec.")
        })
}

fn is_supported_project_seed_file(path: &Path, language: &Language) -> bool {
    match language {
        Language::TypeScript => {
            path.extension().and_then(|value| value.to_str()) == Some("ts")
                && !path
                    .file_name()
                    .and_then(|value| value.to_str())
                    .is_some_and(|name| name.ends_with(".d.ts"))
        }
        Language::Python => path.extension().and_then(|value| value.to_str()) == Some("py"),
    }
}

fn discover_project_seed_files(
    source_file: &str,
    project_dir: Option<&str>,
    language: &Language,
) -> Vec<PathBuf> {
    let source_path = Path::new(source_file);
    let root = project_dir
        .map(PathBuf::from)
        .or_else(|| source_path.parent().map(Path::to_path_buf));
    let Some(root) = root else {
        return Vec::new();
    };

    let source_canonical = source_path.canonicalize().ok();
    let mut stack = vec![root];
    let mut candidates = Vec::new();

    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                if !is_ignored_project_seed_dir(&path) {
                    stack.push(path);
                }
                continue;
            }
            if candidates.len() >= 80 {
                continue;
            }
            if !is_supported_project_seed_file(&path, language) || is_probably_test_seed_file(&path)
            {
                continue;
            }
            if path.metadata().map(|meta| meta.len()).unwrap_or(0) > 256 * 1024 {
                continue;
            }
            if source_canonical
                .as_ref()
                .is_some_and(|source| path.canonicalize().ok().as_ref() == Some(source))
            {
                continue;
            }
            candidates.push(path);
        }
    }

    candidates.sort();
    candidates
}

fn source_mode_for_seed_file(language: &Language, path: Option<&str>) -> SourceMode {
    if matches!(language, Language::Python) {
        return SourceMode::Python;
    }
    match path
        .and_then(|value| Path::new(value).extension())
        .and_then(|extension| extension.to_str())
        .map(|extension| extension.to_ascii_lowercase())
        .as_deref()
    {
        Some("tsx") | Some("jsx") => SourceMode::Tsx,
        _ => SourceMode::TypeScript,
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn collect_seed_observations(
    code: &str,
    language: &Language,
    source_mode: SourceMode,
    functions: &[FunctionInfo],
    python_catalog: &PythonClassCatalog,
    source_file: Option<&str>,
    project_dir: Option<&str>,
    explicit_test_code: Option<&str>,
    explicit_test_file: Option<&str>,
    auto_seed: bool,
) -> Vec<ObservedCall> {
    let function_names: HashSet<String> = functions.iter().map(|func| func.name.clone()).collect();
    let mut observed = Vec::new();

    let primary_label = source_file.unwrap_or("<source>");
    observed.extend(collect_observed_calls(
        code,
        language,
        source_mode,
        functions,
        python_catalog,
        &function_names,
        primary_label,
    ));

    if let Some(test_code) = explicit_test_code {
        observed.extend(collect_observed_calls(
            test_code,
            language,
            source_mode_for_seed_file(language, explicit_test_file),
            functions,
            python_catalog,
            &function_names,
            explicit_test_file.unwrap_or("<explicit-test>"),
        ));
    } else if auto_seed {
        if let Some(source_file) = source_file {
            for path in discover_seed_files(source_file, language) {
                if let Ok(test_code) = std::fs::read_to_string(&path) {
                    observed.extend(collect_observed_calls(
                        &test_code,
                        language,
                        source_mode_for_seed_file(language, path.to_str()),
                        functions,
                        python_catalog,
                        &function_names,
                        &path.to_string_lossy(),
                    ));
                }
            }
        }
    }

    if auto_seed {
        if let Some(source_file) = source_file {
            for path in discover_project_seed_files(source_file, project_dir, language) {
                if let Ok(context_code) = std::fs::read_to_string(&path) {
                    observed.extend(collect_observed_calls(
                        &context_code,
                        language,
                        source_mode_for_seed_file(language, path.to_str()),
                        functions,
                        python_catalog,
                        &function_names,
                        &path.to_string_lossy(),
                    ));
                }
            }
        }
    }

    observed
}

pub(super) fn seed_sources(observed_calls: &[ObservedCall]) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut sources = Vec::new();
    for observed in observed_calls {
        if seen.insert(observed.source_label.clone()) {
            sources.push(observed.source_label.clone());
        }
    }
    sources
}

pub(super) struct SeededVerificationPlan {
    pub(super) functions_to_fuzz: Vec<FunctionInfo>,
    pub(super) all_classes: Vec<ClassInfo>,
    pub(super) all_aliases: Vec<TypeAliasInfo>,
    pub(super) observed_calls: Vec<ObservedCall>,
    pub(super) seed_sources: Vec<String>,
    pub(super) inferred_fixture_properties: HashMap<String, Vec<String>>,
    pub(super) inferred_context_properties: HashMap<String, Vec<String>>,
    pub(super) verification_plan: VerificationPlan,
    pub(super) context_dependent_surfaces: HashSet<String>,
    pub(super) corpus_path: Option<PathBuf>,
    pub(super) persistent_corpus: PersistentCorpus,
    pub(super) corpus_loaded_count: usize,
    pub(super) seed_input_count: usize,
    pub(super) seeded_function_count: usize,
}

#[allow(clippy::too_many_arguments)]
pub(super) fn build_seeded_verification_plan(
    code: &str,
    language: &Language,
    analysis: &AnalysisResult,
    verification_context: &VerificationContext,
    opts: &VerifyOptions<'_>,
    candidate_project_dir: &str,
    candidate_source_file: Option<&str>,
    effective_test_code: Option<&str>,
    candidate_test_source_file: Option<&str>,
) -> SeededVerificationPlan {
    let mut functions_to_fuzz: Vec<FunctionInfo> = if let Some(diff_str) = opts.diff {
        let changed_ranges = candidate_source_file
            .map(|path| diff::parse_changed_lines_for_file(diff_str, path))
            .unwrap_or_else(|| diff::parse_changed_lines(diff_str));
        analyze::filter_changed_functions(analysis, &changed_ranges)
    } else {
        analysis.functions.clone()
    };
    // A diff selects execution owners, not fragments of their declaration
    // context. An edited factory still needs unchanged nested signatures
    // to exercise its returned actions. Keep those declarations available
    // without admitting unrelated top-level functions to the campaign.
    let nested_context = analysis
        .functions
        .iter()
        .filter(|nested| {
            nested.is_nested
                && functions_to_fuzz.iter().any(|owner| {
                    !owner.is_nested
                        && owner.line <= nested.line
                        && owner.end_line >= nested.end_line
                })
                && !functions_to_fuzz
                    .iter()
                    .any(|selected| selected.name == nested.name && selected.line == nested.line)
        })
        .cloned()
        .collect::<Vec<_>>();
    functions_to_fuzz.extend(nested_context);

    let mut fixture_rows = Vec::new();
    let mut inferred_fixture_properties: HashMap<String, Vec<String>> = HashMap::new();
    let mut inferred_context_properties: HashMap<String, Vec<String>> = HashMap::new();
    let mut all_classes = analysis.classes.clone();
    let mut all_aliases = analysis.aliases.clone();
    if opts.auto_seed {
        if let Some(source_file) = candidate_source_file {
            let function_names: HashSet<String> = functions_to_fuzz
                .iter()
                .map(|func| func.name.clone())
                .collect();
            let fixture_project_dir_owned = opts.project_dir.map(|project| {
                let path = Path::new(project);
                if path.is_absolute() {
                    project.to_string()
                } else {
                    verification_context
                        .candidate
                        .invocation_dir
                        .join(path)
                        .to_string_lossy()
                        .into_owned()
                }
            });
            let project_dir = fixture_project_dir_owned
                .as_deref()
                .or(Some(candidate_project_dir));
            fixture_rows = json_fixture_rows(source_file, project_dir, &function_names);
            inferred_fixture_properties = infer_fixture_properties(&fixture_rows);
            inferred_context_properties =
                infer_context_properties(source_file, project_dir, &functions_to_fuzz);
            apply_inferred_properties(&mut functions_to_fuzz, &inferred_fixture_properties);
            apply_inferred_properties(&mut functions_to_fuzz, &inferred_context_properties);
            let referenced_names = analyze::referenced_type_names_for_functions(&functions_to_fuzz);
            let imported = analyze::resolve_imported_types_for_names(
                analysis,
                source_file,
                language,
                &referenced_names,
            );
            all_classes.extend(imported.classes);
            all_aliases.extend(imported.aliases);
        }
    }

    let python_catalog = if matches!(language, Language::Python) {
        build_python_class_catalog(code, &analysis.functions, &functions_to_fuzz)
    } else {
        PythonClassCatalog::default()
    };

    let observed_calls = collect_seed_observations(
        code,
        language,
        verification_context.candidate.target_source.mode,
        &functions_to_fuzz,
        &python_catalog,
        candidate_source_file,
        Some(candidate_project_dir),
        effective_test_code,
        candidate_test_source_file,
        opts.auto_seed,
    )
    .into_iter()
    .map(|mut observed| {
        observed.source_label =
            display_seed_source_label(&observed.source_label, opts.source_file, opts.project_dir);
        observed
    })
    .collect::<Vec<_>>();

    // Synthesize receiver-bound surfaces for literal-argument Python constructor
    // receivers observed in call sites (e.g. `Obj(1, "a").method(2)`).
    let mut chosen_receiver_recipes: HashMap<String, String> = HashMap::new();
    for observed in &observed_calls {
        let (Some(recipe), Some(class_name), Some(method_name)) = (
            observed.receiver_expr.as_deref(),
            observed.receiver_class.as_deref(),
            observed.receiver_method.as_deref(),
        ) else {
            continue;
        };
        if chosen_receiver_recipes.contains_key(&observed.function)
            || functions_to_fuzz
                .iter()
                .any(|existing| existing.name == observed.function)
        {
            continue;
        }
        let Some(base_method) = python_catalog
            .classes
            .get(class_name)
            .and_then(|cls| cls.methods.get(method_name))
        else {
            continue;
        };
        let mut bound = base_method.clone();
        bound.name = observed.function.clone();
        bound.is_method = true;
        bound.is_nested = false;
        bound.is_exported = false;
        bound.invocation_target = Some(format!("{recipe}.{method_name}"));
        chosen_receiver_recipes.insert(observed.function.clone(), recipe.to_string());
        functions_to_fuzz.push(bound);
    }

    let mut seed_sources = seed_sources(&observed_calls);
    for row in &fixture_rows {
        if !seed_sources.contains(&row.source_file) {
            seed_sources.push(row.source_file.clone());
        }
    }

    let mut surface_ids: HashMap<&str, String> = HashMap::new();
    for function in &functions_to_fuzz {
        let invocable = !function.is_method || function.invocation_target.is_some();
        if invocable || !surface_ids.contains_key(function.name.as_str()) {
            surface_ids.insert(
                function.name.as_str(),
                format!("{}:{}", function.name, function.line),
            );
        }
    }
    let caller_examples = observed_calls
        .iter()
        .filter_map(|observed| {
            if let Some(recipe) = observed.receiver_expr.as_deref() {
                if chosen_receiver_recipes
                    .get(&observed.function)
                    .is_some_and(|chosen| chosen != recipe)
                {
                    return None;
                }
            }
            let target_surface_id = surface_ids.get(observed.function.as_str())?.clone();
            Some(CallerExample {
                caller: observed.source_label.clone(),
                target_surface_id,
                source_file: observed.source_label.clone(),
                line: 0,
                arguments: PlannedArguments {
                    positional: observed
                        .args
                        .iter()
                        .map(|argument| DomainLiteral {
                            expression: argument.code.clone(),
                            json_value: argument.literal_value.clone(),
                        })
                        .collect(),
                    named: observed
                        .named
                        .iter()
                        .map(|(name, argument)| {
                            (
                                name.clone(),
                                DomainLiteral {
                                    expression: argument.code.clone(),
                                    json_value: argument.literal_value.clone(),
                                },
                            )
                        })
                        .collect(),
                },
                evidence: CallerEvidence::StaticSyntax,
            })
        })
        .collect::<Vec<_>>();
    let fixture_examples = fixture_rows
        .iter()
        .filter_map(|row| {
            let target_surface_id = surface_ids.get(row.function.as_str())?.clone();
            Some(FixtureExample {
                target_surface_id,
                source_file: row.source_file.clone(),
                line: row.line,
                arguments: PlannedArguments {
                    positional: row
                        .args
                        .iter()
                        .map(|argument| DomainLiteral {
                            expression: json_value_to_literal(argument, language),
                            json_value: Some(argument.clone()),
                        })
                        .collect(),
                    named: BTreeMap::new(),
                },
                expected: Some(DomainLiteral {
                    expression: json_value_to_literal(&row.expected, language),
                    json_value: Some(row.expected.clone()),
                }),
            })
        })
        .collect::<Vec<_>>();

    let mut inferred_properties = Vec::new();
    for (symbol, properties) in &inferred_fixture_properties {
        let Some(surface_id) = surface_ids.get(symbol.as_str()) else {
            continue;
        };
        let fixture_source = fixture_rows.iter().find(|row| row.function == *symbol);
        for property in properties {
            inferred_properties.push(InferredProperty {
                target_surface_id: surface_id.clone(),
                contract_id: property.clone(),
                source_file: fixture_source.map(|row| row.source_file.clone()),
                line: fixture_source.map(|row| row.line),
                evidence: CallerEvidence::AuthoritativeFixture,
            });
        }
    }
    for (symbol, properties) in &inferred_context_properties {
        let Some(surface_id) = surface_ids.get(symbol.as_str()) else {
            continue;
        };
        for property in properties {
            inferred_properties.push(InferredProperty {
                target_surface_id: surface_id.clone(),
                contract_id: property.clone(),
                source_file: candidate_source_file.map(ToOwned::to_owned),
                line: None,
                evidence: CallerEvidence::StaticSyntax,
            });
        }
    }

    let mut verification_plan = domain::build_verification_plan(
        &functions_to_fuzz,
        &all_classes,
        &all_aliases,
        language,
        &caller_examples,
        &fixture_examples,
        &inferred_properties,
    );
    let context_dependent_surfaces = if matches!(language, Language::TypeScript) {
        react_hook_surface_ids(code, &functions_to_fuzz)
    } else {
        HashSet::new()
    };
    exclude_context_dependent_surfaces(&mut verification_plan, &context_dependent_surfaces);

    let corpus_path = persistent_corpus_path(opts.output_dir, candidate_source_file, language);
    let persistent_corpus = corpus_path
        .as_deref()
        .map(read_persistent_corpus)
        .unwrap_or_default();
    let corpus_loaded_count = persistent_corpus.values().map(Vec::len).sum::<usize>();
    verification_plan.inputs.extend(corpus_inputs(
        &persistent_corpus,
        &functions_to_fuzz,
        language,
        candidate_source_file,
    ));

    let seed_input_count = verification_plan
        .inputs
        .iter()
        .filter(|input| {
            input.sources.iter().any(|source| {
                matches!(
                    source.kind,
                    DomainSourceKind::ObservedCall | DomainSourceKind::JsonFixture
                )
            })
        })
        .count();
    let seeded_function_count = verification_plan
        .inputs
        .iter()
        .filter(|input| {
            input.sources.iter().any(|source| {
                matches!(
                    source.kind,
                    DomainSourceKind::ObservedCall | DomainSourceKind::JsonFixture
                )
            })
        })
        .map(|input| input.surface_id.as_str())
        .collect::<HashSet<_>>()
        .len();

    SeededVerificationPlan {
        functions_to_fuzz,
        all_classes,
        all_aliases,
        observed_calls,
        seed_sources,
        inferred_fixture_properties,
        inferred_context_properties,
        verification_plan,
        context_dependent_surfaces,
        corpus_path,
        persistent_corpus,
        corpus_loaded_count,
        seed_input_count,
        seeded_function_count,
    }
}
