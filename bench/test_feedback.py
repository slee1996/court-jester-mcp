"""Unit tests for verify/contract repair feedback formatting."""

from __future__ import annotations

import unittest

from bench.feedback import summarize_verify_failures


class MustRaiseFeedbackTests(unittest.TestCase):
    def test_must_raise_silent_return_formats_expected_actual_and_reason(self) -> None:
        response = {
            "verdict": "fail",
            "stages": [
                {
                    "name": "contract",
                    "status": "failed",
                    "detail": {
                        "failure": {
                            "path": "compile_regex_csv",
                            "args": ["(unclosed"],
                            "oracle": "must_raise",
                            "admission": "in_domain",
                            "expected": "raises SystemExit",
                            "actual": {"value": ["<Pattern: re.compile('ok')>"]},
                            "reason": "did not raise expected SystemExit",
                        }
                    },
                }
            ],
        }
        lines = summarize_verify_failures(response)
        self.assertIn(
            'Contract failure: compile_regex_csv args=["(unclosed"] [oracle=must_raise, admission=in_domain]',
            lines,
        )
        self.assertIn(
            'Expected: raises SystemExit | Actual: returned ["<Pattern: re.compile(\'ok\')>"]',
            lines,
        )
        self.assertIn("Reason: did not raise expected SystemExit", lines)

    def test_must_raise_wrong_exception_formats_raised_error(self) -> None:
        response = {
            "verdict": "fail",
            "stages": [
                {
                    "name": "contract",
                    "status": "failed",
                    "detail": {
                        "failure": {
                            "path": "parse_value",
                            "args": ["wrong"],
                            "oracle": "must_raise",
                            "admission": "in_domain",
                            "expected": "raises ValueError matching 'invalid'",
                            "actual": {
                                "error": {
                                    "type": "KeyError",
                                    "message": "'unexpected key'",
                                }
                            },
                            "reason": "raised KeyError instead of expected ValueError",
                        }
                    },
                }
            ],
        }
        lines = summarize_verify_failures(response)
        self.assertIn(
            "Expected: raises ValueError matching 'invalid' | Actual: KeyError: 'unexpected key'",
            lines,
        )
        self.assertIn("Reason: raised KeyError instead of expected ValueError", lines)


if __name__ == "__main__":
    unittest.main()
