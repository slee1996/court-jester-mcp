"""Offline task inspection, classification, and manifest validation for Terminal-Bench.

Reads ONLY offline dataset metadata (`task.yaml`, `Dockerfile`, `docker-compose.yaml`,
`solution.sh` / `solution.yaml`) for task curation and manifest validation. Never
imported or called by the live agent adapter during task execution.
"""

from __future__ import annotations

import argparse
import json
import re
import sys
from collections import Counter
from pathlib import Path
from typing import Any

from .cj_codex_agent import is_eligible_source_file

try:
    import yaml  # type: ignore[import-untyped]
except ImportError:  # pragma: no cover - host Python may not have PyYAML
    yaml = None

DEFAULT_CACHE_ROOT = Path.home() / ".cache" / "terminal-bench"

_FROM_RE = re.compile(r"^\s*FROM\s+(?:--platform=(\S+)\s+)?(\S+)", re.IGNORECASE)
_DIFF_GIT_RE = re.compile(r"^diff\s+--git\s+a/(\S+)\s+b/(\S+)", re.MULTILINE)
_PLUS_PATH_RE = re.compile(r"^\+\+\+\s+b/(\S+)", re.MULTILINE)
_REDIRECT_FILE_RE = re.compile(
    r"(?:cat\s+(?:<<\s*['\"]?\w+['\"]?\s*)?>>?\s*|>>?\s*|tee\s+(?:-a\s+)?)([^\s'\"|;&<>]+)"
)
_INLINE_PATH_RE = re.compile(
    r"(?:^|[\s'\"(=])((?:/app/|/testbed/|/workspace/|\./)?[A-Za-z0-9_./-]+\.(?:py|tsx?))(?=$|[\s'\",):;])"
)

_HEAVY_IMAGE_OR_DOCKER_MARKERS: tuple[str, ...] = (
    "qemu",
    "linux-kernel",
    "pytorch",
    "torch",
    "transformers",
    "huggingface",
    "cuda",
    "nvidia",
    "tensorflow",
    "fasttext",
    "mteb",
    "gymnasium",
    "gym",
    "mujoco",
    "playwright",
    "chromium",
    "selenium",
    "texlive",
)

_HEAVY_TASK_KEYWORDS: tuple[str, ...] = (
    "qemu",
    "kernel",
    "initramfs",
    "hf-model",
    "mteb",
    "fasttext",
    "cartpole",
    "rl-training",
    "download-youtube",
    "pytorch",
)


def _parse_task_yaml_stdlib(text: str) -> dict[str, Any]:
    """Minimal stdlib YAML parser for flat/scalar/list fields in Terminal-Bench task.yaml."""
    result: dict[str, Any] = {}
    lines = text.splitlines()
    idx = 0
    while idx < len(lines):
        raw = lines[idx]
        stripped = raw.strip()
        if not stripped or stripped.startswith("#"):
            idx += 1
            continue
        if raw.startswith((" ", "\t")):
            idx += 1
            continue
        if ":" not in raw:
            idx += 1
            continue
        key, _, rest = raw.partition(":")
        key = key.strip()
        value = rest.strip()
        if value in {"|", "|-", "|+", ">", ">-", ">+"}:
            block_lines: list[str] = []
            idx += 1
            block_indent: int | None = None
            while idx < len(lines):
                cand = lines[idx]
                if not cand.strip():
                    block_lines.append("")
                    idx += 1
                    continue
                indent = len(cand) - len(cand.lstrip(" "))
                if indent == 0:
                    break
                if block_indent is None:
                    block_indent = indent
                block_lines.append(cand[min(indent, block_indent) :])
                idx += 1
            result[key] = "\n".join(block_lines).strip()
            continue

        if value == "":
            # Might be a YAML list or null
            items: list[str] = []
            idx += 1
            while idx < len(lines):
                cand = lines[idx]
                cstrip = cand.strip()
                if not cstrip or cstrip.startswith("#"):
                    idx += 1
                    continue
                if cand.startswith((" ", "\t")) and cstrip.startswith("- "):
                    items.append(cstrip[2:].strip().strip("'\""))
                    idx += 1
                elif not cand.startswith((" ", "\t")):
                    break
                else:
                    idx += 1
            result[key] = items if items else None
            continue

        if value.startswith("[") and value.endswith("]"):
            inner = value[1:-1].strip()
            if not inner:
                result[key] = []
            else:
                result[key] = [
                    part.strip().strip("'\"") for part in inner.split(",") if part.strip()
                ]
        elif value.lower() in {"true", "false"}:
            result[key] = value.lower() == "true"
        elif value.lower() in {"null", "none", "~"}:
            result[key] = None
        else:
            unquoted = value.strip("'\"")
            try:
                if "." in unquoted:
                    result[key] = float(unquoted)
                else:
                    result[key] = int(unquoted)
            except ValueError:
                result[key] = unquoted
        idx += 1
    return result


