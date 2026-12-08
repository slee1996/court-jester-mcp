from __future__ import annotations

import json
import re
import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

from bench.common import BENCH_ROOT, load_task, load_task_set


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
                shutil.copytree(BENCH_ROOT / "repos" / task.repo_fixture, workspace)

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
                    patch = workspace / task.gold_patch_path
                    self.assertTrue(patch.is_file(), patch)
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
                        test_cmd = (
                            ["python3", task.verify_test_path]
                            if task.language == "python"
                            else ["node", "--test", task.verify_test_path]
                        )
                        auth_after = _run_cmd(test_cmd, workspace)
                        self.assertEqual(
                            auth_after.returncode,
                            0,
                            f"{task.id}: authoritative test failed after gold patch:\n{auth_after.stdout}\n{auth_after.stderr}",
                        )

                    hidden_after = _run_cmd(task.hidden_check_command, workspace)
                    self.assertEqual(
                        hidden_after.returncode,
                        0,
                        f"{task.id}: hidden evaluator failed after gold patch:\n{hidden_after.stdout}\n{hidden_after.stderr}",
                    )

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
