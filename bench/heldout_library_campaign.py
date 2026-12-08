#!/usr/bin/env python3
"""Frozen whole-library repair experiment. No private evaluator enters repair prompts.

Run on mac-mini with its existing Python 3.9 native-engine venv. `prepare` must
precede `run`; the immutable freeze records archives, complete source trees,
mutations, public cases, private cases, budget, and evaluator/runner hashes.
This is an authored fault campaign, NOT blind external validation.
"""
from __future__ import annotations

import argparse
import concurrent.futures
import hashlib
import importlib.util
import json
import math
import os
from pathlib import Path
import random
import shutil
import signal
import subprocess
import sys
import tarfile
import time
import uuid

ARMS = ("no_verifier", "public_test", "blind_retry", "cj", "hypothesis", "atheris")
TASKS = [
    {"id": "inflection-acronym", "distribution": "inflection", "version": "0.5.1", "license": "MIT", "source": "inflection/__init__.py", "module": "inflection", "path": "underscore", "old": '    word = re.sub(r"([A-Z]+)([A-Z][a-z])", r\'\\1_\\2\', word)\n', "new": "", "issue": "Restore upstream-compatible underscore conversion across capitalization boundaries without regressing any other library APIs.", "public": [["DeviceType"], ["foo-bar"], [""]], "private": [["HTTPServer"], ["XMLParser"], ["IOError"], ["JSONAPIClient"], ["ABCDef"], ["aB"], ["already_snake"], ["ÉclairHTTPServer"]]},
    {"id": "roman-subtractive", "distribution": "roman", "version": "4.2", "license": "ZPL-2.1", "source": "src/roman.py", "module": "roman", "path": "toRoman", "old": "('CM', 900)", "new": "('CM', 899)", "issue": "Restore upstream-compatible integer/Roman numeral conversions across subtractive notation, preserving range and invalid-input behavior.", "public": [[1], [5], [10], [50]], "private": [[n] for n in [0, 899, 900, 901, 999, 1899, 1999, 3999, 4999, -1, 5000]]},
    {"id": "shortuuid-length", "distribution": "shortuuid", "version": "1.0.13", "license": "BSD-3-Clause", "source": "shortuuid/main.py", "module": "shortuuid.main", "path": "encoded_length", "constructor": "ShortUUID", "old": "return int(math.ceil(factor * num_bytes))", "new": "return int(factor * num_bytes)", "issue": "Restore upstream-compatible encoded_length estimates for different byte sizes and custom alphabets, preserving all other ShortUUID behavior.", "public": [[0]], "private": [[n] for n in [1, 2, 3, 4, 7, 8, 15, 16, 17, 31, 32, 127]]},
]


def digest(data):
    return hashlib.sha256(data).hexdigest()


def write_json(path, value):
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(json.dumps(value, indent=2, ensure_ascii=False) + "\n")


def hashes(root):
    return {str(p.relative_to(root)): digest(p.read_bytes()) for p in sorted(root.rglob("*")) if p.is_file() and "__pycache__" not in p.parts and p.suffix != ".pyc"}


def load(path, name):
    spec = importlib.util.spec_from_file_location(name, path)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def outcome(module, task, args, constructor_args=None):
    try:
        target = getattr(module, task["constructor"])(*(constructor_args or [])) if task.get("constructor") else module
        value = getattr(target, task["path"])(*args)
        return {"value": value}
    except Exception as exc:
        return {"error": type(exc).__name__, "message": str(exc)}


def scoring_cases(task):
    rows = [{"path": task["path"], "args": args} for args in task["private"]]
    # Independent compatibility checks cover unaffected entrypoints as well.
    if task["distribution"] == "inflection":
        rows += [{"path": name, "args": [value]} for name, values in {"pluralize": ["person", "fish", "octopus", "post"], "singularize": ["people", "posts", "sheep"], "camelize": ["active_model", "io_error"], "ordinalize": [1, 2, 3, 11, 21, -11], "parameterize": ["Donald E. Knuth", "älämölö"], "titleize": ["TheManWithoutAPast"], "tableize": ["RawScaledScorer"], "transliterate": ["älämölö"]}.items() for value in values]
    elif task["distribution"] == "roman":
        rows += [{"path": "toRoman", "args": [n]} for n in range(5000)]
        rows += [{"path": "fromRoman", "args": [s]} for s in ["N", "CM", "CMXCIX", "MCMXCIX", "MMMMCMXCIX", "", "IIII", "VX", "lower"]]
    else:
        rows += [{"path": "encoded_length", "args": [n], "constructor_args": [alphabet]} for alphabet in ["01", "abc", "0123456789abcdef", "abcdefghijklmnopqrstuvwxyz"] for n in [0, 1, 2, 7, 16, 31]]
        rows += [{"path": "get_alphabet", "args": [], "constructor_args": ["cbacba"]}, {"path": "uuid", "args": ["example.com"]}, {"path": "uuid", "args": ["https://example.com"]}]
    return rows


