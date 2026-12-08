# Court Jester: open-issue review, library reconstruction, and engine comparison

## Decision

**Supplement Court Jester with explicit semantic contracts and established search
engines; refine workspace ownership and callable discovery before expanding its
bespoke heuristics.** The reconstruction showed that its class-only Python
surface could not be exercised automatically. Supplied compatibility tests made
it useful as a repair-loop orchestrator. That is not evidence that Court Jester
invented those tests or outperformed their underlying oracle.

This evaluation does not justify wholesale replacement of the CLI, evidence
model, replay system, or sandbox. It does justify testing whether a thinner
contract-driven orchestrator can replace parts of the synthesized search stack.
The detailed engine measurements and their limits are in the
[cross-tool report](baseconv-comparison-2026-10-19.md); the ten prioritized,
falsifiable bets are in [the improvement plan](court-jester-ten-bets-2026-10-19.md).

## What the repository actually does

Despite its historical `-mcp` repository name, Court Jester is a Rust CLI for
trying to break AI-edited Python and TypeScript before an agent declares a task
complete. It parses callable surfaces, plans inputs, synthesizes execution
harnesses, runs project-aware lint and optional authoritative tests, and returns
typed `pass`/`fail`/`inconclusive` evidence. Native Atheris/Jazzer integration,
differential verification, replay and test-quality mutation checks already
exist; those are not proposed as novel features here.

The Python `bench/` subsystem is separate agent-evaluation infrastructure. The
product question is repair utility rather than simply whether a fuzzer can
raise an exception. See [implementation map](../code-map.md) and
[benchmark methodology](../benchmark-methodology.md).

## Open issues

