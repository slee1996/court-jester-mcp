"""CLI orchestrator for running Terminal-Bench pilot policies with Court Jester."""

from __future__ import annotations

import argparse
import json
import os
import re
import shlex
import shutil
import subprocess
import sys
import time
from collections import OrderedDict
from datetime import datetime, timezone
from pathlib import Path
from typing import Any

from .cj_codex_agent import VALID_POLICIES
from .select_tasks import DEFAULT_CACHE_ROOT, load_manifest_tasks, validate_manifest

REPO_ROOT = Path(__file__).resolve().parents[3]
AGENT_IMPORT_PATH = (
    "bench.external.terminal_bench.cj_codex_agent:CourtJesterCodexAgent"
)
DEFAULT_TB_BIN = Path.home() / ".local" / "bin" / "tb"
DEFAULT_OUTPUT_DIR = REPO_ROOT / "bench" / "results" / "terminal-bench-pilot"


def resolve_tb_binary(explicit: str | Path | None = None) -> Path:
    """Resolve the Terminal-Bench (`tb`) CLI executable."""
    candidates: list[Path] = []
    if explicit is not None:
        candidates.append(Path(explicit))
    which_tb = shutil.which("tb")
    if which_tb:
        candidates.append(Path(which_tb))
    candidates.append(DEFAULT_TB_BIN)
    candidates.append(Path.home() / ".local" / "bin" / "tb")

    for candidate in candidates:
        if candidate.is_file():
            return candidate
    return candidates[0] if explicit is not None else DEFAULT_TB_BIN


def parse_policies(raw: str) -> list[str]:
    policies = [part.strip() for part in raw.split(",") if part.strip()]
    if not policies:
        raise ValueError("At least one policy must be specified.")
    invalid = [p for p in policies if p not in VALID_POLICIES]
    if invalid:
        raise ValueError(
            f"Unknown policy value(s): {invalid!r}; valid choices: {', '.join(VALID_POLICIES)}"
        )
    # Deduplicate preserving order
    return list(OrderedDict.fromkeys(policies))


def parse_task_id_list(
    comma_separated: str | None, repeated: list[str] | None
) -> list[str]:
    items: list[str] = []
    if comma_separated:
        items.extend(part.strip() for part in comma_separated.split(",") if part.strip())
    if repeated:
        for raw in repeated:
            items.extend(part.strip() for part in raw.split(",") if part.strip())
    return list(OrderedDict.fromkeys(items))


def _slugify(value: str) -> str:
    slug = re.sub(r"[^A-Za-z0-9._-]+", "-", value.strip()).strip("-")
    return slug or "run"


def _format_dataset_spec(dataset: str, version: str | None) -> str:
    if "==" in dataset or not version:
        return dataset
    return f"{dataset}=={version}"


def _format_timeout(value: float) -> str:
    numeric = float(value)
    if numeric.is_integer():
        return str(int(numeric))
    return f"{numeric:g}"


