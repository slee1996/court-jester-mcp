import json
import subprocess
import tempfile
import unittest
from pathlib import Path

from bench.agent_trace import prepare_agent_trace, summarize_agent_trace, temporary_environment


def _load_events(events_path: Path) -> list[dict[str, object]]:
    return [
        json.loads(line)
        for line in events_path.read_text(encoding="utf-8").splitlines()
        if line.strip()
    ]


class AgentTraceTest(unittest.TestCase):
    def test_trace_shim_records_shell_and_file_read_commands(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            tmp_path = Path(tmp)
            (tmp_path / "sample.txt").write_text("hello\n")
            setup = prepare_agent_trace(tmp_path / "trace")

            with temporary_environment(setup.env_updates):
                completed = subprocess.run(
                    ["bash", "--noprofile", "--norc", "-lc", "cat sample.txt >/dev/null"],
                    cwd=tmp_path,
                    capture_output=True,
                    text=True,
                    check=False,
                )

            self.assertEqual(completed.returncode, 0, completed.stderr)
            events = _load_events(Path(setup.events_path))
            summary = summarize_agent_trace(Path(setup.trace_dir))
            self.assertEqual(summary["event_count"], len(events))
            self.assertGreaterEqual(summary["event_count"], 2)
            self.assertIn("bash", summary["commands"])
            self.assertIn("cat", summary["commands"])
            self.assertTrue(any(item.get("shell_command") == "cat sample.txt >/dev/null" for item in events))
            self.assertTrue(any("sample.txt" in (item.get("path_hints") or []) for item in events))
            self.assertTrue(any(item.get("shell_command") == "cat sample.txt >/dev/null" for item in summary["tail"]))
            self.assertTrue(any("sample.txt" in (item.get("path_hints") or []) for item in summary["tail"]))

    def test_trace_summary_bounds_tail_while_retaining_full_events_and_counts(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            tmp_path = Path(tmp)
            (tmp_path / "sample.txt").write_text("hello\n")
            setup = prepare_agent_trace(tmp_path / "trace")
            shell_script = "for ((i=0; i<25; i++)); do cat sample.txt >/dev/null; done"

            with temporary_environment(setup.env_updates):
                completed = subprocess.run(
                    ["bash", "--noprofile", "--norc", "-lc", shell_script],
                    cwd=tmp_path,
                    capture_output=True,
                    text=True,
                    check=False,
                )

            self.assertEqual(completed.returncode, 0, completed.stderr)
            events = _load_events(Path(setup.events_path))
            summary = summarize_agent_trace(Path(setup.trace_dir), tail_limit=20)
            self.assertEqual(len(events), 26)
            self.assertEqual(summary["event_count"], 26)
            self.assertEqual(summary["commands"], {"bash": 1, "cat": 25})
            self.assertEqual(summary["categories"], {"shell": 1, "read": 25})
            self.assertEqual(len(summary["tail"]), 20)
            self.assertEqual(events[0].get("shell_command"), shell_script)
            self.assertFalse(any(item.get("shell_command") == shell_script for item in summary["tail"]))
            self.assertTrue(all(item.get("command") == "cat" for item in summary["tail"]))
