//! TypeScript import/re-export resolution, virtual type-only import detection,
//! and barrel redirect planning for Node and isolated execution.

use std::collections::{BTreeMap, HashSet};

use crate::types::{ExecutionContext, ExecutionResult};

fn resolved_typescript_import(value: &str, source_dir: &std::path::Path) -> Option<String> {
    if !(value.starts_with("./") || value.starts_with("../"))
        || value.contains('?')
        || value.contains('#')
        || std::path::Path::new(value).extension().is_some()
    {
        return None;
    }
    let path = source_dir.join(value);
    for extension in ["ts", "tsx", "mts", "cts", "js", "jsx", "mjs", "cjs"] {
        let candidate = path.with_extension(extension);
        if candidate.is_file() {
            return Some(format!("{value}.{extension}"));
        }
    }
    for extension in ["ts", "tsx", "mts", "cts", "js", "jsx", "mjs", "cjs"] {
        if path.join(format!("index.{extension}")).is_file() {
            return Some(format!("{value}/index.{extension}"));
        }
    }
    None
}

fn typescript_runtime_identifiers(code: &str) -> HashSet<String> {
    let mut parser = tree_sitter::Parser::new();
    parser
        .set_language(&tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into())
        .expect("Failed to load TypeScript grammar");
    let Some(tree) = parser.parse(code, None) else {
        return HashSet::new();
    };
    let mut identifiers = HashSet::new();
    let mut stack = vec![tree.root_node()];
    while let Some(node) = stack.pop() {
        if matches!(
            node.kind(),
            "identifier"
                | "shorthand_property_identifier"
                | "shorthand_property_identifier_pattern"
        ) {
            let mut ancestor = node.parent();
            let mut imported = false;
            while let Some(parent) = ancestor {
                if parent.kind() == "import_statement" {
                    imported = true;
                    break;
                }
                ancestor = parent.parent();
            }
            if !imported {
                if let Ok(identifier) = node.utf8_text(code.as_bytes()) {
                    identifiers.insert(identifier.to_string());
                }
            }
        }
        let mut cursor = node.walk();
        stack.extend(node.named_children(&mut cursor));
    }
    identifiers
}

pub(super) fn typescript_virtual_type_imports(code: &str) -> BTreeMap<String, Vec<String>> {
    let mut parser = tree_sitter::Parser::new();
    parser
        .set_language(&tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into())
        .expect("Failed to load TypeScript grammar");
    let Some(tree) = parser.parse(code, None) else {
        return BTreeMap::new();
    };
    let runtime_identifiers = typescript_runtime_identifiers(code);
    let mut imports = BTreeMap::<String, Vec<String>>::new();
    let mut cursor = tree.root_node().walk();
    for statement in tree.root_node().named_children(&mut cursor) {
        if statement.kind() != "import_statement" {
            continue;
        }
        let Some(source) = statement.child_by_field_name("source") else {
            continue;
        };
        let Ok(source_text) = source.utf8_text(code.as_bytes()) else {
            continue;
        };
        let Some(specifier) = parse_quoted_path(source_text) else {
            continue;
        };
        let Ok(statement_text) = statement.utf8_text(code.as_bytes()) else {
            continue;
        };
        if statement_text.trim_start().starts_with("import type ") {
            continue;
        }

        let mut specifier_nodes = Vec::new();
        let mut stack = vec![statement];
        while let Some(node) = stack.pop() {
            if node.kind() == "import_specifier" {
                specifier_nodes.push(node);
                continue;
            }
            let mut children = node.walk();
            stack.extend(node.named_children(&mut children));
        }
        if specifier_nodes.is_empty() {
            continue;
        }

        for import_specifier in specifier_nodes {
            let Ok(import_text) = import_specifier.utf8_text(code.as_bytes()) else {
                continue;
            };
            if import_text.trim_start().starts_with("type ") {
                continue;
            }
            let mut identifiers = Vec::new();
            let mut children = import_specifier.walk();
            for child in import_specifier.named_children(&mut children) {
                if matches!(child.kind(), "identifier" | "type_identifier") {
                    if let Ok(identifier) = child.utf8_text(code.as_bytes()) {
                        identifiers.push(identifier.to_string());
                    }
                }
            }
            let Some(source_name) = identifiers.first().cloned() else {
                continue;
            };
            let local_name = identifiers.last().unwrap_or(&source_name);
            if !runtime_identifiers.contains(local_name)
                && source_name.chars().enumerate().all(|(index, character)| {
                    character == '_'
                        || character == '$'
                        || (index == 0 && character.is_ascii_alphabetic())
                        || (index > 0 && character.is_ascii_alphanumeric())
                })
            {
                imports
                    .entry(specifier.clone())
                    .or_default()
                    .push(source_name);
            }
        }
    }
    imports.retain(|_, names| !names.is_empty());
    for names in imports.values_mut() {
        names.sort();
        names.dedup();
    }
    imports
}

