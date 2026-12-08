# Court Jester Improvement & Benchmark Refresh Plan (2026-12)

## 1. Baseline & Preservation Invariants

The working tree sits on `v0.2.17` plus extensive uncommitted Oct 19–20 Ten-Bets work (`src/tools/contracts.rs`, `src/tools/contracts/*`, `src/tools/sandbox/ownership.rs`, `src/tools/sandbox/owned_resolution.cjs`, `src/tools/readiness.rs`, `src/tools/verify/contract.rs`, held-out library campaign artifacts, and real Vitest smoke). **All uncommitted Oct 19–20 changes are load-bearing and MUST be preserved** (no `git reset`/`checkout`).

Core architectural rules (per `AGENTS.md` Repair Strategy):
- Fix defects at the shared boundary that owns the violated invariant; no specimen-, path-, package-, or error-string-specific workarounds.
- Preserve every public library re-export (`court_jester::tools::{synthesize, verify, sandbox}`) and `schema_version: 3` report contracts.
- Preserve honest three-way outcomes (`pass` / `fail` / `inconclusive`): open-domain exceptions stay `input_classification: "unknown"` (`inconclusive`, exit `3`), admitted/contract/declared-property failures gate (`fail`, exit `1`), and infrastructure/runner/collection errors never impersonate target assertions or passing tests.

---

## 2. Track A — `@synth`: Synthesis Soundness, Oracle Separation & Decomposition

**Owned files:** `src/tools/synthesize.rs`, `src/tools/synthesize/**`, `src/tools/domain.rs` (only if needed for shared nullable/union unwrapping), `tests/synthesize_test.rs`, `tests/false_negatives_test.rs`, `tests/synth_soundness_test.rs` (new).

### A1. Seed-vs-Generator Starvation & Nullable/Union Edge Unwrapping (Python + TypeScript)
- **Root causes:**
  1. `src/tools/synthesize.rs:1072-1076` (Python) and `src/tools/synthesize/typescript/prelude.ts:821-840` (TS): when `_seed_rows` / `seedRows` is non-empty, the entire random campaign loop skips type-driven generation (`if _seed_rows: _fuzz_seed_row(_seed_rows) else: [gen_list]`), and `_fuzz_like_seed(None)` / `_fuzzLikeSeed(null | undefined)` only returns `None` / `null` / `undefined`. In TS, pairwise edge rows (`prelude.ts:821`) are also skipped whenever `seedRows.length > 0`.
  2. `src/tools/synthesize.rs:4196-4206` (`python_edge_type_name`) and `:4274-4316` (`ts_edge_type_name`): neither unwraps nullable/optional/union types (`str | None`, `Optional[int]`, `Union[str, int]`, `string | null | undefined`), returning `""` so zero edge cases are injected.
  - Live failure: `bench/repos/mini_py_service/profile.py` (`normalize_display_name(name: str | None)`) extracts `[[None]]` from `if name is None:`, emits no string edges, and runs `None` 32 times -> false `pass` (`PropertyChecked`, 0 findings) despite crashing with `IndexError` on `""` and `"   "`.
- **Invariant & fix:**
  1. **Unwrap nullable/union annotations** at the shared planning/edge-case boundary: resolve `Optional[T]`, `T | None`, `Union[...]`, and TS `T | null | undefined` to all non-nullish primitive/container edge pools (keeping `None`/`null`/`undefined` as an edge too, while continuing to respect closed literal domains and TS unknown-leaf object preservation).
  2. **Never let seeds starve type-driven exploration**: run all seed rows first, then **blend** seed mutations and full type-driven generator rows across `campaign_iterations` in both Python (`synthesize.rs:1072`) and TypeScript (`prelude.ts:838`), and keep bounded pairwise edge generation active even when seeds exist.
  3. **Expected outcome on `profile.py`:** `normalize_display_name` explores `""` / `"   "`, discovers `IndexError`, and emits an `unknown`-input crash observation (`verdict: inconclusive`, exit `3` — NOT false `pass`).
- **Regression tests:** `str | None` (like `profile.py`), `Optional[int]` with `None` guard, TS `string | null | undefined` with nullish guard, and multi-parameter seeded functions proving both seeds and non-seed domain edges execute.

