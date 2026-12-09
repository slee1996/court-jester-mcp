"""Merge Terminal-Bench results with Court Jester telemetry and compute pilot statistics."""

from __future__ import annotations

import argparse
import json
import math
import random
import statistics
import sys
from collections import Counter, defaultdict
from datetime import datetime
from pathlib import Path
from typing import Any, Iterable

from .cj_codex_agent import VALID_POLICIES
from .select_tasks import load_manifest_tasks

_TB_INFRA_FAILURE_MODES = frozenset({"test_timeout", "parse_error"})
_AGENT_ERROR_FAILURE_MODES = frozenset(
    {
        "agent_timeout",
        "unknown_agent_error",
        "fatal_llm_parse_error",
        "context_length_exceeded",
        "output_length_exceeded",
        "agent_installation_failed",
    }
)


def _optional_ratio(numerator: float, denominator: float) -> float | None:
    if denominator <= 0:
        return None
    return float(numerator) / float(denominator)


def _nearest_rank(values: Iterable[float], percentile: float) -> float | None:
    ordered = sorted(float(v) for v in values)
    if not ordered:
        return None
    idx = max(1, math.ceil(percentile * len(ordered))) - 1
    return ordered[min(idx, len(ordered) - 1)]


def _median(values: list[float]) -> float | None:
    if not values:
        return None
    return float(statistics.median(values))


def _mean(values: list[float]) -> float | None:
    if not values:
        return None
    return float(sum(values)) / float(len(values))


def _parse_iso_ms(start_iso: str | None, end_iso: str | None) -> int | None:
    if not start_iso or not end_iso:
        return None
    try:
        start = datetime.fromisoformat(start_iso.replace("Z", "+00:00"))
        end = datetime.fromisoformat(end_iso.replace("Z", "+00:00"))
    except ValueError:
        return None
    delta_ms = int(round((end - start).total_seconds() * 1000))
    return max(0, delta_ms)


def _read_json(path: Path) -> Any:
    try:
        return json.loads(path.read_text(encoding="utf-8"))
    except (OSError, json.JSONDecodeError):
        return None


def _exact_mcnemar_two_sided(n01: int, n10: int) -> float | None:
    discordant = n01 + n10
    if discordant <= 0:
        return None
    k = min(n01, n10)
    tail = sum(math.comb(discordant, i) for i in range(k + 1)) / (2**discordant)
    return min(1.0, 2.0 * tail)


def compute_paired_stats(
    baseline_trials: dict[tuple[str, str, int], dict[str, Any]],
    candidate_trials: dict[tuple[str, str, int], dict[str, Any]],
    *,
    baseline_policy: str,
    candidate_policy: str,
    bootstrap_samples: int = 10000,
    allowed_keys: set[tuple[str, str, int]] | None = None,
) -> dict[str, Any]:
    """Compute paired lift, discordant counts (n01/n10), McNemar p-value, and bootstrap 95% CI."""
    all_keys = sorted(set(baseline_trials) | set(candidate_trials))
    if allowed_keys is not None:
        all_keys = [k for k in all_keys if k in allowed_keys]

    both_success = 0  # n11
    n01 = 0  # candidate_only: baseline failed, candidate passed
    n10 = 0  # baseline_only: baseline passed, candidate failed
    both_fail = 0  # n00
    eligible = 0
    unmatched = 0
    ineligible = 0

    differences: list[float] = []
    wall_deltas_ms: list[float] = []
    agent_wall_deltas_ms: list[float] = []
    token_deltas: list[float] = []
    gain_tasks: list[str] = []
    regression_tasks: list[str] = []

    for key in all_keys:
        left = baseline_trials.get(key)
        right = candidate_trials.get(key)
        if left is None or right is None:
            unmatched += 1
            continue
        b_res = left.get("is_resolved")
        c_res = right.get("is_resolved")
        if not isinstance(b_res, bool) or not isinstance(c_res, bool):
            ineligible += 1
            continue

        eligible += 1
        differences.append(float(c_res) - float(b_res))
        if b_res and c_res:
            both_success += 1
        elif c_res and not b_res:
            n01 += 1
            gain_tasks.append(key[1])
        elif b_res and not c_res:
            n10 += 1
            regression_tasks.append(key[1])
        else:
            both_fail += 1

        if left.get("wall_clock_ms") is not None and right.get("wall_clock_ms") is not None:
            wall_deltas_ms.append(
                float(right["wall_clock_ms"]) - float(left["wall_clock_ms"])
            )
        if (
            left.get("agent_wall_clock_ms") is not None
            and right.get("agent_wall_clock_ms") is not None
        ):
            agent_wall_deltas_ms.append(
                float(right["agent_wall_clock_ms"])
                - float(left["agent_wall_clock_ms"])
            )
        if left.get("total_tokens") is not None and right.get("total_tokens") is not None:
            token_deltas.append(
                float(right["total_tokens"]) - float(left["total_tokens"])
            )

    discordant = n01 + n10
    p_value = _exact_mcnemar_two_sided(n01, n10)
    paired_lift = _optional_ratio(n01 - n10, eligible)

    lower = upper = None
    samples = max(0, int(bootstrap_samples))
    if differences and samples > 0:
        rng = random.Random(0)
        n = len(differences)
        estimates = [
            sum(differences[rng.randrange(n)] for _ in range(n)) / n
            for _ in range(samples)
        ]
        lower = _nearest_rank(estimates, 0.025)
        upper = _nearest_rank(estimates, 0.975)

    return {
        "baseline_policy": baseline_policy,
        "candidate_policy": candidate_policy,
        "eligible": eligible,
        "unmatched": unmatched,
        "ineligible": ineligible,
        "both_success": both_success,
        "n11": both_success,
        "candidate_only": n01,
        "n01": n01,
        "baseline_only": n10,
        "n10": n10,
        "both_fail": both_fail,
        "n00": both_fail,
        "discordant": discordant,
        "baseline_pass_rate": _optional_ratio(both_success + n10, eligible),
        "candidate_pass_rate": _optional_ratio(both_success + n01, eligible),
        "paired_lift": paired_lift,
        "mcnemar_exact_p_value": p_value,
        "bootstrap_samples": samples,
        "bootstrap_ci_95": {"lower": lower, "upper": upper},
        "median_added_wall_clock_ms": _median(wall_deltas_ms),
        "median_added_agent_wall_clock_ms": _median(agent_wall_deltas_ms),
        "median_token_delta": _median(token_deltas),
        "mean_token_delta": _mean(token_deltas),
        "gain_tasks": sorted(gain_tasks),
        "regression_tasks": sorted(regression_tasks),
    }


