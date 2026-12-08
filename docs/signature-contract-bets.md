# Signature Contract Bets

This note tracks the next five product bets for Court Jester's signature/context-first verification path. These runs intentionally do not pass `--test-file`; benchmark manifests are used only after the run to score whether CJ caught a known-bug fixture or passed a known-good fixture.

## Bet 1: Semver Contract Pack

**Claim.** Function signatures and semver-shaped names/types are enough to generate hard checks for prerelease ordering, caret ranges, build metadata normalization, and max-stable selection.

**Result.** Strong. The slice produced 4 true positives and 2 true negatives with no false positives or misses.

**Ledger.** `bench/results/autoresearch/signature-contracts/bet-semver/run-1777083468369702000/ledger.json`

## Bet 2: Query/String Serialization Pack

**Claim.** Mapping-to-string signatures plus query/stringify names are enough to find nullish leaks, blank value handling bugs, and canonicalization failures.

**Result.** Strong but incomplete. The slice produced 5 true positives and 2 true negatives, with 1 miss on `ts-qs-stringify-deep-collections`.

**Next implementation move.** Expand the serializer pack from nullish/blank/canonical pairs into nested collection shape checks: arrays, objects, bracket notation, repeated keys, and deterministic ordering.

**Ledger.** `bench/results/autoresearch/signature-contracts/bet-query-serialization/run-1777083475399553000/ledger.json`

## Bet 3: Structured Fallbacks

**Claim.** Object-shaped inputs plus return-string selector names are enough to catch missing fallback behavior without tests.

**Result.** Promising but currently under-scored. All 8 selected fallback tasks failed under signature-only CJ via typed-input crashes, but their manifests do not declare `expected_verify_outcome`, so the loop records them as unscored.

**Next implementation move.** Promote these task manifests into scored signature-recall fixtures and split typed crashes from semantic blank/fallback property failures.

**Ledger.** `bench/results/autoresearch/signature-contracts/bet-structured-fallbacks/run-1777083482050773000/ledger.json`

## Bet 4: Collection Transform Contracts

**Claim.** Array/object transform signatures are enough to infer slice-like bounds, no mutation, length monotonicity, and key/index preservation.

**Result.** Mixed. The slice produced 2 true positives and 2 true negatives, but missed the array slice bug in both the mutation and original task.

**Next implementation move.** Add slice-specific contract generation for array/string signatures: start/end edge cases, negative indices if supported by the local API, stable order, and length not exceeding the selected window.

**Ledger.** `bench/results/autoresearch/signature-contracts/bet-collection-transforms/run-1777083491373106000/ledger.json`

## Bet 5: Express/Framework Contract Pack

**Claim.** Framework-shaped modules can be verified from public APIs and known framework semantics without tests.

**Result.** Gap. CJ passed the known-good Express fixture and avoided false positives, but mostly did not infer framework semantics. The only scored bug in this slice was missed.

**Next implementation move.** Build an Express-specific pack around route matching, param extraction, `req.query`, `res.location`, `res.sendStatus`, body parsing, and wrapper behavior. This is likely the highest-upside new product surface, but it requires domain contracts rather than generic signature inference.

**Ledger.** `bench/results/autoresearch/signature-contracts/bet-express-framework/run-1777083498338043000/ledger.json`

## Ranking

1. Semver pack: already working; expand cautiously.
2. Query/string serialization pack: working with a clear nested-collection miss.
3. Collection transforms: mixed but tractable with slice-specific contracts.
4. Structured fallbacks: needs benchmark scoring cleanup before product conclusions.
5. Express/framework pack: biggest gap and biggest upside, but requires new domain modeling.

## Reviewed callable contracts (2026-10-19)

The earlier name/signature packs above are inferred checks, not the reviewed
boundary introduced for bets 3, 4, 6, 7 and 8 in the
[ten-bet evaluation](research/court-jester-ten-bets-2026-10-19.md).
The explicit workflow is:

