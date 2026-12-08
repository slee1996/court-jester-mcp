"""Compare Jev and local selectors against isolated hidden fixture contracts.

The hidden evaluator runs after selection and is never serialized into the
provider prompt. This is a discovery signal, not an agent-repair benchmark:
the verifier must produce evidence on defective fixtures and stay clean on
known-good controls.
"""

from __future__ import annotations

import argparse
import json
import os
import shutil
import subprocess
import sys
import time
from pathlib import Path
from typing import Any

from .fuzz_effectiveness import report_findings, run_verify
from .jev_compare import (
    KNOWN_ARMS,
    ARMS,
    BENCH_ROOT,
    PROVIDER,
    _file_digest,
    _git_revision,
    _selector_detail,
    selector_fallback,
)


DEFAULT_TASKS = (
    "py-query-string-canonicalization",
    "py-query-string-canonicalization-known-good",
    "ts-query-string-canonicalization",
    "ts-query-string-canonicalization-known-good",
    "ts-semver-caret-prerelease",
    "ts-semver-caret-prerelease-known-good",
    "ts-feature-flag-explicit-false",
    "ts-feature-flag-explicit-false-known-good",
)
TASK_ROOT = BENCH_ROOT / "tasks"
REPO_ROOT = BENCH_ROOT / "repos"


def load_hidden_cases(task_ids: list[str]) -> list[dict[str, Any]]:
    cases: list[dict[str, Any]] = []
    for task_id in task_ids:
        path = TASK_ROOT / f"{task_id}.json"
        task = json.loads(path.read_text(encoding="utf-8"))
        fixture = REPO_ROOT / task["repo_fixture"]
        source_rel = task["verify_paths"][0]
        source = fixture / source_rel
        known_good = task_id.endswith("-known-good")
        cases.append(
            {
                "id": task_id,
                "language": task["language"],
                "source": str(source.relative_to(BENCH_ROOT)),
                "source_path": source.resolve(),
                "fixture_path": fixture.resolve(),
                "verify_path": source_rel,
                "setup_commands": task.get("setup_commands", []),
                "hidden_command_template": task["hidden_check_command"],
                "hidden_expected_failure": not known_good,
                "family": task_id.rsplit("-", 1)[0] if known_good else task_id,
            }
        )
    return cases


def _expand_command(command: list[str], workspace: Path) -> list[str]:
    expanded = [
        sys.executable if item == "python" else item
        for item in command
    ]
    return [
        item.replace("{bench_root}", str(BENCH_ROOT)).replace("{workspace}", str(workspace))
        for item in expanded
    ]


def _prepare_workspace(case: dict[str, Any], output_dir: Path) -> tuple[Path, Path]:
    workspace = output_dir / "workspace"
    shutil.copytree(case["fixture_path"], workspace)
    for command in case["setup_commands"]:
        completed = subprocess.run(
            _expand_command(command, workspace),
            cwd=workspace,
            capture_output=True,
            text=True,
            check=False,
            timeout=30,
        )
        if completed.returncode != 0:
            raise RuntimeError(f"setup command failed for {case['id']}: {completed.stderr.strip()}")
    return workspace, workspace / case["verify_path"]


def _run_hidden(case: dict[str, Any], workspace: Path) -> dict[str, Any]:
    started = time.monotonic()
    try:
        completed = subprocess.run(
            _expand_command(case["hidden_command_template"], workspace),
            cwd=workspace,
            capture_output=True,
            text=True,
            check=False,
            timeout=30,
        )
        return {
            "exit_code": completed.returncode,
            "failed": completed.returncode != 0,
            "expected_failure": case["hidden_expected_failure"],
            "matched": (completed.returncode != 0) == case["hidden_expected_failure"],
            "duration_ms": int((time.monotonic() - started) * 1000),
        }
    except (OSError, subprocess.TimeoutExpired) as error:
        return {
            "error": type(error).__name__,
            "failed": None,
            "expected_failure": case["hidden_expected_failure"],
            "matched": False,
            "duration_ms": int((time.monotonic() - started) * 1000),
        }


