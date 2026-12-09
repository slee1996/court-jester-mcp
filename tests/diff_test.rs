use court_jester::tools::analyze::{analyze, filter_changed_functions};
use court_jester::tools::diff::{parse_changed_lines, parse_changed_lines_for_file, ChangedRange};
use court_jester::types::Language;

#[test]
fn parse_simple_hunk() {
    let diff = "\
--- a/foo.py
+++ b/foo.py
@@ -1,3 +1,4 @@
 unchanged
+added line
 unchanged
 unchanged
";
    let ranges = parse_changed_lines(diff);
    assert_eq!(ranges.len(), 1);
    assert_eq!(ranges[0].start_line, 2);
    assert_eq!(ranges[0].end_line, 2);
}

#[test]
fn parse_multiple_hunks() {
    let diff = "\
@@ -1,3 +1,5 @@
 context
+line a
+line b
 context
@@ -10,3 +12,4 @@
 context
+line c
 context
";
    let ranges = parse_changed_lines(diff);
    assert_eq!(ranges.len(), 2, "should have 2 ranges, got {:?}", ranges);
}

#[test]
fn empty_diff_returns_no_ranges() {
    let ranges = parse_changed_lines("");
    assert!(ranges.is_empty());
}

#[test]
fn only_deletions_still_produce_range() {
    let diff = "\
@@ -1,3 +1,2 @@
 context
-deleted line
 context
";
    let ranges = parse_changed_lines(diff);
    // Deletion at line 2 should produce a range
    assert!(!ranges.is_empty(), "deletion should produce a range");
}

#[test]
fn multi_file_diff_only_returns_ranges_for_requested_file() {
    let diff = "\
diff --git a/src/alpha.ts b/src/alpha.ts
--- a/src/alpha.ts
+++ b/src/alpha.ts
@@ -1,2 +1,2 @@
-old
+new
 unchanged
diff --git a/src/beta.ts b/src/beta.ts
--- a/src/beta.ts
+++ b/src/beta.ts
@@ -10,2 +10,3 @@
 context
+extra
 context
";
    let target = "/tmp/workspace/src/beta.ts";
    let ranges = parse_changed_lines_for_file(diff, target);
    assert_eq!(ranges.len(), 1);
    assert_eq!(ranges[0].start_line, 11);
    assert_eq!(ranges[0].end_line, 11);
}

#[test]
fn python_module_binding_edit_selects_referencing_functions_and_respects_shadowing() {
    let code = r#"import re

FIELD_PATTERN = r'\w+'
docinfo_re = re.compile(
    rf'^:{FIELD_PATTERN}:.*?$',
    re.MULTILINE,
)
UNUSED_CONST = 42

def prepend_prolog(content: list[str], prolog: str) -> list[str]:
    if content and docinfo_re.match(content[0]):
        return [content[0], prolog, *content[1:]]
    return [prolog, *content]

def default_param_user(text: str, pattern=docinfo_re) -> bool:
    return bool(pattern.match(text))

def lambda_user(lines: list[str]) -> list[str]:
    return [line for line in lines if docinfo_re.match(line)]

def unrelated(x: int) -> int:
    return x + 1

def shadowed_param(docinfo_re: str) -> str:
    return docinfo_re.strip()

def shadowed_local(text: str) -> bool:
    docinfo_re = re.compile(r'^foo:')
    return bool(docinfo_re.match(text))

def attr_only(obj) -> str:
    return obj.docinfo_re

def kwarg_only(helper) -> str:
    return helper(docinfo_re="value")
"#;
    let analysis = analyze(code, &Language::Python);
    assert!(
        analysis
            .module_bindings
            .iter()
            .any(|b| b.name == "docinfo_re" && b.line == 4 && b.end_line == 7),
        "expected multiline docinfo_re binding at lines 4..=7, got {:?}",
        analysis.module_bindings
    );

    // Edit middle line (line 5) of multiline `docinfo_re = re.compile(...)`.
    let changed = filter_changed_functions(
        &analysis,
        &[ChangedRange {
            start_line: 5,
            end_line: 5,
        }],
    );
    let selected: Vec<&str> = changed.iter().map(|f| f.name.as_str()).collect();
    assert_eq!(
        selected,
        vec!["prepend_prolog", "default_param_user", "lambda_user"],
        "editing docinfo_re should select only unshadowed referencing functions"
    );

    // Editing transitive dependency FIELD_PATTERN (line 3) also selects functions using docinfo_re.
    let transitive_changed = filter_changed_functions(
        &analysis,
        &[ChangedRange {
            start_line: 3,
            end_line: 3,
        }],
    );
    let transitive_selected: Vec<&str> =
        transitive_changed.iter().map(|f| f.name.as_str()).collect();
    assert_eq!(
        transitive_selected,
        vec!["prepend_prolog", "default_param_user", "lambda_user"],
        "editing transitive binding FIELD_PATTERN should taint docinfo_re users"
    );

    // Editing UNUSED_CONST (line 8) selects no functions.
    let unused_changed = filter_changed_functions(
        &analysis,
        &[ChangedRange {
            start_line: 8,
            end_line: 8,
        }],
    );
    assert!(
        unused_changed.is_empty(),
        "editing UNUSED_CONST should select 0 functions, got {:?}",
        unused_changed
            .iter()
            .map(|f| f.name.as_str())
            .collect::<Vec<_>>()
    );
}

