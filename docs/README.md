# Docs Index

This folder now has a small canonical set at the top level, with older planning and research material grouped below it.

## Start Here

- [code-map.md](code-map.md): current implementation modules, ownership boundaries, and compatibility contracts
- [improvement-plan-2026-12.md](improvement-plan-2026-12.md): December 2026 architectural soundness, runner fidelity, modularization, and benchmark refresh plan
- [report-schema.md](report-schema.md): schema-v3 machine report contract, stage statuses, replay, and provenance rules
- [repository-config.md](repository-config.md): versioned `.court-jester.json` defaults and entrypoint readiness contract
- [signature-contract-bets.md](signature-contract-bets.md): reviewed callable contract schema, lifecycle, differential/property oracles, and replay
- [ci-adoption.md](ci-adoption.md): changed-files CI workflow, candidate states, and GitHub output contract
- [test-quality-corpus.md](test-quality-corpus.md): advisory mutation sensitivity validation corpus scope and contracts
- [court-jester-overview.md](court-jester-overview.md): what Court Jester is, why it exists, and how the benchmark is meant to answer product questions
- [release-readiness-private-beta.md](release-readiness-private-beta.md): current release bar and honest status read
- [design-partner-pilot.md](design-partner-pilot.md): unlaunched pilot protocol, consent, session records, and outcome definitions
- [releasing.md](releasing.md): GitHub-only release procedure and post-publish verification
- [release-notes-0.2.19.md](release-notes-0.2.19.md): latest release summary (publication retry for `0.2.18`), CI fix, and validation
- [release-notes-0.2.18.md](release-notes-0.2.18.md): full `0.2.18` candidate release summary, compatibility notes, and validation
- [release-notes-0.2.17.md](release-notes-0.2.17.md): previous tagged release summary, compatibility notes, and validation
- [benchmark-methodology.md](benchmark-methodology.md): multi-lane benchmark design (`fuzz-effectiveness-v5`, `realistic-repair-v1`, reviewed-contract campaigns, precision controls, and archived legacy suites)
- [benchmark-2026-04-20.md](benchmark-2026-04-20.md): archived April 2026 heuristic-era `core-current` causal-control package (preserved for historical reproducibility, not current default capability)
- [benchmark-2026-04-18.md](benchmark-2026-04-18.md): archived earlier false-positive and repeated `core-current` rerun package
- [benchmark-2026-04-10.md](benchmark-2026-04-10.md): archived earlier strict verify-only benchmark summary
- [benchmark-2026-03-26.md](benchmark-2026-03-26.md): archived earlier six-task benchmark summary
- [swebench-lite-plan.md](swebench-lite-plan.md): concrete plan for an external SWE-bench-style validation slice
- [big-benchmark-runbook.md](big-benchmark-runbook.md): exact commands and pass/fail criteria for the large release-evidence run
- [system-flow.md](system-flow.md): detailed architecture and runner flow
- [tool-flow-diagram.md](tool-flow-diagram.md): compact diagram companion to `system-flow`

## Historical

- [archive/benchmark-2026-03-18.md](archive/benchmark-2026-03-18.md)
- [archive/benchmark-and-fuzzing-2026-03-20.md](archive/benchmark-and-fuzzing-2026-03-20.md)
- [archive/sprint-2026-03-18.md](archive/sprint-2026-03-18.md)

These are useful for project history, but they are not the canonical current product story.

## Research

- [research/repository-evaluation-2026-10-19.md](research/repository-evaluation-2026-10-19.md): source-informed baseconv reconstruction, repair-loop evidence, and evaluation decisions
- [research/open-issues-evaluation-2026-10-19.md](research/open-issues-evaluation-2026-10-19.md): open GitHub issue inventory and architectural risk triage
- [research/baseconv-comparison-2026-10-19.md](research/baseconv-comparison-2026-10-19.md): Mac mini property-testing/fuzzing comparison and measurement limitations
- [research/court-jester-ten-bets-2026-10-19.md](research/court-jester-ten-bets-2026-10-19.md): ten evidence-backed improvement bets and supplement/refine/replace decision
- [research/ten-bets-implementation-2026-10-19.md](research/ten-bets-implementation-2026-10-19.md): all ten bets pursued, shipped boundaries, real-runtime evidence, and measured keep/limit decisions
- [research/heldout-library-campaign-2026-10-19.md](research/heldout-library-campaign-2026-10-19.md): frozen whole-library repair comparison, real provider costs, branch lanes, abstention and counterevidence
- [research/benchmark-gap-audit-2026-03-26.md](research/benchmark-gap-audit-2026-03-26.md)
- [research/product-loop.md](research/product-loop.md)
- [research/fuzzer-test-plan.md](research/fuzzer-test-plan.md)
- [research/jev-fuzz-comparison-harness.md](research/jev-fuzz-comparison-harness.md): proposed paired harness for comparing Jev-guided discovery with the existing fuzz engine

These are design and planning notes that are still useful, but they are more internal than user-facing.

## Future Work

- [future-work/authz-security-fuzzer-spec.md](future-work/authz-security-fuzzer-spec.md)

This section is for out-of-scope or forward-looking ideas that are not part of the current repo story.