def _run_arm(
    binary: Path,
    case: dict[str, Any],
    arm: str,
    output_dir: Path,
    *,
    repeat_index: int,
    seed: int,
    key_file: str | None,
    endpoint: str,
    model: str,
    max_pool: int,
    per_surface: int,
) -> dict[str, Any]:
    output_dir.mkdir(parents=True, exist_ok=True)
    workspace, source_path = _prepare_workspace(case, output_dir)
    environment = {
        "CJ_JEV_COMPARE_ARM": arm,
        "CJ_JEV_COMPARE_SEED": str(seed),
        "CJ_JEV_KEY_FILE": key_file or "",
        "CJ_JEV_ENDPOINT": endpoint,
        "CJ_JEV_MODEL": model,
        "CJ_JEV_MAX_POOL": str(max_pool),
        "CJ_JEV_PER_SURFACE": str(per_surface),
        "COURT_JESTER_LLM_PLATEAU_SELECTED_ONLY": "1",
    }
    started = time.monotonic()
    case_for_verify = {
        "id": case["id"],
        "language": case["language"],
        "source": case["source"],
    }
    if arm == "stock":
        report, baseline_duration = run_verify(
            binary,
            case_for_verify,
            output_dir,
            report_level="full",
            source_path=source_path,
            project_dir=workspace,
        )
        duration_ms = baseline_duration
    else:
        baseline, baseline_duration = run_verify(
            binary,
            case_for_verify,
            output_dir,
            report_level="full",
            source_path=source_path,
            project_dir=workspace,
        )
        (output_dir / "baseline.json").write_text(json.dumps(baseline, indent=2), encoding="utf-8")
        report, continuation_duration = run_verify(
            binary,
            case_for_verify,
            output_dir,
            ["--llm-plateau-command", str(PROVIDER)],
            report_level="full",
            environment=environment,
            source_path=source_path,
            project_dir=workspace,
        )
        duration_ms = baseline_duration + continuation_duration
    hidden = _run_hidden(case, workspace)
    finding_count = len(report_findings(report))
    discovery = hidden["matched"] and (
        finding_count > 0 if case["hidden_expected_failure"] else finding_count == 0
    )
    result = {
        "case_id": case["id"],
        "family": case["family"],
        "arm": arm,
        "repeat_index": repeat_index,
        "seed": seed,
        "hidden": hidden,
        "hidden_discovery": discovery,
        "finding_count": finding_count,
        "verdict": report.get("verdict"),
        "verifier_exit_code": report.get("_benchmark_exit_code"),
        "duration_ms": duration_ms,
        "baseline_duration_ms": baseline_duration,
        "wall_ms": int((time.monotonic() - started) * 1000),
        "selector": _selector_detail(report),
        "report_path": report.get("report_path"),
        "artifact_dir": str(output_dir),
    }
    (output_dir / "result.json").write_text(json.dumps(result, indent=2), encoding="utf-8")
    return result


def _summary(rows: list[dict[str, Any]], arm: str) -> dict[str, Any]:
    selected = [row for row in rows if row["arm"] == arm]
    hidden_bugs = [row for row in selected if row["hidden"]["expected_failure"]]
    hidden_controls = [row for row in selected if not row["hidden"]["expected_failure"]]
    return {
        "arm": arm,
        "cases": len(selected),
        "hidden_bug_cases": len(hidden_bugs),
        "hidden_discoveries": sum(bool(row["hidden_discovery"]) for row in hidden_bugs),
        "hidden_recall": (
            sum(bool(row["hidden_discovery"]) for row in hidden_bugs) / len(hidden_bugs)
            if hidden_bugs else None
        ),
        "controls": len(hidden_controls),
        "controls_clean": sum(bool(row["hidden_discovery"]) for row in hidden_controls),
        "specificity": (
            sum(bool(row["hidden_discovery"]) for row in hidden_controls) / len(hidden_controls)
            if hidden_controls else None
        ),
        "duration_ms": sum(int(row["duration_ms"]) for row in selected),
        "fallbacks": sum(selector_fallback(row.get("selector")) for row in selected),
        "bug_fallbacks": sum(
            selector_fallback(row.get("selector"))
            for row in hidden_bugs
        ),
        "bug_discoveries_from_fallback": sum(
            bool(row["hidden_discovery"]) and selector_fallback(row.get("selector"))
            for row in hidden_bugs
        ),
        "model_bug_cases": sum(not selector_fallback(row.get("selector")) for row in hidden_bugs),
        "model_discoveries": sum(
            bool(row["hidden_discovery"]) and not selector_fallback(row.get("selector"))
            for row in hidden_bugs
        ),
        "model_recall": (
            sum(bool(row["hidden_discovery"]) and not selector_fallback(row.get("selector")) for row in hidden_bugs)
            / sum(not selector_fallback(row.get("selector")) for row in hidden_bugs)
            if any(not selector_fallback(row.get("selector")) for row in hidden_bugs)
            else None
        ),
    }


