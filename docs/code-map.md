# Implementation map

Court Jester has two independent entrypoints: the Rust CLI verifies source code, and the Python benchmark harness measures verification fidelity and agent repair outcomes. Refactors preserve the public command, report, and import contracts at these boundaries.

## CLI

`src/main.rs` starts Tokio and calls `cli::run`. The private `src/cli/` modules are binary implementation details, not additions to the public Rust library.

| Module | Owns |
| --- | --- |
| `mod.rs` | Help, command dispatch, output selection, and process exit codes |
| `args.rs` | Parsed configuration, flag validation, and source/base input validation (including `.mjs`/`.cjs`/`.mts`/`.cts`/`.js`) |
| `config.rs` | Versioned repository defaults, bounded discovery, config-relative paths, and CLI precedence |
| `environment.rs` | Scoped CLI overrides for verification timeouts and optional fuzz engines |
| `ci.rs` | Candidate-state-aware changed-file selection (`committed` vs `working-tree` including tracked diffs + untracked files), selection accounting, baseline materialization, global mutation allocation, and CI output |
| `doctor.rs` | Runtime and isolated-profile readiness checks plus optional capability probes |

Shared source/workspace resolution (including explicit `ts|mts|cts|js|mjs|cjs` -> `SourceMode::TypeScript` mapping) remains in `src/lib.rs`; all commands use the same execution-context contract. The report, provenance, runner (`HarnessRuntime::Pytest`, `TestAdapter::Pytest`), and plan types remain in `src/types.rs`.

## Verification

`src/tools/verify.rs` is the thin public facade (`VerifyOptions`, timeouts, context resolution, and explicit `pub use` re-exports). All stage orchestration and evidence operations live in focused submodules under `src/tools/verify/`:

| Module under `src/tools/verify/` | Owns |
| --- | --- |
| `pipeline.rs` | Top-level `verify_impl` stage orchestration, complexity/lint stages, and report finalization |
| `execute_stage.rs` | Generated fuzz execution, portability stage, finding parsing, argument-normalized finding coalescing, `findings_summary`, and bounded `repair_summary` |
| `authoritative.rs` | Authoritative test preparation, delegation to `sandbox::resolve_authoritative_runner`, entrypoint readiness probe, and coverage reconciliation |
| `differential.rs` | Differential probing and comparison plus Python/TS replay bootstrap (`generated_target_source` with valid `ModuleSpec` and preserved `__main__` metadata) |
| `seeds.rs` | Auto-seed extraction, observed calls, fixture rows, context properties, and `build_seeded_verification_plan` |
| `project_adapters.rs` | Framework context adapters (React/Nuxt), coverage finalization, and suppression validation |
| `instrumentation.rs` | AST `target_entered` instrumentation and runtime reachability proof |
| `native_fuzz.rs` | Optional Atheris and Jazzer.js native fuzz stage and protocol parsing |
| `native_minimization.rs` | Bounded, runtime-type-preserving fresh-process native finding minimization |
| `plateau.rs` | External LLM plateau seed proposal and escape stage |
| `test_quality_stage.rs` | Advisory bounded mutation campaign execution and candidate allocation |
| `decisions.rs` | Diagnostic precedence, evidence strength, coverage accounting, verdict construction, and guaranteed actionable diagnostics for every `inconclusive` verdict |
| `reporting.rs` | Full/minimal bounded JSON views, human summaries (with schema-v3 function/count lookup and protocol-line filtering), advisory test-quality counts, and persisted report writing |
| `report_text.rs` | Secret redaction, internal harness protocol-line stripping, and bounded diagnostic text |
| `corpus.rs` | Saved fuzz inputs, bounded merging, and conversion into planned arguments |
| `provenance.rs` | Tool and candidate provenance (`ToolProvenance`, `CandidateProvenance`) plus SHA-256 source and embedded-tree hashes shared by verification, CI, and replay |
| `replay.rs` | Loading reports, validating embedded evidence, and executing persisted repros |
| `regression.rs` | Opt-in regression export, acceptance checks, portable source binding, and no-overwrite bundle creation |
| `contract.rs` | Adapting reviewed contract observations to verify stages, exact callable coverage, and typed failure diagnostics |

