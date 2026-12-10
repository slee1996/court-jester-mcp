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
    changed_files: list[str] | None = None,
    base_reference_files: list[str] | None = None,
    has_django_runtests: bool,
    has_sympy_bin_test: bool,
) -> str:
    """Build a clean-room adversarial QA prompt to generate an issue-derived spec test on base_commit."""
    ref_files = (
        list(base_reference_files)
        if base_reference_files is not None
        else list(changed_files or [])
    )
    ref_block = (
        "\n".join(f"- {path}" for path in ref_files[:8])
        if ref_files
        else "(inspect the relevant modules mentioned in the issue)"
    )
    if has_django_runtests:
        framework_guidance = (
            "Write standard Django `unittest` tests (`from django.test import SimpleTestCase` or "
            "`TestCase`) inside `{spec}` (and create an empty `tests/cj_spec_oracle/__init__.py`). "
            "Do NOT import `pytest`. Self-verify once via "
            "`python3 tests/runtests.py --verbosity 2 --settings=test_sqlite --parallel 1 cj_spec_oracle.test_spec`."
        ).format(spec=spec_relpath)
    elif has_sympy_bin_test:
        framework_guidance = (
            "Write plain `def test_*():` functions using standard Python `assert` statements inside `{spec}` "
            "(SymPy `bin/test` style; do NOT import `pytest`). Self-verify once via "
            "`python3 bin/test -C --verbose {spec}`."
        ).format(spec=spec_relpath)
    else:
        framework_guidance = (
            "Write standalone `pytest` tests (`def test_*():`) inside `{spec}` using `pytest.raises` "
            "for error/exception contracts (or standard `unittest.TestCase` if pytest is unavailable). "
            "Self-verify once via `python3 -m pytest -q {spec}`."
        ).format(spec=spec_relpath)

    return (
        "You are an independent QA engineer working in a CLEAN-ROOM checkout of the UNMODIFIED "
        "base repository (BEFORE any fix has been written).\n"
        "Your job is to author an executable specification test file that will later grade a candidate fix.\n\n"
        f"Original issue description:\n{instruction}\n\n"
        f"Relevant pre-existing modules in this unmodified base repository (read-only reference):\n"
        f"{ref_block}\n\n"
        f"Task:\nCreate ONLY `{spec_relpath}` containing 4 to 7 concise, deterministic test functions "
        "derived strictly from the original issue description and the unmodified base codebase:\n"
        "1. Direct reproduction of the exact bug/scenario described in the issue (MUST FAIL on this "
        "unmodified base checkout and PASS once properly fixed).\n"
        "2. Strict existing return-type & public API preservation: inspect the unmodified base functions' "
        "signatures, type annotations, and return values. Assert concrete return types directly "
        "(e.g., `result = fn(...)` then `assert isinstance(result, list)` — NEVER silently coerce "
        "with `list(fn(...))` or `set(fn(...))` when the base API returns a concrete collection). "
        "Preserve exact ordering, attributes, and existing side-effect invariants (e.g., verify "
        "forbidden state mutations or setup calls are NOT executed when disallowed).\n"
        "3. Error / `must_raise` contracts on malformed inputs — test invalid inputs BOTH standalone "
        "AND mixed alongside valid items in composite/delimited inputs (e.g., malformed syntax or "
        "unbalanced delimiters mixed with valid entries, missing required values, invalid types), "
        "asserting the exact exception (`pytest.raises(...)` / `assertRaises(...)`) raised by the "
        "existing codebase's CLI or public API entrypoints.\n"
        "4. Adjacent non-regression & boundary edge cases visible in the unmodified base module: "
        "read existing branches in the referenced module(s) and add regression checks for behaviors "
        "a careless fix could break (e.g., pass-through/absolute/special inputs that should remain "
        "unchanged, missing or `None` optional attributes/metadata on edge cases, multi-item or "
        "inheritance/nesting cases, and empty/boundary inputs).\n\n"
        f"Runner requirements & base self-check:\n{framework_guidance}\n"
        "Run the test file once on this unmodified base checkout to confirm:\n"
        "- Zero import, syntax, or missing-fixture errors.\n"
        "- Your bug-reproducer test(s) FAIL with clean assertion failures on this unmodified base commit.\n"
        "- Your existing-contract non-regression test(s) PASS on this unmodified base commit.\n\n"
        "Strict rules:\n"
        f"- ONLY create `{spec_relpath}`"
        + (" and `tests/cj_spec_oracle/__init__.py`" if has_django_runtests else "")
        + ". NEVER modify any existing repository file.\n"
        "- NEVER make external network calls or depend on external services.\n"
        "- NEVER invent arbitrary requirements not grounded in the issue description or unmodified base APIs.\n"
        "- Keep execution fast (< 5 seconds total) and deterministic.\n"
        "- Do NOT inspect `/testbed`, `/tests`, or any directory outside the current working directory.\n"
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
        top_diags = report.get("diagnostics")
        if isinstance(top_diags, list):
            for diag in top_diags:
                if isinstance(diag, dict):
                    dmsg = str(diag.get("message") or "").strip()
                    if dmsg and dmsg not in parts:
                        parts.append(dmsg)
        msg = stage_message(test_stage).strip()
        if msg and msg not in parts:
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
