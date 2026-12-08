#!/usr/bin/env python3
"""Aggregate real campaign artifacts; never supplies repair feedback."""
from __future__ import annotations

import argparse
import hashlib
import json
from pathlib import Path


def summarize(root):
    freeze = json.loads((root / "freeze.json").read_text())
    results = [json.loads(p.read_text()) for p in sorted((root / "results").glob("*.json")) if not p.name.endswith("-attempts.json")]
    controls = json.loads((root / "controls.json").read_text()) if (root / "controls.json").exists() else []
    lane = json.loads((root / "branch_lane.json").read_text()) if (root / "branch_lane.json").exists() else []
    if (root / "roman_branch_lane.json").exists():
        lane.extend(json.loads((root / "roman_branch_lane.json").read_text()))
    arms = []
    common_wall_cap = freeze["attempts_per_arm"] * (freeze["agent_seconds_per_attempt"] + freeze["feedback_seconds_per_attempt"])
    common_output_cap = freeze["attempts_per_arm"] * freeze["max_output_tokens"]
    for arm in freeze["arms"]:
        cells = [r for r in results if r["arm"] == arm]
        matched = [r for r in cells if len(r["attempts"]) == freeze["attempts_per_arm"] and r["agent_wall_seconds"] + r["feedback_wall_seconds"] <= common_wall_cap]
        clean = [c for c in controls if c["state"] == "clean" and c["engine"] == arm]
        arms.append({
            "arm": arm,
            "cells": len(cells),
            "compatible": sum(r["final"]["compatible"] for r in cells),
            "matched_cells": len(matched),
            "matched_compatible": sum(r["final"]["compatible"] for r in matched),
            "input_tokens": sum(r["tokens"]["input_tokens"] for r in cells),
            "cached_input_tokens": sum(r["tokens"]["cached_input_tokens"] for r in cells),
            "output_tokens": sum(r["tokens"]["output_tokens"] for r in cells),
            "agent_seconds": sum(r["agent_wall_seconds"] for r in cells),
            "feedback_seconds": sum(r["feedback_wall_seconds"] for r in cells),
            "private_evaluator_seconds": sum(r["final"]["wall_seconds"] for r in cells),
            "inconclusive_feedback": sum(r["abstentions"] for r in cells),
            "false_gates": sum(c["report"]["verdict"] == "fail" for c in clean),
            "clean_controls": len(clean),
            "failed_agent_calls": sum(bool(a["repair"].get("apply_error")) or a["repair"]["returncode"] != 0 for r in cells for a in r["attempts"]),
            "tool_use_events": sum(len(a["repair"].get("tool_items", [])) for r in cells for a in r["attempts"]),
        })
    by_seed = {}
    for row in lane:
        by_seed.setdefault((row.get("task", "inflection-acronym"), row["seed"]), {})[row["engine"]] = row
    native_incremental = sum(rows.get("atheris", {}).get("report", {}).get("verdict") == "fail" and all(rows.get(engine, {}).get("report", {}).get("verdict") != "fail" for engine in ("cj", "hypothesis")) for rows in by_seed.values())
    reference_integrity = {}
    for task in freeze["tasks"]:
        reference = root / "private" / task["id"] / "reference"
        if reference.exists():
            actual = {str(p.relative_to(reference)): hashlib.sha256(p.read_bytes()).hexdigest() for p in sorted(reference.rglob("*")) if p.is_file() and "__pycache__" not in p.parts and p.suffix != ".pyc"}
            reference_integrity[task["id"]] = actual == task["reference_files"]
    return {
        "scope": freeze["claim"],
        "common_budget": {"attempts": freeze["attempts_per_arm"], "total_agent_plus_feedback_wall_cap_seconds": common_wall_cap, "requested_output_token_cap": common_output_cap, "output_token_cap_enforced": False, "matched_actual_token_spend": False, "note": "Matched wall ceilings and number of real repair calls, not matched actual token spend. CLI explicitly ignored model_max_output_tokens. Unused feedback allowance is not transferred to repair. Input/actual tokens differ and are reported; no dollar comparison without subscription pricing."},
        "shared_setup": {k: freeze[k] for k in ("setup_seconds", "shared_source_download_seconds", "provider_handshake_tokens", "provider_unavailable_models")},
        "arms": arms,
        "controls": [{"task": c["task"], "state": c["state"], "engine": c["engine"], "verdict": c["report"]["verdict"], "report": c["report"].get("report", {}), "wall_seconds": c["report"]["wall_seconds"]} for c in controls],
        "branch_lane": [{"task": r.get("task", "inflection-acronym"), "seed": r["seed"], "engine": r["engine"], "verdict": r["report"]["verdict"], "wall_seconds": r["report"]["wall_seconds"], "report": r["report"].get("report", {})} for r in lane],
        "native_incremental_findings_against_both_controls": native_incremental,
        "original_reference_matches_frozen_hashes": reference_integrity,
        "complete": len(results) == len(freeze["tasks"]) * len(freeze["arms"]),
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("root", type=Path)
    parser.add_argument("--output", type=Path)
    args = parser.parse_args()
    text = json.dumps(summarize(args.root), indent=2) + "\n"
    if args.output:
        args.output.write_text(text)
    print(text)


if __name__ == "__main__":
    main()
