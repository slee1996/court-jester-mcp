"""Compare Court Jester's stock plateau campaign with bounded selectors.

This is the first compatibility-tier Jev experiment. It uses the existing
verifier as the execution authority and the existing plateau protocol as the
transport boundary. It does not claim equal total-time or hidden-evaluator
evidence; its output records those limits explicitly.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import os
import platform
import subprocess
import sys
import time
from collections import defaultdict
from pathlib import Path
from typing import Any

from .fuzz_effectiveness import (
    evaluate_case,
    load_manifest,
    report_findings,
    resolve_fixture,
    run_verify,
)


BENCH_ROOT = Path(__file__).resolve().parent
DEFAULT_MANIFEST = BENCH_ROOT / "jev_compare_cases.json"
PROVIDER = Path(__file__).resolve().with_name("jev_compare_provider.py")
ARMS = ("stock", "local-order", "random", "jev", "hybrid")
OPTIONAL_ARMS = ("jev-calibrated", "hybrid-calibrated")
KNOWN_ARMS = (*ARMS, *OPTIONAL_ARMS)
LIVE_ARMS = {"jev", "jev-calibrated", "hybrid", "hybrid-calibrated"}


def selector_fallback(selector: dict[str, Any] | None) -> bool:
    if not isinstance(selector, dict):
        return False
    if bool(selector.get("fallback")):
        return True
    nested = selector.get("jev")
    return isinstance(nested, dict) and bool(nested.get("fallback"))


def load_cases(path: Path) -> tuple[dict[str, Any], list[dict[str, Any]]]:
    config = json.loads(path.read_text(encoding="utf-8"))
    if config.get("schema_version") != 1:
        raise ValueError("Jev comparison manifest must use schema_version 1")
    source = (path.parent / config.get("source_manifest", "fuzz_effectiveness_cases.json")).resolve()
    base = load_manifest(source)
    requested = config.get("cases")
    if not isinstance(requested, list) or not requested:
        raise ValueError("Jev comparison manifest must contain cases")
    metadata = {item["id"]: item for item in requested if isinstance(item, dict) and isinstance(item.get("id"), str)}
    cases = []
    for case in base["cases"]:
        item = metadata.get(case["id"])
        if item is None:
            continue
        cases.append({**case, "comparison_family": item.get("family", case["id"])})
    missing = sorted(set(metadata) - {case["id"] for case in cases})
    if missing:
        raise ValueError(f"comparison cases missing from source manifest: {', '.join(missing)}")
    return config, cases


def _file_digest(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as handle:
        for chunk in iter(lambda: handle.read(1024 * 1024), b""):
            digest.update(chunk)
    return digest.hexdigest()


def _git_revision() -> str | None:
    try:
        completed = subprocess.run(
            ["git", "rev-parse", "HEAD"],
            cwd=BENCH_ROOT.parent,
            capture_output=True,
            text=True,
            check=True,
        )
    except (OSError, subprocess.CalledProcessError):
        return None
    revision = completed.stdout.strip()
    return revision or None


def _stage(report: dict[str, Any], name: str) -> dict[str, Any] | None:
    return next((stage for stage in report.get("stages", []) if stage.get("name") == name), None)


def _selector_detail(report: dict[str, Any]) -> dict[str, Any] | None:
    stage = _stage(report, "llm_plateau_escape")
    if not isinstance(stage, dict):
        return None
    detail = stage.get("detail")
    if not isinstance(detail, dict):
        return None
    stderr = detail.get("stderr")
    if not isinstance(stderr, str):
        return None
    try:
        parsed = json.loads(stderr)
    except json.JSONDecodeError:
        return {"provider_stderr": stderr}
    return parsed if isinstance(parsed, dict) else {"provider_stderr": stderr}


def _run_arm(
    binary: Path,
    case: dict[str, Any],
    arm: str,
    output_dir: Path,
    *,
    repeat_index: int,
    seed: int,
    live: bool,
    key_file: str | None,
    endpoint: str,
    model: str,
    max_pool: int,
    per_surface: int,
) -> dict[str, Any]:
    output_dir.mkdir(parents=True, exist_ok=True)
    started = time.monotonic()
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
    if arm == "stock":
        report, duration_ms = run_verify(binary, case, output_dir, report_level="full")
        baseline_duration = duration_ms
    else:
        baseline, baseline_duration = run_verify(binary, case, output_dir, report_level="full")
        (output_dir / "baseline.json").write_text(json.dumps(baseline, indent=2), encoding="utf-8")
        report, continuation_duration = run_verify(
            binary,
            case,
            output_dir,
            ["--llm-plateau-command", str(PROVIDER)],
            report_level="full",
            environment=environment,
        )
        duration_ms = baseline_duration + continuation_duration
    comparison_only = case["id"] == "python-llm-plateau-escape"
    evaluation = None if comparison_only else evaluate_case(case, report)
    selector = _selector_detail(report)
    result = {
        "case_id": case["id"],
        "family": case.get("comparison_family", case["id"]),
        "kind": case.get("kind"),
        "arm": arm,
        "repeat_index": repeat_index,
        "seed": seed,
        "live": live,
        "matched": evaluation["matched"] if evaluation is not None else None,
        "comparison_eligible": not comparison_only,
        "comparison_note": (
            "manifest expectation depends on an injected llm-secret provider; retained for transport compatibility only"
            if comparison_only
            else None
        ),
        "evaluation": evaluation,
        "verifier_exit_code": report.get("_benchmark_exit_code"),
        "verdict": report.get("verdict"),
        "finding_count": len(report_findings(report)),
        "duration_ms": duration_ms,
        "baseline_duration_ms": baseline_duration,
        "wall_ms": int((time.monotonic() - started) * 1000),
        "report_path": report.get("report_path"),
        "plateau_stage": _stage(report, "llm_plateau_escape"),
        "selector": selector,
        "artifact_dir": str(output_dir),
    }
    (output_dir / "result.json").write_text(json.dumps(result, indent=2), encoding="utf-8")
    return result


def _arm_summary(rows: list[dict[str, Any]], arm: str) -> dict[str, Any]:
    selected = [row for row in rows if row["arm"] == arm]
    eligible = [row for row in selected if row["comparison_eligible"]]
    mutations = [row for row in eligible if row["kind"] == "mutation"]
    controls = [row for row in eligible if row["kind"] == "control"]
    model_mutations = [row for row in mutations if not selector_fallback(row.get("selector"))]
    return {
        "arm": arm,
        "cases": len(selected),
        "eligible_cases": len(eligible),
        "matched": sum(bool(row["matched"]) for row in eligible),
        "mutations": len(mutations),
        "mutations_detected": sum(bool(row["matched"]) for row in mutations),
        "mutation_recall": (sum(bool(row["matched"]) for row in mutations) / len(mutations)) if mutations else None,
        "mutation_fallbacks": sum(selector_fallback(row.get("selector")) for row in mutations),
        "model_mutations": len(model_mutations),
        "model_mutations_detected": sum(bool(row["matched"]) for row in model_mutations),
        "model_mutation_recall": (
            sum(bool(row["matched"]) for row in model_mutations) / len(model_mutations)
            if model_mutations else None
        ),
        "controls": len(controls),
        "controls_clean": sum(bool(row["matched"]) for row in controls),
        "specificity": (sum(bool(row["matched"]) for row in controls) / len(controls)) if controls else None,
        "duration_ms": sum(int(row["duration_ms"]) for row in selected),
        "fallbacks": sum(selector_fallback(row.get("selector")) for row in selected),
    }


def _paired(rows: list[dict[str, Any]], left_arm: str, right_arm: str) -> dict[str, Any]:
    left = {
        (row["case_id"], row["repeat_index"]): row
        for row in rows
        if row["arm"] == left_arm and row["comparison_eligible"]
    }
    right = {
        (row["case_id"], row["repeat_index"]): row
        for row in rows
        if row["arm"] == right_arm and row["comparison_eligible"]
    }
    both = left_only = right_only = neither = 0
    for key in sorted(set(left) & set(right)):
        l, r = bool(left[key]["matched"]), bool(right[key]["matched"])
        if l and r:
            both += 1
        elif r:
            right_only += 1
        elif l:
            left_only += 1
        else:
            neither += 1
    eligible = both + left_only + right_only + neither
    return {
        "left_arm": left_arm,
        "right_arm": right_arm,
        "eligible": eligible,
        "both_matched": both,
        "left_only": left_only,
        "right_only": right_only,
        "neither": neither,
        "paired_lift": ((right_only - left_only) / eligible) if eligible else None,
        "note": "compatibility-tier paired result; no private held-out evaluator",
    }


def parse_args() -> argparse.Namespace:
    parser = argparse.ArgumentParser(description="Compare Court Jester fuzz selectors.")
    parser.add_argument("--binary", type=Path, default=Path("target/debug/court-jester"))
    parser.add_argument("--manifest", type=Path, default=DEFAULT_MANIFEST)
    parser.add_argument("--arms", default=",".join(ARMS))
    parser.add_argument("--case", action="append", dest="case_ids", default=[])
    parser.add_argument("--repeats", type=int, default=1)
    parser.add_argument("--seed", type=int, default=0)
    parser.add_argument("--artifacts-dir", type=Path)
    parser.add_argument("--json-out", type=Path)
    parser.add_argument("--dry-run", action="store_true")
    parser.add_argument("--live", action="store_true", help="Permit live Jev requests for the jev arm.")
    parser.add_argument("--key-file")
    parser.add_argument("--endpoint", default="https://ai-gateway.vercel.sh/typesafe/v1/systemone")
    parser.add_argument("--model", default="typesafe-ai/jev")
    parser.add_argument("--max-pool", type=int, default=64)
    parser.add_argument("--per-surface", type=int, default=8)
    return parser.parse_args()


def main() -> int:
    args = parse_args()
    config, cases = load_cases(args.manifest.resolve())
    arms = [arm.strip() for arm in args.arms.split(",") if arm.strip()]
    invalid_arms = sorted(set(arms) - set(KNOWN_ARMS))
    if invalid_arms:
        raise SystemExit(f"unknown comparison arm(s): {', '.join(invalid_arms)}")
    if args.repeats < 1:
        raise SystemExit("--repeats must be positive")
    if args.max_pool < 1:
        raise SystemExit("--max-pool must be positive")
    if args.per_surface < 1:
        raise SystemExit("--per-surface must be positive")
    if set(arms) & LIVE_ARMS and not args.live and not args.dry_run:
        raise SystemExit("live Jev arms require --live; use --dry-run for planning")
    if args.live and set(arms) & LIVE_ARMS and not args.key_file:
        raise SystemExit("--live with a live Jev arm requires --key-file")
    if args.case_ids:
        wanted = set(args.case_ids)
        cases = [case for case in cases if case["id"] in wanted]
        missing = sorted(wanted - {case["id"] for case in cases})
        if missing:
            raise SystemExit(f"unknown comparison case(s): {', '.join(missing)}")
    plan = {
        "schema_version": 1,
        "suite": config.get("suite"),
        "manifest": str(args.manifest.resolve()),
        "arms": arms,
        "cases": [case["id"] for case in cases],
        "repeats": args.repeats,
        "live": args.live,
        "selector": {"max_pool": args.max_pool, "per_surface": args.per_surface, "model": args.model},
        "evidence_tier": "compatibility",
        "git_revision": _git_revision(),
        "runtime": {"python": sys.version.split()[0], "platform": platform.platform()},
    }
    if args.dry_run:
        print(json.dumps(plan, indent=2, sort_keys=True))
        return 0
    binary = args.binary.resolve()
    if not binary.is_file() or not os.access(binary, os.X_OK):
        raise SystemExit(f"verifier binary is not executable: {binary}")
    plan["binary_sha256"] = _file_digest(binary)
    plan["manifest_sha256"] = _file_digest(args.manifest.resolve())
    plan["source_sha256"] = {
        case["id"]: {
            "source": _file_digest(resolve_fixture(case["source"])),
            **(
                {"base_source": _file_digest(resolve_fixture(case["base_source"]))}
                if case.get("base_source")
                else {}
            ),
        }
        for case in cases
    }
    if args.artifacts_dir:
        root = args.artifacts_dir.resolve()
        if root.exists() and any(root.iterdir()):
            raise SystemExit(f"artifacts directory must be new or empty: {root}")
        root.mkdir(parents=True, exist_ok=True)
    else:
        root = Path("bench/results") / f"jev-compare-{int(time.time())}"
        root.mkdir(parents=True)
    (root / "plan.json").write_text(json.dumps(plan, indent=2, sort_keys=True), encoding="utf-8")
    rows: list[dict[str, Any]] = []
    for repeat_index in range(args.repeats):
        for case_index, case in enumerate(cases):
            for arm_index, arm in enumerate(arms):
                seed = args.seed + repeat_index * 100003 + case_index * 1009 + arm_index
                row = _run_arm(
                    binary,
                    case,
                    arm,
                    root / case["id"] / f"repeat-{repeat_index}" / arm,
                    repeat_index=repeat_index,
                    seed=seed,
                    live=args.live,
                    key_file=args.key_file,
                    endpoint=args.endpoint,
                    model=args.model,
                    max_pool=args.max_pool,
                    per_surface=args.per_surface,
                )
                rows.append(row)
    output = {
        "schema_version": 1,
        "suite": config.get("suite"),
        "evidence_tier": "compatibility",
        "plan": plan,
        "rows": rows,
        "arms": {arm: _arm_summary(rows, arm) for arm in arms},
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
    if args.json_out:
        args.json_out.parent.mkdir(parents=True, exist_ok=True)
        args.json_out.write_text(rendered, encoding="utf-8")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
