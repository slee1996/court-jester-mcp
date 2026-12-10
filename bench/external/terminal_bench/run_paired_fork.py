"""Resumable, disk-safe Paired Attempt-0 Fork runner for Terminal-Bench SWE-bench evaluations.

For each task in a pinned manifest:
1. Prebuilds native ARM64 image `tb__<task_id>__client` from `entry["base_image"]`.
2. Runs official `tb run` with `CourtJesterCodexAgent(policy="repair-loop", save_attempt0_patch=True)`.
   - Attempt 0 runs ONCE, saving `attempt0.patch` prior to Court Jester verify/repair.
   - Official Terminal-Bench tests grade `final.patch` -> official `repair-loop` verdict.
3. Produces the exact within-trial matched `baseline` verdict on that SAME Attempt 0 trajectory:
   - If Court Jester repair modified the workspace (`repair_changed_workspace == True`),
     runs official `tb run` with `PatchReplayAgent` applying `attempt0.patch` into a fresh
     container of the same image (0 LLM tokens, official `/tests/run-tests.sh` grading).
   - If `attempt0.patch == final.patch` (no repair edits applied), materializes a matched
     `baseline` run directory with the identical verdict and Attempt-0 tokens/timings.
4. Cleans up ONLY this task's containers and Docker images before moving to the next task.
"""

from __future__ import annotations

import argparse
import json
import math
import re
import shutil
import subprocess
import sys
import tempfile
import time
from datetime import datetime, timedelta, timezone
from pathlib import Path
from typing import Any

from .collect_results import _exact_mcnemar_two_sided
from .run_pilot import (
    AGENT_IMPORT_PATH,
    REPO_ROOT,
    _build_agent_kwargs,
    _format_timeout,
    _slugify,
    build_run_env,
    build_tb_command,
    resolve_cached_dataset_path,
    resolve_tb_binary,
)
from .select_tasks import load_manifest_tasks, validate_manifest

PATCH_REPLAY_IMPORT_PATH = (
    "bench.external.terminal_bench.cj_codex_agent:PatchReplayAgent"
)
DEFAULT_MANIFEST = (
    REPO_ROOT
    / "bench"
    / "external"
    / "terminal_bench"
    / "swebench_verified_50_v0.2.21.json"
)


def _task_slug(task_id: str) -> str:
    return re.sub(r"[^A-Za-z0-9._-]+", "-", task_id.strip()).strip("-")


def _tb_client_image(task_id: str) -> str:
    return f"tb__{task_id}__client"


def _find_single_trial_artifacts(
    run_dir: Path, task_id: str
) -> tuple[dict[str, Any] | None, dict[str, Any] | None, Path | None]:
    """Return (top_results_dict, telemetry_dict, trial_dir) for a single-task tb run dir."""
    top_results_path = run_dir / "results.json"
    top_results: dict[str, Any] | None = None
    if top_results_path.is_file():
        try:
            loaded = json.loads(top_results_path.read_text(encoding="utf-8"))
            if isinstance(loaded, dict):
                top_results = loaded
        except (OSError, json.JSONDecodeError):
            top_results = None

    trial_dir: Path | None = None
    task_root = run_dir / task_id
    if task_root.is_dir():
        candidates = sorted(p for p in task_root.iterdir() if p.is_dir())
        if candidates:
            trial_dir = candidates[0]

    telemetry: dict[str, Any] | None = None
    if trial_dir is not None:
        tel_path = trial_dir / "agent-logs" / "cj_telemetry.json"
        if tel_path.is_file():
            try:
                loaded_tel = json.loads(tel_path.read_text(encoding="utf-8"))
                if isinstance(loaded_tel, dict):
                    telemetry = loaded_tel
            except (OSError, json.JSONDecodeError):
                telemetry = None

    return top_results, telemetry, trial_dir


def _extract_resolved(top_results: dict[str, Any] | None) -> bool | None:
    if not isinstance(top_results, dict):
        return None
    results = top_results.get("results")
    if isinstance(results, list) and results and isinstance(results[0], dict):
        val = results[0].get("is_resolved")
        return bool(val) if isinstance(val, bool) else None
    return None