`verify/regression/python.py` and `verify/regression/node.mjs` are compile-time test-wrapper assets. Exported tests invoke Court Jester and require positive replay-check completion; they are not independent reimplementations of the recorded oracle. Keep protocol, CLI exit codes, and wrapper assertions in sync.

Public functions and types remain available through `court_jester::tools::verify`, using explicit re-exports. Callers should not depend on the internal file layout. Replay uses the same differential invocation helpers as initial verification; changing those helpers requires testing both paths.

Parsing and callable discovery remain in `analyze.rs`; input-domain planning (with `typing.Optional`/`Union`/`Literal` parity) is in `domain.rs`; mutation planning and coupling analysis are in `test_quality.rs`; diff parsing and lint adapters retain their existing modules.

`contracts.rs` owns reviewed Python contract proposal, schema/admission checks, owned candidate/reference setup, and CLI result handling. `contracts/runner.py` supplies one binding/domain/oracle implementation for deterministic search, Hypothesis shrinking, Atheris byte instrumentation, and explicit replay. `contracts/schema.json` is the reviewable artifact schema. Engine imports and target imports are separate capabilities; no backend may substitute engine startup for a completed target observation.

`readiness.rs` probes the selected managed interpreter/runtime and optional engines with real startup work. `cli/doctor.rs` presents advisory capabilities or gates explicitly required ones; neither module grants target coverage.

## Execution sandbox

`src/tools/sandbox.rs` is the public facade (`execute*`, `execute_harness`, `execute_owned_harness`, and explicit `pub` re-exports). Submodules under `src/tools/sandbox/` own distinct execution boundaries:

| Module under `src/tools/sandbox/` | Owns |
| --- | --- |
| `test_runners.rs` | Single shared `resolve_authoritative_runner`, exact JS/TS test-file framework import detection (`node:test`, `bun:test`, `vitest`, `@jest/globals`), Python pytest detection, structural TAP/Vitest/Jest/Bun/Pytest failure-phase parsers, and `harness_diagnostics*` |
| `instrumentation.rs` | `build_instrumentation_overlay*`, source-mode/extension validation, and non-colliding sibling Python package-module replay entrypoints (`_court_jester_generated_entry.py`) |
| `ts_imports.rs` | TS type-only import stripping, relative import/re-export resolution (`.ts`/`.mts`/`.cts`/`.js`/`.mjs`/`.cjs`), and isolated barrel redirects |
| `node_resolver.rs` | Node ESM package resolver loader, `tsconfig.json` path-alias resolution, and project `tsx` loader discovery |
| `network_guard.rs` | Python/Node/Bun network and process guards, instrumentation preload, and Vitest/TypeScript coordinators |
| `docker.rs` | `run_harness_in_docker`, Docker path/dependency/loader helpers, and daemon/image readiness probes |
| `docker_lifecycle.rs` | Owned container workers, cancellation signaling, retained workspace leases, bounded teardown, and cleanup draining for CLI interruption |
| `ownership.rs` | Disposable source/dependency snapshots, canonical internal aliases, safe overlay writes, source-to-owned path identity, and leases retained through teardown |
| `owned_resolution.cjs` | Shared logical-source mapping for Node ESM/CommonJS and Bun, including private dependency importer roles |
| `events.rs` | Versioned generated-harness event protocol, lifecycle ordering, and bounds |
| `process.rs` | Subprocess launch, process-group memory monitoring, timeout handling, output collection, and termination diagnostics |
| `tests.rs` | Unit tests for sandbox routing, instrumentation, and failure-phase classification |

Public sandbox APIs and event constants remain re-exported through `court_jester::tools::sandbox`.

## Synthesis and generated code

