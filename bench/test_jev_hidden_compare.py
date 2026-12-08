from __future__ import annotations

import unittest

from .jev_hidden_compare import _paired, _summary, load_hidden_cases


class JevHiddenCompareTests(unittest.TestCase):
    def test_task_loader_marks_bug_and_repaired_control_without_exposing_commands(self) -> None:
        cases = load_hidden_cases(
            ["py-semantic-profile-empty-name", "py-semantic-profile-empty-name-known-good"]
        )

        self.assertEqual([case["hidden_expected_failure"] for case in cases], [True, False])
        self.assertNotIn("hidden_command", cases[0])
        self.assertIn("hidden_command_template", cases[0])

    def test_summary_and_pairing_keep_controls_out_of_recall(self) -> None:
        rows = [
            {"arm": "stock", "case_id": "bug", "repeat_index": 0, "hidden_discovery": False,
             "hidden": {"expected_failure": True}, "duration_ms": 10, "selector": None},
            {"arm": "jev", "case_id": "bug", "repeat_index": 0, "hidden_discovery": True,
             "hidden": {"expected_failure": True}, "duration_ms": 20, "selector": {"fallback": False}},
            {"arm": "stock", "case_id": "control", "repeat_index": 0, "hidden_discovery": True,
             "hidden": {"expected_failure": False}, "duration_ms": 10, "selector": None},
            {"arm": "jev", "case_id": "control", "repeat_index": 0, "hidden_discovery": True,
             "hidden": {"expected_failure": False}, "duration_ms": 20, "selector": {"fallback": False}},
        ]

        self.assertEqual(_summary(rows, "jev")["hidden_recall"], 1.0)
        self.assertEqual(_summary(rows, "jev")["specificity"], 1.0)
        self.assertEqual(_paired(rows, "stock", "jev")["lift"], 0.5)

    def test_summary_separates_model_discoveries_from_fallback_discoveries(self) -> None:
        rows = [
            {
                "arm": "jev-calibrated",
                "case_id": "bug-a",
                "repeat_index": 0,
                "hidden_discovery": True,
                "hidden": {"expected_failure": True},
                "duration_ms": 10,
                "selector": {"fallback": False},
            },
            {
                "arm": "jev-calibrated",
                "case_id": "bug-b",
                "repeat_index": 0,
                "hidden_discovery": True,
                "hidden": {"expected_failure": True},
                "duration_ms": 10,
                "selector": {"fallback": True},
            },
        ]

        summary = _summary(rows, "jev-calibrated")
        self.assertEqual(summary["hidden_recall"], 1.0)
        self.assertEqual(summary["model_bug_cases"], 1)
        self.assertEqual(summary["model_discoveries"], 1)
        self.assertEqual(summary["model_recall"], 1.0)
        self.assertEqual(summary["bug_fallbacks"], 1)
        self.assertEqual(summary["bug_discoveries_from_fallback"], 1)


if __name__ == "__main__":
    unittest.main()
