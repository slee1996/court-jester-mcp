"""Terminal-Bench custom agent adapter for Codex CLI + Court Jester verify."""

from __future__ import annotations

import base64
import hashlib
import json
import math
import posixpath
import re
import shlex
import time
from abc import ABC, abstractmethod
from dataclasses import dataclass, field
from enum import Enum
from pathlib import Path
from typing import Any

from bench.feedback import format_test_quality_feedback, format_verify_feedback
from bench.reporting import (
    report_has_target_failure,
    report_metadata,
    report_terminal_cause,
    report_verdict,
    stage_findings,
    stage_is_failed,
    stage_message,
    stage_status,
)
from .spec_oracle import (
    build_spec_oracle_prompt,
    choose_spec_oracle_relpath,
    decide_spec_oracle_action,
    extract_spec_test_outcome,
    format_spec_oracle_repair_prompt,
)

try:
    from terminal_bench.agents.base_agent import AgentResult, BaseAgent
    from terminal_bench.agents.failure_mode import FailureMode
    from terminal_bench.terminal.tmux_session import TmuxSession

    TERMINAL_BENCH_AVAILABLE = True
except ImportError:  # pragma: no cover - exercised on host Python without tb venv
    TERMINAL_BENCH_AVAILABLE = False

    class FailureMode(Enum):  # type: ignore[no-redef]
        UNSET = "unset"
        NONE = "none"
        UNKNOWN = "unknown"
        TEST_TIMEOUT = "test_timeout"
        AGENT_TIMEOUT = "agent_timeout"
        UNKNOWN_AGENT_ERROR = "unknown_agent_error"
        PARSE_ERROR = "parse_error"
        FATAL_LLM_PARSE_ERROR = "fatal_llm_parse_error"
        CONTEXT_LENGTH_EXCEEDED = "context_length_exceeded"
        OUTPUT_LENGTH_EXCEEDED = "output_length_exceeded"
        AGENT_INSTALLATION_FAILED = "agent_installation_failed"

    @dataclass
    class AgentResult:  # type: ignore[no-redef]
        total_input_tokens: int = 0
        total_output_tokens: int = 0
        failure_mode: FailureMode = FailureMode.NONE
        timestamped_markers: list[tuple[float, str]] = field(default_factory=list)

    class BaseAgent(ABC):  # type: ignore[no-redef]
        def __init__(self, **kwargs: Any) -> None:
            super().__init__()
            self._version = kwargs.get("version", None)
            self._prompt_template = kwargs.get("prompt_template", None)

        @staticmethod
        @abstractmethod
        def name() -> str:
            raise NotImplementedError("Agents must implement this method.")

        @property
        def version(self) -> str | None:
            return self._version

        @property
        def prompt_template(self) -> str | None:
            return self._prompt_template

        @abstractmethod
        def perform_task(
            self,
            instruction: str,
            session: Any,
            logging_dir: Path | None = None,
        ) -> AgentResult:
            raise NotImplementedError("Agents must implement this method.")

    TmuxSession = Any  # type: ignore[assignment,misc]


VALID_POLICIES: tuple[str, ...] = (
    "baseline",
    "retry-once-no-verify",
    "repair-loop",
)

VALID_VERIFY_NETWORK_POLICIES: tuple[str, ...] = ("deny", "allow")

VALID_STRENGTHS: frozenset[str] = frozenset(
    {
        "none",
        "parse_only",
        "static_checked",
        "runtime_smoke",
        "property_checked",
        "authoritative_tests",
    }
)

IGNORED_DIRS: frozenset[str] = frozenset(
    {
        ".git",
        "__pycache__",
        "node_modules",
        ".venv",
        "venv",
        "env",
        "dist",
        "build",
        ".tox",
        ".pytest_cache",
        ".mypy_cache",
        ".ruff_cache",
        "site-packages",
    }
)

EXCLUDED_TEST_DIRS: frozenset[str] = frozenset({"tests", "test", "__tests__"})

CONDA_TESTBED_BINS: tuple[str, ...] = (
    "/opt/miniconda3/envs/testbed/bin",
    "/opt/conda/envs/testbed/bin",
)

RETRY_REFINEMENT_PROMPT_PREFIX = (
    "Review your changes in the workspace against the original task requirements "
    "and edge cases. Fix any bugs, missing edge cases, or test failures you find, "
    "then confirm everything works.\n\nOriginal task:\n"
)

_ENV_START = "__CJ_ENV_START__"
_ENV_END = "__CJ_ENV_END__"
_PRE_SNAPSHOT_DIR = "/tmp/.cj_pre_snapshot"
_GIT_BASE: tuple[str, ...] = ("git", "-c", "safe.directory=*", "-c", "core.quotepath=false")

_SECRET_PATTERNS: tuple[tuple[re.Pattern[str], str], ...] = (
    (re.compile(r"(Bearer\s+)[A-Za-z0-9._\-+/=]{8,}"), r"\1[REDACTED]"),
    (
        re.compile(r"ey[A-Za-z0-9_\-]{8,}\.ey[A-Za-z0-9_\-]{8,}\.[A-Za-z0-9_\-=]{8,}"),
        "[REDACTED_JWT]",
    ),
    (re.compile(r"\bsk-(?:proj-)?[A-Za-z0-9_\-]{16,}\b"), "[REDACTED_API_KEY]"),
    (re.compile(r"\bgh[pousr]_[A-Za-z0-9]{20,}\b"), "[REDACTED_TOKEN]"),
    (re.compile(r"\bxox[baprs]-[A-Za-z0-9\-]{10,}\b"), "[REDACTED_TOKEN]"),
    # Standard double-quoted JSON fields
    (
        re.compile(
            r'("(?:access_token|refresh_token|id_token|api_key|openai_api_key|'
            r'auth_token|client_secret|token|secret|authorization)"\s*:\s*")([^"]+)(")',
            re.IGNORECASE,
        ),
        r"\1[REDACTED]\3",
    ),
    # JSON-escaped fields inside JSONL string payloads (e.g. \"refresh_token\":\"rt_...\")
    (
        re.compile(
            r'(\\"(?:access_token|refresh_token|id_token|api_key|openai_api_key|'
            r'auth_token|client_secret|token|secret|authorization)\\"\s*:\s*\\")([^\\"]+)(\\")',
            re.IGNORECASE,
        ),
        r"\1[REDACTED]\3",
    ),
    # Single-quoted dict representations (e.g. 'access_token': '...')
    (
        re.compile(
            r"('(?:access_token|refresh_token|id_token|api_key|openai_api_key|"
            r"auth_token|client_secret|token|secret|authorization)'\s*:\s*')([^']+)(')",
            re.IGNORECASE,
        ),
        r"\1[REDACTED]\3",
    ),
    # key=value token forms (env vars, query strings, logs)
    (
        re.compile(
            r"\b(OPENAI_API_KEY|ANTHROPIC_API_KEY|CODEX_API_KEY|"
            r"access_token|refresh_token|id_token|api_key|auth_token|client_secret)"
            r'(\s*=\s*)([^\s&"\',;}\]]+)',
            re.IGNORECASE,
        ),
        r"\1\2[REDACTED]",
    ),
)

_CONTAINER_SNAPSHOT_PY = r"""
import hashlib, json, os, shutil, sys

workdir = sys.argv[1]
snapshot_dir = sys.argv[2] if len(sys.argv) > 2 else ""
ignored = {
    ".git", "__pycache__", "node_modules", ".venv", "venv", "env",
    "dist", "build", ".tox", ".pytest_cache", ".mypy_cache", ".ruff_cache",
    "site-packages", "tests", "test", "__tests__",
}
exts = (".py", ".ts", ".tsx")
hashes = {}

for root, dirs, files in os.walk(workdir, topdown=True, followlinks=False):
    dirs[:] = sorted(
        d for d in dirs
        if d not in ignored and not d.startswith(".") and not d.endswith(".egg-info")
    )
    for name in sorted(files):
        if not name.endswith(exts):
            continue
        full = os.path.join(root, name)
        if os.path.islink(full) or not os.path.isfile(full):
            continue
        rel = os.path.relpath(full, workdir).replace(os.sep, "/")
        if rel.startswith("../") or rel == "..":
            continue
        try:
            h = hashlib.sha256()
            with open(full, "rb") as fh:
                for chunk in iter(lambda: fh.read(65536), b""):
                    h.update(chunk)
            hashes[rel] = h.hexdigest()
            if snapshot_dir:
                dest = os.path.join(snapshot_dir, rel)
                os.makedirs(os.path.dirname(dest), exist_ok=True)
                shutil.copy2(full, dest)
        except OSError:
            continue

print(json.dumps(hashes, sort_keys=True))
"""


@dataclass
class ExecOutcome:
    exit_code: int
    stdout: str
    stderr: str
    timed_out: bool = False
    duration_ms: int = 0


@dataclass
class ContainerEnv:
    arch: str
    raw_arch: str
    workdir: str
    home: str
    path: str
    timeout_mode: str  # "gnu", "basic", or "none"
    has_python3: bool
    conda_bins_added: list[str] = field(default_factory=list)


def _parse_bool(value: Any, *, field_name: str) -> bool:
    if isinstance(value, bool):
        return value
    if isinstance(value, int) and value in (0, 1):
        return bool(value)
    if isinstance(value, str):
        normalized = value.strip().lower()
        if normalized in {"true", "1", "yes", "y", "on"}:
            return True
        if normalized in {"false", "0", "no", "n", "off"}:
            return False
    raise ValueError(f"Invalid boolean value for {field_name}: {value!r}")


def _parse_positive_float(value: Any, *, field_name: str) -> float:
    if isinstance(value, bool):
        raise ValueError(f"Invalid numeric value for {field_name}: {value!r}")
    try:
        parsed = float(value)
    except (TypeError, ValueError) as exc:
        raise ValueError(f"Invalid numeric value for {field_name}: {value!r}") from exc
    if not math.isfinite(parsed) or parsed <= 0:
        raise ValueError(f"{field_name} must be positive, got {value!r}")
    return parsed


def _parse_positive_int(value: Any, *, field_name: str) -> int:
    if isinstance(value, bool):
        raise ValueError(f"Invalid integer value for {field_name}: {value!r}")
    try:
        parsed = int(value)
    except (TypeError, ValueError) as exc:
        raise ValueError(f"Invalid integer value for {field_name}: {value!r}") from exc
    if parsed <= 0:
        raise ValueError(f"{field_name} must be positive, got {value!r}")
    return parsed


def _parse_non_negative_int(value: Any, *, field_name: str) -> int:
    if isinstance(value, bool):
        raise ValueError(f"Invalid integer value for {field_name}: {value!r}")
    try:
        parsed = int(value)
    except (TypeError, ValueError) as exc:
        raise ValueError(f"Invalid integer value for {field_name}: {value!r}") from exc
    if parsed < 0:
        raise ValueError(f"{field_name} must be non-negative, got {value!r}")
    return parsed