def parse_task_yaml(path: Path) -> dict[str, Any]:
    text = path.read_text(encoding="utf-8", errors="replace")
    if yaml is not None:
        try:
            loaded = yaml.safe_load(text)
            if isinstance(loaded, dict):
                return loaded
        except Exception:
            pass
    return _parse_task_yaml_stdlib(text)


def discover_dataset_dir(
    cache_root: Path, dataset: str, version: str | None = None
) -> Path | None:
    """Locate a cached Terminal-Bench dataset directory on disk."""
    ds_root = cache_root / dataset
    if not ds_root.is_dir():
        return None
    if version:
        candidate = ds_root / version
        return candidate if candidate.is_dir() else None

    # Check if ds_root directly contains task dirs
    if any((child / "task.yaml").is_file() for child in ds_root.iterdir() if child.is_dir()):
        return ds_root

    # Otherwise choose a version subdir (preferring non-empty dirs sorted deterministically)
    version_dirs = sorted(
        (d for d in ds_root.iterdir() if d.is_dir() and not d.name.startswith(".")),
        key=lambda p: p.name,
    )
    for vdir in version_dirs:
        if any((child / "task.yaml").is_file() for child in vdir.iterdir() if child.is_dir()):
            return vdir
    return version_dirs[0] if version_dirs else None


def _normalize_candidate_path(raw: str) -> str:
    cleaned = raw.strip().strip("'\"`")
    cleaned = re.sub(r"^/(?:app|testbed|workspace)/", "", cleaned)
    while cleaned.startswith("./"):
        cleaned = cleaned[2:]
    return cleaned


def extract_solution_edited_files(task_dir: Path) -> list[str]:
    """Infer files written or patched by offline solution.sh / solution.yaml."""
    solution_text = ""
    for name in ("solution.sh", "solution.yaml"):
        candidate = task_dir / name
        if candidate.is_file():
            solution_text = candidate.read_text(encoding="utf-8", errors="replace")
            break
    if not solution_text:
        return []

    found: list[str] = []
    seen: set[str] = set()

    def add(raw_path: str) -> None:
        norm = _normalize_candidate_path(raw_path)
        if not norm or norm.startswith(("/", "$", "-")) or norm == "/dev/null":
            return
        if norm.endswith(".diff") or norm.endswith(".patch"):
            return
        if norm not in seen:
            seen.add(norm)
            found.append(norm)

    # 1. Unified diffs inside solution.sh (standard SWE-bench pattern)
    diff_matches = _DIFF_GIT_RE.findall(solution_text)
    if diff_matches:
        for _, b_path in diff_matches:
            add(b_path)
        return sorted(found)

    plus_matches = _PLUS_PATH_RE.findall(solution_text)
    if plus_matches:
        for b_path in plus_matches:
            add(b_path)
        return sorted(found)

    # 2. Shell redirections / heredocs / tee writes
    for match in _REDIRECT_FILE_RE.finditer(solution_text):
        target = match.group(1)
        if target in {"/dev/null", "&1", "&2"} or target.startswith("$"):
            continue
        add(target)

    # 3. Any explicit .py/.ts/.tsx file references in solution script
    for match in _INLINE_PATH_RE.finditer(solution_text):
        add(match.group(1))

    return sorted(found)