The [complete issue review](open-issues-evaluation-2026-10-19.md) inventories all
24 open issues and their 12 comments, with links and architectural clusters.
These are published reports, not automatically verified current-source defects.
In particular, [issue #69](https://github.com/slee1996/court-jester-mcp/issues/69)
reports mutation escaping through shared `node_modules` into a different
worktree. This evaluation did not replay that risky scenario against user
worktrees. All seeded source mutations were confined to disposable fixture
copies; no user source worktree was linked into those copies.

## Work performed and provenance

1. Read the README, benchmark methodology, command recipes and implementation
   map; fetched the current open-issue snapshot via GitHub.
2. Located the existing `mac-mini` OpenSSH alias and actually connected. The
   host reported Darwin ARM64, 12 CPUs and 68,719,476,736 bytes of memory. The
   independent engine workload ran there; reconstruction/build/smoke work ran
   locally. This used both machines, not merely a proposed distributed plan.
3. Built current repository source, preserving all pre-existing dirty changes.
   Base revision: `97aef34f4d1dbb2b795e06d757dff446d6f8f83d`. The binary reports
   0.2.17, but it is **not an unmodified released 0.2.17 binary**. Source and binary
   hashes are retained in
   [build provenance](../../bench/baseconv_rebuild/build_provenance.json).
4. Selected [python-baseconv 1.2.2](https://pypi.org/project/python-baseconv/1.2.2/):
   a complete, small, dependency-free number/base conversion library, rather
   than claiming to rebuild a large framework from a toy subset. Pinned its
   sdist by SHA-256 and retained the upstream source and license.
5. Reconstructed its complete single-module public runtime API. This was
   **source-informed**, not clean-room, blind, or an autonomous coding-agent
   benchmark. Packaging and Python 2 compatibility were not part of the runtime
   library reconstruction. The [fixture README](../../bench/baseconv_rebuild/README.md)
   gives exact scope and commands.
6. Ran CJ against the reconstructed module, then supplied an authoritative
   compatibility contract. Deliberately introduced a zero-conversion defect in
   a disposable copy, observed the failure, restored the correct implementation,
   and reverified. No organic model error or novel upstream bug is claimed.
7. Independently ran the existing CLI smoke scenario and effectiveness corpus.
   Compared property-based and coverage-guided search on the Mac mini under the
   separately documented engine protocol.

## Reconstruction: observed behavior

| Scenario | CLI exit | Verdict | Interpretation |
|---|---:|---|---|
| Reconstructed module, no supplied contract | 3 | inconclusive | Five methods skipped; zero generated cases/oracles |
| Reconstructed module with compatibility contract | 0 | pass | Authoritative tests passed; automatic method fuzzing still skipped |
| Explicitly seeded zero bug, no supplied contract | 3 | inconclusive | Same unsupported callable boundary; not a false pass |
| Explicitly seeded zero bug with contract | 1 | fail | Test counterexample: `('base2', 0, 'encode')` |
| Restored implementation with contract | 0 | pass | Compatibility check passes again |

The independent contract executed **22,018 checks**: seven standard converters,
exact output and string-return semantics, round trips, signed 256-bit generated
integers, 100-digit magnitudes, custom alphabets/signs, Unicode, duplicate-digit
legacy behavior and selected error contracts. This is finite compatibility
evidence, not a proof of all Python object inputs. The test reference was
available to the evaluator; these are not held-out checks.

The seeded bug caused zero to encode as an empty string. The explicit contract
caught it at the test stage. CJ generated no execute-stage counterexample for
this library. Its successful contract-assisted verdict therefore demonstrates
integration and repair feedback, not additional search lift.

Full commands, elapsed times, hashes and CLI reports:
[reconstruction results](../../bench/baseconv_rebuild/results.json).
The recorded local lint stage says Ruff unavailable/advisory; it is not clean
lint evidence. Reports retain temporary paths for provenance; recreate the
experiment rather than expecting those deleted workspaces to replay directly.

## Existing repository checks exercised

- `env PATH="$HOME/.cargo/bin:/opt/homebrew/bin:/usr/bin:/bin" cargo +1.86.0 build --release --locked`
  completed successfully.
- `python3 scripts/smoke_cli.py --binary target/release/court-jester --verify-sample`
  completed: version/help, expected sample failing verdict, extended TSX and
  harness-argument smoke scenarios.
- `python3 -m bench.fuzz_effectiveness --binary target/release/court-jester --artifacts-dir /tmp/cj-evaluation-effectiveness-20261019 --json-out bench/baseconv_rebuild/effectiveness_results.json`
  matched all 13 declared v4 outcomes: three seeded mutation detections, four
  clean controls, six expected uncertain observations. The corpus is a small
  repository regression workload, not general precision/recall or external
  agent-utility evidence. [Raw summary](../../bench/baseconv_rebuild/effectiveness_results.json).
- `python3 -m bench.run_matrix --dry-run --output-dir /tmp/cj-evaluation-matrix-dry-run-20261019`
  completed with 6,426 planned cells. Its `0 succeeded` summary reflects dry-run
  placeholders, not 6,426 executed agent failures; no model calls were made.

Initial setup failures are retained as process evidence, not suppressed: `just`
was absent; a direct Cargo call picked system rustc 1.83 and rejected a dependency
requiring 1.85. Explicit PATH plus the installed pinned 1.86 toolchain fixed the
build. An initial effectiveness invocation used unsupported `--output-dir`;
the documented `--artifacts-dir` invocation above succeeded. None of these
failed attempts is counted as an experimental detection.

No Rust product behavior was changed in this evaluation. Existing user source
changes were compiled, not overwritten. New benchmark/fixture scripts and
research documents are the deliverable; the comparison report records its own
runtime/version and infrastructure details.

## Reading the comparison correctly

A property framework and coverage-guided fuzzer need an admitted input domain
and an assertion/oracle. CJ's no-contract experience asks a different setup-cost
question. Do not rank those unequal-oracle arms as if they were identical search
engines. Likewise, CJ executing a Hypothesis test through `--test-file` measures
integration overhead, not independent defect discovery. The separate report
keeps those arms and censored/unavailable observations distinct.

The remote campaign completed 96 real runs across eight variants, four arms and
three repeat seeds. Hypothesis and target-instrumented Atheris each found five of
six seeded defect classes in all repeats and flagged neither scoped control.
Both missed the narrow 65537 trigger. A post-campaign direct invocation on the
Mac mini confirmed that trigger independently: base2 encoding returned `'0'`
instead of `'10000000000000001'`. This targeted check is not counted as a
generator detection; [confirmation record](../../bench/baseconv_evaluation/rare-trigger-confirmation.json).

CJ's remote authoritative arm used `--tests-only --coverage-gate none`, unlike
the full-pipeline local reconstruction run. It propagated all contract failures
but remained overall inconclusive on passing tests because no required exported
surfaces were selected. Do not conflate those two invocation modes or report
the remote passing test stage as an overall pass.

A whole-library reconstruction of this size is a useful boundary probe, not
external validation of framework-scale generation, TypeScript generality,
security isolation, or autonomous agent success. To justify replacement rather
than supplementation, run the held-out package-level causal experiment in bet
10, including blind retries and public-test-guided repair at matched total cost.