def prepare(root):
    if (root / "freeze.json").exists():
        raise RuntimeError("freeze already exists; use a new isolated root")
    start = time.monotonic()
    prepared = []
    for task in TASKS:
        task = dict(task)
        archive = root / "downloads" / (task["distribution"] + "-" + task["version"] + ".tar.gz")
        upstream = root / "upstream" / (task["distribution"] + "-" + task["version"])
        if not upstream.exists():
            with tarfile.open(archive) as tar:
                tar.extractall(root / "upstream")
        clean = root / "private" / task["id"] / "reference"
        candidate = root / "frozen" / task["id"]
        shutil.copytree(upstream, clean)
        shutil.copytree(upstream, candidate)
        p = candidate / task["source"]
        text = p.read_text()
        if text.count(task["old"]) != 1:
            raise RuntimeError("mutation must match exactly once: " + task["id"])
        p.write_text(text.replace(task["old"], task["new"]))
        reference = load(clean / task["source"], "ref_" + task["distribution"])
        task["public_expected"] = [outcome(reference, task, args) for args in task["public"]]
        task["scoring_cases"] = scoring_cases(task)
        task["archive_sha256"] = digest(archive.read_bytes())
        task["reference_files"] = hashes(clean)
        task["candidate_files"] = hashes(candidate)
        task["source_diff"] = {"file": task["source"], "old": task["old"], "new": task["new"]}
        task["public_sha256"] = digest(json.dumps([task["public"], task["public_expected"]], sort_keys=True).encode())
        task["private_sha256"] = digest(json.dumps(task["scoring_cases"], sort_keys=True).encode())
        prepared.append(task)
    freeze = {"schema_version": 1, "frozen_at_unix": time.time(), "tasks": prepared, "arms": ARMS, "attempts_per_arm": 2, "agent_seconds_per_attempt": 100, "feedback_seconds_per_attempt": 12, "engine_max_calls": 256, "model": "gpt-5.6-terra", "reasoning_effort": "low", "max_output_tokens": 6000, "runner_sha256": digest(Path(__file__).read_bytes()), "setup_seconds": time.monotonic() - start, "shared_source_download_seconds": 3.29, "provider_handshake_tokens": {"input_tokens": 13501, "cached_input_tokens": 6912, "output_tokens": 5}, "provider_unavailable_models": ["gpt-5.4: unsupported by this ChatGPT account"], "claim": "Authored seeded-fault full-library campaign; private scoring withheld from repair, not blind external validation.", "provider": "authenticated Codex CLI; ChatGPT subscription; dollar pricing unavailable"}
    write_json(root / "freeze.json", freeze)
    (root / "freeze.sha256").write_text(digest((root / "freeze.json").read_bytes()) + "\n")
    print(json.dumps({"freeze_sha256": digest((root / "freeze.json").read_bytes()), "tasks": [t["id"] for t in prepared]}))


def run_process(command, *, cwd, timeout, input_text=None, env=None):
    started = time.monotonic()
    proc = subprocess.Popen(command, cwd=cwd, stdin=subprocess.PIPE if input_text is not None else subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True, start_new_session=True, env=env)
    timed_out = False
    try:
        stdout, stderr = proc.communicate(input_text, timeout=timeout)
    except subprocess.TimeoutExpired:
        timed_out = True
        os.killpg(proc.pid, signal.SIGKILL)
        stdout, stderr = proc.communicate()
    return {"returncode": proc.returncode, "timed_out": timed_out, "stdout": stdout, "stderr": stderr, "wall_seconds": time.monotonic() - started}

