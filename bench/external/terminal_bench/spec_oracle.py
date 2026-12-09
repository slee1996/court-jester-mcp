"""Issue-derived adversarial spec-contract oracle helpers for Terminal-Bench.

Synthesizes an executable, zero-leak specification test file strictly from the
original task instruction and public repository APIs (NEVER inspecting `/tests`),
then validates it against both the unmodified base commit and Attempt 0 via
`court-jester verify --tests-only` so broken/hallucinated specs fail closed.
"""

from __future__ import annotations

import posixpath
import re
from typing import Any

from bench.reporting import report_has_target_failure, report_verdict, stage_message, stage_status


def choose_spec_oracle_relpath(
    *,
    has_django_runtests: bool,
    has_sympy_bin_test: bool,
) -> tuple[str, list[str]]:
    """Return (spec_test_relpath, cleanup_paths) matching the repo's native runner."""
    if has_django_runtests:
        return (
            "tests/cj_spec_oracle/test_spec.py",
            ["tests/cj_spec_oracle"],
        )
    if has_sympy_bin_test:
        return (
            "sympy/test_cj_spec_oracle.py",
            ["sympy/test_cj_spec_oracle.py"],
        )
    return (
        "test_cj_spec_oracle.py",
        ["test_cj_spec_oracle.py"],
    )


def build_spec_oracle_prompt(
    *,
    instruction: str,
    spec_relpath: str,
    changed_files: list[str],
    has_django_runtests: bool,
    has_sympy_bin_test: bool,
) -> str:
    """Build an adversarial QA prompt to generate an issue-derived spec test file."""
    changed_block = (
        "\n".join(f"- {path}" for path in changed_files[:8])
        if changed_files
        else "(inspect the relevant modules mentioned in the issue)"
    )
    if has_django_runtests:
        framework_guidance = (
            "Write standard Django `unittest` tests (`from django.test import SimpleTestCase` or "
            "`TestCase`) inside `{spec}` (and create an empty `tests/cj_spec_oracle/__init__.py`). "
            "Do NOT import `pytest`. Ensure the tests run via "
            "`python3 tests/runtests.py --verbosity 2 --settings=test_sqlite --parallel 1 cj_spec_oracle.test_spec`."
        ).format(spec=spec_relpath)
    elif has_sympy_bin_test:
        framework_guidance = (
            "Write plain `def test_*():` functions using standard Python `assert` statements inside `{spec}` "
            "(SymPy `bin/test` style; do NOT import `pytest`). Ensure the tests run via "
            "`python3 bin/test -C --verbose {spec}`."
        ).format(spec=spec_relpath)
    else:
        framework_guidance = (
            "Write standalone `pytest` tests (`def test_*():`) inside `{spec}` using `pytest.raises` "
            "for error/exception contracts (or standard `unittest.TestCase` if pytest is unavailable)."
        ).format(spec=spec_relpath)

    return (
        "You are an independent adversarial QA engineer auditing whether the current workspace "
        "fully satisfies the original issue specification.\n\n"
        f"Original issue description:\n{instruction}\n\n"
        f"Changed files in workspace (read signatures/imports only; DO NOT edit any of them):\n"
        f"{changed_block}\n\n"
        f"Task:\nCreate ONLY `{spec_relpath}` containing 3 to 6 concise, self-contained test functions "
        "strictly derived from the original issue description:\n"
        "1. Direct reproduction of the exact bug/scenario described in the issue.\n"
        "2. Error / `must_raise` contracts: test malformed or invalid inputs adjacent to valid ones "
        "(e.g., invalid syntax/regex/arguments, missing required values, or mixed valid+invalid items) "
        "and assert the exact expected exception (`pytest.raises(...)` / `assertRaises(...)`).\n"
        "3. Exact return-type & observable API contracts: assert concrete types (e.g., `isinstance(x, list)` "
        "rather than accepting an arbitrary iterator/generator), exact field/output/markup values, and "
        "exact ordering/deduplication rules stated or implied by the issue.\n"
        "4. Multi-step / boundary edge cases directly implied by the issue (multiple inheritance/MRO, "
        "multiple items/routers/paths, empty/nested/special inputs).\n\n"
        f"Runner requirements:\n{framework_guidance}\n\n"
        "Strict rules:\n"
        f"- ONLY create `{spec_relpath}`"
        + (" and `tests/cj_spec_oracle/__init__.py`" if has_django_runtests else "")
        + ". NEVER modify any existing repository file.\n"
        "- NEVER make external network calls or depend on external services.\n"
        "- NEVER invent arbitrary requirements not grounded in the issue description or existing repo APIs.\n"
        "- Keep execution fast (< 5 seconds total) and deterministic.\n"
        "- Do not inspect `/tests` or any directory outside the workspace.\n"
    )


