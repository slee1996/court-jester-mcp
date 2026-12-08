#!/usr/bin/env python3
"""Extra frozen Roman branch/loop lane, reusing product contract execution.

The frozen primary string lane contains native-regex work not visible as Python
bytecode branches. This lane also measures the complete Roman converter's nested
subtractive-digit dispatch loops; it does not invent a new oracle or mutant.
"""
from __future__ import annotations

import argparse
import hashlib
import importlib.util
import json
from pathlib import Path


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--root", type=Path, required=True)
    parser.add_argument("--binary", type=Path, required=True)
    args = parser.parse_args()
    freeze_bytes = (args.root / "freeze.json").read_bytes()
    if hashlib.sha256(freeze_bytes).hexdigest() != (args.root / "freeze.sha256").read_text().strip():
        raise RuntimeError("frozen task manifest changed")
    spec = importlib.util.spec_from_file_location("frozen_campaign", args.root / "heldout_library_campaign.py")
    campaign = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(campaign)
    freeze = json.loads(freeze_bytes)
    task = next(t for t in freeze["tasks"] if t["id"] == "roman-subtractive")
    workspace = args.root / "controls" / task["id"] / "fault"
    rows = []
    for seed in (1, 2, 3):
        for engine in ("cj", "hypothesis", "atheris"):
            budget = dict(freeze, seed=seed, engine_max_calls=256)
            report = campaign.feedback(args.root, task, workspace, engine, args.binary, 0, budget)
            rows.append({"task": task["id"], "seed": seed, "engine": engine, "max_calls": 256, "wall_cap_seconds": 12, "report": report})
            campaign.write_json(args.root / "roman_branch_lane.json", rows)
    print(json.dumps(rows, indent=2))


if __name__ == "__main__":
    main()