def _build_agent_kwargs(
    *,
    policy: str,
    model_name: str,
    reasoning_effort: str,
    cj_bin_dir: str,
    codex_bin_dir: str,
    auth_path: str,
    attempt0_timeout_sec: float,
    repair_timeout_sec: float,
    verify_timeout_sec: float,
    max_verify_files: int,
    allow_musl_fallback: bool,
    test_quality_mutants: int = 0,
    repair_on_survived_mutants: bool = False,
    save_attempt0_patch: bool = False,
    verify_network_policy: str = "deny",
    spec_oracle: bool = False,
    spec_oracle_timeout_sec: float = 180.0,
    spec_oracle_reasoning_effort: str = "high",
) -> list[tuple[str, str]]:
    pairs = [
        ("policy", policy),
        ("model_name", model_name),
        ("reasoning_effort", reasoning_effort),
        ("cj_bin_dir", str(cj_bin_dir)),
        ("codex_bin_dir", str(codex_bin_dir)),
        ("auth_path", str(auth_path)),
        ("attempt0_timeout_sec", _format_timeout(attempt0_timeout_sec)),
        ("repair_timeout_sec", _format_timeout(repair_timeout_sec)),
        ("verify_timeout_sec", _format_timeout(verify_timeout_sec)),
        ("max_verify_files", str(int(max_verify_files))),
        ("allow_musl_fallback", "True" if allow_musl_fallback else "False"),
    ]
    if int(test_quality_mutants) > 0:
        pairs.append(("test_quality_mutants", str(int(test_quality_mutants))))
    if repair_on_survived_mutants:
        pairs.append(("repair_on_survived_mutants", "True"))
    if save_attempt0_patch:
        pairs.append(("save_attempt0_patch", "True"))
    if str(verify_network_policy or "deny").strip().lower() != "deny":
        pairs.append(
            ("verify_network_policy", str(verify_network_policy).strip().lower())
        )
    if spec_oracle:
        pairs.append(("spec_oracle", "True"))
        pairs.append(("spec_oracle_timeout_sec", _format_timeout(spec_oracle_timeout_sec)))
        pairs.append(
            (
                "spec_oracle_reasoning_effort",
                str(spec_oracle_reasoning_effort or "high").strip(),
            )
        )
    for key, val in pairs:
        if "=" in key or "=" in val:
            raise ValueError(
                f"tb --agent-kwarg does not allow '=' in key/value: {key}={val!r}"
            )
    return pairs


def build_tb_command(
    *,
    tb_bin: Path,
    dataset_spec: str | None,
    dataset_path: Path | None,
    task_ids: list[str],
    output_path: Path,
    run_id: str,
    n_concurrent: int,
    n_attempts: int,
    global_agent_timeout_sec: float,
    global_test_timeout_sec: float,
    agent_kwargs: list[tuple[str, str]],
    no_rebuild: bool = False,
    no_cleanup: bool = False,
) -> list[str]:
    """Construct exact `tb run` argv for one (dataset, policy) execution."""
    cmd: list[str] = [str(tb_bin), "run"]
    if dataset_path is not None:
        cmd.extend(["--dataset-path", str(dataset_path)])
    elif dataset_spec:
        cmd.extend(["--dataset", dataset_spec])
    else:
        raise ValueError("Either dataset_spec or dataset_path must be provided.")

    cmd.extend(["--agent-import-path", AGENT_IMPORT_PATH])
    cmd.extend(["--output-path", str(output_path)])
    cmd.extend(["--run-id", run_id])
    cmd.extend(["--n-concurrent", str(n_concurrent)])
    if n_attempts != 1:
        cmd.extend(["--n-attempts", str(n_attempts)])
    cmd.extend(["--global-agent-timeout-sec", _format_timeout(global_agent_timeout_sec)])
    cmd.extend(["--global-test-timeout-sec", _format_timeout(global_test_timeout_sec)])
    if no_rebuild:
        cmd.append("--no-rebuild")
    if no_cleanup:
        cmd.append("--no-cleanup")

    for task_id in task_ids:
        cmd.extend(["--task-id", task_id])
    for key, val in agent_kwargs:
        cmd.extend(["--agent-kwarg", f"{key}={val}"])
    return cmd


def build_run_env(repo_root: Path = REPO_ROOT) -> dict[str, str]:
    env = dict(os.environ)
    existing = env.get("PYTHONPATH", "")
    repo_str = str(repo_root)
    if existing:
        parts = existing.split(os.pathsep)
        if repo_str not in parts:
            env["PYTHONPATH"] = os.pathsep.join([repo_str, existing])
    else:
        env["PYTHONPATH"] = repo_str
    return env


def resolve_cached_dataset_path(
    dataset: str,
    version: str | None,
    task_ids: list[str],
    cache_root: Path = DEFAULT_CACHE_ROOT,
) -> Path | None:
    """Return local cached dataset dir if all selected task directories exist.

    Passing `--dataset-path` prevents `tb run` from re-cloning moving dataset
    refs (such as `swebench-verified==head`) on every policy run.
    """
    if not version:
        return None
    candidate = cache_root / dataset / version
    if not candidate.is_dir():
        return None
    if task_ids and not all((candidate / tid).is_dir() for tid in task_ids):
        return None
    return candidate


