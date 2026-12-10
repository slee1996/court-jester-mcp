# Court Jester 0.2.21

Release date: 2026-12-10

Court Jester `0.2.21` expands real-world Python test-runner coverage, closes `pytest` false-positive classification defects surfaced during our 50-task Paired Attempt-0 Fork SWE-bench Verified evaluation, adds `must_raise` exception contracts and AST-harvested Python seeds, and upgrades diff-scoped `--test-quality` mutation testing to work cleanly across `pytest`, `unittest`, Django (`tests/runtests.py`), SymPy (`bin/test`), and Python `src/`-layout repositories.

## Verifier, runner, and oracle improvements

- **Repo-native Django and SymPy authoritative test runners (`src/types.rs`, `src/tools/sandbox.rs`, `src/tools/sandbox/{docker,instrumentation,test_runners}.rs`):**
  - Added `HarnessRuntime::DjangoRuntests` (`python3 tests/runtests.py --verbosity 2 --parallel 1 [--settings=test_sqlite] <label>`) and `HarnessRuntime::SympyTest` / `TestAdapter::SympyTest` (`python3 bin/test -C --verbose <relpath>`) with `PythonSitecustomize` instrumentation and full `--test-quality` mutation support.
  - Added Python `unittest` runner fidelity (`HarnessRuntime::Unittest` / `TestAdapter::Unittest`) and nearest-ancestor `conftest.py` resolution for `pytest` tests inside subdirectories.
- **Python `src/` and `lib/` layout `PYTHONPATH` resolution inside owned workspaces (`src/tools/sandbox/ownership.rs`):**
  - `OwnedWorkspace::new` now prepends owned Python package roots (such as `<owned>/src` and `<owned>/lib`) to `dependency_roots` / `PYTHONPATH` so instrumented and mutated copies resolve ahead of ambient editable installs (`.egg-link` / `.pth`), unlocking `target_entered` tracking and `--test-quality` mutation campaigns on `src/`-layout repos such as `pytest`.
- **Eliminated `pytest` false-positive gates and warning-masked diagnostics (`src/tools/sandbox/test_runners.rs`, `src/tools/verify/authoritative.rs`):**
  - Adapter-scoped stdout inspection for Court Jester sandbox denial sentinels (`court-jester process spawn denied` / `court-jester network access denied`) on Python structured runners (`Pytest`, `Unittest`, `SympyTest`) prevents sandbox denials from being promoted into gating `TargetCode`/`AssertionFailure` while keeping `Opaque` transport strictly stderr-scoped.
  - Added nested `pytester` session-depth tracking in `analyze_pytest_output` so inner session output emitted under `pytest -s` never leaks into outer failure classification.
  - Scoped raw `"AssertionError"` substring heuristics in `authoritative.rs` strictly to opaque scripts so passing structured test runners (`exit_code == Some(0)`) are never falsely overridden.
  - `authoritative_test_stage` now leads with structured `FailureDiagnostic` messages and suppresses warning-only `stderr` (such as `DeprecationWarning`), while `classify_unittest_result` / `classify_sympy_test_result` prioritize real exception classes over `*Warning` lines.
- **Diff-scoped `--test-quality` mutation testing & instrumentation hardening (`src/tools/test_quality.rs`, `src/tools/verify/{test_quality_stage,instrumentation,reporting}.rs`):**
  - Diff-scoped mutation campaigns now include non-nested class methods and `_helper` functions modified by `--diff-file` and prioritize mutants on diff-changed lines.
  - Python surface instrumentation preserves leading module/function docstrings and emits newline-delimited, flushed `target_entered` JSON lines so verbose `unittest -v` output never merges markers onto test-name lines.
- **Reviewed `must_raise` contracts & AST seed harvesting (`src/tools/contracts/`, `src/tools/verify/{contract,seeds}.rs`, `src/tools/synthesize/python.rs`):**
  - Added `must_raise` exception-contract assertions (`type` + optional `message_contains`) across reviewed contracts (`contract_version: 2`, backward-compatible with v1) with deterministic, Hypothesis, and Atheris runner support.
  - Added AST-based seed harvesting from existing repository call sites and test suites (`src/tools/verify/seeds.rs`) to enrich Python fuzzing inputs with real domain literals.

