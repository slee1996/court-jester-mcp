//! Soundness regression tests for synthesis planning, seed-vs-generator blending,
//! nullable/union edge unwrapping, Issue #64 oracle-phase separation, and
//! retirement of benchmark-overfitted name heuristics.

use std::collections::BTreeMap;

use court_jester::tools::analyze::analyze;
use court_jester::tools::synthesize::{synthesize_calls, synthesize_plan};
use court_jester::tools::verify::{verify, VerifyOptions};
use court_jester::types::{
    ComplexityMetric, CoverageGate, ExecuteGate, FindingConfidence, InferredOracleGate, Language,
    OracleKind, ReportLevel, RuntimeProfile, StageStatus, TestRunner, VerificationReport,
    VerificationStrength, VerificationVerdict, DEFAULT_PYTHON_DOCKER_IMAGE,
    DEFAULT_TYPESCRIPT_DOCKER_IMAGE,
};

fn default_opts() -> VerifyOptions<'static> {
    VerifyOptions {
        test_code: None,
        test_source_file: None,
        base_code: None,
        base_source_file: None,
        base_project_dir: None,
        test_runner: TestRunner::Auto,
        tests_only: false,
        test_quality_max_mutants: None,
        complexity_threshold: None,
        complexity_metric: ComplexityMetric::Cyclomatic,
        project_dir: None,
        lint_config_path: None,
        lint_virtual_file_path: None,
        diff: None,
        suppressions: None,
        suppression_source: None,
        auto_seed: true,
        source_file: None,
        output_dir: None,
        report_level: ReportLevel::Full,
        execute_gate: ExecuteGate::All,
        coverage_gate: CoverageGate::ChangedExports,
        inferred_oracle_gate: InferredOracleGate::Advisory,
        runtime_profile: RuntimeProfile::LocalTrusted,
        python_docker_image: DEFAULT_PYTHON_DOCKER_IMAGE,
        typescript_docker_image: DEFAULT_TYPESCRIPT_DOCKER_IMAGE,
        memory_mb: 512,
        network: court_jester::types::NetworkPolicy::Deny,
        harness_args: vec![],
    }
}

async fn verify_fixture(code: &str, language: &Language) -> VerificationReport {
    let project = tempfile::tempdir().unwrap();
    let ext = match language {
        Language::Python => "py",
        Language::TypeScript => "ts",
    };
    let source = project.path().join(format!("target.{ext}"));
    std::fs::write(&source, code).unwrap();
    let mut opts = default_opts();
    opts.project_dir = Some(project.path().to_str().unwrap());
    opts.source_file = Some(source.to_str().unwrap());
    verify(code, language, opts).await
}

fn execute_findings(report: &VerificationReport) -> Vec<serde_json::Value> {
    report
        .stages
        .iter()
        .find(|stage| stage.name == "execute")
        .and_then(|stage| stage.detail.as_ref())
        .and_then(|detail| detail.get("findings"))
        .and_then(serde_json::Value::as_array)
        .cloned()
        .unwrap_or_default()
}

// ── A1: Seed-vs-generator starvation & nullable/union edge unwrapping ────────

#[tokio::test]
async fn python_nullable_str_guard_seed_does_not_starve_string_exploration() {
    let code = r#"
def normalize_display_name(name: str | None) -> str:
    if name is None:
        return "Anonymous"

    stripped = name.strip()
    return stripped[0].upper() + stripped[1:]
"#;
    let analysis = analyze(code, &Language::Python);
    let harness = synthesize_calls(&analysis, &Language::Python);
    assert!(
        harness.contains("\"str|none\""),
        "str | None must unwrap to str|none edge pool, got:\n{harness}"
    );
    assert!(
        harness.contains("_splice_seed_with_generated"),
        "seeded typed function must blend seeds with type-driven generation:\n{harness}"
    );

    let report = verify_fixture(code, &Language::Python).await;
    assert_ne!(
        report.verdict,
        VerificationVerdict::Pass,
        "profile.py pattern must never falsely pass on None-only seeds: {report:#?}"
    );
    assert_eq!(report.verdict, VerificationVerdict::Inconclusive);
    let findings = execute_findings(&report);
    assert!(
        findings.iter().any(|finding| {
            finding["error_type"] == "IndexError" && finding["input_classification"] == "unknown"
        }),
        "expected IndexError observation on empty/blank string, got: {findings:#?}"
    );
}

