# Court Jester 0.2.19

Release date: 2026-12-08

Court Jester 0.2.19 is the publication retry for the immutable `0.2.18` candidate. On hosted Ubuntu 26.04 LTS CI, `v0.2.18` passed all Rust, Clippy, Linux, and Docker gates and failed only `bench/test_agent_trace.py`. This release fixes that login-shell test-isolation defect and adds tail-bounding regression coverage without changing any `0.2.18` runtime, CLI, verifier, or benchmark harness semantics.

## Ubuntu 26.04 CI fix (`bench/test_agent_trace.py`)

- **Root cause:** `test_trace_shim_records_shell_and_file_read_commands` invoked `bash -lc "cat sample.txt >/dev/null"` without disabling host login-shell startup files. On Ubuntu 26.04 LTS, `/etc/profile` and `/etc/profile.d/*` invoked more than 20 shimmed commands before `cat sample.txt`, pushing the initial `bash -lc` event out of `summary["tail"]` (`events[-20:]`).
- **Fix:** `test_trace_shim_records_shell_and_file_read_commands` now invokes `bash --noprofile --norc -lc "cat sample.txt >/dev/null"` — preserving `-lc` parsing coverage in `bench/agent_trace.py`'s `shell_command()` while isolating the test from host login-profile startup noise — and verifies the shell and file-read events in both `events.jsonl` and `summary["tail"]`.
- **Regression coverage:** Added `test_trace_summary_bounds_tail_while_retaining_full_events_and_counts` to confirm that when a traced command emits more than `tail_limit` (20) events, `events.jsonl` retains the initial `shell_command` event and `summary["commands"]` / `summary["categories"]` count every command accurately while `summary["tail"]` stays bounded at `tail_limit`.
- **Verified unchanged:** Audited `bench/agent_trace.py` (`shell_command()` and `summarize_agent_trace()`) and confirmed the tracer implementation itself is sound.

## Changes carried forward unchanged from 0.2.18

All runtime, CLI, verification, modularization, and benchmark changes from the unpublished `0.2.18` candidate are carried forward unchanged (see [release-notes-0.2.18.md](release-notes-0.2.18.md) for the complete compatibility notes, validation evidence, and limitations):

- **Reviewed Python contracts, exported instances, workspace ownership (#69), and doctor probes:** `contract init|run` and `verify --contract-file`, module-declared Python class-instance execution, disposable owned source/dependency snapshots, and bounded optional-engine capability probes (`--require-capability`).
- **Synthesis soundness and heuristic retirement:** Nullable/union unwrapping and blended seed/generator exploration across Python and TypeScript, Issue #64 array-protocol / non-boolean equality oracle separation, and retirement of benchmark-overfitted function-name semantic heuristics.
- **Reporting, CI discovery, and authoritative runner fidelity (#53, #54, #57, #59, #61–#68):** Accurate `--summary human` formatting, bounded `minimal` and `repair-json` views (#61), consistent tool/candidate provenance (#62), guaranteed typed blocking diagnostics on `inconclusive` verdicts (#66), working-tree `ci` discovery with explicit zero-work accounting (#67), shared `resolve_authoritative_runner` routing for Python `pytest` and exact-import JS/TS runners, explicit `.mjs`/`.cjs`/`.mts`/`.cts` TypeScript source modes, structured TAP failure parsing, and valid Python package-module replay `__spec__`.
- **Architecture modularization and benchmark refresh:** Decomposed `src/tools/{synthesize,verify,sandbox}/` submodules, archived heuristic-era `core-current`, upgraded deterministic effectiveness suite to `fuzz-effectiveness-v5` (30 cases), and added heuristic-free `realistic-repair-v1` (8 tasks).

## Release validation

Local validation for the `v0.2.19` candidate on Rust `1.86.0` (macOS ARM64) recorded:

- `python3 scripts/check_release.py --tag v0.2.19`: `release metadata valid for v0.2.19`.
- `python3 -m unittest bench.test_agent_trace bench.test_run_matrix bench.test_runner bench.test_summarize_runs bench.test_evidence bench.test_materialize_mutation bench.test_fuzz_effectiveness bench.test_realistic_repair bench.test_test_quality_corpus`: **96 passed / 0 failed** (including both `bench.test_agent_trace` tests).
- `python3 -m unittest discover -s tests -p 'release_test.py'`: **2 passed / 0 failed**.
- `cargo fmt --all -- --check`: clean.
- `cargo clippy --locked --all-targets -- -D warnings`: clean.
- `cargo test --locked --test schema_test -- --test-threads=1`: **5 passed / 0 failed**.
- `cargo build --locked --release --bin court-jester` and `./target/release/court-jester --version`: `court-jester 0.2.19`.
- `git diff --check`: clean; `Cargo.lock` contains only the 1-line `court-jester` version bump (`0.2.18` -> `0.2.19`) with zero dependency churn.

All Rust/Clippy/Linux/Docker gates previously passed on hosted Ubuntu 26.04 CI for `v0.2.18` with unchanged Rust/runtime sources; the hosted quality and release workflows repeat the full gate suite on Linux Node 24 before publishing GitHub Release archives (`darwin-arm64`, `darwin-amd64`, `linux-arm64`, `linux-amd64`) and matching `.sha256` checksums.