def _sha256_file(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as fh:
        for chunk in iter(lambda: fh.read(65536), b""):
            digest.update(chunk)
    return digest.hexdigest()


def _extract_auth_secrets(auth_path: Path) -> tuple[str, ...]:
    """Read token values from auth.json strictly for in-memory output redaction."""
    if not auth_path.is_file():
        return ()
    try:
        payload = json.loads(auth_path.read_text(encoding="utf-8"))
    except (OSError, json.JSONDecodeError):
        return ()
    secrets: list[str] = []

    def walk(obj: Any) -> None:
        if isinstance(obj, dict):
            for key, val in obj.items():
                key_l = str(key).lower()
                if isinstance(val, str) and len(val) >= 12 and any(
                    tok in key_l for tok in ("token", "key", "secret", "auth", "cookie")
                ):
                    secrets.append(val)
                else:
                    walk(val)
        elif isinstance(obj, list):
            for item in obj:
                walk(item)

    walk(payload)
    # Deduplicate longest first so substrings do not leave partial leaks
    unique = sorted(set(secrets), key=len, reverse=True)
    return tuple(unique)


def _redact_secrets(text: str, extra_secrets: tuple[str, ...] = ()) -> str:
    """Scrub auth tokens, JWTs, API keys, and explicit secret strings before logging."""
    if not text:
        return text
    redacted = text
    for secret in extra_secrets:
        if secret and secret in redacted:
            redacted = redacted.replace(secret, "[REDACTED]")
    for pattern, replacement in _SECRET_PATTERNS:
        redacted = pattern.sub(replacement, redacted)
    return redacted


def normalize_arch(raw_arch: str) -> str:
    cleaned = raw_arch.strip().lower()
    if cleaned in {"aarch64", "arm64"}:
        return "arm64"
    if cleaned in {"x86_64", "amd64"}:
        return "amd64"
    raise RuntimeError(f"Unsupported container architecture: {raw_arch!r}")


def report_strength(report: Any) -> str | None:
    """Return validated strength field from a schema-v3 verify report."""
    if report_verdict(report) is None or not isinstance(report, dict):
        return None
    strength = report.get("strength")
    return strength if isinstance(strength, str) and strength in VALID_STRENGTHS else None


def is_eligible_source_file(relpath: str) -> tuple[bool, str | None]:
    """Check whether a relative workspace path is an eligible Python/TypeScript source file."""
    cleaned = relpath.replace("\\", "/").strip()
    if not cleaned:
        return False, None
    if cleaned.startswith("/tests") or cleaned == "/tests":
        return False, None
    while cleaned.startswith("./"):
        cleaned = cleaned[2:]
    if not cleaned or cleaned.startswith("/") or cleaned.startswith("../") or "/../" in cleaned:
        return False, None

    parts = [p for p in cleaned.split("/") if p]
    if not parts:
        return False, None

    # Never inspect /tests or any path rooted under tests/
    if parts[0] == "tests":
        return False, None

    for directory in parts[:-1]:
        if (
            directory in IGNORED_DIRS
            or directory in EXCLUDED_TEST_DIRS
            or directory.startswith(".")
            or directory.endswith(".egg-info")
        ):
            return False, None

    filename = parts[-1]
    if filename.startswith("."):
        return False, None

    if filename.endswith(".py"):
        if (
            filename.startswith("test_")
            or filename.endswith("_test.py")
            or filename == "conftest.py"
        ):
            return False, None
        return True, "python"

    if filename.endswith((".ts", ".tsx")):
        if filename.endswith(
            (".d.ts", ".test.ts", ".test.tsx", ".spec.ts", ".spec.tsx")
        ):
            return False, None
        return True, "typescript"

    return False, None


def is_workspace_test_file(relpath: str, language: str) -> bool:
    """Return True if relpath is a test file strictly inside the workspace (never /tests)."""
    cleaned = relpath.replace("\\", "/").strip()
    if not cleaned:
        return False
    if cleaned.startswith("/tests") or cleaned == "/tests":
        return False
    while cleaned.startswith("./"):
        cleaned = cleaned[2:]
    if not cleaned or cleaned.startswith("/") or cleaned.startswith("../") or "/../" in cleaned:
        return False

    parts = [p for p in cleaned.split("/") if p]
    if not parts:
        return False

    for directory in parts[:-1]:
        if (
            directory in IGNORED_DIRS
            or directory.startswith(".")
            or directory.endswith(".egg-info")
        ):
            return False

    filename = parts[-1]
    if filename.startswith("."):
        return False

    if language == "python":
        if not filename.endswith(".py") or filename in {"conftest.py", "__init__.py"}:
            return False
        if filename.startswith("test_") or filename.endswith("_test.py"):
            return True
        return any(d in EXCLUDED_TEST_DIRS for d in parts[:-1])

    if language == "typescript":
        if filename.endswith(".d.ts"):
            return False
        if filename.endswith((".test.ts", ".test.tsx", ".spec.ts", ".spec.tsx")):
            return True
        return filename.endswith((".ts", ".tsx")) and any(
            d in EXCLUDED_TEST_DIRS for d in parts[:-1]
        )

    return False


_GENERIC_DIR_SEGMENTS: frozenset[str] = frozenset(
    {
        "",
        ".",
        "src",
        "lib",
        "pkg",
        "app",
        "tests",
        "test",
        "__tests__",
        "unit",
        "integration",
        "functional",
    }
)


def select_changed_test_file_for_source(
    source_relpath: str,
    language: str,
    all_changed: list[str],
    *,
    eligible_source_count: int | None = None,
) -> str | None:
    """Select the best matching workspace test file from changed/created files."""
    candidates = [
        rel
        for rel in all_changed
        if rel != source_relpath and is_workspace_test_file(rel, language)
    ]
    if not candidates:
        return None

    source_norm = source_relpath.replace("\\", "/").lstrip("./")
    source_dir = posixpath.dirname(source_norm)
    source_base = posixpath.basename(source_norm)
    source_stem = source_base.rsplit(".", 1)[0]
    source_dir_tokens = {
        seg.lower()
        for seg in source_dir.split("/")
        if seg and seg.lower() not in _GENERIC_DIR_SEGMENTS
    }
    exact_names = (
        {f"test_{source_stem}.py", f"{source_stem}_test.py"}
        if language == "python"
        else {
            f"{source_stem}.test.ts",
            f"{source_stem}.test.tsx",
            f"{source_stem}.spec.ts",
            f"{source_stem}.spec.tsx",
        }
    )

    def rank(candidate: str) -> tuple[int, int, int, str]:
        cand_norm = candidate.replace("\\", "/").lstrip("./")
        cand_dir = posixpath.dirname(cand_norm)
        cand_base = posixpath.basename(cand_norm)
        if cand_base in exact_names:
            tier = 0 if cand_dir == source_dir else 1
            return (tier, 0, len(cand_norm), cand_norm)
        if source_stem and source_stem in cand_base:
            return (2, 0, len(cand_norm), cand_norm)
        cand_dir_tokens = {
            seg.lower()
            for seg in cand_dir.split("/")
            if seg and seg.lower() not in _GENERIC_DIR_SEGMENTS
        }
        shared_dirs = len(source_dir_tokens & cand_dir_tokens)
        if shared_dirs > 0:
            return (3, -shared_dirs, len(cand_norm), cand_norm)
        if len(candidates) == 1:
            return (4, 0, len(cand_norm), cand_norm)
        if eligible_source_count == 1:
            return (5, 0, len(cand_norm), cand_norm)
        return (99, 0, len(cand_norm), cand_norm)

    best = min(candidates, key=rank)
    if rank(best)[0] >= 99:
        return None
    return best


def _sibling_test_candidates(source_relpath: str, language: str) -> list[str]:
    """Build deterministic workspace-relative sibling test paths to probe."""
    source_norm = source_relpath.replace("\\", "/").lstrip("./")
    source_dir = posixpath.dirname(source_norm)
    source_base = posixpath.basename(source_norm)
    source_stem = source_base.rsplit(".", 1)[0]
    if not source_stem:
        return []

    raw_candidates: list[str] = []
    if language == "python":
        if source_dir:
            raw_candidates.extend(
                [
                    posixpath.join(source_dir, f"test_{source_stem}.py"),
                    posixpath.join(source_dir, f"{source_stem}_test.py"),
                ]
            )
            parts = [p for p in source_dir.split("/") if p]
            for start_idx in range(1, len(parts)):
                sub = "/".join(parts[start_idx:])
                raw_candidates.extend(
                    [
                        posixpath.join("tests", sub, f"test_{source_stem}.py"),
                        posixpath.join("tests", sub, f"{source_stem}_test.py"),
                        posixpath.join("test", sub, f"test_{source_stem}.py"),
                    ]
                )
        raw_candidates.extend(
            [
                f"test_{source_stem}.py",
                f"{source_stem}_test.py",
                posixpath.join("tests", f"test_{source_stem}.py"),
                posixpath.join("tests", f"{source_stem}_test.py"),
                posixpath.join("tests", "unit", f"test_{source_stem}.py"),
                posixpath.join("test", f"test_{source_stem}.py"),
            ]
        )
    elif language == "typescript":
        suffixes = (".test.ts", ".spec.ts", ".test.tsx", ".spec.tsx")
        if source_dir:
            for sfx in suffixes:
                raw_candidates.append(posixpath.join(source_dir, f"{source_stem}{sfx}"))
                raw_candidates.append(
                    posixpath.join(source_dir, "__tests__", f"{source_stem}{sfx}")
                )
        for sfx in suffixes:
            raw_candidates.append(f"{source_stem}{sfx}")
            raw_candidates.append(posixpath.join("tests", f"{source_stem}{sfx}"))
            raw_candidates.append(posixpath.join("__tests__", f"{source_stem}{sfx}"))

    deduped: list[str] = []
    seen: set[str] = set()
    for cand in raw_candidates:
        norm = posixpath.normpath(cand)
        if norm not in seen and is_workspace_test_file(norm, language):
            seen.add(norm)
            deduped.append(norm)
    return deduped


def extract_survived_mutants(
    report: dict[str, Any] | None,
    *,
    relpath: str | None = None,
    test_file: str | None = None,
) -> tuple[dict[str, int], list[dict[str, Any]]]:
    """Extract test_quality counts and compact survived mutant records from a verify report."""
    counts: dict[str, int] = {}
    survived: list[dict[str, Any]] = []
    if not isinstance(report, dict) or not isinstance(report.get("stages"), list):
        return counts, survived

    for stage in report["stages"]:
        if not isinstance(stage, dict) or stage.get("name") != "test_quality":
            continue
        detail = stage.get("detail") if isinstance(stage.get("detail"), dict) else {}
        raw_counts = detail.get("counts")
        if isinstance(raw_counts, dict):
            for key, val in raw_counts.items():
                if isinstance(val, int) and not isinstance(val, bool):
                    counts[str(key)] = val
        raw_mutants = detail.get("mutants")
        if isinstance(raw_mutants, list):
            for entry in raw_mutants:
                if not isinstance(entry, dict):
                    continue
                if str(entry.get("outcome") or "").lower() != "survived":
                    continue
                mutation = (
                    entry.get("mutation")
                    if isinstance(entry.get("mutation"), dict)
                    else {}
                )
                survived.append(
                    {
                        "relpath": relpath,
                        "test_file": test_file,
                        "id": mutation.get("id"),
                        "function": mutation.get("function"),
                        "line": mutation.get("line"),
                        "operator": mutation.get("operator"),
                        "original": mutation.get("original"),
                        "replacement": mutation.get("replacement"),
                        "witness": mutation.get("witness"),
                        "reason": entry.get("reason"),
                    }
                )
    return counts, survived


def _parse_codex_jsonl_usage(stdout: str) -> tuple[int, int, int, list[str]]:
    """Sum input/output/cached token usage and collect error messages from Codex JSONL.

    Prefer summing `turn.completed` events when present so cumulative summary events
    (e.g. `thread.completed` / `response.completed`) cannot double-count tokens.
    """
    turn_in = turn_out = turn_cached = 0
    saw_turn_usage = False
    generic_in = generic_out = generic_cached = 0
    errors: list[str] = []

    for raw_line in stdout.splitlines():
        line = raw_line.strip()
        if not line or not line.startswith("{"):
            continue
        try:
            event = json.loads(line)
        except json.JSONDecodeError:
            continue
        if not isinstance(event, dict):
            continue

        ev_type = str(event.get("type") or "").lower()
        usage: dict[str, Any] | None = None
        if isinstance(event.get("usage"), dict):
            usage = event["usage"]
        elif isinstance(event.get("response"), dict) and isinstance(
            event["response"].get("usage"), dict
        ):
            usage = event["response"]["usage"]
        elif isinstance(event.get("payload"), dict) and isinstance(
            event["payload"].get("usage"), dict
        ):
            usage = event["payload"]["usage"]

        if usage is not None:
            in_val = 0
            for key in ("input_tokens", "prompt_tokens"):
                val = usage.get(key)
                if isinstance(val, int) and not isinstance(val, bool) and val > 0:
                    in_val = val
                    break
            out_val = 0
            for key in ("output_tokens", "completion_tokens"):
                val = usage.get(key)
                if isinstance(val, int) and not isinstance(val, bool) and val > 0:
                    out_val = val
                    break
            cached_raw = usage.get("cached_input_tokens")
            cached_val = (
                cached_raw
                if isinstance(cached_raw, int)
                and not isinstance(cached_raw, bool)
                and cached_raw > 0
                else 0
            )
            if ev_type == "turn.completed":
                saw_turn_usage = True
                turn_in += in_val
                turn_out += out_val
                turn_cached += cached_val
            else:
                generic_in += in_val
                generic_out += out_val
                generic_cached += cached_val

        if ev_type in {"error", "turn.failed"}:
            msg = (
                event.get("message")
                or (
                    event.get("error", {}).get("message")
                    if isinstance(event.get("error"), dict)
                    else event.get("error")
                )
                or ""
            )
            if isinstance(msg, str) and msg.strip():
                errors.append(msg.strip()[:300])

    if saw_turn_usage:
        return turn_in, turn_out, turn_cached, errors
    return generic_in, generic_out, generic_cached, errors


def _parse_json_object(stdout: str) -> dict[str, Any] | None:
    """Parse a JSON object from CLI stdout, tolerating leading/trailing non-JSON lines."""
    stripped = stdout.strip()
    if not stripped:
        return None
    try:
        parsed = json.loads(stripped)
        if isinstance(parsed, dict):
            return parsed
    except json.JSONDecodeError:
        pass

    start = stripped.find("{")
    end = stripped.rfind("}")
    if start != -1 and end > start:
        try:
            parsed = json.loads(stripped[start : end + 1])
            if isinstance(parsed, dict):
                return parsed
        except json.JSONDecodeError:
            return None
    return None


def _positive_count(value: Any) -> bool:
    if value is True:
        return True
    if isinstance(value, int) and not isinstance(value, bool):
        return value > 0
    return False


def _compact_terminal_cause(cause: dict[str, Any] | None) -> dict[str, Any] | None:
    """Strip bulky generated harness snippets (e.g. repro.snippet) before storing in telemetry."""
    if not isinstance(cause, dict):
        return None
    compact = dict(cause)
    compact.pop("snippet", None)
    finding = compact.get("finding")
    if isinstance(finding, dict):
        finding_copy = dict(finding)
        repro = finding_copy.get("repro")
        if isinstance(repro, dict) and "snippet" in repro:
            repro_copy = dict(repro)
            repro_copy.pop("snippet", None)
            finding_copy["repro"] = repro_copy
        compact["finding"] = finding_copy
    return compact


def _summarize_verify_report(
    report: dict[str, Any] | None,
    *,
    relpath: str,
    abs_path: str,
    language: str,
    diff_used: bool,
    outcome: ExecOutcome,
    test_file: str | None = None,
) -> dict[str, Any]:
    verdict = report_verdict(report) if report is not None else None
    strength = report_strength(report) if report is not None else None
    terminal_cause = _compact_terminal_cause(
        report_terminal_cause(report) if report is not None else None
    )
    has_target_failure = report_has_target_failure(report) if report is not None else False
    meta = report_metadata(report) if report is not None else {}

    stage_statuses: dict[str, str] = {}
    failed_stages: list[str] = []
    inconclusive_stages: list[str] = []
    execute_failure_kinds: list[str] = []
    module_load_blocked = False
    no_inputs_reached = False

    if isinstance(report, dict):
        summary_obj = report.get("summary")
        if isinstance(summary_obj, dict):
            if _positive_count(summary_obj.get("fuzz_no_inputs_reached")):
                no_inputs_reached = True
            if _positive_count(summary_obj.get("functions_blocked_module_load")):
                module_load_blocked = True
            cov_summary = summary_obj.get("coverage")
            if isinstance(cov_summary, dict):
                if _positive_count(cov_summary.get("no_inputs_reached")):
                    no_inputs_reached = True
                if _positive_count(cov_summary.get("blocked")):
                    module_load_blocked = True

        beh_checking = report.get("behavioral_checking")
        if isinstance(beh_checking, dict):
            if _positive_count(beh_checking.get("no_inputs_reached")):
                no_inputs_reached = True
            if _positive_count(beh_checking.get("blocked")):
                module_load_blocked = True

    if isinstance(report, dict) and isinstance(report.get("stages"), list):
        for stage in report["stages"]:
            if not isinstance(stage, dict):
                continue
            name = str(stage.get("name") or "unknown")
            status = stage_status(stage) or "unknown"
            stage_statuses[name] = status
            if stage_is_failed(stage):
                failed_stages.append(name)
            elif status == "inconclusive":
                inconclusive_stages.append(name)

            detail = stage.get("detail") if isinstance(stage.get("detail"), dict) else {}
            msg_lower = stage_message(stage).lower()

            if name == "coverage":
                if _positive_count(detail.get("no_inputs_reached")):
                    no_inputs_reached = True
                counts = detail.get("counts")
                if isinstance(counts, dict) and _positive_count(
                    counts.get("blocked_module_load")
                ):
                    module_load_blocked = True

            if name == "execute":
                for finding in stage_findings(stage):
                    if finding.get("suppressed") is True:
                        continue
                    severity = str(finding.get("severity") or "").lower()
                    category = str(finding.get("category") or "").lower()
                    kind = severity or category or "unknown"
                    if kind not in execute_failure_kinds:
                        execute_failure_kinds.append(kind)
                if _positive_count(detail.get("module_load_blocked")) or "module_load" in msg_lower:
                    module_load_blocked = True
                if (
                    ("modulenotfounderror" in msg_lower or "importerror" in msg_lower)
                    and not _positive_count(detail.get("valid_invocations"))
                ):
                    module_load_blocked = True
                if (
                    _positive_count(detail.get("no_inputs_reached"))
                    or "no_inputs_reached" in msg_lower
                    or "reached no valid inputs" in msg_lower
                ):
                    no_inputs_reached = True

            # Check typed diagnostics inside stage detail
            diags = detail.get("diagnostics")
            if isinstance(diags, list):
                for diag in diags:
                    if not isinstance(diag, dict):
                        continue
                    dkind = str(diag.get("kind") or "").lower()
                    if dkind == "module_load":
                        module_load_blocked = True
                    elif dkind == "no_inputs_reached":
                        no_inputs_reached = True

    # Also check top-level diagnostics
    if isinstance(report, dict) and isinstance(report.get("diagnostics"), list):
        for diag in report["diagnostics"]:
            if not isinstance(diag, dict):
                continue
            dkind = str(diag.get("kind") or "").lower()
            if dkind == "module_load":
                module_load_blocked = True
            elif dkind == "no_inputs_reached":
                no_inputs_reached = True

    failure_kinds = meta.get("failure_kinds", [])
    if "module_load" in failure_kinds:
        module_load_blocked = True
    if "no_inputs_reached" in failure_kinds:
        no_inputs_reached = True

    tool_error: str | None = None
    if outcome.timed_out:
        tool_error = "verify_timeout"
    elif verdict is None:
        stderr_snippet = (outcome.stderr or outcome.stdout or "").strip()[:300]
        tool_error = (
            f"invalid_verify_report(exit_code={outcome.exit_code}): {stderr_snippet}"
            if stderr_snippet
            else f"invalid_verify_report(exit_code={outcome.exit_code})"
        )

    test_quality_counts, survived_mutants = extract_survived_mutants(
        report, relpath=relpath, test_file=test_file
    )
    survived_count = max(
        len(survived_mutants),
        int(test_quality_counts.get("survived", 0)),
    )

    return {
        "relpath": relpath,
        "path": abs_path,
        "language": language,
        "diff_used": diff_used,
        "test_file": test_file,
        "exit_code": outcome.exit_code,
        "timed_out": outcome.timed_out,
        "duration_ms": outcome.duration_ms,
        "verdict": verdict,
        "strength": strength,
        "has_target_failure": has_target_failure,
        "terminal_cause": terminal_cause,
        "stage_statuses": stage_statuses,
        "failed_stages": failed_stages,
        "inconclusive_stages": inconclusive_stages,
        "execute_failure_kinds": execute_failure_kinds,
        "module_load_blocked": module_load_blocked,
        "no_inputs_reached": no_inputs_reached,
        "test_quality_counts": test_quality_counts,
        "survived_mutants": survived_mutants,
        "survived_mutants_count": survived_count,
        "metadata": meta,
        "tool_error": tool_error,
    }


def _exec(
    session: TmuxSession,
    argv: list[str],
    *,
    workdir: str | None = None,
    env: dict[str, str] | None = None,
    timeout_sec: float | None = None,
    timeout_mode: str = "gnu",
    user: str | None = None,
) -> ExecOutcome:
    """Execute argv inside the container via docker-py exec_run (no tmux escaping)."""
    cmd = list(argv)
    applied_timeout_sec: int | None = None
    if timeout_sec is not None and timeout_sec > 0 and timeout_mode != "none":
        applied_timeout_sec = max(1, int(math.ceil(timeout_sec)))
        if timeout_mode == "gnu":
            cmd = ["timeout", "-k", "10", str(applied_timeout_sec), *cmd]
        else:
            cmd = ["timeout", str(applied_timeout_sec), *cmd]

    exec_user = getattr(session, "_user", "") if user is None else user
    exec_kwargs: dict[str, Any] = {
        "demux": True,
        "stdin": False,
        "user": exec_user,
    }
    if workdir is not None:
        exec_kwargs["workdir"] = workdir
    if env is not None:
        exec_kwargs["environment"] = env

    start = time.monotonic()
    raw_result = session.container.exec_run(cmd, **exec_kwargs)
    elapsed_ms = int(round((time.monotonic() - start) * 1000))

    if hasattr(raw_result, "exit_code") and hasattr(raw_result, "output"):
        exit_code = int(raw_result.exit_code)
        output = raw_result.output
    elif isinstance(raw_result, tuple) and len(raw_result) == 2:
        exit_code = int(raw_result[0])
        output = raw_result[1]
    else:
        raise RuntimeError(f"Unexpected exec_run result: {raw_result!r}")

    if isinstance(output, tuple) and len(output) == 2:
        raw_out, raw_err = output
    else:
        raw_out, raw_err = output, b""

    stdout = (
        raw_out.decode("utf-8", errors="replace")
        if isinstance(raw_out, (bytes, bytearray))
        else (raw_out or "")
    )
    stderr = (
        raw_err.decode("utf-8", errors="replace")
        if isinstance(raw_err, (bytes, bytearray))
        else (raw_err or "")
    )

    timed_out = False
    if applied_timeout_sec is not None:
        if exit_code == 124:
            timed_out = True
        elif exit_code in (137, 143) and elapsed_ms >= int(applied_timeout_sec * 900):
            timed_out = True

    return ExecOutcome(
        exit_code=exit_code,
        stdout=stdout,
        stderr=stderr,
        timed_out=timed_out,
        duration_ms=elapsed_ms,
    )


class CourtJesterCodexAgent(BaseAgent):
    """Terminal-Bench BaseAgent driving Codex CLI with optional Court Jester verify."""

    @staticmethod
    def name() -> str:
        return "court-jester-codex"

    def __init__(
        self,
        policy: str = "baseline",
        model_name: str = "gpt-6.1-sol",
        reasoning_effort: str = "low",
        cj_bin_dir: str | Path = "/tmp/cj-v0.2.19-published",
        codex_bin_dir: str | Path = "/tmp/cj-v0.2.19-published/codex",
        auth_path: str | Path = Path.home() / ".codex" / "auth.json",
        attempt0_timeout_sec: float | int | str = 360,
        repair_timeout_sec: float | int | str = 240,
        verify_timeout_sec: float | int | str = 45,
        max_verify_files: int | str = 5,
        allow_musl_fallback: bool | str | int = True,
        test_quality_mutants: int | str = 0,
        repair_on_survived_mutants: bool | str | int = False,
        save_attempt0_patch: bool | str | int = False,
        verify_network_policy: str = "deny",
        spec_oracle: bool | str | int = False,
        spec_oracle_timeout_sec: float | int | str = 180,
        **kwargs: Any,
    ) -> None:
        super().__init__(**kwargs)

        normalized_policy = str(policy).strip()
        if normalized_policy not in VALID_POLICIES:
            raise ValueError(
                f"Unknown policy {policy!r}; expected one of {', '.join(VALID_POLICIES)}"
            )
        self.policy = normalized_policy

        normalized_net = str(verify_network_policy or "deny").strip().lower()
        if normalized_net not in VALID_VERIFY_NETWORK_POLICIES:
            raise ValueError(
                f"Unknown verify_network_policy {verify_network_policy!r}; "
                f"expected one of {', '.join(VALID_VERIFY_NETWORK_POLICIES)}"
            )
        self.verify_network_policy = normalized_net

        raw_model = str(model_name or "gpt-6.1-sol").strip()
        if raw_model.startswith("openai/"):
            raw_model = raw_model[len("openai/") :]
        self.model_name = raw_model or "gpt-6.1-sol"

        self.reasoning_effort = str(reasoning_effort or "low").strip()
        self.cj_bin_dir = Path(str(cj_bin_dir))
        self.codex_bin_dir = Path(str(codex_bin_dir))
        self.auth_path = Path(str(auth_path))
        self.attempt0_timeout_sec = _parse_positive_float(
            attempt0_timeout_sec, field_name="attempt0_timeout_sec"
        )
        self.repair_timeout_sec = _parse_positive_float(
            repair_timeout_sec, field_name="repair_timeout_sec"
        )
        self.verify_timeout_sec = _parse_positive_float(
            verify_timeout_sec, field_name="verify_timeout_sec"
        )
        self.max_verify_files = _parse_positive_int(
            max_verify_files, field_name="max_verify_files"
        )
        self.allow_musl_fallback = _parse_bool(
            allow_musl_fallback, field_name="allow_musl_fallback"
        )
        self.test_quality_mutants = _parse_non_negative_int(
            test_quality_mutants, field_name="test_quality_mutants"
        )
        self.repair_on_survived_mutants = _parse_bool(
            repair_on_survived_mutants, field_name="repair_on_survived_mutants"
        )
        self.save_attempt0_patch = _parse_bool(
            save_attempt0_patch, field_name="save_attempt0_patch"
        )
        self.spec_oracle = _parse_bool(spec_oracle, field_name="spec_oracle")
        self.spec_oracle_timeout_sec = _parse_positive_float(
            spec_oracle_timeout_sec, field_name="spec_oracle_timeout_sec"
        )
        self._extra_secrets: tuple[str, ...] = ()

    def _redact(self, text: str) -> str:
        return _redact_secrets(text, self._extra_secrets)

    def _write_log(self, logging_dir: Path | None, filename: str, content: str) -> None:
        if logging_dir is None:
            return
        logging_dir.mkdir(parents=True, exist_ok=True)
        (logging_dir / filename).write_text(self._redact(content), encoding="utf-8")

    def _write_json(self, logging_dir: Path | None, filename: str, payload: Any) -> None:
        if logging_dir is None:
            return
        logging_dir.mkdir(parents=True, exist_ok=True)
        serialized = json.dumps(payload, indent=2, sort_keys=True) + "\n"
        (logging_dir / filename).write_text(self._redact(serialized), encoding="utf-8")

    def _discover_container_env(self, session: TmuxSession) -> ContainerEnv:
        probe_script = (
            f'printf "{_ENV_START}\\n%s\\n%s\\n%s\\n%s\\n{_ENV_END}\\n" '
            '"$(uname -m)" "$PWD" "$HOME" "$PATH"'
        )
        outcome = _exec(session, ["bash", "-lc", probe_script], timeout_mode="none")
        if outcome.exit_code != 0 or _ENV_START not in outcome.stdout:
            outcome = _exec(session, ["sh", "-c", probe_script], timeout_mode="none")
        if outcome.exit_code != 0:
            raise RuntimeError(
                f"Failed to probe container environment (exit={outcome.exit_code}): "
                f"{self._redact(outcome.stderr.strip())}"
            )

        lines = outcome.stdout.splitlines()
        try:
            start_idx = lines.index(_ENV_START)
            end_idx = lines.index(_ENV_END, start_idx + 1)
            fields = lines[start_idx + 1 : end_idx]
        except ValueError:
            fields = [line for line in lines if line.strip()][-4:]

        if len(fields) < 4:
            raise RuntimeError(
                f"Unexpected container environment probe output: {fields!r}"
            )

        raw_arch, pwd_val, home_val, path_val = fields[0], fields[1], fields[2], fields[3]
        arch = normalize_arch(raw_arch)

        workdir = pwd_val.strip()
        if not workdir:
            attrs = getattr(session.container, "attrs", None) or {}
            workdir = attrs.get("Config", {}).get("WorkingDir") or "/app"
        home = home_val.strip() or "/root"
        path_parts = [p for p in path_val.strip().split(":") if p]

        # Probe conda testbed paths, timeout capability, and python3 availability
        # using the enriched PATH (including conda testbed bins when present).
        cap_script = (
            "extra=''; "
            "for d in /opt/miniconda3/envs/testbed/bin /opt/conda/envs/testbed/bin; do "
            'if [ -d "$d" ]; then printf "CONDA:%s\\n" "$d"; extra="${extra:+$extra:}$d"; fi; '
            "done; "
            'if [ -n "$extra" ]; then PATH="$extra:/usr/local/bin:$PATH"; else PATH="/usr/local/bin:$PATH"; fi; '
            "export PATH; "
            'if timeout -k 1 1 true >/dev/null 2>&1; then echo "TIMEOUT:gnu"; '
            'elif timeout 1 true >/dev/null 2>&1; then echo "TIMEOUT:basic"; '
            'else echo "TIMEOUT:none"; fi; '
            'if command -v python3 >/dev/null 2>&1; then echo "PYTHON3:yes"; '
            'else echo "PYTHON3:no"; fi'
        )
        cap_env = {"PATH": ":".join(path_parts)} if path_parts else None
        cap_outcome = _exec(
            session, ["sh", "-c", cap_script], env=cap_env, timeout_mode="none"
        )

        conda_bins_added: list[str] = []
        timeout_mode = "none"
        has_python3 = False
        for line in cap_outcome.stdout.splitlines():
            stripped = line.strip()
            if stripped.startswith("CONDA:"):
                conda_bin = stripped[len("CONDA:") :]
                if conda_bin in CONDA_TESTBED_BINS and conda_bin not in path_parts:
                    conda_bins_added.append(conda_bin)
            elif stripped.startswith("TIMEOUT:"):
                timeout_mode = stripped[len("TIMEOUT:") :]
            elif stripped == "PYTHON3:yes":
                has_python3 = True

        enriched_parts: list[str] = []
        for candidate in [*conda_bins_added, "/usr/local/bin", *path_parts]:
            if candidate and candidate not in enriched_parts:
                enriched_parts.append(candidate)

        return ContainerEnv(
            arch=arch,
            raw_arch=raw_arch.strip(),
            workdir=workdir,
            home=home,
            path=":".join(enriched_parts),
            timeout_mode=timeout_mode,
            has_python3=has_python3,
            conda_bins_added=conda_bins_added,
        )

    def _chmod_in_container(
        self, session: TmuxSession, mode: str, paths: list[str]
    ) -> None:
        outcome = _exec(
            session, ["chmod", mode, *paths], timeout_mode="none", user="0"
        )
        if outcome.exit_code != 0:
            fallback = _exec(session, ["chmod", mode, *paths], timeout_mode="none")
            if fallback.exit_code != 0:
                raise RuntimeError(
                    f"chmod {mode} {' '.join(paths)} failed: "
                    f"{self._redact(fallback.stderr.strip() or outcome.stderr.strip())}"
                )

    def _install_codex_binaries(
        self, session: TmuxSession, arch: str
    ) -> tuple[str, bool]:
        codex_dir = self.codex_bin_dir / f"linux-{arch}"
        codex_path = (codex_dir / "codex").resolve()
        if not codex_path.is_file():
            raise FileNotFoundError(f"Missing codex binary at {codex_dir / 'codex'}")

        session.copy_to_container(
            paths=codex_path,
            container_dir="/usr/local/bin",
            container_filename="codex",
        )
        installed_paths = ["/usr/local/bin/codex"]

        code_mode_host_candidate = codex_dir / "codex-code-mode-host"
        host_installed = False
        if code_mode_host_candidate.is_file():
            code_mode_host = code_mode_host_candidate.resolve()
            session.copy_to_container(
                paths=code_mode_host,
                container_dir="/usr/local/bin",
                container_filename="codex-code-mode-host",
            )
            installed_paths.append("/usr/local/bin/codex-code-mode-host")
            host_installed = True

        self._chmod_in_container(session, "0755", installed_paths)
        return _sha256_file(codex_path), host_installed

    def _install_court_jester_binary(
        self, session: TmuxSession, arch: str, base_env: dict[str, str]
    ) -> dict[str, Any]:
        published_candidate = self.cj_bin_dir / f"linux-{arch}" / "court-jester"
        musl_candidate = self.cj_bin_dir / f"musl-{arch}" / "court-jester"

        info: dict[str, Any] = {
            "available": False,
            "published_binary_compatible": False,
            "published_binary_probe_stderr": "",
            "musl_binary_probe_stderr": "",
            "cj_binary_provenance": "unavailable",
            "cj_binary_sha256": None,
            "cj_version": None,
        }

        if published_candidate.is_file():
            published_path = published_candidate.resolve()
            session.copy_to_container(
                paths=published_path,
                container_dir="/usr/local/bin",
                container_filename="court-jester",
            )
            self._chmod_in_container(session, "0755", ["/usr/local/bin/court-jester"])
            probe = _exec(
                session,
                ["/usr/local/bin/court-jester", "--version"],
                env=base_env,
                timeout_mode="none",
            )
            if probe.exit_code == 0:
                info["available"] = True
                info["published_binary_compatible"] = True
                info["published_binary_probe_stderr"] = self._redact(probe.stderr.strip())
                info["cj_binary_provenance"] = "v0.2.19-published-glibc"
                info["cj_binary_sha256"] = _sha256_file(published_path)
                info["cj_version"] = probe.stdout.strip() or None
                return info
            info["published_binary_probe_stderr"] = self._redact(
                (probe.stderr or probe.stdout).strip()[:1000]
            )
        else:
            info["published_binary_probe_stderr"] = (
                f"published binary missing on host: {published_candidate}"
            )

        if self.allow_musl_fallback and musl_candidate.is_file():
            musl_path = musl_candidate.resolve()
            session.copy_to_container(
                paths=musl_path,
                container_dir="/usr/local/bin",
                container_filename="court-jester",
            )
            self._chmod_in_container(session, "0755", ["/usr/local/bin/court-jester"])
            reprobe = _exec(
                session,
                ["/usr/local/bin/court-jester", "--version"],
                env=base_env,
                timeout_mode="none",
            )
            if reprobe.exit_code == 0:
                info["available"] = True
                info["cj_binary_provenance"] = "v0.2.19-musl-compat"
                info["cj_binary_sha256"] = _sha256_file(musl_path)
                info["cj_version"] = reprobe.stdout.strip() or None
                return info
            info["musl_binary_probe_stderr"] = self._redact(
                (reprobe.stderr or reprobe.stdout).strip()[:1000]
            )

        return info

    def _snapshot_non_git_hashes(
        self,
        session: TmuxSession,
        cenv: ContainerEnv,
        base_env: dict[str, str],
        *,
        copy_to_snapshot: bool,
    ) -> dict[str, str]:
        if copy_to_snapshot:
            _exec(
                session,
                ["rm", "-rf", _PRE_SNAPSHOT_DIR],
                env=base_env,
                timeout_mode="none",
            )

        if cenv.has_python3:
            argv = ["python3", "-c", _CONTAINER_SNAPSHOT_PY, cenv.workdir]
            if copy_to_snapshot:
                argv.append(_PRE_SNAPSHOT_DIR)
            outcome = _exec(
                session,
                argv,
                workdir=cenv.workdir,
                env=base_env,
                timeout_sec=30,
                timeout_mode=cenv.timeout_mode,
            )
            if outcome.exit_code == 0:
                parsed = _parse_json_object(outcome.stdout)
                if isinstance(parsed, dict):
                    return {str(k): str(v) for k, v in parsed.items()}

        # POSIX shell fallback if python3 is unavailable
        snap_copy = ""
        if copy_to_snapshot:
            snap_copy = (
                f'dest="{_PRE_SNAPSHOT_DIR}/$rel"; '
                'mkdir -p "$(dirname "$dest")" && cp -p "$f" "$dest"; '
            )
        shell_script = (
            "find . "
            "\\( -type d \\( -name '.*' -o -name __pycache__ -o -name node_modules "
            "-o -name venv -o -name env -o -name dist -o -name build "
            "-o -name site-packages -o -name tests -o -name test -o -name __tests__ "
            "-o -name '*.egg-info' \\) -prune \\) -o "
            "\\( -type f \\( -name '*.py' -o -name '*.ts' -o -name '*.tsx' \\) -print \\) | "
            "while IFS= read -r f; do "
            'rel="${f#./}"; '
            f"{snap_copy}"
            'if command -v sha256sum >/dev/null 2>&1; then h=$(sha256sum "$f" | awk \'{print $1}\'); '
            'else h=$(cksum "$f" | awk \'{print $1 "-" $2}\'); fi; '
            'printf "%s\\t%s\\n" "$rel" "$h"; '
            "done"
        )
        outcome = _exec(
            session,
            ["sh", "-c", shell_script],
            workdir=cenv.workdir,
            env=base_env,
            timeout_sec=30,
            timeout_mode=cenv.timeout_mode,
        )
        hashes: dict[str, str] = {}
        for line in outcome.stdout.splitlines():
            if "\t" not in line:
                continue
            rel, digest = line.split("\t", 1)
            rel = rel.strip()
            if rel:
                hashes[rel] = digest.strip()
        return hashes

    def _hash_single_file(
        self,
        session: TmuxSession,
        cenv: ContainerEnv,
        base_env: dict[str, str],
        relpath: str,
        *,
        copy_to_snapshot: bool = False,
    ) -> str | None:
        abs_path = posixpath.normpath(posixpath.join(cenv.workdir, relpath))
        quoted_abs = shlex.quote(abs_path)
        copy_cmd = ""
        if copy_to_snapshot:
            snap_dest = posixpath.normpath(posixpath.join(_PRE_SNAPSHOT_DIR, relpath))
            copy_cmd = (
                f"mkdir -p {shlex.quote(posixpath.dirname(snap_dest))} && "
                f"cp -p {quoted_abs} {shlex.quote(snap_dest)} && "
            )
        script = (
            f"if [ -f {quoted_abs} ]; then {copy_cmd}"
            f"if command -v sha256sum >/dev/null 2>&1; then sha256sum {quoted_abs} | awk '{{print $1}}'; "
            f"elif command -v python3 >/dev/null 2>&1; then python3 -c \"import hashlib,sys;print(hashlib.sha256(open(sys.argv[1],'rb').read()).hexdigest())\" {quoted_abs}; "
            f"else cksum {quoted_abs} | awk '{{print $1 \"-\" $2}}'; fi; fi"
        )
        outcome = _exec(
            session,
            ["sh", "-c", script],
            workdir=cenv.workdir,
            env=base_env,
            timeout_mode="none",
        )
        digest = outcome.stdout.strip()
        return digest or None

    def _snapshot_workspace(
        self, session: TmuxSession, cenv: ContainerEnv, base_env: dict[str, str]
    ) -> dict[str, Any]:
        """Snapshot pre-Attempt-0 workspace state without ever inspecting /tests."""
        git_check = _exec(
            session,
            [*_GIT_BASE, "rev-parse", "--is-inside-work-tree"],
            workdir=cenv.workdir,
            env=base_env,
            timeout_mode="none",
        )
        if git_check.exit_code == 0 and git_check.stdout.strip() == "true":
            head_res = _exec(
                session,
                [*_GIT_BASE, "rev-parse", "HEAD"],
                workdir=cenv.workdir,
                env=base_env,
                timeout_mode="none",
            )
            top_res = _exec(
                session,
                [*_GIT_BASE, "rev-parse", "--show-toplevel"],
                workdir=cenv.workdir,
                env=base_env,
                timeout_mode="none",
            )
            base_commit = head_res.stdout.strip() if head_res.exit_code == 0 else ""
            git_root = top_res.stdout.strip() if top_res.exit_code == 0 else cenv.workdir
            if base_commit:
                _exec(
                    session,
                    ["rm", "-rf", _PRE_SNAPSHOT_DIR],
                    env=base_env,
                    timeout_mode="none",
                )
                status_res = _exec(
                    session,
                    [*_GIT_BASE, "status", "--porcelain=v1", "-uall", "--", "."],
                    workdir=cenv.workdir,
                    env=base_env,
                    timeout_mode="none",
                )
                pre_dirty_hashes: dict[str, str] = {}
                for raw_line in status_res.stdout.splitlines():
                    if len(raw_line) < 4:
                        continue
                    path_part = raw_line[3:].strip()
                    if " -> " in path_part:
                        path_part = path_part.split(" -> ", 1)[1].strip()
                    path_part = path_part.strip('"')
                    abs_dirty = posixpath.normpath(posixpath.join(git_root, path_part))
                    rel_dirty = posixpath.relpath(abs_dirty, cenv.workdir)
                    if rel_dirty.startswith("../") or rel_dirty == "..":
                        continue
                    ok, _ = is_eligible_source_file(rel_dirty)
                    if not ok:
                        continue
                    digest = self._hash_single_file(
                        session,
                        cenv,
                        base_env,
                        rel_dirty,
                        copy_to_snapshot=True,
                    )
                    if digest is not None:
                        pre_dirty_hashes[rel_dirty] = digest
                return {
                    "is_git_repo": True,
                    "git_root": git_root,
                    "base_commit": base_commit,
                    "pre_dirty_hashes": pre_dirty_hashes,
                    "pre_hashes": {},
                }

        pre_hashes = self._snapshot_non_git_hashes(
            session, cenv, base_env, copy_to_snapshot=True
        )
        return {
            "is_git_repo": False,
            "git_root": None,
            "base_commit": None,
            "pre_dirty_hashes": {},
            "pre_hashes": pre_hashes,
        }

    def _detect_changed_files(
        self,
        session: TmuxSession,
        cenv: ContainerEnv,
        base_env: dict[str, str],
        snapshot: dict[str, Any],
    ) -> tuple[list[str], list[tuple[str, str, bool]]]:
        """Return (all_changed_relpaths, [(relpath, language, existed_before), ...])."""
        all_changed: set[str] = set()
        existed_before_map: dict[str, bool] = {}

        if snapshot["is_git_repo"] and snapshot["base_commit"]:
            base_commit = snapshot["base_commit"]
            pre_dirty_hashes: dict[str, str] = snapshot["pre_dirty_hashes"]

            # Diff working tree against pre-Attempt-0 base_commit (catches commits too)
            diff_res = _exec(
                session,
                [
                    *_GIT_BASE,
                    "diff",
                    "--name-only",
                    "--diff-filter=ACMR",
                    "--relative",
                    base_commit,
                    "--",
                    ".",
                ],
                workdir=cenv.workdir,
                env=base_env,
                timeout_mode="none",
            )
            tracked_changed = [
                line.strip() for line in diff_res.stdout.splitlines() if line.strip()
            ]
            # Also identify which files existed at base_commit
            for rel in tracked_changed:
                if rel in pre_dirty_hashes:
                    cur_hash = self._hash_single_file(session, cenv, base_env, rel)
                    if cur_hash is None or cur_hash == pre_dirty_hashes[rel]:
                        continue
                all_changed.add(rel)
                existed_before_map[rel] = True

            # Check if any file in tracked_changed was actually newly committed (didn't exist in base_commit)
            if all_changed:
                added_res = _exec(
                    session,
                    [
                        *_GIT_BASE,
                        "diff",
                        "--name-only",
                        "--diff-filter=A",
                        "--relative",
                        base_commit,
                        "--",
                        ".",
                    ],
                    workdir=cenv.workdir,
                    env=base_env,
                    timeout_mode="none",
                )
                for rel in added_res.stdout.splitlines():
                    rel = rel.strip()
                    if rel in existed_before_map and rel not in pre_dirty_hashes:
                        existed_before_map[rel] = False

            untracked_res = _exec(
                session,
                [*_GIT_BASE, "ls-files", "--others", "--exclude-standard"],
                workdir=cenv.workdir,
                env=base_env,
                timeout_mode="none",
            )
            for raw_rel in untracked_res.stdout.splitlines():
                rel = raw_rel.strip()
                if not rel:
                    continue
                if rel in pre_dirty_hashes:
                    cur_hash = self._hash_single_file(session, cenv, base_env, rel)
                    if cur_hash is None or cur_hash == pre_dirty_hashes[rel]:
                        continue
                    all_changed.add(rel)
                    existed_before_map[rel] = True
                else:
                    all_changed.add(rel)
                    existed_before_map[rel] = False
        else:
            pre_hashes: dict[str, str] = snapshot["pre_hashes"]
            post_hashes = self._snapshot_non_git_hashes(
                session, cenv, base_env, copy_to_snapshot=False
            )
            for rel, digest in post_hashes.items():
                if rel not in pre_hashes:
                    all_changed.add(rel)
                    existed_before_map[rel] = False
                elif pre_hashes[rel] != digest:
                    all_changed.add(rel)
                    existed_before_map[rel] = True

        sorted_all = sorted(all_changed)
        eligible: list[tuple[str, str, bool]] = []
        for rel in sorted_all:
            ok, language = is_eligible_source_file(rel)
            if ok and language is not None:
                eligible.append((rel, language, existed_before_map.get(rel, False)))
        return sorted_all, eligible

    def _generate_diff_file(
        self,
        session: TmuxSession,
        cenv: ContainerEnv,
        base_env: dict[str, str],
        snapshot: dict[str, Any],
        *,
        relpath: str,
        existed_before: bool,
        diff_index: int,
    ) -> str | None:
        if not existed_before:
            return None

        diff_path = f"/tmp/.cj_diff_{diff_index}.patch"
        abs_path = posixpath.normpath(posixpath.join(cenv.workdir, relpath))
        snap_path = posixpath.normpath(posixpath.join(_PRE_SNAPSHOT_DIR, relpath))

        use_snapshot_diff = (
            not snapshot["is_git_repo"]
            or not snapshot["base_commit"]
            or relpath in snapshot["pre_dirty_hashes"]
        )

        if not use_snapshot_diff:
            base_commit = snapshot["base_commit"]
            git_prefix = " ".join(shlex.quote(arg) for arg in _GIT_BASE)
            cmd = (
                f"{git_prefix} diff --no-ext-diff --no-color "
                f"--src-prefix=a/ --dst-prefix=b/ "
                f"{shlex.quote(base_commit)} -- {shlex.quote(relpath)} "
                f"> {shlex.quote(diff_path)} && test -s {shlex.quote(diff_path)}"
            )
        else:
            cmd = (
                f"if [ -f {shlex.quote(snap_path)} ]; then "
                f"diff -u -L {shlex.quote('a/' + relpath)} -L {shlex.quote('b/' + relpath)} "
                f"{shlex.quote(snap_path)} {shlex.quote(abs_path)} > {shlex.quote(diff_path)}; "
                f"rc=$?; if [ $rc -eq 1 ] && [ -s {shlex.quote(diff_path)} ]; then exit 0; fi; "
                f"rm -f {shlex.quote(diff_path)}; exit 1; "
                f"else exit 1; fi"
            )

        outcome = _exec(
            session,
            ["sh", "-c", cmd],
            workdir=cenv.workdir,
            env=base_env,
            timeout_sec=15,
            timeout_mode=cenv.timeout_mode,
        )
        return diff_path if outcome.exit_code == 0 else None

    def _run_codex_exec(
        self,
        session: TmuxSession,
        cenv: ContainerEnv,
        base_env: dict[str, str],
        *,
        prompt: str,
        timeout_sec: float,
        logging_dir: Path | None,
        log_prefix: str,
    ) -> dict[str, Any]:
        cmd = [
            "/usr/local/bin/codex",
            "exec",
            "--json",
            "-c",
            "mcp_servers={}",
            "--disable",
            "plugins",
            "--skip-git-repo-check",
            "--ephemeral",
            "--color",
            "never",
            "--dangerously-bypass-approvals-and-sandbox",
            "--model",
            self.model_name,
            "-c",
            f'model_reasoning_effort="{self.reasoning_effort}"',
            "--",
            prompt,
        ]
        outcome = _exec(
            session,
            cmd,
            workdir=cenv.workdir,
            env=base_env,
            timeout_sec=timeout_sec,
            timeout_mode=cenv.timeout_mode,
        )
        self._write_log(logging_dir, f"{log_prefix}.stdout.jsonl", outcome.stdout)
        self._write_log(logging_dir, f"{log_prefix}.stderr.log", outcome.stderr)

        in_tok, out_tok, cached_tok, json_errors = _parse_codex_jsonl_usage(
            outcome.stdout
        )
        error_summary: str | None = None
        if outcome.timed_out:
            error_summary = f"codex exec timed out after {int(timeout_sec)}s"
        elif outcome.exit_code != 0:
            stderr_last = (
                outcome.stderr.strip().splitlines()[-1]
                if outcome.stderr.strip()
                else ""
            )
            err_detail = "; ".join(json_errors[:2]) or stderr_last
            error_summary = self._redact(
                f"codex exec exited with code {outcome.exit_code}"
                + (f": {err_detail[:300]}" if err_detail else "")
            )
        elif json_errors:
            error_summary = self._redact("; ".join(json_errors[:2]))

        return {
            "exit_code": outcome.exit_code,
            "timed_out": outcome.timed_out,
            "duration_ms": outcome.duration_ms,
            "input_tokens": in_tok,
            "output_tokens": out_tok,
            "cached_input_tokens": cached_tok,
            "error": error_summary,
        }

    def _discover_test_file_for_source(
        self,
        session: TmuxSession,
        cenv: ContainerEnv,
        base_env: dict[str, str],
        *,
        relpath: str,
        language: str,
        all_changed: list[str],
        eligible_source_count: int | None = None,
    ) -> str | None:
        """Discover a matching test file strictly inside cenv.workdir (never /tests)."""
        changed_match = select_changed_test_file_for_source(
            relpath,
            language,
            all_changed,
            eligible_source_count=eligible_source_count,
        )
        if changed_match is not None:
            return changed_match

        candidates = _sibling_test_candidates(relpath, language)
        if not candidates:
            return None

        workdir_norm = posixpath.normpath(cenv.workdir)
        workdir_prefix = workdir_norm.rstrip("/") + "/"
        safe_candidates: list[str] = []
        for cand in candidates:
            abs_cand = posixpath.normpath(posixpath.join(workdir_norm, cand))
            if abs_cand.startswith("/tests/") or abs_cand == "/tests":
                continue
            if not abs_cand.startswith(workdir_prefix):
                continue
            safe_candidates.append(cand)
        if not safe_candidates:
            return None

        checks = "; ".join(
            f'if [ -f {shlex.quote(cand)} ]; then printf "%s\\n" {shlex.quote(cand)}; exit 0; fi'
            for cand in safe_candidates
        )
        outcome = _exec(
            session,
            ["sh", "-c", checks],
            workdir=cenv.workdir,
            env=base_env,
            timeout_sec=10,
            timeout_mode=cenv.timeout_mode,
        )
        found = outcome.stdout.strip().splitlines()[0].strip() if outcome.stdout.strip() else ""
        if found and is_workspace_test_file(found, language):
            return found
        return None

    def _run_verify_round(
        self,
        session: TmuxSession,
        cenv: ContainerEnv,
        base_env: dict[str, str],
        snapshot: dict[str, Any],
        *,
        eligible_files: list[tuple[str, str, bool]],
        all_changed: list[str] | None = None,
        round_num: int,
        logging_dir: Path | None,
    ) -> tuple[list[dict[str, Any]], list[dict[str, Any]]]:
        """Run court-jester verify on eligible files; return (summaries, feedback_items)."""
        verify_env = dict(base_env)
        verify_env["COURT_JESTER_VERIFY_PYTHON_TIMEOUT_SECONDS"] = "10"
        verify_env["COURT_JESTER_VERIFY_TYPESCRIPT_TIMEOUT_SECONDS"] = "25"

        summaries: list[dict[str, Any]] = []
        feedback_items: list[dict[str, Any]] = []
        changed_list = list(all_changed or [])
        workdir_norm = posixpath.normpath(cenv.workdir)
        workdir_prefix = workdir_norm.rstrip("/") + "/"

        for idx, (relpath, language, existed_before) in enumerate(
            eligible_files[: self.max_verify_files]
        ):
            abs_path = posixpath.normpath(posixpath.join(cenv.workdir, relpath))
            diff_index = (round_num - 1) * max(1, self.max_verify_files) + idx
            diff_path = self._generate_diff_file(
                session,
                cenv,
                base_env,
                snapshot,
                relpath=relpath,
                existed_before=existed_before,
                diff_index=diff_index,
            )

            test_relpath: str | None = None
            abs_test_path: str | None = None
            if self.test_quality_mutants > 0:
                discovered = self._discover_test_file_for_source(
                    session,
                    cenv,
                    base_env,
                    relpath=relpath,
                    language=language,
                    all_changed=changed_list,
                    eligible_source_count=len(eligible_files),
                )
                if discovered is not None:
                    candidate_abs = posixpath.normpath(
                        posixpath.join(workdir_norm, discovered)
                    )
                    if (
                        candidate_abs.startswith(workdir_prefix)
                        and not candidate_abs.startswith("/tests/")
                        and candidate_abs != "/tests"
                    ):
                        test_relpath = discovered
                        abs_test_path = candidate_abs

            cmd = [
                "/usr/local/bin/court-jester",
                "verify",
                "--file",
                abs_path,
                "--language",
                language,
                "--project-dir",
                cenv.workdir,
                "--report-level",
                "minimal",
            ]
            if self.verify_network_policy == "allow":
                cmd.extend(["--network", "allow"])
            if diff_path is not None:
                cmd.extend(["--diff-file", diff_path])
            if abs_test_path is not None and self.test_quality_mutants > 0:
                cmd.extend(
                    [
                        "--test-file",
                        abs_test_path,
                        "--test-quality",
                        str(self.test_quality_mutants),
                    ]
                )

            outcome = _exec(
                session,
                cmd,
                workdir=cenv.workdir,
                env=verify_env,
                timeout_sec=self.verify_timeout_sec,
                timeout_mode=cenv.timeout_mode,
            )
            parsed = _parse_json_object(outcome.stdout)
            if logging_dir is not None:
                if parsed is not None:
                    self._write_json(
                        logging_dir, f"verify_round{round_num}_{idx}.json", parsed
                    )
                else:
                    self._write_json(
                        logging_dir,
                        f"verify_round{round_num}_{idx}.json",
                        {
                            "parse_error": True,
                            "relpath": relpath,
                            "exit_code": outcome.exit_code,
                            "timed_out": outcome.timed_out,
                            "stdout_tail": self._redact(outcome.stdout[-2000:]),
                            "stderr_tail": self._redact(outcome.stderr[-2000:]),
                        },
                    )

            summary = _summarize_verify_report(
                parsed,
                relpath=relpath,
                abs_path=abs_path,
                language=language,
                diff_used=diff_path is not None,
                outcome=outcome,
                test_file=test_relpath,
            )
            summaries.append(summary)
            if parsed is not None:
                item: dict[str, Any] = {"path": abs_path, "response": parsed}
                if abs_test_path is not None:
                    item["test_file"] = abs_test_path
                feedback_items.append(item)

        return summaries, feedback_items

    def _install_auth(self, session: TmuxSession, cenv: ContainerEnv) -> str:
        resolved_auth = self.auth_path.resolve()
        if not resolved_auth.is_file():
            raise FileNotFoundError(
                f"Codex auth file does not exist on host: {self.auth_path}"
            )
        self._extra_secrets = _extract_auth_secrets(resolved_auth)
        codex_home_dir = posixpath.normpath(posixpath.join(cenv.home, ".codex"))
        auth_dest = posixpath.join(codex_home_dir, "auth.json")

        session.copy_to_container(
            paths=resolved_auth,
            container_dir=codex_home_dir,
            container_filename="auth.json",
        )
        exec_user = getattr(session, "_user", "")
        if exec_user:
            _exec(
                session,
                ["chown", "-R", exec_user, codex_home_dir],
                timeout_mode="none",
                user="0",
            )
        self._chmod_in_container(session, "0700", [codex_home_dir])
        self._chmod_in_container(session, "0600", [auth_dest])
        return auth_dest

    def _capture_workspace_patch(
        self,
        session: TmuxSession,
        cenv: ContainerEnv,
        base_env: dict[str, str],
        snapshot: dict[str, Any],
    ) -> tuple[bytes | None, str | None]:
        """Capture exact tracked + untracked workspace diff against base_commit without mutating .git/index."""
        if not snapshot.get("is_git_repo") or not snapshot.get("base_commit"):
            return None, None
        base_commit = str(snapshot["base_commit"])
        git_prefix = " ".join(shlex.quote(arg) for arg in _GIT_BASE)
        tmp_idx = "/tmp/.cj_patch_idx"
        cmd = (
            f"rm -f {tmp_idx} && "
            f"GIT_INDEX_FILE={tmp_idx} {git_prefix} read-tree {shlex.quote(base_commit)} && "
            f"GIT_INDEX_FILE={tmp_idx} {git_prefix} add -A -- . "
            "':!*.pyc' ':!**/__pycache__/**' ':!*.egg-info/**' ':!.pytest_cache/**' && "
            f"GIT_INDEX_FILE={tmp_idx} {git_prefix} diff --cached --binary --no-ext-diff --no-color "
            f"{shlex.quote(base_commit)} | base64 -w 0 2>/dev/null || "
            f"(GIT_INDEX_FILE={tmp_idx} {git_prefix} diff --cached --binary --no-ext-diff --no-color "
            f"{shlex.quote(base_commit)} | base64)"
        )
        outcome = _exec(
            session,
            ["sh", "-c", cmd],
            workdir=cenv.workdir,
            env=base_env,
            timeout_sec=30,
            timeout_mode=cenv.timeout_mode,
        )
        _exec(session, ["rm", "-f", tmp_idx], env=base_env, timeout_mode="none")
        if outcome.exit_code != 0:
            return None, None
        encoded = "".join(outcome.stdout.split())
        try:
            raw = base64.b64decode(encoded.encode("ascii")) if encoded else b""
        except Exception:
            return None, None
        return raw, hashlib.sha256(raw).hexdigest()

    def _write_bytes(self, logging_dir: Path | None, filename: str, data: bytes) -> None:
        if logging_dir is None:
            return
        logging_dir.mkdir(parents=True, exist_ok=True)
        (logging_dir / filename).write_bytes(data)

    def _workspace_digest_excluding(
        self,
        session: TmuxSession,
        cenv: ContainerEnv,
        base_env: dict[str, str],
        snapshot: dict[str, Any],
        *,
        exclude_paths: list[str],
        save_patch_path: str | None = None,
    ) -> str | None:
        """Compute deterministic SHA-256 of workspace diff against base_commit excluding given paths."""
        if not snapshot.get("is_git_repo") or not snapshot.get("base_commit"):
            return None
        base_commit = str(snapshot["base_commit"])
        git_prefix = " ".join(shlex.quote(arg) for arg in _GIT_BASE)
        tmp_idx = "/tmp/.cj_spec_chk"
        excludes = [
            "':!*.pyc'",
            "':!**/__pycache__/**'",
            "':!*.egg-info/**'",
            "':!.pytest_cache/**'",
        ]
        for rel in exclude_paths:
            clean = rel.strip().strip("/")
            if clean:
                excludes.append(shlex.quote(f":!{clean}"))
                excludes.append(shlex.quote(f":!{clean}/**"))
        excl_str = " ".join(excludes)
        if save_patch_path:
            cmd = (
                f"rm -f {tmp_idx} {shlex.quote(save_patch_path)} && "
                f"GIT_INDEX_FILE={tmp_idx} {git_prefix} read-tree {shlex.quote(base_commit)} && "
                f"GIT_INDEX_FILE={tmp_idx} {git_prefix} add -A -- . {excl_str} && "
                f"GIT_INDEX_FILE={tmp_idx} {git_prefix} diff --cached --binary --no-ext-diff --no-color "
                f"{shlex.quote(base_commit)} > {shlex.quote(save_patch_path)} && "
                f"(sha256sum {shlex.quote(save_patch_path)} 2>/dev/null | awk '{{print $1}}' || "
                f"python3 -c 'import hashlib,sys; print(hashlib.sha256(open(sys.argv[1],\"rb\").read()).hexdigest())' "
                f"{shlex.quote(save_patch_path)})"
            )
        else:
            cmd = (
                f"rm -f {tmp_idx} && "
                f"GIT_INDEX_FILE={tmp_idx} {git_prefix} read-tree {shlex.quote(base_commit)} && "
                f"GIT_INDEX_FILE={tmp_idx} {git_prefix} add -A -- . {excl_str} && "
                f"GIT_INDEX_FILE={tmp_idx} {git_prefix} diff --cached --binary --no-ext-diff --no-color "
                f"{shlex.quote(base_commit)} | "
                f"(sha256sum 2>/dev/null | awk '{{print $1}}' || "
                f"python3 -c 'import hashlib,sys; print(hashlib.sha256(sys.stdin.buffer.read()).hexdigest())')"
            )
        outcome = _exec(
            session,
            ["sh", "-c", cmd],
            workdir=cenv.workdir,
            env=base_env,
            timeout_sec=30,
            timeout_mode=cenv.timeout_mode,
        )
        _exec(session, ["rm", "-f", tmp_idx], env=base_env, timeout_mode="none")
        if outcome.exit_code != 0:
            return None
        lines = [line.strip() for line in outcome.stdout.splitlines() if line.strip()]
        return lines[-1] if lines else None

    def _cleanup_spec_paths(
        self,
        session: TmuxSession,
        cenv: ContainerEnv,
        base_env: dict[str, str],
        cleanup_paths: list[str],
    ) -> None:
        if not cleanup_paths:
            return
        workdir_norm = posixpath.normpath(cenv.workdir)
        workdir_prefix = workdir_norm.rstrip("/") + "/"
        safe_targets: list[str] = []
        for rel in cleanup_paths:
            abs_target = posixpath.normpath(posixpath.join(workdir_norm, rel))
            if abs_target.startswith(workdir_prefix) and abs_target != workdir_norm:
                safe_targets.append(abs_target)
        if not safe_targets:
            return
        _exec(
            session,
            ["rm", "-rf", *safe_targets],
            workdir=cenv.workdir,
            env=base_env,
            timeout_mode="none",
        )

    def _remove_base_worktree(
        self,
        session: TmuxSession,
        cenv: ContainerEnv,
        base_env: dict[str, str],
    ) -> None:
        git_prefix = " ".join(shlex.quote(arg) for arg in _GIT_BASE)
        cmd = (
            f"{git_prefix} worktree remove --force /tmp/.cj_base_wt >/dev/null 2>&1 || true; "
            "rm -rf /tmp/.cj_base_wt; "
            f"{git_prefix} worktree prune >/dev/null 2>&1 || true"
        )
        _exec(
            session,
            ["sh", "-c", cmd],
            workdir=cenv.workdir,
            env=base_env,
            timeout_mode="none",
        )

    def _run_spec_oracle_verify(
        self,
        session: TmuxSession,
        cenv: ContainerEnv,
        base_env: dict[str, str],
        *,
        target_abs: str,
        spec_abs: str,
        spec_relpath: str,
        project_dir: str,
        language: str,
        logging_dir: Path | None,
        log_name: str,
    ) -> tuple[dict[str, Any] | None, str | None, bool, str]:
        verify_env = dict(base_env)
        verify_env["COURT_JESTER_VERIFY_PYTHON_TIMEOUT_SECONDS"] = "15"
        verify_env["COURT_JESTER_VERIFY_TYPESCRIPT_TIMEOUT_SECONDS"] = "25"

        cmd = [
            "/usr/local/bin/court-jester",
            "verify",
            "--tests-only",
            "--file",
            target_abs,
            "--language",
            language,
            "--test-file",
            spec_abs,
            "--project-dir",
            project_dir,
            "--report-level",
            "minimal",
        ]
        if self.verify_network_policy == "allow":
            cmd.extend(["--network", "allow"])

        outcome = _exec(
            session,
            cmd,
            workdir=project_dir,
            env=verify_env,
            timeout_sec=self.verify_timeout_sec,
            timeout_mode=cenv.timeout_mode,
        )
        parsed = _parse_json_object(outcome.stdout)
        if logging_dir is not None:
            if parsed is not None:
                self._write_json(logging_dir, f"{log_name}.json", parsed)
            else:
                self._write_json(
                    logging_dir,
                    f"{log_name}.json",
                    {
                        "parse_error": True,
                        "spec_relpath": spec_relpath,
                        "exit_code": outcome.exit_code,
                        "timed_out": outcome.timed_out,
                        "stdout_tail": self._redact(outcome.stdout[-2000:]),
                        "stderr_tail": self._redact(outcome.stderr[-2000:]),
                    },
                )
        verdict, has_assertion_failure, failure_summary = extract_spec_test_outcome(
            parsed, spec_relpath=spec_relpath
        )
        return parsed, verdict, has_assertion_failure, failure_summary

    def _run_spec_oracle_phase(
        self,
        session: TmuxSession,
        cenv: ContainerEnv,
        base_env: dict[str, str],
        snapshot: dict[str, Any],
        *,
        instruction: str,
        eligible_round1: list[tuple[str, str, bool]],
        all_changed: list[str],
        remaining_budget_sec: float,
        cleanup_margin_sec: float,
        logging_dir: Path | None,
    ) -> dict[str, Any]:
        """Synthesize an issue-derived spec test and validate it against Attempt 0 and base commit."""
        started = time.monotonic()
        result: dict[str, Any] = {
            "should_repair": False,
            "decision": "spec_skipped",
            "spec_relpath": None,
            "cleanup_paths": [],
            "target_abs": None,
            "spec_abs": None,
            "spec_code": "",
            "attempt0_verdict": None,
            "base_verdict": None,
            "failure_summary": "",
            "codex": None,
            "duration_ms": 0,
        }

        python_eligible = [item for item in eligible_round1 if item[1] == "python"]
        if not python_eligible:
            result["decision"] = "spec_unsupported_language"
            result["duration_ms"] = int(round((time.monotonic() - started) * 1000))
            return result
        if not snapshot.get("is_git_repo") or not snapshot.get("base_commit"):
            result["decision"] = "spec_non_git_repo"
            result["duration_ms"] = int(round((time.monotonic() - started) * 1000))
            return result

        # Probe repo-native runner markers inside workspace
        probe = _exec(
            session,
            [
                "sh",
                "-c",
                'if [ -f tests/runtests.py ]; then echo "DJANGO"; fi; '
                'if [ -f bin/test ] && [ -d sympy ]; then echo "SYMPY"; fi',
            ],
            workdir=cenv.workdir,
            env=base_env,
            timeout_sec=10,
            timeout_mode=cenv.timeout_mode,
        )
        probe_lines = {line.strip() for line in probe.stdout.splitlines() if line.strip()}
        has_django = "DJANGO" in probe_lines
        has_sympy = "SYMPY" in probe_lines

        spec_relpath, cleanup_paths = choose_spec_oracle_relpath(
            has_django_runtests=has_django,
            has_sympy_bin_test=has_sympy,
        )
        spec_abs = posixpath.normpath(posixpath.join(cenv.workdir, spec_relpath))
        result["spec_relpath"] = spec_relpath
        result["cleanup_paths"] = cleanup_paths
        result["spec_abs"] = spec_abs

        # Save pre-spec workspace snapshot/digest to enforce workspace purity during spec synthesis
        pre_spec_patch = "/tmp/.cj_pre_spec.patch"
        pre_digest = self._workspace_digest_excluding(
            session,
            cenv,
            base_env,
            snapshot,
            exclude_paths=cleanup_paths,
            save_patch_path=pre_spec_patch,
        )

        # 1. Synthesize adversarial spec test strictly from issue instruction + workspace APIs
        synth_prompt = build_spec_oracle_prompt(
            instruction=instruction,
            spec_relpath=spec_relpath,
            changed_files=all_changed,
            has_django_runtests=has_django,
            has_sympy_bin_test=has_sympy,
        )
        synth_timeout = min(
            self.spec_oracle_timeout_sec,
            max(15.0, remaining_budget_sec - cleanup_margin_sec),
        )
        codex_res = self._run_codex_exec(
            session,
            cenv,
            base_env,
            prompt=synth_prompt,
            timeout_sec=synth_timeout,
            logging_dir=logging_dir,
            log_prefix="spec_oracle",
        )
        result["codex"] = codex_res

        # 2. Enforce workspace purity: spec synthesis must NOT modify any non-spec repository files
        post_digest = self._workspace_digest_excluding(
            session,
            cenv,
            base_env,
            snapshot,
            exclude_paths=cleanup_paths,
            save_patch_path=None,
        )
        if pre_digest is not None and post_digest is not None and post_digest != pre_digest:
            base_commit = str(snapshot["base_commit"])
            git_prefix = " ".join(shlex.quote(arg) for arg in _GIT_BASE)
            restore_cmd = (
                f"{git_prefix} reset --hard {shlex.quote(base_commit)} >/dev/null 2>&1 && "
                f"{git_prefix} clean -fd >/dev/null 2>&1 && "
                f"if [ -s {shlex.quote(pre_spec_patch)} ]; then "
                f"{git_prefix} apply --binary {shlex.quote(pre_spec_patch)}; fi"
            )
            _exec(
                session,
                ["sh", "-c", restore_cmd],
                workdir=cenv.workdir,
                env=base_env,
                timeout_sec=30,
                timeout_mode=cenv.timeout_mode,
            )
            self._cleanup_spec_paths(session, cenv, base_env, cleanup_paths)
            _exec(session, ["rm", "-f", pre_spec_patch], env=base_env, timeout_mode="none")
            result["decision"] = "spec_modified_workspace"
            result["duration_ms"] = int(round((time.monotonic() - started) * 1000))
            return result
        _exec(session, ["rm", "-f", pre_spec_patch], env=base_env, timeout_mode="none")

        if codex_res["timed_out"]:
            self._cleanup_spec_paths(session, cenv, base_env, cleanup_paths)
            result["decision"] = "spec_synthesis_timeout"
            result["duration_ms"] = int(round((time.monotonic() - started) * 1000))
            return result

        # 3. Verify spec file was created and capture source for audit + repair prompt
        read_spec = _exec(
            session,
            ["sh", "-c", f"if [ -s {shlex.quote(spec_abs)} ]; then cat {shlex.quote(spec_abs)}; else exit 1; fi"],
            workdir=cenv.workdir,
            env=base_env,
            timeout_sec=10,
            timeout_mode=cenv.timeout_mode,
        )
        if read_spec.exit_code != 0 or not read_spec.stdout.strip():
            self._cleanup_spec_paths(session, cenv, base_env, cleanup_paths)
            result["decision"] = "spec_not_created"
            result["duration_ms"] = int(round((time.monotonic() - started) * 1000))
            return result

        spec_code = read_spec.stdout
        result["spec_code"] = spec_code
        self._write_log(logging_dir, "spec_oracle_test.py", spec_code)

        # Ensure Django package marker exists if running under tests/runtests.py
        if has_django:
            init_abs = posixpath.normpath(
                posixpath.join(cenv.workdir, "tests/cj_spec_oracle/__init__.py")
            )
            _exec(
                session,
                ["sh", "-c", f"mkdir -p {shlex.quote(posixpath.dirname(init_abs))} && touch {shlex.quote(init_abs)}"],
                workdir=cenv.workdir,
                env=base_env,
                timeout_mode="none",
            )

        # Pick primary Python target (prefer pre-existing file so base worktree has the same file)
        existing_py = [item for item in python_eligible if item[2]]
        target_relpath, target_lang, target_existed = (
            existing_py[0] if existing_py else python_eligible[0]
        )
        target_abs = posixpath.normpath(posixpath.join(cenv.workdir, target_relpath))
        result["target_abs"] = target_abs

        # 4. Run court-jester verify --tests-only on Attempt 0
        _, a0_verdict, a0_assert_fail, a0_summary = self._run_spec_oracle_verify(
            session,
            cenv,
            base_env,
            target_abs=target_abs,
            spec_abs=spec_abs,
            spec_relpath=spec_relpath,
            project_dir=cenv.workdir,
            language=target_lang,
            logging_dir=logging_dir,
            log_name="spec_oracle_attempt0",
        )
        result["attempt0_verdict"] = a0_verdict
        result["failure_summary"] = a0_summary

        # 5. Only run base-commit validation when Attempt 0 failed with a concrete assertion failure
        base_verdict: str | None = None
        base_assert_fail = False
        if a0_verdict == "fail" and a0_assert_fail:
            base_commit = str(snapshot["base_commit"])
            git_prefix = " ".join(shlex.quote(arg) for arg in _GIT_BASE)
            wt_root = "/tmp/.cj_base_wt"
            wt_spec_abs = posixpath.normpath(posixpath.join(wt_root, spec_relpath))
            wt_spec_dir = posixpath.dirname(wt_spec_abs)
            wt_target_abs = posixpath.normpath(
                posixpath.join(wt_root, target_relpath if target_existed else spec_relpath)
            )
            setup_parts = [
                f"{git_prefix} worktree remove --force {wt_root} >/dev/null 2>&1 || true",
                f"rm -rf {wt_root}",
                f"{git_prefix} worktree add --detach {wt_root} {shlex.quote(base_commit)}",
                f"mkdir -p {shlex.quote(wt_spec_dir)}",
                f"cp {shlex.quote(spec_abs)} {shlex.quote(wt_spec_abs)}",
            ]
            if has_django:
                setup_parts.append(f"touch {shlex.quote(posixpath.join(wt_spec_dir, '__init__.py'))}")
            try:
                wt_setup = _exec(
                    session,
                    ["sh", "-c", " && ".join(setup_parts)],
                    workdir=cenv.workdir,
                    env=base_env,
                    timeout_sec=30,
                    timeout_mode=cenv.timeout_mode,
                )
                if wt_setup.exit_code == 0:
                    _, base_verdict, base_assert_fail, _ = self._run_spec_oracle_verify(
                        session,
                        cenv,
                        base_env,
                        target_abs=wt_target_abs,
                        spec_abs=wt_spec_abs,
                        spec_relpath=spec_relpath,
                        project_dir=wt_root,
                        language=target_lang,
                        logging_dir=logging_dir,
                        log_name="spec_oracle_base",
                    )
            finally:
                self._remove_base_worktree(session, cenv, base_env)

        result["base_verdict"] = base_verdict
        should_repair, decision = decide_spec_oracle_action(
            attempt0_verdict=a0_verdict,
            attempt0_has_assertion_failure=a0_assert_fail,
            base_verdict=base_verdict,
            base_has_assertion_failure=base_assert_fail,
        )
        result["should_repair"] = should_repair
        result["decision"] = decision
        if not should_repair:
            self._cleanup_spec_paths(session, cenv, base_env, cleanup_paths)
        result["duration_ms"] = int(round((time.monotonic() - started) * 1000))
        return result

    def _cleanup_auth_and_temp(
        self,
        session: TmuxSession,
        container_home: str,
        *,
        workdir: str = "",
        spec_cleanup_paths: list[str] | None = None,
    ) -> bool:
        codex_dir = posixpath.normpath(posixpath.join(container_home, ".codex"))
        auth_file = posixpath.join(codex_dir, "auth.json")
        extra_paths: list[str] = [
            "/tmp/.cj_diff_*.patch",
            "/tmp/.cj_patch_idx",
            "/tmp/.cj_spec_chk",
            "/tmp/.cj_pre_spec.patch",
            "/tmp/.cj_base_wt",
        ]
        if workdir and spec_cleanup_paths:
            workdir_norm = posixpath.normpath(workdir)
            workdir_prefix = workdir_norm.rstrip("/") + "/"
            for rel in spec_cleanup_paths:
                abs_target = posixpath.normpath(posixpath.join(workdir_norm, rel))
                if abs_target.startswith(workdir_prefix) and abs_target != workdir_norm:
                    extra_paths.append(shlex.quote(abs_target))
        cleanup_cmd = (
            f"rm -rf {shlex.quote(auth_file)} {shlex.quote(codex_dir)} "
            f"{shlex.quote(_PRE_SNAPSHOT_DIR)} " + " ".join(extra_paths)
        )
        _exec(session, ["sh", "-c", cleanup_cmd], timeout_mode="none")
        verify_cmd = f"[ ! -e {shlex.quote(auth_file)} ]"
        check = _exec(session, ["sh", "-c", verify_cmd], timeout_mode="none")
        if check.exit_code != 0:
            _exec(session, ["sh", "-c", cleanup_cmd], timeout_mode="none", user="0")
            check = _exec(
                session, ["sh", "-c", verify_cmd], timeout_mode="none", user="0"
            )
        return check.exit_code == 0

    def perform_task(
        self,
        instruction: str,
        session: TmuxSession,
        logging_dir: Path | None = None,
    ) -> AgentResult:
        overall_start = time.monotonic()
        timings_ms: dict[str, int] = {
            "env_discovery_ms": 0,
            "binary_install_ms": 0,
            "snapshot_ms": 0,
            "attempt0_ms": 0,
            "verify_round1_ms": 0,
            "spec_oracle_ms": 0,
            "attempt1_ms": 0,
            "verify_round2_ms": 0,
            "cleanup_ms": 0,
            "total_ms": 0,
        }
        telemetry: dict[str, Any] = {
            "schema_version": 1,
            "agent_name": self.name(),
            "policy": self.policy,
            "model_name": self.model_name,
            "reasoning_effort": self.reasoning_effort,
            "verify_network_policy": self.verify_network_policy,
            "spec_oracle": self.spec_oracle,
            "spec_oracle_decision": None,
            "spec_oracle_relpath": None,
            "spec_oracle_attempt0_verdict": None,
            "spec_oracle_base_verdict": None,
            "spec_oracle_final_verdict": None,
            "spec_oracle_triggered": False,
            "repaired_after_spec_oracle": False,
            "container_arch": "unknown",
            "container_workdir": "",
            "container_is_git_repo": False,
            "base_commit": None,
            "codex_binary_sha256": None,
            "codex_code_mode_host_installed": False,
            "published_binary_compatible": None,
            "published_binary_probe_stderr": "",
            "cj_binary_provenance": "not_installed",
            "cj_binary_sha256": None,
            "cj_version": None,
            "court_jester_applicable": False,
            "changed_files_all": [],
            "changed_source_files_eligible": [],
            "changed_files_checked": [],
            "court_jester_changed_files_checked": [],
            "court_jester_verify_failures": 0,
            "court_jester_verify_failures_final": 0,
            "court_jester_repair_attempts": 0,
            "repair_trigger": None,
            "repaired_after_verify_failure": False,
            "court_jester_blocked_final": False,
            "test_quality_mutants": self.test_quality_mutants,
            "repair_on_survived_mutants": self.repair_on_survived_mutants,
            "survived_mutants": [],
            "survived_mutants_count": 0,
            "survived_mutants_final": [],
            "survived_mutants_count_final": 0,
            "mutants_reduced_after_hardening": False,
            "save_attempt0_patch": self.save_attempt0_patch,
            "attempt0_patch_sha256": None,
            "attempt0_patch_bytes": None,
            "final_patch_sha256": None,
            "final_patch_bytes": None,
            "repair_changed_workspace": None,
            "verify_infra_error": False,
            "verify_round1": [],
            "verify_round2": [],
            "attempt0": None,
            "attempt1": None,
            "tokens": {
                "attempt0_input": 0,
                "attempt0_output": 0,
                "spec_oracle_input": 0,
                "spec_oracle_output": 0,
                "attempt1_input": 0,
                "attempt1_output": 0,
                "total_input_tokens": 0,
                "total_output_tokens": 0,
            },
            "timings_ms": timings_ms,
            "auth_cleaned": True,
            "agent_error": None,
            "failure_mode": FailureMode.NONE.value,
        }

        total_input_tokens = 0
        total_output_tokens = 0
        failure_mode = FailureMode.NONE
        container_home = "/root"
        container_workdir = ""
        active_spec_cleanup_paths: list[str] = []
        auth_copied = False

        try:
            # 1. Discover container environment
            t0 = time.monotonic()
            cenv = self._discover_container_env(session)
            timings_ms["env_discovery_ms"] = int(round((time.monotonic() - t0) * 1000))
            container_home = cenv.home
            container_workdir = cenv.workdir
            telemetry["container_arch"] = cenv.arch
            telemetry["container_workdir"] = cenv.workdir
            codex_home_dir = posixpath.normpath(posixpath.join(cenv.home, ".codex"))
            base_env = {
                "PATH": cenv.path,
                "HOME": cenv.home,
                "CODEX_HOME": codex_home_dir,
            }

            # 2. Install codex (+ codex-code-mode-host) and optional court-jester
            t1 = time.monotonic()
            codex_sha, host_installed = self._install_codex_binaries(session, cenv.arch)
            telemetry["codex_binary_sha256"] = codex_sha
            telemetry["codex_code_mode_host_installed"] = host_installed

            cj_available = False
            if self.policy == "repair-loop":
                cj_info = self._install_court_jester_binary(session, cenv.arch, base_env)
                cj_available = bool(cj_info["available"])
                telemetry["published_binary_compatible"] = cj_info[
                    "published_binary_compatible"
                ]
                telemetry["published_binary_probe_stderr"] = cj_info[
                    "published_binary_probe_stderr"
                ]
                telemetry["cj_binary_provenance"] = cj_info["cj_binary_provenance"]
                telemetry["cj_binary_sha256"] = cj_info["cj_binary_sha256"]
                telemetry["cj_version"] = cj_info["cj_version"]
                if not cj_available:
                    telemetry["verify_infra_error"] = True
            timings_ms["binary_install_ms"] = int(round((time.monotonic() - t1) * 1000))

            # 3. Snapshot pre-edit workspace state (NEVER inspects /tests)
            t2 = time.monotonic()
            snapshot = self._snapshot_workspace(session, cenv, base_env)
            timings_ms["snapshot_ms"] = int(round((time.monotonic() - t2) * 1000))
            telemetry["container_is_git_repo"] = bool(snapshot["is_git_repo"])
            telemetry["base_commit"] = snapshot["base_commit"]

            # 4. Copy auth.json INSIDE the cleanup try/finally so partial failures still clean auth
            internal_budget_sec = (
                self.attempt0_timeout_sec
                + self.repair_timeout_sec
                + max(90.0, self.verify_timeout_sec * 3.0)
                + (
                    self.spec_oracle_timeout_sec + max(60.0, self.verify_timeout_sec * 2.0)
                    if self.spec_oracle
                    else 0.0
                )
            )
            cleanup_margin_sec = 15.0

            def _remaining_budget_sec() -> float:
                return internal_budget_sec - (time.monotonic() - overall_start)

            telemetry["auth_cleaned"] = False
            auth_copied = True
            try:
                self._install_auth(session, cenv)

                # 5. Attempt 0 (all 3 policies)
                attempt0 = self._run_codex_exec(
                    session,
                    cenv,
                    base_env,
                    prompt=instruction,
                    timeout_sec=self.attempt0_timeout_sec,
                    logging_dir=logging_dir,
                    log_prefix="attempt0",
                )
                telemetry["attempt0"] = attempt0
                timings_ms["attempt0_ms"] = attempt0["duration_ms"]
                total_input_tokens += attempt0["input_tokens"]
                total_output_tokens += attempt0["output_tokens"]
                telemetry["tokens"]["attempt0_input"] = attempt0["input_tokens"]
                telemetry["tokens"]["attempt0_output"] = attempt0["output_tokens"]

                attempt0_fatal_crash = (
                    not attempt0["timed_out"]
                    and attempt0["exit_code"] != 0
                    and attempt0["input_tokens"] == 0
                    and attempt0["output_tokens"] == 0
                )
                if attempt0["timed_out"]:
                    failure_mode = FailureMode.AGENT_TIMEOUT
                    telemetry["agent_error"] = attempt0["error"]
                elif attempt0_fatal_crash:
                    failure_mode = FailureMode.UNKNOWN_AGENT_ERROR
                    telemetry["agent_error"] = attempt0["error"]
                elif attempt0["error"]:
                    telemetry["agent_error"] = attempt0["error"]

                can_continue = not attempt0["timed_out"] and not attempt0_fatal_crash

                attempt0_patch_sha: str | None = None
                if self.save_attempt0_patch:
                    patch_bytes, attempt0_patch_sha = self._capture_workspace_patch(
                        session, cenv, base_env, snapshot
                    )
                    if patch_bytes is not None and attempt0_patch_sha is not None:
                        self._write_bytes(logging_dir, "attempt0.patch", patch_bytes)
                        telemetry["attempt0_patch_sha256"] = attempt0_patch_sha
                        telemetry["attempt0_patch_bytes"] = len(patch_bytes)
                        telemetry["final_patch_sha256"] = attempt0_patch_sha
                        telemetry["final_patch_bytes"] = len(patch_bytes)
                        telemetry["repair_changed_workspace"] = False

                # 6. Policy branch
                if (
                    self.policy == "retry-once-no-verify"
                    and can_continue
                    and _remaining_budget_sec() > cleanup_margin_sec
                ):
                    retry_prompt = f"{RETRY_REFINEMENT_PROMPT_PREFIX}{instruction}"
                    retry_timeout = min(
                        self.repair_timeout_sec,
                        max(10.0, _remaining_budget_sec() - cleanup_margin_sec),
                    )
                    attempt1 = self._run_codex_exec(
                        session,
                        cenv,
                        base_env,
                        prompt=retry_prompt,
                        timeout_sec=retry_timeout,
                        logging_dir=logging_dir,
                        log_prefix="retry",
                    )
                    telemetry["attempt1"] = attempt1
                    timings_ms["attempt1_ms"] = attempt1["duration_ms"]
                    total_input_tokens += attempt1["input_tokens"]
                    total_output_tokens += attempt1["output_tokens"]
                    telemetry["tokens"]["attempt1_input"] = attempt1["input_tokens"]
                    telemetry["tokens"]["attempt1_output"] = attempt1["output_tokens"]
                    if attempt1["timed_out"]:
                        failure_mode = FailureMode.AGENT_TIMEOUT
                        telemetry["agent_error"] = attempt1["error"]

                elif self.policy == "repair-loop" and can_continue:
                    all_changed, eligible_round1 = self._detect_changed_files(
                        session, cenv, base_env, snapshot
                    )
                    checked_round1 = [
                        rel for rel, _, _ in eligible_round1[: self.max_verify_files]
                    ]
                    telemetry["changed_files_all"] = all_changed
                    telemetry["changed_source_files_eligible"] = [
                        rel for rel, _, _ in eligible_round1
                    ]
                    telemetry["changed_files_checked"] = checked_round1
                    telemetry["court_jester_changed_files_checked"] = checked_round1
                    telemetry["court_jester_applicable"] = len(checked_round1) > 0

                    if (
                        checked_round1
                        and cj_available
                        and _remaining_budget_sec() > cleanup_margin_sec
                    ):
                        tv1 = time.monotonic()
                        round1_summaries, round1_feedback_items = self._run_verify_round(
                            session,
                            cenv,
                            base_env,
                            snapshot,
                            eligible_files=eligible_round1,
                            all_changed=all_changed,
                            round_num=1,
                            logging_dir=logging_dir,
                        )
                        timings_ms["verify_round1_ms"] = int(
                            round((time.monotonic() - tv1) * 1000)
                        )
                        telemetry["verify_round1"] = round1_summaries

                        round1_fail_count = sum(
                            1 for s in round1_summaries if s.get("verdict") == "fail"
                        )
                        round1_infra_errors = sum(
                            1 for s in round1_summaries if s.get("tool_error") is not None
                        )
                        round1_survived = [
                            mutant
                            for s in round1_summaries
                            for mutant in (s.get("survived_mutants") or [])
                        ]
                        round1_survived_count = sum(
                            int(s.get("survived_mutants_count") or 0)
                            for s in round1_summaries
                        )
                        telemetry["court_jester_verify_failures"] = round1_fail_count
                        telemetry["court_jester_verify_failures_final"] = (
                            round1_fail_count
                        )
                        telemetry["court_jester_blocked_final"] = round1_fail_count > 0
                        telemetry["survived_mutants"] = round1_survived
                        telemetry["survived_mutants_count"] = round1_survived_count
                        telemetry["survived_mutants_final"] = list(round1_survived)
                        telemetry["survived_mutants_count_final"] = round1_survived_count
                        if round1_infra_errors > 0:
                            telemetry["verify_infra_error"] = True

                        # Trigger repair on concrete verdict == "fail", or (strictly opt-in)
                        # when tests pass yet behavior-sensitive mutants survive.
                        failing_feedback_items = [
                            item
                            for item in round1_feedback_items
                            if report_verdict(item.get("response")) == "fail"
                        ]
                        survived_mutant_paths = {
                            str(s["path"])
                            for s in round1_summaries
                            if int(s.get("survived_mutants_count") or 0) > 0
                            and s.get("stage_statuses", {}).get("test") == "passed"
                            and s.get("path")
                        }
                        survived_feedback_items = [
                            item
                            for item in round1_feedback_items
                            if str(item.get("path") or "") in survived_mutant_paths
                        ]

                        repair_prompt: str | None = None
                        repair_trigger: str | None = None
                        spec_oracle_state: dict[str, Any] | None = None

                        if (
                            round1_fail_count > 0
                            and failing_feedback_items
                            and _remaining_budget_sec() > cleanup_margin_sec
                        ):
                            compact_feedback = format_verify_feedback(
                                failing_feedback_items,
                                workspace=Path(cenv.workdir),
                                task=None,
                                include_first_party_checklist=False,
                            )
                            repair_prompt = (
                                f"Original task:\n{instruction}\n\n"
                                "Automated verification feedback after your previous edit:\n"
                                f"{compact_feedback}\n\n"
                                "Fix the reported verification failures while ensuring "
                                "all original task requirements remain satisfied."
                            )
                            repair_trigger = "verify_failure"
                        else:
                            # Optional Issue-Derived Spec-Contract Oracle audit when Round 1 passed
                            if (
                                round1_fail_count == 0
                                and self.spec_oracle
                                and _remaining_budget_sec() > cleanup_margin_sec
                            ):
                                spec_oracle_state = self._run_spec_oracle_phase(
                                    session,
                                    cenv,
                                    base_env,
                                    snapshot,
                                    instruction=instruction,
                                    eligible_round1=eligible_round1,
                                    all_changed=all_changed,
                                    remaining_budget_sec=_remaining_budget_sec(),
                                    cleanup_margin_sec=cleanup_margin_sec,
                                    logging_dir=logging_dir,
                                )
                                timings_ms["spec_oracle_ms"] = spec_oracle_state["duration_ms"]
                                telemetry["spec_oracle_decision"] = spec_oracle_state["decision"]
                                telemetry["spec_oracle_relpath"] = spec_oracle_state["spec_relpath"]
                                telemetry["spec_oracle_attempt0_verdict"] = spec_oracle_state[
                                    "attempt0_verdict"
                                ]
                                telemetry["spec_oracle_base_verdict"] = spec_oracle_state[
                                    "base_verdict"
                                ]
                                spec_codex = spec_oracle_state.get("codex")
                                if isinstance(spec_codex, dict):
                                    s_in = int(spec_codex.get("input_tokens") or 0)
                                    s_out = int(spec_codex.get("output_tokens") or 0)
                                    total_input_tokens += s_in
                                    total_output_tokens += s_out
                                    telemetry["tokens"]["spec_oracle_input"] = s_in
                                    telemetry["tokens"]["spec_oracle_output"] = s_out
                                if (
                                    spec_oracle_state["should_repair"]
                                    and _remaining_budget_sec() > cleanup_margin_sec
                                ):
                                    active_spec_cleanup_paths = list(
                                        spec_oracle_state["cleanup_paths"]
                                    )
                                    extra_feedback = ""
                                    if (
                                        self.test_quality_mutants > 0
                                        and survived_feedback_items
                                    ):
                                        extra_feedback = format_test_quality_feedback(
                                            survived_feedback_items,
                                            workspace=Path(cenv.workdir),
                                        )
                                    repair_prompt = format_spec_oracle_repair_prompt(
                                        instruction=instruction,
                                        spec_relpath=str(spec_oracle_state["spec_relpath"]),
                                        spec_code=str(spec_oracle_state["spec_code"]),
                                        failure_summary=str(spec_oracle_state["failure_summary"]),
                                        decision_reason=str(spec_oracle_state["decision"]),
                                        extra_verify_feedback=extra_feedback,
                                    )
                                    repair_trigger = "spec_oracle"
                                    telemetry["spec_oracle_triggered"] = True
                                elif spec_oracle_state["cleanup_paths"]:
                                    # Budget exhausted before repair could launch; remove temp spec immediately
                                    self._cleanup_spec_paths(
                                        session,
                                        cenv,
                                        base_env,
                                        spec_oracle_state["cleanup_paths"],
                                    )

                            if (
                                repair_prompt is None
                                and round1_fail_count == 0
                                and self.test_quality_mutants > 0
                                and self.repair_on_survived_mutants
                                and survived_feedback_items
                                and _remaining_budget_sec() > cleanup_margin_sec
                            ):
                                mutant_feedback = format_test_quality_feedback(
                                    survived_feedback_items,
                                    workspace=Path(cenv.workdir),
                                )
                                repair_prompt = (
                                    f"Original task:\n{instruction}\n\n"
                                    "Automated test-quality mutation feedback after your previous edit:\n"
                                    f"{mutant_feedback}\n\n"
                                    "Strengthen your tests (and fix any uncovered implementation edge case) "
                                    "so the surviving mutants are killed while keeping all original task "
                                    "requirements satisfied."
                                )
                                repair_trigger = "survived_mutants"

                        if repair_prompt is not None and repair_trigger is not None:
                            telemetry["court_jester_repair_attempts"] = 1
                            telemetry["repair_trigger"] = repair_trigger
                            repair_timeout = min(
                                self.repair_timeout_sec,
                                max(10.0, _remaining_budget_sec() - cleanup_margin_sec),
                            )
                            try:
                                attempt1 = self._run_codex_exec(
                                    session,
                                    cenv,
                                    base_env,
                                    prompt=repair_prompt,
                                    timeout_sec=repair_timeout,
                                    logging_dir=logging_dir,
                                    log_prefix="repair",
                                )
                                telemetry["attempt1"] = attempt1
                                timings_ms["attempt1_ms"] = attempt1["duration_ms"]
                                total_input_tokens += attempt1["input_tokens"]
                                total_output_tokens += attempt1["output_tokens"]
                                telemetry["tokens"]["attempt1_input"] = attempt1[
                                    "input_tokens"
                                ]
                                telemetry["tokens"]["attempt1_output"] = attempt1[
                                    "output_tokens"
                                ]
                                if (
                                    repair_trigger == "spec_oracle"
                                    and spec_oracle_state is not None
                                    and not attempt1["timed_out"]
                                    and _remaining_budget_sec() > cleanup_margin_sec
                                ):
                                    _, final_spec_verdict, _, _ = self._run_spec_oracle_verify(
                                        session,
                                        cenv,
                                        base_env,
                                        target_abs=str(spec_oracle_state["target_abs"]),
                                        spec_abs=str(spec_oracle_state["spec_abs"]),
                                        spec_relpath=str(spec_oracle_state["spec_relpath"]),
                                        project_dir=cenv.workdir,
                                        language="python",
                                        logging_dir=logging_dir,
                                        log_name="spec_oracle_final",
                                    )
                                    telemetry["spec_oracle_final_verdict"] = final_spec_verdict
                                    telemetry["repaired_after_spec_oracle"] = (
                                        final_spec_verdict == "pass"
                                    )
                            finally:
                                # Always remove temporary spec test BEFORE Round 2 verify and final.patch capture
                                if active_spec_cleanup_paths:
                                    self._cleanup_spec_paths(
                                        session, cenv, base_env, active_spec_cleanup_paths
                                    )
                                    active_spec_cleanup_paths = []

                            if attempt1["timed_out"]:
                                failure_mode = FailureMode.AGENT_TIMEOUT
                                telemetry["agent_error"] = attempt1["error"]
                            elif _remaining_budget_sec() > cleanup_margin_sec:
                                # Re-verify after repair, prioritizing Round-1 failing/mutant files first
                                tv2 = time.monotonic()
                                all_changed_round2, eligible_round2 = (
                                    self._detect_changed_files(
                                        session, cenv, base_env, snapshot
                                    )
                                )
                                round1_priority_rels = {
                                    str(s["relpath"])
                                    for s in round1_summaries
                                    if (
                                        s.get("verdict") == "fail"
                                        or int(s.get("survived_mutants_count") or 0) > 0
                                    )
                                    and s.get("relpath")
                                }
                                prioritized_round2 = sorted(
                                    eligible_round2,
                                    key=lambda item: (
                                        0 if item[0] in round1_priority_rels else 1,
                                        item[0],
                                    ),
                                )
                                round2_summaries, _ = self._run_verify_round(
                                    session,
                                    cenv,
                                    base_env,
                                    snapshot,
                                    eligible_files=prioritized_round2,
                                    all_changed=all_changed_round2,
                                    round_num=2,
                                    logging_dir=logging_dir,
                                )
                                timings_ms["verify_round2_ms"] = int(
                                    round((time.monotonic() - tv2) * 1000)
                                )
                                telemetry["verify_round2"] = round2_summaries

                                round2_fail_count = sum(
                                    1
                                    for s in round2_summaries
                                    if s.get("verdict") == "fail"
                                )
                                round2_infra_errors = sum(
                                    1
                                    for s in round2_summaries
                                    if s.get("tool_error") is not None
                                )
                                round2_survived = [
                                    mutant
                                    for s in round2_summaries
                                    for mutant in (s.get("survived_mutants") or [])
                                ]
                                round2_survived_count = sum(
                                    int(s.get("survived_mutants_count") or 0)
                                    for s in round2_summaries
                                )
                                telemetry["court_jester_verify_failures_final"] = (
                                    round2_fail_count
                                )
                                telemetry["court_jester_blocked_final"] = (
                                    round2_fail_count > 0
                                )
                                telemetry["survived_mutants_final"] = round2_survived
                                telemetry["survived_mutants_count_final"] = (
                                    round2_survived_count
                                )
                                if round2_infra_errors > 0:
                                    telemetry["verify_infra_error"] = True
                                if repair_trigger == "verify_failure":
                                    telemetry["repaired_after_verify_failure"] = (
                                        round2_fail_count == 0 and round2_infra_errors == 0
                                    )
                                if repair_trigger == "survived_mutants":
                                    telemetry["mutants_reduced_after_hardening"] = (
                                        round2_fail_count == 0
                                        and round2_survived_count < round1_survived_count
                                    )
                            if self.save_attempt0_patch:
                                final_bytes, final_sha = self._capture_workspace_patch(
                                    session, cenv, base_env, snapshot
                                )
                                if final_bytes is not None and final_sha is not None:
                                    self._write_bytes(logging_dir, "final.patch", final_bytes)
                                    telemetry["final_patch_sha256"] = final_sha
                                    telemetry["final_patch_bytes"] = len(final_bytes)
                                    if attempt0_patch_sha is not None:
                                        telemetry["repair_changed_workspace"] = (
                                            final_sha != attempt0_patch_sha
                                        )
            finally:
                # CRITICAL SECURITY INVARIANT: unconditionally delete auth & temp artifacts
                tc = time.monotonic()
                try:
                    telemetry["auth_cleaned"] = self._cleanup_auth_and_temp(
                        session,
                        container_home,
                        workdir=container_workdir,
                        spec_cleanup_paths=active_spec_cleanup_paths,
                    )
                except Exception:
                    telemetry["auth_cleaned"] = False
                timings_ms["cleanup_ms"] = int(round((time.monotonic() - tc) * 1000))

        except FileNotFoundError as exc:
            failure_mode = FailureMode.AGENT_INSTALLATION_FAILED
            telemetry["agent_error"] = self._redact(str(exc))
            if not auth_copied:
                # Still ensure temp snapshot is cleaned if created
                try:
                    _exec(
                        session,
                        ["rm", "-rf", _PRE_SNAPSHOT_DIR],
                        timeout_mode="none",
                    )
                except Exception:
                    pass
        except Exception as exc:
            failure_mode = FailureMode.UNKNOWN_AGENT_ERROR
            telemetry["agent_error"] = self._redact(f"{type(exc).__name__}: {exc}")
        finally:
            telemetry["tokens"]["total_input_tokens"] = total_input_tokens
            telemetry["tokens"]["total_output_tokens"] = total_output_tokens
            telemetry["failure_mode"] = failure_mode.value
            timings_ms["total_ms"] = int(
                round((time.monotonic() - overall_start) * 1000)
            )
            try:
                self._write_json(logging_dir, "cj_telemetry.json", telemetry)
            except Exception:
                pass

        return AgentResult(
            total_input_tokens=total_input_tokens,
            total_output_tokens=total_output_tokens,
            failure_mode=failure_mode,
        )


class PatchReplayAgent(BaseAgent):
    """Deterministic Terminal-Bench BaseAgent that replays a saved git patch for paired grading.

    Used in paired Attempt-0 fork evaluation: after `CourtJesterCodexAgent` saves
    `attempt0.patch` and runs verify+repair (`final.patch`), `PatchReplayAgent`
    replays `attempt0.patch` into a fresh container of the same task image so the
    official Terminal-Bench test harness grades Attempt 0 cleanly with 0 LLM tokens.
    """

    @staticmethod
    def name() -> str:
        return "court-jester-patch-replay"

    def __init__(
        self,
        patch_path: str | Path,
        policy: str = "baseline",
        source_run_id: str = "",
        attempt0_input_tokens: int | str = 0,
        attempt0_output_tokens: int | str = 0,
        attempt0_duration_ms: int | str = 0,
        model_name: str = "gpt-6.1-sol",
        reasoning_effort: str = "low",
        **kwargs: Any,
    ) -> None:
        super().__init__(**kwargs)
        self.patch_path = Path(str(patch_path))
        self.policy = str(policy or "baseline").strip()
        self.source_run_id = str(source_run_id or "").strip()
        self.attempt0_input_tokens = _parse_non_negative_int(
            attempt0_input_tokens, field_name="attempt0_input_tokens"
        )
        self.attempt0_output_tokens = _parse_non_negative_int(
            attempt0_output_tokens, field_name="attempt0_output_tokens"
        )
        self.attempt0_duration_ms = _parse_non_negative_int(
            attempt0_duration_ms, field_name="attempt0_duration_ms"
        )
        self.model_name = str(model_name or "gpt-6.1-sol").strip()
        self.reasoning_effort = str(reasoning_effort or "low").strip()

    def perform_task(
        self,
        instruction: str,
        session: TmuxSession,
        logging_dir: Path | None = None,
    ) -> AgentResult:
        started = time.monotonic()
        failure_mode = FailureMode.NONE
        apply_exit_code = 0
        apply_stderr = ""
        patch_sha256: str | None = None
        patch_bytes_len = 0
        workdir = "/testbed"

        try:
            attrs = getattr(session.container, "attrs", None) or {}
            workdir = attrs.get("Config", {}).get("WorkingDir") or "/testbed"
            resolved = self.patch_path.resolve()
            if not resolved.is_file():
                raise FileNotFoundError(f"Replay patch file missing: {self.patch_path}")
            raw_patch = resolved.read_bytes()
            patch_bytes_len = len(raw_patch)
            patch_sha256 = hashlib.sha256(raw_patch).hexdigest()

            if raw_patch.strip():
                session.copy_to_container(
                    paths=resolved,
                    container_dir="/tmp",
                    container_filename=".cj_replay.patch",
                )
                git_prefix = " ".join(shlex.quote(arg) for arg in _GIT_BASE)
                apply_cmd = (
                    f"{git_prefix} apply --binary /tmp/.cj_replay.patch; "
                    "rc=$?; rm -f /tmp/.cj_replay.patch; exit $rc"
                )
                outcome = _exec(
                    session,
                    ["sh", "-c", apply_cmd],
                    workdir=workdir,
                    timeout_mode="none",
                )
                apply_exit_code = outcome.exit_code
                apply_stderr = outcome.stderr.strip()[:2000]
                if apply_exit_code != 0:
                    failure_mode = FailureMode.UNKNOWN_AGENT_ERROR
        except Exception as exc:
            failure_mode = FailureMode.UNKNOWN_AGENT_ERROR
            apply_exit_code = 1
            apply_stderr = f"{type(exc).__name__}: {exc}"

        elapsed_ms = int(round((time.monotonic() - started) * 1000))
        telemetry = {
            "schema_version": 1,
            "agent_name": self.name(),
            "policy": self.policy,
            "paired_replay": True,
            "source_run_id": self.source_run_id,
            "model_name": self.model_name,
            "reasoning_effort": self.reasoning_effort,
            "container_workdir": workdir,
            "replayed_patch_path": str(self.patch_path),
            "replayed_patch_sha256": patch_sha256,
            "replayed_patch_bytes": patch_bytes_len,
            "apply_exit_code": apply_exit_code,
            "apply_stderr": apply_stderr,
            "auth_cleaned": True,
            "tokens": {
                "attempt0_input": self.attempt0_input_tokens,
                "attempt0_output": self.attempt0_output_tokens,
                "attempt1_input": 0,
                "attempt1_output": 0,
                "total_input_tokens": self.attempt0_input_tokens,
                "total_output_tokens": self.attempt0_output_tokens,
            },
            "timings_ms": {
                "attempt0_ms": self.attempt0_duration_ms,
                "replay_ms": elapsed_ms,
                "total_ms": self.attempt0_duration_ms,
            },
            "failure_mode": failure_mode.value,
            "agent_error": apply_stderr or None,
        }
        if logging_dir is not None:
            logging_dir.mkdir(parents=True, exist_ok=True)
            (logging_dir / "cj_telemetry.json").write_text(
                json.dumps(telemetry, indent=2, sort_keys=True) + "\n",
                encoding="utf-8",
            )
        return AgentResult(
            total_input_tokens=self.attempt0_input_tokens,
            total_output_tokens=self.attempt0_output_tokens,
            failure_mode=failure_mode,
        )