### A2. Non-Boolean Equality Oracle-Phase Separation (Issue #64)
- **Root cause:** `src/tools/synthesize/python/prelude.py` (`_nan_eq:553`, `_consistency_eq:567`, `_cj_checked:47`, `_observe_semantic:279`, `_observe_roundtrip:318`) executes `bool(a == b)` directly inside the property-evaluation phase (`_checking_properties = True` at `synthesize.rs:1092`). When a target returns an array-like object (e.g. NumPy `ndarray`) whose `__eq__` returns a non-boolean object raising `ValueError` in `__bool__`, `_cj_checked` raises inside the loop and attributes the failure as a target crash/property failure.
- **Invariant & fix:**
  1. Separate **target invocation** from **oracle evaluation** errors. Never attribute an oracle comparator failure to a target crash.
  2. In Python prelude equality helpers (`_nan_eq`, `_consistency_eq`, `_cj_checked`):
     - If `eq_result = (a == b)` is already `bool`, return it.
     - For real array-protocol objects (same type/shape with `.shape` and callable `.all()` — matching NumPy-like semantics without blindly calling `.all()` on arbitrary non-array objects), compare shapes first and evaluate `bool(eq_result.all())` (treating NaN elements consistently if applicable or falling back safely).
     - If `bool(eq_result)` raises (unsupported non-boolean equality protocol), raise a dedicated internal `_OracleUnsupportedError` (NOT `_PropertyFailure` and NOT a target exception) handled in the campaign loop as a verifier-side oracle limitation (emit explicit non-target/skipped-oracle evidence or abstain cleanly rather than emitting a target crash finding).
  3. Keep `_invocation_replay_snippet` (`prelude.py:205-228`) in sync so replayed snippets embed the exact same comparison helpers.
- **Regression tests:** custom Python array-like class (no NumPy dependency required) whose `__eq__` returns an object raising `ValueError("truth value is ambiguous")` on `__bool__` — both shape-matched array-protocol objects (clean pass) and non-array objects with non-bool `__eq__` (zero false target crashes).

### A3. Retire Benchmark-Overfitted Name-Triggered Semantic Heuristics
- **Inventory to retire (remove automatic name-only triggers):**
  | Heuristic | Locations in `src/tools/synthesize.rs` | Replacement policy |
  |---|---|---|
  | `NONEMPTY_STRING_NAME_CUES` / `likely_nonempty_string` | `:1505-1518`, `:1683-1700`, `:2500`, `:3862` | Trigger **only** on explicit `court-jester-properties nonempty_string` |
  | `NULLISH_STRING_LEAK_NAME_CUES` / `likely_nullish_string_leak` | `:1521-1535`, `:2035-2037`, `:2513` | Trigger **only** on explicit `court-jester-properties no_nullish_string` |
  | `likely_query_string_semantics` / `QueryStringSerializer` (`"naïve café"` accent fold) | `:1537-1554`, `:1846-1848`, `:1878-1891`, `:2066-2084`, `:3415-3458` | Retire automatic trigger; retain only explicit `query_nested_brackets` directive if declared |
  | `ts_defaults_semantic_check` / `likely_defaults_semantics` | `:1565-1567`, `:1636-1654`, `:3190`, `:3388`, `:3498-3520` | Retire completely |
  | `ts_feature_flag_override_check` / `feature_flag_key_from_function_name` | `:1556-1563`, `:3522-3560` | Retire completely |
  | `ts_semver_compare_semantic_check` & `ts_semver_caret_semantic_check` | `:3562-3631` | Retire completely |
  | Name-triggered `samevaluezero` | `:1588` | Trigger **only** on explicit `court-jester-properties same_value_zero` |
- **Preserve intact:**
  - All explicit `court-jester-properties ...` source directives (`idempotent`, `sorted`, `permutation`, `nonneg`/`nonnegative`, `clamped`, `nonempty_string`, `symmetric`, `antisymmetric`, `bounded`, `no_nullish_string`, `involution`, `monotonic`, `order_invariant`, `palindrome`, plus explicitly declared protocol directives).
  - Universal structural/runtime/algebraic checks: return-type contracts, deterministic consistency, admitted closed-domain runtime exceptions, and comparator antisymmetry when declared (or on explicitly typed `(T, T) -> number/int` comparators).
- **Handoff:** Once updated, post the exact retired heuristic list to `@verify-core` and `@bench-docs`.

### A4. Modularize `src/tools/synthesize.rs` (4,847 LOC)
Split into cohesive submodules under `src/tools/synthesize/` while re-exporting all public items from `src/tools/synthesize.rs`:
- `src/tools/synthesize.rs`: public facade, shared constants/config (`FUZZ_ITERATIONS`, `FuzzPlan`), and top-level dispatch.
- `src/tools/synthesize/properties.rs`: declared property helpers, universal algebraic checks, nullable/union edge unwrapping.
- `src/tools/synthesize/python.rs`: Python campaign synthesis, seeds, evaluators, and factory sequences.
- `src/tools/synthesize/typescript.rs`: TypeScript campaign synthesis, seeds, evaluators, and factory sequences.
- `src/tools/synthesize/ts_types.rs`: TS type alias/interface/class/union resolution and typed generator emission.
- `src/tools/synthesize/native.rs`: Atheris and Jazzer.js native fuzz harness synthesis.