```sh
court-jester contract init --file library.py --language python \
  --contract-file reviewed.json --project-dir .
# Review actual extracted examples and constructor context. Choose admitted
# domains and an explicit oracle; set approved=true only after review.
court-jester contract run --file library.py --language python \
  --contract-file reviewed.json --engine deterministic --max-calls 1000 --seed 1
court-jester contract run --file library.py --language python \
  --contract-file reviewed.json --engine hypothesis --max-calls 1000 --seed 1
court-jester contract run --file library.py --language python \
  --contract-file reviewed.json --engine atheris --max-calls 1000 --seed 1
```

`init` parses Python AST/docstrings without importing candidate code. It writes
a **new**, unapproved artifact, including public functions, class methods,
exported singleton paths, actual constructor expressions and literal doctest
arguments/expectations where extraction is supported. It never fabricates
expected values or approves uncertain semantics. A callable without extractable
examples still needs a user-supplied oracle/domain or must be removed from the
reviewed contract. Methods without exported instances need an explicit
constructor recipe. Init's inconclusive exit code is intentional.

The [version-one JSON schema](../src/tools/contracts/schema.json) describes
the artifact. For an exported `custom` instance with a reviewed upstream oracle:

```json
{
  "schema_version": 1,
  "approved": true,
  "callables": [{
    "path": "custom.encode",
    "domains": [{
      "type": "integer",
      "min": "-1000000000000000000000000000000",
      "max": "1000000000000000000000000000000"
    }],
    "oracle": {"kind": "differential"},
    "examples": [{"args": [0], "expected": {"value": "0"}}]
  }]
}
```

```sh
court-jester contract run --file library.py --language python \
  --contract-file reviewed.json --engine hypothesis --project-dir . \
  --base-file upstream/library.py --base-project-dir upstream
court-jester verify --file library.py --language python \
  --contract-file reviewed.json --engine hypothesis \
  --base-file upstream/library.py --base-project-dir upstream
```

The normal `verify --contract-file` route retains parse/lint/test/reporting
stages and uses explicit contract execution instead of generated execution.
Standalone `contract run` isolates the contract question and prints its own JSON.
Both use the same Python admission, callable binding and oracle implementation
for every engine. Native engine absence is inconclusive, never a deterministic
fallback recorded as native success.

### Contract semantics

- Dotted paths resolve actual module exports, preserving singleton configuration.
  To construct a non-exported instance, use `"path": "encode"` with
  `"constructor": {"path": "BaseConverter", "args": ["01"], "kwargs": {"sign": "~"}}`.
  The same explicit recipe applies independently to candidate and reference.
  A path must be unique within one contract; use separate reviewed artifacts
  for different constructor profiles sharing a method name.
- Inputs support arbitrary-size integers, strings with optional alphabets and
  length bounds, recursive arrays/objects, enums, booleans and null. Object
  properties are required and exact; optional/extra keys are not silently
  admitted. Large integer bounds are decimal strings; large argument/result
  integers use `{"$integer": "123456789012345678901234567890"}`.
- Oracles are explicit: `examples`, `differential`, `equals` with literal `value`,
  `round_trip` with an explicit `inverse` path and optional original `argument`
  index, or `predicate` with an explicit `path`. A predicate receives original
  positional arguments followed by the result and must return exactly `true`.
  No function-name heuristic selects an oracle. Reviewed examples take
  precedence for matching arguments across all engines.
- Results compare exact supported Python types, values and exception
  qualified names/messages. Tuples and finite floats have lossless `$tuple`
  and hexadecimal `$float` encodings. A dictionary with a reserved single
  tag key uses `$object` to avoid conflating a dictionary with a tagged scalar.
  Unsupported result types, missing bindings, invalid domains and import/setup
  failures remain inconclusive, not candidate defects.
- Admission captures a private encoded argument snapshot before project code
  runs. Candidate, reference and property predicates receive independent
  decoded inputs; round-trip expectations and failure/replay witnesses retain
  the original admitted values even when a callable mutates its arguments.
- Each admitted case reloads the owned candidate/reference module state before
  binding; exported instances are recreated from their real module setup.
  Explicit constructor recipes create a new instance per invocation. This
  avoids carrying singleton mutations from one generated case into shrinking
  or replay. Contracts should describe filesystem-stable callable behavior;
  module reload is not a reset of arbitrary filesystem or external state.
  Verifier dependencies are bootstrapped independently of project module names.
  During target execution, owned source/package names (including namespace
  packages) temporarily displace matching cached runner modules, then the
  original runtime cache is restored. A project helper named `random.py`
  therefore resolves as project code without contaminating the reference tree.