def classify_failure_category(trial: dict[str, Any]) -> str:
    """Classify one merged trial into the stress-plan failure_category taxonomy."""
    tb_mode = str(trial.get("tb_failure_mode") or "unset").strip().lower()
    is_resolved = trial.get("is_resolved")
    policy = str(trial.get("policy") or "unknown")
    cj_applicable = bool(trial.get("court_jester_applicable"))
    verify_failures = int(trial.get("court_jester_verify_failures") or 0)
    repair_attempts = int(trial.get("court_jester_repair_attempts") or 0)
    repaired = bool(trial.get("repaired_after_verify_failure"))
    blocked_final = bool(trial.get("court_jester_blocked_final"))
    verify_infra_error = bool(trial.get("verify_infra_error"))
    cj_provenance = str(trial.get("cj_binary_provenance") or "")

    # 1. Terminal-Bench harness / grading infrastructure errors
    if tb_mode in _TB_INFRA_FAILURE_MODES or (
        is_resolved is None and tb_mode in {"unset", "none", "unknown"}
    ):
        return "terminal_bench_infra_error"

    # 2. Agent-level fatal errors / timeouts when task did not pass
    if tb_mode in _AGENT_ERROR_FAILURE_MODES and is_resolved is not True:
        return "agent_error"

    # 3. Official Terminal-Bench grader PASSED
    if is_resolved is True:
        if policy == "repair-loop" and verify_failures > 0:
            if blocked_final or repair_attempts == 0:
                return "verify_false_positive"
            if repaired:
                return "verify_caught_then_repaired"
            if verify_infra_error:
                return "success"
            return "verify_false_positive"
        return "success"

    # 4. Official Terminal-Bench grader FAILED (is_resolved is False)
    if policy != "repair-loop":
        return "terminal_bench_fail_cj_not_applicable"

    if verify_infra_error and (
        cj_provenance == "unavailable" or verify_failures == 0
    ):
        return "verify_infra_error"

    if not cj_applicable:
        return "terminal_bench_fail_cj_not_applicable"

    if verify_failures > 0:
        if repaired and not blocked_final:
            return "terminal_bench_fail_cj_passed"
        return "verify_caught_not_repaired"

    return "terminal_bench_fail_cj_passed"


def _infer_policy_from_dir(
    run_dir: Path,
    run_meta: dict[str, Any] | None,
    tb_lock: dict[str, Any] | None,
    first_telemetry: dict[str, Any] | None,
) -> str:
    if isinstance(first_telemetry, dict) and first_telemetry.get("policy"):
        return str(first_telemetry["policy"])
    if isinstance(tb_lock, dict):
        agent_lock = tb_lock.get("agent")
        if isinstance(agent_lock, dict):
            extra = agent_lock.get("extra_kwargs")
            if isinstance(extra, dict) and extra.get("policy"):
                return str(extra["policy"])
    if isinstance(run_meta, dict):
        ak = run_meta.get("agent_kwargs")
        if isinstance(ak, dict) and ak.get("policy"):
            return str(ak["policy"])
    name_lower = run_dir.name.lower()
    for policy in VALID_POLICIES:
        if name_lower.endswith(policy) or f"__{policy}" in name_lower:
            return policy
    return "unknown"


def _infer_dataset_from_run(
    run_dir: Path,
    run_meta: dict[str, Any] | None,
    tb_lock: dict[str, Any] | None,
    manifest_lookup: dict[str, dict[str, Any]],
    task_ids: list[str],
) -> tuple[str, str]:
    if isinstance(run_meta, dict) and run_meta.get("dataset_name"):
        return (
            str(run_meta["dataset_name"]),
            str(run_meta.get("dataset_version") or "unknown"),
        )
    if isinstance(tb_lock, dict):
        ds_lock = tb_lock.get("dataset")
        if isinstance(ds_lock, dict) and ds_lock.get("name"):
            return (
                str(ds_lock["name"]),
                str(ds_lock.get("version") or "unknown"),
            )
    for tid in task_ids:
        if tid in manifest_lookup and manifest_lookup[tid].get("dataset"):
            return (
                str(manifest_lookup[tid]["dataset"]),
                str(manifest_lookup[tid].get("dataset_version") or "unknown"),
            )
    name_lower = run_dir.name.lower()
    if "swebench" in name_lower:
        return "swebench-verified", "head"
    if "terminal-bench-core" in name_lower or "core" in name_lower:
        return "terminal-bench-core", "0.1.1"
    return "unknown", "unknown"


def _extract_attempt_index(trial_name: str, seen_counts: dict[str, int], task_id: str) -> int:
    # Terminal-Bench names trials like `<task_id>.<attempt>-of-<total>.<run_id>`
    parts = trial_name.split(".")
    for part in parts:
        if "-of-" in part:
            head, _, tail = part.partition("-of-")
            if head.isdigit() and tail.isdigit():
                return max(0, int(head) - 1)
    idx = seen_counts[task_id]
    seen_counts[task_id] += 1
    return idx


