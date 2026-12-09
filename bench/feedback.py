"""Format repair feedback and repro assertions from recorded evidence."""

from __future__ import annotations

import json
import re
from pathlib import Path
from typing import Any

from .common import TaskManifest
from .results import CommandResult
from .reporting import (
    report_verdict,
    stage_status,
    stage_is_failed,
    stage_message,
    stage_findings,
    finding_function,
    finding_input,
    finding_message,
)


def format_public_failure_feedback(items: list[CommandResult]) -> str:
    lines = [
        "public checks failed. Repair the workspace using these concrete failures.",
        "Prioritize the smallest code change that makes the public checks pass.",
    ]
    for item in items:
        if item.exit_code == 0:
            continue
        command = " ".join(item.argv)
        lines.append(f"- Command: {command}")
        stderr = Path(item.stderr_path).read_text() if Path(item.stderr_path).exists() else ""
        stdout = Path(item.stdout_path).read_text() if Path(item.stdout_path).exists() else ""
        snippet = first_nonempty_text(stderr, stdout)
        if snippet:
            lines.append(f"  Evidence: {snippet}")
    return "\n".join(lines)


def normalize_feedback_path(path: str, workspace: Path | None) -> str:
    candidate = Path(path)
    if workspace is not None and candidate.is_absolute():
        try:
            return candidate.relative_to(workspace).as_posix()
        except ValueError:
            return candidate.as_posix()
    return candidate.as_posix()


def resolve_local_import_path(source_path: Path, import_path: str) -> Path | None:
    if not import_path.startswith("."):
        return None
    target = source_path.parent / import_path
    candidates: list[Path] = []
    if target.suffix:
        candidates.append(target)
    else:
        candidates.extend(
            [
                target.with_suffix(".ts"),
                target.with_suffix(".tsx"),
                target.with_suffix(".js"),
                target.with_suffix(".jsx"),
                target / "index.ts",
                target / "index.tsx",
                target / "index.js",
                target / "index.jsx",
            ]
        )
    for candidate in candidates:
        if candidate.exists():
            return candidate
    return None


def local_import_paths(source_path: Path) -> list[str]:
    if not source_path.exists():
        return []
    text = source_path.read_text()
    imports: list[str] = []
    for match in re.finditer(
        r'^\s*(?:import|export)\s+(?:[^"\']+\s+from\s+)?["\']([^"\']+)["\']',
        text,
        re.MULTILINE,
    ):
        import_path = match.group(1)
        if import_path.startswith("."):
            imports.append(import_path)
    return imports


def infer_tests_only_owner_paths(
    *,
    workspace: Path,
    task: TaskManifest,
    failed_path: str,
) -> list[str]:
    source_path = workspace / failed_path
    verify_paths = {Path(path).as_posix() for path in task.verify_paths}
    owners: list[str] = []
    for import_path in local_import_paths(source_path):
        resolved = resolve_local_import_path(source_path, import_path)
        if resolved is None:
            continue
        relative = normalize_feedback_path(str(resolved), workspace)
        if relative != failed_path and relative in verify_paths and relative not in owners:
            owners.append(relative)
    return owners


def verify_feedback_scope_lines(
    item: dict[str, Any],
    *,
    workspace: Path | None,
    task: TaskManifest | None,
) -> list[str]:
    path = item.get("path")
    if not isinstance(path, str) or not path:
        return []
    normalized_path = normalize_feedback_path(path, workspace)
    if task is None or not task.verify_tests_only or workspace is None:
        return [f"File: {normalized_path}"]
    owner_paths = infer_tests_only_owner_paths(
        workspace=workspace,
        task=task,
        failed_path=normalized_path,
    )
    if owner_paths:
        lines = [f"Likely owner files: {', '.join(owner_paths)}"]
        if normalized_path not in owner_paths:
            lines.append(f"Related call site: {normalized_path}")
        return lines
    return [f"Related source file: {normalized_path}"]


def format_verify_feedback(
    items: list[dict[str, Any]],
    *,
    workspace: Path | None = None,
    promoted_repros: list[str] | None = None,
    task: TaskManifest | None = None,
    include_first_party_checklist: bool = False,
) -> str:
    lines = [
        "court-jester verify failed. Repair the workspace using these concrete failures.",
        "Prioritize the smallest code change that eliminates the failing repros.",
    ]
    if promoted_repros:
        lines.append("Required repros to fix on the next attempt:")
        for repro in promoted_repros:
            lines.append(f"- {repro}")
    checklist = (
        build_first_party_repair_checklist(task, items)
        if include_first_party_checklist
        else []
    )
    if checklist:
        lines.append("Court Jester repair checklist:")
        for item in checklist:
            lines.append(f"- {item}")
    for item in items:
        response = item.get("response")
        if not isinstance(response, dict) or report_verdict(response) not in {"fail", "inconclusive"}:
            continue
        for scope_line in verify_feedback_scope_lines(
            item,
            workspace=workspace,
            task=task,
        ):
            lines.append(f"- {scope_line}")
        for summary_line in summarize_verify_failures(response, task=task):
            lines.append(f"  {summary_line}")
    return "\n".join(lines)