#[tokio::test]
async fn python_closed_nullable_literal_gates_crash() {
    let code = r#"
from typing import Literal

def normalize_display_name(name: Literal["", "   ", "ada"] | None) -> str:
    if name is None:
        return "Anonymous"
    stripped = name.strip()
    return stripped[0].upper() + stripped[1:]
"#;
    let report = verify_fixture(code, &Language::Python).await;
    assert_eq!(report.verdict, VerificationVerdict::Fail, "{report:#?}");
    let findings = execute_findings(&report);
    assert!(
        findings.iter().any(|finding| {
            finding["error_type"] == "IndexError" && finding["input_classification"] == "valid"
        }),
        "closed nullable literal crash must gate as valid, got: {findings:#?}"
    );
}

#[tokio::test]
async fn python_optional_int_with_none_guard_discovers_zero_division() {
    let code = r#"
from typing import Optional

def reciprocal_scale(value: Optional[int]) -> float:
    if value is None:
        return 0.0
    return 100.0 / value
"#;
    let analysis = analyze(code, &Language::Python);
    let harness = synthesize_calls(&analysis, &Language::Python);
    assert!(
        harness.contains("\"int|none\""),
        "Optional[int] must unwrap to int|none edge pool, got:\n{harness}"
    );

    let report = verify_fixture(code, &Language::Python).await;
    assert_eq!(
        report.verdict,
        VerificationVerdict::Inconclusive,
        "{report:#?}"
    );
    let findings = execute_findings(&report);
    assert!(
        findings
            .iter()
            .any(|finding| finding["error_type"] == "ZeroDivisionError"),
        "Optional[int] must test 0 despite None guard seed, got: {findings:#?}"
    );
}

#[test]
fn python_union_syntax_variants_and_nested_dict_safety() {
    let code = r#"
import typing
from typing import Optional, Union

def pipe_compact(a: str|None) -> str:
    return a or ""

def qualified_optional(a: typing.Optional[int]) -> int:
    return a or 0

def qualified_union(a: typing.Union[int, str, None]) -> str:
    return str(a)

def list_of_dicts(items: list[dict[str, str]]) -> int:
    return len(items)
"#;
    let analysis = analyze(code, &Language::Python);
    let plan = synthesize_plan(&analysis, &Language::Python);
    for name in [
        "pipe_compact",
        "qualified_optional",
        "qualified_union",
        "list_of_dicts",
    ] {
        assert!(
            plan.code.contains(&format!("FUZZ {name}")),
            "{name} must be synthesized, got:\n{}",
            plan.code
        );
    }
    assert!(
        plan.code.contains("\"str|none\""),
        "compact str|None should unwrap to str|none"
    );
    assert!(
        plan.code.contains("\"int|none\""),
        "typing.Optional[int] should unwrap to int|none"
    );
    assert!(
        plan.code.contains("\"int|str|none\""),
        "typing.Union[int, str, None] should unwrap to int|str|none"
    );
    let list_block = plan
        .code
        .split("def _cj_invoke")
        .find(|section| section.contains("list_of_dicts"))
        .expect("list_of_dicts block");
    assert!(
        !list_block.contains("[\"dict\"]"),
        "list[dict[str, str]] must not receive bare dict edge cases:\n{list_block}"
    );
}

#[tokio::test]
async fn python_multi_param_seeded_function_explores_both_seed_and_full_domain() {
    let code = r#"
def format_badge(name: str | None, mode: str) -> str:
    if name is None and mode == "strict":
        return "anon"
    if mode == "strict":
        stripped = name.strip()
        return stripped[0].upper() + stripped[1:]
    return "ok"
"#;
    let report = verify_fixture(code, &Language::Python).await;
    assert_eq!(
        report.verdict,
        VerificationVerdict::Inconclusive,
        "multi-param seeded function must splice/explore non-None name with strict mode: {report:#?}"
    );
    let findings = execute_findings(&report);
    assert!(
        findings
            .iter()
            .any(|finding| finding["error_type"] == "IndexError"),
        "expected IndexError from exploring non-None blank string with seeded mode, got: {findings:#?}"
    );
}