def load_run_directory(
    run_dir: Path,
    *,
    explicit_policy: str | None = None,
    explicit_dataset: str | None = None,
    explicit_dataset_version: str | None = None,
    manifest_lookup: dict[str, dict[str, Any]] | None = None,
) -> list[dict[str, Any]]:
    """Load and merge all trials in one Terminal-Bench run directory."""
    manifest_lookup = manifest_lookup or {}
    run_meta = _read_json(run_dir / "run_metadata.json")
    tb_lock = _read_json(run_dir / "tb.lock")
    top_results = _read_json(run_dir / "results.json")

    raw_trials: list[dict[str, Any]] = []
    if isinstance(top_results, dict) and isinstance(top_results.get("results"), list):
        raw_trials = [r for r in top_results["results"] if isinstance(r, dict)]
    else:
        # Fallback for partial/interrupted runs: read per-trial results.json files
        for path in sorted(run_dir.glob("*/*/results.json")):
            loaded = _read_json(path)
            if isinstance(loaded, dict):
                raw_trials.append(loaded)

    # Pre-load telemetries to infer policy if needed
    telemetries: dict[tuple[str, str], dict[str, Any] | None] = {}
    first_telemetry: dict[str, Any] | None = None
    for raw in raw_trials:
        task_id = str(raw.get("task_id") or "")
        trial_name = str(raw.get("trial_name") or "")
        tel_path = run_dir / task_id / trial_name / "agent-logs" / "cj_telemetry.json"
        tel = _read_json(tel_path) if tel_path.is_file() else None
        if not isinstance(tel, dict):
            tel = None
        telemetries[(task_id, trial_name)] = tel
        if first_telemetry is None and tel is not None:
            first_telemetry = tel

    task_ids = [str(r.get("task_id") or "") for r in raw_trials if r.get("task_id")]
    policy = explicit_policy or _infer_policy_from_dir(
        run_dir, run_meta, tb_lock, first_telemetry
    )
    inferred_ds, inferred_ver = _infer_dataset_from_run(
        run_dir, run_meta, tb_lock, manifest_lookup, task_ids
    )
    dataset = explicit_dataset or inferred_ds
    dataset_version = explicit_dataset_version or inferred_ver

    tb_version = "unknown"
    if isinstance(tb_lock, dict) and isinstance(tb_lock.get("harness"), dict):
        lock_ver = tb_lock["harness"].get("version")
        if lock_ver:
            tb_version = str(lock_ver)
    if tb_version == "unknown" and isinstance(run_meta, dict) and run_meta.get("commit_hash"):
        tb_version = str(run_meta["commit_hash"])

    seen_counts: defaultdict[str, int] = defaultdict(int)
    merged: list[dict[str, Any]] = []

    for raw in raw_trials:
        task_id = str(raw.get("task_id") or "")
        trial_name = str(raw.get("trial_name") or "")
        if not task_id:
            continue
        attempt_idx = _extract_attempt_index(trial_name, seen_counts, task_id)
        tel = telemetries.get((task_id, trial_name)) or {}
        manifest_entry = manifest_lookup.get(task_id, {})

        is_resolved = raw.get("is_resolved")
        if is_resolved is not None:
            is_resolved = bool(is_resolved)

        tb_failure_mode = str(raw.get("failure_mode") or "unset").lower()
        trial_dir = run_dir / task_id / trial_name
        post_test_pane = trial_dir / "panes" / "post-test.txt"
        test_stdout_path = str(post_test_pane) if post_test_pane.is_file() else None

        timings_ms = tel.get("timings_ms") if isinstance(tel.get("timings_ms"), dict) else {}
        if tel.get("paired_replay") and isinstance(timings_ms.get("total_ms"), (int, float)):
            agent_wall_ms = int(timings_ms["total_ms"])
        else:
            agent_wall_ms = _parse_iso_ms(
                raw.get("agent_started_at"), raw.get("agent_ended_at")
            )
            if agent_wall_ms is None and isinstance(timings_ms.get("total_ms"), (int, float)):
                agent_wall_ms = int(timings_ms["total_ms"])

        trial_wall_ms = _parse_iso_ms(
            raw.get("trial_started_at"), raw.get("trial_ended_at")
        )
        if trial_wall_ms is None:
            trial_wall_ms = agent_wall_ms

        test_wall_ms = _parse_iso_ms(
            raw.get("test_started_at"), raw.get("test_ended_at")
        )

        verify_round1_ms = int(timings_ms.get("verify_round1_ms") or 0)
        verify_round2_ms = int(timings_ms.get("verify_round2_ms") or 0)
        verify_total_ms = verify_round1_ms + verify_round2_ms

        tokens_dict = tel.get("tokens") if isinstance(tel.get("tokens"), dict) else {}
        in_tok = raw.get("total_input_tokens")
        if in_tok is None:
            in_tok = tokens_dict.get("total_input_tokens")
        out_tok = raw.get("total_output_tokens")
        if out_tok is None:
            out_tok = tokens_dict.get("total_output_tokens")
        total_tok = (
            int(in_tok) + int(out_tok)
            if isinstance(in_tok, int) and isinstance(out_tok, int)
            else None
        )

        tb_result_str = (
            "pass" if is_resolved is True else "fail" if is_resolved is False else "error"
        )

        checked_files = tel.get("court_jester_changed_files_checked")
        if not isinstance(checked_files, list):
            checked_files = tel.get("changed_files_checked")
        if not isinstance(checked_files, list):
            checked_files = []

        record: dict[str, Any] = {
            "terminal_bench_version": tb_version,
            "dataset": str(manifest_entry.get("dataset") or dataset),
            "dataset_version": str(
                manifest_entry.get("dataset_version") or dataset_version
            ),
            "run_id": (
                str(run_meta.get("run_id"))
                if isinstance(run_meta, dict) and run_meta.get("run_id")
                else run_dir.name
            ),
            "policy": str(tel.get("policy") or policy),
            "model_name": str(
                tel.get("model_name")
                or (run_meta.get("model_name") if isinstance(run_meta, dict) else None)
                or "unknown"
            ),
            "terminal_bench_task_id": task_id,
            "task_id": task_id,
            "trial_name": trial_name,
            "attempt_index": attempt_idx,
            "terminal_bench_category": str(
                manifest_entry.get("category")
                or manifest_entry.get("bucket")
                or "unknown"
            ),
            "difficulty": str(manifest_entry.get("difficulty") or "unknown"),
            "expected_language": str(
                manifest_entry.get("expected_language")
                or manifest_entry.get("language")
                or "unknown"
            ),
            "terminal_bench_result": tb_result_str,
            "is_resolved": is_resolved,
            "tb_failure_mode": tb_failure_mode,
            "terminal_bench_test_stdout_path": test_stdout_path,
            "terminal_bench_test_stderr_path": None,
            "has_telemetry": bool(tel),
            "container_arch": tel.get("container_arch"),
            "published_binary_compatible": tel.get("published_binary_compatible"),
            "published_binary_probe_stderr": tel.get("published_binary_probe_stderr", ""),
            "cj_binary_provenance": tel.get("cj_binary_provenance", "unknown"),
            "cj_binary_sha256": tel.get("cj_binary_sha256"),
            "court_jester_applicable": bool(tel.get("court_jester_applicable", False)),
            "changed_files_all": tel.get("changed_files_all", []),
            "court_jester_changed_files_checked": checked_files,
            "court_jester_verify_failures": int(
                tel.get("court_jester_verify_failures") or 0
            ),
            "court_jester_verify_failures_final": int(
                tel.get("court_jester_verify_failures_final") or 0
            ),
            "court_jester_repair_attempts": int(
                tel.get("court_jester_repair_attempts") or 0
            ),
            "repaired_after_verify_failure": bool(
                tel.get("repaired_after_verify_failure", False)
            ),
            "court_jester_blocked_final": bool(
                tel.get("court_jester_blocked_final", False)
            ),
            "verify_infra_error": bool(tel.get("verify_infra_error", False)),
            "verify_round1": tel.get("verify_round1", []),
            "verify_round2": tel.get("verify_round2", []),
            "auth_cleaned": tel.get("auth_cleaned"),
            "agent_error": tel.get("agent_error"),
            "wall_clock_ms": trial_wall_ms,
            "agent_wall_clock_ms": agent_wall_ms,
            "test_wall_clock_ms": test_wall_ms,
            "verify_total_ms": verify_total_ms,
            "total_input_tokens": in_tok,
            "total_output_tokens": out_tok,
            "total_tokens": total_tok,
        }
        record["failure_category"] = classify_failure_category(record)
        merged.append(record)

    return merged