def format_test_quality_feedback(
    items: list[dict[str, Any]],
    *,
    workspace: Path | None = None,
    max_mutants_per_file: int = 6,
) -> str:
    """Format concise mutant-hardening feedback when tests pass but mutants survive."""
    lines = [
        "court-jester test-quality mutation check found behavior-changing mutants in changed functions that survived your tests.",
        "For each surviving mutant, verify whether the implementation misses an edge case or negative behavior and strengthen your tests to reject the mutated behavior.",
    ]
    found_any = False
    for item in items:
        response = item.get("response")
        if not isinstance(response, dict):
            continue
        stages = response.get("stages")
        if not isinstance(stages, list):
            continue
        test_quality_stage = next(
            (
                stage
                for stage in stages
                if isinstance(stage, dict) and stage.get("name") == "test_quality"
            ),
            None,
        )
        if not isinstance(test_quality_stage, dict):
            continue
        detail = (
            test_quality_stage.get("detail")
            if isinstance(test_quality_stage.get("detail"), dict)
            else {}
        )
        mutants = detail.get("mutants")
        if not isinstance(mutants, list):
            continue
        survived = [
            m
            for m in mutants
            if isinstance(m, dict) and str(m.get("outcome") or "").lower() == "survived"
        ]
        if not survived:
            continue
        found_any = True
        path = item.get("path")
        normalized_path = (
            normalize_feedback_path(path, workspace)
            if isinstance(path, str) and path
            else "<unknown>"
        )
        test_path = item.get("test_file")
        if isinstance(test_path, str) and test_path:
            normalized_test = normalize_feedback_path(test_path, workspace)
            lines.append(f"- File: {normalized_path} (test: {normalized_test})")
        else:
            lines.append(f"- File: {normalized_path}")
        for entry in survived[:max_mutants_per_file]:
            mutation = (
                entry.get("mutation") if isinstance(entry.get("mutation"), dict) else {}
            )
            func = str(mutation.get("function") or "<unknown>")
            line_no = mutation.get("line")
            operator = str(mutation.get("operator") or "mutation")
            original = _truncate_feedback(str(mutation.get("original") or ""), 80)
            replacement = _truncate_feedback(str(mutation.get("replacement") or ""), 80)
            witness = _truncate_feedback(str(mutation.get("witness") or ""), 160)
            loc = f"{func} (line {line_no}, {operator})" if line_no else f"{func} ({operator})"
            summary = f"  Survived mutant in {loc}: `{original}` -> `{replacement}`"
            if witness:
                summary += f"; exercise {witness}"
            lines.append(summary)
    if not found_any:
        lines.append("- No surviving mutant details were available.")
    return "\n".join(lines)


def collect_promoted_verify_repros(language: str, items: list[dict[str, Any]]) -> list[str]:
    repros: list[str] = []
    seen: set[str] = set()
    for item in items:
        response = item.get("response")
        if not isinstance(response, dict) or report_verdict(response) != "fail":
            continue
        for stage in response.get("stages", []):
            if not stage_is_failed(stage):
                continue
            detail = stage.get("detail") if isinstance(stage.get("detail"), dict) else {}
            message = stage_message(stage).strip()
            assertion_repro = extract_assertion_repro(message, detail)
            if assertion_repro and assertion_repro not in seen:
                seen.add(assertion_repro)
                repros.append(assertion_repro)
            for finding in stage_findings(stage)[:3]:
                assertion = build_fuzz_repro_assertion(language, finding)
                if assertion and assertion not in seen:
                    seen.add(assertion)
                    repros.append(assertion)
            if len(repros) >= 3:
                return repros[:3]
    return repros[:3]


