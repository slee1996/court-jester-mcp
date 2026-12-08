# Ten bets: implementation and measured decisions

Continuation of the [2026-10-19 evaluation](repository-evaluation-2026-10-19.md) and [original ten hypotheses](court-jester-ten-bets-2026-10-19.md). Integration verification continued on 2026-10-20. All ten bets were pursued; implementing a backend is not evidence that it improves repairs.

## Decision

**Keep the agent-facing orchestration and typed evidence boundary; make reviewed contracts the common semantic spine. Keep Hypothesis and Atheris opt-in. Do not promote native fuzzing or expand inferred semantic packs on these results.** The strongest public-test repair control matched Hypothesis-assisted repair. Native search added no uniquely detected branch-lane failure. This experiment does not establish that replacing the entire product with a thin orchestrator would preserve safety, project loading, coverage attribution, and repair utility at lower total cost.

## Bet-by-bet disposition

| Bet | Implemented or exercised | Decision from evidence |
|---|---|---|
| 1. Workspace ownership | `sandbox/ownership.rs` creates disposable source/dependency graphs, preserves canonical internal aliases, redirects workspace package sources, rejects unowned source links, and retains leases through process/container teardown. One import mapper covers Node ESM/CommonJS and Bun, including absolute original-source imports. | Keep as a correctness boundary. Pass/fail/timeout/interruption/concurrent-cancellation regressions, real Docker cancellation, two-worktree execution, and real Vitest preserve original source. This is not a hostile-code filesystem sandbox. |
| 2. Exported instances | Analysis discovers module-assigned local-class instances with literal/prior-constant construction recipes; generation, semantic checks, native findings and replay preserve bound receivers. Unsupported dynamic setup is explicit. | Keep bounded discovery, not guessed constructors. The unwrapped baseconv library now receives exact differential checks on fourteen exported encode/decode surfaces. |
| 3. Shared contract | Version-one reviewed callable/domain/oracle artifact; one Python admission, binding, observation and replay implementation for deterministic, Hypothesis and Atheris search. | Keep semantic authority independent of engine. Invalid inputs, unsupported values and setup failures abstain; admission alone cannot earn completed-invocation or oracle credit. |
| 4. Reviewable setup | `contract init` extracts AST/docstring examples and constructor context without importing the library, writes a new unapproved artifact, and refuses to run it until reviewed. Normal `verify --contract-file` retains parse/lint/test/reporting stages. | Keep explicit approval. Extracted examples are not inferred universal truth; users still choose domains/oracles and remove unsupported proposals. |
| 5. Actionable abstention | Human, minimal/persisted and repair JSON retain exact callable statuses and lead with zero/partial checking plus a concrete constructor/contract/import action. | Keep. Successful imports, skipped methods and engine startup no longer resemble checked callable behavior. Existing inconclusive exit semantics remain. |
| 6. Hypothesis | Real structured strategies, `find` shrinking, reproducible seeds and lossless replay under the shared call budget. | Optional. It found the held-out faults and completed the strongest assisted repairs, but some clean controls and repair-feedback calls exhausted the fixed wall allowance. No superiority over public tests was demonstrated. |
| 7. Contract-aware native search | Real Atheris target bytecode instrumentation, stable counters across module reloads, domain-preserving decoding and bounded reduction. Branch/loop lanes compare the same oracle across engines and seeds. | Optional, not a new default. No incremental detected branch-lane failure; one native miss. TypeScript reviewed contracts/Jazzer contract expansion were not added without supporting value evidence. |
| 8. Differential reconstruction | Exported receiver-aware generated differential checks and replay; reviewed explicit constructors, custom signs/Unicode alphabets and large integer domains; separately owned, hash-pinned reference. | Keep as the clearest reconstruction workflow when an upstream implementation exists. Exact compatibility is stronger than a guessed round trip, but only for the exercised domain. |
| 9. Installed readiness | Managed interpreter/runtime identity, versions, architecture, real Hypothesis/Atheris/Jazzer callback probes, optional linter capabilities and explicitly required capability gates. | Keep precise capability labels. Synthetic startup does not certify target imports or coverage. Missing tools remain visible; no local Ruff success is claimed. |
| 10. Held-out repair value | Frozen complete source distributions for inflection, roman and shortuuid; six arms, two real provider calls per cell, common wall/call allocations, withheld final compatibility scoring, cost and pilot accounting. SSH Mac mini runs the native/property work and repair campaign. | No expansion mandate. Public tests matched the best assisted arm; deterministic/native assistance did not beat the no-verifier control. Preserve inconclusive feedback and unsuccessful controls, not only discovered defects. |

See the [held-out campaign](heldout-library-campaign-2026-10-19.md) for the final comparison, budgets, actual tokens/time, clean-control abstention, branch observations, private scoring boundaries and excluded pilots. It is a small source-informed seeded-fault experiment, not a blind external validation or proof of general agent utility. Public libraries are not demonstrably held out from model training.

## Architectural corrections found while exercising the product

The experiments exposed boundary defects rather than just library mutants:

- An identical mutating candidate/reference pair falsely failed because both received the same array. The recorded witness had also been mutated outside its declared empty-array domain. The shared observer now snapshots admitted arguments once and independently restores candidate, reference and predicate inputs; round-trip expectations and replay retain the original values. The original one-call reproduction now passes one oracle with no failure.
- Private dependency objects were incorrectly treated as source importers, bypassing nearer broken package resolution. Explicit dependency roles now preserve native nearest-package errors instead of falling through to a farther package.
- Absolute original-source imports bypassed owned instrumentation. Node ESM/CommonJS and Bun now share logical-source mapping; canonical owned aliases preserve one module identity. Bun's namespace/path representation is handled at the resolver boundary, not by rewriting target source.
- Nested `src/` targets could be rebased twice; generated-runner artifact roots now define the candidate workspace once.
- Fresh-case import isolation must include owned helpers and namespace packages, including helpers named like cached standard-library modules. Engine bootstrap stays separate from project execution.
- Native zero decoding in a huge signed interval initially started at the distant lower bound. Domain-preserving decoding now starts near zero or the appropriate finite one-sided bound. Native setup/counter registration and controlled termination preserve actual findings and no-finding results.
- Python authoritative tests no longer need a second deep snapshot or an uninstrumented-original-file escape. Owned source overlays are applied at the shared execution boundary, and exact singleton receiver entry is attributed separately.

These corrections have consumer-visible regression coverage. Obsolete fake runner/argv echo and original-path implementation tests were removed rather than re-pinned. A real Vitest run replaces the missing runtime evidence.

## Reproduce the reviewed-contract workflow

Use the actual installed interpreter, not a different global Python:

```sh
cargo +1.86.0 build --release --locked
./target/release/court-jester doctor --file library.py --language python \
  --project-dir . --require-capability hypothesis --require-capability atheris
./target/release/court-jester contract init --file library.py --language python \
  --project-dir . --contract-file reviewed.json
# Review extracted setup/examples; choose domains and an explicit oracle;
# set approved=true only after that review.
./target/release/court-jester verify --file library.py --language python \
  --project-dir . --contract-file reviewed.json --engine deterministic --max-calls 256 \
  --base-file upstream/library.py --base-project-dir upstream
```

The full [contract documentation](../signature-contract-bets.md#reviewed-callable-contracts-2026-10-19) describes domains, constructors, exact observations, budgets and replay. `init` intentionally exits inconclusive while its artifact is unapproved. Native/property packages must be installed in the selected project interpreter. In the smoke runner, `--project-env` explicitly supplies that environment without modifying the caller's library.

## Verification and durable evidence

The [verification record](../../bench/ten_bets_evaluation/verification.json) and [actual runtime reports](../../bench/ten_bets_evaluation/runtime_smoke.json) pin the relevant source files and separately identify the macOS/Linux binaries. The Mac mini campaign used macOS ARM64 binary SHA-256 `12a0127f6f9b0bdb9b97ca865a5d37c80dfc6afdbc208f45ace8113ffc252d64`; Linux ARM64 binary SHA-256 is `42e3df411993e37b7aceea1cdd56d67b706533872e5467d0f5e9fbd8913532d0`.

Exercised checks:

- Rust 1.86.0 formatting check, Clippy with warnings denied, and complete suite: **761 passed, 8 ordinarily ignored**.
- Separate real Node/Bun/Docker absolute-import and shared-module-identity matrix: **3 passed**. The two ordinarily ignored installed-runtime cases were explicitly included.
- Real isolated readiness/import/mutant checks: **2 passed**; real container cancellation/removal: **1 passed**.
- Real Atheris exported-instance finding and bound-method replay on the SSH Mac mini: **1 passed**.
- Python benchmark unit suite: **105 passed**. Matrix dry-run expanded **6,426 cells** without running agents; dry-run `success=False` is not a measured repair failure.
- Existing CLI/TSX/harness-argument smoke and deterministic repair/replay/regression-export workflow passed. The bundled bug fixture intentionally reports `fail`; that is not a clean-control pass.
- Actual reviewed-contract CLI smoke: **9 commands on macOS**, **9 on Linux**, and **19 across deterministic/Hypothesis/Atheris on the Mac mini**. Includes unapproved-init refusal, clean/fault/replay/repaired cases, fourteen attributed singleton surfaces, a Unicode constructor, a shrunk Hypothesis boundary witness, and invalid-replay abstention. Original reference hashes remain unchanged.
- [Real Vitest evidence](../../bench/ten_bets_evaluation/real_vitest_smoke.json): Vitest 3.2.4, TypeScript 5.8.3 and Node 23.3.0 run the public API and user-worker process/network denial assertions. Verification passes with authoritative-test strength and one checked surface; **all 931 original fixture/dependency files remain unchanged**. The record includes fixture source, exact CLI argv, package-lock hash and before/after tree hashes.

Preserve `~/.bun/bin` and the chosen Python on `PATH`; prepend rustup Cargo rather than replacing the rest of the environment. `just` is optional. Mac mini engines were Python 3.9.6 ARM64, Hypothesis 6.141.1 and real Atheris 2.3.0; startup includes native warnings rather than hiding them. Linux smoke uses the actual Rust release binary in `python:3.12-slim`, not a mocked wrapper.

## Boundaries, not assurances

Reviewed execution currently supports Python only. Isolated differential contracts explicitly abstain because a second safely owned reference mount is not implemented; ordinary isolated verification and ownership checks are exercised. Constructor discovery deliberately excludes dynamic/splat/decorated setup it cannot reproduce safely. Fresh module state is not a reset of arbitrary filesystem, subprocess or external service state.

`local-trusted` is not a hostile-code security boundary. Declared source/dependency snapshots protect Court Jester-managed writes and normal project resolution; interpreter binaries and installed runtime libraries remain explicit execution capabilities. Arbitrary malicious absolute filesystem writes are not made safe by copying a project. No missing engine, skipped callable, timed-out search, or unsuccessful cleanup may count as a successful check.

The held-out comparison did not include a separate equivalent thin-orchestrator repair arm. Public-test repair is a useful control, not proof that it can replace every orchestration guarantee. The supported conclusion is narrower: a reviewed oracle and reliable ownership/coverage boundary mattered more here than adding another search backend.