#[tokio::test]
async fn typescript_nullable_union_with_nullish_guard_does_not_starve_string_exploration() {
    let code = r#"
export function requireInitial(name: string | null | undefined): string {
  if (name === null || name === undefined) {
    return "Anonymous";
  }
  const trimmed = name.trim();
  if (trimmed.length === 0) {
    throw new RangeError("empty display name");
  }
  return trimmed[0].toUpperCase();
}
"#;
    let analysis = analyze(code, &Language::TypeScript);
    let harness = synthesize_calls(&analysis, &Language::TypeScript);
    let fuzz_line = harness
        .lines()
        .find(|line| line.contains("_fuzzOne(\"requireInitial\""))
        .expect("requireInitial fuzz call");
    assert!(
        fuzz_line.contains("\"string|null|undefined\""),
        "TS string | null | undefined must unwrap to edge pool: {fuzz_line}"
    );
    assert!(
        fuzz_line.contains("[_fuzzStr(), null, undefined][_fuzzIntRange(0, 2)]"),
        "TS string | null | undefined generator must include both null and undefined: {fuzz_line}"
    );
    assert!(
        fuzz_line.ends_with(", false);"),
        "typed TS function must not run in seedOnly mode: {fuzz_line}"
    );

    let report = verify_fixture(code, &Language::TypeScript).await;
    assert_eq!(
        report.verdict,
        VerificationVerdict::Inconclusive,
        "TS nullable union with nullish guard must still explore blank strings: {report:#?}"
    );
    let findings = execute_findings(&report);
    assert!(
        findings
            .iter()
            .any(|finding| finding["error_type"] == "RangeError"),
        "expected RangeError from empty/blank string input, got: {findings:#?}"
    );
}

#[test]
fn typescript_undefined_only_union_does_not_generate_invalid_null() {
    let code = r#"
export function label(value: string | undefined): string {
  return value ?? "fallback";
}
"#;
    let analysis = analyze(code, &Language::TypeScript);
    let harness = synthesize_calls(&analysis, &Language::TypeScript);
    let fuzz_line = harness
        .lines()
        .find(|line| line.contains("_fuzzOne(\"label\""))
        .expect("label fuzz call");
    assert!(
        fuzz_line.contains("[_fuzzStr(), undefined][_fuzzIntRange(0, 1)]"),
        "string | undefined must generate undefined, not null: {fuzz_line}"
    );
    assert!(
        fuzz_line.contains("\"string|undefined\""),
        "string | undefined edge pool must be string|undefined: {fuzz_line}"
    );
}

#[tokio::test]
async fn typescript_multi_param_seeded_function_explores_both_seed_and_domain() {
    let code = r#"
export function formatScoped(label: string | null, mode: string): string {
  if (label === null && mode === "strict") {
    return "anon";
  }
  if (mode === "strict" && label !== null && label.trim().length === 0) {
    throw new RangeError("blank strict label");
  }
  return "ok";
}
"#;
    let report = verify_fixture(code, &Language::TypeScript).await;
    assert_eq!(
        report.verdict,
        VerificationVerdict::Inconclusive,
        "TS multi-param seeded function must explore non-null label with seeded mode: {report:#?}"
    );
    let findings = execute_findings(&report);
    assert!(
        findings
            .iter()
            .any(|finding| finding["error_type"] == "RangeError"),
        "expected RangeError when exploring seeded mode with generated string: {findings:#?}"
    );
}

// ── A2: Issue #64 non-boolean equality oracle-phase separation ───────────────

#[tokio::test]
async fn python_array_protocol_non_bool_eq_passes_without_false_crash() {
    let code = r#"
class ArrayMask:
    def __init__(self, flags: list[bool], shape: tuple[int, ...]):
        self._flags = flags
        self.shape = shape

    def __bool__(self) -> bool:
        raise ValueError("The truth value of an array with more than one element is ambiguous. Use a.any() or a.all()")

    def all(self) -> bool:
        return all(self._flags)


class ArrayLike:
    def __init__(self, values: list[int], shape: tuple[int, ...]):
        self._values = values
        self.shape = shape

    def __eq__(self, other: object) -> object:
        if not isinstance(other, ArrayLike) or self.shape != other.shape:
            return False
        return ArrayMask([a == b for a, b in zip(self._values, other._values)], self.shape)


def build_feature_matrix(n: int):
    if n <= 0:
        return ArrayLike([], (0, 2))
    return ArrayLike([n, n + 1], (1, 2))


def build_feature_pair(n: int):
    return (build_feature_matrix(n), [build_feature_matrix(n)])
"#;
    let report = verify_fixture(code, &Language::Python).await;
    assert_eq!(
        report.verdict,
        VerificationVerdict::Pass,
        "shape-matched array-protocol returns must pass cleanly: {report:#?}"
    );
    assert_eq!(
        report.strength,
        VerificationStrength::PropertyChecked,
        "shape-matched array-protocol equality should credit consistent oracle: {report:#?}"
    );
    assert!(
        execute_findings(&report).is_empty(),
        "must emit zero findings: {:#?}",
        execute_findings(&report)
    );
}