def build_first_party_repair_checklist(
    task: TaskManifest | None,
    items: list[dict[str, Any]],
) -> list[str]:
    checklist: list[str] = []
    seen: set[str] = set()

    def add(line: str) -> None:
        if line not in seen:
            seen.add(line)
            checklist.append(line)

    haystack = collect_verify_haystack(items).lower()
    if "nullish string leak" in haystack:
        add("Do not leak nullish values into output strings.")
        add("Drop dict/list/object inputs instead of converting them to strings.")
        add("Preserve the original order of any remaining valid scalar list items.")
    if "normalize" in haystack or "accent" in haystack or "non-ascii" in haystack:
        add("Normalize accepted text values before encoding them into the final output.")
    if "not defined" in haystack or "cannot find name" in haystack:
        add("Resolve the missing symbol by fixing both the definition/export and every import or call site that uses it.")
    if "referenceerror" in haystack:
        add("Do not add a new helper call unless the target symbol is also wired into the current file correctly.")
    if "assert.equal" in haystack or "assert " in haystack:
        add("Change behavior on the exact cited repro before making broader refactors.")
    if "property_violation" in haystack:
        add("Avoid cosmetic edits that leave the cited failing property unchanged.")

    return checklist[:5]


def collect_verify_haystack(items: list[dict[str, Any]]) -> str:
    chunks: list[str] = []
    for item in items:
        response = item.get("response")
        if not isinstance(response, dict):
            continue
        for stage in response.get("stages", []):
            if not isinstance(stage, dict):
                continue
            detail = stage.get("detail") if isinstance(stage.get("detail"), dict) else {}
            chunks.append(stage_message(stage))
            chunks.append(str(detail.get("stderr") or ""))
            chunks.append(str(detail.get("stdout") or ""))
            for finding in stage_findings(stage):
                chunks.append(str(finding))
    return "\n".join(chunk for chunk in chunks if chunk)


def build_fuzz_repro_assertion(language: str, failure: Any) -> str | None:
    if not isinstance(failure, dict):
        return None
    function = finding_function(failure).strip()
    input_value = finding_input(failure).strip()
    message = finding_message(failure).strip()
    if not function or not input_value:
        return None
    observed_output = extract_observed_output(message)
    if observed_output is None:
        return None
    if language == "python":
        return f"assert {function}(*{input_value}) != {json.dumps(observed_output)}"
    if language == "typescript":
        return f"expect({function}(...{input_value})).not.toBe({json.dumps(observed_output)});"
    return None


def extract_observed_output(message: str) -> str | None:
    match = re.search(r": '([^']*)'$", message)
    if not match:
        return None
    return match.group(1)


def promoted_repro_block(language: str, promoted_repros: list[str]) -> str:
    if language == "python":
        header = [
            "# Court Jester promoted repros",
            "# These cases were harvested from the previous failed verify attempt.",
        ]
        return "\n".join(header + promoted_repros)
    if language == "typescript":
        header = [
            "// Court Jester promoted repros",
            "// These cases were harvested from the previous failed verify attempt.",
        ]
        return "\n".join(header + promoted_repros)
    return "\n".join(promoted_repros)


def format_hidden_failure_feedback(items: list[CommandResult]) -> str:
    lines = [
        "hidden evaluation failed. Repair the workspace using these concrete failures.",
        "Prioritize the smallest code change that satisfies the failing hidden cases.",
    ]
    for item in items:
        if item.exit_code == 0:
            continue
        command = " ".join(item.argv)
        lines.append(f"- Command: {command}")
        stderr = Path(item.stderr_path).read_text() if Path(item.stderr_path).exists() else ""
        stdout = Path(item.stdout_path).read_text() if Path(item.stdout_path).exists() else ""
        snippet = first_nonempty_text(stderr, stdout)
        if snippet:
            lines.append(f"  Evidence: {snippet}")
    return "\n".join(lines)


def should_suppress_verify_evidence(
    *,
    task: TaskManifest | None,
    stage_name: str,
    snippet: str,
) -> bool:
    if task is None or not task.verify_tests_only:
        return False
    return stage_name == "test" and snippet.strip().lower() == "process timed out"


_MAX_TEST_FAILURE_LINES = 8


def _truncate_feedback(text: str, limit: int = 240) -> str:
    cleaned = text.strip()
    if len(cleaned) <= limit:
        return cleaned
    return cleaned[: max(0, limit - 3)].rstrip() + "..."


