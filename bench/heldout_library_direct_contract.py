#!/usr/bin/env python3
"""Experimental CLI adapter for the SAME product contract runtime asset.

Not a substitute product implementation: domain/search/oracle behavior is imported
unchanged. Intended for native-engine measurements while Rust CLI is compiling.
Results explicitly identify the runtime hash and adapter-only isolation boundary.
"""
from __future__ import annotations

import argparse
import hashlib
import importlib.util
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import time


def tree_hashes(root):
    return {str(p.relative_to(root)): hashlib.sha256(p.read_bytes()).hexdigest() for p in root.rglob("*") if p.is_file() and "__pycache__" not in p.parts and p.suffix != ".pyc"}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("group", choices=["contract"])
    parser.add_argument("command", choices=["run"])
    parser.add_argument("--file", type=Path, required=True)
    parser.add_argument("--language", choices=["python"], required=True)
    parser.add_argument("--contract-file", type=Path, required=True)
    parser.add_argument("--engine", required=True)
    parser.add_argument("--base-file", type=Path, required=True)
    parser.add_argument("--base-project-dir", type=Path, required=True)
    parser.add_argument("--project-dir", type=Path, required=True)
    parser.add_argument("--max-calls", type=int, required=True)
    parser.add_argument("--seed", type=int, required=True)
    parser.add_argument("--timeout-seconds", type=float, required=True)
    args = parser.parse_args()
    runtime = Path(__file__).with_name("product_contract_runner.py")
    source_hash = hashlib.sha256(runtime.read_bytes()).hexdigest()
    original_reference_hashes = tree_hashes(args.base_project_dir)
    with tempfile.TemporaryDirectory(prefix="cj-heldout-contract-") as temp:
        temp = Path(temp)
        candidate = temp / "candidate"
        reference = temp / "reference"
        shutil.copytree(args.project_dir, candidate)
        shutil.copytree(args.base_project_dir, reference)
        payload = {"mode": "run", "contract": json.loads(args.contract_file.read_text()), "target": str(args.file.relative_to(args.project_dir)), "engine": args.engine, "seed": args.seed, "max_calls": args.max_calls, "replay": None, "source_override": None, "base": {"root": str(reference), "path": str(args.base_file.relative_to(args.base_project_dir))}}
        before = tree_hashes(reference)
        code = "import importlib.util,json,sys; s=importlib.util.spec_from_file_location('product_contract_runtime',sys.argv[1]); m=importlib.util.module_from_spec(s); s.loader.exec_module(m); m.main(json.load(sys.stdin))"
        started = time.monotonic()
        try:
            proc = subprocess.run([sys.executable, "-c", code, str(runtime)], input=json.dumps(payload), text=True, capture_output=True, cwd=candidate, timeout=args.timeout_seconds)
            report = None
            for line in proc.stdout.splitlines():
                if line.startswith("CJ_CONTRACT_RESULT "):
                    report = json.loads(line[len("CJ_CONTRACT_RESULT "):])
            if report is None:
                report = {"verdict": "inconclusive", "reason": "runtime produced no structured result", "stderr": proc.stderr[-4000:], "returncode": proc.returncode}
        except subprocess.TimeoutExpired:
            report = {"verdict": "inconclusive", "reason": "external wall deadline expired"}
        report["experiment_adapter"] = {"product_cli": False, "runtime_sha256": source_hash, "subprocess_wall_seconds": time.monotonic() - started, "disposable_reference_unchanged": before == tree_hashes(reference), "original_reference_unchanged": original_reference_hashes == tree_hashes(args.base_project_dir)}
        if not report["experiment_adapter"]["original_reference_unchanged"]:
            raise RuntimeError("original reference changed")
        print(json.dumps(report))


if __name__ == "__main__":
    main()