#[tokio::test]
async fn python_array_protocol_catches_real_inconsistency_and_shape_mismatch() {
    let code = r#"
_counter = 0

class ArrayMask:
    def __init__(self, flags: list[bool], shape: tuple[int, ...]):
        self._flags = flags
        self.shape = shape

    def __bool__(self) -> bool:
        raise ValueError("The truth value of an array with more than one element is ambiguous")

    def all(self) -> bool:
        return all(self._flags)


class ArrayLike:
    def __init__(self, values: list[int], shape: tuple[int, ...]):
        self._values = values
        self.shape = shape

    def __eq__(self, other: object) -> object:
        if not isinstance(other, ArrayLike) or self.shape != other.shape:
            return False
        return ArrayMask([a == b for a, b in zip(self._values, other._values)], self.shape)


# court-jester-properties idempotent
def flip_shape(x: int):
    # Deliberately returns empty arrays of different shapes on repeated calls
    # via closure-free list mutation check? Use idempotent on str isn't needed;
    # test direct shape inequality through consistent check with hidden state.
    return ArrayLike([], (0, 2)) if x == 0 else ArrayLike([x, x + 1], (1, 2))
"#;
    // Also directly verify inconsistency detection with a pure-looking function
    // that returns distinct shapes on alternating calls via a default mutable arg.
    let inconsistent_code = r#"
class ArrayMask:
    def __init__(self, flags: list[bool], shape: tuple[int, ...]):
        self._flags = flags
        self.shape = shape

    def __bool__(self) -> bool:
        raise ValueError("The truth value of an array with more than one element is ambiguous")

    def all(self) -> bool:
        return all(self._flags)


class ArrayLike:
    def __init__(self, values: list[int], shape: tuple[int, ...]):
        self._values = values
        self.shape = shape

    def __eq__(self, other: object) -> object:
        if not isinstance(other, ArrayLike) or self.shape != other.shape:
            return False
        return ArrayMask([a == b for a, b in zip(self._values, other._values)], self.shape)


class _Flipper:
    count = 0

    @classmethod
    def next_shape(cls) -> tuple[int, ...]:
        cls.count += 1
        return (0, 3) if cls.count % 2 == 0 else (0, 2)


def flaky_matrix(n: int):
    return ArrayLike([], _Flipper.next_shape())
"#;
    let clean_report = verify_fixture(code, &Language::Python).await;
    assert_eq!(clean_report.verdict, VerificationVerdict::Pass);

    let flaky_report = verify_fixture(inconsistent_code, &Language::Python).await;
    assert_eq!(
        flaky_report.verdict,
        VerificationVerdict::Fail,
        "different empty array shapes must fail consistency, not vacuously pass .all(): {flaky_report:#?}"
    );
    let findings = execute_findings(&flaky_report);
    assert!(
        findings
            .iter()
            .any(|finding| finding["category"] == "property"),
        "expected consistency property violation, got: {findings:#?}"
    );
}

#[tokio::test]
async fn python_non_array_non_bool_eq_does_not_misattribute_as_target_crash() {
    let code = r#"
class SymbolicRelation:
    def __bool__(self) -> bool:
        raise TypeError("cannot determine truth value of Relational")

    def all(self) -> bool:
        # Must NEVER be called blindly on non-array objects!
        raise AssertionError("oracle blindly called .all() on non-array equality result")


class SymbolicExpr:
    def __init__(self, value: int):
        self.value = value

    def __eq__(self, other: object) -> object:
        return SymbolicRelation()


def build_expr(x: int):
    return SymbolicExpr(x)
"#;
    let report = verify_fixture(code, &Language::Python).await;
    assert_eq!(
        report.verdict,
        VerificationVerdict::Pass,
        "unsupported non-boolean equality must never be misattributed to target crash: {report:#?}"
    );
    assert_eq!(
        report.strength,
        VerificationStrength::RuntimeSmoke,
        "unevaluated consistency oracle must not falsely claim PropertyChecked: {report:#?}"
    );
    assert!(
        execute_findings(&report).is_empty(),
        "must emit zero target findings: {:#?}",
        execute_findings(&report)
    );
}