---

## 3. Track B — `@verify-core`: Reporting, Verdict Explainability, CI Selection & Decomposition

**Owned files:** `src/types.rs`, `src/tools/verify.rs`, `src/tools/verify/**`, `src/cli/{ci,mod,args,config}.rs`, `tests/{verify,coverage_reporting,schema,live_candidate_replay,regression_export}_test.rs`, plus new `tests/{ci_selection,reporting_bounds}_test.rs`.

### B1. Human Summary `<unknown>` Bug & Raw Event JSON Leak
- **Live bugs:**
  1. `src/tools/verify/reporting.rs:706-709`: `Top Execute Findings:` reads `failure.get("function")` instead of schema-v3 `failure.pointer("/location/function")` (fallback: `failure.pointer("/repro/function")`, legacy `failure.get("function")`), printing `<unknown>` for every execute finding.
  2. `src/tools/verify/reporting.rs:526-535`: reads `detail.get("finding_counts")` instead of `detail.pointer("/findings_summary/by_severity/crash")` / `property_violation`, causing `crash=0, property=0` even when findings exist.
  3. `src/tools/verify.rs:7234`: assigns raw `exec_result.stderr.clone()` to the `execute` stage `message`, leaking truncated `{"event": "target_entered", "surface_id": ...}` JSON lines into `--summary human`.
- **Fix:** Filter internal harness protocol lines (`{"event":"target_entered",...}` and `__COURT_JESTER_EVENT_JSON__`) at the shared stage-message/human-excerpt boundary (`report_text.rs` / `reporting.rs` / execute stage builder), and surface meaningful error/finding summary text instead.