def _shift_iso_ms(start_iso: str | None, duration_ms: int) -> str | None:
    if not start_iso:
        return None
    try:
        start_dt = datetime.fromisoformat(start_iso.replace("Z", "+00:00"))
        end_dt = start_dt + timedelta(milliseconds=max(0, int(duration_ms)))
        return end_dt.isoformat()
    except ValueError:
        return start_iso


def materialize_identical_baseline_run(
    *,
    repair_run_dir: Path,
    baseline_run_dir: Path,
    baseline_run_id: str,
    task_id: str,
    repair_top_results: dict[str, Any],
    repair_telemetry: dict[str, Any],
) -> None:
    """Create a matched baseline run dir when repair did not modify the Attempt-0 workspace."""
    baseline_run_dir.mkdir(parents=True, exist_ok=True)
    raw_list = repair_top_results.get("results")
    raw_trial = (
        dict(raw_list[0])
        if isinstance(raw_list, list) and raw_list and isinstance(raw_list[0], dict)
        else {"task_id": task_id, "is_resolved": None, "failure_mode": "unset"}
    )

    tokens = repair_telemetry.get("tokens") or {}
    timings = repair_telemetry.get("timings_ms") or {}
    a0_in = int(tokens.get("attempt0_input") or 0)
    a0_out = int(tokens.get("attempt0_output") or 0)
    a0_ms = int(timings.get("attempt0_ms") or 0)

    baseline_trial_name = f"{task_id}.1-of-1.{baseline_run_id}"
    raw_trial["trial_name"] = baseline_trial_name
    raw_trial["total_input_tokens"] = a0_in
    raw_trial["total_output_tokens"] = a0_out
    if raw_trial.get("agent_started_at"):
        raw_trial["agent_ended_at"] = _shift_iso_ms(raw_trial["agent_started_at"], a0_ms)

    baseline_top = dict(repair_top_results)
    baseline_top["results"] = [raw_trial]
    baseline_top["paired_identical_to_repair_loop"] = True
    baseline_top["source_repair_run_id"] = repair_run_dir.name
    (baseline_run_dir / "results.json").write_text(
        json.dumps(baseline_top, indent=2, sort_keys=True) + "\n",
        encoding="utf-8",
    )

    repair_meta_path = repair_run_dir / "run_metadata.json"
    baseline_meta: dict[str, Any] = {
        "run_id": baseline_run_id,
        "dataset_name": "swebench-verified",
        "dataset_version": "head",
        "paired_identical_to_repair_loop": True,
        "source_repair_run_id": repair_run_dir.name,
        "agent_kwargs": {"policy": "baseline"},
    }
    if repair_meta_path.is_file():
        try:
            loaded_meta = json.loads(repair_meta_path.read_text(encoding="utf-8"))
            if isinstance(loaded_meta, dict):
                baseline_meta = dict(loaded_meta)
                baseline_meta["run_id"] = baseline_run_id
                baseline_meta["paired_identical_to_repair_loop"] = True
                baseline_meta["source_repair_run_id"] = repair_run_dir.name
                baseline_meta["agent_kwargs"] = {"policy": "baseline"}
        except (OSError, json.JSONDecodeError):
            pass
    (baseline_run_dir / "run_metadata.json").write_text(
        json.dumps(baseline_meta, indent=2, sort_keys=True) + "\n",
        encoding="utf-8",
    )

    trial_logs = baseline_run_dir / task_id / baseline_trial_name / "agent-logs"
    trial_logs.mkdir(parents=True, exist_ok=True)
    baseline_tel = {
        "schema_version": 1,
        "agent_name": "court-jester-paired-identical",
        "policy": "baseline",
        "paired_identical_to_repair_loop": True,
        "paired_replay": True,
        "source_run_id": repair_run_dir.name,
        "model_name": repair_telemetry.get("model_name"),
        "reasoning_effort": repair_telemetry.get("reasoning_effort"),
        "container_arch": repair_telemetry.get("container_arch"),
        "container_workdir": repair_telemetry.get("container_workdir"),
        "attempt0_patch_sha256": repair_telemetry.get("attempt0_patch_sha256"),
        "auth_cleaned": True,
        "tokens": {
            "attempt0_input": a0_in,
            "attempt0_output": a0_out,
            "attempt1_input": 0,
            "attempt1_output": 0,
            "total_input_tokens": a0_in,
            "total_output_tokens": a0_out,
        },
        "timings_ms": {
            "attempt0_ms": a0_ms,
            "total_ms": a0_ms,
        },
        "failure_mode": repair_telemetry.get("failure_mode", "none"),
        "agent_error": repair_telemetry.get("agent_error"),
    }
    (trial_logs / "cj_telemetry.json").write_text(
        json.dumps(baseline_tel, indent=2, sort_keys=True) + "\n",
        encoding="utf-8",
    )