def _inspect_dockerfile(task_dir: Path) -> dict[str, Any]:
    dockerfile = task_dir / "Dockerfile"
    compose = task_dir / "docker-compose.yaml"
    base_image = "unknown"
    platform_hint = "multi-arch"
    docker_text = ""
    compose_text = ""

    if dockerfile.is_file():
        docker_text = dockerfile.read_text(encoding="utf-8", errors="replace")
        for line in docker_text.splitlines():
            stripped = line.strip()
            if not stripped or stripped.startswith("#"):
                continue
            match = _FROM_RE.match(stripped)
            if match:
                if match.group(1):
                    platform_hint = match.group(1)
                base_image = match.group(2)
                break

    if compose.is_file():
        compose_text = compose.read_text(encoding="utf-8", errors="replace")
        if "linux/amd64" in compose_text:
            platform_hint = "linux/amd64"
        elif "linux/arm64" in compose_text:
            platform_hint = "linux/arm64"

    if "x86_64" in base_image or "amd64" in base_image:
        platform_hint = "linux/amd64"

    combined_lower = (docker_text + "\n" + compose_text + "\n" + base_image).lower()
    heavy_hits = [
        marker for marker in _HEAVY_IMAGE_OR_DOCKER_MARKERS if marker in combined_lower
    ]
    run_count = len(re.findall(r"^\s*RUN\s+", docker_text, re.MULTILINE | re.IGNORECASE))
    apt_installs = len(re.findall(r"apt(?:-get)?\s+install", combined_lower))
    pip_installs = len(re.findall(r"(?:pip3?|uv\s+pip)\s+install", combined_lower))

    if heavy_hits or "sweb.eval." in base_image:
        setup_weight = "heavy" if heavy_hits else "medium"
    elif run_count <= 4 and apt_installs <= 1 and pip_installs <= 1:
        setup_weight = "light"
    else:
        setup_weight = "medium"

    return {
        "base_image": base_image,
        "platform_hint": platform_hint,
        "setup_weight": setup_weight,
        "heavy_markers": sorted(set(heavy_hits)),
        "docker_run_steps": run_count,
    }


def _infer_swebench_repo(task_id: str) -> str | None:
    if "__" not in task_id:
        return None
    org, _, rest = task_id.partition("__")
    repo = re.sub(r"-\d+$", "", rest)
    if org and repo:
        return f"{org}/{repo}"
    return None


def inspect_task_dir(
    task_dir: Path,
    *,
    dataset: str,
    dataset_version: str,
) -> dict[str, Any]:
    """Inspect one cached Terminal-Bench task directory offline and classify it."""
    task_id = task_dir.name
    task_yaml_path = task_dir / "task.yaml"
    meta = parse_task_yaml(task_yaml_path) if task_yaml_path.is_file() else {}
    docker_info = _inspect_dockerfile(task_dir)
    edited_all = extract_solution_edited_files(task_dir)

    eligible_source: list[str] = []
    languages: set[str] = set()
    for rel in edited_all:
        ok, lang = is_eligible_source_file(rel)
        if ok and lang is not None:
            eligible_source.append(rel)
            languages.add(lang)

    if languages == {"python"}:
        primary_language = "python"
    elif languages == {"typescript"}:
        primary_language = "typescript"
    elif languages == {"python", "typescript"}:
        primary_language = "mixed_py_ts"
    else:
        primary_language = "other"

    if not eligible_source:
        edit_surface = "non_py_ts"
    elif len(eligible_source) <= 3:
        edit_surface = "localized_source"
    else:
        edit_surface = "multi_file_source"

    task_id_lower = task_id.lower()
    is_swebench_overlap = dataset == "terminal-bench-core" and task_id_lower.startswith(
        "swe-bench-"
    )
    keyword_heavy = [kw for kw in _HEAVY_TASK_KEYWORDS if kw in task_id_lower]
    heavy_reasons = sorted(set(docker_info["heavy_markers"] + keyword_heavy))

    if heavy_reasons:
        bucket = "cj_infra_heavy"
    elif primary_language in {"python", "mixed_py_ts"}:
        bucket = "cj_applicable_python"
    elif primary_language == "typescript":
        bucket = "cj_applicable_typescript"
    else:
        bucket = "cj_inapplicable_terminal"

    tags = meta.get("tags")
    if not isinstance(tags, list):
        tags = []

    return {
        "task_id": task_id,
        "dataset": dataset,
        "dataset_version": dataset_version,
        "repo": _infer_swebench_repo(task_id),
        "difficulty": str(meta.get("difficulty") or "unknown").lower(),
        "category": str(meta.get("category") or "unknown"),
        "tags": [str(t) for t in tags],
        "max_agent_timeout_sec": meta.get("max_agent_timeout_sec"),
        "max_test_timeout_sec": meta.get("max_test_timeout_sec"),
        "base_image": docker_info["base_image"],
        "platform_hint": docker_info["platform_hint"],
        "setup_weight": docker_info["setup_weight"],
        "heavy_reasons": heavy_reasons,
        "edited_files": edited_all,
        "eligible_source_files": eligible_source,
        "expected_files_count": len(eligible_source),
        "primary_language": primary_language,
        "edit_surface": edit_surface,
        "bucket": bucket,
        "cj_applicable": primary_language in {"python", "typescript", "mixed_py_ts"}
        and not heavy_reasons,
        "is_swebench_overlap": is_swebench_overlap,
    }