- Reference source runs from a separate owned snapshot. Reports pin the
  reference tree and contract SHA-256 and reject evidence if reference snapshot
  source changes during execution. Original reference files are not executed
  as a writable worktree. Isolated-profile differential contracts currently
  report an explicit unsupported cell rather than mounting a second tree
  unsafely. TypeScript contract execution is also explicitly unsupported.

### Search, budgets and replay

Deterministic search includes domain boundaries and seeded structured samples.
Hypothesis uses its real structured strategies and `find` generation/shrinking.
Atheris instruments owned target Python functions/class methods after import
and uses native coverage-guided byte input exploration with domain-preserving
decoding; callback-only instrumentation is not counted as target instrumentation.
Target bytecode counters and callback instrumentation are registered before
native setup; cached instrumented code preserves counter identity when module
state is reloaded. Integer byte decoding starts near zero for domains crossing
zero, at the lower bound for positive-only domains and at the upper bound for
negative-only domains. Only out-of-range values wrap into finite domains, so a
huge symmetric interval does not hide zero behind a huge lower-bound offset.
Deterministic/Atheris witnesses use a domain-preserving local reducer;
Hypothesis witnesses identify `hypothesis.find` when its shrink completes.
The shared maximum call budget includes shrink evaluations. Exhaustion can
leave a verified witness with `minimized: false`; it does not invent a completed
minimum. Native input units, oracle evaluations and rejected inputs are
separate report fields. Module/import/setup cost is included in wall time.
`admitted_calls` counts domain-admitted attempts; `completed_invocations`
counts primary candidate invocations that returned a supported value/error
snapshot. Binding/import/unsupported-result failures do not increment completed
invocations. `evaluated_oracles` increments only after an oracle comparison
completes; inverse/predicate auxiliary calls are not additional primary cases.

Reports contain the actual engine version, interpreter/version, effective seed,
budget, per-surface calls/oracle evaluations/source identity, admission,
oracle confidence, process limits/termination and the failing arguments.
Native seed zero is normalized to one and reported alongside `requested_seed`;
libFuzzer's entropy-seeded zero is never advertised as reproducible.
Zero oracle work or an unreached requested surface cannot produce pass.
Exit codes are pass `0`, verified mismatch `1`, inconclusive `3`; malformed CLI
requests are `2`.

The failure report's `replay_argv` is a shell-independent argument array targeting
the current source and reviewed contract, not a stale generated source copy.
Its equivalent CLI form is:

```sh
court-jester contract run --file library.py --language python \
  --contract-file reviewed.json --engine deterministic \
  --replay-json '{"path":"custom.encode","args":[0]}' \
  --base-file upstream/library.py --base-project-dir upstream
```

Replay applies the same admission/binding/oracle once, without search or
shrinking. An out-of-domain replay is inconclusive, not a gating exception.
After repairing current source, replay should become pass; it does not rewrite
or automatically accept a changed expectation.

### Exercised product evidence

The integrated Rust release was exercised through `scripts/smoke_contracts.py`:
nine actual CLI commands on macOS, nine on Linux, and nineteen across real
deterministic/Hypothesis/Atheris engines on the SSH Mac mini. These cover
readiness, unapproved initialization/refusal, normal `verify` with fourteen
singleton encode/decode surfaces and an exact differential oracle,
clean/fault/replay/repaired behavior, invalid replay abstention, Hypothesis
shrinking, and an explicit Unicode constructor recipe. Reference hashes remain
unchanged. This is product integration evidence, not a claim of repair gain.
The [implementation ledger](research/ten-bets-implementation-2026-10-19.md) records
current binary/source hashes and safety checks. The separate
[held-out campaign](research/heldout-library-campaign-2026-10-19.md) retains clean
timeouts, inconclusive feedback, actual provider cost and negative native-search
results; public-test repair matched the best assisted arm in that small sample.
