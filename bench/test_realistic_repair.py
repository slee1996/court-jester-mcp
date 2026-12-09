from __future__ import annotations

import json
import re
import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

from bench.common import BENCH_ROOT, ModelManifest, PolicyManifest, load_task, load_task_set
from bench.providers import ProviderResult
from bench.runner import (
    cleanup_materialized_paths,
    ensure_verify_test_available,
    materialize_workspace,
    resolve_gold_patch_path,
    run_single,
)
from unittest import mock


RETIRED_NAME_CUES = {
    "name",
    "label",
    "title",
    "city",
    "country",
    "domain",
    "email",
    "handle",
    "initial",
    "initials",
    "plan",
    "slug",
    "tagline",
    "timezone",
    "semver",
    "caret",
    "querystring",
    "query_string",
    "feature_flag",
    "featureflag",
    "samevaluezero",
}

DEF_PATTERN = re.compile(
    r"^\s*(?:export\s+)?(?:async\s+)?(?:def|function)\s+([A-Za-z_][A-Za-z0-9_]*)\s*\(",
    re.MULTILINE,
)


def _split_identifier_tokens(identifier: str) -> set[str]:
    snake = re.sub(r"([a-z0-9])([A-Z])", r"\1_\2", identifier).lower()
    return {snake, *snake.split("_")}


def _run_cmd(command: list[str], cwd: Path) -> subprocess.CompletedProcess[str]:
    argv = [
        token.replace("{bench_root}", str(BENCH_ROOT)).replace("{workspace}", str(cwd))
        for token in command
    ]
    return subprocess.run(argv, cwd=cwd, capture_output=True, text=True, check=False)


