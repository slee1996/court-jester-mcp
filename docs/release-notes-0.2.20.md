# Court Jester 0.2.20

Release date: 2026-12-09

Court Jester `0.2.20` fixes six concrete portability, sandbox, diff-scoping, and Python synthesis defects uncovered during our 48-trial external industry benchmark pilot (`terminal-bench-core==0.1.1` + `swebench-verified` × 3 matched policies) on `v0.2.19`, and adds the reusable Terminal-Bench `BaseAgent` adapter and benchmark harness hardening.

## Runtime, sandbox, and synthesis fixes

- **Statically linked `musl` Linux release binaries (`.github/workflows/release.yml`, `tests/release_test.py`):**
  - `v0.2.19` Linux release archives linked dynamically against `GLIBC_2.39`, failing on 14/16 Debian 12 and Ubuntu 22.04 containers.
  - Linux release builds now compile statically against `x86_64-unknown-linux-musl` and `aarch64-unknown-linux-musl` (`+crt-static` + `musl-gcc`) and verify zero `NEEDED`/`GLIBC_` dependencies in CI before publishing.
- **Conda (`CONDA_PREFIX`) resolution & single-threaded BLAS defaults (`src/tools/sandbox.rs`):**
  - Active `CONDA_PREFIX` environments are now resolved alongside `VIRTUAL_ENV` (with `VIRTUAL_ENV` taking precedence) and suppress unintended `uv` overrides.
  - Python harness runs now default `OPENBLAS_NUM_THREADS`, `OMP_NUM_THREADS`, `MKL_NUM_THREADS`, `NUMEXPR_NUM_THREADS`, and `VECLIB_MAXIMUM_THREADS` to `1` unless explicitly overridden.
- **Unified process-group RSS memory enforcement (`src/tools/sandbox/process.rs`):**
  - Removed tight Linux `RLIMIT_AS`/`RLIMIT_DATA` virtual-address caps on Python subprocesses that aborted OpenBLAS/NumPy/Pandas on import under default `--memory-mb 512`, enforcing `memory_mb` uniformly via the process-group RSS watchdog across both Python and TypeScript.
- **Pytest fixture/conftest/setup classification & excerpt prioritization (`src/tools/sandbox/test_runners.rs`):**
  - Fixture-only (`fixture '...' not found`), setup (`ERROR at setup of`), and `PluginValidationError` failures with no test-body failure now classify as blocking `Environment` (`inconclusive`) instead of `TargetCode`/`AssertionFailure` (`fail`), and conftest `ImportError` classifies as `Environment`/`ModuleLoad`.
  - When real `FAILED` test assertions appear alongside setup errors, failure excerpts now prioritize actual `FAILED` / `AssertionError` lines instead of setup noise.
- **Module-level binding diff-taint propagation (`src/types.rs`, `src/tools/analyze.rs`):**
  - `analyze::filter_changed_functions` now propagates `--diff-file` edits on top-level module bindings (such as module-level regexes or constants in Python and TypeScript, with transitive binding closure and local-shadowing exclusion) to every function in the module referencing them.
- **Python `SystemExit` protocol resilience, CLI entrypoint classification, and AST-usage parameter inference (`src/tools/analyze.rs`, `src/tools/synthesize/python.rs`, `src/tools/synthesize/python/prelude.py`):**
  - Zero-argument Python functions directly invoking `parse_args`/`parse_known_args`/`sys.argv` are cleanly classified as `skipped_no_fuzzable_surface` (`FunctionEffect::CliArgs`), and Python fuzz/replay harnesses now catch `SystemExit` explicitly so `sys.exit(...)` never terminates the harness before `harness_completed`.
  - Added fail-closed AST-usage type inference (`ParamInfo.inferred_type`, zero parameter-name heuristics) inferring primitive `int`/`float`/`str`/`bool` domains strictly from unambiguous AST operations and literal defaults while staying `None` on conflicts, arbitrary object attributes, or nested structures. Bounded Python `_EDGE_INTS` to avoid `2**53` `range(n)` timeouts.

## Benchmark harness & external evaluation tooling

- **Benchmark harness hardening (`bench/`):** Wired `contract`, `base`, `budget`, `project-dir`, and `test-quality` options end-to-end; moved verifier-only contracts/references/tests into `bench/verify_assets/` so agent workspaces stay uncontaminated; compacted schema-v3 repair feedback; and fixed paired stats for intentional `mode == "none"` controls.
- **Reusable Terminal-Bench adapter (`bench/external/terminal_bench/`):** Added `CourtJesterCodexAgent` (`BaseAgent` subclass with unconditional `finally:` OAuth cleanup and secret redaction), `select_tasks.py`, `run_pilot.py`, `collect_results.py`, pinned pilot manifest `pilot_tasks_v0.2.19.json`, and 21 adapter unit tests.

## Validation

- `python3 scripts/check_release.py --tag v0.2.20`: valid.
- `cargo fmt --all -- --check` and `cargo clippy --locked --all-targets -- -D warnings`: 0 warnings.
- `cargo test --locked`: **803 passed / 0 failed** (plus Docker isolated `doctor_test` and `cancelled_real_container_worker`).
- `tests/*_test.py`: **16 passed / 0 failed**; `bench/test_*.py`: **144 passed / 0 failed**.
- `fuzz-effectiveness-v5`: **30/30** (`specificity: 1.0`, `recall: 1.0`); `known-good-corpus`, `realistic-repair-v1-controls`, and gold-patch replays: **0 false positives**.
- Live Linux Docker validation: static `musl` ARM64 binary ran cleanly on `node:24-bookworm-slim` (`glibc 2.36`) and passed `property_checked` on real `numpy` / OpenBLAS inside `python:3.12-slim` under default `--memory-mb 512`.