def _paired(rows: list[dict[str, Any]], left: str, right: str) -> dict[str, Any]:
    left_rows = {(row["case_id"], row["repeat_index"]): row for row in rows if row["arm"] == left}
    right_rows = {(row["case_id"], row["repeat_index"]): row for row in rows if row["arm"] == right}
    both = left_only = right_only = neither = 0
    for key in sorted(set(left_rows) & set(right_rows)):
        left_hit = bool(left_rows[key]["hidden_discovery"])
        right_hit = bool(right_rows[key]["hidden_discovery"])
        if left_hit and right_hit:
            both += 1
        elif right_hit:
            right_only += 1
        elif left_hit:
            left_only += 1
        else:
            neither += 1
    total = both + left_only + right_only + neither
    return {
        "left_arm": left,
        "right_arm": right,
        "paired": total,
        "both": both,
        "left_only": left_only,
        "right_only": right_only,
        "neither": neither,
        "lift": (right_only - left_only) / total if total else None,
    }


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path, default=Path("target/debug/court-jester"))
    parser.add_argument("--tasks", default=",".join(DEFAULT_TASKS))
    parser.add_argument("--arms", default=",".join(ARMS))
    parser.add_argument("--repeats", type=int, default=1)
    parser.add_argument("--seed", type=int, default=0)
    parser.add_argument("--artifacts-dir", type=Path, required=True)
    parser.add_argument("--live", action="store_true")
    parser.add_argument("--key-file")
    parser.add_argument("--endpoint", default="https://ai-gateway.vercel.sh/typesafe/v1/systemone")
    parser.add_argument("--model", default="typesafe-ai/jev")
    parser.add_argument("--max-pool", type=int, default=64)
    parser.add_argument("--per-surface", type=int, default=8)
    args = parser.parse_args()
    arms = [item.strip() for item in args.arms.split(",") if item.strip()]
    if set(arms) - set(KNOWN_ARMS):
        raise SystemExit(f"unknown arm(s): {', '.join(sorted(set(arms) - set(KNOWN_ARMS)))}")
    if {"jev", "jev-calibrated", "hybrid", "hybrid-calibrated"} & set(arms) and not args.live:
        raise SystemExit("live Jev arms require --live")
    if {"jev", "jev-calibrated", "hybrid", "hybrid-calibrated"} & set(arms) and not args.key_file:
        raise SystemExit("live Jev arms require --key-file")
    if args.repeats < 1 or args.max_pool < 1 or args.per_surface < 1:
        raise SystemExit("repeats, max-pool, and per-surface must be positive")
    cases = load_hidden_cases([item for item in args.tasks.split(",") if item])
    binary = args.binary.resolve()
    root = args.artifacts_dir.resolve()
    if root.exists() and any(root.iterdir()):
        raise SystemExit(f"artifacts directory must be new or empty: {root}")
    if not binary.is_file() or not os.access(binary, os.X_OK):
        raise SystemExit(f"verifier binary is not executable: {binary}")
    root.mkdir(parents=True, exist_ok=True)
    plan = {
        "schema_version": 1,
        "suite": "jev-hidden-discovery-v1",
        "evidence_tier": "hidden-evaluator",
        "arms": arms,
        "tasks": [case["id"] for case in cases],
        "repeats": args.repeats,
        "live": args.live,
        "git_revision": _git_revision(),
        "binary_sha256": _file_digest(binary),
        "selector": {"max_pool": args.max_pool, "per_surface": args.per_surface, "model": args.model},
    }
    (root / "plan.json").write_text(json.dumps(plan, indent=2, sort_keys=True), encoding="utf-8")
    rows: list[dict[str, Any]] = []
    for repeat_index in range(args.repeats):
        for case_index, case in enumerate(cases):
            for arm_index, arm in enumerate(arms):
                seed = args.seed + repeat_index * 100003 + case_index * 1009 + arm_index
                rows.append(
                    _run_arm(
                        binary,
                        case,
                        arm,
                        root / case["id"] / f"repeat-{repeat_index}" / arm,
                        repeat_index=repeat_index,
                        seed=seed,
                        key_file=args.key_file,
                        endpoint=args.endpoint,
                        model=args.model,
                        max_pool=args.max_pool,
                        per_surface=args.per_surface,
                    )
                )
    output = {
        **plan,
        "rows": rows,
        "arms_summary": {arm: _summary(rows, arm) for arm in arms},
        "paired": {
            "jev_vs_stock": _paired(rows, "stock", "jev") if {"stock", "jev"} <= set(arms) else None,
            "jev_vs_local_order": _paired(rows, "local-order", "jev") if {"local-order", "jev"} <= set(arms) else None,
            "jev_vs_random": _paired(rows, "random", "jev") if {"random", "jev"} <= set(arms) else None,
            "jev_calibrated_vs_jev": _paired(rows, "jev", "jev-calibrated") if {"jev", "jev-calibrated"} <= set(arms) else None,
            "jev_calibrated_vs_local_order": _paired(rows, "local-order", "jev-calibrated") if {"local-order", "jev-calibrated"} <= set(arms) else None,
            "hybrid_calibrated_vs_hybrid": _paired(rows, "hybrid", "hybrid-calibrated") if {"hybrid", "hybrid-calibrated"} <= set(arms) else None,
            "hybrid_calibrated_vs_local_order": _paired(rows, "local-order", "hybrid-calibrated") if {"local-order", "hybrid-calibrated"} <= set(arms) else None,
            "hybrid_vs_stock": _paired(rows, "stock", "hybrid") if {"stock", "hybrid"} <= set(arms) else None,
            "hybrid_vs_local_order": _paired(rows, "local-order", "hybrid") if {"local-order", "hybrid"} <= set(arms) else None,
            "hybrid_vs_jev": _paired(rows, "jev", "hybrid") if {"jev", "hybrid"} <= set(arms) else None,
        },
    }
    rendered = json.dumps(output, indent=2, sort_keys=True) + "\n"
    (root / "summary.json").write_text(rendered, encoding="utf-8")
    print(rendered, end="")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
