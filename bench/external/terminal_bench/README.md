# Terminal-Bench Stress Lane Adapter

Reusable [Terminal-Bench (`tb`)](https://github.com/laude-institute/terminal-bench) custom agent adapter and pilot harness for evaluating Court Jester (`court-jester verify`) as an external stress benchmark alongside the curated `bench/` suites (see [`docs/terminal-bench-stress-plan.md`](../../../docs/terminal-bench-stress-plan.md)).

## Modules

| File | Purpose |
|---|---|
| `cj_codex_agent.py` | Custom `CourtJesterCodexAgent(BaseAgent)` driving Codex CLI (`codex exec --json`) inside task containers across three matched policies (`baseline`, `retry-once-no-verify`, `repair-loop`). Gracefully imports `terminal_bench` with fallback shims so host `python3 -m unittest` runs without `tb`'s venv. |
| `select_tasks.py` | Offline metadata inspector & manifest validator over cached `~/.cache/terminal-bench/` task directories (`task.yaml`, `Dockerfile`, `solution.sh`). Never imported by the live agent. |
| `run_pilot.py` | CLI orchestrator that loads a pinned manifest (or explicit `--dataset` + `--task-ids`) and runs `tb run --agent-import-path bench.external.terminal_bench.cj_codex_agent:CourtJesterCodexAgent` with `PYTHONPATH=<repo_root>`. Supports `--dry-run`. |
| `collect_results.py` | Merges Terminal-Bench official grader `results.json` with each trial's `agent-logs/cj_telemetry.json` and writes `summary.json` + `summary.md` (paired lifts, McNemar exact p-value, deterministic 95% bootstrap CI, applicability, binary compatibility, verify funnel, false positives, latency/token deltas). |

## Policies

| Policy | Behavior |
|---|---|
| `baseline` | Single `codex exec` attempt (`attempt0_timeout_sec`, default 360s). No Court Jester. |
| `retry-once-no-verify` | Attempt 0 followed by one bounded neutral self-review `codex exec` pass (`repair_timeout_sec`, default 240s). Controls for extra compute/turns without Court Jester. |
| `repair-loop` | Attempt 0 -> detect changed `.py`/`.ts`/`.tsx` source files (excluding tests and cache/build dirs) -> run `court-jester verify --report-level minimal [--diff-file ...]` -> trigger 1 bounded `codex exec` repair pass **only** when at least one file returns `verdict == "fail"` (never on `pass` or pure `inconclusive`) -> re-run `court-jester verify` (Round 2) to record `repaired_after_verify_failure`. |

## Binary Provisioning & Compatibility Telemetry

- Copies static Linux `codex` (and `codex-code-mode-host` when present) from `<codex_bin_dir>/linux-<arch>/` into `/usr/local/bin/` (`0755`).
- Prepends `/opt/miniconda3/envs/testbed/bin` or `/opt/conda/envs/testbed/bin` to container `PATH` when present (required by SWE-bench containers).
- In `repair-loop`:
  1. Copies published `v0.2.19` `<cj_bin_dir>/linux-<arch>/court-jester` to `/usr/local/bin/court-jester` and probes `--version`.
  2. Records `published_binary_compatible` and `published_binary_probe_stderr` (capturing `GLIBC_2.39` incompatibilities on older images such as Debian Bookworm).
  3. If the published binary fails `--version` and `allow_musl_fallback=True` and `<cj_bin_dir>/musl-<arch>/court-jester` exists, installs the static musl fallback, re-probes `--version`, and records `cj_binary_provenance: "v0.2.19-musl-compat"` plus host SHA-256.

## Security & Hygiene Guarantees

1. **Transient Auth Lifecycle:** Host `auth.json` is copied to `<container_home>/.codex/auth.json` (`chmod 600`) inside a `try: ... finally:` block. The `finally:` block unconditionally removes `<container_home>/.codex/auth.json`, `<container_home>/.codex`, `/tmp/.cj_pre_snapshot`, and `/tmp/.cj_diff_*.patch`, then verifies `[ ! -e "<container_home>/.codex/auth.json" ]` and records `auth_cleaned` in `cj_telemetry.json`.
2. **Secret Redaction:** `auth.json` contents are never printed or serialized. Known secret values and Bearer/JWT/API-key patterns are redacted before writing any Codex stdout/stderr logs or telemetry fields to `logging_dir`.
3. **No Test Leakage:** Workspace snapshots and changed-file detection strictly scan `workdir` and explicitly exclude `/tests` and test directories (`tests/`, `test/`, `__tests__/`, `test_*.py`, `*_test.py`, `*.test.ts`, `*.spec.ts`).

## Usage

### 1. Inspect Cached Datasets & Validate Manifest

```bash
python3 -m bench.external.terminal_bench.select_tasks inspect \
  --dataset terminal-bench-core --version 0.1.1 --only-applicable --exclude-swebench-overlap

python3 -m bench.external.terminal_bench.select_tasks validate \
  bench/external/terminal_bench/pilot_tasks_v0.2.19.json --check-cache
```

### 2. Dry-Run (No Docker Required)

```bash
python3 -m bench.external.terminal_bench.run_pilot \
  --manifest bench/external/terminal_bench/pilot_tasks_v0.2.19.json \
  --output-path bench/results/v0.2.19-tb-pilot \
  --run-prefix pilot-v0.2.19 \
  --dry-run
```

### 3. Single-Task Canary

```bash
python3 -m bench.external.terminal_bench.run_pilot \
  --dataset terminal-bench-core==0.1.1 \
  --task-ids csv-to-parquet \
  --policies baseline,repair-loop \
  --output-path bench/results/v0.2.19-tb-canary \
  --run-prefix canary \
  --n-concurrent 1 \
  --no-cleanup
```

### 4. Full 3-Policy Pilot Run

```bash
python3 -m bench.external.terminal_bench.run_pilot \
  --manifest bench/external/terminal_bench/pilot_tasks_v0.2.19.json \
  --policies baseline,retry-once-no-verify,repair-loop \
  --output-path bench/results/v0.2.19-tb-pilot \
  --run-prefix pilot-v0.2.19 \
  --n-concurrent 2 \
  --no-cleanup
```

### 5. Collect & Summarize Results

```bash
python3 -m bench.external.terminal_bench.collect_results \
  --pilot-dir bench/results/v0.2.19-tb-pilot \
  --manifest bench/external/terminal_bench/pilot_tasks_v0.2.19.json
```

This writes `summary.json` and `summary.md` under the pilot directory with per-dataset and pooled tables covering:

- Official Terminal-Bench pass rate per policy (`baseline`, `retry-once-no-verify`, `repair-loop`)
- Paired lifts (`repair-loop` vs `baseline`, `repair-loop` vs `retry-once-no-verify`) with discordant counts (`n01`/`n10`), exact two-sided McNemar p-value, and deterministic 10,000-sample bootstrap 95% CI — both overall and restricted to `court_jester_applicable` tasks
- Applicability rate and Python/TypeScript split
- Published binary compatibility rate and musl compat fallback count
- Verify verdict breakdown, stage failures, execute failure kinds, `module_load_blocked` and `no_inputs_reached` rates
- Catch-and-repair funnel and strict/baseline-paired verifier false-positive audit lists
- Median added wall-clock latency, token deltas, auth hygiene verification, and stress-plan `failure_category` counts

## Unit Tests

```bash
python3 -m unittest discover -s bench/external/terminal_bench -p 'test_*.py' -v
```
