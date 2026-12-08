# Proof Points

These are concrete, verifiable behaviors to reference when explaining what Court Jester does well today — without inflating micro-fixture scores into general repair superiority claims.

## Real Repo Finds

- `correlation.ts`
  - Found a crash-a-request denial-of-service path triggered by a CRLF-injected `X-Correlation-Id` header in shipped code with no covering test or lint signal.
- `authz/check.ts:buildCacheKey`
  - Found a nil-deref under malformed `CheckAccessParams` reached through factory-to-nested execution rather than a direct top-level call.
- Complexity hotspots
  - Surfaced cognitive complexity hotspots (`edge-router:fetch` at `35`, `projected-prices:syncProjectedPricesForTenant` at `43`) that style linting missed.
- Strict Node portability separation
  - Split strict Node ESM portability warnings from behavioral execution so repo-native behavior checks stay clear of false behavioral failures.

## Honest, Auditable Evidence

- **Auditable green vs silent skips:** Every `pass` is backed by explicit per-surface coverage counts; unsupported collaborators, open-domain crashes, zero-test collection errors, and missing runners abstain explicitly (`verdict: inconclusive`, exit `3`) with typed diagnostics rather than silently passing.
- **Closed-domain & reviewed-contract witnesses:** Admitted closed-domain inputs, explicit `court-jester-properties` directives, and reviewed Python contracts (`contract init|run`, `verify --contract-file`) produce deterministic, replayable counterexamples and CLI-backed regression bundles.
- **No hidden name-heuristic cheating:** Domain-specific function-name heuristics are retired; current deterministic verification evidence lives in `fuzz-effectiveness-v5` (30 cases), `scripts/smoke_contracts.py`, `realistic-repair-v1` (8 non-trivial 65–105 LOC modules), and `bench.test_quality_corpus`.

## Honest Limits

- In the October 19 whole-library campaign ([`docs/research/heldout-library-campaign-2026-10-19.md`](research/heldout-library-campaign-2026-10-19.md)), Court Jester + reviewed contracts did **not** outperform its public-test control (`2/3` vs `3/3`).
- Archived April 2026 `core-current` scores (`230/234` vs `208/234`) reflected tiny 2–66 LOC fixtures that overlapped now-retired name heuristics and are no longer cited as current default capability.
- Court Jester is a fast local adversarial verifier and replay/contract tool for agent loops and CI — not a replacement for authoritative project test suites.