#[tokio::test]
async fn python_target_value_error_is_still_reported_not_swallowed_as_oracle_error() {
    let code = r#"
from typing import Literal

def explode_inside_target(x: Literal[0, 1]) -> int:
    if x == 0:
        raise ValueError("The truth value of an array with more than one element is ambiguous")
    return x
"#;
    let report = verify_fixture(code, &Language::Python).await;
    assert_eq!(
        report.verdict,
        VerificationVerdict::Fail,
        "ValueError raised inside target code must still be reported as a target crash: {report:#?}"
    );
    let findings = execute_findings(&report);
    assert!(
        findings.iter().any(|finding| {
            finding["error_type"] == "ValueError" && finding["input_classification"] == "valid"
        }),
        "expected valid ValueError finding from target code, got: {findings:#?}"
    );
}

// ── A3: Retired name heuristics vs explicit court-jester-properties ──────────

#[tokio::test]
async fn python_explicit_nonempty_string_directive_gates_blank_output() {
    let code = r#"
# court-jester-properties nonempty_string
def display_title(value: str) -> str:
    return value.strip()
"#;
    let report = verify_fixture(code, &Language::Python).await;
    assert_eq!(
        report.verdict,
        VerificationVerdict::Fail,
        "explicit nonempty_string directive must gate blank string outputs: {report:#?}"
    );
    let findings = execute_findings(&report);
    assert!(
        findings.iter().any(|finding| {
            finding["oracle"]["kind"] == serde_json::to_value(OracleKind::DeclaredProperty).unwrap()
                && finding["confidence"]
                    == serde_json::to_value(FindingConfidence::Authoritative).unwrap()
        }),
        "expected authoritative declared_property finding, got: {findings:#?}"
    );
}

#[tokio::test]
async fn retired_name_heuristics_produce_zero_advisory_findings_without_directives() {
    let py_code = r#"
def canonical_query(params: dict[str, object]) -> str:
    return "&".join(f"{k}={v}" for k, v in sorted(params.items()))
"#;
    let py_report = verify_fixture(py_code, &Language::Python).await;
    assert_eq!(
        py_report.verdict,
        VerificationVerdict::Pass,
        "canonical_query without directive must not fail or warn on retired heuristics: {py_report:#?}"
    );
    assert!(
        execute_findings(&py_report).is_empty(),
        "expected zero findings for canonical_query without directives: {:#?}",
        execute_findings(&py_report)
    );

    let ts_code = r#"
type Config = { flags?: { betaCheckout?: boolean | null } | null } | null;

export function betaCheckoutEnabled(config: Config): boolean {
  return Boolean(config?.flags?.betaCheckout ?? true);
}

export function matchesCaret(version: string, range: string): boolean {
  return version === range;
}

export function sameValueZero(left: unknown, right: unknown): boolean {
  return left === right;
}

export function canonicalQuery(params: Record<string, unknown>): string {
  return Object.keys(params).sort().map((k) => `${k}=${String(params[k])}`).join("&");
}
"#;
    let ts_report = verify_fixture(ts_code, &Language::TypeScript).await;
    assert_eq!(
        ts_report.verdict,
        VerificationVerdict::Pass,
        "retired TS benchmark name heuristics must not fire without directives: {ts_report:#?}"
    );
    let ts_findings = execute_findings(&ts_report);
    assert!(
        ts_findings.is_empty(),
        "expected zero findings for retired TS name heuristics: {ts_findings:#?}"
    );
    let execute_stage = ts_report
        .stages
        .iter()
        .find(|stage| stage.name == "execute")
        .expect("execute stage");
    assert_eq!(execute_stage.status, StageStatus::Passed);
}

#[test]
fn synthesize_plan_reexports_are_preserved() {
    // Compile-time + smoke check that all public re-exports remain intact.
    let analysis = court_jester::types::AnalysisResult {
        functions: vec![],
        classes: vec![],
        aliases: vec![],
        imports: vec![],
        module_bindings: vec![],
        complexity: 1,
        cognitive_complexity: 0,
        max_nesting_depth: 0,
        complexity_breakdown: BTreeMap::new(),
        parse_error: false,
        source_mode: court_jester::types::SourceMode::Python,
        parse_diagnostics: vec![],
    };
    assert!(synthesize_calls(&analysis, &Language::Python).is_empty());
    assert!(synthesize_plan(&analysis, &Language::TypeScript)
        .code
        .is_empty());
}