def inspect_dataset(
    dataset_dir: Path,
    *,
    dataset: str,
    dataset_version: str,
) -> list[dict[str, Any]]:
    """Inspect all tasks in a cached dataset directory in deterministic sorted order."""
    records: list[dict[str, Any]] = []
    if not dataset_dir.is_dir():
        return records
    for child in sorted(dataset_dir.iterdir(), key=lambda p: p.name):
        if not child.is_dir() or child.name.startswith("."):
            continue
        if not (child / "task.yaml").is_file():
            continue
        records.append(
            inspect_task_dir(
                child, dataset=dataset, dataset_version=dataset_version
            )
        )
    return records


def load_manifest_tasks(
    manifest_path: Path,
    *,
    include_backups: bool = False,
) -> list[dict[str, Any]]:
    """Load normalized task entries from a pinned pilot manifest JSON."""
    payload = json.loads(manifest_path.read_text(encoding="utf-8"))
    if not isinstance(payload, dict):
        raise ValueError(f"Manifest must be a JSON object: {manifest_path}")

    entries: list[dict[str, Any]] = []

    def add_entry(
        raw: Any,
        *,
        default_dataset: str | None = None,
        default_version: str | None = None,
        is_backup: bool = False,
    ) -> None:
        if isinstance(raw, str):
            item: dict[str, Any] = {"task_id": raw}
        elif isinstance(raw, dict):
            item = dict(raw)
        else:
            return
        task_id = str(item.get("task_id") or item.get("id") or "").strip()
        if not task_id:
            return
        dataset = str(item.get("dataset") or default_dataset or "").strip()
        version = item.get("dataset_version")
        if version is None:
            version = default_version
        item["task_id"] = task_id
        item["dataset"] = dataset
        if version is not None:
            item["dataset_version"] = str(version)
        item["is_backup"] = is_backup
        entries.append(item)

    section_defaults = (
        ("terminal_bench_core", "terminal-bench-core", "0.1.1"),
        ("swebench_verified", "swebench-verified", "head"),
    )
    found_named_sections = False
    for key, ds_name, ds_ver in section_defaults:
        section = payload.get(key)
        if isinstance(section, list):
            found_named_sections = True
            for raw in section:
                add_entry(raw, default_dataset=ds_name, default_version=ds_ver)
        elif isinstance(section, dict) and isinstance(section.get("tasks"), list):
            found_named_sections = True
            sec_ds = str(section.get("dataset") or ds_name)
            sec_ver = str(section.get("dataset_version") or ds_ver)
            for raw in section["tasks"]:
                add_entry(raw, default_dataset=sec_ds, default_version=sec_ver)

    if not found_named_sections:
        if isinstance(payload.get("tasks"), list):
            for raw in payload["tasks"]:
                add_entry(raw)
        elif isinstance(payload.get("datasets"), dict):
            for ds_key, ds_val in payload["datasets"].items():
                ds_name = ds_key.replace("_", "-")
                if isinstance(ds_val, list):
                    for raw in ds_val:
                        add_entry(raw, default_dataset=ds_name)
                elif isinstance(ds_val, dict) and isinstance(ds_val.get("tasks"), list):
                    for raw in ds_val["tasks"]:
                        add_entry(
                            raw,
                            default_dataset=str(ds_val.get("dataset") or ds_name),
                            default_version=ds_val.get("dataset_version"),
                        )

    if include_backups and "backups" in payload:
        backups = payload["backups"]
        if isinstance(backups, list):
            for raw in backups:
                add_entry(raw, is_backup=True)
        elif isinstance(backups, dict):
            for b_key, b_list in backups.items():
                default_ds = (
                    "terminal-bench-core"
                    if "core" in b_key
                    else "swebench-verified"
                    if "swe" in b_key
                    else b_key.replace("_", "-")
                )
                default_ver = "0.1.1" if default_ds == "terminal-bench-core" else "head"
                if isinstance(b_list, list):
                    for raw in b_list:
                        add_entry(
                            raw,
                            default_dataset=default_ds,
                            default_version=default_ver,
                            is_backup=True,
                        )

    return entries