pub(super) fn isolated_virtual_type_import_candidates(
    context: &ExecutionContext,
) -> BTreeMap<String, Vec<String>> {
    if !matches!(
        context.target_source.mode,
        crate::types::SourceMode::TypeScript | crate::types::SourceMode::Tsx
    ) {
        return BTreeMap::new();
    }
    let Some(source_file) = context.target_source.source_file.as_deref() else {
        return BTreeMap::new();
    };
    let Ok(code) = std::fs::read_to_string(source_file) else {
        return BTreeMap::new();
    };
    typescript_virtual_type_imports(&code)
}

fn isolated_failure_source_file(
    context: &ExecutionContext,
    process: &ExecutionResult,
) -> Option<std::path::PathBuf> {
    let output = format!("{}\n{}", process.stderr, process.stdout);
    output.lines().find_map(|line| {
        ["/workspace/", "/court-jester/dependencies/"]
            .iter()
            .find_map(|prefix| {
                let start = line.find(prefix)? + prefix.len();
                let relative = line[start..].split(':').next()?;
                let relative = std::path::Path::new(relative);
                if relative.components().any(|component| {
                    matches!(
                        component,
                        std::path::Component::ParentDir | std::path::Component::RootDir
                    )
                }) {
                    return None;
                }
                let source_file = context.workspace_root.join(relative);
                source_file.is_file().then_some(source_file)
            })
    })
}

pub(super) fn isolated_failure_package_name(
    context: &ExecutionContext,
    process: &ExecutionResult,
) -> Option<String> {
    let source_file = isolated_failure_source_file(context, process)?;
    source_file
        .ancestors()
        .take_while(|directory| directory.starts_with(&context.workspace_root))
        .find_map(|directory| {
            let manifest = std::fs::read_to_string(directory.join("package.json")).ok()?;
            serde_json::from_str::<serde_json::Value>(&manifest)
                .ok()?
                .get("name")?
                .as_str()
                .map(str::to_owned)
        })
}

pub(super) fn isolated_virtual_type_import_candidate_from_failure(
    context: &ExecutionContext,
    process: &ExecutionResult,
    existing: &BTreeMap<String, BTreeMap<String, Vec<String>>>,
) -> Option<(String, String, Vec<String>)> {
    let output = format!("{}\n{}", process.stderr, process.stdout);
    let source_file = isolated_failure_source_file(context, process)?;
    if !matches!(
        source_file
            .extension()
            .and_then(|extension| extension.to_str()),
        Some("ts" | "tsx")
    ) {
        return None;
    }
    let relative = source_file
        .strip_prefix(&context.workspace_root)
        .ok()?
        .to_string_lossy()
        .replace(std::path::MAIN_SEPARATOR, "/");
    let code = std::fs::read_to_string(source_file).ok()?;
    let candidates = typescript_virtual_type_imports(&code);
    candidates.into_iter().find_map(|(specifier, names)| {
        let already_present = existing
            .get(&relative)
            .is_some_and(|imports| imports.contains_key(&specifier));
        (!already_present
            && (output.contains(&format!("'{specifier}'"))
                || output.contains(&format!("\"{specifier}\""))))
        .then(|| (relative.clone(), specifier, names))
    })
}
pub(super) fn resolve_generated_typescript_relative_imports(
    code: &str,
    source_file: Option<&std::path::Path>,
) -> String {
    let Some(source_file) = source_file else {
        return code.to_string();
    };
    let Some(source_dir) = source_file.parent() else {
        return code.to_string();
    };
    let code = code.to_string();
    let mut rewritten = String::with_capacity(code.len());
    let mut cursor = 0;
    while cursor < code.len() {
        let Some(relative_quote) = code[cursor..]
            .find(['"', '\''])
            .map(|offset| cursor + offset)
        else {
            rewritten.push_str(&code[cursor..]);
            break;
        };
        rewritten.push_str(&code[cursor..relative_quote]);
        let quote = code.as_bytes()[relative_quote] as char;
        let Some(end_offset) = code[relative_quote + 1..].find(quote) else {
            rewritten.push_str(&code[relative_quote..]);
            break;
        };
        let end = relative_quote + 1 + end_offset;
        let value = &code[relative_quote + 1..end];
        let line_start = code[..relative_quote]
            .rfind('\n')
            .map_or(0, |index| index + 1);
        let line_prefix = code[line_start..relative_quote].trim_start();
        let import_context = line_prefix.contains(" from ")
            || line_prefix.starts_with("import ")
            || line_prefix.contains("import(")
            || line_prefix.contains("require(");
        if import_context {
            if let Some(resolved) = resolved_typescript_import(value, source_dir) {
                rewritten.push(quote);
                rewritten.push_str(&resolved);
                rewritten.push(quote);
                cursor = end + 1;
                continue;
            }
        }
        rewritten.push(quote);
        rewritten.push_str(value);
        rewritten.push(quote);
        cursor = end + 1;
    }
    rewritten
}

