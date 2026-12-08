# Court Jester

> **Public alpha / experimental**: Court Jester is under active development. CLI flags, output fields, and behavior may still change. Treat it as an early adversarial verifier and reviewed-contract runner for Python and TypeScript utility code, not a drop-in replacement for a real test suite.

**Court Jester is a CLI for making AI-generated Python and TypeScript code fail fast with concrete, replayable counterexamples before an agent declares victory.**

AI coding agents confidently ship code that looks right on happy paths but breaks on boundary inputs, closed-domain edge cases, or compatibility regressions. Court Jester runs immediately after an edit, probes changed callables or reviewed contracts inside an owned workspace, and returns typed `pass`, `fail`, or `inconclusive` evidence so the agent (or CI) knows whether to repair, fix the environment, or add a contract/test.

Today, Court Jester works best on Python and TypeScript library and utility code with clear signatures, closed domains, explicit `court-jester-properties` directives, reviewed contracts, or authoritative tests — not as a universal silver bullet for arbitrary app monoliths.

```text
agent edits code -> court-jester verify
                     fail: repair from repro, then reverify
             inconclusive: resolve missing evidence or environment
                     pass: continue repository tests and review
```

It is just a CLI. No MCP transport, editor plugin, or custom agent integration layer is required.

Release and CI wiring docs:

- [docs/code-map.md](docs/code-map.md)
- [CHANGELOG.md](CHANGELOG.md)
- [docs/releasing.md](docs/releasing.md)
- [docs/report-schema.md](docs/report-schema.md)
- [docs/ci-adoption.md](docs/ci-adoption.md)
- [docs/proof-points.md](docs/proof-points.md)

## Why Use It

- Finds runtime and semantic failures, not just style issues
- Produces concrete repros instead of vague "something seems wrong" feedback
- Fits into any agent loop or CI job because it shells out like any other CLI
- Uses the target project's Ruff and Biome config instead of detached temp-dir defaults
- Returns typed JSON (`verdict`: `pass`, `fail`, or `inconclusive`) plus evidence `strength` so automation can distinguish a clean result from a coverage or environment gap

## Where It Helps Most

- Library and utility code more than full application code
- Shared helpers, parsers, serializers, normalizers, validators, and cross-file semantic logic
- Python and TypeScript agent loops where you want to verify a changed file immediately after an edit
- Spec-like behavior where small semantic mistakes matter a lot
- Hidden semantic bugs that slip past obvious happy-path checks
- Nullish, fallback, defaulting, canonicalization, and cross-file behavior that looks plausible but is still wrong
- Exported object/class methods, factory-returned callables, and supported container patterns such as Zustand-style `create(... => ({ ... }))` stores
- Repair loops where the model benefits from a concrete failing repro instead of generic feedback
- Projects that already have local tool context such as `.venv`, `node_modules`, Ruff, Biome, or authoritative test files

## Where It Is Not The Right Tool Yet

- Large app codebases where most value lives in integration glue, UI state, routing, auth flows, or framework wiring
- Product surfaces where end-to-end app behavior matters more than local file semantics
- Broad arbitrary-repo claims: this is an alpha verifier with explicit abstention boundaries, not a general correctness guarantee on any repo
- Languages beyond Python and TypeScript
- Full CI replacement: Court Jester is a hostile verifier for agent loops, not a substitute for a real test suite
- Large framework or monolith construction tasks as a universal default workflow
- Security or secrecy-critical judging: hidden-eval benchmarking is a harness feature, not a hardened external judge

## Install

Fastest path:

```bash
curl -fsSL https://raw.githubusercontent.com/slee1996/court-jester-mcp/main/install.sh | sh
```

That installs `court-jester` into `~/.local/bin`.

The install script:

- downloads the latest release binary for your platform
- does not require a Rust toolchain
- does not require agent transport setup
- prints a Biome follow-up when no sibling or `PATH` Biome is available for TypeScript lint

If `~/.local/bin` is not on `PATH`, add:

```bash
export PATH="$HOME/.local/bin:$PATH"
```

<details>
<summary>Build from source instead</summary>