def prebuild_arm64_task_image(
    task_id: str, base_image: str, task_dir: Path | None = None
) -> None:
    """Pull official native ARM64 SWE-bench image and tag tb__<task_id>__client.

    Reads the task's actual upstream Dockerfile when available, swapping only the
    base FROM arch (`x86_64` -> `arm64`) so uv, tmux, asciinema, /logs, and any
    task-specific setup layers stay 100% faithful to upstream Terminal-Bench.
    """
    client_tag = _tb_client_image(task_id)
    upstream_dockerfile = task_dir / "Dockerfile" if task_dir is not None else None
    if upstream_dockerfile is not None and upstream_dockerfile.is_file():
        raw = upstream_dockerfile.read_text(encoding="utf-8", errors="replace")
        dockerfile = re.sub(
            r"(?im)^(\s*FROM\s+(?:--platform=\S+\s+)?)\S+",
            rf"\1{base_image}",
            raw,
            count=1,
        )
    else:
        dockerfile = (
            f"FROM {base_image}\n"
            "RUN apt-get update && apt-get install -y git tmux asciinema curl && rm -rf /var/lib/apt/lists/*\n"
            "RUN curl -LsSf https://astral.sh/uv/0.7.13/install.sh | sh\n"
            "RUN mkdir -p /logs\n"
        )
    subprocess.run(
        ["docker", "pull", "--platform", "linux/arm64", base_image],
        check=True,
    )
    with tempfile.TemporaryDirectory(prefix="cj-prebuild-") as tmp:
        tmp_path = Path(tmp)
        (tmp_path / "Dockerfile").write_text(dockerfile, encoding="utf-8")
        subprocess.run(
            [
                "docker",
                "build",
                "--platform",
                "linux/arm64",
                "-t",
                client_tag,
                str(tmp_path),
            ],
            check=True,
        )


def cleanup_task_docker_artifacts(task_id: str, base_image: str) -> None:
    """Remove ONLY containers, images, and temporary build cache for this single SWE-bench task."""
    client_tag = _tb_client_image(task_id)
    ps = subprocess.run(
        ["docker", "ps", "-aq", "--filter", f"ancestor={client_tag}"],
        capture_output=True,
        text=True,
        check=False,
    )
    cids = [line.strip() for line in ps.stdout.splitlines() if line.strip()]
    if cids:
        subprocess.run(["docker", "rm", "-f", *cids], check=False)
    subprocess.run(["docker", "rmi", "-f", client_tag, base_image], check=False)
    subprocess.run(
        ["docker", "builder", "prune", "-f", "--keep-storage", "200MB"],
        check=False,
    )