fn parse_quoted_path(input: &str) -> Option<String> {
    let quote = input.chars().find(|c| *c == '"' || *c == '\'')?;
    let start = input.find(quote)? + 1;
    let end = start + input[start..].find(quote)?;
    Some(input[start..end].to_string())
}

fn resolve_typescript_import_file(
    source_file: &str,
    import_path: &str,
) -> Option<std::path::PathBuf> {
    let source_dir = std::path::Path::new(source_file).parent()?;
    let base = source_dir.join(import_path);

    if base.is_file() {
        return Some(base);
    }
    for ext in [
        ".ts",
        ".tsx",
        ".mts",
        ".cts",
        ".js",
        ".mjs",
        ".cjs",
        "/index.ts",
        "/index.tsx",
        "/index.mts",
        "/index.cts",
        "/index.js",
        "/index.mjs",
        "/index.cjs",
    ] {
        let candidate = std::path::PathBuf::from(format!("{}{}", base.display(), ext));
        if candidate.exists() {
            return Some(candidate);
        }
    }
    None
}

#[cfg(test)]
fn extract_typescript_named_relative_imports(code: &str) -> Vec<(String, Vec<String>)> {
    let mut imports = Vec::new();

    for statement in code.split(';') {
        let normalized = statement.replace('\n', " ");
        let trimmed = normalized.trim();
        if !trimmed.starts_with("import ") || trimmed.starts_with("import type ") {
            continue;
        }
        let (clause, from_clause) = match trimmed[7..].split_once(" from ") {
            Some(parts) => parts,
            None => continue,
        };
        let open = match clause.find('{') {
            Some(index) => index,
            None => continue,
        };
        let close = match clause.rfind('}') {
            Some(index) => index,
            None => continue,
        };
        let path = match parse_quoted_path(from_clause) {
            Some(path) if path.starts_with("./") || path.starts_with("../") => path,
            _ => continue,
        };
        let names = clause[open + 1..close]
            .split(',')
            .filter_map(|entry| {
                let entry = entry.trim();
                if entry.is_empty() {
                    return None;
                }
                let entry = entry.strip_prefix("type ").unwrap_or(entry);
                let export_name = entry
                    .split_once(" as ")
                    .map(|(name, _)| name)
                    .unwrap_or(entry)
                    .trim();
                (!export_name.is_empty()).then(|| export_name.to_string())
            })
            .collect::<Vec<_>>();
        if !names.is_empty() {
            imports.push((path, names));
        }
    }

    imports
}

#[derive(Clone, Debug)]
struct RelativeReexportSpecifier {
    source_name: String,
    exported_name: String,
    type_only: bool,
}