def resolve_dataset_groups(
    *,
    manifest_path: Path | None,
    dataset: str | None,
    dataset_path: Path | None,
    task_ids_filter: list[str],
    datasets_filter: list[str],
    limit: int | None,
) -> list[dict[str, Any]]:
    """Group target tasks into ordered dataset batches."""
    groups: list[dict[str, Any]] = []

    if manifest_path is not None:
        validation = validate_manifest(manifest_path, check_cache=False)
        if not validation["valid"]:
            raise ValueError(
                f"Invalid manifest {manifest_path}: {'; '.join(validation['errors'])}"
            )
        entries = load_manifest_tasks(manifest_path, include_backups=False)
        grouped: OrderedDict[tuple[str, str | None], list[str]] = OrderedDict()
        grouped_platforms: dict[tuple[str, str | None], set[str]] = {}
        for entry in entries:
            ds_name = str(entry.get("dataset") or "").strip()
            ds_ver = (
                str(entry["dataset_version"]).strip()
                if entry.get("dataset_version")
                else None
            )
            task_id = str(entry["task_id"]).strip()
            if datasets_filter and ds_name not in datasets_filter:
                continue
            if task_ids_filter and task_id not in task_ids_filter:
                continue
            grouped.setdefault((ds_name, ds_ver), []).append(task_id)
            plat = str(entry.get("docker_platform") or "").strip()
            if plat:
                grouped_platforms.setdefault((ds_name, ds_ver), set()).add(plat)

        for (ds_name, ds_ver), tids in grouped.items():
            selected = tids[:limit] if limit is not None else tids
            if not selected:
                continue
            cached_path = resolve_cached_dataset_path(ds_name, ds_ver, selected)
            platforms = grouped_platforms.get((ds_name, ds_ver), set())
            docker_platform = (
                next(iter(platforms))
                if len(platforms) == 1 and next(iter(platforms)) == "linux/amd64"
                else None
            )
            groups.append(
                {
                    "dataset": ds_name,
                    "dataset_version": ds_ver,
                    "dataset_spec": _format_dataset_spec(ds_name, ds_ver),
                    "dataset_path": cached_path,
                    "docker_platform": docker_platform,
                    "task_ids": selected,
                }
            )
    else:
        if not dataset and dataset_path is None:
            raise ValueError("Provide either --manifest, --dataset, or --dataset-path.")
        if not task_ids_filter:
            raise ValueError(
                "When not using --manifest, provide explicit --task-ids or --task-id."
            )
        ds_name = dataset or dataset_path.name  # type: ignore[union-attr]
        ds_ver: str | None = None
        if dataset and "==" in dataset:
            ds_name, ds_ver = dataset.split("==", 1)
        selected = task_ids_filter[:limit] if limit is not None else task_ids_filter
        groups.append(
            {
                "dataset": ds_name,
                "dataset_version": ds_ver,
                "dataset_spec": dataset,
                "dataset_path": dataset_path,
                "docker_platform": None,
                "task_ids": selected,
            }
        )

    if not groups:
        raise ValueError("No tasks selected after applying dataset/task filters.")
    return groups