## External SWE-bench benchmark & evaluation tooling

- **Paired Attempt-0 Fork SWE-bench runner (`bench/external/terminal_bench/run_paired_fork.py`, `cj_codex_agent.py`, `collect_results.py`, `swebench_verified_50_v0.2.21.json`):**
  - Added deterministic Attempt-0 patch capture (`attempt0.patch` vs `final.patch`) and `PatchReplayAgent` official replay grading with `apply_exit_code == 0` enforcement, eliminating Attempt-0 LLM sampling variance completely.
  - Tightened `is_workspace_test_file` so non-test helper modules inside `tests/` (such as `tests/migrations/routers.py`) do not override real test modules (`tests/migrations/test_loader.py`), and added shared package-directory ranking for changed test files.
  - Added opt-in `--verify-network {deny,allow}` and clean-room `base_commit` worktree `--spec-oracle` (`spec_oracle.py`, `--spec-oracle-reasoning-effort`) with fail-closed base-first red/green validation and pre-Round-2 cleanup.
- **Honest empirical findings from our 50-task paired SWE-bench Verified run and live diagnostic cohorts (`codex-cli 0.163.0` / `gpt-6.1-sol low`):**
  - 50-task paired baseline: `33/50 (66.0%) -> 33/50 (66.0%)` (`+0/-0`, `0` regressions, `50/50` static musl binary compatibility, `100/100` `auth_cleaned`, `15/15` replays verified `apply_exit_code == 0`).
  - Live validation of `0.2.21` fixes: `0` strict false positives (`pytest-5787`, `pytest-10081`, `pylint-6528` fixed); live mutation campaigns verified across Django (`django-13513` 4/4 killed, `django-15252` 4 planned), SymPy (`sympy-19783` 2/2 killed, `sympy-13798` caught `test_latex_indexed`), and `src/`-layout `pytest` (`pytest-5787` 4/4 killed); clean-room `--spec-oracle` eliminated edit-anchoring contamination (`0/8` -> `2` verified triggers, `sphinx-10614` repaired `fail -> pass`, `0` regressions).

## Validation

- `python3 scripts/check_release.py --tag v0.2.21`: valid (`release metadata valid for v0.2.21`).
- `cargo fmt --all -- --check` and `cargo clippy --locked --all-targets -- -D warnings`: 0 warnings.
- `cargo test --locked -- --test-threads=1`: **817 passed / 0 failed** (plus Docker isolated `doctor_test` **2/2 passed** and `cancelled_real_container_worker` **1/1 passed**).
- `tests/*_test.py`: **16 passed / 0 failed**; `bench/test_*.py` + `bench/external/terminal_bench/test_terminal_bench_adapter.py`: **158 passed / 0 failed**.
- Release-binary gates (`target/release/court-jester` `0.2.21`): `smoke_cli.py --verify-sample`, `check_repair_loop.py`, Python & TypeScript `check_onboarding.py`, `smoke_contracts.py`, `bench.test_quality_corpus`, `prepare_release.py`, `realistic-repair-v1` dry-run, and `swebench-lite-pilot --enforce-heldout-lock` dry-run all passed.
- `fuzz-effectiveness-v5`: **30/30** (`specificity: 1.0`, `mutation_recall: 1.0`, `controls_clean: 11/11`, `mutations_detected: 9/9`, `observations_matched: 10/10`).
- Live ARM64 Linux SWE-bench Verified validation (`musl` static binary): 50-task paired benchmark (`50/50` binary compatibility, `100/100` `auth_cleaned`, `15/15` replays verified `apply_exit_code = 0`) plus 10-task diagnostic and 7-task clean-room cohorts verifying P0 `pytest` fixes, P1 Django/SymPy adapters, `src/`-layout `PYTHONPATH`, and clean-room `--spec-oracle`.