def _summarize_verify_rounds(trials: list[dict[str, Any]], round_key: str) -> dict[str, Any]:
    file_verdicts: Counter[str] = Counter()
    task_verdicts: Counter[str] = Counter()
    stage_failures: Counter[str] = Counter()
    execute_kinds: Counter[str] = Counter()
    language_files: Counter[str] = Counter()
    module_load_blocked_files = 0
    no_inputs_reached_files = 0
    total_files = 0
    total_tasks_checked = 0

    for trial in trials:
        items = trial.get(round_key)
        if not isinstance(items, list) or not items:
            continue
        total_tasks_checked += 1
        saw_fail = False
        saw_inconclusive = False
        saw_infra = False

        for item in items:
            if not isinstance(item, dict):
                continue
            total_files += 1
            lang = str(item.get("language") or "unknown")
            language_files[lang] += 1

            verdict = item.get("verdict")
            if item.get("tool_error") is not None or verdict is None:
                file_verdicts["infra_error"] += 1
                saw_infra = True
            else:
                file_verdicts[str(verdict)] += 1
                if verdict == "fail":
                    saw_fail = True
                elif verdict == "inconclusive":
                    saw_inconclusive = True

            for st in item.get("failed_stages") or []:
                stage_failures[str(st)] += 1
            for kind in item.get("execute_failure_kinds") or []:
                execute_kinds[str(kind)] += 1
            if item.get("module_load_blocked"):
                module_load_blocked_files += 1
            if item.get("no_inputs_reached"):
                no_inputs_reached_files += 1

        if saw_fail:
            task_verdicts["fail"] += 1
        elif saw_infra:
            task_verdicts["infra_error"] += 1
        elif saw_inconclusive:
            task_verdicts["inconclusive"] += 1
        else:
            task_verdicts["pass"] += 1

    return {
        "tasks_checked": total_tasks_checked,
        "files_checked": total_files,
        "file_verdicts": dict(sorted(file_verdicts.items())),
        "task_verdicts": dict(sorted(task_verdicts.items())),
        "stage_failures": dict(sorted(stage_failures.items())),
        "execute_failure_kinds": dict(sorted(execute_kinds.items())),
        "language_file_counts": dict(sorted(language_files.items())),
        "module_load_blocked_files": module_load_blocked_files,
        "module_load_blocked_rate": _optional_ratio(module_load_blocked_files, total_files),
        "no_inputs_reached_files": no_inputs_reached_files,
        "no_inputs_reached_rate": _optional_ratio(no_inputs_reached_files, total_files),
    }