def _format_contract_value(
    value: Any,
    limit: int = 240,
    *,
    prefix_returned: bool = False,
) -> str:
    if isinstance(value, str):
        return _truncate_feedback(value, limit)
    if isinstance(value, dict):
        if "value" in value and len(value) == 1:
            rendered = json.dumps(value["value"], ensure_ascii=False)
            if prefix_returned:
                rendered = f"returned {rendered}"
            return _truncate_feedback(rendered, limit)
        err = value.get("error")
        if isinstance(err, dict):
            err_type = str(err.get("type") or "Error").strip()
            err_msg = str(err.get("message") or "").strip()
            return _truncate_feedback(f"{err_type}: {err_msg}" if err_msg else err_type, limit)
    return _truncate_feedback(json.dumps(value, ensure_ascii=False, sort_keys=True), limit)


def _summarize_contract_failure(detail: dict[str, Any]) -> list[str]:
    lines: list[str] = []
    failure = detail.get("failure")
    if isinstance(failure, dict):
        callable_path = str(failure.get("path") or "<unknown>")
        args_text = _truncate_feedback(json.dumps(failure.get("args", []), ensure_ascii=False), 240)
        meta_parts: list[str] = []
        oracle = failure.get("oracle")
        oracle_name = oracle.strip() if isinstance(oracle, str) and oracle.strip() else ""
        if oracle_name:
            meta_parts.append(f"oracle={oracle_name}")
        admission = failure.get("admission")
        if isinstance(admission, str) and admission.strip():
            meta_parts.append(f"admission={admission.strip()}")
        meta_suffix = f" [{', '.join(meta_parts)}]" if meta_parts else ""
        lines.append(f"Contract failure: {callable_path} args={args_text}{meta_suffix}")
        if "expected" in failure or "actual" in failure:
            expected_text = _format_contract_value(failure.get("expected"))
            actual_text = _format_contract_value(
                failure.get("actual"),
                prefix_returned=(oracle_name == "must_raise"),
            )
            lines.append(f"Expected: {expected_text} | Actual: {actual_text}")
        reason = failure.get("reason")
        if isinstance(reason, str) and reason.strip():
            lines.append(f"Reason: {_truncate_feedback(reason, 240)}")
        return lines
    reason = detail.get("reason")
    if isinstance(reason, str) and reason.strip():
        lines.append(f"Contract reason: {_truncate_feedback(reason, 240)}")
    return lines


def _extract_tap_failure_lines(stdout: str, limit: int = _MAX_TEST_FAILURE_LINES) -> list[str]:
    extracted: list[str] = []
    in_failure_block = False
    in_stack = False
    for raw_line in stdout.splitlines():
        if _is_internal_protocol_line(raw_line):
            continue
        stripped = raw_line.strip()
        if stripped.startswith("not ok "):
            extracted.append(_truncate_feedback(stripped, 240))
            in_failure_block = True
            in_stack = False
            if len(extracted) >= limit:
                break
            continue
        if in_failure_block:
            if stripped == "..." or stripped.startswith("ok ") or stripped.startswith("# Subtest:"):
                in_failure_block = False
                in_stack = False
                continue
            if stripped.startswith("stack:"):
                in_stack = True
                continue
            if in_stack:
                if raw_line.startswith("  ") and not raw_line.startswith("    "):
                    in_stack = False
                else:
                    continue
            if stripped.startswith(("expected:", "actual:", "operator:")):
                _, _, value_part = stripped.partition(":")
                if value_part.strip():
                    extracted.append(_truncate_feedback(stripped, 240))
                    if len(extracted) >= limit:
                        break
    return extracted


def _summarize_test_stage_failures(
    message: str,
    detail: dict[str, Any],
    *,
    task: TaskManifest | None,
) -> list[str]:
    lines: list[str] = []
    seen: set[str] = set()

    def add_line(prefix: str, text: str, max_len: int = 360) -> None:
        cleaned = _truncate_feedback(text, max_len)
        if not cleaned or _is_internal_protocol_line(cleaned):
            return
        if should_suppress_verify_evidence(task=task, stage_name="test", snippet=cleaned):
            return
        rendered = f"{prefix}: {cleaned}"
        if rendered not in seen and len(lines) < _MAX_TEST_FAILURE_LINES:
            seen.add(rendered)
            lines.append(rendered)

    diagnostics = detail.get("diagnostics")
    if isinstance(diagnostics, list):
        for diagnostic in diagnostics:
            if not isinstance(diagnostic, dict):
                continue
            domain = str(diagnostic.get("domain") or "").lower()
            impact = str(diagnostic.get("impact") or "").lower()
            if domain != "target_code" and impact not in {"gating", "blocking"}:
                continue
            diag_msg = str(diagnostic.get("message") or "").strip()
            if not diag_msg:
                continue
            # Strip trailing `[cmd: ...]` metadata so the assertion summary stays concise.
            diag_msg = re.sub(r"\s*\[cmd:[^\]]*\]\s*$", "", diag_msg).strip()
            diag_lines = [
                line.strip()
                for line in diag_msg.splitlines()
                if not _is_internal_protocol_line(line)
                and not (set(line.strip()) <= {"^", "~"})
            ]
            if diag_lines:
                add_line("Failure", " | ".join(diag_lines[:4]), max_len=360)

    stdout = str(detail.get("stdout") or "")
    stderr = str(detail.get("stderr") or "")
    tap_lines = _extract_tap_failure_lines(stdout, limit=_MAX_TEST_FAILURE_LINES - len(lines))
    for tap_line in tap_lines:
        add_line("Evidence", tap_line, max_len=240)

    if not lines:
        for source in (message, stderr, stdout):
            meaningful: list[str] = []
            for raw_line in source.splitlines():
                if _is_internal_protocol_line(raw_line):
                    continue
                stripped = raw_line.strip()
                if stripped.lower().startswith("tap version "):
                    continue
                meaningful.append(stripped)
            if meaningful:
                for line in meaningful[: _MAX_TEST_FAILURE_LINES - len(lines)]:
                    add_line("Evidence", line, max_len=240)
                if lines:
                    break
    return lines