fn extract_typescript_named_relative_reexports(
    code: &str,
) -> Vec<(String, Vec<RelativeReexportSpecifier>)> {
    let mut reexports = Vec::new();

    for statement in code.split(';') {
        let normalized = statement.replace('\n', " ");
        let trimmed = normalized.trim();
        if !trimmed.starts_with("export ") {
            continue;
        }
        let (clause, from_clause) = match trimmed[7..].split_once(" from ") {
            Some(parts) => parts,
            None => continue,
        };
        let path = match parse_quoted_path(from_clause) {
            Some(path) if path.starts_with("./") || path.starts_with("../") => path,
            _ => continue,
        };

        let clause = clause.trim();
        let statement_type_only = clause.starts_with("type ");
        let open = match clause.find('{') {
            Some(index) => index,
            None => continue,
        };
        let close = match clause.rfind('}') {
            Some(index) => index,
            None => continue,
        };

        let specifiers = clause[open + 1..close]
            .split(',')
            .filter_map(|entry| {
                let entry = entry.trim();
                if entry.is_empty() {
                    return None;
                }
                let entry_type_only = statement_type_only || entry.starts_with("type ");
                let entry = entry.strip_prefix("type ").unwrap_or(entry).trim();
                let (source_name, exported_name) = entry
                    .split_once(" as ")
                    .map(|(source_name, exported_name)| (source_name.trim(), exported_name.trim()))
                    .unwrap_or((entry, entry));
                if source_name.is_empty() || exported_name.is_empty() {
                    return None;
                }
                Some(RelativeReexportSpecifier {
                    source_name: source_name.to_string(),
                    exported_name: exported_name.to_string(),
                    type_only: entry_type_only,
                })
            })
            .collect::<Vec<_>>();
        if !specifiers.is_empty() {
            reexports.push((path, specifiers));
        }
    }

    reexports
}

fn source_defines_runtime_export(code: &str, name: &str) -> bool {
    [
        "export const ",
        "export let ",
        "export var ",
        "export function ",
        "export class ",
        "export enum ",
    ]
    .iter()
    .any(|prefix| {
        code.lines().any(|line| {
            let Some(remainder) = line.trim_start().strip_prefix(prefix) else {
                return false;
            };
            remainder.strip_prefix(name).is_some_and(|suffix| {
                suffix
                    .chars()
                    .next()
                    .is_none_or(|character| character != '_' && !character.is_ascii_alphanumeric())
            })
        })
    })
}

pub(super) fn resolve_typescript_runtime_reexport(
    source_file: &std::path::Path,
    name: &str,
    visited: &mut HashSet<std::path::PathBuf>,
) -> Option<std::path::PathBuf> {
    let source_file = std::fs::canonicalize(source_file).ok()?;
    if !visited.insert(source_file.clone()) {
        return None;
    }
    let code = std::fs::read_to_string(&source_file).ok()?;
    if source_defines_runtime_export(&code, name) {
        return Some(source_file);
    }
    let source_text = source_file.to_str()?;

    let mut named_matches = Vec::new();
    for (import_path, specifiers) in extract_typescript_named_relative_reexports(&code) {
        for specifier in specifiers {
            if specifier.exported_name != name || specifier.type_only {
                continue;
            }
            let target = resolve_typescript_import_file(source_text, &import_path)?;
            let mut branch_visited = visited.clone();
            let resolved = resolve_typescript_runtime_reexport(
                &target,
                &specifier.source_name,
                &mut branch_visited,
            )?;
            if !named_matches.contains(&resolved) {
                named_matches.push(resolved);
            }
        }
    }
    if named_matches.len() == 1 {
        return named_matches.pop();
    }
    if !named_matches.is_empty() {
        return None;
    }

    let mut wildcard_matches = Vec::new();
    for line in code.lines() {
        let trimmed = line.trim().trim_end_matches(';');
        let Some(from_clause) = trimmed.strip_prefix("export * from ") else {
            continue;
        };
        let Some(import_path) = parse_quoted_path(from_clause) else {
            continue;
        };
        let Some(target) = resolve_typescript_import_file(source_text, &import_path) else {
            continue;
        };
        let mut branch_visited = visited.clone();
        if let Some(resolved) =
            resolve_typescript_runtime_reexport(&target, name, &mut branch_visited)
        {
            if !wildcard_matches.contains(&resolved) {
                wildcard_matches.push(resolved);
            }
        }
    }
    (wildcard_matches.len() == 1).then(|| wildcard_matches.remove(0))
}

fn relative_typescript_specifier(
    source_dir: &std::path::Path,
    target: &std::path::Path,
) -> Option<String> {
    let source_dir = std::fs::canonicalize(source_dir).ok()?;
    let target = std::fs::canonicalize(target).ok()?;
    let source_components = source_dir.components().collect::<Vec<_>>();
    let target_components = target.components().collect::<Vec<_>>();
    let shared = source_components
        .iter()
        .zip(&target_components)
        .take_while(|(left, right)| left == right)
        .count();
    let mut relative = std::path::PathBuf::new();
    for _ in shared..source_components.len() {
        relative.push("..");
    }
    for component in &target_components[shared..] {
        relative.push(component.as_os_str());
    }
    let relative = relative
        .to_string_lossy()
        .replace(std::path::MAIN_SEPARATOR, "/");
    Some(if relative.starts_with('.') {
        relative
    } else {
        format!("./{relative}")
    })
}

