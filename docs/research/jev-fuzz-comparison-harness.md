# Jev versus the existing Court Jester fuzz engine

Status: compatibility runner, selected-only continuation boundary, hybrid selector,
prompt-calibration ablation, and repository-isolated hidden-evaluator pilot
implemented; the shared fixed-pool adapter and external held-out campaign remain.

Baseline: Court Jester v0.2.17, commit `97aef34f4d1dbb2b795e06d757dff446d6f8f83d`.
Here, “previous engine” means that revision's deterministic engine with the external
plateau provider disabled. Retain its binary and SHA-256 separately from any
instrumented candidate build. This is a fuzz-discovery experiment, with no coding
agent or repair loop in the measured campaign.

## Decision to make

Does letting Jev prioritize locally generated challenges find more independently
confirmed bugs within a fixed time allowance, without increasing false alarms?
If it helps, is the gain attributable to its contextual choices, to a larger
candidate pool, or to spending more time executing tests?

Start with selection of complete argument rows. Later, the same interface can
select a complete factory action sequence or a locally implemented mutation
recipe. Jev evaluates typed questions; generation of executable challenges belongs
to Court Jester. [TypeSafe's introduction](https://docs.typesafe.ai/introduction)
describes Choice, Score, and Noul, and independent questions over shared state.

## What the existing checks establish

- `bench/fuzz_effectiveness.py` and `bench/fuzz_effectiveness_cases.json` form a
  13-case regression suite: three mutations, four clean controls, six observations.
  The earlier 13/13 result is a regression result; its 100% mutation recall has a
  denominator of three.
- That suite's plateau case uses `write_llm_provider()` to return the answer from
  `llm_seeds` in the manifest. It proves transport and execution, not model skill.
  Keep it as a deterministic plumbing test; never send its answer to a model.
- The live Jev smoke selected the empty-string candidate already in the corpus.
  Court Jester recorded `proposed: 1`, `invalid: 0`, and `no_novel_valid_seeds`.
  Its provider stage took 745 ms in that one run. This is evidence of a working
  request, not a latency distribution or a discovery improvement.

## First implemented comparison run

The compatibility runner completed a live 13-case matrix on 2026-09-21 with
`stock`, `local-order`, `random`, and `jev` arms. The plateau compatibility case
was excluded from scoring because its expected result depends on an injected
`llm-secret`; the remaining 12 cases were paired normally.

| Arm | Eligible matches | Mutation recall | Clean-control specificity | Total verifier time |
| --- | ---: | ---: | ---: | ---: |
| stock | 12/12 | 3/3 | 4/4 | 2.613 s |
| local-order | 12/12 | 3/3 | 4/4 | 5.719 s |
| random | 12/12 | 3/3 | 4/4 | 5.672 s |
| jev | 12/12 | 3/3 | 4/4 | 7.378 s |

Jev made four gateway requests, returned `typesafe-ai/jev` each time, and had
zero selector fallbacks. Paired lift was `0.0` versus stock, local-order, and
random. This is a successful transport/metadata baseline, not evidence that Jev
improves fuzz discovery: the current compatibility arms still execute the
existing plateau campaign and do not enforce a common target-call or wall-clock
budget. The sealed artifact directory is outside the repository; reruns should
record their own path in the handoff rather than copying model transcripts into
source control.

A later five-arm rerun was started after adding `hybrid` and selected-only mode,
but it was stopped at the existing TypeScript clean-control verifier hang before
the matrix produced a summary. That partial run is intentionally excluded from
all tables; the hidden-evaluator numbers below are the completed fair comparison.

## Fair selected-only hidden-evaluator pilot and decision

The repository already contains hidden evaluator scripts plus defective and
known-good fixture pairs. `bench/jev_hidden_compare.py` copies each fixture into
an isolated arm workspace, applies declared mutation setup when present, runs the
same verifier/selector path, and invokes the hidden evaluator only afterward.
Hidden commands and expected outcomes are not sent to Jev. A cell is unsupported
when the verifier cannot reach its target runtime; it is not counted as a miss
or a win.

The first eligible stock-miss family was empty/whitespace display-name
normalization. The initial ten-repeat result was invalid for selector attribution:
the plateau continuation could replay retained rows and launch a random campaign.
That result is superseded. The corrected runner sets a benchmark-only
selected-input mode at the verifier boundary, bakes it into the generated
harness, and still runs the shared repository-specific semantic checks for every
arm.

Across the corrected profile pair (two repeats) and four additional Python/TypeScript
defect/control pairs (one repeat):

| Arm | Hidden-defect recall | Clean-control specificity |
| --- | ---: | ---: |
| stock | 4/6 | 6/6 |
| local-order | 6/6 | 6/6 |
| random | 5/6 | 6/6 |
| jev | 4/6 | 6/6 |
| hybrid | 6/6 | 6/6 |

On the profile family alone, Jev was `0/2`, local-order was `2/2`, and hybrid
was `2/2`; Jev selected Unicode/numeric rows while the defect required the empty
string, whereas hybrid retained the local empty-string anchor. On the four mixed
semantic families all five arms tied at `4/4`, so the model adds no observed lift
there. All six known-good controls stayed clean for every arm. Jev and hybrid made
live gateway requests; one request per arm fell back in the mixed run and fallback
was recorded rather than counted as model evidence.

Decision: Jev is not definitively better than the previous engine or the local
selector. In the corrected pilot it is worse than local-order on the profile
family, tied elsewhere, and costs roughly 0.3--0.5 seconds per live ranking
request. The safest product direction is a hybrid experiment—reserve one local
anchor per surface and let Jev rank the remaining budget—but the current sample
does not justify making even that the default. The compatibility matrix also had
zero paired lift. A larger preregistered family split with equal target-call
budgets and a genuinely external/private evaluator is still required.

## Prompt-calibration ablation

The initial profile result suggested that baseline Jev was rewarding novelty over
the highest-risk boundary. The opt-in `jev-calibrated` arm keeps the exact same
candidate pool, selected-only execution mode, and per-surface budget, but adds
candidate risk labels plus an explicit instruction to prioritize semantic
boundaries over novelty. `hybrid-calibrated` applies the same prompt to the Jev
portion after reserving one local anchor per surface. Neither receives the hidden
evaluator or a hidden defect description.

The live profile ablation used four repeats of one defective/known-good pair:

| Arm | Hidden-defect recall | Clean-control specificity | Fallbacks |
| --- | ---: | ---: | ---: |
| local-order | 4/4 | 4/4 | 0 |
| jev | 1/4 | 4/4 | 1 |
| jev-calibrated | 4/4 | 4/4 | 1 |
| hybrid | 4/4 | 4/4 | 0 |

The calibrated selector chose whitespace/empty-string candidates in all four
defect cells. Baseline Jev chose those only in its fallback cell; its successful
non-fallback selections favored Unicode, numeric-looking, or delimiter strings.
Excluding fallback cells, the prompt comparison was calibrated `3/3` versus
baseline `0/3`, but this is still a small, fixture-sensitive sample.

On four unrelated Python/TypeScript defect/control pairs, every arm tied at `4/4`
defect recall and `4/4` control specificity. That shows no regression, but also
no general prompt lift yet; the semantic checks dominate those cases. The
calibrated request was roughly 3--5% slower in these runs and used more input
tokens because of the annotations. The result supports keeping the calibrated
prompt as an experiment, not declaring Jev a definitive winner.

The expanded boundary robustness suite added Python and TypeScript display-handle
and billing-country fallback pairs. Across the profile, billing, and display-
handle pairs (five defective cells and five known-good controls), one live
selected-only repeat produced:

| Arm | Hidden-defect recall | Clean-control specificity | Model-backed recall | Fallbacks |
| --- | ---: | ---: | ---: | ---: |
| local-order | 5/5 | 5/5 | 5/5 | 0 |
| jev | 4/5 | 5/5 | 4/5 | 0 |
| jev-calibrated | 5/5 | 5/5 | 5/5 | 0 |
| hybrid | 5/5 | 5/5 | 5/5 | 0 |
| hybrid-calibrated | 5/5 | 5/5 | 5/5 | 0 |

The billing and display-handle families are robustness controls because stock
already catches them; the profile family remains the selector-sensitive stock
miss. The harness now reports fallback discoveries separately so an outage or
malformed response cannot be mistaken for model lift.

A small profile budget sweep (two repeats at each setting) produced the same
direction at rank 1 and rank 4:

| Selected per surface | local-order | jev | jev-calibrated | hybrid | hybrid-calibrated |
| ---: | ---: | ---: | ---: | ---: | ---: |
| 1 | 2/2 | 0/2 | 2/2 | 2/2 | 2/2 |
| 4 | 2/2 | 0/2 | 2/2 | 2/2 | 2/2 |

These are still fixture-sensitive observations, not a general rank curve, but
they weaken the explanation that calibrated Jev only wins by receiving a larger
budget.

Relevant implementation constraints:

| Boundary | Current behavior | Consequence for comparison |
| --- | --- | --- |
| `src/tools/verify.rs::propose_llm_plateau_seeds` | Protocol v1 sends signatures and retained rows; returns at most 32 JSON positional rows, identified by function name | No branch context, complete trial history, or first-class sequence/named-argument selection |
| `verify.rs` plateau block | Requires loaded corpus, no growth in retained count, and no generated failure; accepted rows prepend a newly synthesized campaign. Benchmark-only selected-only mode omits retained/planned replay and records `selected_only: true` | Legacy mode remains unchanged; fair selector cells execute only accepted direct rows plus shared semantic checks |
| `src/tools/verify/corpus.rs` | At most 64 retained rows per surface; saved inputs enter as unknown; keys depend on source path | Retention is not a complete tried-input ledger, and copied workspaces need explicit corpus rebinding |
| `src/tools/synthesize.rs` and language preludes | Legacy mode uses 30 random inputs plus edges/seeds/feedback; selected-only mode disables generic/random/factory/involution additions while retaining repository semantic checks | Compatibility behavior remains unchanged; selected-only attribution is limited to direct candidate rows and is not a replacement for a production campaign budget |
| Language preludes | Retain rows by behavior signatures | Corpus growth is not branch coverage; do not label it that way |

## Comparators

Use the default five arms, with calibrated variants available for ablation. All candidate arms use the same instrumented engine build,
generator, context extractor, runtime, input admission, and executable oracles.

| Arm | Candidate generation / selection | Question answered |
| --- | --- | --- |
| `stock` | Frozen v0.2.17, normal deterministic campaign, no provider | Does the proposed product improve on the engine users have? |
| `local-order` | Shared expanded pool, deterministic generation order with round-robin surface allocation | Does extra local candidate generation alone explain the improvement? |
| `random` | The same pool, seeded uniform sampling without replacement within the same surface allocation | Does Jev select better than chance? |
| `jev` | The same pool, Jev scores and host-side selection | Does contextual ranking improve discovery? |
| `jev-calibrated` | The same pool, Jev scores with explicit boundary-risk labels and contract-oriented instructions | Does prompt/context calibration improve Jev's ranking? |
| `hybrid` | One deterministic local anchor per surface, then Jev scores the remaining budget | Does a small Jev budget add value without losing obvious local boundaries? |
| `hybrid-calibrated` | One deterministic local anchor per surface, then calibrated Jev scores the remaining budget | Does prompt calibration add value after local boundary coverage is secured? |

The expanded pool is generated from existing domain/predicate/observed-call
information and generic mutations of those values: boundary neighbors, omissions
permitted by binding, Unicode/encoding transformations, and bounded combinations
of fields. Preserve domain and provenance information. No per-fixture dictionary,
expected answer, hidden patch, or trigger-specific candidate insertion is allowed.
Any generic generator improvement applies to all three candidate arms and gets
its own version/hash.

During development, add `jev-signature-only`: identical candidates and budgets,
but signatures without branch/domain context. This tests the original contextual
judgment hypothesis. Do not choose the best prompt or variant on the held-out set.

## Two experiments, with different claims

### 1. Fixed-pool selection experiment

This is the first implementation milestone. It isolates ranking without having to
redesign the adaptive fuzz loop first.

1. Materialize one case and run a common deterministic warm-up using the shared
   engine adapter. Save its source/config digest, execution ledger, behavior
   summary, retained corpus, and generator state. Warm-up allows at most 32
   challenge attempts; meter actual target calls separately.
2. Freeze a pool of up to 64 new, bindable challenges for each selected surface.
   Remove exact duplicates and already-tried challenges locally. If the pool is
   smaller, retain its real size; do not pad it with copies.
3. Fork the exact snapshot into isolated workspaces for `local-order`, `random`,
   and `jev`. Give each the same candidate pool and select up to eight challenges
   per surface, with an identical allocation across surfaces.
4. Run only selected challenges through the shared execution adapter, with a
   128-target-call continuation ceiling per cell. There is no hidden second
   random campaign. Preserve state inside an atomic sequence and reset between
   challenges. Count property partner/repeat calls and setup/actions as well.
5. Seal all selections/results, then run the private evaluator. On this small
   experiment, also execute the entire pool in a separate grading pass. This
   measures whether any candidate could expose the bug and whether ranking found
   it. Full-pool results never feed back into the campaign.

Report discovery at ranks 1, 4, and 8, first useful rank, and recall among cases
with a useful candidate in the pool. Also report unconditional recall and pool
hit rate: a selector cannot discover a trigger absent from its candidates.
Report budget-truncated selections explicitly. This experiment supports a
selection claim, not a claim of faster end-to-end verification.

### 2. End-to-end campaign experiment

Run all four arms from fresh, equivalent workspaces and empty corpora, under a
10-second total campaign deadline. An independent 30-second sensitivity run uses
the same frozen policies. Include analysis, context extraction, generation, model
requests, retries, execution, and in-campaign minimization in elapsed time.
Dependency installation/builds are preflight work; record their cost separately.

`stock` runs its ordinary single verify invocation. Record early completion and
actual time; do not pretend it used the full allowance. Do not restart it with
seed 42 until the clock runs out or claim to have changed its random seed.

Candidate arms run a common deterministic prefix, then enter the same continuation
scheduler. Initial development defaults: pool size 64, batch size eight, at most
four decision rounds, at most 512 target calls including warm-up, and the total
deadline above. Every arm reserves the same quota for each eligible surface.
After each batch, update only that arm's ledger/corpus and generate its next pool
from its own observations. Subsequent pools may diverge; that is adaptive search,
not a fixed-pool comparison. Freeze these defaults after the development pilot.

For the initial continuation trigger, divide the common prefix into two batches
of at most 16 challenges, persist the first batch's corpus, and compare retained
counts after the second. Continue when the first count is positive, the second
has not increased, and no generated finding was produced. This is a benchmark
analogue of the current gate, not a claim that the unmodified CLI supports batch
checkpoints. Record saturation and eligibility reasons. Report firing rate,
results on all cases, and the common eligible subset. Do not discard cases the
stock engine already solves. Changing the trigger is a later experiment.

The total-time comparison with `stock` measures product utility. The comparison
between the three candidate arms additionally enforces equal call ceilings and
batch opportunities. The frozen stock binary cannot enforce the new call ceiling;
do not claim an exact call-budget comparison against that binary. Count its
available lifecycle evidence separately from the richer candidate telemetry.

## Shared engine boundary

Add an engine-owned campaign adapter between planned inputs and execution. Reuse
`VerificationPlan`, domain binding/classification, and the existing Python and
TypeScript evaluators, sandbox, finding, and replay machinery. The Python benchmark
orchestrates arms; it must not reimplement these semantics.

The adapter needs explicit operations to prepare a snapshot, enumerate bounded
candidate recipes, and execute selected IDs. It also needs configurable RNG state,
an execution ledger, target-call accounting, an overall deadline, and an
execute-selected-only mode. Keep the current defaults and plateau v1 API working.
Put implementation at this shared boundary, not in a second copy of `verify` or
by rewriting rendered source strings in the benchmark.

Compatibility checks must show that the instrumented engine's legacy mode keeps
the original generated input order, evidence, and verdicts with default settings.
For a workload where exact trace equivalence cannot be established, report that
limitation before attributing product lift to Jev.

An execution charge occurs immediately before each selected callable invocation,
including calls made by property checks, sequence setup/actions, and minimization.
Incomplete checks at budget exhaustion cannot become findings or passes. A parent
deadline terminates and reaps the owned process group; stream events so partial
work survives a timeout. Trial counts, target calls, oracle checks, and behavior
signatures are different counters.

Start with direct Python/TypeScript functions whose arguments have a lossless
JSON representation. Named arguments, factory sequences, callbacks, nominal
instances, and JS special values require an explicitly supported recipe/transport
adapter. Report unsupported surfaces and keep them in a capability denominator;
do not replace runtime values with superficially similar JSON objects.

## Decision contract and Jev request

Example of the proposed internal selector request (not an existing CLI schema):

```json
{
  "schema_version": 1,
  "context_digest": "sha256:<digest>",
  "pool_digest": "sha256:<digest>",
  "surface_id": "normalize:17",
  "round": 0,
  "select_count": 8,
  "context": {
    "language": "python",
    "signature": {"parameters": [{"name": "value", "type": "str"}]},
    "predicates": [],
    "domain_evidence": [],
    "observed_behaviors": [],
    "remaining_target_calls": 128
  },
  "candidates": [
    {
      "id": "c_7e19",
      "recipe": {"kind": "direct", "positional": ["example"], "named": {}},
      "provenance": ["observed_call_mutation"],
      "classification": "unknown"
    }
  ]
}
```

IDs are derived from a canonical envelope containing source/surface identity,
invocation path, transport version, and bound arguments. Canonicalization must
preserve language-specific distinctions and argument presence. A source/context
digest mismatch invalidates a selection. Model outputs select existing IDs;
they cannot supply code, invent values, set admission, or change an oracle.

The model gets a deterministic, bounded projection of the public context:
signatures, domain/branch facts, candidate values/provenance, and execution history.
Stable opaque case IDs replace bug/control labels and revealing fixture filenames.
Source slices are an optional later context ablation, not an implicit requirement
to upload a project. Extraction must be identical for both members of each pair
and must not inspect the private evaluator or repaired implementation.

Preflight packing must satisfy the provider's current context limits. Bound
context and candidate serialization with one frozen policy; record omissions.
If scoring all surfaces requires multiple requests, every request consumes the
same campaign-wide attempt allowance. Reserve the same subset of surfaces for
all candidate arms before scoring; do not silently give Jev fewer or easier ones.

For the first selector, ask one Score question per candidate in a batch with a
fixed four-level rubric: irrelevant/duplicate behavior, ordinary valid path,
context-relevant boundary, interacting boundary likely to expose unchecked
behavior. Include that candidate's full data in its question instructions; do not
rely on the question's key for meaning. Sort by returned score, use stable ID as
the tie-break, and enforce the same surface allocation and deduplication as local
selectors. No confidence threshold in v1; retain confidence for later analysis.
TypeSafe documents Score as a rubric-weighted value and says question keys are
not inference input. [API reference](https://docs.typesafe.ai/api).

Choice over existing mutation-recipe IDs is a follow-up ablation. Do not ask
independent questions for “first pick” and “second pick” and assume they coordinate
or return unique choices. Host code owns uniqueness and sequencing.

Neither Score nor Choice confidence is a measured probability of finding a bug.
TypeSafe derives confidence from the response distribution. Calibration is a
separate experiment with an explicit binary outcome and a representative labeled
sample, not a reason to promote an input to valid.
[Confidence reference](https://docs.typesafe.ai/confidence).

The gateway route already exercised in this session is
`POST https://ai-gateway.vercel.sh/typesafe/v1/systemone`, model `typesafe-ai/jev`.
Confirm its response contract in a smoke test before a live matrix. Persist
requested model, returned model, request ID, usage, prompt digest, and UTC window.
Version aliases can move; use an immutable version when supported and mark a
gateway response that hides the resolved revision as `model_version_unresolved`.
Do not assume a direct TypeSafe version name is routable through the gateway.
[TypeSafe model versioning](https://docs.typesafe.ai/models).

Only the provider process reads the configured key file. Keep credentials out of
target processes, command arguments, traces, and artifacts. The existing key file
remains user-managed. Live selection is explicitly requested with `--live`;
offline transcript replay is separately labeled and supplies no live latency claim.

Per development campaign: at most four request attempts, each bounded by two
seconds and the remaining overall deadline. Default to no retry, recording a
local-order fallback on timeouts, HTTP failures, malformed/missing answers,
nonfinite scores, or unknown IDs. Use one fallback for the whole invalid batch.
If retries are later enabled, charge them to the same attempt/time/cost budgets.
Rate-limit across workers; do not run the gateway as a load test.

## Cases, oracles, and leakage controls

Keep the existing 13 cases as a compatibility tier. Build a discovery tier from
separate families covering interacting numeric predicates, Unicode/encoding,
structured field dependencies, parser/serializer behavior, and bounded state
transitions once the sequence adapter exists. Include easy cases, difficult cases,
and cases where a candidate pool misses the trigger. Include realistic library
fixtures, not only planted magic strings or arithmetic puzzles.

Existing mutation and known-good task sets under `bench/task_sets/` are development
material and possible adapter sources. They are not newly held-out evidence.
Reserve new independent families/upstream cases before tuning the selector.
Split by family/repository origin so renamed or repaired siblings never cross
development/held-out boundaries. Keep secret-trigger stress cases a separate tier.

Pilot sizing target: 12 development families and 24 held-out families, each with
two defective variants and their two repaired counterparts. That gives 48
development cases and 96 held-out cases. Use five development repeats and ten
held-out repeats, blocked by case/repeat, with randomized arm order. This is a
pilot sizing proposal, not a statistical power claim. Seed local pool generation,
sampling, scheduling, and identifier permutations independently and record them.
Stock repeats measure stability/runtime variation, not ten independent fuzz seeds.

Each case has public target/configuration and a private evaluator contract. The
evaluator knows the expected invariant and a repair/reference behavior. It
receives sealed findings and executes their retained repros in a fresh process.
No evaluator result returns to any campaign. Verify the same repro against the
repair with the appropriate harness adapter; disappearance of one exception
alone does not prove the repaired behavior passes.

Count a confirmed bug only when an independent invariant check identifies the
expected defect, original replay confirms it, and the repaired control positively
satisfies that invariant. Preserve Court Jester's admission classification and
verdict alongside this private outcome. An unknown-input crash may be independently
confirmed by a stronger private contract, but remains unknown in Court Jester's
report. Unconfirmed crashes/differences are observations, not discovery successes.

Deduplicate by evaluator-owned defect ID/invariant, not stack trace or finding
count. Multiple inputs, stages, or replays of the same defect count once. Report
false blocking verdicts, unsupported observations, and abstentions on clean
controls separately. Ground-truth false alerts on a defective fixture also count
as false alerts. Maintain the CLI verdict/exit-code consistency check.

Private files, gold patches, expected arguments, and evaluator histories stay
outside target/provider workspaces and public context. Build separate public and
private manifests; inspect serialized payloads for leakage before the live run.
Treat comments containing evaluator hints as leakage, and include benign misleading
comments/identifier permutations in development robustness checks.

## Measurement and decision rules

Primary result: paired difference in independently confirmed defect discovery
within the 10-second deadline, `jev - stock`, on held-out defective cases. Also
report `jev - local-order` and `jev - random` to attribute gains to selection.
To count, a replayable finding must be available in a valid persisted report or
complete streamed record by the deadline; private grading may occur afterward.
The frozen stock CLI does not expose fine-grained discovery timestamps. Use time
to available evidence for comparisons including stock, and report first-discovery
event timing only for instrumented arms. Do not assign stock an invented timestamp
from its iteration number or compare its final report time to Jev's first event.

Secondary results: confirmed discovery per target call; recall-at-budget curves;
fixed-pool hit rate and recall@1/4/8; valid binding/target-entry rate; duplicate and
executed-selected rates; distinct behavior signatures; time to first confirmed
finding; provider p50/p95 and total overhead; usage and cost per campaign and per
additional confirmed defect; clean-control false alarms and abstentions. Report
time-to-discovery with misses censored at the deadline; never summarize only hits.
Actual branch coverage needs separate instrumentation and is not a v1 metric.

Report all planned cells and their status: complete, budget exhausted, provider
fallback, setup failure, invalid evidence, interrupted, or unsupported. Provider
failures stay in Jev's operational result through the registered fallback. Shared
preflight failures can exclude a case only before any arm runs, with the exclusion
logged. Missing post-start cells make the comparison incomplete; do not drop them
or silently retry only losing cells. Show successful-call-only analyses as secondary.

Average repeats within a case and cases within a family; use a paired family
bootstrap for 95% intervals and disclose the family count. Repeated seeds and
sibling mutants are not independent samples. Existing `bench/summarize_runs.py`
has useful paired reporting patterns, but its row-level bootstrap is not the
estimator for this experiment. Publish both case-weighted and family-weighted
results, declaring the family-weighted result primary.

Proposed adoption bar, frozen before held-out results:

- Positive held-out discovery lift versus stock and both local selectors, with
  the paired 95% lower bound above zero for each required comparison. A generator
  gain without selector lift supports improving the generator, not adopting Jev.
- No increase in observed false blocking on paired repairs; report the interval
  on the difference. A small clean sample cannot establish a production false
  positive rate, even with zero observed events.
- At least 99% valid response batches in the live pilot, and no incomplete evidence
  pairs or hidden-input leakage. Fallbacks remain charged to Jev.
- Proposed cost ceiling of $0.01 per campaign and provider p95 at most one second.
  These are engineering targets, not current measurements; record actual billed
  cost when available and label token-price calculations as estimates.

If the pilot intervals are inconclusive, report that result. Set any expanded
sample size from development variance before collecting further held-out results;
do not stop the run as soon as Jev briefly appears ahead.

## Artifacts and implementation sequence

The compatibility runner is now available as `python3 -m bench.jev_compare`.
It uses `bench/jev_compare_cases.json`, the existing plateau protocol, and four
arms: `stock`, `local-order`, `random`, and live `jev`. `--dry-run` validates the
resolved matrix without a binary, key, or gateway request. A live compatibility
run uses `--live --key-file <PATH>` and writes a fresh artifact directory. Its
result is explicitly labeled `evidence_tier: compatibility`; the plateau fixture
is retained for transport checks and excluded from arm scoring because its
manifest expectation depends on the injected `llm-secret` provider.

The implemented runner records candidate IDs, pool digests, selection order,
Jev model/version, confidence, usage, latency, fallback status, verifier reports,
and per-arm summaries. The local and random controls use the same generated pool
as Jev. The current runner still uses the verifier's existing plateau campaign,
so its candidate arms do not yet enforce the planned common wall-clock or target
call ceiling. The shared campaign adapter and private held-out evaluator below
are the next implementation boundary.

Proposed files:

| File | Responsibility |
| --- | --- |
| `bench/jev_compare.py` | Preflight, new run-directory ownership, paired scheduling, deadlines |
| `bench/jev_compare_cases.json` | Public cases, family/split IDs, digests, supported adapters, frozen budgets |
| `bench/jev_compare_selectors.py` | Local order, seeded random, Jev scoring, response validation/fallback |
| `bench/jev_compare_evaluate.py` | Private invariant grading and defect identity; runs after sealing campaign |
| `bench/jev_compare_summary.py` | Paired family estimates, operational/error counts, cost and plots |
| `bench/test_jev_compare.py` | Budget, isolation, accounting, inference and artifact contract tests |
| Shared Rust campaign module | Snapshot/candidate/execution adapter, used by all instrumented arms |

Each new run owns a fresh directory under ignored `bench/results/`; never inherit
the destructive output-directory clearing in `fuzz_effectiveness.run_case()`.
Persist a resolved manifest, git/binary/runtime hashes, source/config/recipe hashes,
split membership, random states, initial snapshot digest, and arm order. Per cell,
save a scrubbed public request, candidate pool, responses/selections, execution
events, Court Jester reports/repros, private grading, and a terminal result. Store
model transcripts as sensitive experiment artifacts; portable bundles can redact
them using the existing evidence conventions. Rebinding a snapshot to an isolated
source path must go through the adapter, not blind copying of path-keyed corpus files.

Implementation order:

1. Add the shared snapshot, explicit-candidate execution, and accounting adapter.
   Prove legacy parity and complete the fixed-pool experiment with local selectors
   and recorded responses before using the gateway. Reuse existing lifecycle and
   replay tests for Python/TypeScript binding and evidence semantics.
2. Add Jev batch scoring, exact ID/score validation, duplicate filtering, and
   bounded fallback. Fault-inject HTTP 401/429/529, timeouts, truncated JSON,
   missing answers, and duplicate/foreign IDs. Check keys never reach target envs.
3. Run a live development pilot; freeze generation, context, rubric, budgets,
   family split, and evaluator versions. Inspect fixed-pool hit rate before
   concluding that a selector is weak or strong.
4. Add the adaptive continuation scheduler and run the four-arm held-out campaign.
   Keep snapshots isolated, RNG streams explicit, and identical recipes bound
   identically across arms. Add stress coverage for timeout/process cleanup,
   concurrent artifact ownership, and budget exhaustion during property calls.
5. Produce the paired report and a small set of replay-confirmed examples. Add
   sequence/recipe selection only as a separately versioned follow-up experiment.

Proposed command after implementation (not currently available):

```sh
python3 -m bench.jev_compare \
  --manifest bench/jev_compare_cases.json \
  --baseline-binary <frozen-v0.2.17-binary> \
  --candidate-binary <instrumented-binary> \
  --arms stock,local-order,random,jev \
  --split heldout --repeats 10 --profile wall-10s \
  --live --key-file /private/tmp/court-jester-ai-gateway-key.txt \
  --output-dir bench/results/jev-<new-run-id>
```

Add `--dry-run` and recorded-response modes before `--live`. The former resolves
all planned cells without loading a key or making requests. Implementation checks
include the relevant Rust integration tests, Python harness tests, the unchanged
13-case compatibility suite, and the repository-required
`python3 -m bench.run_matrix --dry-run`. No live matrix is needed to review this
design document.