def summarize_slice(
    trials: list[dict[str, Any]],
    *,
    bootstrap_samples: int = 10000,
) -> dict[str, Any]:
    """Compute full headline & diagnostic metrics for one dataset slice or pooled cohort."""
    by_policy: dict[str, list[dict[str, Any]]] = defaultdict(list)
    indexed_by_policy: dict[str, dict[tuple[str, str, int], dict[str, Any]]] = defaultdict(dict)

    for trial in trials:
        policy = str(trial["policy"])
        by_policy[policy].append(trial)
        key = (
            str(trial["dataset"]),
            str(trial["task_id"]),
            int(trial.get("attempt_index", 0)),
        )
        indexed_by_policy[policy][key] = trial

    # Per-policy pass rates, latency, tokens, failure categories
    policy_summaries: dict[str, Any] = {}
    for policy in sorted(
        by_policy.keys(),
        key=lambda p: (
            VALID_POLICIES.index(p) if p in VALID_POLICIES else len(VALID_POLICIES),
            p,
        ),
    ):
        ptrials = by_policy[policy]
        total = len(ptrials)
        passed = sum(1 for t in ptrials if t.get("is_resolved") is True)
        failed = sum(1 for t in ptrials if t.get("is_resolved") is False)
        errors = sum(1 for t in ptrials if t.get("is_resolved") is None)
        wall_vals = [
            float(t["wall_clock_ms"])
            for t in ptrials
            if isinstance(t.get("wall_clock_ms"), (int, float))
        ]
        agent_wall_vals = [
            float(t["agent_wall_clock_ms"])
            for t in ptrials
            if isinstance(t.get("agent_wall_clock_ms"), (int, float))
        ]
        tok_vals = [
            float(t["total_tokens"])
            for t in ptrials
            if isinstance(t.get("total_tokens"), (int, float))
        ]
        fcat_counts = Counter(str(t.get("failure_category") or "unknown") for t in ptrials)
        policy_summaries[policy] = {
            "total": total,
            "passed": passed,
            "failed": failed,
            "errors": errors,
            "pass_rate": _optional_ratio(passed, total),
            "median_wall_clock_ms": _median(wall_vals),
            "median_agent_wall_clock_ms": _median(agent_wall_vals),
            "median_total_tokens": _median(tok_vals),
            "mean_total_tokens": _mean(tok_vals),
            "failure_categories": dict(sorted(fcat_counts.items())),
        }

    # Repair-loop specific Court Jester metrics
    repair_trials = by_policy.get("repair-loop", [])
    applicable_keys: set[tuple[str, str, int]] = set()
    applicable_count = 0
    python_applicable_tasks = 0
    ts_applicable_tasks = 0

    pub_compat_true = 0
    pub_compat_false = 0
    musl_fallback_count = 0
    unavailable_count = 0
    probe_stderrs: Counter[str] = Counter()

    verify_failures_triggered = 0
    repairs_attempted = 0
    repaired_after_verify_failure = 0
    verify_caught_tb_passed = 0

    fp_strict_tasks: list[str] = []
    fp_round1_baseline_pass_tasks: list[str] = []
    fp_round1_baseline_pass_regression_or_blocked: list[str] = []
    cj_passed_tb_failed_tasks: list[str] = []
    applicable_tb_passed = 0
    applicable_baseline_passed = 0
    verify_ms_values: list[float] = []

    baseline_map = indexed_by_policy.get("baseline", {})

    for t in repair_trials:
        key = (str(t["dataset"]), str(t["task_id"]), int(t.get("attempt_index", 0)))
        compat = t.get("published_binary_compatible")
        if compat is True:
            pub_compat_true += 1
        elif compat is False:
            pub_compat_false += 1
            stderr_msg = str(t.get("published_binary_probe_stderr") or "").strip()
            if stderr_msg:
                probe_stderrs[stderr_msg.splitlines()[0][:200]] += 1

        prov = str(t.get("cj_binary_provenance") or "")
        if prov == "v0.2.19-musl-compat":
            musl_fallback_count += 1
        elif prov == "unavailable":
            unavailable_count += 1

        if t.get("verify_total_ms"):
            verify_ms_values.append(float(t["verify_total_ms"]))

        if t.get("court_jester_applicable"):
            applicable_count += 1
            applicable_keys.add(key)
            r1 = t.get("verify_round1") or []
            langs = {
                str(item.get("language"))
                for item in r1
                if isinstance(item, dict) and item.get("language")
            }
            if "python" in langs:
                python_applicable_tasks += 1
            if "typescript" in langs:
                ts_applicable_tasks += 1

            if t.get("is_resolved") is True:
                applicable_tb_passed += 1
            b_trial = baseline_map.get(key)
            if b_trial is not None and b_trial.get("is_resolved") is True:
                applicable_baseline_passed += 1

        r1_fails = int(t.get("court_jester_verify_failures") or 0)
        r_attempts = int(t.get("court_jester_repair_attempts") or 0)
        repaired_flag = bool(t.get("repaired_after_verify_failure"))
        blocked_final = bool(t.get("court_jester_blocked_final"))

        if r1_fails > 0:
            verify_failures_triggered += 1
            if r_attempts > 0:
                repairs_attempted += 1
            if repaired_flag:
                repaired_after_verify_failure += 1
            if t.get("is_resolved") is True:
                verify_caught_tb_passed += 1
                if blocked_final or r_attempts == 0:
                    fp_strict_tasks.append(str(t["task_id"]))
            b_trial = baseline_map.get(key)
            if b_trial is not None and b_trial.get("is_resolved") is True:
                fp_round1_baseline_pass_tasks.append(str(t["task_id"]))
                if t.get("is_resolved") is not True or blocked_final:
                    fp_round1_baseline_pass_regression_or_blocked.append(str(t["task_id"]))
        elif (
            t.get("court_jester_applicable")
            and t.get("is_resolved") is False
            and not t.get("verify_infra_error")
        ):
            cj_passed_tb_failed_tasks.append(str(t["task_id"]))

    # Paired comparisons (all tasks + applicable-only)
    paired_all: dict[str, Any] = {}
    paired_applicable: dict[str, Any] = {}
    for base_pol, cand_pol, label in (
        ("baseline", "repair-loop", "repair_loop_vs_baseline"),
        ("retry-once-no-verify", "repair-loop", "repair_loop_vs_retry_once_no_verify"),
        ("baseline", "retry-once-no-verify", "retry_once_no_verify_vs_baseline"),
    ):
        if base_pol in indexed_by_policy and cand_pol in indexed_by_policy:
            paired_all[label] = compute_paired_stats(
                indexed_by_policy[base_pol],
                indexed_by_policy[cand_pol],
                baseline_policy=base_pol,
                candidate_policy=cand_pol,
                bootstrap_samples=bootstrap_samples,
            )
            paired_applicable[label] = compute_paired_stats(
                indexed_by_policy[base_pol],
                indexed_by_policy[cand_pol],
                baseline_policy=base_pol,
                candidate_policy=cand_pol,
                bootstrap_samples=bootstrap_samples,
                allowed_keys=applicable_keys,
            )

    # Auth hygiene check across all policies
    with_telemetry = [t for t in trials if t.get("has_telemetry")]
    auth_cleaned_count = sum(1 for t in with_telemetry if t.get("auth_cleaned") is True)
    auth_uncleaned = [
        f"{t['policy']}/{t['task_id']}/{t['trial_name']}"
        for t in with_telemetry
        if t.get("auth_cleaned") is not True
    ]

    pub_compat_total = pub_compat_true + pub_compat_false

    return {
        "total_trials": len(trials),
        "unique_tasks": len({(t["dataset"], t["task_id"]) for t in trials}),
        "policies": policy_summaries,
        "paired_all": paired_all,
        "paired_applicable": paired_applicable,
        "applicability": {
            "repair_loop_trials": len(repair_trials),
            "applicable_trials": applicable_count,
            "applicability_rate": _optional_ratio(applicable_count, len(repair_trials)),
            "python_applicable_tasks": python_applicable_tasks,
            "typescript_applicable_tasks": ts_applicable_tasks,
            "applicable_task_ids": sorted({k[1] for k in applicable_keys}),
        },
        "binary_compatibility": {
            "probed_trials": pub_compat_total,
            "published_compatible": pub_compat_true,
            "published_incompatible": pub_compat_false,
            "published_compatibility_rate": _optional_ratio(
                pub_compat_true, pub_compat_total
            ),
            "musl_fallback_count": musl_fallback_count,
            "unavailable_count": unavailable_count,
            "probe_stderr_counts": dict(sorted(probe_stderrs.items())),
        },
        "verify_round1": _summarize_verify_rounds(repair_trials, "verify_round1"),
        "verify_round2": _summarize_verify_rounds(repair_trials, "verify_round2"),
        "catch_and_repair_funnel": {
            "applicable_tasks": applicable_count,
            "verify_failures_triggered": verify_failures_triggered,
            "verify_failure_rate": _optional_ratio(
                verify_failures_triggered, applicable_count
            ),
            "repairs_attempted": repairs_attempted,
            "repaired_after_verify_failure": repaired_after_verify_failure,
            "verify_repair_clear_rate": _optional_ratio(
                repaired_after_verify_failure, repairs_attempted
            ),
            "verify_caught_tb_passed": verify_caught_tb_passed,
            "verify_caught_tb_pass_rate": _optional_ratio(
                verify_caught_tb_passed, verify_failures_triggered
            ),
            "median_verify_ms": _median(verify_ms_values),
        },
        "false_positives": {
            "strict_cj_fail_on_tb_pass": len(fp_strict_tasks),
            "applicable_tb_passed_denominator": applicable_tb_passed,
            "strict_false_positive_rate": _optional_ratio(
                len(fp_strict_tasks), applicable_tb_passed
            ),
            "round1_fail_while_baseline_passed": len(fp_round1_baseline_pass_tasks),
            "round1_fail_baseline_passed_regression_or_blocked": len(
                fp_round1_baseline_pass_regression_or_blocked
            ),
            "applicable_baseline_passed_denominator": applicable_baseline_passed,
            "baseline_pass_false_positive_or_regression_rate": _optional_ratio(
                len(fp_round1_baseline_pass_regression_or_blocked),
                applicable_baseline_passed,
            ),
            "strict_false_positive_tasks": sorted(fp_strict_tasks),
            "round1_fail_baseline_passed_tasks": sorted(fp_round1_baseline_pass_tasks),
            "cj_passed_tb_failed_tasks": sorted(cj_passed_tb_failed_tasks),
        },
        "auth_hygiene": {
            "telemetry_trials": len(with_telemetry),
            "auth_cleaned_count": auth_cleaned_count,
            "all_auth_cleaned": len(auth_uncleaned) == 0,
            "uncleaned_trials": auth_uncleaned,
        },
    }