def summarize_verify_failures(
    response: dict[str, Any],
    *,
    task: TaskManifest | None = None,
) -> list[str]:
    lines: list[str] = []
    for stage in response.get("stages", []):
        if stage_status(stage) not in {"failed", "inconclusive"}:
            continue
        stage_name = stage.get("name", "unknown")
        detail = stage.get("detail") if isinstance(stage.get("detail"), dict) else {}
        message = stage_message(stage).strip()
        lines.append(f"Stage: {stage_name}")

        assertion_repro = extract_assertion_repro(message, detail)
        if assertion_repro:
            lines.append(f"Counterexample: {assertion_repro}")

        contract_lines: list[str] = []
        if stage_name == "contract" or isinstance(detail.get("failure"), dict):
            contract_lines = _summarize_contract_failure(detail)
            lines.extend(contract_lines)

        findings = stage_findings(stage)
        for finding in findings[:3]:
            function = finding_function(finding) or "<unknown>"
            severity = finding.get("severity", "failure")
            input_value = finding_input(finding) or "<unknown>"
            if input_value.startswith("(") and input_value.endswith(")"):
                call_text = f"{function}{input_value}"
            else:
                call_text = f"{function} args={input_value}"
            finding_text = finding_message(finding).strip()
            lines.append(f"Repro: {call_text} -> {severity}")
            if finding_text:
                lines.append(f"Message: {finding_text}")

        if stage_name == "test":
            lines.extend(_summarize_test_stage_failures(message, detail, task=task))
        elif not contract_lines:
            snippet = first_nonempty_text(
                message,
                str(detail.get("stderr") or ""),
                str(detail.get("stdout") or ""),
            )
            if snippet and not should_suppress_verify_evidence(
                task=task,
                stage_name=stage_name,
                snippet=snippet,
            ):
                lines.append(f"Evidence: {snippet}")
    if not lines:
        lines.append("No structured verify failure details were available.")
    return lines


def extract_assertion_repro(error: str, detail: dict[str, Any]) -> str | None:
    candidates = [
        error,
        str(detail.get("stderr") or ""),
        str(detail.get("stdout") or ""),
    ]
    for value in candidates:
        for raw_line in value.splitlines():
            line = raw_line.strip()
            if not line.startswith("assert "):
                continue
            repro = line[len("assert ") :].strip()
            if repro:
                return repro[:300]
    return None


def first_nonempty_text(*values: str) -> str | None:
    for value in values:
        snippet = first_meaningful_line(value)
        if snippet:
            return snippet
    return None


def _is_internal_protocol_line(raw_line: str) -> bool:
    line = raw_line.strip()
    if not line:
        return True
    if line.startswith("__COURT_JESTER_") or line.startswith("CJ_CONTRACT_RESULT "):
        return True
    if line.startswith("[") and line.endswith("]"):
        return True
    candidate = line[1:].strip() if line.startswith("#") else line
    if candidate.startswith("{") and candidate.endswith("}"):
        try:
            parsed = json.loads(candidate)
        except json.JSONDecodeError:
            return False
        if isinstance(parsed, dict) and "event" in parsed:
            return True
    return False


def first_meaningful_line(value: str) -> str | None:
    for raw_line in value.splitlines():
        if _is_internal_protocol_line(raw_line):
            continue
        return raw_line.strip()[:240]
    return None