def build_pilot_plan(args: argparse.Namespace) -> dict[str, Any]:
    tb_bin = resolve_tb_binary(args.tb_bin)
    policies = parse_policies(args.policies)
    task_ids_filter = parse_task_id_list(args.task_ids, args.task_id)
    datasets_filter = parse_task_id_list(args.datasets, None)
    groups = resolve_dataset_groups(
        manifest_path=args.manifest,
        dataset=args.dataset,
        dataset_path=args.dataset_path,
        task_ids_filter=task_ids_filter,
        datasets_filter=datasets_filter,
        limit=args.limit,
    )

    run_prefix = args.run_prefix or datetime.now(timezone.utc).strftime(
        "pilot-%Y%m%dT%H%M%SZ"
    )
    output_path = Path(args.output_path).resolve()

    runs: list[dict[str, Any]] = []
    for group in groups:
        ds_slug = _slugify(group["dataset"])
        for policy in policies:
            run_id = f"{_slugify(run_prefix)}__{ds_slug}__{_slugify(policy)}"
            kwargs_pairs = _build_agent_kwargs(
                policy=policy,
                model_name=args.model_name,
                reasoning_effort=args.reasoning_effort,
                cj_bin_dir=args.cj_bin_dir,
                codex_bin_dir=args.codex_bin_dir,
                auth_path=args.auth_path,
                attempt0_timeout_sec=args.attempt0_timeout_sec,
                repair_timeout_sec=args.repair_timeout_sec,
                verify_timeout_sec=args.verify_timeout_sec,
                max_verify_files=args.max_verify_files,
                allow_musl_fallback=args.allow_musl_fallback,
                test_quality_mutants=args.test_quality_mutants,
                repair_on_survived_mutants=args.repair_on_survived_mutants,
                save_attempt0_patch=args.save_attempt0_patch,
                verify_network_policy=args.verify_network,
                spec_oracle=args.spec_oracle,
                spec_oracle_timeout_sec=args.spec_oracle_timeout_sec,
                spec_oracle_reasoning_effort=args.spec_oracle_reasoning_effort,
            )
            argv = build_tb_command(
                tb_bin=tb_bin,
                dataset_spec=group["dataset_spec"],
                dataset_path=group["dataset_path"],
                task_ids=group["task_ids"],
                output_path=output_path,
                run_id=run_id,
                n_concurrent=args.n_concurrent,
                n_attempts=args.n_attempts,
                global_agent_timeout_sec=args.global_agent_timeout_sec,
                global_test_timeout_sec=args.global_test_timeout_sec,
                agent_kwargs=kwargs_pairs,
                no_rebuild=args.no_rebuild,
                no_cleanup=args.no_cleanup,
            )
            docker_platform = group.get("docker_platform")
            env_prefix = f"PYTHONPATH={shlex.quote(str(REPO_ROOT))} "
            if docker_platform:
                env_prefix += f"DOCKER_DEFAULT_PLATFORM={shlex.quote(docker_platform)} "
            shell_cmd = env_prefix + " ".join(shlex.quote(part) for part in argv)
            runs.append(
                {
                    "dataset": group["dataset"],
                    "dataset_version": group["dataset_version"],
                    "dataset_spec": group["dataset_spec"],
                    "docker_platform": docker_platform,
                    "policy": policy,
                    "run_id": run_id,
                    "run_dir": str(output_path / run_id),
                    "task_ids": group["task_ids"],
                    "argv": argv,
                    "shell_command": shell_cmd,
                }
            )

    return {
        "schema_version": 1,
        "repo_root": str(REPO_ROOT),
        "tb_bin": str(tb_bin),
        "tb_bin_exists": tb_bin.is_file(),
        "manifest": str(args.manifest.resolve()) if args.manifest else None,
        "output_path": str(output_path),
        "run_prefix": run_prefix,
        "policies": policies,
        "model_name": args.model_name,
        "reasoning_effort": args.reasoning_effort,
        "runs": runs,
    }


