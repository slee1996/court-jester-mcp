#!/usr/bin/env python3
"""Replay real minimized engine witnesses through the product CLI, not Python copies."""
from __future__ import annotations

import argparse
import importlib.util
import json
import os
from pathlib import Path
import sys


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--root", type=Path, required=True)
    parser.add_argument("--binary", type=Path, required=True)
    args = parser.parse_args()
    spec = importlib.util.spec_from_file_location("frozen_campaign", args.root / "heldout_library_campaign.py")
    campaign = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(campaign)
    controls = json.loads((args.root / "controls.json").read_text())
    rows = []
    for control in controls:
        if control["state"] != "fault" or control["engine"] != "hypothesis":
            continue
        original = control["report"]["report"]
        command = [str(args.binary), *original["replay_argv"][1:], "--project-dir", str(args.root / "controls" / control["task"] / "fault"), "--max-calls", "8", "--timeout-seconds", "12"]
        env = dict(os.environ)
        env["PATH"] = str(Path(sys.executable).parent) + ":/opt/homebrew/bin:/usr/bin:/bin"
        result = campaign.run_process(command, cwd=args.root, timeout=15, env=env)
        try:
            report = json.loads(result["stdout"])
        except ValueError:
            report = {}
        reproduced = report.get("verdict") == "fail" and report.get("failure", {}).get("args") == original["failure"]["args"] and report.get("failure", {}).get("expected") == original["failure"]["expected"] and report.get("failure", {}).get("actual") == original["failure"]["actual"]
        rows.append({"task": control["task"], "command": command, "original_minimized_failure": original["failure"], "reproduced": reproduced, "result": result, "report": report})
        campaign.write_json(args.root / "replays.json", rows)
    print(json.dumps([{ "task": row["task"], "reproduced": row["reproduced"], "calls": row["report"].get("calls"), "wall_seconds": row["result"]["wall_seconds"]} for row in rows]))


if __name__ == "__main__":
    main()