def extract_agent(result):
    usage = {}
    messages = []
    tool_items = []
    for line in result["stdout"].splitlines():
        try:
            event = json.loads(line)
        except ValueError:
            continue
        if event.get("type") == "turn.completed":
            usage = event.get("usage", {})
        item = event.get("item", {})
        if item.get("type") == "agent_message":
            messages.append(item.get("text", ""))
        if item.get("type") not in ("agent_message", "error", None):
            tool_items.append(item)
    result["usage"] = usage
    result["response"] = messages[-1] if messages else None
    result["tool_items"] = tool_items
    return result


def agent(root, task, workspace, feedback, attempt, budget):
    # Only complete implementation source and PUBLIC examples enter the model.
    # The private evaluator and upstream reference are never named or attached.
    package = workspace / ("src" if task["distribution"] == "roman" else task["distribution"])
    sources = {str(p.relative_to(workspace)): p.read_text() for p in package.rglob("*.py") if not p.name.startswith("test") and p.name != "django_fields.py"}
    public = [{"args": args, "expected": expected} for args, expected in zip(task["public"], task["public_expected"])]
    prompt = "You are repairing a complete small Python OSS library. Return JSON only: {\"edits\":[{\"path\":\"relative/path.py\",\"content\":\"complete replacement file\"}],\"summary\":\"...\"}. You are a real repair agent, not a patch selector. Infer the correct implementation. Do not use tools, read filesystem files, browse upstream or execute anything. Only the supplied implementation and public examples are available. Preserve all unrelated behavior. Do not add tests.\nIssue: " + task["issue"] + "\nAttempt: " + str(attempt + 1) + "\nPublic examples: " + json.dumps(public) + "\nFeedback: " + (feedback or "No verifier feedback is available. Inspect and repair the source independently.") + "\nComplete library implementation files:\n" + json.dumps(sources)
    # Empty process CWD prevents accidental source/evaluator discovery. Model
    # outputs are applied by this runner, never executed as shell commands.
    empty = root / "agent_cwd" / task["id"] / workspace.name
    empty.mkdir(parents=True, exist_ok=True)
    command = ["/opt/homebrew/bin/codex", "exec", "--ignore-user-config", "--ignore-rules", "--ephemeral", "--skip-git-repo-check", "--sandbox", "read-only", "--json", "-m", budget["model"], "-c", 'model_reasoning_effort="low"', "-c", "model_max_output_tokens=6000", "-"]
    result = extract_agent(run_process(command, cwd=empty, timeout=budget["agent_seconds_per_attempt"], input_text=prompt))
    result["prompt_sha256"] = digest(prompt.encode())
    result["prompt_characters"] = len(prompt)
    response = result.get("response")
    try:
        if response and response.startswith("```"):
            response = response.split("\n", 1)[1].rsplit("```", 1)[0]
        parsed = json.loads(response or "")
        edits = parsed["edits"]
        allowed = set(sources)
        for edit in edits:
            if edit["path"] not in allowed or not isinstance(edit["content"], str):
                raise ValueError("edit outside supplied source")
        for edit in edits:
            (workspace / edit["path"]).write_text(edit["content"])
        result["applied_edits"] = [e["path"] for e in edits]
    except (ValueError, KeyError, TypeError) as exc:
        result["apply_error"] = str(exc)
    return result


def contract_for(task):
    if task["distribution"] == "inflection":
        domain = {"type": "string", "alphabet": "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz_-", "min_size": 0, "max_size": 24}
    elif task["distribution"] == "roman":
        domain = {"type": "integer", "min": 0, "max": 4999}
    else:
        domain = {"type": "integer", "min": 0, "max": 128}
    entry = {"path": task["path"], "domains": [domain], "oracle": {"kind": "differential"}, "examples": [{"args": args, "expected": expected} for args, expected in zip(task["public"], task["public_expected"])]}
    if task.get("constructor"):
        entry["constructor"] = {"path": task["constructor"], "args": [], "kwargs": {}}
    return {"schema_version": 1, "approved": True, "callables": [entry]}


