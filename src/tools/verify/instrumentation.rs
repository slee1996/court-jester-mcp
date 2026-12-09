//! Target-entry AST instrumentation and runtime surface coverage proof.

use std::collections::HashSet;

use tree_sitter::Parser;

use crate::tools::sandbox;
use crate::types::*;

pub(super) fn err_execution_result(message: &str) -> ExecutionResult {
    ExecutionResult {
        stdout: String::new(),
        stderr: message.to_string(),
        exit_code: None,
        duration_ms: 0,
        timed_out: false,
        memory_error: false,
        termination: Some(ProcessTermination {
            kind: ProcessTerminationKind::LaunchFailed,
            exit_code: None,
            signal: None,
            signal_name: None,
        }),
        diagnostics: vec![],
    }
}

pub(super) fn parse_target_entered_events(stderr: &str) -> HashSet<String> {
    parse_target_entered_lines(stderr.lines().map(str::trim))
}

#[cfg(test)]
pub(super) fn authoritative_output_line<'a>(
    line: &'a str,
    language: &Language,
    runner: TestRunner,
) -> &'a str {
    let adapter = (*language == Language::TypeScript && runner == TestRunner::Node)
        .then_some(TestAdapter::NodeTap);
    sandbox::test_output_line(line, adapter)
}

pub(super) fn parse_target_entered_lines<'a>(
    lines: impl Iterator<Item = &'a str>,
) -> HashSet<String> {
    let mut entered = HashSet::new();
    for line in lines {
        let Ok(value) = serde_json::from_str::<serde_json::Value>(line) else {
            continue;
        };
        if value.get("event").and_then(|v| v.as_str()) == Some("target_entered") {
            if let Some(surface) = value.get("surface_id").and_then(|v| v.as_str()) {
                entered.insert(surface.to_string());
            }
        }
    }
    entered
}

