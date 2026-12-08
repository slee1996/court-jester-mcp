# Ten improvement bets from the baseconv evaluation

Historical decision hypotheses from the initial evaluation. All ten were subsequently pursued; see the [implementation and evidence ledger](ten-bets-implementation-2026-10-19.md) and [held-out repair campaign](heldout-library-campaign-2026-10-19.md) for actual changes, counterevidence and decisions. The proposal and original success criteria below are retained rather than rewritten as retrospective predictions. Initial evidence:
[reconstruction](../../bench/baseconv_rebuild/README.md),
[raw reconstruction results](../../bench/baseconv_rebuild/results.json),
[open-issue review](open-issues-evaluation-2026-10-19.md), and
[cross-tool experiment](baseconv-comparison-2026-10-19.md).

Rank is proposed execution order, prioritizing safety and useful evidence before
more search. No expected percentage gains are invented.

| # | Bet | Evidence and proposed change | Falsifiable success criterion |
|---|---|---|---|
| 1 | Workspace ownership before verifier cleverness | Open issue #69 reports mutation escaping into a dependency-owner worktree through a `node_modules` link. Make source/dependency ownership and disposable mutation snapshots a single enforced execution boundary, rather than adding path-specific exclusions. | Disposable two-worktree fixtures, external links and concurrent cancellations leave every non-owned source/dependency hash unchanged after pass, fail, timeout and interruption. |
| 2 | Treat exported instances as actual entrypoints | The complete baseconv module exposes singleton converters, but all five methods were skipped and no generated case ran. Discover exported instances and safe constructor/setup recipes; report unsupported constructors without guessing. | Clean and seeded-defective class-only Python modules both receive nonzero valid invocations; the zero-conversion mutant gets a contract-backed counterexample without hand-written forwarding functions. |
| 3 | One explicit contract, multiple engines | The supplied differential contract finds the zero defect; zero-contract CJ abstains. Introduce a small versioned callable/domain/oracle boundary consumable by deterministic checks, Hypothesis and Atheris. Keep oracle confidence separate from search strategy. | The same admitted values and semantic oracle replay identically across engines; invalid inputs never become gating defects merely because an engine raises. |
| 4 | Make contract-assisted setup the shortest path | The authoritative `--test-file` stage changes this reconstruction from inconclusive to useful pass/fail evidence. Generate a reviewable contract skeleton from actual public examples and constructor context, not an opaque inferred truth. | A new class-based library can reach an explicit contract-backed run through one documented setup flow; uncertain semantics remain unapproved until the user accepts the contract. |
| 5 | Distinguish no coverage from reassuring stage labels | The recorded report says coverage passed while five methods are skipped and zero are behaviorally checked. The overall inconclusive verdict is correct; the presentation still invites misreading. | Human and repair summaries lead with zero checked surfaces and the concrete setup action; machine fields keep skipped/unreached/checked distinct and preserve the inconclusive exit code. |
| 6 | Use Hypothesis for structured domain search and shrinking | This library has meaningful integers, signs and alphabets, not arbitrary independent strings. Reuse an established property engine once contracts exist rather than expanding bespoke random generation. | Held-out structured-domain faults are found under matched oracle/call budgets with reproducible minimized inputs, and clean controls do not regress. Measure setup cost as well as runtime. |
| 7 | Use coverage-guided fuzzing only where it buys branch exploration | Court Jester already exposes native Atheris/Jazzer flags. Make adapters contract-aware and compare their incremental value against deterministic and property-based campaigns, rather than adding another homegrown fuzzer. | Under the same domain/oracle and wall limit, a branch-heavy held-out suite shows additional verified failures or earlier failures; native-engine startup and unavailable cells are included, not hidden. |
| 8 | Promote differential reconstruction as a first-class workflow | Pinned upstream baseconv supplies an unusually strong compatibility oracle. A single candidate with its reference can catch mutually consistent encode/decode mistakes that a round trip misses. | `--base-file` or an equivalent supported adapter handles object construction and checks exact outputs/exceptions across custom alphabets, signs and large integers without modifying the reference tree. |
| 9 | Make installed reality match documented capability | Local setup lacked `just` and Ruff; the first Cargo invocation selected rustc 1.83 despite installed 1.86. Native-engine availability also depends on interpreter/architecture. Put exact executable/interpreter versions and unsupported reasons in a readiness preflight. | Fresh macOS ARM and Linux jobs produce a usable command or explicit unsupported cell before a campaign; no absent engine or linter is recorded as successful checking. |
| 10 | Gate product expansion on held-out repair value | A tiny source-informed reconstruction plus seeded mutants cannot establish general agent utility. Freeze multiple whole-library tasks and compare no verifier, public-test repair, blind retry, CJ, Hypothesis-assisted and native-fuzz-assisted repair at matched total budgets. | A held-out package-level campaign reports final compatibility, false gating, abstention, setup/repair cost and wall time; ship only mechanisms whose incremental value survives the public-test and extra-retry controls. |

## Supplement, refine, or replace?

**Supplement first; refine the boundary; consider replacing the search internals,
not the whole product.** Court Jester's useful product boundary is the agent-facing
CLI, typed evidence/verdicts, project resolution, bounded execution and repair
feedback. The baseconv result does not establish that those should be thrown away.
It does show that an engine cannot compensate for an undiscovered callable or a
missing semantic oracle.

Hypothesis is a candidate replacement for portions of bespoke structured-input
generation/shrinking, not a replacement for project orchestration or trustworthy
input admission. Atheris is a complementary branch-search backend, not an oracle.
For this reconstructed class-only library, running the explicit compatibility
contract directly is simpler than asking CJ to discover semantics; wrapping it
in CJ provides a uniform report but is not additional defect-discovery evidence.

A wholesale replacement is justified only if the held-out experiment in bet 10
shows that a thin test/property/fuzzer orchestrator preserves safety and repair
utility at lower maintenance and total cost. That result has not been measured
here. The current evidence supports a narrower claim: fix ownership, callable
reachability and contract reuse before investing in more speculative selectors.

## Engine references

- [Hypothesis quickstart](https://hypothesis.readthedocs.io/en/latest/quickstart.html):
  strategies define generated inputs; explicit assertions supply the property.
- [Atheris documentation](https://github.com/google/atheris):
  bytecode instrumentation supplies Python coverage; uncaught exceptions are
  findings, so domain admission and semantic assertions must remain explicit.