pub(super) fn isolated_typescript_barrel_redirects(
    context: &ExecutionContext,
) -> BTreeMap<String, String> {
    let Some(source_file) = context.target_source.source_file.as_deref() else {
        return BTreeMap::new();
    };
    let Ok(code) = std::fs::read_to_string(source_file) else {
        return BTreeMap::new();
    };
    let Some(source_dir) = source_file.parent() else {
        return BTreeMap::new();
    };
    let mut parser = tree_sitter::Parser::new();
    if parser
        .set_language(&tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into())
        .is_err()
    {
        return BTreeMap::new();
    }
    let Some(tree) = parser.parse(&code, None) else {
        return BTreeMap::new();
    };
    let mut redirects = BTreeMap::new();
    let mut cursor = tree.root_node().walk();
    for statement in tree.root_node().named_children(&mut cursor) {
        if statement.kind() != "import_statement" {
            continue;
        }
        let Ok(statement_text) = statement.utf8_text(code.as_bytes()) else {
            continue;
        };
        let Some(import_body) = statement_text.trim().strip_prefix("import ") else {
            continue;
        };
        if import_body.starts_with("type ") {
            continue;
        }
        let Some((clause, _)) = import_body.split_once(" from ") else {
            continue;
        };
        let clause = clause.trim();
        if !clause.starts_with('{') || !clause.ends_with('}') {
            continue;
        }
        let Some(source) = statement.child_by_field_name("source") else {
            continue;
        };
        let Ok(source_text) = source.utf8_text(code.as_bytes()) else {
            continue;
        };
        let Some(specifier) = parse_quoted_path(source_text) else {
            continue;
        };
        if !(specifier.starts_with("./") || specifier.starts_with("../"))
            || code.match_indices(&specifier).count() != 1
        {
            continue;
        }
        let Some(barrel) =
            resolve_typescript_import_file(source_file.to_str().unwrap_or_default(), &specifier)
        else {
            continue;
        };
        let mut names = Vec::new();
        let mut stack = vec![statement];
        while let Some(node) = stack.pop() {
            if node.kind() == "import_specifier" {
                let Ok(import_text) = node.utf8_text(code.as_bytes()) else {
                    continue;
                };
                if import_text.trim_start().starts_with("type ") {
                    continue;
                }
                let mut identifiers = Vec::new();
                let mut children = node.walk();
                for child in node.named_children(&mut children) {
                    if matches!(child.kind(), "identifier" | "type_identifier") {
                        if let Ok(identifier) = child.utf8_text(code.as_bytes()) {
                            identifiers.push(identifier.to_string());
                        }
                    }
                }
                if let Some(source_name) = identifiers.first() {
                    names.push(source_name.clone());
                }
                continue;
            }
            let mut children = node.walk();
            stack.extend(node.named_children(&mut children));
        }
        if names.is_empty() {
            continue;
        }
        let leaves = names
            .iter()
            .filter_map(|name| {
                resolve_typescript_runtime_reexport(&barrel, name, &mut HashSet::new())
            })
            .collect::<Vec<_>>();
        if leaves.len() != names.len() || leaves.iter().any(|leaf| leaf != &leaves[0]) {
            continue;
        }
        let Ok(barrel) = std::fs::canonicalize(&barrel) else {
            continue;
        };
        if leaves[0] == barrel {
            continue;
        }
        if let Some(redirect) = relative_typescript_specifier(source_dir, &leaves[0]) {
            redirects.insert(specifier, redirect);
        }
    }
    redirects
}

fn source_key(source_file: &str) -> String {
    std::fs::canonicalize(source_file)
        .unwrap_or_else(|_| std::path::PathBuf::from(source_file))
        .to_string_lossy()
        .to_string()
}

