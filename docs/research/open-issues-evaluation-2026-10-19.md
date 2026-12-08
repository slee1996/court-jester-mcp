# Open-issue evaluation: Court Jester

**Review date:** 2026-10-19 (requested review label). **API snapshot timestamp:** 2026-10-20T04:06:39Z. **Repository:** [slee1996/court-jester-mcp](https://github.com/slee1996/court-jester-mcp). **Scope:** all **24 currently open issues**, their full bodies, and all **12 comments** attached to those issues at retrieval. No open pull requests were returned by the issue endpoint. The snapshot timestamp is preserved separately from the requested dated filename; this is not a historical reconstruction of an earlier GitHub state.

## Method and evidence limits

Fetched the live GitHub API with authenticated `gh` pagination, not GitHub search or a default-sized issue listing:

```sh
gh api --paginate 'repos/slee1996/court-jester-mcp/issues?state=open&per_page=100' --slurp
# For each issue with comments:
gh api --paginate 'repos/slee1996/court-jester-mcp/issues/NUMBER/comments?per_page=100' --slurp
```

The open-issue query returned one page, containing 24 issues and no PR objects. Comments were fetched for #13, #14, #48, #49, #52, #54, #57, and #61. The complete response, comments, query, counts, and retrieval timestamp are retained in [open-issues-snapshot-2026-10-19.json](open-issues-snapshot-2026-10-19.json). Pagination was enabled even though this snapshot fit on one page.

This is an evidence-backed issue and documentation review, **not independent reproduction of the reported defects or a current-source correctness audit**. Observations below are attributed to the issue authors; native-control results and archive hashes are reported evidence, not checks executed for this review. Most reports concern published macOS ARM64 binaries v0.2.13–v0.2.17. An issue remaining open does not prove the current source still has its defect; conversely, a release note or old “resolved” comment does not invalidate a later published-artifact recurrence. Private fixtures and referenced local evidence archives were not fetched. No source files were edited, builds/tests were not run, and potentially destructive shared-worktree reproductions were deliberately not executed. Only this new report and its new JSON snapshot were created.

## Executive judgment

**Use Court Jester as a supplementary counterexample-discovery and repair-feedback tool, not an exclusive acceptance oracle. Refine the existing boundaries before broadening its mandatory-gate role.** The issue set supports neither abandoning every part of the tool nor trusting its current published verdicts without independent controls.

The most important distinction is between **finding an exception** and **proving an admitted target defect**. Several issues show the verifier itself, its input generation, its invocation context, or its test adapter creating the reported failure. Conversely, #63 and #67 show apparently successful stages/commands with no relevant test or changed-file work. #69 raises a more urgent concern: successful verification can reportedly mutate another worktree through shared dependencies.

A good empirical evaluation must therefore measure more than found-crash count: admitted-input precision, independent replay/check completion, executed-test and target-surface credit, abstention rate, report volume, and workspace integrity all matter. Large reported corpora in #14, #59, #61, and #62 overlap and are not independent population estimates; do not sum them or infer a general false-positive rate from issue counts.

## Priority clusters

Priorities here are review recommendations, not existing GitHub labels (all 24 issues had no labels at retrieval).

| Priority | Scope | Issues | Rationale |
| --- | --- | --- | --- |
| **P0: protect user data/worktrees** | Write ownership and mutation restoration | #69 | A passing verifier must not corrupt a different checkout. Safety precondition for further experiments. |
| **P1: make success/failure meaningful** | False success, false target attribution, fatal verifier abort | #13, #48, #49, #50, #51, #57, #59, #60, #63, #64, #67, #68 | These can falsely accept unexamined work, trigger harmful repairs to correct code, or prevent structured evidence entirely. |
| **P2: restore usable evidence and integration** | Runtime/dependency capability, protocol completion, replay, provenance, bounded reporting | #14, #52, #53, #54, #55, #61, #62, #65, #66 | Block or obscure trustworthy experiments; some are especially important prerequisites for longitudinal claims. |
| **P3: improve advisory yield / isolate uncertainty** | Mutation parser validity and speculative CPU-limit observation | #56, #58 | #56 correctly remains unjudged rather than a failed kill; #58 explicitly lacks a stable reproduction. |

Counts: **1 P0 + 12 P1 + 9 P2 + 2 P3 = 24**. P2 is not permission to ignore replay/provenance in a research claim; those are evidence prerequisites even where they are not immediate user-data hazards.

Architectural clusters, with each issue assigned once:

| Boundary | Primary issue membership | Count |
| --- | --- | ---: |
| Workspace/path write ownership | #69 | 1 |
| Input admission, target context, and oracle attribution | #13, #48, #49, #51, #60, #64 | 6 |
| Runner capability, loading, and authoritative-test classification | #14, #53, #54, #55, #57, #59, #63, #68 | 8 |
| Lifecycle completion, replay, provenance, and verdict explanation | #52, #62, #65, #66 | 4 |
| Candidate/change selection | #67 | 1 |
| Resource reliability, reporting budget, and mutation validity | #50, #56, #58, #61 | 4 |
| **Total** | | **24** |

## Documented architecture versus observed issue families

The relevant documented design already has useful seams. [Implementation map](../code-map.md) assigns changed-file selection to `cli/ci.rs`, shared source/workspace context to `lib.rs`, admission to `domain.rs`, verdict/coverage precedence to `verify/decisions.rs`, report rendering to `verify/reporting.rs`, replay to `verify/replay.rs`, runner/materialization/instrumentation to `sandbox.rs`, lifecycle events to `sandbox/events.rs`, and process supervision to `sandbox/process.rs`. These are ownership references, **not claims that the named modules have been inspected or contain a particular bug**.

| Documented contract / architecture | Issue evidence | Implication for options |
| --- | --- | --- |
| [README](../../README.md), “Where It Is Not The Right Tool Yet”: alpha, not full CI replacement; libraries/utilities fit better than framework glue. | #60 lacks React lifecycle context; #13/#51 require real collaborators; #59/#68 disagree with native runners. | **Supplement** native tests with adversarial checks. Do not make generalized framework/collaborator execution the prerequisite for evaluating a small pure library. |
| [Report schema](../report-schema.md#verdict-semantics): admission, valid behavioral evidence, and oracle evaluation are separate; unknown exceptions remain uncertain observations. | #13/#48/#49/#51 treat malformed or contract-invalid calls as valid; #64 attributes comparator failure to target code. | **Refine** the admission and phase-attribution boundary. Domain generation alone cannot certify application preconditions; an exception name cannot prove or disprove a bug. |
| [Report schema](../report-schema.md#coverage-contract): entered surfaces, completed invocations, evaluated oracles, and authoritative-test credit are distinct. | #63 reports import-only execution as a passing authoritative stage; #67 checks zero files; #66 has no actionable unmet condition. | **Refine** completion/coverage decisions and exact-file runner selection; require positive evidence for each credited activity and explicit no-work policy. |
| [Report schema](../report-schema.md#findings-and-repros): persisted repros require meaningful execution and positive check evidence; schema/version boundaries are explicit. | #65 reports `reproduced: true` despite module-bootstrap failure; #49 tries to replay a repair summary lacking `meta`; #62 lacks durable build/candidate identity. | **Refine** one typed evidence chain from invocation through replay and export; preserve summaries versus replayable artifact distinction. Add provenance at report creation, not only in later aggregation. |
| [Runtime profiles](../report-schema.md#runtime-profiles): local-trusted is explicitly **not a security boundary**; isolated uses Docker and read-only mounts/rootfs. [Repository configuration](../repository-config.md#committed-candidates): retained workspaces are not immutable or hermetic dependency snapshots. | #69 writes across a dependency symlink; #55 cannot resolve the container loader dependency. | **Refine** canonical path/write ownership and materialization. Docker is a useful containment option, not evidence that host-side preparation or every dependency topology is safe/correct. |
| [Repository configuration](../repository-config.md#doctor): ordinary doctor checks do not import the target/run tests; opt-in entrypoint probing adds target-load evidence, not function coverage. | #14/#55/#68 have doctor PASS but verification fails. | **Supplement** smoke readiness with project-aware opt-in probing and native controls. Do not label every smoke-versus-project mismatch a contradiction: smoke readiness has narrower scope. |
| [Full/minimal output](../report-schema.md#full-minimal-and-repair-output) promises actionable reports while dropping verbose detail; [overview](../court-jester-overview.md#1-build-for-the-agent-loop-not-for-human-inspection) values compact feedback. | #61 has a 19.7 MB minimal report and duplicated event/diagnostic payloads. | **Refine** canonical finding identity, bounded samples/output, and one evidence representation. Report serialization and agent ingestion are part of practical cost. |
| [Advisory test-quality contract](../report-schema.md#stable-advisory-test-quality-detail) distinguishes killed/survived from invalid/blocked/no-coverage and never changes acceptance verdict. | #56 invalid mutant; #54 lacks transform capability. | Preserve that distinction. **Supplement**, do not replace correctness testing with a mutation score; invalid/blocked mutants do not establish adequacy. |
| [Benchmark methodology](../benchmark-methodology.md#artifact-contract-and-evidence): separate benchmark artifacts, doctor/runtime recording, pass/fail/abstain, paired seeds, causal repair controls, hidden evaluation only for scoring. | #50/#52/#55/#58 produce infrastructure or incomplete evidence; #62 complicates attribution; #69 can contaminate candidate state. | Preserve the independent benchmark boundary. **Replace only a comparator lane**, not the scientific controls: run lightweight property/differential tests alongside Court Jester under equivalent budgets and immutable inputs. |

The older [system-flow diagram](../system-flow.md#high-level-flow) is useful for understanding the repair loop, but its binary pass/fail sketch is less precise than the current schema's three-way outcome. Likewise, [overview](../court-jester-overview.md#4-prefer-concrete-counterexamples-over-vague-advice) says to treat failing repros as authoritative; that advice must be read subject to the newer admission/oracle contracts. #49/#64 demonstrate why a faithfully replayed exception is not automatically a defect worth repairing.

[0.2.17 release notes](../release-notes-0.2.17.md) describe improved admission, replay, candidate snapshots, and lifecycle handling while disclaiming broad correctness/productivity claims. Open v0.2.17 reports and recurrence comments show why published-artifact identity and exact scenario matter: document-level intent is not evidence that every downstream boundary is satisfied. No claim is made here about whether subsequent uncommitted source work resolves those cases.

### Supplement / refine / replace decision

1. **Supplement now:** keep repository-native tests as acceptance authority; run Court Jester in shadow/advisory experiments on disposable pure-library workspaces. Add explicit reference/differential properties and lightweight seeded generators or a property-testing engine. Record which mechanism found each independently confirmed defect. A replacement property engine is still host-executed code and does not itself provide filesystem containment.
2. **Refine the product:** repair shared ownership/protocol rules, not specimen-specific message suppressions. Canonical mutation/write paths, exact test-file runner resolution, explicit adapter capabilities, admission-preserving generation/shrinking, phase-specific error attribution, positive completion evidence, replay validity, and bounded evidence representation address the issue families coherently. Preserve honest abstention instead of converting infrastructure trouble into pass or target fail.
3. **Replace selectively if measurement warrants:** for a small known API, explicit properties/reference equivalence may be simpler and more reliable than inferred generic oracles. Compare that lane against the complete Court Jester cost, not just its internal execution time. Replacing the whole orchestration/report/replay stack is not justified by issue count alone; it gives up capabilities that a simple randomized loop does not provide. Broader replacement needs paired correctness, precision, latency, integration, and repair-utility evidence across more than one library.

## Issue-by-issue evaluation

Each recommendation below is architectural guidance, not an assertion of a proven implementation root cause. All links identify the reviewed open issue; important recurrence evidence is linked separately.

### [#69 — Shared node_modules symlink can mutate another worktree](https://github.com/slee1996/court-jester-mcp/issues/69) — P0

**Purpose / evidence:** data-integrity defect. Published v0.2.17 local-trusted verification reportedly returned exit 0/pass, left the candidate checkout clean, and changed a source comparator in the dependency-owner worktree reached through a `node_modules` symlink. Earlier direct verification reportedly also left source/test mutations. The report includes candidate SHA and a concrete diff, but no independent reproduction was performed here.

**Boundary and recommendation:** workspace ownership, canonical dependency paths, instrumentation/mutation, and restoration. Every write must belong to a verifier-owned disposable tree; dependency symlink traversal must not grant write ownership over the dependency source checkout. Restoration needs failure/cancellation coverage, but rollback alone is weaker than not touching external source in the first place. Retain user changes rather than “cleaning” them. **Safety / experiments:** do not run this reproduction on shared worktrees, especially dirty/release checkouts. Use fully disposable physical copies with no writable external links; track source/test integrity in any future safety fixture. Candidate-only `git status` would miss the reported external mutation. **Duplicates:** unique open data-corruption report; #55 is related dependency topology, not the same defect. A pure-Python comparison avoids this exact node_modules topology, not all host-write risks.

### [#68 — Native-green TAP test fails through the authoritative adapter](https://github.com/slee1996/court-jester-mcp/issues/68) — P1

**Purpose / evidence:** runner fidelity/diagnostic defect. v0.2.17 reports `authoritative TAP test failed` / `assertion_failure` without assertion text while 4 generated checks pass and emit no findings. Native Node-24 package control reportedly passes 69 tests, including 10 focused tests.

**Boundary and recommendation:** runner invocation, TAP protocol parsing, and diagnostic attribution. Preserve actual child command/runtime, failing assertion or collection/setup phase, and structured evidence. Native success does not require the adapter to blindly return pass, but an adapter inability must not impersonate a target assertion. **Risk / experiments:** false repairs or delivery blocking; retain the exact native command as control and abstain on unsupported adaptation. **Duplicates:** same authoritative-classification umbrella as #57/#59, but TAP-specific failure and missing underlying evidence warrant a separate regression case; no proven identical cause.

### [#67 — Working-tree CI passes with zero changed/checked files](https://github.com/slee1996/court-jester-mcp/issues/67) — P1

**Purpose / evidence:** false-success defect. v0.2.17 returns pass with `changed_files: 0`, `checked_files: 0`, and `candidate_state: working_tree`; the reporting worktree had 17 modified/untracked paths. Those 17 paths are not independently shown here to all be eligible source files.

**Boundary and recommendation:** base/head/working-tree candidate selection, eligible-file filtering, and aggregate no-work semantics. Account separately for committed differences, tracked worktree edits, untracked eligible files, exclusions, and unsupported files; explain every no-work result. Where intended changes cannot be selected, return an actionable inconclusive result rather than suggesting behavioral verification occurred. **Risk / experiments:** undetected regressions and invalid “clean pass” measurements. Benchmark direct file verification independently of selection, and score selection coverage separately. **Duplicates:** no exact open duplicate; #63 is the related but distinct zero-executed-tests false-success boundary.

### [#66 — All displayed stages pass, overall unexplained inconclusive](https://github.com/slee1996/court-jester-mcp/issues/66) — P2

**Purpose / evidence:** verdict explainability/consistency defect. v0.2.17 shows every reported stage passing, authoritative strength, zero findings/diagnostics, and exit 3 with generic `add_contract_or_test`. The displayed coverage includes skipped functions, so passing displays alone do not establish that pass is logically required.

**Boundary and recommendation:** decision aggregation and repair reporting. Every blocking/inconclusive predicate must produce a typed reason, affected surface/input, and resolvable action; do not force pass merely to make the display agree. **Risk / experiments:** wasted agent repair attempts and inability to categorize abstentions. Retain as unexplained abstention unless the missing condition is identified. **Duplicates:** explicitly distinct from #52, whose diagnostic names absent `harness_completed`; share decision/protocol consistency tests without closing one as a duplicate of the other.

### [#65 — Python replay module lacks __spec__](https://github.com/slee1996/court-jester-mcp/issues/65) — P2

**Purpose / evidence:** evidence-chain defect. v0.2.17 replay of `bandit.features` findings exits 3; child `runpy` fails because injected `bandit.features.__spec__ is None`, while payload says `reproduced: true`.

**Boundary and recommendation:** Python module materialization/import identity and replay result validation. Preserve valid package/importlib metadata or use an execution path that does not require invalid preloaded metadata. Reproduction must require the actual recorded target/oracle and accepted child completion, not merely a payload field. **Risk / experiments:** unverifiable findings and contradictory audit records; count as replay infrastructure abstention, never confirmed defect. **Duplicates:** #49 also concerns replay but has a summary/schema mismatch, not module bootstrap; #64 involves the same target/evidence archive but a separate comparator flaw. Keep both #64 and #65 visible so fixing one does not falsely validate the other.

### [#64 — NumPy equality-oracle error attributed to target](https://github.com/slee1996/court-jester-mcp/issues/64) — P1

**Purpose / evidence:** oracle-attribution defect. v0.2.17 reports two advisory crashes/65 occurrences from successful NumPy-returning target calls. The generated `_nan_eq` returns an ndarray from `a == b`, then `bool(condition)` raises. Native pytest reportedly passes 4 tests and direct calls return valid shapes, including an empty matrix.

**Boundary and recommendation:** generic equality semantics and execution-phase attribution. Target invocation success and oracle evaluation failure must remain separate. Use a declared, well-defined comparison for supported arrays; avoid blindly applying `.all()` to arbitrary equality results or inventing semantics for unsupported objects. Unsupported comparison should be explicit verifier/oracle evidence, not target crash. **Risk / experiments:** numerical-code false positives and wasted repair. Include an independent comparison oracle and a return-type negative control if array-returning targets are studied. **Duplicates:** not #49's expected domain rejection; #65 is replaying the same observations, not their cause.

### [#63 — Explicit Python repo-native pytest silently becomes plain Python](https://github.com/slee1996/court-jester-mcp/issues/63) — P1

**Purpose / evidence:** authoritative false-credit defect. v0.2.17 records requested `repo_native`, selected `auto`, adapter `plain_python`, stage pass/exit 0, empty output, and 0/3 authoritative surfaces. Native pytest reportedly executes 4 passing tests and enters all three exports. Overall command is inconclusive for other reasons, so this is **not** evidence of an overall pass in that run.

**Boundary and recommendation:** requested/selected runner capability, collection/execution evidence, and per-surface credit. Honor supported explicit runners or reject them before execution; import-and-define is not pytest execution. An explicit script entrypoint may legitimately run at top level, so require appropriate adapter-specific evidence rather than an indiscriminate nonzero test-count rule for every possible script. **Risk / experiments:** green-looking stages with no tests. Run `python -m pytest`/native command directly as an independent lane and retain executed-test evidence. **Duplicates:** #54 is closely related runner capability but TypeScript launch failure; #67 is no files rather than no tests. Do not collapse these distinct acceptance boundaries.

### [#62 — Missing verifier and candidate provenance](https://github.com/slee1996/court-jester-mcp/issues/62) — P2

**Purpose / evidence:** attribution/ledger feature-defect. Across 223 schema-v3 reports, `meta` reportedly contains only duration/language/path/timestamp, without verifier build/version, repository identity, or candidate revision. Schema 3 identifies a format, not a binary or source snapshot.

**Boundary and recommendation:** report construction and benchmark ingestion. Persist trusted tool version/build identity and stable source/candidate fingerprints, with explicitly optional bounded repository identifiers and clear dirty-state semantics. A commit ID alone cannot fingerprint a dirty working tree. Avoid leaking absolute paths or credentials in repository URLs. **Risk / experiments:** invalid longitudinal attribution and deduplication. For this evaluation, capture binary digest/version, source digest, interpreter/dependencies, command, limits, seed, and report digest out of band; that is an evidence workaround, not a product fix. **Duplicates:** unique open provenance request; related #65/#49 need sound evidence binding but are not duplicates.

### [#61 — Minimal report grows to 19.7 MB through repetition](https://github.com/slee1996/court-jester-mcp/issues/61) — P2

**Purpose / evidence:** bounded-reporting/operational-cost defect. v0.2.16 emits 19,677,023 bytes for a 227-line module, 83 same-message React-context findings, repeated execution output, and duplicated diagnostics. [v0.2.17 recurrence](https://github.com/slee1996/court-jester-mcp/issues/61#issuecomment-5553430778) reports 61 advisories/116 occurrences, 505,386-byte repair stdout, and 694,152-byte persisted output for a 105-line currency target.

**Boundary and recommendation:** stable finding identity, event/output retention, and report serialization. Group genuinely equivalent surface/oracle/phase/failure/admission identities; preserve occurrence counts and bounded representative replay inputs. Avoid merging different defects just because messages match. Bound captured output independently of child memory and avoid serializing one payload repeatedly; surface truncation explicitly. **Risk / experiments:** resource exhaustion, latency, transfer/token costs, and drowned repair signal. Measure report bytes and parse/ingestion time alongside CLI latency. **Duplicates:** #60 explains the original React context noise; #49 explains the currency expected-exception recurrence. Fix classification and bounded representation independently.

### [#60 — Direct React-hook invocation reported as target crash](https://github.com/slee1996/court-jester-mcp/issues/60) — P1

**Purpose / evidence:** lifecycle/context admission defect. v0.2.16 directly invokes exported hooks without a renderer/provider and emits 83 high-confidence gating `useContext` crashes; the issue supplies hook shapes and per-hook distribution.

**Boundary and recommendation:** callable eligibility and execution-context contracts. Separate pure query builders from hooks; support a declared renderer/provider fixture or abstain on context-dependent surfaces. Do not solve this solely with a hook-name prefix or exception-message suppression; those are weak evidence and can hide real defects. **Risk / experiments:** repairs that break correct React code to satisfy an invalid harness. A pure-library benchmark intentionally excludes this framework requirement and must not imply framework generality. **Duplicates:** same contextual-admission family as #13/#51, different runtime/lifecycle; #61 is its downstream report-volume cost, not duplicate root behavior.

### [#59 — node:test file misrouted to Vitest](https://github.com/slee1996/court-jester-mcp/issues/59) — P1

**Purpose / evidence:** exact-file runner selection and assertion-attribution defect. v0.2.16 runs three passing Node tests, then incompatible Vitest reports `No test suite found`; the verifier emits target assertion fail. A native Node/tsx control reportedly passes 3/3. The issue's 91/111 failed-stage and 12/13 batch figures are local corpus observations, not an independent general prevalence estimate.

**Boundary and recommendation:** explicit test-file imports/runner resolution and result ownership. Bind one compatible execution/result protocol to the selected file; an incompatible package fallback must not override a successful intended runner. Zero-assertion collection/mismatch is infrastructure evidence, not failed target assertion. **Risk / experiments:** dominant false-red signals in mixed runners. Keep native exact-file controls. **Duplicates:** #57 shares classification failure but configuration rather than wrong selection; #54 is explicit repo-native capability rather than auto routing. Cross-link, retain separate regression fixtures.

### [#58 — Speculative early SIGXCPU through mise](https://github.com/slee1996/court-jester-mcp/issues/58) — P3

**Purpose / evidence:** explicitly speculative resource-limit incident. One v0.2.16 run records SIGXCPU after about 434 ms against a displayed 30-second timeout; direct Node PATH control and a later wrapper retry pass. The later retry changes timeout and mutation count, so it does not isolate the wrapper as the cause.

**Boundary and recommendation:** process CPU-limit inheritance, wall-clock versus CPU-time reporting, and runtime wrappers. Keep hypotheses labeled; characterize direct executable versus wrapper under otherwise matched conditions and record effective limits if investigating. Do not enlarge default timeouts or declare a regression proved from this one incident. **Risk / experiments:** intermittent abstention and misleading latency; use explicit executable paths to reduce uncontrolled wrapper variation. **Duplicates:** issue references previously fixed closed #38 as possible family, not an established duplicate or cause. Close as unreproduced if its stated independent-reproduction criterion is met; no such experiment was performed here.

### [#57 — Zero-test Nuxt/config failure called target assertion](https://github.com/slee1996/court-jester-mcp/issues/57) — P1

**Purpose / evidence:** failure-phase classification defect. v0.2.16 missing `.nuxt/tsconfig.json` produces zero tests, empty assertion results, yet a gating target assertion diagnostic. Native Vitest also fails collection: the verifier should not pass this checkout. [v0.2.17 recurrence comment](https://github.com/slee1996/court-jester-mcp/issues/57#issuecomment-5558830833) reports a missing workspace module similarly treated as assertion failure in committed-range CI.

**Boundary and recommendation:** adapter collection/transform/module-load versus target-assertion outcomes. Use structured phase and executed-assertion evidence; preserve actionable setup error and return inconclusive/non-target blocking, while keeping genuine assertions gating. **Risk / experiments:** repairing target code for missing generated config/dependencies and contaminating precision counts. Record as infrastructure abstention, not true positive. **Duplicates:** #59/#68 belong to the same umbrella, but their runner-specific stimuli should remain separate cases. The issue already cites closed #30/#47 as narrower historical fixes; do not reopen or assert their status from this review.

### [#56 — Valid-looking condition-negation mutant rejected by parser](https://github.com/slee1996/court-jester-mcp/issues/56) — P3

**Purpose / evidence:** advisory mutation-yield defect. v0.2.16 eligible baseline enters the export; 3 mutants killed and 1 marked invalid with parser `ERROR` for displayed `(!code)` → `!((!code))`. The replacement is a valid expression in isolation; that alone does not establish the applied enclosing source was valid.

**Boundary and recommendation:** AST span selection, source application, validation, and mutation eligibility. Preserve actual mutated source/offset evidence to diagnose context, and validate planning/application coherently. Exclude genuinely unsupported shapes before planning where practical, while retaining explicit invalid evidence. **Risk / experiments:** underfilled advisory budget, not proof of weak tests or an acceptance bug. Count only judged killed/survived candidates and report invalid separately; do not turn the desired “run this mutant” into a promised killed/survived result before execution. **Duplicates:** unique open parser-invalid mutation report; #54 blocks instrumented runner eligibility rather than mutation syntax.

### [#55 — Isolated TypeScript loader cannot resolve dependency](https://github.com/slee1996/court-jester-mcp/issues/55) — P2

**Purpose / evidence:** isolated materialization regression. v0.2.16 Docker doctor smoke passes, but authoritative loading cannot resolve `/court-jester/dependencies/node_modules/typescript/lib/typescript.js`; local-trusted same target passes and kills a mutant. No native dependency is involved in the reported target.

**Boundary and recommendation:** selected dependency-root topology, pnpm symlinks, container loader resolution, and readiness scope. Materialize an owned correct dependency view or reject unavailable topology before the test; project-aware readiness should exercise the selected loader when requested. Do not silently fall back to host execution. **Risk / experiments:** isolates a useful safety profile from representative projects; keep isolated/local operational results separate rather than scoring missing-loader abstentions as product failures. **Duplicates:** explicit recurrence of closed #12, not duplicate of an open issue; #14 is analogous Python environment mismatch; #69 adds a separate write-ownership hazard.

### [#54 — Explicit repo-native cannot expose transform hook](https://github.com/slee1996/court-jester-mcp/issues/54) — P2

**Purpose / evidence:** accepted-but-unavailable adapter capability. v0.2.16 accepts `repo-native` plus stable test-quality but cannot start the clean baseline; auto passes. [v0.2.17 recurrence](https://github.com/slee1996/court-jester-mcp/issues/54#issuecomment-5553430697) occurs **without test-quality**, for a normal Bun test: 0/5 surfaces versus auto/Bun 5/5.

**Boundary and recommendation:** explicit runner capabilities and source instrumentation. Update the problem scope beyond the original flag combination. Implement a supported transform/entry instrumentation path or reject unsupported requirements clearly before pretending verification can run; a test-quality-only flag restriction would not resolve the later recurrence. **Risk / experiments:** systematic abstention precisely where native setup is needed. Native execution remains an independent control, not an automatic claim that verifier instrumentation worked. **Duplicates:** #63 shares explicit-runner fidelity but silently downgrades Python rather than refusing TypeScript launch; #59 is auto misrouting. Keep separate cases under one capability contract.

### [#53 — .mjs accepted then blocked as incompatible source mode](https://github.com/slee1996/court-jester-mcp/issues/53) — P2

**Purpose / evidence:** source-kind/launcher capability mismatch. v0.2.13 accepts `.mjs` under TypeScript language, exits 3 before behavior with `existing artifact extension is incompatible with source mode`, and reports 0/6 required surfaces checked. Native tests and static checks reportedly pass.

**Boundary and recommendation:** language/extension/module-kind validation and launch mode. Support valid ESM source through the selected runtime or reject the unsupported combination at the public CLI boundary with an actionable reason; avoid a late opaque sandbox failure. **Risk / experiments:** noncoverage mistaken for target weakness and selection bias toward accepted extensions. A Python-only library experiment does not resolve this limitation. **Duplicates:** no exact open duplicate; the issue cites closed #21/#29 as related adapter history, not proof of a shared cause.

### [#52 — Generated Python harness omits completion marker](https://github.com/slee1996/court-jester-mcp/issues/52) — P2

**Purpose / evidence:** harness lifecycle/protocol defect. v0.2.13 has native 45/45 passing tests but generated verify lacks `harness_completed`; a persisted intended-rejection observation replays. [v0.2.17 recurrence](https://github.com/slee1996/court-jester-mcp/issues/52#issuecomment-5554062237) has no findings, passed authoritative tests, and the same missing marker, with independent 22/22 tests and 9,011/9,011 package checks.

**Boundary and recommendation:** generated exception/control-flow containment and terminal protocol semantics. Normal and handled-rejection paths should close the campaign correctly. Do not fake completion on process abort or merely append a sentinel in a way that grants incomplete work credit; preserve interrupted states as inconclusive with the failed phase. **Risk / experiments:** unexplained abstention and broken repair loops. Replay of an exception alone neither repairs the protocol nor establishes the exception is a defect. **Duplicates:** #49 overlaps initial invalid-input noise; #14 can cause load/protocol cascades; #66 has no diagnostic and must not be silently merged. Later zero-finding recurrence means invalid domain input is not a sufficient proven explanation.

### [#51 — Invalid Hermes PluginContext primitives called valid](https://github.com/slee1996/court-jester-mcp/issues/51) — P1

**Purpose / evidence:** collaborator/context admission defect. v0.2.13 passes None/bools/numbers/empty containers to a registration hook requiring `register_slack_action_handler`, calls inputs valid, and fails. Native context-based tests reportedly pass 4/4 and register nine handlers.

**Boundary and recommendation:** nominal/structural context contract and generation eligibility. Require a declared compatible fixture or honest unsupported/unknown classification; method-name inference can guide exploration but cannot manufacture a valid plugin context. **Risk / experiments:** agents weaken required API checks to accept nonsensical inputs. Keep collaborator-heavy surfaces distinct from pure scalar/string APIs. **Duplicates:** strongly related to #13 and #48's MCP collaborator recurrence, but a different plugin context and runtime case; group architectural work without dropping coverage.

### [#50 — Python verification aborts with Rust stack overflow](https://github.com/slee1996/court-jester-mcp/issues/50) — P1

**Purpose / evidence:** verifier robustness defect. v0.2.13 exits 134/abort before schema-v3 output on a private typed normalization module; native suite reportedly passes 357 tests. No public minimized source is attached, so the precise trigger/phase is not established.

**Boundary and recommendation:** first obtain a shareable minimized syntax/domain fixture, then identify the unbounded recursion/traversal or other actual owner. Bound unsupported analysis and report structured failure rather than hiding aborts; do not assert stack-size increase fixes the cause. **Risk / experiments:** lost evidence and process availability, potentially induced by untrusted source; exploitability is not established. Parent-side collection must retain raw exit/signal/stderr and classify no-report runs as operational abstention. **Duplicates:** no exact open duplicate; #58 concerns child SIGXCPU, not a demonstrated Rust stack recursion issue.

### [#49 — Intended domain rejection called crash; repair summary not replayable](https://github.com/slee1996/court-jester-mcp/issues/49) — P1

**Purpose / evidence:** two linked but separable defects. v0.2.13 generates nonexistent/insecure paths for a fail-closed policy loader, labels inputs valid, and reports intended PolicyError as authoritative fail. `replay --report` then rejects captured repair-json for missing `meta`. Comments add malformed/truncated/oversized binary frames and type-changing minimization. [v0.2.17 TypeScript recurrence](https://github.com/slee1996/court-jester-mcp/issues/49#issuecomment-5553430891) reports expected currency RangeErrors as advisory crashes despite passing authoritative tests; this later case **passes overall**, unlike the original gating false failure.

**Boundary and recommendation:** application preconditions/expected rejection, admission-preserving shrinking, and summary versus persisted-report contracts. Type-correct strings are not necessarily valid secure-file inputs; do not suppress every custom exception either. Use explicit accepted-input/error contracts and classify uncertain rejection honestly. Current [schema docs](../report-schema.md#full-minimal-and-repair-output) explicitly make repair-json a summary lacking `meta`; clarify artifact selection/CLI errors rather than silently claiming every stdout summary is replayable. Preserve the original historical mismatch in evaluation. **Safety / experiments:** false security “repairs” can weaken intentional fail-closed behavior. Test valid and invalid-domain expectations separately; independently reproducing an intended rejection is not a found bug. **Duplicates:** domain family #13/#48/#51, report volume #61, distinct bootstrap replay #65. Split implementation work by invariant while keeping both acceptance criteria visible.

### [#48 — Required object fields disappear while input remains valid](https://github.com/slee1996/court-jester-mcp/issues/48) — P1

**Purpose / evidence:** closed-domain generation/admission defect. v0.2.15 produces `{}` for an object requiring `resources`, gates its TypeError, and the same report's domain correctly lists the required field. Both local-trusted and isolated reproduce the invalid call; replay only confirms that invalid call throws. [v0.2.16 recurrence](https://github.com/slee1996/court-jester-mcp/issues/48#issuecomment-5528646404) invokes `registerFactoryStatsTools({})` despite a required MCP server collaborator and passing authoritative suite.

**Boundary and recommendation:** one domain/binding validator across initial generation, saved corpus, mutation, minimization, and replay. Admission must be re-evaluated after transformations; preserving a seed label is insufficient. Structural required-field validation and nominal collaborator construction are related but not identical capabilities. **Risk / experiments:** high-confidence false fail and invalid minimized witnesses. Include negative controls where removing required fields must be rejected, not counted as a bug. **Duplicates:** nominal collaborator recurrence aligns with #13/#51; original explicit structural-domain inconsistency deserves its own regression. No evidence supports closing as already resolved merely because a release claimed this invariant.

### [#14 — Local doctor passes but Python project dependencies fail](https://github.com/slee1996/court-jester-mcp/issues/14) — P2

**Purpose / evidence:** project interpreter/dependency resolution defect. Original missing psycopg2 blocks both fuzz and authoritative stages. An early v0.2.1 “resolved” comment is superseded as evidence by v0.2.13 missing-pytest recurrence and [v0.2.16 corpus comment](https://github.com/slee1996/court-jester-mcp/issues/14#issuecomment-5528647875) with 18 dependency/module-blocked authoritative stages, including pytest/dotenv.

**Boundary and recommendation:** shared project-aware executable/environment resolution and materialization. Record the exact interpreter/environment chosen, use declared project context coherently across doctor/verify/tests/replay, and give precise missing-dependency diagnostics. Ordinary doctor PASS establishes smoke readiness only; opt-in entrypoint probing is the documented way to ask a stronger question, not a claim that all dependencies were validated. **Risk / experiments:** wrong-runtime confounding and harness errors mistaken for precision defects. Pin explicit executable paths and installed dependencies, retain native controls, and separate environment abstention from target false positives. **Duplicates:** #55 is TypeScript/container topology; #52 can be a downstream missing-protocol symptom but is independently observed without missing imports. Keep #14 open on recurrence evidence rather than the old resolution message.

### [#13 — Invalid Python collaborator/signature arguments called valid](https://github.com/slee1996/court-jester-mcp/issues/13) — P1

**Purpose / evidence:** admission and Python call-binding defect. Original internal cursor helper receives a float/None instead of a psycopg cursor and is reported as a high-confidence crash. After an early “resolved in v0.2.1” comment, [v0.2.13 recurrence](https://github.com/slee1996/court-jester-mcp/issues/13#issuecomment-5341814584) passes None to nonoptional int/str and keyword-only parameters positionally; base and candidate both reject invalid calls while 122 native tests pass, 15 skip.

**Boundary and recommendation:** callable signature binding, nonoptional domains, and fixture-required collaborator admission. Preserve keyword-only/default semantics and never promote arbitrary scalars to nominal collaborators. Attribute invalid bindings to the harness; use unknown/unsupported classification rather than pretending required fixtures exist. **Risk / experiments:** spurious “regression” findings on unchanged correct code and harmful loosening of APIs. Explicit contract/differential tests should include valid default invocations and separate rejection properties. **Duplicates:** core umbrella for #51 and #48 collaborator recurrence; keep structural-required-field and nominal-context acceptance cases distinct. Earlier fixed status is not current evidence against later recurrence.

## Duplicate and overlap disposition

**No exact duplicate among the 24 open issues is established by the available evidence.** Several should share engineering work and test matrices, but automatic closure would discard distinct acceptance criteria:

- **Admission/context umbrella:** #13, #48, #49, #51, #60; #64 is adjacent oracle-attribution, not invalid target input. Distinguish structural shape, nominal collaborator, application precondition, lifecycle context, and comparator failures. #13/#14 have old resolution comments followed by explicit recurrences; do not close from the old comments.
- **Authoritative adapter umbrella:** #14, #53, #54, #55, #57, #59, #63, #68. A shared capability/result protocol is preferable to per-repository workarounds. Loader topology, extension kind, explicit runner rejection, silent downgrade, wrong auto selection, and assertion attribution remain separate cases.
- **Replay/evidence umbrella:** #49's summary/schema mismatch and #65's Python import bootstrap are not duplicates; #62 provenance is another independent prerequisite. #52 and #66 both end inconclusive but differ specifically in presence versus absence of a named unmet protocol condition.
- **Noise versus cause:** #61 must remain independently addressable even after #60's React problem and #49's expected-exception noise are fixed; a future real repeated defect should still have bounded reporting.
- **Historical references:** #55 cites closed #12, #58 cites closed #38, #57 cites closed #30/#47, #60 cites closed #20, #53 cites closed #21/#29, and #54 mentions closed #1. Those references provide reported history only; this review's completeness denominator is open issues, not all closed reports. #58 is explicitly uncertain and should not be promoted to a confirmed regression.
- **Ownership versus dependency availability:** #69 and #55 both involve dependency topology, but inability to load dependencies and unauthorized writes across worktrees have radically different safety acceptance criteria. Never reproduce the former safety hazard merely to improve coverage of the latter integration feature.

## Consequences for the OSS-library and lightweight-fuzzing experiments

These are proposed evaluation constraints, not experiments executed in this review.

1. **Protect the original state.** Run each candidate/tool in its own disposable owned copy; do not share writable worktrees, dependency symlinks, source, or authoritative tests. Keep the dirty working tree outside the execution surface. For local-trusted code, containment must come from the surrounding experiment; a verifier timeout is not a filesystem safety boundary. Do not recreate #69 against any real/shared checkout.
2. **Confirm the real upstream contract before writing properties.** For a converter-style library, roundtrip properties require explicit accepted integer/string/alphabet/sign domains and canonicalization expectations. Type hints, function names, or a guessed `decode(encode(x))` relation cannot alone establish all valid-input conditions. Include documented expected rejections as passing behavior, not discovered crashes; #49 is a direct warning.
3. **Use independent correctness lanes.** Compare upstream/native tests, explicit reference/differential properties, a lightweight seeded/property-engine lane, and Court Jester. Run known-good original, reconstructed candidate, and intentionally faulty variants. Record each tool's incremental confirmed detections rather than raw exception or generated-case counts. Avoid test contamination: hidden scoring cases must not become repair feedback.
4. **Pin provenance outside reports until #62 is satisfied.** Record upstream revision/source digest, candidate content digest including dirty state, verifier version and binary digest, property-engine/interpreter versions, exact executable and command, runtime profile, dependencies, budgets, seed, stdout/stderr, exit/signal, report path/digest, and timing. A report schema version or source pathname does not identify an experiment.
5. **Audit credited work.** Retain selected files, eligible surfaces, valid/unknown/rejected inputs, completed calls, evaluated properties, actual tests executed, and exact-file runner. Zero selected files, import-only execution, or target entry without a completed check must not become a clean correctness success. For a single-file library, direct verification helps isolate #67's selection issue but does not prove CI selection works.
6. **Classify conservatively.** A target defect requires an admitted invocation and authoritative violated expectation. Harness/comparator/import/bootstrap failure is operational; unknown domain observations and incomplete work abstain. Preserve abstentions and reasons, exclude them from semantic TP/FP denominators, and report their rate and wasted cost rather than hiding them. Match the existing benchmark artifact contract rather than treating every red exit as a found bug.
7. **Require independent replay and repaired-check completion.** Repeating the same invalid input or harness error does not validate a defect. For supported findings, verify exact target/oracle/failure identity, conclusive child completion, and positive acceptance after repair; keep unsupported replay an explicit limitation. Persist replayable reports, not repair-json summaries, where the API distinguishes them.
8. **Budget the whole workflow.** Measure cold/warm setup separately, CLI wall time, generator time, executed tests/cases, process count where observed, replay/minimization cost, report bytes and ingestion time, and timeout/abort rates. #61 makes report cost material; #56 means planned mutants are not all judged; #58 cautions against interpreting wrapper-sensitive CPU incidents as deterministic timeouts. Do not claim unmeasured peak memory.
9. **Use causal controls for productivity claims.** Paired tasks/seeds and equal attempt budgets, public-test repair, and retry-without-verifier controls are required to attribute lift to verifier feedback. A tiny library bug-finding/latency comparison can establish local tradeoffs, not agent productivity or general framework readiness. This follows [benchmark methodology](../benchmark-methodology.md#design-principles), not a new competing protocol.
10. **Separate decisions.** Supplementary use can be valuable even with abstentions; mandatory gating requires safe ownership, no false credit, actionable uncertainty, and acceptable precision. A lightweight replacement wins only on the capabilities and domains actually measured. Keep architecture refinement, comparator replacement, and general product replacement as separate conclusions.

## Evidence inventory and completion

- **24/24 open issues reviewed:** #13, #14, #48–#69 inclusive.
- **12/12 attached comments reviewed** from eight issues; JSON retains full bodies and metadata.
- **New raw artifact:** [open-issues-snapshot-2026-10-19.json](open-issues-snapshot-2026-10-19.json).
- **Documentation consulted:** [README](../../README.md), [docs index](../README.md), [implementation map](../code-map.md), [system flow](../system-flow.md), [overview](../court-jester-overview.md), [report schema](../report-schema.md), [repository configuration](../repository-config.md), [benchmark methodology](../benchmark-methodology.md), [0.2.17 release notes](../release-notes-0.2.17.md), and repository repair-boundary guidance in [AGENTS.md](../../AGENTS.md).
- **Checks exercised:** paginated authenticated GitHub issue/comment retrieval and JSON enumeration. **Not exercised:** issue reproductions, source tests/builds/linters/formatters, current-source fixes, archive validation, or shared-worktree mutation experiments.

The complete immediate deliverable is the dated all-open-issues review and immutable-at-retrieval raw snapshot. Current-source remediation status and the independent benchmarks remain separate evidence, not claims made by this document.