def build_replay_tb_command(
    *,
    tb_bin: Path,
    dataset_path: Path,
    task_id: str,
    output_path: Path,
    run_id: str,
    patch_path: Path,
    source_run_id: str,
    attempt0_input_tokens: int,
    attempt0_output_tokens: int,
    attempt0_duration_ms: int,
    model_name: str,
    reasoning_effort: str,
    global_test_timeout_sec: float,
) -> list[str]:
    cmd = [
        str(tb_bin),
        "run",
        "--dataset-path",
        str(dataset_path),
        "--agent-import-path",
        PATCH_REPLAY_IMPORT_PATH,
        "--output-path",
        str(output_path),
        "--run-id",
        run_id,
        "--n-concurrent",
        "1",
        "--global-agent-timeout-sec",
        "120",
        "--global-test-timeout-sec",
        _format_timeout(global_test_timeout_sec),
        "--no-rebuild",
        "--no-cleanup",
        "--task-id",
        task_id,
        "--agent-kwarg",
        f"patch_path={patch_path}",
        "--agent-kwarg",
        "policy=baseline",
        "--agent-kwarg",
        f"source_run_id={source_run_id}",
        "--agent-kwarg",
        f"attempt0_input_tokens={attempt0_input_tokens}",
        "--agent-kwarg",
        f"attempt0_output_tokens={attempt0_output_tokens}",
        "--agent-kwarg",
        f"attempt0_duration_ms={attempt0_duration_ms}",
        "--agent-kwarg",
        f"model_name={model_name}",
        "--agent-kwarg",
        f"reasoning_effort={reasoning_effort}",
    ]
    return cmd


def _build_arg_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(
        description="Run disk-safe Paired Attempt-0 Fork evaluation on a SWE-bench manifest."
    )
    parser.add_argument("--manifest", type=Path, default=DEFAULT_MANIFEST)
    parser.add_argument("--output-path", type=Path, required=True)
    parser.add_argument("--run-prefix", default="paired50")
    parser.add_argument("--tb-bin", type=Path, default=None)
    parser.add_argument("--task-ids", default=None, help="Optional comma-separated task ID subset")
    parser.add_argument("--offset", type=int, default=0)
    parser.add_argument("--limit", type=int, default=None)
    parser.add_argument("--model-name", default="gpt-6.1-sol")
    parser.add_argument("--reasoning-effort", default="low")
    parser.add_argument("--cj-bin-dir", default="/tmp/cj-bench-arm64")
    parser.add_argument("--codex-bin-dir", default="/tmp/cj-v0.2.19-published/codex")
    parser.add_argument("--auth-path", default=str(Path.home() / ".codex" / "auth.json"))
    parser.add_argument("--attempt0-timeout-sec", type=float, default=360.0)
    parser.add_argument("--repair-timeout-sec", type=float, default=240.0)
    parser.add_argument("--verify-timeout-sec", type=float, default=120.0)
    parser.add_argument("--global-agent-timeout-sec", type=float, default=1200.0)
    parser.add_argument("--global-test-timeout-sec", type=float, default=300.0)
    parser.add_argument("--max-verify-files", type=int, default=5)
    parser.add_argument("--test-quality-mutants", type=int, default=4)
    parser.add_argument(
        "--no-repair-on-survived-mutants",
        dest="repair_on_survived_mutants",
        action="store_false",
        default=True,
    )
    parser.add_argument(
        "--verify-network",
        choices=("deny", "allow"),
        default="deny",
        help="Network/process-spawn policy passed to court-jester verify inside Docker containers",
    )
    parser.add_argument(
        "--spec-oracle",
        action="store_true",
        default=False,
        help="Opt-in: enable issue-derived adversarial spec-contract oracle with base-commit red/green validation",
    )
    parser.add_argument(
        "--spec-oracle-timeout-sec",
        type=float,
        default=180.0,
        help="Timeout in seconds for adversarial spec test synthesis",
    )
    parser.add_argument(
        "--spec-oracle-reasoning-effort",
        default="high",
        help="Codex reasoning effort for clean-room base-worktree spec synthesis (default: high)",
    )
    parser.add_argument(
        "--no-resume",
        dest="resume",
        action="store_false",
        default=True,
        help="Re-run tasks even if completed paired results already exist",
    )
    parser.add_argument(
        "--keep-images",
        action="store_true",
        default=False,
        help="Keep per-task Docker images after completion instead of removing them",
    )
    parser.add_argument("--dry-run", action="store_true", default=False)
    return parser