def _fmt_pct(value: float | None) -> str:
    if value is None:
        return "n/a"
    return f"{value * 100:.1f}%"


def _fmt_signed_pct(value: float | None) -> str:
    if value is None:
        return "n/a"
    return f"{value * 100:+.1f}pp"


def _fmt_p(value: float | None) -> str:
    if value is None:
        return "n/a"
    return f"{value:.4f}"


def _fmt_sec(ms: float | None) -> str:
    if ms is None:
        return "n/a"
    return f"{ms / 1000.0:.1f}s"


def _fmt_signed_sec(ms: float | None) -> str:
    if ms is None:
        return "n/a"
    return f"{ms / 1000.0:+.1f}s"


def _fmt_int(value: float | None) -> str:
    if value is None:
        return "n/a"
    return f"{int(round(value)):,}"


def _fmt_signed_int(value: float | None) -> str:
    if value is None:
        return "n/a"
    return f"{int(round(value)):+,}"


def render_markdown_summary(summary: dict[str, Any]) -> str:
    """Render a clean GitHub-Flavored Markdown summary report."""
    lines: list[str] = [
        "# Terminal-Bench Stress Lane Summary",
        "",
        f"- Total merged trials: **{summary['total_trials']}**",
        f"- Datasets: {', '.join(summary['datasets'].keys()) or 'none'}",
        "",
    ]

    def add_slice_section(title: str, data: dict[str, Any]) -> None:
        lines.extend([f"## {title}", ""])

        # 1. Policy pass rates
        lines.extend(
            [
                "### Pass Rate & Overhead by Policy",
                "",
                "| Policy | Passed / Total | Pass Rate | Median Wall | Median Agent | Median Tokens |",
                "|---|---:|---:|---:|---:|---:|",
            ]
        )
        for policy, stats in data["policies"].items():
            lines.append(
                f"| `{policy}` | {stats['passed']} / {stats['total']} | "
                f"{_fmt_pct(stats['pass_rate'])} | "
                f"{_fmt_sec(stats['median_wall_clock_ms'])} | "
                f"{_fmt_sec(stats['median_agent_wall_clock_ms'])} | "
                f"{_fmt_int(stats['median_total_tokens'])} |"
            )
        lines.append("")

        # 2. Paired comparisons
        if data["paired_all"]:
            lines.extend(
                [
                    "### Paired Lift Comparisons",
                    "",
                    "| Comparison | Scope | Eligible | n01 / n10 | Paired Lift | 95% Bootstrap CI | McNemar p | Median dWall | Median dTokens |",
                    "|---|---|---:|---:|---:|---|---:|---:|---:|",
                ]
            )
            for label in (
                "repair_loop_vs_baseline",
                "repair_loop_vs_retry_once_no_verify",
                "retry_once_no_verify_vs_baseline",
            ):
                for scope_name, mapping in (
                    ("all", data["paired_all"]),
                    ("cj_applicable", data["paired_applicable"]),
                ):
                    row = mapping.get(label)
                    if not row:
                        continue
                    ci = row["bootstrap_ci_95"]
                    ci_str = (
                        f"[{_fmt_signed_pct(ci['lower'])}, {_fmt_signed_pct(ci['upper'])}]"
                        if ci["lower"] is not None and ci["upper"] is not None
                        else "n/a"
                    )
                    lines.append(
                        f"| `{row['candidate_policy']}` vs `{row['baseline_policy']}` | "
                        f"{scope_name} | {row['eligible']} | "
                        f"+{row['n01']} / -{row['n10']} | "
                        f"{_fmt_signed_pct(row['paired_lift'])} | {ci_str} | "
                        f"{_fmt_p(row['mcnemar_exact_p_value'])} | "
                        f"{_fmt_signed_sec(row['median_added_wall_clock_ms'])} | "
                        f"{_fmt_signed_int(row['median_token_delta'])} |"
                    )
            lines.append("")

        # 3. Applicability, Binary Compatibility, Funnel & FP
        app = data["applicability"]
        bc = data["binary_compatibility"]
        fun = data["catch_and_repair_funnel"]
        fp = data["false_positives"]
        r1 = data["verify_round1"]
        auth = data["auth_hygiene"]

        lines.extend(
            [
                "### Court Jester Diagnostics (`repair-loop`)",
                "",
                "| Metric | Value |",
                "|---|---|",
                f"| Applicability rate | {app['applicable_trials']} / {app['repair_loop_trials']} ({_fmt_pct(app['applicability_rate'])}) — py: {app['python_applicable_tasks']}, ts: {app['typescript_applicable_tasks']} |",
                f"| Published binary compatibility | {bc['published_compatible']} / {bc['probed_trials']} ({_fmt_pct(bc['published_compatibility_rate'])}), musl fallbacks: {bc['musl_fallback_count']}, unavailable: {bc['unavailable_count']} |",
                f"| Round 1 verify file verdicts | `{json.dumps(r1['file_verdicts'], sort_keys=True)}` (files={r1['files_checked']}) |",
                f"| Round 1 stage failures | `{json.dumps(r1['stage_failures'], sort_keys=True)}` |",
                f"| Round 1 execute failure kinds | `{json.dumps(r1['execute_failure_kinds'], sort_keys=True)}` |",
                f"| Module-load blocked / No-inputs-reached | {r1['module_load_blocked_files']} ({_fmt_pct(r1['module_load_blocked_rate'])}) / {r1['no_inputs_reached_files']} ({_fmt_pct(r1['no_inputs_reached_rate'])}) |",
                f"| Verify failures triggered -> repairs -> CJ cleared -> TB passed | {fun['verify_failures_triggered']} -> {fun['repairs_attempted']} -> {fun['repaired_after_verify_failure']} -> {fun['verify_caught_tb_passed']} (TB pass on caught: {_fmt_pct(fun['verify_caught_tb_pass_rate'])}) |",
                f"| Strict verifier false positives (CJ fail on TB pass) | {fp['strict_cj_fail_on_tb_pass']} / {fp['applicable_tb_passed_denominator']} ({_fmt_pct(fp['strict_false_positive_rate'])}) |",
                f"| Round 1 CJ fail while baseline passed (regression/blocked) | {fp['round1_fail_while_baseline_passed']} ({fp['round1_fail_baseline_passed_regression_or_blocked']}) |",
                f"| Median Court Jester verify time | {_fmt_sec(fun['median_verify_ms'])} |",
                f"| Auth cleaned hygiene | {auth['auth_cleaned_count']} / {auth['telemetry_trials']} (all cleaned: `{auth['all_auth_cleaned']}`) |",
                "",
            ]
        )

        # 4. Failure categories
        lines.extend(
            [
                "### Failure Category Breakdown",
                "",
                "| Policy | Categories |",
                "|---|---|",
            ]
        )
        for policy, stats in data["policies"].items():
            lines.append(
                f"| `{policy}` | `{json.dumps(stats['failure_categories'], sort_keys=True)}` |"
            )
        lines.append("")

    add_slice_section("Pooled Summary", summary["pooled"])
    for dataset_name, ds_summary in summary["datasets"].items():
        add_slice_section(f"Dataset: `{dataset_name}`", ds_summary)

    return "\n".join(lines).rstrip() + "\n"


