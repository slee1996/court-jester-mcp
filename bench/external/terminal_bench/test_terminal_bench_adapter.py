"""Unit tests for the Terminal-Bench Court Jester adapter and pilot harness."""

from __future__ import annotations

import hashlib
import io
import json
import os
import subprocess
import tempfile
import unittest
from contextlib import redirect_stdout
from dataclasses import dataclass
from pathlib import Path
from typing import Any
from unittest import mock

from bench.external.terminal_bench import (
    CourtJesterCodexAgent,
    PatchReplayAgent,
    VALID_POLICIES,
)
from bench.external.terminal_bench.cj_codex_agent import (
    ExecOutcome,
    FailureMode,
    RETRY_REFINEMENT_PROMPT_PREFIX,
    _CONTAINER_SNAPSHOT_PY,
    _exec,
    _parse_codex_jsonl_usage,
    _redact_secrets,
    _sibling_test_candidates,
    _summarize_verify_report,
    extract_survived_mutants,
    is_eligible_source_file,
    is_workspace_test_file,
    normalize_arch,
    select_changed_test_file_for_source,
)
from bench.feedback import format_test_quality_feedback
from bench.external.terminal_bench.collect_results import (
    _extract_attempt_index,
    classify_failure_category,
    collect_pilot_results,
    compute_paired_stats,
    load_run_directory,
    main as collect_main,
    render_markdown_summary,
)
from bench.external.terminal_bench.run_pilot import (
    AGENT_IMPORT_PATH,
    _build_agent_kwargs,
    main as pilot_main,
)
from bench.external.terminal_bench.select_tasks import (
    inspect_dataset,
    main as select_main,
    validate_manifest,
)


@dataclass
class _FakeExecResult:
    exit_code: int
    output: tuple[bytes | None, bytes | None] | bytes | None


class _FakeContainer:
    """In-memory mock of docker-py Container for deterministic unit tests."""

    def __init__(
        self,
        *,
        arch: str = "aarch64",
        workdir: str = "/testbed",
        home: str = "/root",
        has_conda: bool = True,
        is_git_repo: bool = True,
        published_glibc_ok: bool = True,
        musl_ok: bool = True,
        verify_reports: list[dict[str, Any]] | None = None,
        codex_outcomes: list[tuple[int, str, str]] | None = None,
        raise_on_codex: bool = False,
        fail_chmod_auth: bool = False,
        changed_git_files: list[str] | None = None,
        changed_git_files_round2: list[str] | None = None,
        added_git_files: list[str] | None = None,
        untracked_git_files: list[str] | None = None,
        pre_dirty_git_status: list[str] | None = None,
        file_hashes_seq: dict[str, list[str]] | None = None,
        non_git_pre_hashes: dict[str, str] | None = None,
        non_git_post_hashes: dict[str, str] | None = None,
        workspace_patches: list[bytes] | None = None,
        git_apply_exit_code: int = 0,
        spec_repo_kind: str | None = None,
        spec_has_src: bool = False,
        spec_file_content: str = "def test_issue_contract():\n    assert False\n",
        spec_worktree_dirty_files: list[str] | None = None,
    ) -> None:
        self.attrs = {"Config": {"WorkingDir": workdir}}
        self.arch = arch
        self.workdir = workdir
        self.home = home
        self.has_conda = has_conda
        self.is_git_repo = is_git_repo
        self.published_glibc_ok = published_glibc_ok
        self.musl_ok = musl_ok
        self.verify_reports = list(verify_reports or [])
        self.codex_outcomes = list(codex_outcomes or [])
        self.raise_on_codex = raise_on_codex
        self.fail_chmod_auth = fail_chmod_auth
        self.changed_git_files = list(changed_git_files or [])
        self.changed_git_files_round2 = (
            list(changed_git_files_round2)
            if changed_git_files_round2 is not None
            else None
        )
        self.added_git_files = list(added_git_files or [])
        self.untracked_git_files = list(untracked_git_files or [])
        self.pre_dirty_git_status = list(pre_dirty_git_status or [])
        self.file_hashes_seq = {
            k: list(v) for k, v in (file_hashes_seq or {}).items()
        }
        self.non_git_pre_hashes = dict(non_git_pre_hashes or {})
        self.non_git_post_hashes = dict(non_git_post_hashes or {})
        self.workspace_patches = list(workspace_patches or [])
        self.git_apply_exit_code = int(git_apply_exit_code)
        self.spec_repo_kind = spec_repo_kind
        self.spec_has_src = spec_has_src
        self.spec_file_content = spec_file_content
        self.spec_worktree_dirty_files = list(spec_worktree_dirty_files or [])

        self.calls: list[tuple[list[str], dict[str, Any]]] = []
        self.copied_files: list[tuple[str, str]] = []
        self.removed_paths: list[str] = []
        self.auth_exists = False
        self.cj_flavor = "none"
        self.codex_call_count = 0
        self.verify_call_count = 0
        self.snapshot_call_count = 0
        self.git_diff_list_count = 0

    def exec_run(self, cmd: list[str], **kwargs: Any) -> _FakeExecResult:
        self.calls.append((list(cmd), dict(kwargs)))
        # Unwrap optional timeout wrapper
        inner = list(cmd)
        if inner and inner[0] == "timeout":
            if len(inner) >= 4 and inner[1] == "-k":
                inner = inner[4:]
            elif len(inner) >= 2:
                inner = inner[2:]

        if inner[:2] == ["bash", "-lc"] and "__CJ_ENV_START__" in inner[2]:
            out = (
                f"banner noise\n__CJ_ENV_START__\n{self.arch}\n{self.workdir}\n"
                f"{self.home}\n/usr/bin:/bin\n__CJ_ENV_END__\n"
            )
            return _FakeExecResult(0, (out.encode(), b""))

        if inner[:2] == ["sh", "-c"] and "TIMEOUT:gnu" in inner[2]:
            lines = []
            if self.has_conda:
                lines.append("CONDA:/opt/miniconda3/envs/testbed/bin")
            lines.append("TIMEOUT:gnu")
            lines.append("PYTHON3:yes")
            return _FakeExecResult(0, (("\n".join(lines) + "\n").encode(), b""))

        if inner and inner[0] in {"chmod", "chown", "rm"}:
            if inner[0] == "rm":
                self.removed_paths.extend(inner[1:])
            if (
                self.fail_chmod_auth
                and inner[0] == "chmod"
                and any(".codex/auth.json" in part for part in inner)
            ):
                return _FakeExecResult(1, (None, b"chmod: operation not permitted\n"))
            return _FakeExecResult(0, (None, None))

        if inner[:2] == ["sh", "-c"]:
            script = inner[2]
            if script.startswith("rm -rf ") and ".codex/auth.json" in script:
                self.auth_exists = False
                return _FakeExecResult(0, (None, None))
            if script.startswith("[ ! -e ") and ".codex/auth.json" in script:
                return _FakeExecResult(0 if not self.auth_exists else 1, (None, None))
            if "tests/runtests.py" in script and "bin/test" in script:
                markers: list[str] = []
                if self.spec_repo_kind == "django":
                    markers.append("DJANGO")
                if self.spec_repo_kind == "sympy":
                    markers.append("SYMPY")
                if self.spec_has_src:
                    markers.append("HAS_SRC")
                out = ("\n".join(markers) + "\n") if markers else ""
                return _FakeExecResult(0, (out.encode(), b""))
            if "if [ -s " in script and "then cat " in script:
                if self.spec_file_content:
                    return _FakeExecResult(0, (self.spec_file_content.encode(), b""))
                return _FakeExecResult(1, (b"", b""))
            if "diff --no-ext-diff" in script and "/tmp/.cj_diff_" in script:
                return _FakeExecResult(0, (None, None))
            if "diff -u -L" in script and "/tmp/.cj_diff_" in script:
                return _FakeExecResult(0, (None, None))
            if "/tmp/.cj_patch_idx" in script and "base64" in script:
                import base64 as _b64

                raw = self.workspace_patches.pop(0) if self.workspace_patches else b""
                return _FakeExecResult(0, (_b64.b64encode(raw) + b"\n", b""))
            if "apply --binary /tmp/.cj_replay.patch" in script:
                if self.git_apply_exit_code != 0:
                    return _FakeExecResult(
                        self.git_apply_exit_code,
                        (b"", b"error: patch does not apply\n"),
                    )
                return _FakeExecResult(0, (b"", b""))
            if "sha256sum" in script:
                for rel, seq in self.file_hashes_seq.items():
                    if rel in script:
                        val = seq.pop(0) if len(seq) > 1 else seq[0]
                        return _FakeExecResult(0, ((val + "\n").encode(), None))
                return _FakeExecResult(0, (b"default_hash\n", None))

        if inner == ["/usr/local/bin/court-jester", "--version"]:
            if self.cj_flavor == "published":
                if self.published_glibc_ok:
                    return _FakeExecResult(0, (b"court-jester 0.2.19\n", b""))
                return _FakeExecResult(
                    127,
                    (
                        b"",
                        b"/usr/local/bin/court-jester: /lib/aarch64-linux-gnu/libc.so.6: version `GLIBC_2.39' not found\n",
                    ),
                )
            if self.cj_flavor == "musl":
                if self.musl_ok:
                    return _FakeExecResult(0, (b"court-jester 0.2.19\n", b""))
                return _FakeExecResult(127, (b"", b"musl probe failed\n"))
            return _FakeExecResult(127, (b"", b"not found\n"))

        if inner and inner[0] == "git":
            git_sub_idx = 1
            while git_sub_idx + 1 < len(inner) and inner[git_sub_idx] == "-c":
                git_sub_idx += 2
            git_sub = inner[git_sub_idx] if git_sub_idx < len(inner) else ""
            if git_sub == "rev-parse":
                if not self.is_git_repo:
                    return _FakeExecResult(128, (b"", b"not a git repository\n"))
                if "--is-inside-work-tree" in inner:
                    return _FakeExecResult(0, (b"true\n", b""))
                if "HEAD" in inner:
                    return _FakeExecResult(0, (b"abc123def456\n", b""))
                if "--show-toplevel" in inner:
                    return _FakeExecResult(0, ((self.workdir + "\n").encode(), b""))
            elif git_sub == "status":
                out = "\n".join(self.pre_dirty_git_status) + ("\n" if self.pre_dirty_git_status else "")
                return _FakeExecResult(0, (out.encode(), None))
            elif git_sub == "diff":
                if kwargs.get("workdir") == "/tmp/.cj_base_wt":
                    out = (
                        "\n".join(self.spec_worktree_dirty_files) + "\n"
                        if self.spec_worktree_dirty_files
                        else ""
                    )
                    return _FakeExecResult(0, (out.encode(), None))
                if "--diff-filter=A" in inner:
                    out = "\n".join(self.added_git_files) + ("\n" if self.added_git_files else "")
                    return _FakeExecResult(0, (out.encode(), None))
                self.git_diff_list_count += 1
                files = (
                    self.changed_git_files_round2
                    if self.git_diff_list_count >= 2 and self.changed_git_files_round2 is not None
                    else self.changed_git_files
                )
                return _FakeExecResult(
                    0, (("\n".join(files) + "\n").encode(), None)
                )
            elif git_sub == "ls-files":
                out = "\n".join(self.untracked_git_files) + ("\n" if self.untracked_git_files else "")
                return _FakeExecResult(0, (out.encode(), None))

        if inner[:2] == ["python3", "-c"] and "hashlib" in inner[2]:
            self.snapshot_call_count += 1
            data = (
                self.non_git_pre_hashes
                if self.snapshot_call_count == 1
                else self.non_git_post_hashes
            )
            return _FakeExecResult(0, (json.dumps(data).encode(), b""))

        if inner and inner[0] == "/usr/local/bin/codex":
            self.codex_call_count += 1
            if self.raise_on_codex:
                raise RuntimeError("simulated container transport failure")
            if self.codex_outcomes:
                rc, out, err = self.codex_outcomes.pop(0)
                return _FakeExecResult(rc, (out.encode(), err.encode()))
            return _FakeExecResult(
                0,
                (
                    '{"type":"turn.completed","usage":{"input_tokens":100,"output_tokens":25}}\n'.encode(),
                    b"",
                ),
            )

        if inner[:2] == ["/usr/local/bin/court-jester", "verify"]:
            self.verify_call_count += 1
            report = self.verify_reports.pop(0) if self.verify_reports else _sample_report("pass")
            rc = 0 if report.get("verdict") == "pass" else (1 if report.get("verdict") == "fail" else 3)
            return _FakeExecResult(rc, (json.dumps(report).encode(), b""))

        return _FakeExecResult(0, (b"", b""))


class _FakeSession:
    def __init__(self, container: _FakeContainer, user: str = "") -> None:
        self.container = container
        self._user = user

    def copy_to_container(
        self,
        paths: Path | list[Path],
        container_dir: str | None = None,
        container_filename: str | None = None,
    ) -> None:
        path_list = [paths] if isinstance(paths, Path) else list(paths)
        for p in path_list:
            dest = f"{container_dir}/{container_filename or p.name}"
            self.container.copied_files.append((str(p), dest))
            if dest.endswith("/.codex/auth.json"):
                self.container.auth_exists = True
            if dest == "/usr/local/bin/court-jester":
                if "musl-" in str(p):
                    self.container.cj_flavor = "musl"
                else:
                    self.container.cj_flavor = "published"


