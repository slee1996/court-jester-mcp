from __future__ import annotations

import re
import subprocess
import sys
import unittest
from pathlib import Path


REPO_ROOT = Path(__file__).resolve().parents[1]
CHECKER = REPO_ROOT / "scripts" / "check_release.py"
RELEASE_WORKFLOW = REPO_ROOT / ".github" / "workflows" / "release.yml"


def parse_matrix_entries(workflow_text: str) -> dict[str, dict[str, str]]:
    entries: dict[str, dict[str, str]] = {}
    in_include = False
    current_platform: str | None = None
    for raw_line in workflow_text.splitlines():
        if re.match(r"^\s*include:\s*$", raw_line):
            in_include = True
            continue
        if not in_include:
            continue
        if re.match(r"^\s{4}steps:\s*$", raw_line):
            break
        platform_match = re.match(r"^\s*-\s*platform:\s*(\S+)\s*$", raw_line)
        if platform_match:
            current_platform = platform_match.group(1)
            entries[current_platform] = {}
            continue
        if current_platform is not None:
            kv_match = re.match(r"^\s*([a-zA-Z0-9_-]+):\s*(\S+)\s*$", raw_line)
            if kv_match:
                entries[current_platform][kv_match.group(1)] = kv_match.group(2)
    return entries


class ReleaseContractTest(unittest.TestCase):
    def run_checker(self, tag: str) -> subprocess.CompletedProcess[str]:
        return subprocess.run(
            [sys.executable, str(CHECKER), "--tag", tag],
            cwd=REPO_ROOT,
            text=True,
            capture_output=True,
            check=False,
        )

    def test_current_release_metadata_is_coherent(self) -> None:
        result = self.run_checker("v0.2.21")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("release metadata valid for v0.2.21", result.stdout)

    def test_mismatched_tag_is_rejected(self) -> None:
        result = self.run_checker("v9.9.9")
        self.assertEqual(result.returncode, 1)
        self.assertIn("does not match Cargo package version", result.stderr)

    def test_linux_release_workflow_builds_static_musl_binaries(self) -> None:
        workflow = RELEASE_WORKFLOW.read_text(encoding="utf-8")
        matrix = parse_matrix_entries(workflow)

        self.assertEqual(
            matrix.get("linux-amd64", {}).get("target"),
            "x86_64-unknown-linux-musl",
        )
        self.assertEqual(
            matrix.get("linux-arm64", {}).get("target"),
            "aarch64-unknown-linux-musl",
        )
        self.assertNotIn("target", matrix.get("darwin-arm64", {}))
        self.assertNotIn("target", matrix.get("darwin-amd64", {}))

        self.assertIn("musl-tools", workflow)
        self.assertIn("rustup target add", workflow)
        self.assertIn(
            'CARGO_TARGET_X86_64_UNKNOWN_LINUX_MUSL_RUSTFLAGS: "-C target-feature=+crt-static"',
            workflow,
        )
        self.assertIn(
            'CARGO_TARGET_AARCH64_UNKNOWN_LINUX_MUSL_RUSTFLAGS: "-C target-feature=+crt-static"',
            workflow,
        )
        self.assertIn("CC_x86_64_unknown_linux_musl: musl-gcc", workflow)
        self.assertIn("CC_aarch64_unknown_linux_musl: musl-gcc", workflow)
        self.assertIn('cargo build --release --locked --target "${{ matrix.target }}"', workflow)
        self.assertIn('target/${{ matrix.target }}/release', workflow)
        self.assertIn("statically linked|static-pie linked", workflow)
        self.assertIn("readelf -d", workflow)
        self.assertIn("GLIBC_", workflow)


if __name__ == "__main__":
    unittest.main()