def discover_run_dirs(
    *,
    pilot_dir: Path | None,
    explicit_run_dirs: list[str],
) -> list[tuple[Path, str | None, str | None, str | None]]:
    """Return list of (run_dir, policy_override, dataset_override, dataset_version_override)."""
    discovered: list[tuple[Path, str | None, str | None, str | None]] = []
    seen: set[Path] = set()

    if pilot_dir is not None:
        manifest_path = pilot_dir / "pilot_run_manifest.json"
        if manifest_path.is_file():
            loaded = _read_json(manifest_path)
            if isinstance(loaded, dict):
                entries = loaded.get("executions") or loaded.get("runs") or []
                for entry in entries:
                    if not isinstance(entry, dict) or not entry.get("run_dir"):
                        continue
                    rdir = Path(str(entry["run_dir"]))
                    if not rdir.is_dir():
                        alt = pilot_dir / str(entry.get("run_id") or "")
                        if alt.is_dir():
                            rdir = alt
                    if rdir.is_dir() and rdir.resolve() not in seen:
                        seen.add(rdir.resolve())
                        discovered.append(
                            (
                                rdir,
                                entry.get("policy"),
                                entry.get("dataset"),
                                entry.get("dataset_version"),
                            )
                        )
        if pilot_dir.is_dir():
            for child in sorted(pilot_dir.iterdir(), key=lambda p: p.name):
                if not child.is_dir():
                    continue
                if (
                    (child / "results.json").is_file()
                    or (child / "run_metadata.json").is_file()
                    or any(child.glob("*/*/results.json"))
                ):
                    if child.resolve() not in seen:
                        seen.add(child.resolve())
                        discovered.append((child, None, None, None))

    for spec in explicit_run_dirs:
        policy_override: str | None = None
        path_str = spec
        if "=" in spec:
            maybe_pol, maybe_path = spec.split("=", 1)
            if maybe_pol.strip() in VALID_POLICIES:
                policy_override = maybe_pol.strip()
                path_str = maybe_path
        rdir = Path(path_str)
        if rdir.is_dir() and rdir.resolve() not in seen:
            seen.add(rdir.resolve())
            discovered.append((rdir, policy_override, None, None))

    return discovered