def is_likely_spec_authoring_error(output: str, spec_relpath: str = "") -> bool:
    """Detect broken-spec authoring mistakes (missing fixture, syntax/name/import error in spec)."""
    if not output:
        return False
    if re.search(r"fixture '[^']+' not found", output):
        return True
    if re.search(r"^\s*(?:E\s+)?(?:SyntaxError|IndentationError):", output, re.MULTILINE):
        return True
    basename = posixpath.basename(spec_relpath) if spec_relpath else ""
    if basename:
        escaped_base = re.escape(basename)
        # Pytest `--tb=short` summary frame right before the exception line:
        #   test_cj_spec_oracle.py:12: NameError
        if re.search(
            rf"{escaped_base}:\d+:\s+(?:NameError|ImportError|ModuleNotFoundError)\b",
            output,
        ):
            return True
        # Standard Python traceback where the final frame before NameError/ImportError is the spec file
        tb_frames = re.findall(r'File "([^"]+)", line \d+', output)
        if tb_frames and posixpath.basename(tb_frames[-1]) == basename:
            if re.search(
                r"^\s*(?:E\s+)?(?:NameError|ImportError|ModuleNotFoundError):",
                output,
                re.MULTILINE,
            ):
                return True
    return False


def extract_spec_test_outcome(
    report: dict[str, Any] | None,
    *,
    spec_relpath: str = "",
) -> tuple[str | None, bool, str]:
    """Extract `(verdict, has_assertion_failure, failure_summary)` from a `--tests-only` report.

    Reads the `test` stage directly so uncovered unrelated functions in the `--file` target
    never turn a passing spec test into `inconclusive`. Falls back to top-level verdict when
    a synthetic report omits the `test` stage.
    """
    if not isinstance(report, dict):
        return None, False, ""

    test_stage: dict[str, Any] | None = None
    stages = report.get("stages")
    if isinstance(stages, list):
        for stage in stages:
            if isinstance(stage, dict) and stage.get("name") == "test":
                test_stage = stage
                break

    if test_stage is not None:
        raw_status = stage_status(test_stage)
        verdict = {
            "passed": "pass",
            "failed": "fail",
            "inconclusive": "inconclusive",
        }.get(raw_status or "")
        detail = test_stage.get("detail") if isinstance(test_stage.get("detail"), dict) else {}
        if "assertion_failure" in detail:
            has_assertion_failure = bool(detail.get("assertion_failure"))
        else:
            has_assertion_failure = verdict == "fail" and report_has_target_failure(report)
        if bool(detail.get("non_target_blocking")):
            has_assertion_failure = False

        parts: list[str] = []
        msg = stage_message(test_stage).strip()
        if msg:
            parts.append(msg)
        for key in ("stdout", "stderr"):
            text = str(detail.get(key) or "").strip()
            if text and text not in parts:
                parts.append(text)
        failure_summary = "\n".join(parts).strip()
    else:
        verdict = report_verdict(report)
        has_assertion_failure = verdict == "fail" and report_has_target_failure(report)
        failure_summary = ""
        if isinstance(stages, list):
            msgs = [stage_message(s).strip() for s in stages if stage_message(s).strip()]
            failure_summary = "\n".join(msgs)

    if len(failure_summary) > 3000:
        failure_summary = failure_summary[:3000] + "\n... [truncated] ..."

    if verdict == "fail" and is_likely_spec_authoring_error(failure_summary, spec_relpath):
        has_assertion_failure = False

    return verdict, has_assertion_failure, failure_summary