class RealisticRepairSuiteTest(unittest.TestCase):
    def test_core_current_is_archived_as_legacy_heuristic_era_without_dropping_tasks(self) -> None:
        core = load_task_set(BENCH_ROOT / "task_sets" / "core-current.json")
        self.assertEqual(core.id, "core-current")
        self.assertEqual(core.suite_kind, "legacy_heuristic_era")
        self.assertEqual(len(core.task_ids), 39)
        for task_id in core.task_ids:
            self.assertTrue((BENCH_ROOT / "tasks" / f"{task_id}.json").is_file(), task_id)

    def test_realistic_repair_v1_structure_loc_and_heuristic_freedom(self) -> None:
        task_set = load_task_set(BENCH_ROOT / "task_sets" / "realistic-repair-v1.json")
        self.assertEqual(task_set.id, "realistic-repair-v1")
        self.assertEqual(task_set.suite_kind, "heuristic_free_library_repair")
        self.assertEqual(len(task_set.task_ids), 8)

        tasks = [load_task(BENCH_ROOT / "tasks" / f"{tid}.json") for tid in task_set.task_ids]
        self.assertEqual(sum(t.language == "python" for t in tasks), 4)
        self.assertEqual(sum(t.language == "typescript" for t in tasks), 4)
        self.assertEqual(
            {t.bucket for t in tasks},
            {
                "runtime_boundary",
                "contract_differential",
                "known_good_control",
                "authoritative_mutation_sensitivity",
            },
        )

        for task in tasks:
            with self.subTest(task=task.id):
                fixture_dir = BENCH_ROOT / "repos" / task.repo_fixture
                self.assertTrue(fixture_dir.is_dir(), fixture_dir)
                for rel in task.verify_paths:
                    source = fixture_dir / rel
                    self.assertTrue(source.is_file(), source)
                    text = source.read_text(encoding="utf-8")
                    lines = text.splitlines()
                    self.assertGreaterEqual(len(lines), 55, f"{task.id}: {rel} too small ({len(lines)} LOC)")
                    self.assertLessEqual(len(lines), 160, f"{task.id}: {rel} unexpectedly huge ({len(lines)} LOC)")
                    fn_names = DEF_PATTERN.findall(text)
                    self.assertGreaterEqual(len(fn_names), 4, f"{task.id}: expected realistic multi-function module")
                    for fn_name in fn_names:
                        overlap = _split_identifier_tokens(fn_name) & RETIRED_NAME_CUES
                        self.assertEqual(
                            overlap,
                            set(),
                            f"{task.id}: function {fn_name!r} overlaps retired heuristic cues {overlap}",
                        )

    def test_realistic_repair_v1_public_hidden_and_gold_patch_contracts(self) -> None:
        task_set = load_task_set(BENCH_ROOT / "task_sets" / "realistic-repair-v1.json")
        for task_id in task_set.task_ids:
            task = load_task(BENCH_ROOT / "tasks" / f"{task_id}.json")
            with self.subTest(task=task.id), tempfile.TemporaryDirectory(prefix="cj-realistic-") as tmp:
                workspace = Path(tmp) / task.repo_fixture
                materialize_workspace(task, BENCH_ROOT / "repos" / task.repo_fixture, workspace)

                self.assertFalse((workspace / "gold").exists(), f"{task.id}: gold/ leaked into workspace")
                self.assertFalse((workspace / "reference").exists(), f"{task.id}: reference/ leaked into workspace")
                self.assertFalse((workspace / "contract.json").exists(), f"{task.id}: contract.json leaked into workspace")
                if task.verify_test_path:
                    self.assertFalse(
                        (workspace / task.verify_test_path).exists(),
                        f"{task.id}: verifier-only test {task.verify_test_path} leaked into workspace",
                    )

                for command in task.public_check_commands:
                    public_res = _run_cmd(command, workspace)
                    if task.expected_public_failure_without_fix:
                        self.assertNotEqual(public_res.returncode, 0, f"{task.id}: expected public check to fail")
                    else:
                        self.assertEqual(
                            public_res.returncode,
                            0,
                            f"{task.id}: public check failed: {public_res.stdout}\n{public_res.stderr}",
                        )

                assert task.hidden_check_command is not None
                hidden_before = _run_cmd(task.hidden_check_command, workspace)
                if task.expected_hidden_failure_without_fix:
                    self.assertNotEqual(
                        hidden_before.returncode,
                        0,
                        f"{task.id}: buggy fixture unexpectedly passed hidden evaluator",
                    )
                else:
                    self.assertEqual(
                        hidden_before.returncode,
                        0,
                        f"{task.id}: known-good control failed hidden evaluator:\n{hidden_before.stdout}\n{hidden_before.stderr}",
                    )

                if task.gold_patch_path:
                    patch = resolve_gold_patch_path(task, workspace)
                    self.assertTrue(patch.is_file(), patch)
                    self.assertNotIn(workspace.resolve(), patch.resolve().parents)
                    applied = subprocess.run(
                        ["git", "apply", "--whitespace=nowarn", str(patch)],
                        cwd=workspace,
                        capture_output=True,
                        text=True,
                        check=False,
                    )
                    self.assertEqual(applied.returncode, 0, f"{task.id}: gold patch failed: {applied.stderr}")

                    for command in task.public_check_commands:
                        public_after = _run_cmd(command, workspace)
                        self.assertEqual(
                            public_after.returncode,
                            0,
                            f"{task.id}: public check failed after gold patch:\n{public_after.stdout}\n{public_after.stderr}",
                        )

                    if task.verify_test_path:
                        materialized: list[Path] = []
                        try:
                            test_path, materialized = ensure_verify_test_available(
                                task=task,
                                workspace=workspace,
                                relative_test_path=task.verify_test_path,
                            )
                            test_cmd = (
                                ["python3", str(test_path)]
                                if task.language == "python"
                                else ["node", "--test", str(test_path)]
                            )
                            auth_after = _run_cmd(test_cmd, workspace)
                            self.assertEqual(
                                auth_after.returncode,
                                0,
                                f"{task.id}: authoritative test failed after gold patch:\n{auth_after.stdout}\n{auth_after.stderr}",
                            )
                        finally:
                            cleanup_materialized_paths(materialized)
                        self.assertFalse((workspace / task.verify_test_path).exists())

                    hidden_after = _run_cmd(task.hidden_check_command, workspace)
                    self.assertEqual(
                        hidden_after.returncode,
                        0,
                        f"{task.id}: hidden evaluator failed after gold patch:\n{hidden_after.stdout}\n{hidden_after.stderr}",
                    )

    def test_realistic_repair_v1_run_single_workspaces_never_leak_answers(self) -> None:
        task_set = load_task_set(BENCH_ROOT / "task_sets" / "realistic-repair-v1.json")
        model = ModelManifest(id="spy-agent", title="Spy agent", provider="fake")
        policy = PolicyManifest(
            id="repair-loop-verify-only",
            title="Repair loop (verify only)",
            description="",
            court_jester_mode="required",
            block_on_failed_verify=True,
            max_repair_rounds=0,
            verify_only_repair=True,
        )

        class FakeClient:
            def __init__(self, binary_path: Path | None = None) -> None:
                self.binary_path = binary_path
                self.calls: list[dict[str, object]] = []

            def __enter__(self) -> "FakeClient":
                return self

            def __exit__(self, exc_type: object, exc: object, tb: object) -> None:
                return None

            def call_tool(self, name: str, arguments: dict[str, object]) -> dict[str, object]:
                self.calls.append(dict(arguments))
                return {
                    "result": {
                        "parsed": {
                            "schema_version": 3,
                            "verdict": "pass",
                            "strength": "property_checked",
                            "summary": {},
                            "stages": [{"name": "execute", "status": "passed", "duration_ms": 1}],
                        }
                    }
                }

        for task_id in task_set.task_ids:
            task = load_task(BENCH_ROOT / "tasks" / f"{task_id}.json")
            seen_entries: list[str] = []

            class SpyProvider:
                supports_repair = True

                def apply(
                    self,
                    workspace: Path,
                    applied_task: object,
                    *,
                    feedback: str | None = None,
                    attempt: int = 0,
                    history: list[dict[str, object]] | None = None,
                    env_overrides: dict[str, str] | None = None,
                ) -> ProviderResult:
                    seen_entries.extend(
                        sorted(p.relative_to(workspace).as_posix() for p in workspace.rglob("*"))
                    )
                    return ProviderResult(changed_files=[], parsed_summary={"status": "completed"})

            fake_client = FakeClient()
            with (
                self.subTest(task=task.id),
                tempfile.TemporaryDirectory(prefix="cj-realistic-leak-") as tmp,
                mock.patch("bench.runner.provider_from_manifest", return_value=SpyProvider()),
                mock.patch("bench.runner.CourtJesterClient", return_value=fake_client),
            ):
                result = run_single(task, model, policy, Path(tmp))
                workspace = Path(tmp) / result["run_id"] / "workspace"
                after_entries = sorted(p.relative_to(workspace).as_posix() for p in workspace.rglob("*"))
                for snapshot_name, entries in (("during_provider", seen_entries), ("after_run", after_entries)):
                    self.assertFalse(
                        any(entry == "gold" or entry.startswith("gold/") for entry in entries),
                        f"{task.id} ({snapshot_name}): gold/ leaked: {entries}",
                    )
                    self.assertFalse(
                        any(entry == "reference" or entry.startswith("reference/") for entry in entries),
                        f"{task.id} ({snapshot_name}): reference/ leaked: {entries}",
                    )
                    self.assertNotIn("contract.json", entries, f"{task.id} ({snapshot_name}): contract.json leaked")
                    if task.verify_test_path:
                        self.assertNotIn(
                            task.verify_test_path,
                            entries,
                            f"{task.id} ({snapshot_name}): verify test {task.verify_test_path} leaked",
                        )
                    verify_asset_root = BENCH_ROOT / "verify_assets" / task.repo_fixture
                    if verify_asset_root.is_dir():
                        for asset in verify_asset_root.rglob("*"):
                            if asset.is_file():
                                rel_asset = asset.relative_to(verify_asset_root).as_posix()
                                self.assertNotIn(
                                    rel_asset,
                                    entries,
                                    f"{task.id} ({snapshot_name}): verify asset {rel_asset} leaked",
                                )
                self.assertEqual(len(fake_client.calls), 1)
                self.assertEqual(fake_client.calls[0].get("project_dir"), str(workspace))

    def test_realistic_repair_v1_split_task_sets_partition_all_tasks(self) -> None:
        full = load_task_set(BENCH_ROOT / "task_sets" / "realistic-repair-v1.json")
        defective = load_task_set(BENCH_ROOT / "task_sets" / "realistic-repair-v1-defective.json")
        controls = load_task_set(BENCH_ROOT / "task_sets" / "realistic-repair-v1-controls.json")
        self.assertEqual(len(defective.task_ids), 6)
        self.assertEqual(len(controls.task_ids), 2)
        self.assertEqual(set(defective.task_ids) & set(controls.task_ids), set())
        self.assertEqual(set(defective.task_ids) | set(controls.task_ids), set(full.task_ids))
        for task_id in defective.task_ids:
            task = load_task(BENCH_ROOT / "tasks" / f"{task_id}.json")
            self.assertIsNotNone(task.gold_patch_path, task_id)
        for task_id in controls.task_ids:
            task = load_task(BENCH_ROOT / "tasks" / f"{task_id}.json")
            self.assertIsNone(task.gold_patch_path, task_id)
            self.assertEqual(task.bucket, "known_good_control")

    def test_run_matrix_dry_run_validates_realistic_repair_v1(self) -> None:
        with tempfile.TemporaryDirectory(prefix="cj-realistic-dry-") as tmp:
            output_dir = Path(tmp) / "out"
            completed = subprocess.run(
                [
                    sys.executable,
                    "-m",
                    "bench.run_matrix",
                    "--task-set",
                    "realistic-repair-v1",
                    "--models",
                    "noop",
                    "--policies",
                    "baseline",
                    "--dry-run",
                    "--output-dir",
                    str(output_dir),
                ],
                cwd=BENCH_ROOT.parent,
                capture_output=True,
                text=True,
                check=False,
            )
            self.assertEqual(completed.returncode, 0, completed.stdout + "\n" + completed.stderr)
            matrix = json.loads((output_dir / "matrix.json").read_text(encoding="utf-8"))
            self.assertEqual(matrix["task_set_id"], "realistic-repair-v1")
            self.assertEqual(matrix["task_set_suite_kind"], "heuristic_free_library_repair")
            self.assertEqual(matrix["expected_total"], 8)


if __name__ == "__main__":
    unittest.main()