pub(super) fn apply_runtime_coverage_proof(
    coverage: &mut [FuzzFunctionCoverage],
    execution: &ExecutionResult,
) {
    let entered = parse_target_entered_events(&execution.stderr);
    let completed = sandbox::parse_harness_events(&execution.stdout).ok();
    for item in coverage {
        let proved = entered.iter().any(|surface| {
            surface == &item.function
                || surface.starts_with(&format!("{}:", item.function))
                || surface.contains(&format!("().{}", item.function))
        });
        if item.status == FuzzFunctionStatus::CheckedDirect && proved {
            let identity = format!("{}:{}", item.function, item.line);
            let valid_completed = completed
                .as_ref()
                .and_then(|summary| summary.surfaces.get(&identity))
                .is_some_and(|evidence| evidence.valid_completed > 0);
            if !valid_completed {
                item.status = FuzzFunctionStatus::ReachedDirect;
                item.reason =
                    Some("target entered but no valid completed invocation was recorded".into());
            }
        }
        if !proved
            && matches!(
                item.status,
                FuzzFunctionStatus::CheckedDirect
                    | FuzzFunctionStatus::CheckedViaFactory
                    | FuzzFunctionStatus::CheckedViaCaller
            )
        {
            item.status = FuzzFunctionStatus::SkippedNoFuzzableSurface;
            item.reason =
                Some("instrumentation did not observe target_entered for this surface".into());
        }
    }
}
pub(super) fn instrument_source_for_surfaces(
    code: &str,
    functions: &[&FunctionInfo],
    language: &Language,
    source_mode: SourceMode,
) -> Result<String, String> {
    struct InstrumentationTarget<'a> {
        line: usize,
        analyzer_name: &'a str,
        surface_id: String,
        receiver: Option<&'a str>,
    }

    fn unqualified_name(name: &str) -> &str {
        name.rsplit(['.', '#']).next().unwrap_or(name)
    }

    fn enclosing_named_node(
        mut node: tree_sitter::Node<'_>,
        kinds: &[&str],
        code: &str,
    ) -> Option<String> {
        while let Some(parent) = node.parent() {
            if kinds.contains(&parent.kind()) {
                return parent
                    .child_by_field_name("name")
                    .and_then(|name| name.utf8_text(code.as_bytes()).ok())
                    .map(str::to_owned);
            }
            if matches!(
                parent.kind(),
                "function_definition"
                    | "function_declaration"
                    | "method_definition"
                    | "arrow_function"
                    | "function_expression"
            ) {
                return None;
            }
            node = parent;
        }
        None
    }

    fn syntax_identity(node: tree_sitter::Node<'_>, syntax_name: &str, code: &str) -> String {
        if node.kind() == "method_definition" {
            if let Some(class_name) =
                enclosing_named_node(node, &["class_declaration", "class"], code)
            {
                return format!("{class_name}#{syntax_name}");
            }
        }
        if matches!(node.kind(), "method_definition" | "pair") {
            if let Some(object_name) = enclosing_named_node(node, &["variable_declarator"], code) {
                return format!("{object_name}.{syntax_name}");
            }
        }
        syntax_name.to_string()
    }

    fn matching_target<'a>(
        targets: &'a [InstrumentationTarget<'_>],
        line: usize,
        identity: &str,
        syntax_name: &str,
        qualified_name_allowed: bool,
    ) -> Option<&'a InstrumentationTarget<'a>> {
        if let Some(target) = targets
            .iter()
            .find(|target| target.line == line && target.analyzer_name == identity)
        {
            return Some(target);
        }
        let mut fallback = targets.iter().filter(|target| {
            target.line == line
                && (target.analyzer_name == syntax_name
                    || (qualified_name_allowed
                        && unqualified_name(target.analyzer_name) == syntax_name))
        });
        let matched = fallback.next()?;
        fallback.next().is_none().then_some(matched)
    }

    fn instrument_callable(
        callable: tree_sitter::Node<'_>,
        body: tree_sitter::Node<'_>,
        target: &InstrumentationTarget<'_>,
        code: &str,
        language: &Language,
        insertions: &mut Vec<(usize, String)>,
        instrumented: &mut HashSet<String>,
    ) {
        if instrumented.contains(&target.surface_id) {
            return;
        }
        match language {
            Language::Python if body.kind() == "block" => {
                let offset = if body.named_child_count() >= 2
                    && body.named_child(0).is_some_and(|first| {
                        first.kind() == "expression_statement"
                            && first.named_child_count() == 1
                            && first.named_child(0).is_some_and(|child| {
                                matches!(child.kind(), "string" | "concatenated_string")
                            })
                    }) {
                    body.named_child(1)
                        .map(|second| second.start_byte())
                        .unwrap_or_else(|| body.start_byte())
                } else {
                    body.start_byte()
                };
                let line_start = code[..offset]
                    .rfind('\n')
                    .map(|index| index + 1)
                    .unwrap_or(0);
                let indent = &code[line_start..offset];
                let event = format!("print('\\n' + _cj_json.dumps({{'event': 'target_entered', 'surface_id': '{}'}}), file=_cj_sys.stderr, flush=True)", target.surface_id);
                let event = if let Some(receiver) = target.receiver {
                    let first = callable
                        .child_by_field_name("parameters")
                        .and_then(|parameters| parameters.named_child(0));
                    let name = first.and_then(|parameter| {
                        if parameter.kind() == "identifier" {
                            parameter.utf8_text(code.as_bytes()).ok()
                        } else {
                            parameter
                                .child_by_field_name("name")
                                .and_then(|name| name.utf8_text(code.as_bytes()).ok())
                        }
                    });
                    let Some(name) = name else {
                        return;
                    };
                    format!("{event} if {name} is not None and globals().get({receiver:?}) is {name} else None")
                } else {
                    event
                };
                let separator = if indent.chars().all(char::is_whitespace) {
                    format!("\n{indent}")
                } else {
                    "; ".into()
                };
                insertions.push((
                    offset,
                    format!("import sys as _cj_sys, json as _cj_json; {event}{separator}"),
                ));
                instrumented.insert(target.surface_id.clone());
            }
            Language::TypeScript if body.kind() == "statement_block" => {
                insertions.push((body.start_byte() + 1, format!("\nglobalThis.process.stderr.write(JSON.stringify({{event: 'target_entered', surface_id: '{}'}}) + \"\\n\");", target.surface_id)));
                instrumented.insert(target.surface_id.clone());
            }
            Language::TypeScript if callable.kind() == "arrow_function" => {
                insertions.push((body.start_byte(), format!("{{ globalThis.process.stderr.write(JSON.stringify({{event: 'target_entered', surface_id: '{}'}}) + \"\\n\"); return ", target.surface_id)));
                insertions.push((body.end_byte(), "; }".into()));
                instrumented.insert(target.surface_id.clone());
            }
            _ => {}
        }
    }

    fn walk(
        node: tree_sitter::Node<'_>,
        code: &str,
        language: &Language,
        targets: &[InstrumentationTarget<'_>],
        insertions: &mut Vec<(usize, String)>,
        instrumented: &mut HashSet<String>,
    ) {
        let line = node.start_position().row + 1;

        if *language == Language::TypeScript && node.kind() == "variable_declarator" {
            let name = node
                .child_by_field_name("name")
                .and_then(|child| child.utf8_text(code.as_bytes()).ok());
            let callable = node
                .child_by_field_name("value")
                .filter(|value| matches!(value.kind(), "arrow_function" | "function_expression"));
            if let (Some(name), Some(callable)) = (name, callable) {
                if let (Some(target), Some(body)) = (
                    matching_target(targets, line, name, name, false),
                    callable.child_by_field_name("body"),
                ) {
                    instrument_callable(
                        callable,
                        body,
                        target,
                        code,
                        language,
                        insertions,
                        instrumented,
                    );
                }
            }
        } else if *language == Language::TypeScript && node.kind() == "pair" {
            let name = node
                .child_by_field_name("key")
                .and_then(|child| child.utf8_text(code.as_bytes()).ok())
                .map(|name| name.trim_matches(['\'', '"']));
            let callable = node
                .child_by_field_name("value")
                .filter(|value| matches!(value.kind(), "arrow_function" | "function_expression"));
            if let (Some(name), Some(callable)) = (name, callable) {
                let identity = syntax_identity(node, name, code);
                if let (Some(target), Some(body)) = (
                    matching_target(targets, line, &identity, name, true),
                    callable.child_by_field_name("body"),
                ) {
                    instrument_callable(
                        callable,
                        body,
                        target,
                        code,
                        language,
                        insertions,
                        instrumented,
                    );
                }
            }
        } else {
            let name = node
                .child_by_field_name("name")
                .and_then(|child| child.utf8_text(code.as_bytes()).ok());
            if let (Some(name), Some(body)) = (name, node.child_by_field_name("body")) {
                let qualified_name_allowed =
                    *language == Language::TypeScript && node.kind() == "method_definition";
                let identity = syntax_identity(node, name, code);
                let instances = if *language == Language::Python {
                    targets
                        .iter()
                        .filter(|target| {
                            target.receiver.is_some()
                                && target.line == line
                                && unqualified_name(target.analyzer_name) == name
                        })
                        .collect::<Vec<_>>()
                } else {
                    Vec::new()
                };
                if !instances.is_empty() {
                    for target in instances {
                        instrument_callable(
                            node,
                            body,
                            target,
                            code,
                            language,
                            insertions,
                            instrumented,
                        );
                    }
                } else if let Some(target) =
                    matching_target(targets, line, &identity, name, qualified_name_allowed)
                {
                    instrument_callable(
                        node,
                        body,
                        target,
                        code,
                        language,
                        insertions,
                        instrumented,
                    );
                }
            }
        }

        let mut cursor = node.walk();
        for child in node.children(&mut cursor) {
            walk(child, code, language, targets, insertions, instrumented);
        }
    }

    let mut parser = Parser::new();
    let grammar = match source_mode {
        SourceMode::Python => tree_sitter_python::LANGUAGE.into(),
        SourceMode::TypeScript => tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into(),
        SourceMode::Tsx => tree_sitter_typescript::LANGUAGE_TSX.into(),
    };
    parser
        .set_language(&grammar)
        .map_err(|error| format!("instrumentation parser unavailable: {error}"))?;
    let tree = parser
        .parse(code, None)
        .ok_or_else(|| "instrumentation parser produced no tree".to_string())?;
    let targets = functions
        .iter()
        .map(|function| InstrumentationTarget {
            line: function.line,
            analyzer_name: function.name.as_str(),
            surface_id: format!("{}:{}", function.name, function.line),
            receiver: (*language == Language::Python
                && function.is_method
                && function.invocation_target.is_some())
            .then(|| function.name.rsplit_once('.').map(|(receiver, _)| receiver))
            .flatten()
            .filter(|receiver| !receiver.contains('.')),
        })
        .collect::<Vec<_>>();
    let mut insertions = Vec::<(usize, String)>::new();
    let mut instrumented = HashSet::new();
    walk(
        tree.root_node(),
        code,
        language,
        &targets,
        &mut insertions,
        &mut instrumented,
    );
    if instrumented.len() != targets.len() {
        return Err(format!(
            "instrumentation located {} of {} required function bodies",
            instrumented.len(),
            targets.len()
        ));
    }
    insertions.sort_by_key(|(offset, _)| *offset);
    let mut output = code.to_string();
    for (offset, text) in insertions.into_iter().rev() {
        output.insert_str(offset, &text);
    }
    Ok(output)
}