#[test]
fn python_global_statement_binding_is_not_treated_as_local_shadow() {
    let code = r#"COUNTER = 0

def increment(step: int) -> int:
    global COUNTER
    COUNTER = COUNTER + step
    return COUNTER

def shadow(step: int) -> int:
    COUNTER = step
    return COUNTER
"#;
    let analysis = analyze(code, &Language::Python);
    let changed = filter_changed_functions(
        &analysis,
        &[ChangedRange {
            start_line: 1,
            end_line: 1,
        }],
    );
    let selected: Vec<&str> = changed.iter().map(|f| f.name.as_str()).collect();
    assert_eq!(selected, vec!["increment"]);
}

#[test]
fn typescript_module_const_table_edit_selects_referencing_functions() {
    let code = r#"export const STATUS_TABLE: Record<string, string> = {
  ok: "OK",
  err: "Error",
};

const helperArrow = (x: number): number => x + 1;

export function formatStatus(code: string): string {
  return STATUS_TABLE[code] ?? "Unknown";
}

export function formatBatch(codes: string[]): string[] {
  return codes.map((c) => STATUS_TABLE[c] ?? "Unknown");
}

export function exportBundle(): { STATUS_TABLE: Record<string, string> } {
  return { STATUS_TABLE };
}

export function shadowedParam(STATUS_TABLE: string): string {
  return STATUS_TABLE.trim();
}

export function shadowedLocal(code: string): string {
  const STATUS_TABLE: Record<string, string> = { ok: "local" };
  return STATUS_TABLE[code] ?? "";
}

export function shadowedArrow(codes: string[]): string[] {
  return codes.map((STATUS_TABLE) => STATUS_TABLE.toUpperCase());
}

export function propertyOnly(obj: { STATUS_TABLE: string }): string {
  return obj.STATUS_TABLE;
}

export function unrelated(n: number): number {
  return helperArrow(n);
}
"#;
    let analysis = analyze(code, &Language::TypeScript);
    assert!(
        analysis
            .module_bindings
            .iter()
            .any(|b| b.name == "STATUS_TABLE" && b.line == 1 && b.end_line == 4),
        "expected exported STATUS_TABLE binding at lines 1..=4, got {:?}",
        analysis.module_bindings
    );
    assert!(
        !analysis
            .module_bindings
            .iter()
            .any(|b| b.name == "helperArrow"),
        "function-valued const should not be duplicated as module_binding"
    );

    // Edit line 3 inside STATUS_TABLE.
    let changed = filter_changed_functions(
        &analysis,
        &[ChangedRange {
            start_line: 3,
            end_line: 3,
        }],
    );
    let selected: Vec<&str> = changed.iter().map(|f| f.name.as_str()).collect();
    assert_eq!(
        selected,
        vec!["formatStatus", "formatBatch", "exportBundle"],
        "editing STATUS_TABLE should select only unshadowed referencing functions"
    );
}
