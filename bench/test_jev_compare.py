from __future__ import annotations

import json
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

from .jev_compare import _arm_summary, _paired, load_cases
from .jev_compare_selectors import (
    CALIBRATED_POLICY,
    build_candidate_pool,
    jev_order,
    hybrid_order,
    local_order,
    random_order,
    select_candidates,
)


def comparison_prompt() -> dict:
    return {
        "language": "python",
        "targets": [
            {
                "function": "normalize",
                "line": 7,
                "parameters": [{"name": "value", "type": "str", "optional": False}],
            },
            {
                "function": "clamp",
                "line": 12,
                "parameters": [{"name": "value", "type": "int", "optional": False}],
            },
        ],
        "context": {"parameter_domains": [{"surface_id": "normalize:7", "closed": False}]},
        "retained_corpus": {"normalize:7": [[""]], "clamp:12": [[0]]},
    }


class JevSelectorTests(unittest.TestCase):
    def test_comparison_manifest_resolves_the_compatibility_cases(self) -> None:
        config, cases = load_cases(Path(__file__).with_name("jev_compare_cases.json"))

        self.assertEqual(config["suite"], "jev-fuzz-comparison-compat-v1")
        self.assertEqual(len(cases), 13)
        self.assertEqual(cases[6]["id"], "python-llm-plateau-escape")

    def test_pool_is_stable_and_excludes_retained_rows(self) -> None:
        first = build_candidate_pool(comparison_prompt(), max_pool=20)
        second = build_candidate_pool(comparison_prompt(), max_pool=20)

        self.assertEqual(first, second)
        self.assertNotIn([""], [item["arguments"] for item in first])
        self.assertNotIn([0], [item["arguments"] for item in first])

    def test_pool_prioritizes_serialized_domain_literals_and_object_shapes(self) -> None:
        prompt = comparison_prompt()
        prompt["targets"][0]["parameters"] = [
            {"name": "value", "type": "str", "optional": False}
        ]
        prompt["context"]["parameter_domains"] = [
            {
                "surface_id": "normalize:7",
                "parameter": "value",
                "domain": {
                    "literal": [
                        {"expression": "'needle'", "json_value": "needle"},
                        {"expression": "'other'", "json_value": "other"},
                    ]
                },
            }
        ]
        pool = build_candidate_pool(prompt, max_pool=8)

        self.assertEqual(pool[0]["arguments"], ["needle"])
        self.assertEqual(pool[1]["arguments"], ["other"])
        self.assertEqual(pool[0]["provenance"], ["domain_evidence"])

    def test_pool_combines_object_predicate_boundaries_into_complete_rows(self) -> None:
        prompt = {
            "language": "typescript",
            "targets": [
                {
                    "function": "routeJob",
                    "line": 12,
                    "parameters": [{"name": "input", "type": "object"}],
                    "predicates": [
                        {"parameter": "input", "property_path": ["kind"], "value": "priority"},
                        {"parameter": "input", "property_path": ["attempts"], "value": 7},
                    ],
                }
            ],
            "context": {"parameter_domains": []},
            "retained_corpus": {},
        }

        pool = build_candidate_pool(prompt, max_pool=8)

        self.assertIn([{"kind": "priority", "attempts": 7}], [item["arguments"] for item in pool])

    def test_local_and_random_are_bounded_and_random_is_reproducible(self) -> None:
        pool = build_candidate_pool(comparison_prompt(), max_pool=20)

        local = local_order(pool, per_surface=2)
        random_a = random_order(pool, seed=19, per_surface=2)
        random_b = random_order(pool, seed=19, per_surface=2)

        self.assertEqual(random_a, random_b)
        self.assertEqual(len(local), 4)
        self.assertEqual(len(random_a), 4)
        self.assertEqual(
            [item["function"] for item in local],
            ["normalize", "clamp", "normalize", "clamp"],
        )

    def test_jev_scores_existing_candidates_and_host_owns_selection(self) -> None:
        pool = build_candidate_pool(comparison_prompt(), max_pool=4)
        response = {
            "model": "jev-1.13.0",
            "answers": {
                f"candidate_{item['id']}": {
                    "type": "score",
                    "score": float(index),
                    "confidence": 0.8,
                }
                for index, item in enumerate(pool)
            },
            "usage": {"input_tokens": 10, "output_tokens": 10},
        }

        class FakeResponse:
            def __enter__(self):
                return self

            def __exit__(self, *_args):
                return False

            def read(self):
                return json.dumps(response).encode()

        with tempfile.TemporaryDirectory() as temporary:
            key_file = Path(temporary) / "key"
            key_file.write_text("test-key\n", encoding="utf-8")
            with patch("urllib.request.urlopen", return_value=FakeResponse()):
                selected, metadata = jev_order(
                    comparison_prompt(),
                    pool,
                    key_file=str(key_file),
                    per_surface=1,
                )

        self.assertFalse(metadata["fallback"])
        self.assertEqual(metadata["model_returned"], "jev-1.13.0")
        self.assertEqual(len(selected), 2)
        self.assertEqual(
            {item["id"] for item in selected},
            {pool[1]["id"], pool[3]["id"]},
        )

    def test_calibrated_jev_request_adds_boundary_policy_and_risk_tags(self) -> None:
        pool = build_candidate_pool(comparison_prompt(), max_pool=4)
        response = {
            "model": "typesafe-ai/jev",
            "answers": {
                f"candidate_{item['id']}": {"type": "score", "score": 1.0}
                for item in pool
            },
        }
        captured: dict[str, object] = {}

        class FakeResponse:
            def __enter__(self):
                return self

            def __exit__(self, *_args):
                return False

            def read(self):
                return json.dumps(response).encode()

        def fake_urlopen(request, timeout):
            captured["payload"] = json.loads(request.data)
            captured["timeout"] = timeout
            return FakeResponse()

        with tempfile.TemporaryDirectory() as temporary:
            key_file = Path(temporary) / "key"
            key_file.write_text("test-key\n", encoding="utf-8")
            with patch("urllib.request.urlopen", side_effect=fake_urlopen):
                _selected, metadata = jev_order(
                    comparison_prompt(),
                    pool,
                    key_file=str(key_file),
                    per_surface=1,
                    arm="jev-calibrated",
                    calibrated=True,
                )

        payload = captured["payload"]
        self.assertFalse(metadata["fallback"])
        self.assertEqual(payload["state"]["selection_policy"], CALIBRATED_POLICY)
        self.assertIn("risk_tags", payload["state"]["candidate_pool"][0])
        self.assertIn("whitespace_only", payload["state"]["candidate_pool"][0]["risk_tags"]["argument_0"])
        question = next(iter(payload["questions"].values()))
        self.assertEqual(question["instructions"]["question"], CALIBRATED_POLICY)

    def test_invalid_jev_response_falls_back_to_local_order(self) -> None:
        pool = build_candidate_pool(comparison_prompt(), max_pool=4)

        class FakeResponse:
            def __enter__(self):
                return self

            def __exit__(self, *_args):
                return False

            def read(self):
                return b'{"answers":{}}'

        with tempfile.TemporaryDirectory() as temporary:
            key_file = Path(temporary) / "key"
            key_file.write_text("test-key\n", encoding="utf-8")
            with patch("urllib.request.urlopen", return_value=FakeResponse()):
                selected, metadata = jev_order(
                    comparison_prompt(),
                    pool,
                    key_file=str(key_file),
                    per_surface=1,
                )

        self.assertTrue(metadata["fallback"])
        self.assertEqual(
            [item["id"] for item in selected],
            [item["id"] for item in local_order(pool, 1)],
        )

    def test_hybrid_reserves_local_anchor_before_jev_selection(self) -> None:
        pool = build_candidate_pool(comparison_prompt(), max_pool=8)
        anchor_ids = {pool[0]["id"], pool[4]["id"]}
        remaining = [item for item in pool if item["id"] not in anchor_ids]
        response = {
            "model": "jev-1.13.0",
            "answers": {
                f"candidate_{item['id']}": {
                    "type": "score",
                    "score": 100.0 - index,
                    "confidence": 0.9,
                }
                for index, item in enumerate(remaining)
            },
        }

        class FakeResponse:
            def __enter__(self):
                return self

            def __exit__(self, *_args):
                return False

            def read(self):
                return json.dumps(response).encode()

        with tempfile.TemporaryDirectory() as temporary:
            key_file = Path(temporary) / "key"
            key_file.write_text("test-key\n", encoding="utf-8")
            with patch("urllib.request.urlopen", return_value=FakeResponse()):
                selected, metadata = hybrid_order(
                    comparison_prompt(),
                    pool,
                    key_file=str(key_file),
                    per_surface=2,
                )

        self.assertFalse(metadata["fallback"])
        self.assertEqual(
            {item["id"] for item in selected[:2]},
            anchor_ids,
        )
        self.assertEqual(len(selected), 4)

    def test_calibrated_hybrid_keeps_anchor_and_calibrates_remaining_budget(self) -> None:
        pool = build_candidate_pool(comparison_prompt(), max_pool=8)
        anchor_ids = {pool[0]["id"], pool[4]["id"]}
        remaining = [item for item in pool if item["id"] not in anchor_ids]
        response = {
            "model": "typesafe-ai/jev",
            "answers": {
                f"candidate_{item['id']}": {
                    "type": "score",
                    "score": 100.0 - index,
                    "confidence": 0.9,
                }
                for index, item in enumerate(remaining)
            },
        }

        class FakeResponse:
            def __enter__(self):
                return self

            def __exit__(self, *_args):
                return False

            def read(self):
                return json.dumps(response).encode()

        with tempfile.TemporaryDirectory() as temporary:
            key_file = Path(temporary) / "key"
            key_file.write_text("test-key\n", encoding="utf-8")
            with patch("urllib.request.urlopen", return_value=FakeResponse()):
                selected, metadata = hybrid_order(
                    comparison_prompt(),
                    pool,
                    key_file=str(key_file),
                    per_surface=2,
                    arm="hybrid-calibrated",
                    calibrated=True,
                )

        self.assertFalse(metadata["fallback"])
        self.assertEqual(metadata["arm"], "hybrid-calibrated")
        self.assertEqual(metadata["jev"]["prompt_variant"], "calibrated")
        self.assertEqual({item["id"] for item in selected[:2]}, anchor_ids)
        self.assertEqual(len(selected), 4)

    def test_nonfinite_or_foreign_jev_answers_fall_back_as_one_batch(self) -> None:
        pool = build_candidate_pool(comparison_prompt(), max_pool=4)

        class FakeResponse:
            def __init__(self, payload: dict) -> None:
                self.payload = payload

            def __enter__(self):
                return self

            def __exit__(self, *_args):
                return False

            def read(self):
                return json.dumps(self.payload).encode()

        base_answers = {
            f"candidate_{item['id']}": {"type": "score", "score": 1.0}
            for item in pool
        }
        for mutation in (
            {**base_answers, "candidate_foreign": {"type": "score", "score": 1.0}},
            {**base_answers, f"candidate_{pool[0]['id']}": {"type": "score", "score": float("nan")}},
        ):
            with tempfile.TemporaryDirectory() as temporary:
                key_file = Path(temporary) / "key"
                key_file.write_text("test-key\n", encoding="utf-8")
                with patch(
                    "urllib.request.urlopen",
                    return_value=FakeResponse({"answers": mutation}),
                ):
                    selected, metadata = jev_order(
                        comparison_prompt(),
                        pool,
                        key_file=str(key_file),
                        per_surface=1,
                    )

            self.assertTrue(metadata["fallback"])
            self.assertEqual(
                [item["id"] for item in selected],
                [item["id"] for item in local_order(pool, 1)],
            )

    def test_select_candidates_rejects_unknown_arm(self) -> None:
        with self.assertRaisesRegex(ValueError, "unknown comparison arm"):
            select_candidates(comparison_prompt(), "bogus")

    def test_plateau_compatibility_row_is_excluded_from_scoring(self) -> None:
        rows = [
            {
                "arm": "stock", "case_id": "plateau", "repeat_index": 0,
                "kind": "observation", "matched": None, "comparison_eligible": False, "duration_ms": 0,
            },
            {
                "arm": "jev", "case_id": "plateau", "repeat_index": 0,
                "kind": "observation", "matched": None, "comparison_eligible": False, "duration_ms": 0,
            },
            {
                "arm": "stock", "case_id": "bug", "repeat_index": 0,
                "kind": "mutation", "matched": True, "comparison_eligible": True, "duration_ms": 0,
            },
            {
                "arm": "jev", "case_id": "bug", "repeat_index": 0,
                "kind": "mutation", "matched": False, "comparison_eligible": True, "duration_ms": 0,
            },
        ]

        self.assertEqual(_arm_summary(rows, "stock")["eligible_cases"], 1)
        self.assertEqual(_paired(rows, "stock", "jev")["eligible"], 1)
        self.assertEqual(_paired(rows, "stock", "jev")["paired_lift"], -1.0)


if __name__ == "__main__":
    unittest.main()