def decide_spec_oracle_action(
    *,
    attempt0_verdict: str | None,
    attempt0_has_assertion_failure: bool,
    base_verdict: str | None,
    base_has_assertion_failure: bool,
) -> tuple[bool, str]:
    """Fail-closed decision on whether an issue-derived spec failure should trigger repair.

    Returns `(should_trigger_repair, reason)`:
    - Attempt 0 passed -> no repair (`spec_passed_attempt0`).
    - Attempt 0 did not produce a target assertion failure (e.g., inconclusive/module_load/
      missing fixture/sandbox denial) -> abstain (`spec_inconclusive_attempt0`).
    - Base commit passed AND Attempt 0 failed with assertion failure -> proven regression
      introduced by Attempt 0 -> trigger repair (`spec_regression_vs_base`).
    - Base commit failed with assertion failure AND Attempt 0 also failed with assertion
      failure -> verified issue reproducer still failing -> trigger repair (`spec_repro_still_failing`).
    - Base commit was inconclusive (e.g. broken import/fixture/syntax in generated spec) ->
      fail closed and abstain (`spec_invalid_on_base`).
    """
    if attempt0_verdict == "pass":
        return False, "spec_passed_attempt0"
    if attempt0_verdict != "fail" or not attempt0_has_assertion_failure:
        return False, "spec_inconclusive_attempt0"
    if base_verdict == "pass":
        return True, "spec_regression_vs_base"
    if base_verdict == "fail" and base_has_assertion_failure:
        return True, "spec_repro_still_failing"
    return False, "spec_invalid_on_base"


def format_spec_oracle_repair_prompt(
    *,
    instruction: str,
    spec_relpath: str,
    spec_code: str,
    failure_summary: str,
    decision_reason: str,
    extra_verify_feedback: str = "",
) -> str:
    """Build a crisp repair prompt grounded in the verified failing issue-spec test."""
    reason_note = (
        "This spec test PASSED on the unmodified base commit and FAILED on your edit "
        "(indicating a likely regression)."
        if decision_reason == "spec_regression_vs_base"
        else "This spec test FAILED on the unmodified base commit (reproducing the issue) "
        "and STILL FAILS on your current edit."
    )
    extra_block = (
        f"\nAdditional verification feedback:\n{extra_verify_feedback}\n"
        if extra_verify_feedback.strip()
        else ""
    )
    clipped_spec = spec_code.strip()
    if len(clipped_spec) > 4000:
        clipped_spec = clipped_spec[:4000] + "\n# ... truncated ..."
    return (
        f"Original task:\n{instruction}\n\n"
        f"Independent issue-specification audit (`{spec_relpath}`):\n"
        f"{reason_note}\n\n"
        f"Court Jester verification failure:\n{failure_summary}\n"
        f"{extra_block}\n"
        f"Spec test source (`{spec_relpath}`):\n```python\n{clipped_spec}\n```\n\n"
        "Instructions:\n"
        "1. Carefully compare the failing spec test against the original issue description.\n"
        "2. If it exposes a genuine bug, missing edge case, wrong return type, or missing exception "
        "in your implementation, fix the implementation and add matching coverage to the repository's "
        "own test suite.\n"
        f"3. Do NOT edit or weaken valid assertions in `{spec_relpath}` to paper over a real bug. "
        "Only leave an assertion unaddressed if it directly contradicts the original issue description.\n"
        "4. Verify that all relevant repository tests pass after your fix.\n"
    )