def validate_manifest(
    manifest_path: Path,
    *,
    cache_root: Path | None = None,
    check_cache: bool = False,
) -> dict[str, Any]:
    """Validate a pinned pilot task manifest JSON and optionally verify cache presence."""
    errors: list[str] = []
    warnings: list[str] = []

    if not manifest_path.is_file():
        return {
            "valid": False,
            "manifest_path": str(manifest_path),
            "errors": [f"Manifest file not found: {manifest_path}"],
            "warnings": [],
            "counts": {"total": 0, "by_dataset": {}, "by_language": {}},
        }

    try:
        tasks = load_manifest_tasks(manifest_path, include_backups=False)
    except Exception as exc:
        return {
            "valid": False,
            "manifest_path": str(manifest_path),
            "errors": [f"Failed to parse manifest: {exc}"],
            "warnings": [],
            "counts": {"total": 0, "by_dataset": {}, "by_language": {}},
        }

    if not tasks:
        errors.append("Manifest contains zero primary tasks.")

    seen_pairs: set[tuple[str, str]] = set()
    by_dataset: Counter[str] = Counter()
    by_language: Counter[str] = Counter()
    has_swebench = any(t.get("dataset") == "swebench-verified" for t in tasks)

    resolved_cache = cache_root or DEFAULT_CACHE_ROOT
    cache_dirs: dict[tuple[str, str | None], Path | None] = {}

    for idx, entry in enumerate(tasks):
        task_id = str(entry.get("task_id") or "").strip()
        dataset = str(entry.get("dataset") or "").strip()
        version = entry.get("dataset_version")
        lang = str(
            entry.get("expected_language") or entry.get("language") or ""
        ).strip().lower()

        if not task_id:
            errors.append(f"Task entry #{idx} is missing task_id.")
            continue
        if not dataset:
            errors.append(f"Task {task_id!r} is missing dataset.")
        if (dataset, task_id) in seen_pairs:
            errors.append(f"Duplicate task entry: ({dataset!r}, {task_id!r}).")
        seen_pairs.add((dataset, task_id))

        if not lang:
            warnings.append(f"Task {task_id!r} is missing expected_language.")
        elif lang not in {"python", "typescript", "mixed_py_ts", "other"}:
            warnings.append(f"Task {task_id!r} has non-standard language {lang!r}.")

        if has_swebench and dataset == "terminal-bench-core" and task_id.startswith("swe-bench-"):
            errors.append(
                f"Task {task_id!r} in terminal-bench-core overlaps with swebench-verified."
            )

        by_dataset[dataset or "unknown"] += 1
        by_language[lang or "unknown"] += 1

        if check_cache and dataset:
            cache_key = (dataset, str(version) if version else None)
            if cache_key not in cache_dirs:
                cache_dirs[cache_key] = discover_dataset_dir(
                    resolved_cache, dataset, cache_key[1]
                )
            ds_dir = cache_dirs[cache_key]
            if ds_dir is None:
                errors.append(
                    f"Cached dataset directory not found for {dataset} "
                    f"(version={version!r}) under {resolved_cache}."
                )
            elif not (ds_dir / task_id / "task.yaml").is_file():
                errors.append(
                    f"Task {task_id!r} not found in cached dataset directory {ds_dir}."
                )

    return {
        "valid": len(errors) == 0,
        "manifest_path": str(manifest_path),
        "errors": errors,
        "warnings": warnings,
        "counts": {
            "total": len(tasks),
            "by_dataset": dict(sorted(by_dataset.items())),
            "by_language": dict(sorted(by_language.items())),
        },
    }