def feedback(root, task, workspace, arm, binary, attempt, budget):
    if arm in ("no_verifier", "blind_retry"):
        return {"verdict": "not_requested", "wall_seconds": 0, "feedback": None}
    if arm == "public_test":
        started = time.monotonic()
        try:
            candidate = load(workspace / task["source"], "public_" + task["id"].replace("-", "_"))
            rows = [{"args": args, "expected": expected, "actual": outcome(candidate, task, args)} for args, expected in zip(task["public"], task["public_expected"])]
            failed = [row for row in rows if row["expected"] != row["actual"]]
            return {"verdict": "fail" if failed else "pass", "wall_seconds": time.monotonic() - started, "feedback": json.dumps({"public_examples": rows})}
        except Exception as exc:
            return {"verdict": "fail", "wall_seconds": time.monotonic() - started, "feedback": str(exc)}
    engine = "deterministic" if arm == "cj" else arm
    contract_path = workspace / "campaign_contract.json"
    write_json(contract_path, contract_for(task))
    reference = root / "private" / task["id"] / "reference"
    command = [str(binary), "contract", "run", "--file", str(workspace / task["source"]), "--language", "python", "--contract-file", str(contract_path), "--engine", engine, "--base-file", str(reference / task["source"]), "--base-project-dir", str(reference), "--project-dir", str(workspace), "--max-calls", str(budget["engine_max_calls"]), "--seed", str(budget.get("seed", 20261019)), "--timeout-seconds", str(budget["feedback_seconds_per_attempt"])]
    env = dict(os.environ)
    env["PATH"] = str(Path(sys.executable).parent) + ":/opt/homebrew/bin:/usr/bin:/bin"
    result = run_process(command, cwd=root, timeout=budget["feedback_seconds_per_attempt"] + 3, env=env)
    try:
        parsed = json.loads(result["stdout"])
    except ValueError:
        parsed = {}
    result["verdict"] = parsed.get("verdict", "inconclusive")
    result["report"] = parsed
    # Strip reference and evaluator locations from agent-facing diagnostics.
    text = result["stdout"] or result["stderr"]
    text = text.replace(str(root), "<isolated-campaign>")
    result["feedback"] = text[:20000]
    return result


def evaluate(root, task, workspace):
    started = time.monotonic()
    rows = []
    try:
        reference = load(root / "private" / task["id"] / "reference" / task["source"], "score_reference")
        candidate = load(workspace / task["source"], "score_candidate")
        for case in task["scoring_cases"]:
            spec = dict(task, path=case["path"])
            expected = outcome(reference, spec, case["args"], case.get("constructor_args"))
            actual = outcome(candidate, spec, case["args"], case.get("constructor_args"))
            rows.append({"case": case, "compatible": expected == actual, "expected": expected, "actual": actual})
        return {"compatible": all(r["compatible"] for r in rows), "case_count": len(rows), "passed": sum(r["compatible"] for r in rows), "failures": [r for r in rows if not r["compatible"]][:20], "wall_seconds": time.monotonic() - started}
    except Exception as exc:
        return {"compatible": False, "case_count": 0, "passed": 0, "error": repr(exc), "wall_seconds": time.monotonic() - started}


def cell(root, task, arm, binary, budget):
    started = time.monotonic()
    workspace = root / "workspaces" / task["id"] / arm
    shutil.copytree(root / "frozen" / task["id"], workspace)
    attempts = []
    feedback_text = None
    for attempt in range(budget["attempts_per_arm"]):
        if arm == "blind_retry" and attempt:
            shutil.rmtree(workspace)
            shutil.copytree(root / "frozen" / task["id"], workspace)
        repair = agent(root, task, workspace, feedback_text, attempt, budget)
        report = feedback(root, task, workspace, arm, binary, attempt, budget)
        # Private scoring is deliberately postponed until ALL repair calls end.
        feedback_text = report.get("feedback")
        attempts.append({"repair": repair, "feedback": report})
        write_json(root / "results" / (task["id"] + "-" + arm + "-attempts.json"), attempts)
    score = evaluate(root, task, workspace)
    result = {"task": task["id"], "arm": arm, "attempts": attempts, "final": score, "final_hashes": hashes(workspace), "wall_seconds": time.monotonic() - started, "agent_wall_seconds": sum(a["repair"]["wall_seconds"] for a in attempts), "feedback_wall_seconds": sum(a["feedback"]["wall_seconds"] for a in attempts), "tokens": {key: sum(a["repair"].get("usage", {}).get(key, 0) for a in attempts) for key in ("input_tokens", "cached_input_tokens", "output_tokens")}, "abstentions": sum(a["feedback"]["verdict"] in ("inconclusive", "abstain") for a in attempts), "budget": {"attempts": 2, "agent_wall_cap_seconds": 200, "feedback_wall_cap_seconds": 24, "token_cap": "output 6000/call requested; input source size identical at first call; actual usage recorded", "matched_by": "same attempt count and per-stage wall caps; actual token totals not matched"}}
    write_json(root / "results" / (task["id"] + "-" + arm + ".json"), result)
    print(json.dumps({"task": task["id"], "arm": arm, "compatible": score["compatible"], "tokens": result["tokens"], "seconds": result["wall_seconds"]}), flush=True)
    return result