### B2. Bounded & Deduplicated Reports (Issue #61) & Provenance (Issue #62)
- **Root cause (#61):**
  - `coalesce_equivalent_findings` (`verify.rs:4007-4051`) fingerprints exact `finding.message`. When target code echoes the fuzzed input in an exception message (e.g., `RangeError: Unsupported currency: <arg>`), every distinct input produces a separate finding, each embedding a full `repro.snippet` (which inlines prelude helpers), inflating minimal/repair reports to hundreds of KB–19.7 MB.
  - `minimal_stage_view` (`reporting.rs:261-285`) caps findings at 16 per group, but does not bound per-finding `repro.snippet` or duplicated diagnostic/stdout/stderr blobs in `repair-json` or persisted minimal reports.
- **Fix:**
  1. Normalize dynamic input values in the coalescing key (or coalesce by `(source_file, function, line, invocation_path, severity, confidence, category, oracle.id, oracle.kind, oracle.provenance, input_classification, error_type, message_prefix_or_template, classification)` without merging distinct error classes or oracle IDs), preserving `occurrences` and bounded `sample_inputs`.
  2. Bound captured stdout/stderr and per-finding inline snippets in minimal / `repair-json` views (explicitly recording truncation / omission counts; keep replayable snippets in persisted reports while keeping `repair-json` compact via `repro.command` + representative sample).
  3. **Provenance (#62):** Verify `tool` (`name`, `version`) and `candidate` (`content_sha256`, `source_file`) are emitted consistently on `Full`, `Minimal`, `PersistedReport`, `repair-json`, and `ci` JSON (and optionally bounded git revision/dirty status without leaking absolute paths or credentials). Add schema tests.

### B3. Actionable Inconclusive Reasons (Issue #66)
- **Root cause:** `decisions.rs:final_verdict` (`:63-86`) can return `VerificationVerdict::Inconclusive` via `coverage_has_gap`, zero behavioral evidence (`!authoritative_test_completed && valid_invocations == 0 && evaluated_oracles == 0`), `contract` `valid_invocations == 0`, or a skipped `execute` stage even when `diagnostics` is empty and every displayed stage appears `PASS`.
- **Invariant & fix:** In `decisions.rs:build_report`, **every** predicate that yields `VerificationVerdict::Inconclusive` MUST guarantee at least one typed `FailureDiagnostic` (naming the exact unmet condition and affected surfaces) and populate concrete `recommended_action` / reason text in both `report_human_summary` and `repair_summary`. Add unit tests asserting `report.verdict == Inconclusive => !report.diagnostics.is_empty()` across every inconclusive branch.

### B4. Zero-Work Working-Tree CI False-Pass (Issue #67 in `src/cli/ci.rs`)
- **Root cause:** `src/cli/ci.rs:361-445` runs `git diff --name-only --diff-filter=ACMRTUXB {base}...{head}` and `git diff --unified=0 {base}...{head}` unconditionally, even when `args.candidate_state == CandidateState::WorkingTree`! Dirty tracked edits and untracked eligible files are invisible, leaving `changed_files: 0, checked_files: 0`, and `verdict` initialized at line 509 as `VerificationVerdict::Pass` returns exit `0`.
- **Invariant & fix:**
  1. Branch discovery on `args.candidate_state`:
     - `Committed`: diff `{base_commit}...{head_commit}`.
     - `WorkingTree`: union `git diff --name-only --diff-filter=ACMRTUXB {base_commit}` (committed + staged + unstaged tracked changes relative to `base`) with `git ls-files --others --exclude-standard` (untracked files). Compute unified diff via `git diff --unified=0 {base_commit}` for tracked files; for untracked eligible files (no base diff hunks), verify the entire file without diff-scoping filtering out all functions.
  2. Account separately in `CiRunResult` / JSON / human output for: `discovered_changed_paths`, `changed_files` (eligible Python/TS), `checked_files`, `unsupported_changed_files`, `skipped_files`, and explicit `no_work_reason`.
  3. **No-work policy:** Never silently emit a behavioral `Pass` when candidate edits exist but zero eligible files were checked due to unreadable/skipped/unselected files (`verdict: Inconclusive`, exit `3`); when a repo truly has zero changed paths or only non-code files (e.g., `README.md`), emit explicit `no_work_reason` (`no_changed_files` / `no_eligible_source_files`) and never claim behavioral coverage occurred.
- **Regression tests (`tests/ci_selection_test.rs`):** dirty tracked `.py`/`.ts` edit with `--base HEAD`, untracked new `.py`/`.ts` file, docs-only change, and committed-vs-working-tree divergence.

### B5. Shared Types & Verify-Side Cross-Track Hooks
1. **`src/types.rs`:** Add `HarnessRuntime::Pytest` and `TestAdapter::Pytest` (coordinated with `@sandbox-core` for Issue #63).
2. **`src/tools/verify.rs` runner delegation:** Replace `Language::Python => TestRunner::Auto` (`:4853`) and `(HarnessRuntime::Python, None)` (`:4502`) and the JS/TS import check (`:210-235`, `:4507-4513`, `:4840-4854`) with calls to `@sandbox-core`'s single authoritative runner-selection helper (Contract C2 below). Align `verify.rs:4595` and `ci.rs:230,305` for `.mjs`/`.cjs`/`.mts`/`.cts`/`.js` extensions (Issue #53).
3. **`src/tools/verify.rs:1594-1602` (`generated_target_source` — Issue #65):** Attach a valid `importlib.machinery.ModuleSpec(__court_jester_bootstrap_name, loader=None, origin=__file__)` to `__court_jester_bootstrap_module`, and merge only target symbols into `globals()` without overwriting `__name__`, `__spec__`, `__loader__`, or `__package__`.
4. **Sync `tests/verify_test.rs` with Track A heuristic retirement** (see Contract C1 below).

### B6. Modularize `src/tools/verify.rs` (8,091 LOC; 2,017-line `verify_impl`)
Extract cohesive submodules under `src/tools/verify/` while preserving all `pub` re-exports in `src/tools/verify.rs`:
- `verify/pipeline.rs`: slim `verify_impl` orchestrating stage modules.
- `verify/execute_stage.rs`: generated campaign execution, finding parsing/coalescing, coverage finalization, portability probe.
- `verify/authoritative.rs`: authoritative test preparation, runner invocation, coverage credit, and stage construction.
- `verify/test_quality_stage.rs`: mutation campaign execution and coupling stage.
- `verify/differential.rs`: differential case generation, probes, snapshots, embedded sources, and finding emission.
- `verify/native_fuzz.rs` & `verify/plateau.rs`: native Atheris/Jazzer stage and LLM plateau escape stage.
- `verify/seeds.rs`: auto-seeding, observed call extraction, and JSON fixture rows.
- `verify/instrumentation.rs` & `verify/project_adapters.rs`: target-entry AST instrumentation, React/Nuxt context adapters, suppressions.

---

## 4. Track C — `@sandbox-core`: Runner Fidelity, Source Modes, Replay Bootstrap & Decomposition

**Owned files:** `src/lib.rs`, `src/tools/mod.rs`, `src/tools/sandbox.rs`, `src/tools/sandbox/**`, `src/tools/contracts.rs`, `src/tools/contracts/**`, `src/tools/readiness.rs`, `src/cli/doctor.rs`, `tests/{sandbox,sandbox_ownership,docker_lifecycle,doctor,readiness,owned_absolute_import,shared_contract,authoritative_instance,execution_context}_test.rs`, plus new `tests/runner_fidelity_test.rs`.

### C1. Python Explicit `repo-native` / Pytest Fidelity (Issue #63)
- **Root cause:** Python authoritative tests always run as `python3 <test_file>` (`plain_python`), and `verify.rs:4853` ignores `TestRunner::RepoNative`. Running `python3 test_foo.py` on a pytest suite defines `def test_*` functions without executing them, exits `0`, and credits a passing `test` stage with 0/N covered surfaces!
- **Invariant & fix:**
  1. Export a single shared runner classifier from `sandbox` (e.g., `sandbox::resolve_authoritative_runner(language, requested_runner, test_code, context) -> ResolvedTestRunner` — see Contract C2).
  2. For `Language::Python`:
     - Explicit `TestRunner::RepoNative` MUST execute via `HarnessRuntime::Pytest` (`<selected-python> -m pytest`) with `TestAdapter::Pytest` (never downgrade to plain `python3`). If `pytest` is unavailable in the selected interpreter, emit a blocking `Environment`/`LauncherFailure` diagnostic (`Inconclusive`).
     - Under `TestRunner::Auto`, inspect the test file: if it imports `pytest` or defines `def test_*` / `class Test*` without an executable `__main__` block or top-level `assert`, route to `HarnessRuntime::Pytest` (failing closed as `Inconclusive` if pytest is missing rather than silently exiting `0` via `python3`); plain top-level assertion scripts continue using `HarnessRuntime::Python`.
     - Parse pytest exit/output (`exit_code == 5` = 0 tests collected, collection/import errors `exit_code == 2..4`, vs test assertion failures `exit_code == 1`): zero collected tests is NEVER a passing authoritative test stage (`Inconclusive`, blocking); collection/import errors are `Environment`/`ModuleLoad`, not `AssertionFailure`.

### C2. JS/TS Runner Routing (#59), Zero-Test Classification (#57), TAP Diagnostics (#68) & `repo-native` Hooks (#54)
- **#59 (`node:test` vs Vitest):**
  - In the shared runner classifier, inspect exact test-file imports across ESM `import` (single- and multi-line), CommonJS `require(...)`, and dynamic `import(...)` for `node:test`, `bun:test`, `vitest`, and `@jest/globals`.
  - **Precedence invariant:** Explicit test-file framework imports ALWAYS override repository-level `package.json` / `vitest.config.*` detection. A `node:test` file in a repo with Vitest installed MUST select `TestRunner::Node` (`HarnessRuntime::NodeTest` / `TestAdapter::NodeTap`) and never fall through to Vitest.
- **#57 (Zero-test config/module-load failures misclassified as assertions):**
  - In `sandbox.rs` `structured_test_failure` (`:3393-3574`) and `harness_diagnostics` (`:3768-3905`):
    - Treat Vitest/Jest zero-test failures (`numTotalTests == 0`, empty `assertionResults` with suite-level error, or nonzero exit with missing config/tsconfig/module-resolution error before JSON output) as `FailureDomain::Environment` + `FailureKind::ModuleLoad` (`Blocking` -> `Inconclusive`), preserving the real config/module error message (e.g., missing `.nuxt/tsconfig.json`, `Cannot find module`, `No test suite found`).
    - Only emit `FailureKind::AssertionFailure` (`TargetCode`, `Gating`) when positive evidence shows at least one test executed and failed an assertion.
- **#68 (TAP failure diagnostics):**
  - In `sandbox.rs:3770-3795` (`TestAdapter::NodeTap`), parse structured TAP failure blocks (`not ok N - <test name>`, indented YAMLish `message:`, `error:`, `failureType:`, `code:`, plus stderr excerpt) and distinguish file/module-load failure (zero passing assertions + syntax/import/loader error) from assertion failure. Surface the real test name, phase, child command/runtime, and message in the diagnostic instead of bare `"authoritative TAP test failed"`.
- **#54 (Explicit `repo-native` instrumentation hook):**
  - In `sandbox.rs:27-49` (`build_instrumentation_overlay`) and `execute_owned_harness`: Python `repo-native` (`pytest`) uses the owned-workspace target overlay (already supported via `sandbox.rs:4810-4829` — extend that check to `HarnessRuntime::Python | HarnessRuntime::Pytest`). For TypeScript explicit `repo-native`, either apply the owned-workspace instrumentation/preload hook when the detected repo test runner is a supported Node/Bun/Vitest entrypoint, OR fail closed upfront with a clear capability diagnostic explaining why instrumentation cannot attach (never run silently with 0/N surfaces).

### C3. `.mjs` / `.cjs` Source-Mode Handling (Issue #53)
- **Exact root cause:** `src/lib.rs:242-251` (`source_mode_for_path`) only explicitly matches `Some("tsx" | "jsx")` and `Some("ts")`, letting `.mjs`, `.cjs`, `.js`, `.mts`, and `.cts` fall through to `nearest_jsx_setting(...)` -> `SourceMode::Tsx` whenever a repo's `tsconfig.json` has `compilerOptions.jsx`. Then `sandbox.rs:5021` (`harness_extension_compatible`) rejects `.mjs` under `SourceMode::Tsx` with `"existing artifact extension is incompatible with source mode"`.
- **Fix:** In `src/lib.rs:242-251`, explicitly map `Some("ts" | "mts" | "cts" | "js" | "mjs" | "cjs") => SourceMode::TypeScript`, and consult `nearest_jsx_setting` only when there is no explicit extension (inline/extensionless paths). Verify `.mjs` and `.cjs` targets and tests run cleanly through Node ESM/CJS in `sandbox.rs` (including owned-resolution mapping).

### C4. Python Replay `__spec__` Preservation (Issue #65)
- **Exact root cause:** `sandbox.rs:3183-3205` (`execute_standalone`) materializes generated replay code at the target's exact package path (e.g. `bandit/features.py`) and `sandbox.rs:5157-5165` invokes `python3 -m bandit.features` via `runpy`. When the package `__init__.py` or bootstrap populates `sys.modules["bandit.features"]` with `__spec__ = None` (or `generated_target_source` clobbers `__spec__`), `runpy` aborts with `ValueError: bandit.features.__spec__ is None`.
- **Fix:** In `sandbox.rs`, when launching generated Python harnesses/replays inside a Python package (`HarnessArtifact::Generated` + `module_run_for_python_source`), materialize the runner under a non-colliding sibling module name (or ensure `runpy`/importlib sees a valid `ModuleSpec` rather than colliding with an already-imported target module whose `__spec__` is missing) while keeping `__package__` and relative imports intact. Paired with `@verify-core`'s `generated_target_source` fix (Contract C2).

### C5. Modularize `src/tools/sandbox.rs` (7,740 LOC)
Extract cohesive submodules under `src/tools/sandbox/` (alongside existing `docker_lifecycle.rs`, `events.rs`, `ownership.rs`, `process.rs`), keeping all `pub` exports on `court_jester::tools::sandbox`:
- `sandbox/network_guard.rs`: `create_network_guard` (989 LOC), `apply_network_guard`, Vitest coordinator scripts.
- `sandbox/node_resolver.rs`: `create_node_package_resolver*` (609 LOC), Node dependency path helpers.
- `sandbox/ts_imports.rs`: TS type-only import stripping, relative import/re-export resolution, barrel redirects.
- `sandbox/test_runners.rs`: shared Python/Node/Bun/Vitest/Jest/TAP runner classifier, `structured_test_failure`, TAP/pytest parsers, `harness_diagnostics`.
- `sandbox/docker.rs`: `run_harness_in_docker`, Docker path/dependency/loader helpers, daemon/image readiness checks.
- `sandbox/instrumentation.rs`: `build_instrumentation_overlay`, `harness_extension_compatible`, Python module-run helpers.

---

## 5. Track D — `@bench-docs`: Benchmark Refresh, Smoke Alignment & Docs

**Owned files:** `bench/**`, `justfile`, `scripts/{smoke_cli,check_repair_loop,check_onboarding}.py`, `README.md`, `CHANGELOG.md`, `docs/{code-map,benchmark-methodology,proof-points,report-schema,README}.md`.

### D1. Retire `core-current` from Headline Claims (Preserve History)
- In `bench/task_sets/core-current.json`: retain all 39 tasks and historical April 20 artifacts/writeups untouched for reproducibility, but re-label `"suite_kind": "legacy_heuristic_era"` with an explicit note explaining that these 2–66 LOC fixtures overlapped retired name-triggered heuristics.
- Remove April 20 `core-current` (`230/234` vs `208/234`) as the headline default capability claim in `README.md`, `bench/README.md`, and `docs/benchmark-methodology.md`; present it only in an archival/historical section with honest scope caveats alongside the Oct 19 held-out library campaign findings (`docs/research/heldout-library-campaign-2026-10-19.md`).

### D2. Refresh `fuzz_effectiveness` to `v5`
- Archive current `bench/fuzz_effectiveness_cases.json` (`v4`) to `bench/fuzz_effectiveness_cases_v4.json` (keeping `v2` and `v3` untouched).
- Make `fuzz-effectiveness-v5` the default in `bench/fuzz_effectiveness_cases.json` (extending `bench/fuzz_effectiveness.py` cleanly if needed for `--contract-file` / `--base-file` / extra args), with zero name-heuristic triggers across six explicit categories:
  1. **Nullable/union + guard seed non-starvation:** Python `str | None` crashing on `""`/`"   "` (expecting `inconclusive` + `IndexError` observation on open domain, plus a closed-domain nullable variant if desired) and TS `string | null | undefined`.
  2. **Closed-domain admitted runtime bugs vs clean controls** (Python + TypeScript: `fail` / `valid` vs `pass` / 0 findings).
  3. **Non-boolean equality / array-like oracle-phase separation** (Issue #64: Python array-like return value passes cleanly with 0 target crash findings).
  4. **Reviewed-contract differential & property catches vs clean controls** (Python via `--contract-file` + `--engine deterministic`).
  5. **Clean abstention controls** (open-domain expected exceptions, unsupported collaborators -> `inconclusive` / `unknown`, proving zero false gating).
  6. **Declared `court-jester-properties` violations vs clean controls** (Python + TS using explicit source directives, no name guessing).

### D3. Heuristic-Free Realistic Utility/Library Benchmark Lane
- Create `bench/task_sets/realistic-repair-v1.json` + tasks under `bench/tasks/`, non-trivial 30–150+ LOC Python & TypeScript library/utility fixtures under `bench/repos/`, and public/hidden evaluators with **zero name-heuristic triggers**, covering:
  1. Runtime & boundary defects (parsers, interval/window calculators, state machines, URL/path normalizers).
  2. Closed-domain / reviewed-contract / differential compatibility regressions.
  3. Clean known-good controls (precision floor: zero false gating).
  4. Authoritative test + advisory mutation sensitivity pairs.
- Add reproducible `justfile` recipes (`bench-fuzz-effectiveness`, `bench-realistic-dry-run`, `contract-smoke`, `test-quality-corpus`) and unit tests in `bench/test_*.py`. Validate with `python3 -m bench.run_matrix --dry-run`.

### D4. Sample Alignment & Documentation Sync
- **Align `just verify-sample` and `scripts/smoke_cli.py`:**
  - Once Track A fixes seed starvation, `mini_py_service/profile.py` will no longer falsely pass — it will surface the real `IndexError` observation (`verdict: inconclusive`, exit `3`, open domain `str | None`).
  - `mini_py_literal_domain_service/status.py` (`Literal["draft", "published"]`) produces a gating `verdict: fail` (exit `1`).
  - Align `just verify-sample` and `scripts/smoke_cli.py` so both are consistent and intentional (e.g., use the closed-domain gating fixture for `smoke_cli.py --verify-sample` expecting `fail` AND either point `just verify-sample` at the same fixture or explicitly check/document `profile.py`'s `IndexError` discovery).
- **Update docs after Tracks A/B/C post final module maps:** `docs/code-map.md` (new `synthesize/`, `verify/`, `sandbox/` submodules), `docs/benchmark-methodology.md`, `docs/proof-points.md`, `docs/report-schema.md` (provenance, dedup/bounds, CI working-tree accounting, pytest runner), `docs/README.md`, `README.md`, and `CHANGELOG.md`.

---

## 6. Cross-Track Interface Contracts

### Contract 1: `@synth` -> `@verify-core` & `@bench-docs` (Heuristic Retirement Impact)
When `@synth` retires the automatic name heuristics in A3, the following existing tests in `tests/verify_test.rs` (owned by `@verify-core`) will fail unless updated to either use explicit `court-jester-properties ...` directives, closed-domain/contract checks, or assert that name-only heuristics no longer fire automatically:
- `tests/verify_test.rs:2500-2645`: Feature flag override semantic tests (`Feature flag semantics (flags null / flag null / explicit false)`).
- `tests/verify_test.rs:2700-3000`: Semver compare & caret semantic tests (`compareVersions`, `matchesCaret`).
- `tests/verify_test.rs:3075-3170`: Defaults semantic tests (`Defaults semantics`).
- `tests/verify_test.rs:3215-3410`: Automatic query string serializer semantic tests (`canonical_query`, `canonicalQuery` — keep explicit `query_nested_brackets` tests).
- `tests/verify_test.rs:3955-3980`: `SameValueZero` test (verify whether it uses context/directive vs name trigger).
- `tests/verify_test.rs:7812` and any `NONEMPTY_STRING_NAME_CUES` tests (`billing`, `tagline`, `timezone`, `initials`, `handle`, `secondary_label`): verify they rely on explicit `court-jester-properties nonempty_string` or real runtime/closed-domain crashes rather than name heuristics.
- **Coordinate on `verify.rs:3472-3629` (`infer_context_properties`):** `@verify-core` should keep README/comment keyword inference clearly non-gating/advisory or remove overlapping benchmark-specific context scrapers in lockstep with `@synth`, posting the final decision to `@bench-docs`.

### Contract 2: `@verify-core` <-> `@sandbox-core` (Types, Runners, `.mjs`, Replay `__spec__`)
1. **Types (`src/types.rs`, owned by `@verify-core`):** Add `HarnessRuntime::Pytest` and `TestAdapter::Pytest` early and post `@sandbox-core` once landed so `@sandbox-core` can compile its pytest launcher/parser immediately.
2. **Single runner-selection rule (Issues #59 & #63):**
   - `@sandbox-core` exports a pure helper from `sandbox` (e.g., `pub fn resolve_authoritative_runner(language: Language, requested: TestRunner, test_code: &str, context: &ExecutionContext) -> (TestRunner, HarnessRuntime, Option<TestAdapter>)`).
   - `@verify-core` calls this helper from `verify/authoritative.rs` instead of maintaining duplicate import/runner matching in `verify.rs:210-235`, `:4495-4516`, and `:4840-4854`.
3. **`.mjs`/`.cjs` source mode (Issue #53):**
   - `@sandbox-core` fixes `src/lib.rs:242-251` (`Some("ts" | "mts" | "cts" | "js" | "mjs" | "cjs") => SourceMode::TypeScript`).
   - `@verify-core` keeps `verify.rs:4595` (`source_mode_for_path`) and `src/cli/ci.rs:230,305` (`ci_language_for_path`, `ci_source_mode`) consistent with `.mjs`/`.cjs`/`.mts`/`.cts`/`.js`.
4. **Python replay `__spec__` (Issue #65):**
   - `@verify-core` fixes `generated_target_source` (`verify.rs:1594-1602`) to populate a real `importlib.machinery.ModuleSpec` and avoid clobbering `__main__`'s `__spec__`/`__name__`/`__loader__`.
   - `@sandbox-core` fixes `sandbox.rs` generated package-module materialization/launch so `python3 -m` replay never collides with an uninitialized/spec-less `sys.modules` entry.

### Contract 3: Rust Tracks -> `@bench-docs` -> `@verifier`
- `@synth`, `@verify-core`, and `@sandbox-core` post their final submodule layouts and any user-visible behavior changes (notably retired heuristics and `profile.py`'s `inconclusive` + `IndexError` outcome) so `@bench-docs` updates `docs/code-map.md`, `README.md`, `docs/benchmark-methodology.md`, `justfile`, and `fuzz-effectiveness-v5`.
- **Single-threaded Rust gate:** Workers run `cargo check --tests` and targeted unit/integration tests only; `@verifier` runs the full sequential gate (`cargo fmt --check`, `cargo clippy --locked --all-targets -- -D warnings`, `cargo test --locked -- --test-threads=1`, release build, live CLI repros, smoke scripts, `fuzz-effectiveness-v5`, `test_quality_corpus`, and `bench.run_matrix --dry-run`).

---

## 7. Verification Acceptance Criteria (for `@verifier`)

1. **No regressions on Oct 19–20 Ten-Bets work:** `contracts.rs`, `sandbox/ownership.rs`, `readiness.rs`, `smoke_contracts.py`, and all existing ownership/contract/Vitest tests stay green.
2. **Live CLI repros on freshly built release binary:**
   - `verify` on `bench/repos/mini_py_service/profile.py`: discovers `IndexError` on `""`/`"   "` (no longer falsely passing 32/32 on `None`).
   - `verify --summary human`: zero `<unknown>` function names in `Top Execute Findings`, accurate crash/property counts, and zero raw `{"event":"target_entered",...}` JSON leaks.
   - `verify` on Python array-like non-boolean `__eq__` fixture: passes cleanly with 0 false target crashes (#64).
   - `verify --test-runner repo-native` on Python pytest fixture: executes pytest (or fails closed `inconclusive` if missing), never silently passes 0 tests via `plain_python` (#63).
   - `verify` on `node:test` file inside a Vitest repo: runs Node test runner, not Vitest (#59); zero-test Vitest config/load failure classifies as `inconclusive` (`Environment`/`ModuleLoad`), not `AssertionFailure` (#57); TAP failure includes real test name and diagnostic text (#68).
   - `verify` on `.mjs` inside a JSX-configured project: accepted without `"incompatible with source mode"` (#53).
   - `replay` on Python package-module finding: does not fail with `__spec__ is None` (#65).
   - `ci --base HEAD` on a dirty working tree (tracked edit + untracked `.py`/`.ts`): detects and verifies changed files instead of passing with `checked_files: 0` (#67).
3. **Full automated gates:** `cargo fmt --check`, `cargo clippy --locked --all-targets -- -D warnings`, `cargo test --locked -- --test-threads=1`, `smoke_cli.py --verify-sample`, `check_repair_loop.py`, `check_onboarding.py` (Python + TS), `smoke_contracts.py`, `bench.fuzz_effectiveness` (v5), `bench.test_quality_corpus`, Python unit tests (`bench.test_*`, `tests/*_test.py`), and `python3 -m bench.run_matrix --dry-run`.