def main(argv: list[str] | None = None) -> int:
    parser = _build_arg_parser()
    args = parser.parse_args(argv)

    validation = validate_manifest(args.manifest, check_cache=False)
    if not validation["valid"]:
        print(f"Error: invalid manifest: {validation['errors']}", file=sys.stderr)
        return 2

    entries = load_manifest_tasks(args.manifest, include_backups=False)
    if args.task_ids:
        wanted = {t.strip() for t in args.task_ids.split(",") if t.strip()}
        entries = [e for e in entries if e["task_id"] in wanted]
    if args.offset > 0:
        entries = entries[args.offset :]
    if args.limit is not None:
        entries = entries[: args.limit]
    if not entries:
        print("Error: no tasks selected", file=sys.stderr)
        return 2

    tb_bin = resolve_tb_binary(args.tb_bin)
    output_path = args.output_path.resolve()
    dataset_path = resolve_cached_dataset_path(
        "swebench-verified", "head", [e["task_id"] for e in entries]
    )
    if dataset_path is None:
        print(
            "Error: cached swebench-verified/head dataset directory missing selected tasks.",
            file=sys.stderr,
        )
        return 2

    if args.dry_run:
        summary = {
            "manifest": str(args.manifest.resolve()),
            "output_path": str(output_path),
            "dataset_path": str(dataset_path),
            "tb_bin": str(tb_bin),
            "total_tasks": len(entries),
            "task_ids": [e["task_id"] for e in entries],
            "test_quality_mutants": args.test_quality_mutants,
            "repair_on_survived_mutants": args.repair_on_survived_mutants,
            "verify_network": args.verify_network,
            "spec_oracle": args.spec_oracle,
            "spec_oracle_timeout_sec": args.spec_oracle_timeout_sec,
            "spec_oracle_reasoning_effort": args.spec_oracle_reasoning_effort,
        }
        print(json.dumps(summary, indent=2))
        return 0

    output_path.mkdir(parents=True, exist_ok=True)
    run_env = build_run_env(REPO_ROOT)
    run_env["DOCKER_DEFAULT_PLATFORM"] = "linux/arm64"
    progress_path = output_path / "paired_progress.json"

    progress_records: list[dict[str, Any]] = []
    started_all = time.monotonic()

    for idx, entry in enumerate(entries, start=1):
        tid = str(entry["task_id"])
        base_image = str(entry["base_image"])
        slug = _task_slug(tid)
        repair_run_id = f"{_slugify(args.run_prefix)}__{slug}__swebench-verified__repair-loop"
        baseline_run_id = f"{_slugify(args.run_prefix)}__{slug}__swebench-verified__baseline"
        repair_dir = output_path / repair_run_id
        baseline_dir = output_path / baseline_run_id

        # Resume check: if both repair-loop and baseline already have valid results.json
        # (and any PatchReplayAgent run exited with apply_exit_code == 0), reuse them.
        r_top, r_tel, r_trial_dir = _find_single_trial_artifacts(repair_dir, tid)
        b_top, b_tel, _ = _find_single_trial_artifacts(baseline_dir, tid)
        baseline_apply_failed = bool(
            b_tel
            and b_tel.get("agent_name") == "court-jester-patch-replay"
            and int(b_tel.get("apply_exit_code") or 0) != 0
        )
        if (
            args.resume
            and _extract_resolved(r_top) is not None
            and _extract_resolved(b_top) is not None
            and r_tel is not None
            and not baseline_apply_failed
        ):
            print(
                f"[{idx}/{len(entries)}] {tid}: RESUMED "
                f"(baseline={'PASS' if _extract_resolved(b_top) else 'FAIL'} "
                f"repair={'PASS' if _extract_resolved(r_top) else 'FAIL'})",
                flush=True,
            )
        else:
            t_task = time.monotonic()
            print(
                f"[{idx}/{len(entries)}] {tid}: prebuilding native ARM64 image {base_image}...",
                flush=True,
            )
            try:
                prebuild_arm64_task_image(tid, base_image, task_dir=dataset_path / tid)

                # Clean partial stale dirs if re-running
                if repair_dir.exists() and not (args.resume and _extract_resolved(r_top) is not None and r_tel is not None):
                    shutil.rmtree(repair_dir, ignore_errors=True)
                if baseline_dir.exists():
                    shutil.rmtree(baseline_dir, ignore_errors=True)

                # 1. Run repair-loop with save_attempt0_patch=True
                if not (args.resume and _extract_resolved(r_top) is not None and r_tel is not None):
                    kwargs_pairs = _build_agent_kwargs(
                        policy="repair-loop",
                        model_name=args.model_name,
                        reasoning_effort=args.reasoning_effort,
                        cj_bin_dir=args.cj_bin_dir,
                        codex_bin_dir=args.codex_bin_dir,
                        auth_path=args.auth_path,
                        attempt0_timeout_sec=args.attempt0_timeout_sec,
                        repair_timeout_sec=args.repair_timeout_sec,
                        verify_timeout_sec=args.verify_timeout_sec,
                        max_verify_files=args.max_verify_files,
                        allow_musl_fallback=True,
                        test_quality_mutants=args.test_quality_mutants,
                        repair_on_survived_mutants=args.repair_on_survived_mutants,
                        save_attempt0_patch=True,
                        verify_network_policy=args.verify_network,
                        spec_oracle=args.spec_oracle,
                        spec_oracle_timeout_sec=args.spec_oracle_timeout_sec,
                        spec_oracle_reasoning_effort=args.spec_oracle_reasoning_effort,
                    )
                    repair_cmd = build_tb_command(
                        tb_bin=tb_bin,
                        dataset_spec=None,
                        dataset_path=dataset_path,
                        task_ids=[tid],
                        output_path=output_path,
                        run_id=repair_run_id,
                        n_concurrent=1,
                        n_attempts=1,
                        global_agent_timeout_sec=args.global_agent_timeout_sec,
                        global_test_timeout_sec=args.global_test_timeout_sec,
                        agent_kwargs=kwargs_pairs,
                        no_rebuild=True,
                        no_cleanup=True,
                    )
                    print(f"[{idx}/{len(entries)}] {tid}: running repair-loop...", flush=True)
                    subprocess.run(repair_cmd, env=run_env, check=False)

                r_top, r_tel, r_trial_dir = _find_single_trial_artifacts(repair_dir, tid)
                if r_top is None or r_tel is None:
                    print(
                        f"[{idx}/{len(entries)}] {tid}: WARNING repair-loop missing results/telemetry!",
                        file=sys.stderr,
                        flush=True,
                    )
                else:
                    changed_ws = bool(r_tel.get("repair_changed_workspace"))
                    attempt0_patch = (
                        r_trial_dir / "agent-logs" / "attempt0.patch"
                        if r_trial_dir is not None
                        else None
                    )
                    tokens = r_tel.get("tokens") or {}
                    timings = r_tel.get("timings_ms") or {}
                    a0_in = int(tokens.get("attempt0_input") or 0)
                    a0_out = int(tokens.get("attempt0_output") or 0)
                    a0_ms = int(timings.get("attempt0_ms") or 0)

                    if changed_ws and attempt0_patch is not None and attempt0_patch.is_file():
                        print(
                            f"[{idx}/{len(entries)}] {tid}: repair modified workspace "
                            f"(trigger={r_tel.get('repair_trigger')}); replaying attempt0.patch for official baseline grade...",
                            flush=True,
                        )
                        replay_cmd = build_replay_tb_command(
                            tb_bin=tb_bin,
                            dataset_path=dataset_path,
                            task_id=tid,
                            output_path=output_path,
                            run_id=baseline_run_id,
                            patch_path=attempt0_patch,
                            source_run_id=repair_run_id,
                            attempt0_input_tokens=a0_in,
                            attempt0_output_tokens=a0_out,
                            attempt0_duration_ms=a0_ms,
                            model_name=args.model_name,
                            reasoning_effort=args.reasoning_effort,
                            global_test_timeout_sec=args.global_test_timeout_sec,
                        )
                        subprocess.run(replay_cmd, env=run_env, check=False)
                    else:
                        materialize_identical_baseline_run(
                            repair_run_dir=repair_dir,
                            baseline_run_dir=baseline_dir,
                            baseline_run_id=baseline_run_id,
                            task_id=tid,
                            repair_top_results=r_top,
                            repair_telemetry=r_tel,
                        )
                    b_top, b_tel, _ = _find_single_trial_artifacts(baseline_dir, tid)
            finally:
                if not args.keep_images:
                    cleanup_task_docker_artifacts(tid, base_image)

            task_elapsed = time.monotonic() - t_task
            print(
                f"[{idx}/{len(entries)}] {tid}: finished in {task_elapsed:.1f}s",
                flush=True,
            )

        b_res = _extract_resolved(b_top)
        r_res = _extract_resolved(r_top)
        tel = r_tel or {}
        rec = {
            "index": idx,
            "task_id": tid,
            "repo": entry.get("repo"),
            "baseline_resolved": b_res,
            "repair_resolved": r_res,
            "repair_changed_workspace": tel.get("repair_changed_workspace"),
            "repair_trigger": tel.get("repair_trigger"),
            "verify_failures_r1": int(tel.get("court_jester_verify_failures") or 0),
            "verify_failures_r2": int(tel.get("court_jester_verify_failures_final") or 0),
            "survived_r1": int(tel.get("survived_mutants_count") or 0),
            "survived_r2": int(tel.get("survived_mutants_count_final") or 0),
            "mutants_reduced": bool(tel.get("mutants_reduced_after_hardening")),
            "spec_oracle_decision": tel.get("spec_oracle_decision"),
            "spec_oracle_triggered": bool(tel.get("spec_oracle_triggered")),
            "repaired_after_spec_oracle": bool(tel.get("repaired_after_spec_oracle")),
            "test_files_used": [
                s.get("test_file")
                for s in (tel.get("verify_round1") or [])
                if s.get("test_file")
            ],
            "auth_cleaned": tel.get("auth_cleaned"),
        }
        progress_records.append(rec)

        paired_valid = [
            p
            for p in progress_records
            if isinstance(p["baseline_resolved"], bool)
            and isinstance(p["repair_resolved"], bool)
        ]
        n_valid = len(paired_valid)
        b_pass = sum(1 for p in paired_valid if p["baseline_resolved"])
        r_pass = sum(1 for p in paired_valid if p["repair_resolved"])
        n01 = sum(1 for p in paired_valid if (not p["baseline_resolved"]) and p["repair_resolved"])
        n10 = sum(1 for p in paired_valid if p["baseline_resolved"] and (not p["repair_resolved"]))
        p_val = _exact_mcnemar_two_sided(n01, n10)
        repairs_run = sum(1 for p in progress_records if p["repair_trigger"] is not None)
        changed_count = sum(1 for p in progress_records if p["repair_changed_workspace"])

        print(
            f"  -> {tid}: B={'PASS' if b_res else 'FAIL' if b_res is False else 'ERR'} "
            f"R={'PASS' if r_res else 'FAIL' if r_res is False else 'ERR'} | "
            f"trigger={rec['repair_trigger']} spec={rec['spec_oracle_decision']} changed={rec['repair_changed_workspace']} "
            f"vf={rec['verify_failures_r1']}->{rec['verify_failures_r2']} "
            f"mut={rec['survived_r1']}->{rec['survived_r2']} tests={rec['test_files_used']} | "
            f"CUMULATIVE ({n_valid}/{len(entries)}): B={b_pass}/{n_valid} R={r_pass}/{n_valid} "
            f"(+{n01}/-{n10}, p={f'{p_val:.4f}' if p_val is not None else 'n/a'}) "
            f"repairs={repairs_run} changed={changed_count}",
            flush=True,
        )

        progress_payload = {
            "updated_at": datetime.now(timezone.utc).isoformat(),
            "elapsed_sec": round(time.monotonic() - started_all, 1),
            "completed": len(progress_records),
            "total": len(entries),
            "paired_valid": n_valid,
            "baseline_resolved": b_pass,
            "repair_resolved": r_pass,
            "n01_gains": n01,
            "n10_regressions": n10,
            "mcnemar_exact_p_value": p_val,
            "repairs_triggered": repairs_run,
            "repairs_changed_workspace": changed_count,
            "tasks": progress_records,
        }
        progress_path.write_text(
            json.dumps(progress_payload, indent=2) + "\n", encoding="utf-8"
        )

    return 0


if __name__ == "__main__":
    raise SystemExit(main())