def controls(root, binary, budget):
    rows = []
    for task in budget["tasks"]:
        for state in ("clean", "fault"):
            workspace = root / "controls" / task["id"] / state
            shutil.copytree(root / ("private/" + task["id"] + "/reference" if state == "clean" else "frozen/" + task["id"]), workspace)
            for arm in ("cj", "hypothesis", "atheris"):
                report = feedback(root, task, workspace, arm, binary, 0, budget)
                rows.append({"task": task["id"], "state": state, "engine": arm, "report": report})
                write_json(root / "controls.json", rows)
    return rows


def branch_lane(root, binary, budget):
    """Same frozen acronym domain/oracle, seeds and call/wall caps per engine."""
    task = budget["tasks"][0]
    rows = []
    workspace = root / "controls" / task["id"] / "fault"
    for seed in (1, 2, 3):
        for arm in ("cj", "hypothesis", "atheris"):
            lane_budget = dict(budget, engine_max_calls=256, seed=seed)
            report = feedback(root, task, workspace, arm, binary, 0, lane_budget)
            rows.append({"seed": seed, "engine": arm, "max_calls": 256, "wall_cap_seconds": 12, "report": report})
            write_json(root / "branch_lane.json", rows)
    return rows


def run(root, binary, workers, arms):
    freeze_bytes = (root / "freeze.json").read_bytes()
    if digest(freeze_bytes) != (root / "freeze.sha256").read_text().strip():
        raise RuntimeError("freeze changed")
    budget = json.loads(freeze_bytes)
    if digest(Path(__file__).read_bytes()) != budget["runner_sha256"]:
        raise RuntimeError("runner changed since freeze")
    started = time.monotonic()
    with concurrent.futures.ThreadPoolExecutor(max_workers=workers) as pool:
        jobs = [pool.submit(cell, root, task, arm, binary, budget) for task in budget["tasks"] for arm in arms]
        results = [job.result() for job in jobs]
    engine_run = any(arm in ("cj", "hypothesis", "atheris") for arm in arms)
    clean_controls = controls(root, binary, budget) if engine_run else []
    lane = branch_lane(root, binary, budget) if engine_run else []
    all_results = [json.loads(p.read_text()) for p in sorted((root / "results").glob("*.json")) if not p.name.endswith("-attempts.json")]
    summary = {"freeze_sha256": digest(freeze_bytes), "results": [{k: v for k, v in result.items() if k != "attempts"} for result in all_results], "control_verdicts": [{"task": r["task"], "state": r["state"], "engine": r["engine"], "verdict": r["report"]["verdict"]} for r in clean_controls], "branch_lane": lane, "invocation_arms": arms, "wall_seconds": time.monotonic() - started, "binary_sha256": digest(binary.read_bytes()) if binary else None, "python": sys.version, "scope": budget["claim"]}
    write_json(root / ("summary.json" if engine_run else "summary-baselines.json"), summary)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("command", choices=["prepare", "run"])
    parser.add_argument("--root", type=Path, required=True)
    parser.add_argument("--binary", type=Path)
    parser.add_argument("--workers", type=int, default=6)
    parser.add_argument("--arms", nargs="+", choices=ARMS, default=list(ARMS))
    args = parser.parse_args()
    if args.command == "prepare":
        prepare(args.root)
    else:
        if any(arm in ("cj", "hypothesis", "atheris") for arm in args.arms) and (not args.binary or not args.binary.exists()):
            parser.error("engine arms require an existing --binary")
        run(args.root, args.binary, args.workers, args.arms)


if __name__ == "__main__":
    main()