`src/tools/synthesize.rs` is the public facade (`synthesize_calls`, `synthesize_plan*`, `bind_argument_slots`, `synthesize_native_fuzz`, `NativeFuzzPlan`, plan seed lowering, and shared helpers). Submodules under `src/tools/synthesize/` own language and property synthesis:

| Module under `src/tools/synthesize/` | Owns |
| --- | --- |
| `properties.rs` | Declared `court-jester-properties` helpers, universal structural/algebraic contracts (`StringTransform`, `MappingSerializer`, `Comparator`), and Python/TS nullable & union unwrapping for edge-case pools |
| `python.rs` | Python campaign synthesis (blended seed + splice + type-driven generation, `_OracleUnsupportedError` handling, explicit declared property checks, factory campaigns, involution roundtrips) |
| `typescript.rs` | TypeScript campaign synthesis (`_fuzzOne` seed+splice+type blending, active pairwise edges, explicit declared directive checks, factory campaigns, involution roundtrips) |
| `ts_types.rs` | TS type alias/interface/class/union/intersection resolution and typed generator emission (with exact `null` vs `undefined` branches) |
| `native.rs` | Atheris and Jazzer.js native fuzz harness synthesis |
| `python/prelude.py` & `typescript/prelude.ts` | Compile-time `include_str!` generated-program fragments: union/nullish edge pools, seed splicing, array-protocol equality + `_OracleUnsupportedError` oracle-phase separation, and replay helpers |

Name-triggered domain heuristics (`NONEMPTY_STRING_NAME_CUES`, `NULLISH_STRING_LEAK_NAME_CUES`, automatic query-string/accent-fold, defaults, feature-flag, semver compare/caret, and name-triggered `samevaluezero`) have been retired from automatic synthesis; callers opt in explicitly via `court-jester-properties ...` directives or reviewed contracts.

## Benchmark

`bench/run_matrix.py` schedules experiments. `bench/runner.py` owns agent calls, workspace setup, retries, evaluation, and artifact production. Supporting modules are:

- `bench/reporting.py`: schema validation and interpretation of verifier evidence.
- `bench/feedback.py`: repair messages, failure summaries, and repro-assertion formatting.
- `bench/results.py`: shared command and workspace-setup result records.
- `bench/fuzz_effectiveness.py` + `bench/fuzz_effectiveness_cases.json` (`fuzz-effectiveness-v5`, with `v2`/`v3`/`v4` archived): deterministic mutation recall, clean-control specificity, oracle-phase separation, reviewed-contract differential/round-trip, and abstention fidelity.
- `bench/task_sets/realistic-repair-v1.json` (`suite_kind: heuristic_free_library_repair`): 8 non-trivial Python/TypeScript utility tasks (65–105 LOC modules, zero retired name-heuristic cues).
- `bench/task_sets/core-current.json` (`suite_kind: legacy_heuristic_era`): archived April 2026 micro-fixture set retained for historical reproducibility only.
- `bench/test_quality_corpus.py`: runtime + fault-injected classification corpus for advisory test quality.
- `bench/heldout_library_campaign.py` + `bench/heldout_library_artifacts/`: frozen whole-library reviewed-contract repair comparison and retained provenance.

Existing imports from `bench.runner` continue to work through explicit imports. The extracted modules do not import the runner, avoiding a circular dependency. `bench/summarize_runs.py` aggregates completed experiments; it is distinct from `bench/reporting.py`, which interprets individual verifier reports.

## Verification workflow

Use the canonical commands in `justfile`:

- Rust gate: `just fmt`, `just clippy`, `just test`, `just build`
- CLI & contract checks: `just smoke-sample`, `just repair-check`, `just onboarding-check`, `just contract-smoke`
- Refreshed benchmark lanes: `just bench-test`, `just bench-refreshed`, `just bench-dry-run`

Use a fresh `--output-dir` for benchmark validation when the default results directory contains historical artifacts with older schemas. Process lifecycle changes also require timeout/memory or concurrent workload checks. Report or provenance changes require persisted-repro tests, including replay after the source workspace has been removed. Baseline failures must remain visible and be reproduced against the original source before claiming compatibility.