def _sample_report(
    verdict: str,
    *,
    stage_name: str = "execute",
    finding_severity: str = "crash",
    module_load_blocked: bool = False,
    no_inputs_reached: bool = False,
) -> dict[str, Any]:
    if verdict == "pass":
        return {
            "schema_version": 3,
            "verdict": "pass",
            "strength": "property_checked",
            "summary": {"passed": True},
            "stages": [
                {"name": "parse", "status": "passed", "duration_ms": 5},
                {"name": "execute", "status": "passed", "duration_ms": 42, "detail": {}},
            ],
        }
    if verdict == "fail":
        return {
            "schema_version": 3,
            "verdict": "fail",
            "strength": "runtime_smoke",
            "summary": {"passed": False},
            "stages": [
                {"name": "parse", "status": "passed", "duration_ms": 5},
                {
                    "name": stage_name,
                    "status": "failed",
                    "duration_ms": 50,
                    "message": "ZeroDivisionError on parse_rate(0)",
                    "detail": {
                        "findings": [
                            {
                                "location": {"function": "parse_rate"},
                                "severity": finding_severity,
                                "repro": {"arguments": [{"json_value": 0}]},
                                "message": "ZeroDivisionError: division by zero",
                            }
                        ]
                    },
                },
            ],
        }
    diags = []
    if module_load_blocked:
        diags.append({"domain": "environment", "impact": "blocking", "kind": "module_load"})
    if no_inputs_reached:
        diags.append({"domain": "verifier", "impact": "blocking", "kind": "no_inputs_reached"})
    return {
        "schema_version": 3,
        "verdict": "inconclusive",
        "strength": "parse_only",
        "summary": {"passed": False},
        "diagnostics": diags,
        "stages": [
            {"name": "parse", "status": "passed", "duration_ms": 4},
            {
                "name": "execute",
                "status": "inconclusive",
                "duration_ms": 30,
                "message": "module_load blocked" if module_load_blocked else "no_inputs_reached",
                "detail": {
                    "module_load_blocked": module_load_blocked,
                    "no_inputs_reached": no_inputs_reached,
                },
            },
        ],
    }


def _create_fake_host_bins(root: Path) -> tuple[Path, Path, Path]:
    cj_dir = root / "cj"
    codex_dir = root / "codex"
    for arch in ("arm64", "amd64"):
        (cj_dir / f"linux-{arch}").mkdir(parents=True)
        (cj_dir / f"linux-{arch}" / "court-jester").write_bytes(b"glibc-cj-" + arch.encode())
        (cj_dir / f"musl-{arch}").mkdir(parents=True)
        (cj_dir / f"musl-{arch}" / "court-jester").write_bytes(b"musl-cj-" + arch.encode())
        (codex_dir / f"linux-{arch}").mkdir(parents=True)
        (codex_dir / f"linux-{arch}" / "codex").write_bytes(b"codex-" + arch.encode())
        (codex_dir / f"linux-{arch}" / "codex-code-mode-host").write_bytes(
            b"codex-host-" + arch.encode()
        )
    auth_path = root / "auth.json"
    auth_path.write_text(
        json.dumps(
            {
                "tokens": {
                    "access_token": "super_secret_access_token_value_123456",
                    "refresh_token": "super_secret_refresh_token_value_7890",
                }
            }
        ),
        encoding="utf-8",
    )
    return cj_dir, codex_dir, auth_path


class TestAgentHelpersAndValidation(unittest.TestCase):
    def test_constructor_validation_and_string_coercion(self) -> None:
        self.assertEqual(CourtJesterCodexAgent.name(), "court-jester-codex")
        agent = CourtJesterCodexAgent(
            policy="repair-loop",
            model_name="openai/gpt-6.1-sol",
            reasoning_effort="medium",
            attempt0_timeout_sec="300",
            repair_timeout_sec="180",
            verify_timeout_sec="30",
            max_verify_files="4",
            allow_musl_fallback="false",
            no_rebuild=True,
        )
        self.assertEqual(agent.policy, "repair-loop")
        self.assertEqual(agent.model_name, "gpt-6.1-sol")
        self.assertEqual(agent.attempt0_timeout_sec, 300.0)
        self.assertEqual(agent.repair_timeout_sec, 180.0)
        self.assertEqual(agent.verify_timeout_sec, 30.0)
        self.assertEqual(agent.max_verify_files, 4)
        self.assertFalse(agent.allow_musl_fallback)

        with self.assertRaises(ValueError):
            CourtJesterCodexAgent(policy="invalid-policy")
        with self.assertRaises(ValueError):
            CourtJesterCodexAgent(policy="baseline", allow_musl_fallback="maybe")
        with self.assertRaises(ValueError):
            CourtJesterCodexAgent(policy="baseline", max_verify_files="0")

    def test_arch_normalization(self) -> None:
        self.assertEqual(normalize_arch("aarch64"), "arm64")
        self.assertEqual(normalize_arch("arm64"), "arm64")
        self.assertEqual(normalize_arch("x86_64"), "amd64")
        self.assertEqual(normalize_arch("amd64"), "amd64")
        with self.assertRaises(RuntimeError):
            normalize_arch("mips64")

    def test_source_file_eligibility(self) -> None:
        self.assertEqual(is_eligible_source_file("src/parser.py"), (True, "python"))
        self.assertEqual(is_eligible_source_file("web/index.ts"), (True, "typescript"))
        self.assertEqual(is_eligible_source_file("web/App.tsx"), (True, "typescript"))

        for rejected in (
            "/tests/test_eval.py",
            "tests/test_parser.py",
            "test/utils.py",
            "src/__tests__/app.ts",
            "src/test_parser.py",
            "src/parser_test.py",
            "conftest.py",
            "src/app.test.ts",
            "src/app.spec.tsx",
            "types/index.d.ts",
            "node_modules/pkg/index.ts",
            ".venv/lib/mod.py",
            "__pycache__/mod.py",
            ".hidden/mod.py",
            "../outside.py",
            "README.md",
        ):
            self.assertEqual(
                is_eligible_source_file(rejected),
                (False, None),
                msg=f"expected rejected: {rejected}",
            )

    def test_secret_redaction_and_jsonl_usage(self) -> None:
        raw = (
            'Bearer eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0.signature_part_123\n'
            'OPENAI_API_KEY=sk-proj-abcdefghijklmnopqrstuvwxyz123456\n'
            '{"access_token": "tok_secret_value_abcdef", "extra": "custom_secret_token_999"}\n'
        )
        redacted = _redact_secrets(raw, extra_secrets=("custom_secret_token_999",))
        self.assertNotIn("eyJhbGciOiJIUzI1NiJ9", redacted)
        self.assertNotIn("sk-proj-abcdef", redacted)
        self.assertNotIn("tok_secret_value_abcdef", redacted)
        self.assertNotIn("custom_secret_token_999", redacted)

        jsonl = (
            "non-json log line\n"
            '{"type":"turn.completed","usage":{"input_tokens":120,"cached_input_tokens":30,"output_tokens":40}}\n'
            '{"type":"turn.completed","usage":{"input_tokens":80,"output_tokens":10}}\n'
        )
        in_tok, out_tok, cached, errs = _parse_codex_jsonl_usage(jsonl)
        self.assertEqual((in_tok, out_tok, cached, errs), (200, 50, 30, []))