fn target_exports_name_only_as_type(
    code: &str,
    source_file: &str,
    name: &str,
    visited: &mut std::collections::HashSet<String>,
) -> bool {
    let visit_key = format!("{}::{name}", source_key(source_file));
    if !visited.insert(visit_key) {
        return false;
    }

    let type_alias_prefix = format!("export type {name}");
    let interface_prefix = format!("export interface {name}");

    if code.lines().any(|line| {
        let trimmed = line.trim_start();
        trimmed.starts_with(&type_alias_prefix) || trimmed.starts_with(&interface_prefix)
    }) {
        return true;
    }

    extract_typescript_named_relative_reexports(code)
        .into_iter()
        .any(|(import_path, specifiers)| {
            specifiers.into_iter().any(|specifier| {
                if specifier.exported_name != name {
                    return false;
                }
                if specifier.type_only {
                    return true;
                }
                let resolved = match resolve_typescript_import_file(source_file, &import_path) {
                    Some(path) => path,
                    None => return false,
                };
                let imported_code = match std::fs::read_to_string(&resolved) {
                    Ok(code) => code,
                    Err(_) => return false,
                };
                target_exports_name_only_as_type(
                    &imported_code,
                    resolved.to_str().unwrap_or_default(),
                    &specifier.source_name,
                    visited,
                )
            })
        })
}

#[cfg(test)]
fn has_typescript_type_only_relative_imports_inner(
    code: &str,
    source_file: &str,
    visited: &mut std::collections::HashSet<String>,
) -> bool {
    let source_key = source_key(source_file);
    if !visited.insert(source_key) {
        return false;
    }

    extract_typescript_named_relative_imports(code)
        .into_iter()
        .any(|(import_path, names)| {
            let resolved = match resolve_typescript_import_file(source_file, &import_path) {
                Some(path) => path,
                None => return false,
            };
            let imported_code = match std::fs::read_to_string(&resolved) {
                Ok(code) => code,
                Err(_) => return false,
            };
            let mut export_visited = std::collections::HashSet::new();
            names.iter().any(|name| {
                target_exports_name_only_as_type(
                    &imported_code,
                    resolved.to_str().unwrap_or_default(),
                    name,
                    &mut export_visited,
                )
            }) || has_typescript_type_only_relative_imports_inner(
                &imported_code,
                resolved.to_str().unwrap_or_default(),
                visited,
            )
        })
}

#[cfg(test)]
pub(super) fn has_typescript_type_only_relative_imports(
    code: &str,
    source_file: Option<&str>,
) -> bool {
    let source_file = match source_file {
        Some(source_file) => source_file,
        None => return false,
    };

    has_typescript_type_only_relative_imports_inner(
        code,
        source_file,
        &mut std::collections::HashSet::new(),
    )
}

/// Remove only imports proven to contain type-only exports. Node 24's native
/// type stripping handles syntax, but it must not evaluate a type-only binding
/// from a runtime module. Unknown bindings are left untouched.
pub(super) fn strip_typescript_type_only_imports(code: &str, source_file: Option<&str>) -> String {
    let Some(source_file) = source_file else {
        return code.to_string();
    };
    let mut out = String::with_capacity(code.len());
    for line in code.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("import type ") {
            continue;
        }
        if trimmed.starts_with("import {") && trimmed.contains("} from") {
            let Some((left, right)) = line.split_once("} from") else {
                out.push_str(line);
                out.push('\n');
                continue;
            };
            let names = left.split_once('{').map(|(_, names)| names).unwrap_or("");
            let import_path = parse_quoted_path(right).unwrap_or_default();
            if !(import_path.starts_with("./") || import_path.starts_with("../")) {
                out.push_str(line);
                out.push('\n');
                continue;
            }
            let resolved = resolve_typescript_import_file(source_file, &import_path);
            let kept = names
                .split(',')
                .filter_map(|entry| {
                    let entry = entry.trim();
                    if entry.is_empty() {
                        return None;
                    }
                    let source_name = entry
                        .split_once(" as ")
                        .map(|(name, _)| name.trim())
                        .unwrap_or(entry);
                    let is_type = resolved
                        .as_ref()
                        .and_then(|path| std::fs::read_to_string(path).ok())
                        .map(|text| {
                            let mut visited = std::collections::HashSet::new();
                            target_exports_name_only_as_type(
                                &text,
                                resolved.as_ref().and_then(|p| p.to_str()).unwrap_or(""),
                                source_name,
                                &mut visited,
                            )
                        })
                        .unwrap_or(false);
                    (!is_type).then(|| entry.to_string())
                })
                .collect::<Vec<_>>();
            if kept.is_empty() {
                continue;
            }
            let prefix = &line[..line.find('{').unwrap_or(0)];
            out.push_str(prefix);
            out.push_str("{ ");
            out.push_str(&kept.join(", "));
            out.push_str(" } from");
            out.push_str(right);
            out.push('\n');
        } else {
            out.push_str(line);
            out.push('\n');
        }
    }
    if !code.ends_with('\n') {
        out.pop();
    }
    out
}