```bash
cargo install --git https://github.com/slee1996/court-jester-mcp.git
```

The repo is currently pinned to Rust `1.86.0` via [`rust-toolchain.toml`](rust-toolchain.toml).
</details>

## Install Optional Tooling

Court Jester itself is one binary, but some stages rely on tools from the project you are checking:

- Python lint: [Ruff](https://docs.astral.sh/ruff/installation/)
- TypeScript lint: [Biome](https://biomejs.dev/guides/getting-started/)
- TypeScript execute/verify: [Node.js](https://nodejs.org/) (Node 24+ recommended)
- Bun is only needed when the target repo is Bun-native and Court Jester falls back to the repo runtime for compatibility

Tool resolution order:

1. Project-local binaries such as `.venv/bin/ruff`, `venv/bin/ruff`, and `node_modules/.bin/biome`
2. Optional sibling binaries next to `court-jester`
3. `PATH`

## Use It With An Agent

The simplest integration is to run `verify` after every edit to a changed file.

Agent command:

```bash
court-jester verify --file <changed-file> --language <python|typescript>
```

Prompt snippet:

```text
After every code change, run `court-jester verify --file <changed-file> --language <python|typescript>`.
Repair when `verdict: fail`; inspect the report and add a contract or authoritative test when `verdict: inconclusive`.
After `verdict: pass`, continue the repository's normal tests and review. A pass is scoped evidence, not proof that the change is correct or ready to ship.
Treat persisted findings and their replay commands as the repair contract.
```

If the repo has a local virtualenv, `node_modules`, or lint config, pass `--project-dir` so lint and execution resolve in the right project context:

```bash
court-jester verify \
  --file apps/api/profile.py \
  --language python \
  --project-dir .
```

## Use It Directly

Save repeatable project defaults with `--repo-config .court-jester.json`. Explicit CLI options override configured values. See [repository configuration](docs/repository-config.md) for the versioned schema, path rules, and current scope.

Python:

```bash
court-jester verify \
  --file src/profile.py \
  --language python \
  --project-dir .
```

### Reviewed Python contracts

For class-based APIs or semantics that should not be guessed, generate a
reviewable contract and explicitly approve its domains and oracle:

```bash
court-jester contract init --file src/library.py --language python \
  --project-dir . --contract-file reviewed.json
# Review the extracted examples/constructor context and set approved=true.
court-jester verify --file src/library.py --language python \
  --project-dir . --contract-file reviewed.json \
  --engine deterministic --max-calls 256 --seed 1
```

`init` does not import candidate code and intentionally exits inconclusive until
review. The deterministic, Hypothesis and Atheris engines share input admission
and explicit oracles; missing engines are inconclusive, never silent fallbacks.
Exported singleton methods and explicit constructor recipes need no forwarding
functions. Reference comparisons additionally require `--base-file` and
`--base-project-dir`. See [the contract schema, lifecycle, replay and limits](docs/signature-contract-bets.md#reviewed-callable-contracts-2026-10-19).

Hypothesis and Atheris are optional search backends, not stronger oracles.
Select them explicitly and size the wall/call budgets for the library; a clean
search that times out is inconclusive, not a pass. The
[held-out comparison](docs/research/heldout-library-campaign-2026-10-19.md)
found no repair advantage over its public-test control.

Check a required engine before a campaign:

```bash
court-jester doctor --language python --project-dir . \
  --require-capability hypothesis --require-capability atheris
```

The default `verify` path remains available without a reviewed contract.

### Direct TypeScript verification

TypeScript with an authoritative test file and the stable advisory behavior-sensitivity check:

```bash
court-jester verify \
  --file src/semver.ts \
  --language typescript \
  --project-dir . \
  --test-file tests/semver.test.ts \
  --test-quality 8
```

Direct `verify` requires exactly one `--test-file` when `--test-quality [N]` is enabled. Omitting `N` uses 8 mutants; explicit budgets must be from 1 through 32. `--tests-only` is optional: without it, the normal verification pipeline runs before the advisory `test_quality` stage.

TypeScript `--test-file` uses `--test-runner auto` by default. Exact test-file imports (`node:test`, `bun:test`, `vitest`, `@jest/globals`) take precedence over repository-level runner configs; Python `--test-runner repo-native` and pytest-shaped `auto` test files execute via `pytest` (never silently downgrading to plain `python3` with zero executed tests). Zero-test collection/config/module-load failures classify as `inconclusive` environment blockers rather than assertion failures. Use `--test-runner node|bun|repo-native` to override.

The bounded campaign uses conservative comparison-boundary, equality, condition-negation, and boolean mutants. A mutant is judged only after the authoritative test enters its exact mutated public surface:

- `killed`: the entered mutant made the authoritative test fail;
- `survived`: the entered mutant left the authoritative test passing, producing a concrete missing-observation witness;
- `invalid`: the mutation could not be applied or validated;
- `blocked`: runner, instrumentation, sandbox, timeout, memory, or other infrastructure prevented judgment;
- `no_coverage`: the authoritative test did not enter the exact mutated surface.

Only `killed` and `survived` are judged outcomes. `invalid`, `blocked`, and `no_coverage` are explicit unjudged evidence, never failed kills. Target-aware private access/import/spy and source-introspection findings are reported separately because mutation sensitivity cannot prove implementation independence; each finding names its normalized authoritative `test_source_file`.

The feature is advisory: it never changes `verdict`, `strength`, process exit status, or CI gates. It emits no score, percentage, grade, or threshold.


Source directives:

- `court-jester-ignore complexity` on the same line or immediately above a callable suppresses only that complexity finding while keeping it visible in the report.
- `court-jester-properties ...` on the same line or immediately above a callable adds explicit execute-stage properties without renaming the function.

Example:

```ts
// court-jester-properties sorted permutation
export function reorder(values: string[]): string[] {
  return [...values].reverse();
}
```

Supported declarative properties today:

- `idempotent`
- `sorted`
- `permutation`
- `nonnegative`
- `clamped`
- `nonempty_string`
- `symmetric`
- `antisymmetric`
- `bounded`
- `no_nullish_string`
- `involution`
- `same_value_zero`
- `query_nested_brackets`

Precedence and explicitness:

- Domain-specific function-name heuristics (`nonempty_string`, `no_nullish_string`, query-string/accent-fold, defaults, feature-flag, semver compare/caret, and name-triggered `samevaluezero`) are retired from automatic synthesis; opt in explicitly via `court-jester-properties ...` directives or reviewed contracts.
- Universal structural/runtime checks (return-type checks, consistency with array-protocol oracle separation, admitted closed-domain runtime exceptions, and typed comparator antisymmetry) still run automatically.
- `antisymmetric` maps to the comparator-style contract checks.

Write JSON reports to disk:

```bash
court-jester verify \
  --file src/profile.py \
  --language python \
  --output-dir .court-jester/reports
```

Other commands:

```text
court-jester ci       [OPTIONS]
court-jester analyze  [OPTIONS]
court-jester lint     [OPTIONS]
court-jester execute  [OPTIONS]
court-jester --help
```

Changed-files CI wrapper with explicit, repeatable language entrypoints:

```bash
court-jester ci \
  --base origin/main \
  --head HEAD \
  --project-dir . \
  --test-file tests/test_all.py \
  --test-file tests/all.test.ts \
  --test-quality 8 \
  --report github \
  --report-level minimal
```

In `ci`, `--test-file` is repeatable with at most one Python entrypoint and at most one TypeScript/TSX entrypoint. Authoritative tests run without requiring `--test-quality`; mutation testing is opt-in. Court Jester selects the matching entrypoint for each changed target by language; it does not infer source-to-test mappings. The `--test-quality N` cap is global for the entire CI command, not per file. Candidate allocation is deterministic across changed files and their required public surfaces, never exceeds `N`, and may explicitly underfill when candidates or matching tests are unavailable. `--tests-only` remains unsupported in CI. Per-file and aggregate output reports planned, killed, survived, unjudged, and coupling counts without a score.

## What `verify` Does

`verify` runs a staged pipeline and returns one JSON report.

| Stage | What it does | Fails the run? |
|-------|--------------|----------------|
| `parse` | Tree-sitter AST extraction | Yes |
| `complexity` | Optional complexity gate | Only if you set a threshold |
| `lint` | Ruff or Biome in the target project context | No, advisory only |
| `coverage` | Reports exactly which functions were fuzzed, skipped, or blocked | No |
| `portability` | Preserves strict-Node portability issues separately from behavior | No |
| `execute` | Synthesized fuzz/property checks in a sandbox | Yes |
| `test` | Optional caller-supplied test file | Yes |
| `test_quality` | Optional bounded mutation sensitivity and target-aware coupling evidence | No, advisory only |

The important stage is `execute`: Court Jester synthesizes a language-specific harness from the AST, runs it in a sandbox, and reports the concrete repro when something breaks.

- Python generates direct calls and adversarial inputs from the function surface. TypeScript additionally resolves supported aliases, interfaces, classes, and imported types to generate structured inputs.
- Both runtimes report admitted-input exceptions and observed property violations, including return-type, consistency, idempotency, boundedness, symmetry, comparator, and inferred roundtrip checks. Confidence and gate policy still apply; inferred expectations are not silently authoritative.
- An exception class or engine-like message does not prove a bug. Without input/contract evidence, exceptions remain low-confidence, unknown-input observations and may make verification inconclusive. Generated factory sequences currently have no lifecycle admission contract, so their exception observations are replayable but not exportable as regression expectations.
- TypeScript factory sequences await setup and each returned action in order, including promise-returning functions without an `async` declaration. Replay preserves the receiver, action history, and failure phase; successful replay checks require the recorded sequence to finish.

## Common Flags

Core flags:

- `--file <PATH>`: source file to inspect
- `--language python|typescript`
- `--project-dir <PATH>`: root for `.venv`, `node_modules`, and config discovery
- `--config-path <PATH>`: explicit Ruff or Biome config path
- `--virtual-file-path <PATH>`: preserve lint path semantics for temp/generated code

Useful `verify` flags:

- `--test-file <PATH>`: add exactly one authoritative test stage
- `--test-runner auto|node|bun|repo-native`: choose how TypeScript authoritative tests execute
- `--tests-only`: skip fuzz execute and run only the authoritative test stage
- `--test-quality [N]`: run a stable advisory behavior-sensitivity campaign (default 8; range 1..32); requires `--test-file`
- `--output-dir <PATH>`: persist JSON reports
- `--report-level full|minimal`: choose full debug output or CI-sized reports
- `--suppressions-file <PATH>`: JSON suppression rules for known findings
- CI `--candidate-state working-tree|committed` (default `working-tree`): `working-tree` unions tracked committed/staged/unstaged diffs with untracked eligible Python/TypeScript/JS files (`.py`, `.ts`, `.tsx`, `.mts`, `.cts`, `.js`, `.mjs`, `.cjs`), reports explicit selection accounting, and returns `inconclusive` (exit `3`) when zero eligible files are checked instead of falsely passing. `committed` selects source/tests/config from `--head` and retains its workspace when `--output-dir` is set. See [repository configuration](docs/repository-config.md).
- `--no-auto-seed`: disable automatic seed extraction from nearby tests and simple literal call sites
- `--native-fuzz-engine off|auto|atheris|jazzer` with `--native-fuzz-runs <N>`: opt into an installed coverage-guided engine after the deterministic campaign. `auto` selects Atheris for Python or Jazzer.js for TypeScript and reports unavailable engines explicitly instead of silently falling back.
- `--llm-plateau-command <PATH>`: opt into an external JSON seed proposer only after the retained deterministic corpus stops growing; accepted seeds still run through the normal sandbox, finding, minimization, and replay pipeline.
- `--diff-file <PATH>`: only inspect changed functions from a unified diff
- `--complexity-metric cyclomatic|cognitive`: choose which complexity metric drives threshold failures
- `--complexity-threshold <N>`: fail when a function exceeds the threshold
- `--execute-gate all|crash|none`: choose which execute severities fail the run
- `--base-file <PATH>` with `--base-project-dir <PATH>`: compare the candidate against a complete read-only baseline tree; both options are required together.
- `--summary json|human|repair-json`: select machine, human, or repair-loop output.

Native-engine exceptions are admitted only when versioned snapshots bind successfully to the verification plan's closed parameter domains. Otherwise they remain unknown-input/low-confidence observations and make the native stage inconclusive. New native records preserve supported runtime arguments before mutation and replay against current source, distinguishing the original exception from a different failure or successful completion. Legacy records and unsupported thrown values still abstain. Regression export requires valid input and conclusive replay evidence.

Version-3 native findings receive bounded, runtime-type-preserving minimization. Every trial runs in a fresh managed process and must reproduce the recorded exception; admitted inputs must remain admitted, and unknown inputs are not promoted. All native findings share at most five seconds (within the remaining native-stage allowance) and 32 managed operations, including candidate generation. `attempts` counts replay executions, including original-input revalidation. `preserved` means a smaller reproducing case was found and the bounded local search finished, not that it is globally minimal. `budget_exhausted` or `failed` retains any proven smaller case alongside the original. Raw fuzzer bytes remain attached only to the original input. Suppressed findings and legacy records without a binding contract are skipped with a stage-level reason.

Runtime and evidence controls:

- `--coverage-gate changed-exports|none` (default `changed-exports`) requires changed exported/invocable surfaces to be behaviorally checked; `none` disables per-surface enforcement but does not turn zero evidence into a pass.
- `--inferred-oracle-gate advisory|fail` (default `advisory`) keeps low-confidence name/context findings non-gating unless explicitly promoted.
- `--runtime-profile local-trusted|isolated` (default `local-trusted`) selects host execution or Docker isolation. Isolated mode accepts `--python-docker-image` (`python:3.12-slim`) and `--typescript-docker-image` (`node:24-bookworm-slim`).
- `court-jester doctor --language python|typescript|all` checks the selected runtime; use its schema-v3 report as a prerequisite for benchmark evidence.
- For local project readiness, run `court-jester doctor --language python --project-dir . --file src/example.py`. It uses the shared project/runtime resolver and linter precedence, runs a small generated runtime probe, and reports the selected executable and version. `--file` is optional with `--project-dir`; a file requires one explicit language. `--timeout-seconds` bounds each runtime/linter probe. This does not import the target, validate its dependencies, or run its tests; a readiness pass is not target verification. Isolated doctor still checks image readiness only and rejects project/file options.
- Add `--probe-entrypoint` to explicitly run one configured/selected test entrypoint and check that the target module loads. This executes trusted project code; success is readiness evidence, not a coverage guarantee. `just onboarding-check` exercises the fresh Python-project setup flow. See [entrypoint readiness](docs/repository-config.md#opt-in-entrypoint-readiness).
- `court-jester replay --report <PATH> --finding <ID>` reruns a persisted structured repro and returns a typed replay outcome.
- For differential findings, replay defaults to both historical snapshots. Add `--candidate-project-dir <ROOT>` to compare the current candidate and its imports with the saved baseline after a repair. Only `check_passed: true` establishes successful agreement for that recorded input; see the [replay contract](docs/report-schema.md).
- `just bench-fuzz-effectiveness` runs **`fuzz-effectiveness-v5`** (30 non-heuristic-cheating cases: nullable/union seed non-starvation, closed-domain admitted bugs vs controls, non-boolean array-like oracle separation, reviewed-contract differential & round-trip catches vs controls, clean abstention controls, and declared `court-jester-properties` directives). The command exits nonzero on any expected-finding, contract-failure, stage, verdict, or specificity mismatch.
- `just bench-refreshed` runs all four local refreshed verification lanes together (`fuzz-effectiveness-v5`, `scripts/smoke_contracts.py`, `realistic-repair-v1` dry-run, and `bench.test_quality_corpus`).

### Keep a finding as a regression test

After reviewing a persisted finding, export a CLI-backed test into a **new directory inside the project** (its parent must already exist):

```bash
court-jester replay --report <report.json> --finding <finding-id> \
  --dependency-project-dir . \
  --export-regression tests/first-character-regression
```

This command replays the finding before writing. Inferred expectations require explicit `--accept-inferred`; acceptance is recorded without changing the finding's confidence. Export rejects unknown/invalid inputs, suppressed findings, historical-only differential replay, and older or unsupported repros without positive-check evidence. Reverify older findings with the current binary first.

For a differential finding, also pass `--candidate-project-dir . --accept-inferred`. The candidate and dependency roots must refer to the same project. The resulting test compares current code/imports with the embedded baseline for the recorded input. Accepting that baseline expectation does not assert that the baseline is generally correct. The bundle includes `BASELINE.md` explaining this contract; review the saved baseline code before running it.

Differential export requires fresh closed-domain input evidence from both versions, not just a saved `valid` label. Differences found by exploring open domains remain visible but are not exportable through `--accept-inferred`. Reverify and re-export older findings that lack argument evidence.

Run `python3 tests/first-character-regression/test_regression.py` for Python, or `node --test tests/first-character-regression/regression.test.mjs` for TypeScript. These standard-library test wrappers **require Court Jester** on PATH; `COURT_JESTER_BINARY` can select its executable. They are not standalone translations of the check. Keep the bundle at the same relative location when moving the checkout.

The test checks the current source using the saved runtime profile, limits, and harness arguments. It passes only when the recorded check positively completes—not merely when the original exception disappears. A different exception, incomplete action sequence, missing source/runtime, or inconclusive replay fails. A successful export exits `0`, even if its recorded check currently fails; ordinary replay exit codes are unchanged. Never run untrusted report snippets in `local-trusted` mode.

Property regressions also require the specific recorded oracle to run successfully. Returning a different shape that skips a property check is not a repair. Older property bundles without per-oracle evidence fail closed with a current CLI; regenerate the finding from the failing revision and export a fresh bundle.

Sandbox flags for `execute`:

- `--timeout-seconds <F>`
- `--memory-mb <N>`

Use `court-jester --help` for the full CLI help text.

## Exit Codes And Output

- `0`: the command produced a passing verdict (or a replay reproduced its expectation)
- `1`: verification failed (or replay did not reproduce)
- `2`: CLI usage, argument, or setup error before a report
- `3`: verification was inconclusive (coverage, runtime, timeout, or other missing evidence)

Verify and persisted reports carry `schema_version: 3` at the top level alongside consistent `tool` and `candidate` provenance. Minimal and `repair-json` views coalesce equivalent findings and bound repetitive output explicitly (`occurrences`, `findings_omitted`, `truncated`), and every `inconclusive` verdict guarantees at least one typed blocking diagnostic. Reports expose typed `verdict` and `strength`; stages use `status` values such as `passed`, `failed`, `inconclusive`, `advisory`, and `skipped`. The stability contract for keys and findings lives in [docs/report-schema.md](docs/report-schema.md).

The intended repair view is `court-jester verify ... --summary repair-json`: it returns `recommended_action` (`repair`, `inspect_environment`, `add_contract_or_test`, or `none`) without changing the exit code.
Benchmark evidence is a separate contract: when matrix, run, result, summary, or evidence-manifest files are generated or supplied, they use `artifact_schema_version: 1` and require verifier schema `3`. Missing or mixed versions are abstentions (or hard errors in strict evidence mode), not successful runs. This format contract does not imply that a test-quality-specific matrix, oracle, result set, or evidence bundle is committed or gates the advisory feature. The general benchmark harness supports `--verify-runtime-profile local-trusted|isolated`, `--doctor-report`, `--gate-policy none|private-beta-default|strict-heldout`, `--evidence-bundle`, and opt-in `--shadow-records`; shadow records never change run success.

The repository's working install and source URLs intentionally retain the historical `court-jester-mcp` GitHub path until a confirmed remote rename; do not substitute an unverified URL.

That makes it easy to use in:

- agent loops
- pre-merge checks
- local shell workflows
- benchmark harnesses

## Evidence

Court Jester's evaluation is split into explicit, non-conflated lanes so deterministic verifier behavior, reviewed-contract fidelity, advisory mutation sensitivity, and live agent-repair trials are never mixed into one inflated headline number:

- **Deterministic verifier & contract effectiveness (`fuzz-effectiveness-v5`, `just bench-fuzz-effectiveness`):** 30 non-heuristic-cheating cases (9 mutations, 11 clean controls, 10 abstention/open-domain observations) covering nullable/union seed non-starvation, closed-domain bugs vs controls, non-boolean array-like oracle-phase separation, reviewed-contract differential & round-trip catches vs controls, unsupported-collaborator abstention, and explicit `court-jester-properties` directives. Archived manifests remain intact at `bench/fuzz_effectiveness_cases_v{2,3,4}.json`.
- **Reviewed-contract & replay lifecycle (`just contract-smoke`, `just repair-check`, `just onboarding-check`):** End-to-end deterministic contract init/approval/differential/constructor/replay verification on `baseconv`, deterministic verify -> replay -> regression-export verification across Python and TypeScript, and fresh-project onboarding checks.
- **Heuristic-free realistic utility benchmark (`realistic-repair-v1`, `just bench-realistic-dry-run`):** 8 non-trivial Python and TypeScript utility modules (65–105 LOC each, zero retired name-heuristic cues) spanning runtime/boundary defects, closed-domain/contract/differential regressions, known-good precision controls, and authoritative test + mutation sensitivity.
- **Advisory test-quality classification (`just test-quality-corpus`):** 10 Python/TypeScript runtime cases plus 12 fault-injected validation cases checking `killed`, `survived`, `invalid`, `blocked`, `no_coverage`, and coupling evidence without synthetic scores.
- **Whole-library repair counterevidence ([2026-10-19 campaign](docs/research/heldout-library-campaign-2026-10-19.md)):** On three complete Python distributions (`inflection`, `roman`, `shortuuid`), Court Jester + reviewed contracts finished `2/3` compatible vs `3/3` for public-test repair (`Hypothesis` `3/3` with `4/6` inconclusive timeouts; `No verifier` `2/3`; `Atheris` `2/3`). This measured **no repair advantage over the public-test control** and governs our conservative positioning of optional search backends.
- **Archived heuristic-era micro-fixture results (`core-current`, `suite_kind: legacy_heuristic_era`):** The earlier April 2026 causal-control numbers (`230/234` vs `208/234` one-repair, `156/156` vs `137/156` two-repair, `270/270` false-positive controls) were measured on 39 tiny 2–66 LOC (median 8 LOC) fixtures whose semantics overlapped now-retired name-triggered heuristics. Those manifests and artifacts remain preserved in [`docs/benchmark-2026-04-20.md`](docs/benchmark-2026-04-20.md) for reproducibility, but are retired from headline capability claims.

More detail:

- [docs/benchmark-methodology.md](docs/benchmark-methodology.md)
- [docs/research/heldout-library-campaign-2026-10-19.md](docs/research/heldout-library-campaign-2026-10-19.md)
- [docs/research/ten-bets-implementation-2026-10-19.md](docs/research/ten-bets-implementation-2026-10-19.md)
- [docs/improvement-plan-2026-12.md](docs/improvement-plan-2026-12.md)
- [docs/benchmark-2026-04-20.md](docs/benchmark-2026-04-20.md) *(archived heuristic-era `core-current`)*
- [docs/court-jester-overview.md](docs/court-jester-overview.md)

## Development

Contributor commands are intentionally kept in [`justfile`](justfile):

```bash
just build
just test
just smoke
just smoke-sample
just verify-sample
just contract-smoke
just bench-test
just bench-refreshed
just fmt
just bench-dry-run
```

`just verify-sample` and `just smoke-sample` both target the bundled closed-domain sample fixture (`bench/repos/mini_py_literal_domain_service/status.py`, expected `verdict: fail`).

More repo and benchmark detail:

- [AGENTS.md](AGENTS.md)
- [docs/README.md](docs/README.md)
- [bench/README.md](bench/README.md)