class TestPerformTaskPolicies(unittest.TestCase):
    def test_baseline_copies_both_codex_bins_enriches_path_redacts_and_cleans_auth(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            cj_dir, codex_dir, auth_path = _create_fake_host_bins(root)
            log_dir = root / "agent-logs"

            leaked_stdout = (
                '{"type":"debug","note":"super_secret_access_token_value_123456"}\n'
                '{"type":"turn.completed","usage":{"input_tokens":500,"output_tokens":120}}\n'
            )
            container = _FakeContainer(
                arch="aarch64",
                has_conda=True,
                codex_outcomes=[(0, leaked_stdout, "Bearer secret_bearer_token_987654\n")],
            )
            session = _FakeSession(container)
            agent = CourtJesterCodexAgent(
                policy="baseline",
                cj_bin_dir=cj_dir,
                codex_bin_dir=codex_dir,
                auth_path=auth_path,
            )

            res = agent.perform_task("Fix bug", session, logging_dir=log_dir)
            self.assertEqual(res.failure_mode, FailureMode.NONE)
            self.assertEqual(res.total_input_tokens, 500)
            self.assertEqual(res.total_output_tokens, 120)
            self.assertEqual(container.codex_call_count, 1)
            self.assertEqual(container.verify_call_count, 0)
            self.assertFalse(container.auth_exists)

            copied_dests = [dest for _, dest in container.copied_files]
            self.assertIn("/usr/local/bin/codex", copied_dests)
            self.assertIn("/usr/local/bin/codex-code-mode-host", copied_dests)
            self.assertNotIn("/usr/local/bin/court-jester", copied_dests)

            # Verify PATH includes conda testbed bin and stdin=False
            codex_calls = [
                (cmd, kw)
                for cmd, kw in container.calls
                if "/usr/local/bin/codex" in cmd and "exec" in cmd
            ]
            self.assertEqual(len(codex_calls), 1)
            self.assertIn(
                "/opt/miniconda3/envs/testbed/bin",
                codex_calls[0][1]["environment"]["PATH"],
            )
            self.assertIs(codex_calls[0][1]["stdin"], False)
            self.assertIs(codex_calls[0][1]["demux"], True)

            # Verify secret redaction in saved logs
            stdout_log = (log_dir / "attempt0.stdout.jsonl").read_text(encoding="utf-8")
            stderr_log = (log_dir / "attempt0.stderr.log").read_text(encoding="utf-8")
            self.assertNotIn("super_secret_access_token_value_123456", stdout_log)
            self.assertNotIn("secret_bearer_token_987654", stderr_log)

            telemetry = json.loads((log_dir / "cj_telemetry.json").read_text(encoding="utf-8"))
            self.assertTrue(telemetry["auth_cleaned"])
            self.assertTrue(telemetry["codex_code_mode_host_installed"])
            self.assertEqual(telemetry["cj_binary_provenance"], "not_installed")

    def test_retry_once_no_verify_runs_second_neutral_pass(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            cj_dir, codex_dir, auth_path = _create_fake_host_bins(root)
            log_dir = root / "agent-logs"

            container = _FakeContainer(
                codex_outcomes=[
                    (0, '{"usage":{"input_tokens":300,"output_tokens":50}}\n', ""),
                    (0, '{"usage":{"input_tokens":200,"output_tokens":40}}\n', ""),
                ]
            )
            session = _FakeSession(container)
            agent = CourtJesterCodexAgent(
                policy="retry-once-no-verify",
                cj_bin_dir=cj_dir,
                codex_bin_dir=codex_dir,
                auth_path=auth_path,
            )
            res = agent.perform_task("Solve problem X", session, logging_dir=log_dir)
            self.assertEqual(res.total_input_tokens, 500)
            self.assertEqual(res.total_output_tokens, 90)
            self.assertEqual(container.codex_call_count, 2)
            self.assertEqual(container.verify_call_count, 0)

            codex_cmds = [
                cmd for cmd, _ in container.calls if "/usr/local/bin/codex" in cmd and "exec" in cmd
            ]
            self.assertTrue(codex_cmds[1][-1].startswith(RETRY_REFINEMENT_PROMPT_PREFIX))
            self.assertTrue((log_dir / "retry.stdout.jsonl").is_file())

    def test_repair_loop_musl_fallback_fail_then_repaired(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            cj_dir, codex_dir, auth_path = _create_fake_host_bins(root)
            log_dir = root / "agent-logs"
            expected_musl_sha = hashlib.sha256(
                (cj_dir / "musl-arm64" / "court-jester").read_bytes()
            ).hexdigest()

            container = _FakeContainer(
                arch="aarch64",
                published_glibc_ok=False,
                musl_ok=True,
                changed_git_files=["src/rate.py", "tests/test_rate.py"],
                verify_reports=[
                    _sample_report("fail", stage_name="execute", finding_severity="crash"),
                    _sample_report("pass"),
                ],
                codex_outcomes=[
                    (0, '{"usage":{"input_tokens":400,"output_tokens":100}}\n', ""),
                    (0, '{"usage":{"input_tokens":350,"output_tokens":80}}\n', ""),
                ],
            )
            session = _FakeSession(container)
            agent = CourtJesterCodexAgent(
                policy="repair-loop",
                cj_bin_dir=cj_dir,
                codex_bin_dir=codex_dir,
                auth_path=auth_path,
            )
            res = agent.perform_task("Fix parse_rate", session, logging_dir=log_dir)

            self.assertEqual(res.failure_mode, FailureMode.NONE)
            self.assertEqual(res.total_input_tokens, 750)
            self.assertEqual(res.total_output_tokens, 180)
            self.assertEqual(container.codex_call_count, 2)
            self.assertEqual(container.verify_call_count, 2)
            self.assertFalse(container.auth_exists)

            # Second codex prompt must contain compact Court Jester failure feedback
            codex_cmds = [
                cmd for cmd, _ in container.calls if "/usr/local/bin/codex" in cmd and "exec" in cmd
            ]
            self.assertIn("court-jester verify failed", codex_cmds[1][-1])
            self.assertIn("parse_rate", codex_cmds[1][-1])

            # Verify saved artifacts & telemetry
            self.assertTrue((log_dir / "verify_round1_0.json").is_file())
            self.assertTrue((log_dir / "verify_round2_0.json").is_file())
            telemetry = json.loads((log_dir / "cj_telemetry.json").read_text(encoding="utf-8"))
            self.assertFalse(telemetry["published_binary_compatible"])
            self.assertIn("GLIBC_2.39", telemetry["published_binary_probe_stderr"])
            self.assertEqual(telemetry["cj_binary_provenance"], "v0.2.19-musl-compat")
            self.assertEqual(telemetry["cj_binary_sha256"], expected_musl_sha)
            self.assertTrue(telemetry["court_jester_applicable"])
            self.assertEqual(telemetry["changed_files_checked"], ["src/rate.py"])
            self.assertEqual(telemetry["court_jester_verify_failures"], 1)
            self.assertEqual(telemetry["court_jester_repair_attempts"], 1)
            self.assertTrue(telemetry["repaired_after_verify_failure"])
            self.assertFalse(telemetry["court_jester_blocked_final"])
            self.assertTrue(telemetry["auth_cleaned"])

    def test_repair_loop_inconclusive_never_triggers_repair(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            cj_dir, codex_dir, auth_path = _create_fake_host_bins(root)
            log_dir = root / "agent-logs"

            container = _FakeContainer(
                arch="x86_64",
                published_glibc_ok=True,
                is_git_repo=False,
                non_git_pre_hashes={"app.py": "hash_old"},
                non_git_post_hashes={"app.py": "hash_new", "brand_new.py": "hash_brand"},
                verify_reports=[
                    _sample_report("inconclusive", module_load_blocked=True),
                    _sample_report("pass"),
                ],
            )
            session = _FakeSession(container)
            agent = CourtJesterCodexAgent(
                policy="repair-loop",
                cj_bin_dir=cj_dir,
                codex_bin_dir=codex_dir,
                auth_path=auth_path,
            )
            agent.perform_task("Update app", session, logging_dir=log_dir)

            # Pure inconclusive MUST NOT trigger a repair pass!
            self.assertEqual(container.codex_call_count, 1)
            self.assertEqual(container.verify_call_count, 2)

            # Existing modified file gets --diff-file, brand-new file omits --diff-file
            verify_cmds = [
                cmd for cmd, _ in container.calls if "/usr/local/bin/court-jester" in cmd and "verify" in cmd
            ]
            self.assertEqual(len(verify_cmds), 2)
            self.assertIn("--diff-file", verify_cmds[0])
            self.assertNotIn("--diff-file", verify_cmds[1])

            telemetry = json.loads((log_dir / "cj_telemetry.json").read_text(encoding="utf-8"))
            self.assertTrue(telemetry["published_binary_compatible"])
            self.assertEqual(telemetry["cj_binary_provenance"], "v0.2.19-published-glibc")
            self.assertEqual(telemetry["court_jester_repair_attempts"], 0)
            self.assertEqual(telemetry["court_jester_verify_failures"], 0)
            self.assertTrue(telemetry["verify_round1"][0]["module_load_blocked"])

    def test_auth_cleaned_even_when_codex_raises(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            cj_dir, codex_dir, auth_path = _create_fake_host_bins(root)
            log_dir = root / "agent-logs"

            container = _FakeContainer(raise_on_codex=True)
            session = _FakeSession(container)
            agent = CourtJesterCodexAgent(
                policy="baseline",
                cj_bin_dir=cj_dir,
                codex_bin_dir=codex_dir,
                auth_path=auth_path,
            )
            res = agent.perform_task("Crash test", session, logging_dir=log_dir)
            self.assertEqual(res.failure_mode, FailureMode.UNKNOWN_AGENT_ERROR)
            self.assertFalse(container.auth_exists)
            telemetry = json.loads((log_dir / "cj_telemetry.json").read_text(encoding="utf-8"))
            self.assertTrue(telemetry["auth_cleaned"])
            self.assertIn("RuntimeError", telemetry["agent_error"])


class TestSelectTasksAndRunPilot(unittest.TestCase):
    def test_inspect_dataset_and_validate_manifest(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            cache_root = Path(tmp) / "cache"
            core_dir = cache_root / "terminal-bench-core" / "0.1.1"

            t1 = core_dir / "py-parser-task"
            t1.mkdir(parents=True)
            (t1 / "task.yaml").write_text(
                "instruction: |\n  Fix parser\ndifficulty: medium\ncategory: software-engineering\ntags:\n  - python\n",
                encoding="utf-8",
            )
            (t1 / "Dockerfile").write_text(
                "# FROM commented:bad\nFROM python:3.12-slim\nRUN pip install pytest\n",
                encoding="utf-8",
            )
            (t1 / "solution.sh").write_text(
                "#!/bin/bash\ncat > /app/parser.py << 'EOF'\ndef parse(x): return x\nEOF\n",
                encoding="utf-8",
            )

            t2 = core_dir / "qemu-kernel-build"
            t2.mkdir(parents=True)
            (t2 / "task.yaml").write_text(
                "instruction: build kernel\ndifficulty: hard\ncategory: sysadmin\n",
                encoding="utf-8",
            )
            (t2 / "Dockerfile").write_text(
                "FROM ubuntu:24.04\nRUN apt-get install -y qemu-system-x86\n",
                encoding="utf-8",
            )
            (t2 / "solution.sh").write_text("#!/bin/bash\nmake -j4\n", encoding="utf-8")

            swe_dir = cache_root / "swebench-verified" / "head" / "psf__requests-1234"
            swe_dir.mkdir(parents=True)
            (swe_dir / "task.yaml").write_text(
                "instruction: fix cookies\ndifficulty: medium\n", encoding="utf-8"
            )
            (swe_dir / "Dockerfile").write_text(
                "FROM swebench/sweb.eval.x86_64.psf_1776_requests-1234:latest\n",
                encoding="utf-8",
            )
            (swe_dir / "solution.sh").write_text(
                "diff --git a/requests/cookies.py b/requests/cookies.py\n"
                "--- a/requests/cookies.py\n+++ b/requests/cookies.py\n",
                encoding="utf-8",
            )

            core_records = inspect_dataset(
                core_dir, dataset="terminal-bench-core", dataset_version="0.1.1"
            )
            by_id = {r["task_id"]: r for r in core_records}
            self.assertEqual(by_id["py-parser-task"]["base_image"], "python:3.12-slim")
            self.assertEqual(by_id["py-parser-task"]["bucket"], "cj_applicable_python")
            self.assertEqual(by_id["py-parser-task"]["eligible_source_files"], ["parser.py"])
            self.assertEqual(by_id["qemu-kernel-build"]["bucket"], "cj_infra_heavy")

            swe_records = inspect_dataset(
                cache_root / "swebench-verified" / "head",
                dataset="swebench-verified",
                dataset_version="head",
            )
            self.assertEqual(swe_records[0]["repo"], "psf/requests")
            self.assertEqual(swe_records[0]["platform_hint"], "linux/amd64")
            self.assertEqual(swe_records[0]["eligible_source_files"], ["requests/cookies.py"])

            manifest_path = Path(tmp) / "pilot_tasks_v0.2.19.json"
            manifest_path.write_text(
                json.dumps(
                    {
                        "terminal_bench_core": [
                            {
                                "task_id": "py-parser-task",
                                "dataset": "terminal-bench-core",
                                "dataset_version": "0.1.1",
                                "expected_language": "python",
                            }
                        ],
                        "swebench_verified": [
                            {
                                "task_id": "psf__requests-1234",
                                "dataset": "swebench-verified",
                                "dataset_version": "head",
                                "expected_language": "python",
                            }
                        ],
                    }
                ),
                encoding="utf-8",
            )
            val_ok = validate_manifest(
                manifest_path, cache_root=cache_root, check_cache=True
            )
            self.assertTrue(val_ok["valid"], msg=val_ok)
            self.assertEqual(val_ok["counts"]["total"], 2)

            # Dry-run pilot CLI against the manifest
            buf = io.StringIO()
            with redirect_stdout(buf):
                rc = pilot_main(
                    [
                        "--manifest",
                        str(manifest_path),
                        "--output-path",
                        str(Path(tmp) / "out"),
                        "--run-prefix",
                        "test-pilot",
                        "--policies",
                        ",".join(VALID_POLICIES),
                        "--dry-run",
                    ]
                )
            self.assertEqual(rc, 0)
            plan = json.loads(buf.getvalue())
            self.assertEqual(len(plan["runs"]), 6)  # 2 datasets x 3 policies
            first_argv = plan["runs"][0]["argv"]
            self.assertIn("--agent-import-path", first_argv)
            self.assertIn(AGENT_IMPORT_PATH, first_argv)
            self.assertIn("--dataset", first_argv)
            self.assertIn("terminal-bench-core==0.1.1", first_argv)
            self.assertIn("policy=baseline", first_argv)

            # Validate CLI subcommand works cleanly
            buf2 = io.StringIO()
            with redirect_stdout(buf2):
                rc2 = select_main(
                    ["validate", str(manifest_path), "--cache-root", str(cache_root), "--check-cache"]
                )
            self.assertEqual(rc2, 0)


class TestCollectResultsAndStats(unittest.TestCase):
    def _write_trial(
        self,
        run_dir: Path,
        *,
        task_id: str,
        policy: str,
        is_resolved: bool | None,
        tb_failure_mode: str = "unset",
        input_tokens: int = 1000,
        output_tokens: int = 200,
        wall_sec: int = 60,
        telemetry: dict[str, Any] | None = None,
    ) -> dict[str, Any]:
        trial_name = f"{task_id}.1-of-1.{run_dir.name}"
        trial_dir = run_dir / task_id / trial_name
        (trial_dir / "agent-logs").mkdir(parents=True, exist_ok=True)
        (trial_dir / "panes").mkdir(parents=True, exist_ok=True)
        (trial_dir / "panes" / "post-test.txt").write_text("pytest output\n", encoding="utf-8")

        if telemetry is not None:
            tel = dict(telemetry)
            tel.setdefault("policy", policy)
            tel.setdefault("auth_cleaned", True)
            tel.setdefault("tokens", {"total_input_tokens": input_tokens, "total_output_tokens": output_tokens})
            tel.setdefault("timings_ms", {"total_ms": wall_sec * 1000})
            (trial_dir / "agent-logs" / "cj_telemetry.json").write_text(
                json.dumps(tel), encoding="utf-8"
            )

        return {
            "trial_name": trial_name,
            "task_id": task_id,
            "instruction": "do task",
            "is_resolved": is_resolved,
            "failure_mode": tb_failure_mode,
            "total_input_tokens": input_tokens,
            "total_output_tokens": output_tokens,
            "trial_started_at": "2026-12-08T18:00:00+00:00",
            "trial_ended_at": f"2026-12-08T18:{wall_sec // 60:02d}:{wall_sec % 60:02d}+00:00",
            "agent_started_at": "2026-12-08T18:00:00+00:00",
            "agent_ended_at": f"2026-12-08T18:{(wall_sec - 5) // 60:02d}:{(wall_sec - 5) % 60:02d}+00:00",
        }

    def test_collect_pilot_results_metrics_and_markdown(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            pilot_dir = Path(tmp) / "pilot"
            pilot_dir.mkdir()

            # 4 tasks in terminal-bench-core:
            # t1: baseline FAIL, retry FAIL, repair-loop PASS (caught by CJ + repaired -> gain!)
            # t2: baseline PASS, retry PASS, repair-loop PASS (applicable, CJ pass)
            # t3: baseline FAIL, retry PASS, repair-loop FAIL (applicable, CJ failed & not repaired)
            # t4: baseline FAIL, retry FAIL, repair-loop PASS (CJ blocked final yet TB passed -> strict FP!)
            # t5: baseline FAIL, retry FAIL, repair-loop FAIL (inapplicable -> cj_applicable=False)
            runs_spec = {
                "baseline": [
                    ("t1", False, 1000, 200, 60, {"court_jester_applicable": False}),
                    ("t2", True, 1000, 200, 60, {"court_jester_applicable": False}),
                    ("t3", False, 1000, 200, 60, {"court_jester_applicable": False}),
                    ("t4", False, 1000, 200, 60, {"court_jester_applicable": False}),
                    ("t5", False, 1000, 200, 60, {"court_jester_applicable": False}),
                ],
                "retry-once-no-verify": [
                    ("t1", False, 1800, 400, 100, {"court_jester_applicable": False}),
                    ("t2", True, 1800, 400, 100, {"court_jester_applicable": False}),
                    ("t3", True, 1800, 400, 100, {"court_jester_applicable": False}),
                    ("t4", False, 1800, 400, 100, {"court_jester_applicable": False}),
                    ("t5", False, 1800, 400, 100, {"court_jester_applicable": False}),
                ],
                "repair-loop": [
                    (
                        "t1",
                        True,
                        1600,
                        350,
                        90,
                        {
                            "court_jester_applicable": True,
                            "published_binary_compatible": False,
                            "published_binary_probe_stderr": "GLIBC_2.39 not found",
                            "cj_binary_provenance": "v0.2.19-musl-compat",
                            "court_jester_verify_failures": 1,
                            "court_jester_repair_attempts": 1,
                            "repaired_after_verify_failure": True,
                            "court_jester_blocked_final": False,
                            "verify_round1": [
                                {
                                    "language": "python",
                                    "verdict": "fail",
                                    "failed_stages": ["execute"],
                                    "execute_failure_kinds": ["crash"],
                                    "module_load_blocked": False,
                                    "no_inputs_reached": False,
                                    "tool_error": None,
                                }
                            ],
                            "verify_round2": [
                                {"language": "python", "verdict": "pass", "tool_error": None}
                            ],
                            "timings_ms": {"verify_round1_ms": 2000, "verify_round2_ms": 1500, "total_ms": 85000},
                        },
                    ),
                    (
                        "t2",
                        True,
                        1100,
                        210,
                        70,
                        {
                            "court_jester_applicable": True,
                            "published_binary_compatible": True,
                            "cj_binary_provenance": "v0.2.19-published-glibc",
                            "court_jester_verify_failures": 0,
                            "court_jester_repair_attempts": 0,
                            "verify_round1": [
                                {"language": "typescript", "verdict": "pass", "tool_error": None}
                            ],
                            "timings_ms": {"verify_round1_ms": 1200, "verify_round2_ms": 0, "total_ms": 65000},
                        },
                    ),
                    (
                        "t3",
                        False,
                        1700,
                        380,
                        95,
                        {
                            "court_jester_applicable": True,
                            "published_binary_compatible": True,
                            "cj_binary_provenance": "v0.2.19-published-glibc",
                            "court_jester_verify_failures": 1,
                            "court_jester_repair_attempts": 1,
                            "repaired_after_verify_failure": False,
                            "court_jester_blocked_final": True,
                            "verify_round1": [
                                {
                                    "language": "python",
                                    "verdict": "fail",
                                    "failed_stages": ["execute"],
                                    "execute_failure_kinds": ["property_violation"],
                                    "module_load_blocked": False,
                                    "no_inputs_reached": False,
                                    "tool_error": None,
                                }
                            ],
                            "verify_round2": [
                                {"language": "python", "verdict": "fail", "failed_stages": ["execute"], "tool_error": None}
                            ],
                            "timings_ms": {"verify_round1_ms": 2000, "verify_round2_ms": 2000, "total_ms": 90000},
                        },
                    ),
                    (
                        "t4",
                        True,
                        1600,
                        350,
                        85,
                        {
                            "court_jester_applicable": True,
                            "published_binary_compatible": False,
                            "published_binary_probe_stderr": "GLIBC_2.39 not found",
                            "cj_binary_provenance": "v0.2.19-musl-compat",
                            "court_jester_verify_failures": 1,
                            "court_jester_repair_attempts": 1,
                            "repaired_after_verify_failure": False,
                            "court_jester_blocked_final": True,
                            "verify_round1": [
                                {
                                    "language": "python",
                                    "verdict": "fail",
                                    "failed_stages": ["lint"],
                                    "execute_failure_kinds": [],
                                    "module_load_blocked": False,
                                    "no_inputs_reached": False,
                                    "tool_error": None,
                                }
                            ],
                            "verify_round2": [
                                {"language": "python", "verdict": "fail", "failed_stages": ["lint"], "tool_error": None}
                            ],
                            "timings_ms": {"verify_round1_ms": 1000, "verify_round2_ms": 1000, "total_ms": 80000},
                        },
                    ),
                    (
                        "t5",
                        False,
                        1050,
                        200,
                        62,
                        {
                            "court_jester_applicable": False,
                            "published_binary_compatible": True,
                            "cj_binary_provenance": "v0.2.19-published-glibc",
                            "court_jester_verify_failures": 0,
                            "court_jester_repair_attempts": 0,
                            "verify_round1": [],
                            "timings_ms": {"verify_round1_ms": 0, "verify_round2_ms": 0, "total_ms": 57000},
                        },
                    ),
                ],
            }

            executions = []
            for policy, rows in runs_spec.items():
                run_id = f"pilot__terminal-bench-core__{policy}"
                rdir = pilot_dir / run_id
                rdir.mkdir(parents=True)
                trial_results = [
                    self._write_trial(
                        rdir,
                        task_id=tid,
                        policy=policy,
                        is_resolved=resolved,
                        input_tokens=in_tok,
                        output_tokens=out_tok,
                        wall_sec=wall,
                        telemetry=tel,
                    )
                    for tid, resolved, in_tok, out_tok, wall, tel in rows
                ]
                (rdir / "results.json").write_text(
                    json.dumps({"results": trial_results}), encoding="utf-8"
                )
                (rdir / "run_metadata.json").write_text(
                    json.dumps(
                        {
                            "run_id": run_id,
                            "dataset_name": "terminal-bench-core",
                            "dataset_version": "0.1.1",
                            "model_name": "gpt-6.1-sol",
                            "commit_hash": "0.2.18",
                            "agent_kwargs": {"policy": policy},
                        }
                    ),
                    encoding="utf-8",
                )
                executions.append(
                    {
                        "dataset": "terminal-bench-core",
                        "dataset_version": "0.1.1",
                        "policy": policy,
                        "run_id": run_id,
                        "run_dir": str(rdir),
                    }
                )

            (pilot_dir / "pilot_run_manifest.json").write_text(
                json.dumps({"executions": executions}), encoding="utf-8"
            )

            buf = io.StringIO()
            with redirect_stdout(buf):
                rc = collect_main(
                    ["--pilot-dir", str(pilot_dir), "--bootstrap-samples", "500"]
                )
            self.assertEqual(rc, 0)
            self.assertTrue((pilot_dir / "summary.json").is_file())
            self.assertTrue((pilot_dir / "summary.md").is_file())

            summary = json.loads((pilot_dir / "summary.json").read_text(encoding="utf-8"))
            pooled = summary["pooled"]
            self.assertAlmostEqual(pooled["policies"]["baseline"]["pass_rate"], 1 / 5)
            self.assertAlmostEqual(pooled["policies"]["retry-once-no-verify"]["pass_rate"], 2 / 5)
            self.assertAlmostEqual(pooled["policies"]["repair-loop"]["pass_rate"], 3 / 5)

            # Paired repair-loop vs baseline: n01=2 (t1, t4), n10=0 -> lift = +0.4, McNemar p = 0.5
            pair_base = pooled["paired_all"]["repair_loop_vs_baseline"]
            self.assertEqual((pair_base["n01"], pair_base["n10"]), (2, 0))
            self.assertAlmostEqual(pair_base["paired_lift"], 0.4)
            self.assertAlmostEqual(pair_base["mcnemar_exact_p_value"], 0.5)

            # Restricted to applicable (4 tasks: t1..t4): lift = +2/4 = +0.5
            pair_app = pooled["paired_applicable"]["repair_loop_vs_baseline"]
            self.assertEqual(pair_app["eligible"], 4)
            self.assertAlmostEqual(pair_app["paired_lift"], 0.5)

            # Applicability & binary compatibility
            self.assertAlmostEqual(pooled["applicability"]["applicability_rate"], 4 / 5)
            self.assertEqual(pooled["binary_compatibility"]["published_compatible"], 3)
            self.assertEqual(pooled["binary_compatibility"]["published_incompatible"], 2)
            self.assertEqual(pooled["binary_compatibility"]["musl_fallback_count"], 2)

            # Catch/repair funnel & strict FP detection
            funnel = pooled["catch_and_repair_funnel"]
            self.assertEqual(funnel["verify_failures_triggered"], 3)
            self.assertEqual(funnel["repairs_attempted"], 3)
            self.assertEqual(funnel["repaired_after_verify_failure"], 1)
            self.assertEqual(funnel["verify_caught_tb_passed"], 2)

            fp = pooled["false_positives"]
            self.assertEqual(fp["strict_false_positive_tasks"], ["t4"])
            self.assertAlmostEqual(fp["strict_false_positive_rate"], 1 / 3)
            self.assertTrue(pooled["auth_hygiene"]["all_auth_cleaned"])

            # Failure categories
            rl_cats = pooled["policies"]["repair-loop"]["failure_categories"]
            self.assertEqual(rl_cats["verify_caught_then_repaired"], 1)
            self.assertEqual(rl_cats["success"], 1)
            self.assertEqual(rl_cats["verify_caught_not_repaired"], 1)
            self.assertEqual(rl_cats["verify_false_positive"], 1)
            self.assertEqual(rl_cats["terminal_bench_fail_cj_not_applicable"], 1)

            md = render_markdown_summary(summary)
            self.assertIn("Terminal-Bench Stress Lane Summary", md)
            self.assertIn("repair-loop", md)

    def test_failure_category_infra_and_agent_errors(self) -> None:
        self.assertEqual(
            classify_failure_category(
                {"tb_failure_mode": "test_timeout", "is_resolved": None, "policy": "repair-loop"}
            ),
            "terminal_bench_infra_error",
        )
        self.assertEqual(
            classify_failure_category(
                {"tb_failure_mode": "agent_timeout", "is_resolved": False, "policy": "baseline"}
            ),
            "agent_error",
        )
        self.assertEqual(
            classify_failure_category(
                {
                    "tb_failure_mode": "unset",
                    "is_resolved": False,
                    "policy": "repair-loop",
                    "court_jester_applicable": True,
                    "verify_infra_error": True,
                    "cj_binary_provenance": "unavailable",
                    "court_jester_verify_failures": 0,
                }
            ),
            "verify_infra_error",
        )
        self.assertEqual(
            classify_failure_category(
                {
                    "tb_failure_mode": "unset",
                    "is_resolved": False,
                    "policy": "repair-loop",
                    "court_jester_applicable": True,
                    "court_jester_verify_failures": 0,
                }
            ),
            "terminal_bench_fail_cj_passed",
        )


class TestSecurityAndEdgeCases(unittest.TestCase):
    def test_exec_demux_none_streams_and_timeout_exit_codes(self) -> None:
        class _DemuxContainer:
            def __init__(self, responses: list[_FakeExecResult]) -> None:
                self.responses = list(responses)
                self.calls: list[tuple[list[str], dict[str, Any]]] = []

            def exec_run(self, cmd: list[str], **kwargs: Any) -> _FakeExecResult:
                self.calls.append((list(cmd), dict(kwargs)))
                return self.responses.pop(0)

        container = _DemuxContainer(
            [
                _FakeExecResult(0, (b"stdout only\n", None)),
                _FakeExecResult(1, (None, b"stderr only\n")),
                _FakeExecResult(0, (None, None)),
                _FakeExecResult(124, (None, None)),
                _FakeExecResult(143, (None, b"Terminated\n")),
                _FakeExecResult(137, (None, b"Killed\n")),
                _FakeExecResult(137, (None, b"OOM early\n")),
            ]
        )
        session = _FakeSession(container, user="1000")  # type: ignore[arg-type]

        o1 = _exec(session, ["echo", "hi"], workdir="/app", env={"FOO": "bar"}, timeout_mode="none")
        self.assertEqual((o1.exit_code, o1.stdout, o1.stderr, o1.timed_out), (0, "stdout only\n", "", False))
        self.assertEqual(
            container.calls[0][1],
            {"demux": True, "stdin": False, "user": "1000", "workdir": "/app", "environment": {"FOO": "bar"}},
        )

        o2 = _exec(session, ["false"], timeout_mode="none")
        self.assertEqual((o2.exit_code, o2.stdout, o2.stderr), (1, "", "stderr only\n"))

        o3 = _exec(session, ["true"], timeout_mode="none")
        self.assertEqual((o3.exit_code, o3.stdout, o3.stderr), (0, "", ""))

        # GNU timeout exit 124 -> timed_out=True regardless of wall time
        o4 = _exec(session, ["sleep", "99"], timeout_sec=10, timeout_mode="gnu")
        self.assertTrue(o4.timed_out)
        self.assertEqual(container.calls[3][0][:4], ["timeout", "-k", "10", "10"])

        # BusyBox timeout exit 143 with elapsed >= 90% -> timed_out=True
        with mock.patch("bench.external.terminal_bench.cj_codex_agent.time.monotonic", side_effect=[100.0, 110.0]):
            o5 = _exec(session, ["sleep", "99"], timeout_sec=10, timeout_mode="basic")
        self.assertTrue(o5.timed_out)
        self.assertEqual(container.calls[4][0][:2], ["timeout", "10"])

        # GNU timeout -k SIGKILL exit 137 after deadline -> timed_out=True
        with mock.patch("bench.external.terminal_bench.cj_codex_agent.time.monotonic", side_effect=[200.0, 220.0]):
            o6 = _exec(session, ["sleep", "99"], timeout_sec=10, timeout_mode="gnu")
        self.assertTrue(o6.timed_out)

        # Early SIGKILL (e.g. OOM killer at 1s of 10s timeout) -> timed_out=False
        with mock.patch("bench.external.terminal_bench.cj_codex_agent.time.monotonic", side_effect=[300.0, 301.0]):
            o7 = _exec(session, ["python3", "oom.py"], timeout_sec=10, timeout_mode="gnu")
        self.assertFalse(o7.timed_out)

    def test_secret_redaction_escaped_json_kv_and_token_no_double_count(self) -> None:
        raw = (
            '{"output": "{\\"refresh_token\\":\\"rt_new_opaque_secret_999\\",\\"access_token\\":\\"at_new_123456\\",\\"id_token\\":\\"eyIiOiIxMjM0NTYifQ.eyIiOiI3ODkwMTIifQ.sig_pad_12345=\\"}"}\n'
            "{'refresh_token': 'rt_single_quoted_777', 'client_secret': 'cs_secret_888'}\n"
            "url=https://example.test?access_token=at_query_555&refresh_token=rt_query_666\n"
            "Authorization: Bearer bearer_tok_12345678\n"
            "key=sk-ant-api03-abcdefghijklmnopqrstuvwx\n"
        )
        redacted = _redact_secrets(raw)
        for secret in (
            "rt_new_opaque_secret_999",
            "at_new_123456",
            "sig_pad_12345=",
            "rt_single_quoted_777",
            "cs_secret_888",
            "at_query_555",
            "rt_query_666",
            "bearer_tok_12345678",
            "sk-ant-api03-abcdef",
        ):
            self.assertNotIn(secret, redacted, msg=f"secret leaked: {secret}")

        # Multiple turn.completed events PLUS cumulative thread.completed must NOT double-count
        jsonl = "\n".join(
            [
                '{"type":"thread.started","thread_id":"t1"}',
                '{"type":"turn.completed","usage":{"input_tokens":100,"cached_input_tokens":20,"output_tokens":30}}',
                '{"type":"turn.completed","usage":{"input_tokens":150,"cached_input_tokens":50,"output_tokens":45}}',
                '{"type":"thread.completed","usage":{"input_tokens":250,"cached_input_tokens":70,"output_tokens":75}}',
                '{"type":"response.completed","response":{"usage":{"input_tokens":250,"output_tokens":75}}}',
            ]
        )
        self.assertEqual(_parse_codex_jsonl_usage(jsonl), (250, 75, 70, []))

    def test_partial_install_auth_failure_still_cleans_auth_and_resolves_symlinks(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            cj_dir, codex_dir, real_auth = _create_fake_host_bins(root)
            log_dir = root / "agent-logs"

            # Symlink auth.json and codex binary to verify .resolve() dereferencing
            link_auth = root / "auth_link.json"
            os.symlink(real_auth, link_auth)
            link_codex_dir = root / "codex_links"
            (link_codex_dir / "linux-arm64").mkdir(parents=True)
            os.symlink(
                codex_dir / "linux-arm64" / "codex",
                link_codex_dir / "linux-arm64" / "codex",
            )

            # Fail chmod on auth.json AFTER copy_to_container succeeded
            container = _FakeContainer(arch="aarch64", fail_chmod_auth=True)
            session = _FakeSession(container)
            agent = CourtJesterCodexAgent(
                policy="baseline",
                cj_bin_dir=cj_dir,
                codex_bin_dir=link_codex_dir,
                auth_path=link_auth,
            )
            res = agent.perform_task("Check auth cleanup", session, logging_dir=log_dir)
            self.assertEqual(res.failure_mode, FailureMode.UNKNOWN_AGENT_ERROR)
            self.assertEqual(container.codex_call_count, 0)
            self.assertFalse(container.auth_exists)

            # Symlinks were dereferenced to real target paths before copy_to_container
            copied_map = {dest: src for src, dest in container.copied_files}
            self.assertEqual(Path(copied_map["/usr/local/bin/codex"]), (codex_dir / "linux-arm64" / "codex").resolve())
            self.assertEqual(Path(copied_map["/root/.codex/auth.json"]), real_auth.resolve())

            telemetry = json.loads((log_dir / "cj_telemetry.json").read_text(encoding="utf-8"))
            self.assertTrue(telemetry["auth_cleaned"])

    def test_codex_home_pinned_and_fatal_zero_token_attempt0_sets_error(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            cj_dir, codex_dir, auth_path = _create_fake_host_bins(root)
            log_dir = root / "agent-logs"

            # Fatal nonzero exit with 0 tokens (e.g. 401 auth failure) must skip retry pass
            container = _FakeContainer(
                codex_outcomes=[(1, "", "401 Unauthorized\n")],
            )
            session = _FakeSession(container)
            agent = CourtJesterCodexAgent(
                policy="retry-once-no-verify",
                cj_bin_dir=cj_dir,
                codex_bin_dir=codex_dir,
                auth_path=auth_path,
            )
            res = agent.perform_task("Task", session, logging_dir=log_dir)
            self.assertEqual(res.failure_mode, FailureMode.UNKNOWN_AGENT_ERROR)
            self.assertEqual(container.codex_call_count, 1)
            self.assertFalse(container.auth_exists)

            codex_calls = [
                kw for cmd, kw in container.calls if "/usr/local/bin/codex" in cmd and "exec" in cmd
            ]
            self.assertEqual(codex_calls[0]["environment"]["CODEX_HOME"], "/root/.codex")

    def test_timeout_cleanup_attempt0_and_attempt1_skips_round2(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            cj_dir, codex_dir, auth_path = _create_fake_host_bins(root)

            # 1. Attempt 0 timeout (exit 124) -> AGENT_TIMEOUT, skips verify, cleans auth
            c1 = _FakeContainer(codex_outcomes=[(124, "", "")])
            agent1 = CourtJesterCodexAgent(
                policy="repair-loop", cj_bin_dir=cj_dir, codex_bin_dir=codex_dir, auth_path=auth_path
            )
            res1 = agent1.perform_task("Slow task", _FakeSession(c1), logging_dir=root / "logs1")
            self.assertEqual(res1.failure_mode, FailureMode.AGENT_TIMEOUT)
            self.assertEqual(c1.verify_call_count, 0)
            self.assertFalse(c1.auth_exists)
            tel1 = json.loads((root / "logs1" / "cj_telemetry.json").read_text(encoding="utf-8"))
            self.assertTrue(tel1["auth_cleaned"])

            # 2. Attempt 1 (repair) timeout -> AGENT_TIMEOUT, skips Round 2 verify, cleans auth
            c2 = _FakeContainer(
                changed_git_files=["src/rate.py"],
                verify_reports=[_sample_report("fail")],
                codex_outcomes=[
                    (0, '{"type":"turn.completed","usage":{"input_tokens":100,"output_tokens":20}}\n', ""),
                    (124, "", ""),
                ],
            )
            agent2 = CourtJesterCodexAgent(
                policy="repair-loop", cj_bin_dir=cj_dir, codex_bin_dir=codex_dir, auth_path=auth_path
            )
            res2 = agent2.perform_task("Repair timeout", _FakeSession(c2), logging_dir=root / "logs2")
            self.assertEqual(res2.failure_mode, FailureMode.AGENT_TIMEOUT)
            self.assertEqual(c2.verify_call_count, 1)  # Round 1 only; Round 2 skipped
            self.assertFalse(c2.auth_exists)
            tel2 = json.loads((root / "logs2" / "cj_telemetry.json").read_text(encoding="utf-8"))
            self.assertTrue(tel2["auth_cleaned"])
            self.assertEqual(tel2["verify_round2"], [])

    def test_git_changed_detection_pre_dirty_added_untracked_and_round2_priority(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            cj_dir, codex_dir, auth_path = _create_fake_host_bins(root)
            log_dir = root / "agent-logs"

            # Pre-dirty:
            # - src/pre_unchanged.py stays same hash -> excluded
            # - src/pre_edited.py changes hash -> included, uses snapshot diff -u -L
            # - tests/test_ignore.py -> excluded at snapshot stage
            # Clean-at-HEAD edited: z_failing.py -> uses git diff --no-ext-diff --src-prefix=a/ --dst-prefix=b/
            # Newly committed (--diff-filter=A): brand_added.py -> omits --diff-file
            # Untracked: new_untracked.py -> omits --diff-file
            # In Round 2, 4 files exist while max_verify_files=2 -> z_failing.py MUST be prioritized first!
            container = _FakeContainer(
                pre_dirty_git_status=[
                    " M src/pre_unchanged.py",
                    " M src/pre_edited.py",
                    " M tests/test_ignore.py",
                ],
                file_hashes_seq={
                    "src/pre_unchanged.py": ["h_same", "h_same"],
                    "src/pre_edited.py": ["h_before", "h_after", "h_after"],
                },
                changed_git_files=[
                    "src/pre_unchanged.py",
                    "src/pre_edited.py",
                    "z_failing.py",
                    "brand_added.py",
                ],
                added_git_files=["brand_added.py"],
                untracked_git_files=["new_untracked.py"],
                changed_git_files_round2=[
                    "a_extra.py",
                    "b_extra.py",
                    "c_extra.py",
                    "z_failing.py",
                ],
                verify_reports=[
                    _sample_report("pass"),  # brand_added.py
                    _sample_report("pass"),  # new_untracked.py
                    _sample_report("pass"),  # src/pre_edited.py
                    _sample_report("fail"),  # z_failing.py (Round 1 fail!)
                    _sample_report("pass"),  # Round 2 #1: z_failing.py (prioritized!)
                    _sample_report("pass"),  # Round 2 #2: a_extra.py
                ],
                codex_outcomes=[
                    (0, '{"type":"turn.completed","usage":{"input_tokens":100,"output_tokens":20}}\n', ""),
                    (0, '{"type":"turn.completed","usage":{"input_tokens":80,"output_tokens":15}}\n', ""),
                ],
            )
            agent = CourtJesterCodexAgent(
                policy="repair-loop",
                cj_bin_dir=cj_dir,
                codex_bin_dir=codex_dir,
                auth_path=auth_path,
                max_verify_files=4,
            )
            # Run Round 1 with max_verify_files=4, then verify Round 2 prioritization order
            agent.perform_task("Edit repo", _FakeSession(container), logging_dir=log_dir)

            telemetry = json.loads((log_dir / "cj_telemetry.json").read_text(encoding="utf-8"))
            self.assertEqual(
                telemetry["changed_files_checked"],
                ["brand_added.py", "new_untracked.py", "src/pre_edited.py", "z_failing.py"],
            )
            self.assertNotIn("src/pre_unchanged.py", telemetry["changed_files_checked"])

            # Verify diff generation commands used portable -L for pre_edited and safe git diff for z_failing
            sh_scripts = [
                cmd[2] if cmd[0] == "sh" else cmd[6]
                for cmd, _ in container.calls
                if (len(cmd) >= 3 and cmd[:2] == ["sh", "-c"])
                or (len(cmd) >= 7 and cmd[4:6] == ["sh", "-c"])
            ]
            self.assertTrue(any("diff -u -L a/src/pre_edited.py -L b/src/pre_edited.py" in s for s in sh_scripts))
            self.assertTrue(
                any(
                    "safe.directory=*" in s
                    and "core.quotepath=false" in s
                    and "--no-ext-diff --no-color --src-prefix=a/ --dst-prefix=b/" in s
                    and "z_failing.py" in s
                    for s in sh_scripts
                )
            )
            # Round 2 MUST put z_failing.py first!
            self.assertEqual(telemetry["verify_round2"][0]["relpath"], "z_failing.py")

    def test_real_diff_headers_and_snapshot_script_pruning(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            repo = Path(tmp) / "repo"
            (repo / "pkg").mkdir(parents=True)
            (repo / "tests").mkdir()
            (repo / "site-packages" / "dep").mkdir(parents=True)
            (repo / "pkg" / "calc.py").write_text(
                "def untouched(x: int) -> int:\n    return 1 // 0\n\ndef add(x: int) -> int:\n    return x + 1\n",
                encoding="utf-8",
            )
            (repo / "tests" / "test_secret.py").write_text("assert True\n", encoding="utf-8")
            (repo / "site-packages" / "dep" / "lib.py").write_text("x = 1\n", encoding="utf-8")

            # 1. Non-git snapshot script must prune tests/ and site-packages/
            snap_dir = Path(tmp) / "snap"
            snap_proc = subprocess.run(
                ["python3", "-c", _CONTAINER_SNAPSHOT_PY, str(repo), str(snap_dir)],
                capture_output=True,
                text=True,
                check=True,
            )
            snap_hashes = json.loads(snap_proc.stdout)
            self.assertEqual(list(snap_hashes.keys()), ["pkg/calc.py"])
            self.assertTrue((snap_dir / "pkg" / "calc.py").is_file())
            self.assertFalse((snap_dir / "tests").exists())
            self.assertFalse((snap_dir / "site-packages").exists())

            # 2. Non-git portable `diff -u -L` produces exact a/<rel>, b/<rel> headers
            (repo / "pkg" / "calc.py").write_text(
                "def untouched(x: int) -> int:\n    return 1 // 0\n\ndef add(x: int) -> int:\n    return 10 // x\n",
                encoding="utf-8",
            )
            diff_proc = subprocess.run(
                [
                    "diff",
                    "-u",
                    "-L",
                    "a/pkg/calc.py",
                    "-L",
                    "b/pkg/calc.py",
                    str(snap_dir / "pkg" / "calc.py"),
                    str(repo / "pkg" / "calc.py"),
                ],
                capture_output=True,
                text=True,
            )
            self.assertEqual(diff_proc.returncode, 1)
            self.assertIn("--- a/pkg/calc.py\n", diff_proc.stdout)
            self.assertIn("+++ b/pkg/calc.py\n", diff_proc.stdout)

            # 3. Real git diff with mnemonicPrefix=true STILL produces a/ and b/ with our flags
            git_repo = Path(tmp) / "git_repo"
            (git_repo / "pkg").mkdir(parents=True)
            (git_repo / "pkg" / "calc.py").write_text("def f(x):\n    return x\n", encoding="utf-8")
            subprocess.run(["git", "init"], cwd=git_repo, check=True, capture_output=True)
            subprocess.run(["git", "config", "user.email", "t@t.local"], cwd=git_repo, check=True)
            subprocess.run(["git", "config", "user.name", "Test"], cwd=git_repo, check=True)
            subprocess.run(["git", "config", "diff.mnemonicPrefix", "true"], cwd=git_repo, check=True)
            subprocess.run(["git", "add", "."], cwd=git_repo, check=True)
            subprocess.run(["git", "commit", "-m", "init"], cwd=git_repo, check=True, capture_output=True)
            (git_repo / "pkg" / "calc.py").write_text("def f(x):\n    return 1 // x\n", encoding="utf-8")
            gdiff = subprocess.run(
                [
                    "git",
                    "-c",
                    "safe.directory=*",
                    "-c",
                    "core.quotepath=false",
                    "diff",
                    "--no-ext-diff",
                    "--no-color",
                    "--src-prefix=a/",
                    "--dst-prefix=b/",
                    "HEAD",
                    "--",
                    "pkg/calc.py",
                ],
                cwd=git_repo,
                capture_output=True,
                text=True,
                check=True,
            )
            self.assertIn("--- a/pkg/calc.py\n", gdiff.stdout)
            self.assertIn("+++ b/pkg/calc.py\n", gdiff.stdout)

    def test_summarize_verify_report_v0219_minimal_schema(self) -> None:
        # 1. Integer no_inputs_reached in minimal schema (real v0.2.19 format)
        no_inputs_report = {
            "schema_version": 3,
            "verdict": "inconclusive",
            "strength": "runtime_smoke",
            "summary": {
                "fuzz_no_inputs_reached": 1,
                "functions_blocked_module_load": 0,
                "coverage": {"blocked": 0, "no_inputs_reached": 1},
            },
            "behavioral_checking": {"blocked": 0, "no_inputs_reached": 1},
            "stages": [
                {"name": "parse", "status": "passed", "duration_ms": 1},
                {
                    "name": "execute",
                    "status": "inconclusive",
                    "duration_ms": 20,
                    "message": "1 surface(s) reached no valid inputs",
                    "detail": {"no_inputs_reached": 1, "valid_invocations": 0, "findings": []},
                },
            ],
        }
        s_noin = _summarize_verify_report(
            no_inputs_report,
            relpath="mod.py",
            abs_path="/app/mod.py",
            language="python",
            diff_used=False,
            outcome=ExecOutcome(3, "", ""),
        )
        self.assertTrue(s_noin["no_inputs_reached"])
        self.assertFalse(s_noin["module_load_blocked"])

        # 2. Python ModuleNotFoundError in minimal schema (where execute.detail strips module_load_blocked)
        py_modload_report = {
            "schema_version": 3,
            "verdict": "inconclusive",
            "strength": "static_checked",
            "summary": {"functions_blocked_module_load": 0, "coverage": {"blocked": 0, "no_inputs_reached": 0}},
            "stages": [
                {"name": "parse", "status": "passed", "duration_ms": 1},
                {
                    "name": "execute",
                    "status": "inconclusive",
                    "duration_ms": 15,
                    "message": "Traceback...\nModuleNotFoundError: No module named 'foo'",
                    "detail": {"no_inputs_reached": 0, "valid_invocations": 0, "findings": []},
                },
            ],
        }
        s_py = _summarize_verify_report(
            py_modload_report,
            relpath="mod.py",
            abs_path="/app/mod.py",
            language="python",
            diff_used=False,
            outcome=ExecOutcome(3, "", ""),
        )
        self.assertTrue(s_py["module_load_blocked"])

        # 3. Bulky repro.snippet stripped from terminal_cause
        bloat_report = _sample_report("fail")
        bloat_report["stages"][1]["detail"]["findings"][0]["repro"]["snippet"] = "x" * 10000
        s_fail = _summarize_verify_report(
            bloat_report,
            relpath="mod.py",
            abs_path="/app/mod.py",
            language="python",
            diff_used=False,
            outcome=ExecOutcome(1, "", ""),
        )
        self.assertNotIn("snippet", s_fail["terminal_cause"]["finding"]["repro"])

    def test_collect_results_tb_lock_partial_run_and_edge_cases(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            run_dir = Path(tmp) / "custom_run_name"
            task_id = "sanitize-git-repo.hard"
            trial_name = f"{task_id}.2-of-3.run-1-of-x"
            tdir = run_dir / task_id / trial_name
            (tdir / "agent-logs").mkdir(parents=True)

            # Real tb: run_metadata.json has agent_kwargs=None and commit_hash="unknown"
            (run_dir / "run_metadata.json").write_text(
                json.dumps(
                    {
                        "run_id": "custom_run_name",
                        "dataset_name": "terminal-bench-core",
                        "dataset_version": "0.1.1",
                        "agent_kwargs": None,
                        "commit_hash": "unknown",
                    }
                ),
                encoding="utf-8",
            )
            # tb.lock has the true harness version and agent extra_kwargs.policy!
            (run_dir / "tb.lock").write_text(
                json.dumps(
                    {
                        "harness": {"package": "terminal-bench", "version": "0.2.18"},
                        "agent": {"name": "court-jester-codex", "extra_kwargs": {"policy": "repair-loop"}},
                        "dataset": {"name": "terminal-bench-core", "version": "0.1.1"},
                    }
                ),
                encoding="utf-8",
            )
            # Partial run: NO top-level results.json, ONLY per-trial results.json
            (tdir / "results.json").write_text(
                json.dumps(
                    {
                        "trial_name": trial_name,
                        "task_id": task_id,
                        "is_resolved": True,
                        "failure_mode": "unset",
                        "total_input_tokens": 500,
                        "total_output_tokens": 100,
                    }
                ),
                encoding="utf-8",
            )
            # Telemetry missing policy -> must infer from tb.lock!
            (tdir / "agent-logs" / "cj_telemetry.json").write_text(
                json.dumps(
                    {
                        "court_jester_applicable": True,
                        "court_jester_verify_failures": 1,
                        "court_jester_repair_attempts": 1,
                        "repaired_after_verify_failure": False,
                        "court_jester_blocked_final": False,
                        "verify_infra_error": True,
                        "auth_cleaned": True,
                    }
                ),
                encoding="utf-8",
            )

            records = load_run_directory(run_dir)
            self.assertEqual(len(records), 1)
            rec = records[0]
            self.assertEqual(rec["terminal_bench_version"], "0.2.18")
            self.assertEqual(rec["policy"], "repair-loop")
            self.assertEqual(rec["attempt_index"], 1)  # 2-of-3 -> 0-based index 1
            # Round-2 infra error + TB pass (not blocked) must NOT be misclassified as verify_false_positive
            self.assertEqual(rec["failure_category"], "success")

            # _extract_attempt_index ignores non-numeric -of- tokens
            self.assertEqual(_extract_attempt_index("task-1-of-a.3-of-5.run", {"task": 0}, "task"), 2)

            # verify_infra_error + TB fail must NOT appear in cj_passed_tb_failed_tasks
            (tdir / "results.json").write_text(
                json.dumps(
                    {
                        "trial_name": trial_name,
                        "task_id": task_id,
                        "is_resolved": False,
                        "failure_mode": "unset",
                    }
                ),
                encoding="utf-8",
            )
            (tdir / "agent-logs" / "cj_telemetry.json").write_text(
                json.dumps(
                    {
                        "court_jester_applicable": True,
                        "court_jester_verify_failures": 0,
                        "verify_infra_error": True,
                        "cj_binary_provenance": "unavailable",
                        "auth_cleaned": True,
                    }
                ),
                encoding="utf-8",
            )
            summary = collect_pilot_results(run_dirs=[str(run_dir)], bootstrap_samples=100)
            self.assertEqual(summary["pooled"]["false_positives"]["cj_passed_tb_failed_tasks"], [])

            # run_pilot fractional timeout formatting preserves sub-second values
            kw = dict(
                _build_agent_kwargs(
                    policy="baseline",
                    model_name="gpt-6.1-sol",
                    reasoning_effort="low",
                    cj_bin_dir="/tmp/cj",
                    codex_bin_dir="/tmp/codex",
                    auth_path="/tmp/auth.json",
                    attempt0_timeout_sec=360.0,
                    repair_timeout_sec=240.5,
                    verify_timeout_sec=0.5,
                    max_verify_files=5,
                    allow_musl_fallback=True,
                )
            )
            self.assertEqual(kw["attempt0_timeout_sec"], "360")
            self.assertEqual(kw["repair_timeout_sec"], "240.5")
            self.assertEqual(kw["verify_timeout_sec"], "0.5")


class TestOptInTestQualityMutantLoop(unittest.TestCase):
    def _report_with_mutants(self, *, survived: int, killed: int = 1) -> dict[str, Any]:
        mutants: list[dict[str, Any]] = []
        for idx in range(survived):
            mutants.append(
                {
                    "mutation": {
                        "id": f"m_surv_{idx}",
                        "function": "parse_rate",
                        "line": 14 + idx,
                        "operator": "comparison_boundary",
                        "original": "<",
                        "replacement": "<=",
                        "witness": "boundary where left == right",
                    },
                    "outcome": "survived",
                    "reason": "test passed after changing `<` to `<=`; exercise the boundary where left == right",
                    "entered_mutated_surface": True,
                    "test_status": "passed",
                }
            )
        for idx in range(killed):
            mutants.append(
                {
                    "mutation": {
                        "id": f"m_kill_{idx}",
                        "function": "parse_rate",
                        "line": 10 + idx,
                        "operator": "return_constant",
                        "original": "return rate",
                        "replacement": "return 0",
                        "witness": "non-zero return value",
                    },
                    "outcome": "killed",
                    "reason": "authoritative test failed after entering the mutated surface",
                    "entered_mutated_surface": True,
                    "test_status": "failed",
                }
            )
        return {
            "schema_version": 3,
            "verdict": "pass",
            "strength": "authoritative_tests",
            "summary": {"passed": True},
            "stages": [
                {"name": "parse", "status": "passed", "duration_ms": 3},
                {"name": "test", "status": "passed", "duration_ms": 25, "detail": {}},
                {
                    "name": "test_quality",
                    "status": "advisory" if survived > 0 else "passed",
                    "duration_ms": 40,
                    "detail": {
                        "experimental": False,
                        "mode": "advisory",
                        "max_mutants": 4,
                        "baseline_eligible": True,
                        "counts": {
                            "planned": survived + killed,
                            "killed": killed,
                            "survived": survived,
                            "invalid": 0,
                            "blocked": 0,
                            "no_coverage": 0,
                        },
                        "mutants": mutants,
                    },
                },
            ],
        }

    def test_test_quality_kwargs_parsing_and_test_file_discovery(self) -> None:
        default_agent = CourtJesterCodexAgent(policy="repair-loop")
        self.assertEqual(default_agent.test_quality_mutants, 0)
        self.assertFalse(default_agent.repair_on_survived_mutants)

        enabled_agent = CourtJesterCodexAgent(
            policy="repair-loop",
            test_quality_mutants="4",
            repair_on_survived_mutants="true",
        )
        self.assertEqual(enabled_agent.test_quality_mutants, 4)
        self.assertTrue(enabled_agent.repair_on_survived_mutants)

        with self.assertRaises(ValueError):
            CourtJesterCodexAgent(policy="repair-loop", test_quality_mutants="-1")
        with self.assertRaises(ValueError):
            CourtJesterCodexAgent(policy="repair-loop", test_quality_mutants=True)
        with self.assertRaises(ValueError):
            CourtJesterCodexAgent(
                policy="repair-loop", repair_on_survived_mutants="maybe"
            )

        # Workspace test-file filter strictly rejects /tests and external paths
        self.assertTrue(is_workspace_test_file("tests/test_rate.py", "python"))
        self.assertTrue(is_workspace_test_file("src/rate_test.py", "python"))
        self.assertFalse(is_workspace_test_file("/tests/test_rate.py", "python"))
        self.assertFalse(is_workspace_test_file("../tests/test_rate.py", "python"))
        self.assertFalse(is_workspace_test_file("tests/conftest.py", "python"))
        self.assertFalse(is_workspace_test_file("tests/__init__.py", "python"))

        # Changed test selection picks matching modified test file inside workdir
        self.assertEqual(
            select_changed_test_file_for_source(
                "src/rate.py",
                "python",
                ["src/rate.py", "tests/test_other.py", "tests/test_rate.py", "/tests/test_rate.py"],
            ),
            "tests/test_rate.py",
        )

        # run_pilot _build_agent_kwargs omits opt-in flags by default and includes them when enabled
        kw_off = dict(
            _build_agent_kwargs(
                policy="repair-loop",
                model_name="gpt-6.1-sol",
                reasoning_effort="low",
                cj_bin_dir="/tmp/cj",
                codex_bin_dir="/tmp/codex",
                auth_path="/tmp/auth.json",
                attempt0_timeout_sec=360.0,
                repair_timeout_sec=240.0,
                verify_timeout_sec=45.0,
                max_verify_files=5,
                allow_musl_fallback=True,
            )
        )
        self.assertNotIn("test_quality_mutants", kw_off)
        self.assertNotIn("repair_on_survived_mutants", kw_off)

        kw_on = dict(
            _build_agent_kwargs(
                policy="repair-loop",
                model_name="gpt-6.1-sol",
                reasoning_effort="low",
                cj_bin_dir="/tmp/cj",
                codex_bin_dir="/tmp/codex",
                auth_path="/tmp/auth.json",
                attempt0_timeout_sec=360.0,
                repair_timeout_sec=240.0,
                verify_timeout_sec=45.0,
                max_verify_files=5,
                allow_musl_fallback=True,
                test_quality_mutants=4,
                repair_on_survived_mutants=True,
            )
        )
        self.assertEqual(kw_on["test_quality_mutants"], "4")
        self.assertEqual(kw_on["repair_on_survived_mutants"], "True")

    def test_survived_mutants_recorded_without_repair_when_repair_flag_false(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            cj_dir, codex_dir, auth_path = _create_fake_host_bins(root)
            log_dir = root / "agent-logs"

            container = _FakeContainer(
                changed_git_files=["src/rate.py", "tests/test_rate.py"],
                verify_reports=[self._report_with_mutants(survived=2, killed=1)],
            )
            session = _FakeSession(container)
            agent = CourtJesterCodexAgent(
                policy="repair-loop",
                cj_bin_dir=cj_dir,
                codex_bin_dir=codex_dir,
                auth_path=auth_path,
                test_quality_mutants=4,
                repair_on_survived_mutants=False,
            )
            agent.perform_task("Fix parse_rate", session, logging_dir=log_dir)

            # Verify CLI received --test-file inside workdir and --test-quality 4
            verify_cmds = [
                cmd
                for cmd, _ in container.calls
                if "/usr/local/bin/court-jester" in cmd and "verify" in cmd
            ]
            self.assertEqual(len(verify_cmds), 1)
            self.assertIn("--test-file", verify_cmds[0])
            self.assertEqual(
                verify_cmds[0][verify_cmds[0].index("--test-file") + 1],
                "/testbed/tests/test_rate.py",
            )
            self.assertIn("--test-quality", verify_cmds[0])
            self.assertEqual(
                verify_cmds[0][verify_cmds[0].index("--test-quality") + 1], "4"
            )
            # With repair_on_survived_mutants=False, Codex only runs once (no hardening pass)
            self.assertEqual(container.codex_call_count, 1)

            telemetry = json.loads((log_dir / "cj_telemetry.json").read_text(encoding="utf-8"))
            self.assertEqual(telemetry["test_quality_mutants"], 4)
            self.assertFalse(telemetry["repair_on_survived_mutants"])
            self.assertEqual(telemetry["survived_mutants_count"], 2)
            self.assertEqual(len(telemetry["survived_mutants"]), 2)
            self.assertEqual(telemetry["survived_mutants"][0]["function"], "parse_rate")
            self.assertEqual(telemetry["survived_mutants"][0]["test_file"], "tests/test_rate.py")
            self.assertIsNone(telemetry["repair_trigger"])

    def test_repair_on_survived_mutants_triggers_targeted_hardening_pass(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            cj_dir, codex_dir, auth_path = _create_fake_host_bins(root)
            log_dir = root / "agent-logs"

            round1_report = self._report_with_mutants(survived=2, killed=1)
            round2_report = self._report_with_mutants(survived=0, killed=3)
            container = _FakeContainer(
                changed_git_files=["src/rate.py", "tests/test_rate.py"],
                verify_reports=[round1_report, round2_report],
                codex_outcomes=[
                    (0, '{"type":"turn.completed","usage":{"input_tokens":300,"output_tokens":70}}\n', ""),
                    (0, '{"type":"turn.completed","usage":{"input_tokens":250,"output_tokens":60}}\n', ""),
                ],
            )
            session = _FakeSession(container)
            agent = CourtJesterCodexAgent(
                policy="repair-loop",
                cj_bin_dir=cj_dir,
                codex_bin_dir=codex_dir,
                auth_path=auth_path,
                test_quality_mutants=4,
                repair_on_survived_mutants=True,
            )
            res = agent.perform_task("Fix parse_rate", session, logging_dir=log_dir)

            self.assertEqual(res.failure_mode, FailureMode.NONE)
            self.assertEqual(container.codex_call_count, 2)
            self.assertEqual(container.verify_call_count, 2)

            codex_cmds = [
                cmd
                for cmd, _ in container.calls
                if "/usr/local/bin/codex" in cmd and "exec" in cmd
            ]
            hardening_prompt = codex_cmds[1][-1]
            self.assertIn("test-quality mutation feedback", hardening_prompt)
            self.assertIn("parse_rate", hardening_prompt)
            self.assertIn("`<` -> `<=`", hardening_prompt)
            self.assertIn("boundary where left == right", hardening_prompt)

            telemetry = json.loads((log_dir / "cj_telemetry.json").read_text(encoding="utf-8"))
            self.assertEqual(telemetry["repair_trigger"], "survived_mutants")
            self.assertEqual(telemetry["court_jester_repair_attempts"], 1)
            self.assertEqual(telemetry["survived_mutants_count"], 2)
            self.assertEqual(telemetry["survived_mutants_count_final"], 0)
            self.assertTrue(telemetry["mutants_reduced_after_hardening"])
            self.assertFalse(telemetry["court_jester_blocked_final"])

            # Direct helper sanity check
            counts, survived = extract_survived_mutants(round1_report, relpath="src/rate.py")
            self.assertEqual(counts["survived"], 2)
            self.assertEqual(len(survived), 2)
            formatted = format_test_quality_feedback(
                [{"path": "/testbed/src/rate.py", "test_file": "/testbed/tests/test_rate.py", "response": round1_report}],
                workspace=Path("/testbed"),
            )
            self.assertIn("File: src/rate.py (test: tests/test_rate.py)", formatted)
            self.assertIn("Survived mutant in parse_rate (line 14, comparison_boundary)", formatted)

    def test_select_changed_test_file_matches_shared_package_dir_and_single_source_fallback(
        self,
    ) -> None:
        # pylint-8898 regression: editing 2 test files under tests/config/ must still match
        # pylint/config/argument.py via shared package segment `config`.
        matched = select_changed_test_file_for_source(
            "pylint/config/argument.py",
            "python",
            [
                "pylint/config/argument.py",
                "tests/config/test_argparse_config.py",
                "tests/config/test_config.py",
            ],
            eligible_source_count=1,
        )
        self.assertEqual(matched, "tests/config/test_config.py")

        # Single eligible source file fallback even when test dir doesn't overlap.
        fallback = select_changed_test_file_for_source(
            "pkg/core.py",
            "python",
            ["pkg/core.py", "tests/test_alpha.py", "tests/test_beta.py"],
            eligible_source_count=1,
        )
        self.assertEqual(fallback, "tests/test_beta.py")

        # Trailing package suffixes for sibling discovery (e.g. Django layout)
        siblings = _sibling_test_candidates("django/db/migrations/recorder.py", "python")
        self.assertIn("tests/db/migrations/test_recorder.py", siblings)
        self.assertIn("tests/migrations/test_recorder.py", siblings)

        # django-15252 regression: non-test helper modules under tests/ must NOT hijack --test-file
        self.assertFalse(is_workspace_test_file("tests/migrations/routers.py", "python"))
        self.assertFalse(is_workspace_test_file("tests/migrations/models.py", "python"))
        self.assertTrue(is_workspace_test_file("tests/migrations/test_loader.py", "python"))
        self.assertTrue(is_workspace_test_file("tests/migrations/tests.py", "python"))
        self.assertEqual(
            select_changed_test_file_for_source(
                "django/db/migrations/recorder.py",
                "python",
                [
                    "django/db/migrations/recorder.py",
                    "tests/migrations/routers.py",
                    "tests/migrations/test_loader.py",
                ],
                eligible_source_count=1,
            ),
            "tests/migrations/test_loader.py",
        )

    def test_save_attempt0_patch_records_repair_changed_workspace_and_writes_patches(
        self,
    ) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            cj_dir, codex_dir, auth_path = _create_fake_host_bins(root)
            log_dir = root / "agent-logs"

            patch_a0 = b"diff --git a/src/rate.py b/src/rate.py\n+attempt0\n"
            patch_final = b"diff --git a/src/rate.py b/src/rate.py\n+repaired\n"
            container = _FakeContainer(
                changed_git_files=["src/rate.py", "tests/test_rate.py"],
                verify_reports=[
                    self._report_with_mutants(survived=1, killed=1),
                    self._report_with_mutants(survived=0, killed=2),
                ],
                workspace_patches=[patch_a0, patch_final],
            )
            session = _FakeSession(container)
            agent = CourtJesterCodexAgent(
                policy="repair-loop",
                cj_bin_dir=cj_dir,
                codex_bin_dir=codex_dir,
                auth_path=auth_path,
                test_quality_mutants=4,
                repair_on_survived_mutants=True,
                save_attempt0_patch=True,
            )
            res = agent.perform_task("Fix rate", session, logging_dir=log_dir)
            self.assertEqual(res.failure_mode, FailureMode.NONE)
            self.assertEqual((log_dir / "attempt0.patch").read_bytes(), patch_a0)
            self.assertEqual((log_dir / "final.patch").read_bytes(), patch_final)

            telemetry = json.loads((log_dir / "cj_telemetry.json").read_text(encoding="utf-8"))
            self.assertTrue(telemetry["save_attempt0_patch"])
            self.assertTrue(telemetry["repair_changed_workspace"])
            self.assertEqual(
                telemetry["attempt0_patch_sha256"], hashlib.sha256(patch_a0).hexdigest()
            )
            self.assertEqual(
                telemetry["final_patch_sha256"], hashlib.sha256(patch_final).hexdigest()
            )

    def test_patch_replay_agent_replays_patch_and_fails_closed_on_apply_error(
        self,
    ) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            patch_file = root / "attempt0.patch"
            patch_bytes = b"diff --git a/a.py b/a.py\n+fixed\n"
            patch_file.write_bytes(patch_bytes)

            ok_log = root / "ok-logs"
            ok_container = _FakeContainer(git_apply_exit_code=0)
            ok_session = _FakeSession(ok_container)
            replay = PatchReplayAgent(
                patch_path=patch_file,
                source_run_id="run-1",
                attempt0_input_tokens=1234,
                attempt0_output_tokens=56,
                attempt0_duration_ms=4200,
            )
            res = replay.perform_task("ignored", ok_session, logging_dir=ok_log)
            self.assertEqual(res.failure_mode, FailureMode.NONE)
            self.assertEqual(res.total_input_tokens, 1234)
            self.assertEqual(res.total_output_tokens, 56)
            tel = json.loads((ok_log / "cj_telemetry.json").read_text(encoding="utf-8"))
            self.assertEqual(tel["policy"], "baseline")
            self.assertTrue(tel["paired_replay"])
            self.assertEqual(tel["apply_exit_code"], 0)
            self.assertEqual(
                tel["replayed_patch_sha256"], hashlib.sha256(patch_bytes).hexdigest()
            )

            bad_log = root / "bad-logs"
            bad_container = _FakeContainer(git_apply_exit_code=1)
            bad_session = _FakeSession(bad_container)
            bad_res = replay.perform_task("ignored", bad_session, logging_dir=bad_log)
            self.assertEqual(bad_res.failure_mode, FailureMode.UNKNOWN_AGENT_ERROR)
            bad_tel = json.loads((bad_log / "cj_telemetry.json").read_text(encoding="utf-8"))
            self.assertEqual(bad_tel["apply_exit_code"], 1)

    def test_materialize_identical_baseline_and_collect_paired_results(self) -> None:
        from bench.external.terminal_bench.run_paired_fork import (
            materialize_identical_baseline_run,
        )

        with tempfile.TemporaryDirectory() as tmp:
            out = Path(tmp)
            repair_dir = out / "paired__demo-1__swebench-verified__repair-loop"
            baseline_dir = out / "paired__demo-1__swebench-verified__baseline"
            task_id = "pylint-dev__pylint-8898"
            trial_name = f"{task_id}.1-of-1.{repair_dir.name}"
            (repair_dir / task_id / trial_name / "agent-logs").mkdir(parents=True)

            repair_top = {
                "results": [
                    {
                        "task_id": task_id,
                        "trial_name": trial_name,
                        "is_resolved": True,
                        "failure_mode": "none",
                        "total_input_tokens": 500,
                        "total_output_tokens": 100,
                        "agent_started_at": "2026-12-09T17:00:00+00:00",
                        "agent_ended_at": "2026-12-09T17:01:00+00:00",
                    }
                ]
            }
            repair_tel = {
                "schema_version": 1,
                "policy": "repair-loop",
                "model_name": "gpt-6.1-sol",
                "reasoning_effort": "low",
                "container_arch": "arm64",
                "container_workdir": "/testbed",
                "attempt0_patch_sha256": "abc123",
                "auth_cleaned": True,
                "tokens": {
                    "attempt0_input": 400,
                    "attempt0_output": 80,
                    "total_input_tokens": 500,
                    "total_output_tokens": 100,
                },
                "timings_ms": {"attempt0_ms": 45000, "total_ms": 60000},
                "failure_mode": "none",
            }
            (repair_dir / "results.json").write_text(json.dumps(repair_top), encoding="utf-8")
            (repair_dir / task_id / trial_name / "agent-logs" / "cj_telemetry.json").write_text(
                json.dumps(repair_tel), encoding="utf-8"
            )

            materialize_identical_baseline_run(
                repair_run_dir=repair_dir,
                baseline_run_dir=baseline_dir,
                baseline_run_id=baseline_dir.name,
                task_id=task_id,
                repair_top_results=repair_top,
                repair_telemetry=repair_tel,
            )

            collected = collect_pilot_results(pilot_dir=out)
            paired = collected["pooled"]["paired_all"]["repair_loop_vs_baseline"]
            self.assertEqual(paired["eligible"], 1)
            self.assertEqual(paired["n11"], 1)
            self.assertEqual(paired["n01"], 0)
            self.assertEqual(paired["n10"], 0)
            self.assertEqual(paired["median_added_agent_wall_clock_ms"], 15000.0)
            self.assertEqual(paired["median_token_delta"], 120.0)

    def test_real_git_patch_capture_and_apply_roundtrip(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            repo = Path(tmp) / "repo"
            repo.mkdir()
            subprocess.run(["git", "init"], cwd=repo, check=True, capture_output=True)
            subprocess.run(["git", "config", "user.email", "t@example.com"], cwd=repo, check=True)
            subprocess.run(["git", "config", "user.name", "Test"], cwd=repo, check=True)
            (repo / "mod.py").write_text("def f(x):\n    return x\n", encoding="utf-8")
            subprocess.run(["git", "add", "mod.py"], cwd=repo, check=True)
            subprocess.run(["git", "commit", "-m", "init"], cwd=repo, check=True, capture_output=True)
            base_commit = subprocess.check_output(
                ["git", "rev-parse", "HEAD"], cwd=repo, text=True
            ).strip()

            # Modify tracked file + add new untracked file
            (repo / "mod.py").write_text("def f(x):\n    return x + 1\n", encoding="utf-8")
            (repo / "new_test.py").write_text("assert True\n", encoding="utf-8")

            tmp_idx = Path(tmp) / ".cj_patch_idx"
            env = dict(os.environ, GIT_INDEX_FILE=str(tmp_idx))
            subprocess.run(["git", "read-tree", base_commit], cwd=repo, env=env, check=True)
            subprocess.run(["git", "add", "-A", "--", "."], cwd=repo, env=env, check=True)
            patch_bytes = subprocess.check_output(
                ["git", "diff", "--cached", "--binary", "--no-ext-diff", "--no-color", base_commit],
                cwd=repo,
                env=env,
            )
            self.assertTrue(patch_bytes.strip())

            # Reset repo to clean HEAD and replay with exact PatchReplayAgent flags
            subprocess.run(["git", "checkout", "--", "mod.py"], cwd=repo, check=True)
            (repo / "new_test.py").unlink()
            patch_file = Path(tmp) / "attempt0.patch"
            patch_file.write_bytes(patch_bytes)
            subprocess.run(
                ["git", "apply", "--binary", str(patch_file)],
                cwd=repo,
                check=True,
                capture_output=True,
            )
            self.assertIn("return x + 1", (repo / "mod.py").read_text(encoding="utf-8"))
            self.assertTrue((repo / "new_test.py").is_file())

    def test_spec_oracle_helpers_decisions_authoring_errors_and_prompt_formatting(
        self,
    ) -> None:
        from bench.external.terminal_bench.spec_oracle import (
            choose_spec_oracle_relpath,
            decide_spec_oracle_action,
            extract_spec_test_outcome,
            format_spec_oracle_repair_prompt,
            is_likely_spec_authoring_error,
        )

        self.assertEqual(
            choose_spec_oracle_relpath(has_django_runtests=True, has_sympy_bin_test=False),
            ("tests/cj_spec_oracle/test_spec.py", ["tests/cj_spec_oracle"]),
        )
        self.assertEqual(
            choose_spec_oracle_relpath(has_django_runtests=False, has_sympy_bin_test=True),
            ("sympy/test_cj_spec_oracle.py", ["sympy/test_cj_spec_oracle.py"]),
        )
        self.assertEqual(
            choose_spec_oracle_relpath(has_django_runtests=False, has_sympy_bin_test=False),
            ("test_cj_spec_oracle.py", ["test_cj_spec_oracle.py"]),
        )

        # All 5 decision branches
        self.assertEqual(
            decide_spec_oracle_action(
                attempt0_verdict="pass",
                attempt0_has_assertion_failure=False,
                base_verdict=None,
                base_has_assertion_failure=False,
            ),
            (False, "spec_passed_attempt0"),
        )
        self.assertEqual(
            decide_spec_oracle_action(
                attempt0_verdict="inconclusive",
                attempt0_has_assertion_failure=False,
                base_verdict=None,
                base_has_assertion_failure=False,
            ),
            (False, "spec_inconclusive_attempt0"),
        )
        self.assertEqual(
            decide_spec_oracle_action(
                attempt0_verdict="fail",
                attempt0_has_assertion_failure=True,
                base_verdict="pass",
                base_has_assertion_failure=False,
            ),
            (True, "spec_regression_vs_base"),
        )
        self.assertEqual(
            decide_spec_oracle_action(
                attempt0_verdict="fail",
                attempt0_has_assertion_failure=True,
                base_verdict="fail",
                base_has_assertion_failure=True,
            ),
            (True, "spec_repro_still_failing"),
        )
        self.assertEqual(
            decide_spec_oracle_action(
                attempt0_verdict="fail",
                attempt0_has_assertion_failure=True,
                base_verdict="inconclusive",
                base_has_assertion_failure=False,
            ),
            (False, "spec_invalid_on_base"),
        )

        # Spec authoring error detection (missing fixture, NameError in spec vs real AssertionError)
        self.assertTrue(
            is_likely_spec_authoring_error(
                "E       fixture 'nonexistent' not found", "test_cj_spec_oracle.py"
            )
        )
        self.assertTrue(
            is_likely_spec_authoring_error(
                "test_cj_spec_oracle.py:7: NameError\nE   NameError: name 're' is not defined",
                "test_cj_spec_oracle.py",
            )
        )
        self.assertFalse(
            is_likely_spec_authoring_error(
                "test_cj_spec_oracle.py:7: AssertionError\nE   AssertionError: expected list",
                "test_cj_spec_oracle.py",
            )
        )

        # Passing `test` stage must report "pass" even when `coverage` stage is inconclusive
        tests_only_pass = {
            "schema_version": 3,
            "verdict": "inconclusive",
            "strength": "authoritative_tests",
            "summary": {"functions_analyzed": 2},
            "stages": [
                {"name": "test", "status": "passed", "duration_ms": 20, "detail": {"assertion_failure": False}},
                {"name": "coverage", "status": "inconclusive", "duration_ms": 0},
            ],
        }
        v, assert_fail, _ = extract_spec_test_outcome(tests_only_pass, spec_relpath="test_cj_spec_oracle.py")
        self.assertEqual((v, assert_fail), ("pass", False))

        # Minimal report without stage detail still extracts top-level diagnostics & assertion failure
        minimal_fail = {
            "schema_version": 3,
            "verdict": "fail",
            "strength": "authoritative_tests",
            "summary": {"functions_analyzed": 1},
            "diagnostics": [
                {
                    "domain": "target_code",
                    "impact": "gating",
                    "kind": "assertion_failure",
                    "message": "authoritative pytest test failed: FAILED test_cj_spec_oracle.py::test_type",
                }
            ],
            "stages": [
                {"name": "test", "status": "failed", "duration_ms": 12, "message": "AssertionError"},
            ],
        }
        mv, m_assert, m_summary = extract_spec_test_outcome(
            minimal_fail, spec_relpath="test_cj_spec_oracle.py"
        )
        self.assertEqual((mv, m_assert), ("fail", True))
        self.assertIn("FAILED test_cj_spec_oracle.py::test_type", m_summary)

        # Curly braces in issue/spec code must never raise formatting errors
        prompt = format_spec_oracle_repair_prompt(
            instruction="Handle regex `(foo{1,3})` and dict {'a': 1}",
            spec_relpath="test_cj_spec_oracle.py",
            spec_code="def test_it():\n    assert {'k': 1} == {'k': 2}\n",
            failure_summary="AssertionError: {'k': 1} != {'k': 2}",
            decision_reason="spec_repro_still_failing",
        )
        self.assertIn("(foo{1,3})", prompt)
        self.assertIn("STILL FAILS on your current edit", prompt)

    def _spec_test_report(
        self,
        *,
        test_status: str,
        assertion_failure: bool,
        stdout: str = "",
        non_target_blocking: bool = False,
    ) -> dict[str, Any]:
        verdict = {"passed": "pass", "failed": "fail", "inconclusive": "inconclusive"}[test_status]
        return {
            "schema_version": 3,
            "verdict": verdict,
            "strength": "authoritative_tests",
            "summary": {"functions_analyzed": 1},
            "stages": [
                {
                    "name": "test",
                    "status": test_status,
                    "duration_ms": 15,
                    "detail": {
                        "assertion_failure": assertion_failure,
                        "non_target_blocking": non_target_blocking,
                        "stdout": stdout,
                    },
                    "message": stdout if test_status != "passed" else None,
                }
            ],
        }

    def test_spec_oracle_repro_triggers_repair_reverifies_and_cleans_before_round2(
        self,
    ) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            cj_dir, codex_dir, auth_path = _create_fake_host_bins(root)
            log_dir = root / "agent-logs"

            patch_a0 = b"diff --git a/pkg/arg.py b/pkg/arg.py\n+attempt0\n"
            patch_final = b"diff --git a/pkg/arg.py b/pkg/arg.py\n+fixed\n"
            container = _FakeContainer(
                changed_git_files=["src/pkg/arg.py"],
                spec_has_src=True,
                verify_reports=[
                    _sample_report("pass"),  # Round 1 repo verify (passes!)
                    self._spec_test_report(
                        test_status="failed",
                        assertion_failure=True,
                        stdout="test_cj_spec_oracle.py:4: AssertionError: base repro",
                    ),  # Spec verify on clean-room base worktree FIRST -> FAIL (confirmed repro!)
                    self._spec_test_report(
                        test_status="failed",
                        assertion_failure=True,
                        stdout="test_cj_spec_oracle.py:4: AssertionError: expected list",
                    ),  # Spec verify on Attempt 0 -> FAIL
                    self._spec_test_report(
                        test_status="passed",
                        assertion_failure=False,
                    ),  # Spec re-verify after repair -> PASS!
                    _sample_report("pass"),  # Round 2 repo verify -> PASS!
                ],
                codex_outcomes=[
                    (0, '{"type":"turn.completed","usage":{"input_tokens":400,"output_tokens":80}}\n', ""),  # Attempt 0
                    (0, '{"type":"turn.completed","usage":{"input_tokens":150,"output_tokens":40}}\n', ""),  # Spec synth
                    (0, '{"type":"turn.completed","usage":{"input_tokens":300,"output_tokens":60}}\n', ""),  # Repair
                ],
                workspace_patches=[patch_a0, patch_final],
            )
            session = _FakeSession(container)
            agent = CourtJesterCodexAgent(
                policy="repair-loop",
                cj_bin_dir=cj_dir,
                codex_bin_dir=codex_dir,
                auth_path=auth_path,
                reasoning_effort="low",
                verify_network_policy="allow",
                spec_oracle=True,
                spec_oracle_reasoning_effort="high",
                save_attempt0_patch=True,
            )
            res = agent.perform_task("Return a list from regex splitter", session, logging_dir=log_dir)
            self.assertEqual(res.failure_mode, FailureMode.NONE)
            self.assertEqual(container.codex_call_count, 3)
            self.assertEqual(container.verify_call_count, 5)
            self.assertEqual(res.total_input_tokens, 850)
            self.assertEqual(res.total_output_tokens, 180)

            # Spec synthesis Codex ran in clean-room /tmp/.cj_base_wt with high effort & base PYTHONPATH
            codex_calls = [
                (cmd, kw)
                for cmd, kw in container.calls
                if "/usr/local/bin/codex" in cmd and "exec" in cmd
            ]
            self.assertEqual(len(codex_calls), 3)
            self.assertEqual(codex_calls[0][1]["workdir"], "/testbed")
            self.assertIn('model_reasoning_effort="low"', codex_calls[0][0])
            self.assertEqual(codex_calls[1][1]["workdir"], "/tmp/.cj_base_wt")
            self.assertIn('model_reasoning_effort="high"', codex_calls[1][0])
            self.assertEqual(
                codex_calls[1][1]["environment"]["PYTHONPATH"],
                "/tmp/.cj_base_wt/src:/tmp/.cj_base_wt",
            )
            self.assertEqual(codex_calls[2][1]["workdir"], "/testbed")
            self.assertIn('model_reasoning_effort="low"', codex_calls[2][0])

            # Every court-jester verify invocation received --network allow; base verified BEFORE Attempt 0
            verify_cmds = [
                cmd
                for cmd, _ in container.calls
                if "/usr/local/bin/court-jester" in cmd and "verify" in cmd
            ]
            self.assertEqual(len(verify_cmds), 5)
            for vcmd in verify_cmds:
                self.assertIn("--network", vcmd)
                self.assertEqual(vcmd[vcmd.index("--network") + 1], "allow")
            self.assertEqual(
                verify_cmds[1][verify_cmds[1].index("--project-dir") + 1],
                "/tmp/.cj_base_wt",
            )
            self.assertEqual(
                verify_cmds[2][verify_cmds[2].index("--project-dir") + 1],
                "/testbed",
            )

            # Spec test file was removed BEFORE Round 2 verify and final.patch capture
            self.assertIn("/testbed/test_cj_spec_oracle.py", container.removed_paths)
            rm_idx = next(
                idx
                for idx, (cmd, _) in enumerate(container.calls)
                if "rm" in cmd and "/testbed/test_cj_spec_oracle.py" in cmd
            )
            last_verify_idx = max(
                idx
                for idx, (cmd, _) in enumerate(container.calls)
                if "/usr/local/bin/court-jester" in cmd and "verify" in cmd
            )
            self.assertLess(rm_idx, last_verify_idx)

            # Telemetry and audit artifacts recorded accurately
            self.assertTrue((log_dir / "spec_oracle_test.py").is_file())
            tel = json.loads((log_dir / "cj_telemetry.json").read_text(encoding="utf-8"))
            self.assertEqual(tel["verify_network_policy"], "allow")
            self.assertTrue(tel["spec_oracle"])
            self.assertEqual(tel["spec_oracle_mode"], "clean_room_base")
            self.assertEqual(tel["spec_oracle_reasoning_effort"], "high")
            self.assertEqual(tel["spec_oracle_decision"], "spec_repro_still_failing")
            self.assertEqual(tel["spec_oracle_attempt0_verdict"], "fail")
            self.assertEqual(tel["spec_oracle_base_verdict"], "fail")
            self.assertEqual(tel["spec_oracle_final_verdict"], "pass")
            self.assertTrue(tel["spec_oracle_triggered"])
            self.assertTrue(tel["repaired_after_spec_oracle"])
            self.assertEqual(tel["repair_trigger"], "spec_oracle")
            self.assertTrue(tel["repair_changed_workspace"])
            self.assertEqual(tel["tokens"]["spec_oracle_input"], 150)
            self.assertEqual(tel["tokens"]["spec_oracle_output"], 40)

    def test_spec_oracle_fails_closed_on_invalid_base_and_workspace_tampering(
        self,
    ) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            cj_dir, codex_dir, auth_path = _create_fake_host_bins(root)

            # Case A: Clean-room base validation returns inconclusive -> fails closed BEFORE touching Attempt 0!
            c_invalid = _FakeContainer(
                changed_git_files=["django/db/models/query.py"],
                spec_repo_kind="django",
                verify_reports=[
                    _sample_report("pass"),  # Round 1 repo verify
                    self._spec_test_report(
                        test_status="inconclusive",
                        assertion_failure=False,
                        non_target_blocking=True,
                        stdout="ModuleNotFoundError",
                    ),  # Base commit inconclusive -> fail closed immediately!
                ],
            )
            agent_a = CourtJesterCodexAgent(
                policy="repair-loop",
                cj_bin_dir=cj_dir,
                codex_bin_dir=codex_dir,
                auth_path=auth_path,
                spec_oracle=True,
            )
            agent_a.perform_task("Fix queryset", _FakeSession(c_invalid), logging_dir=root / "logs_a")
            self.assertEqual(c_invalid.codex_call_count, 2)  # Attempt 0 + spec synth only (NO repair!)
            self.assertEqual(c_invalid.verify_call_count, 2)  # Round 1 + base only (never ran on Attempt 0!)
            tel_a = json.loads((root / "logs_a" / "cj_telemetry.json").read_text(encoding="utf-8"))
            self.assertEqual(tel_a["spec_oracle_decision"], "spec_invalid_on_base")
            self.assertEqual(tel_a["spec_oracle_relpath"], "tests/cj_spec_oracle/test_spec.py")
            self.assertIsNone(tel_a["spec_oracle_attempt0_verdict"])
            self.assertFalse(tel_a["spec_oracle_triggered"])
            self.assertIsNone(tel_a["repair_trigger"])

            # Case B: Spec synthesis modifies tracked files inside /tmp/.cj_base_wt -> fails closed cleanly
            c_tamper = _FakeContainer(
                changed_git_files=["sympy/printing/latex.py"],
                spec_repo_kind="sympy",
                spec_worktree_dirty_files=["sympy/printing/latex.py"],
                verify_reports=[_sample_report("pass")],
            )
            agent_b = CourtJesterCodexAgent(
                policy="repair-loop",
                cj_bin_dir=cj_dir,
                codex_bin_dir=codex_dir,
                auth_path=auth_path,
                spec_oracle=True,
            )
            agent_b.perform_task("Fix latex", _FakeSession(c_tamper), logging_dir=root / "logs_b")
            self.assertEqual(c_tamper.codex_call_count, 2)
            self.assertEqual(c_tamper.verify_call_count, 1)  # Never verified tampered worktree
            tel_b = json.loads((root / "logs_b" / "cj_telemetry.json").read_text(encoding="utf-8"))
            self.assertEqual(tel_b["spec_oracle_decision"], "spec_modified_workspace")
            self.assertFalse(tel_b["spec_oracle_triggered"])

    def test_build_agent_kwargs_forwards_verify_network_and_spec_oracle(self) -> None:
        kw_default = dict(
            _build_agent_kwargs(
                policy="repair-loop",
                model_name="gpt-6.1-sol",
                reasoning_effort="low",
                cj_bin_dir="/tmp/cj",
                codex_bin_dir="/tmp/codex",
                auth_path="/tmp/auth.json",
                attempt0_timeout_sec=360,
                repair_timeout_sec=240,
                verify_timeout_sec=45,
                max_verify_files=5,
                allow_musl_fallback=True,
            )
        )
        self.assertNotIn("verify_network_policy", kw_default)
        self.assertNotIn("spec_oracle", kw_default)

        kw_enabled = dict(
            _build_agent_kwargs(
                policy="repair-loop",
                model_name="gpt-6.1-sol",
                reasoning_effort="low",
                cj_bin_dir="/tmp/cj",
                codex_bin_dir="/tmp/codex",
                auth_path="/tmp/auth.json",
                attempt0_timeout_sec=360,
                repair_timeout_sec=240,
                verify_timeout_sec=45,
                max_verify_files=5,
                allow_musl_fallback=True,
                verify_network_policy="allow",
                spec_oracle=True,
                spec_oracle_timeout_sec=150,
                spec_oracle_reasoning_effort="medium",
            )
        )
        self.assertEqual(kw_enabled["verify_network_policy"], "allow")
        self.assertEqual(kw_enabled["spec_oracle"], "True")
        self.assertEqual(kw_enabled["spec_oracle_timeout_sec"], "150")
        self.assertEqual(kw_enabled["spec_oracle_reasoning_effort"], "medium")


if __name__ == "__main__":
    unittest.main()