def _build_arg_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(
        description="Run Court Jester Terminal-Bench pilot policies via `tb run`."
    )
    parser.add_argument(
        "--manifest",
        type=Path,
        default=None,
        help="Path to pinned pilot task manifest JSON (e.g. pilot_tasks_v0.2.19.json)",
    )
    parser.add_argument(
        "--dataset",
        default=None,
        help="Explicit dataset name or name==version (when not using --manifest)",
    )
    parser.add_argument(
        "--dataset-path",
        type=Path,
        default=None,
        help="Explicit local dataset directory path",
    )
    parser.add_argument(
        "--datasets",
        default=None,
        help="Comma-separated dataset filter when using --manifest",
    )
    parser.add_argument(
        "--task-ids",
        default=None,
        help="Comma-separated task IDs (filter if --manifest is set, required otherwise)",
    )
    parser.add_argument(
        "--task-id",
        action="append",
        default=None,
        help="Repeatable task ID flag",
    )
    parser.add_argument(
        "--limit",
        type=int,
        default=None,
        help="Limit number of tasks per dataset (useful for canary runs)",
    )
    parser.add_argument(
        "--policies",
        default="baseline,retry-once-no-verify,repair-loop",
        help="Comma-separated policies to execute",
    )
    parser.add_argument(
        "--output-path",
        type=Path,
        default=DEFAULT_OUTPUT_DIR,
        help="Output directory passed to `tb run --output-path`",
    )
    parser.add_argument(
        "--run-prefix",
        default=None,
        help="Prefix for generated --run-id values (default UTC timestamp)",
    )
    parser.add_argument(
        "--tb-bin",
        type=Path,
        default=None,
        help="Explicit path to `tb` executable (auto-resolved if omitted)",
    )
    parser.add_argument(
        "--n-concurrent",
        type=int,
        default=2,
        help="Value for `tb run --n-concurrent`",
    )
    parser.add_argument(
        "--n-attempts",
        type=int,
        default=1,
        help="Value for `tb run --n-attempts`",
    )
    parser.add_argument(
        "--global-agent-timeout-sec",
        type=float,
        default=900.0,
        help="Value for `tb run --global-agent-timeout-sec`",
    )
    parser.add_argument(
        "--global-test-timeout-sec",
        type=float,
        default=300.0,
        help="Value for `tb run --global-test-timeout-sec`",
    )
    parser.add_argument(
        "--model-name",
        default="gpt-6.1-sol",
        help="Model passed to CourtJesterCodexAgent",
    )
    parser.add_argument(
        "--reasoning-effort",
        default="low",
        help="Codex reasoning effort passed to CourtJesterCodexAgent",
    )
    parser.add_argument(
        "--cj-bin-dir",
        default="/tmp/cj-v0.2.19-published",
        help="Host directory containing linux-<arch>/court-jester and optional musl-<arch>/court-jester",
    )
    parser.add_argument(
        "--codex-bin-dir",
        default="/tmp/cj-v0.2.19-published/codex",
        help="Host directory containing linux-<arch>/codex (and codex-code-mode-host)",
    )
    parser.add_argument(
        "--auth-path",
        default=str(Path.home() / ".codex" / "auth.json"),
        help="Host Codex auth.json path (copied transiently and deleted in container finally block)",
    )
    parser.add_argument(
        "--attempt0-timeout-sec",
        type=float,
        default=360.0,
        help="Attempt 0 Codex timeout in seconds",
    )
    parser.add_argument(
        "--repair-timeout-sec",
        type=float,
        default=240.0,
        help="Repair / retry pass Codex timeout in seconds",
    )
    parser.add_argument(
        "--verify-timeout-sec",
        type=float,
        default=45.0,
        help="Per-file court-jester verify timeout in seconds",
    )
    parser.add_argument(
        "--max-verify-files",
        type=int,
        default=5,
        help="Max changed source files verified per round",
    )
    parser.add_argument(
        "--disable-musl-fallback",
        dest="allow_musl_fallback",
        action="store_false",
        default=True,
        help="Disable static musl court-jester fallback if published glibc binary fails --version",
    )
    parser.add_argument(
        "--test-quality-mutants",
        type=int,
        default=0,
        help="Opt-in bounded mutant count passed as --test-quality <N> when a workspace test file is discovered (0 = off)",
    )
    parser.add_argument(
        "--repair-on-survived-mutants",
        action="store_true",
        default=False,
        help="Opt-in: trigger a targeted test/code hardening pass when tests pass yet behavior-sensitive mutants survive",
    )
    parser.add_argument(
        "--save-attempt0-patch",
        action="store_true",
        default=False,
        help="Save attempt0.patch (before verify/repair) and final.patch (after repair) in agent-logs for paired Attempt-0 fork grading",
    )
    parser.add_argument(
        "--verify-network",
        choices=("deny", "allow"),
        default="deny",
        help="Network/process-spawn policy passed to court-jester verify inside Docker containers (default: deny)",
    )
    parser.add_argument(
        "--spec-oracle",
        action="store_true",
        default=False,
        help="Opt-in: synthesize an issue-derived adversarial spec test when Round 1 passes and validate fail-closed against base commit",
    )
    parser.add_argument(
        "--spec-oracle-timeout-sec",
        type=float,
        default=180.0,
        help="Timeout in seconds for adversarial spec test synthesis (default: 180)",
    )
    parser.add_argument(
        "--spec-oracle-reasoning-effort",
        default="high",
        help="Codex reasoning effort for clean-room base-worktree spec synthesis (default: high)",
    )
    parser.add_argument(
        "--no-rebuild",
        action="store_true",
        help="Pass --no-rebuild to `tb run`",
    )
    parser.add_argument(
        "--no-cleanup",
        action="store_true",
        help="Pass --no-cleanup to `tb run` (keeps images cached across policies)",
    )
    parser.add_argument(
        "--dry-run",
        action="store_true",
        help="Print and validate planned commands without invoking Docker or `tb`",
    )
    parser.add_argument(
        "--continue-on-error",
        action="store_true",
        help="Continue remaining policy runs even if a `tb run` exits non-zero",
    )
    return parser