def _build_arg_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(
        description="Inspect cached Terminal-Bench datasets or validate a pinned pilot manifest."
    )
    sub = parser.add_subparsers(dest="command")

    p_inspect = sub.add_parser("inspect", help="Inspect cached Terminal-Bench dataset tasks")
    p_inspect.add_argument(
        "--dataset",
        default="terminal-bench-core",
        help="Dataset name (e.g. terminal-bench-core, swebench-verified)",
    )
    p_inspect.add_argument(
        "--version",
        default=None,
        help="Dataset version subdirectory (auto-detected if omitted)",
    )
    p_inspect.add_argument(
        "--cache-root",
        type=Path,
        default=DEFAULT_CACHE_ROOT,
        help="Terminal-Bench cache directory",
    )
    p_inspect.add_argument(
        "--only-applicable",
        action="store_true",
        help="Filter output to Court-Jester-applicable Python/TypeScript tasks",
    )
    p_inspect.add_argument(
        "--exclude-swebench-overlap",
        action="store_true",
        help="Exclude swe-bench-* tasks inside terminal-bench-core",
    )
    p_inspect.add_argument(
        "--json-out",
        type=Path,
        default=None,
        help="Optional path to write full JSON inspection output",
    )

    p_val = sub.add_parser("validate", help="Validate a pinned pilot manifest JSON")
    p_val.add_argument(
        "manifest",
        type=Path,
        help="Path to manifest JSON (e.g. bench/external/terminal_bench/pilot_tasks_v0.2.19.json)",
    )
    p_val.add_argument(
        "--cache-root",
        type=Path,
        default=DEFAULT_CACHE_ROOT,
        help="Terminal-Bench cache directory",
    )
    p_val.add_argument(
        "--check-cache",
        action="store_true",
        help="Verify every pinned task exists in the local Terminal-Bench cache",
    )
    return parser


def main(argv: list[str] | None = None) -> int:
    parser = _build_arg_parser()
    args = parser.parse_args(argv)

    if args.command == "validate":
        report = validate_manifest(
            args.manifest,
            cache_root=args.cache_root,
            check_cache=args.check_cache,
        )
        print(json.dumps(report, indent=2, sort_keys=True))
        return 0 if report["valid"] else 1

    if args.command == "inspect":
        ds_dir = discover_dataset_dir(args.cache_root, args.dataset, args.version)
        if ds_dir is None:
            print(
                f"Dataset {args.dataset!r} (version={args.version!r}) not found under {args.cache_root}",
                file=sys.stderr,
            )
            return 1
        version = args.version or ds_dir.name
        records = inspect_dataset(ds_dir, dataset=args.dataset, dataset_version=version)
        if args.only_applicable:
            records = [r for r in records if r["cj_applicable"]]
        if args.exclude_swebench_overlap:
            records = [r for r in records if not r["is_swebench_overlap"]]

        summary = {
            "dataset": args.dataset,
            "dataset_version": version,
            "dataset_dir": str(ds_dir),
            "total": len(records),
            "by_bucket": dict(sorted(Counter(r["bucket"] for r in records).items())),
            "by_language": dict(
                sorted(Counter(r["primary_language"] for r in records).items())
            ),
            "by_setup_weight": dict(
                sorted(Counter(r["setup_weight"] for r in records).items())
            ),
            "tasks": records,
        }
        rendered = json.dumps(summary, indent=2, sort_keys=True)
        if args.json_out is not None:
            args.json_out.parent.mkdir(parents=True, exist_ok=True)
            args.json_out.write_text(rendered + "\n", encoding="utf-8")
        print(rendered)
        return 0

    parser.print_help()
    return 2


if __name__ == "__main__":
    raise SystemExit(main())