def collect_pilot_results(
    *,
    pilot_dir: Path | None = None,
    run_dirs: list[str] | None = None,
    manifest_path: Path | None = None,
    bootstrap_samples: int = 10000,
) -> dict[str, Any]:
    manifest_lookup: dict[str, dict[str, Any]] = {}
    if manifest_path is not None and manifest_path.is_file():
        for entry in load_manifest_tasks(manifest_path, include_backups=True):
            manifest_lookup[str(entry["task_id"])] = entry

    discovered = discover_run_dirs(
        pilot_dir=pilot_dir,
        explicit_run_dirs=run_dirs or [],
    )
    if not discovered:
        raise ValueError(
            "No Terminal-Bench run directories found. Provide --pilot-dir or --run-dir."
        )

    all_trials: list[dict[str, Any]] = []
    for rdir, pol_override, ds_override, ds_ver_override in discovered:
        all_trials.extend(
            load_run_directory(
                rdir,
                explicit_policy=pol_override,
                explicit_dataset=ds_override,
                explicit_dataset_version=ds_ver_override,
                manifest_lookup=manifest_lookup,
            )
        )

    by_dataset: dict[str, list[dict[str, Any]]] = defaultdict(list)
    for trial in all_trials:
        by_dataset[str(trial["dataset"])].append(trial)

    dataset_summaries = {
        ds_name: summarize_slice(ds_trials, bootstrap_samples=bootstrap_samples)
        for ds_name, ds_trials in sorted(by_dataset.items())
    }
    pooled_summary = summarize_slice(all_trials, bootstrap_samples=bootstrap_samples)

    return {
        "schema_version": 1,
        "total_trials": len(all_trials),
        "run_dirs": [str(rdir) for rdir, _, _, _ in discovered],
        "pooled": pooled_summary,
        "datasets": dataset_summaries,
        "trials": all_trials,
    }


def _build_arg_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(
        description="Merge Terminal-Bench results.json with cj_telemetry.json and compute pilot statistics."
    )
    parser.add_argument(
        "--pilot-dir",
        type=Path,
        default=None,
        help="Pilot output directory containing pilot_run_manifest.json or policy run subdirs",
    )
    parser.add_argument(
        "--run-dir",
        action="append",
        default=[],
        help="Explicit run directory (or policy=/path/to/run_dir); repeatable",
    )
    parser.add_argument(
        "--manifest",
        type=Path,
        default=None,
        help="Optional pinned task manifest JSON for attaching task metadata",
    )
    parser.add_argument(
        "--bootstrap-samples",
        type=int,
        default=10000,
        help="Deterministic bootstrap resamples for paired 95%% CI (default 10000)",
    )
    parser.add_argument(
        "--json-out",
        type=Path,
        default=None,
        help="Path to write summary.json (defaults to <pilot-dir>/summary.json if --pilot-dir set)",
    )
    parser.add_argument(
        "--md-out",
        type=Path,
        default=None,
        help="Path to write summary.md (defaults to <pilot-dir>/summary.md if --pilot-dir set)",
    )
    return parser


def main(argv: list[str] | None = None) -> int:
    parser = _build_arg_parser()
    args = parser.parse_args(argv)

    try:
        summary = collect_pilot_results(
            pilot_dir=args.pilot_dir,
            run_dirs=args.run_dir,
            manifest_path=args.manifest,
            bootstrap_samples=args.bootstrap_samples,
        )
    except ValueError as exc:
        print(f"Error: {exc}", file=sys.stderr)
        return 2

    markdown = render_markdown_summary(summary)

    json_out = args.json_out or (
        args.pilot_dir / "summary.json" if args.pilot_dir is not None else None
    )
    md_out = args.md_out or (
        args.pilot_dir / "summary.md" if args.pilot_dir is not None else None
    )

    if json_out is not None:
        json_out.parent.mkdir(parents=True, exist_ok=True)
        json_out.write_text(
            json.dumps(summary, indent=2, sort_keys=True) + "\n", encoding="utf-8"
        )
    if md_out is not None:
        md_out.parent.mkdir(parents=True, exist_ok=True)
        md_out.write_text(markdown, encoding="utf-8")

    print(markdown)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