def main(argv: list[str] | None = None) -> int:
    parser = _build_arg_parser()
    args = parser.parse_args(argv)

    try:
        plan = build_pilot_plan(args)
    except ValueError as exc:
        print(f"Error: {exc}", file=sys.stderr)
        return 2

    if args.dry_run:
        print(json.dumps(plan, indent=2, sort_keys=True))
        return 0

    tb_bin = Path(plan["tb_bin"])
    if not tb_bin.is_file():
        print(
            f"Error: Terminal-Bench CLI `tb` not found at {tb_bin}. "
            "Pass --tb-bin or install terminal-bench.",
            file=sys.stderr,
        )
        return 1

    output_path = Path(plan["output_path"])
    output_path.mkdir(parents=True, exist_ok=True)
    env = build_run_env(REPO_ROOT)

    manifest_out = output_path / "pilot_run_manifest.json"
    plan["started_at"] = datetime.now(timezone.utc).isoformat()
    plan["executions"] = []

    overall_rc = 0
    for run in plan["runs"]:
        print(
            f"[run_pilot] Starting {run['dataset']} / {run['policy']} "
            f"(run_id={run['run_id']}, tasks={len(run['task_ids'])})",
            flush=True,
        )
        run_env = dict(env)
        if run.get("docker_platform") and not run_env.get("DOCKER_DEFAULT_PLATFORM"):
            run_env["DOCKER_DEFAULT_PLATFORM"] = str(run["docker_platform"])
        t0 = time.monotonic()
        completed = subprocess.run(run["argv"], env=run_env, check=False)
        elapsed_ms = int(round((time.monotonic() - t0) * 1000))
        exec_record = {
            "dataset": run["dataset"],
            "dataset_version": run["dataset_version"],
            "policy": run["policy"],
            "run_id": run["run_id"],
            "run_dir": run["run_dir"],
            "task_ids": run["task_ids"],
            "exit_code": completed.returncode,
            "duration_ms": elapsed_ms,
        }
        plan["executions"].append(exec_record)
        manifest_out.write_text(
            json.dumps(plan, indent=2, sort_keys=True) + "\n", encoding="utf-8"
        )
        if completed.returncode != 0:
            overall_rc = completed.returncode
            print(
                f"[run_pilot] Run {run['run_id']} exited with code {completed.returncode}",
                file=sys.stderr,
                flush=True,
            )
            if not args.continue_on_error:
                break

    plan["ended_at"] = datetime.now(timezone.utc).isoformat()
    manifest_out.write_text(
        json.dumps(plan, indent=2, sort_keys=True) + "\n", encoding="utf-8"
    )
    print(f"[run_pilot] Wrote pilot run manifest to {manifest_out}", flush=True)
    return overall_rc


if __name__ == "__main__":
    raise SystemExit(main())
