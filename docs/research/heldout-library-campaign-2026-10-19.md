# Whole-library repair campaign — 2026-10-19

**Decision:** no measured repair advantage over the public-test control.
Public-test repair and Hypothesis finished compatible on 3/3 packages; no
verifier, blind retry, CJ and Atheris each finished compatible on 2/3. Native
search added no failure beyond both established search controls and missed one
seed. Hypothesis clean-control timeouts prevent claiming a no-regression default.
These observations justify optional explicit backends, not default native
expansion, a superiority claim, or wholesale replacement of the product.

## Scope and decision boundary

This is a real-agent, authored seeded-fault experiment over three complete pinned
Python source distributions, not another baseconv reconstruction. **It is not a
blind external validation.** The campaign author inspected the upstream source,
authored the mutations, issue descriptions and scoring cases, and froze them
before any engine validation or repair run. The repair model never receives the
private evaluator, its case list, its location, or final scoring results as
feedback. Task descriptions identify the affected behavior, so this measures
repair and regression preservation given an issue, not autonomous bug discovery.

A real authenticated Codex CLI (`0.158.0`, model `gpt-5.6-terra`, low reasoning)
produces replacement source files. There is no gold-patch selector, replay, no-op,
or scripted repair oracle. Configured `gpt-5.4` was actually rejected by the
ChatGPT account; the selected model answered a live `READY` handshake. Discovery
records executable paths and authentication status, **not secret values**.

The complete candidate distribution is copied into each isolated workspace.
The model receives the library implementation files, excluding upstream test
modules and optional `shortuuid.django_fields`; public CLI/package implementation
files remain visible. All original files, license material and optional modules
remain in the workspace. The private compatibility suite covers the affected
APIs plus selected unaffected APIs. It is not exhaustive package integration
coverage: optional Django integration, CLI subprocess behavior and stochastic
random UUID quality are not scored.

## Frozen provenance

- [Manifest and per-file source hashes](../../bench/heldout_library_artifacts/freeze.json)
- Manifest SHA-256: `312313ee003bff9edda6b2acc323aecf37f7faef03ce7ddcab56bc966d53f39d`.
- Frozen runner SHA-256: `69db16c35b2738e70780b033721d469e27c6d3585427aa42713e6bce876360c4`.
- [Runner](../../bench/heldout_library_campaign.py),
  [aggregation](../../bench/heldout_library_summarize.py),
  [environment](../../bench/heldout_library_artifacts/environment.json), and
  [redacted provider discovery](../../bench/heldout_library_artifacts/provider-discovery.json).
- Original source archives are retained under
  [downloads](../../bench/heldout_library_artifacts/downloads/), including upstream
  source-distribution license declarations/material.

| Complete distribution | Pinned version/license | New fault variant | Private compatibility cases |
|---|---|---|---:|
| [inflection](https://pypi.org/project/inflection/0.5.1/) | 0.5.1 / MIT | Remove acronym-boundary substitution from `underscore` | 28 |
| [roman](https://pypi.org/project/roman/4.2/) | 4.2 / ZPL-2.1 | Change subtractive `CM` mapping from 900 to 899 | 5,020 |
| [shortuuid](https://pypi.org/project/shortuuid/1.0.13/) | 1.0.13 / BSD-3-Clause | Truncate instead of ceiling-rounding `encoded_length` | 39 |

Archive SHA-256 values, exact source diffs, every reference/candidate file hash,
public examples, private case hashes and the complete scoring definitions are
in the frozen manifest. Roman scoring enumerates every integer in 0..4999 and
also checks parsing and invalid-input outcomes. Inflection scoring includes other
string transforms. ShortUUID scoring includes custom alphabets and named UUIDs.
Publishing the manifest afterward is reproducibility evidence, not evidence the
repair agent was allowed to inspect it: source arrives solely inside a prompt,
with an empty process CWD and explicit no-tools instructions; tool-use events are
retained for audit.

## Experimental controls and budgets

All six arms receive the same issue and public examples, a pristine copy of the
same frozen task, **two actual model calls**, and a 100-second external deadline
per model call:

1. **No verifier:** repair, then review the repaired source again without feedback.
2. **Public-test repair:** public exact-output examples provide feedback between calls.
3. **Blind retry:** second call starts again from the original faulty source;
   no previous feedback is supplied, and the second candidate is the final one.
4. **CJ:** deterministic search through the explicit product contract.
5. **Hypothesis-assisted:** real Hypothesis through that same contract.
6. **Atheris-assisted:** real Atheris/libFuzzer through that same contract.

Here “public-test” means the frozen exact-output public cases, not the entire
upstream test suite. Model calls are ephemeral, receive no other arm's history,
and are instructed not to use tools; actual tool-use events are audited rather
than assuming a prompt is an OS read boundary. A separate provider process is
used for every call. Calls are concurrent in batches of at
most six; baseline and assisted batches ran at different times. There is no
randomized order, seeded model sampling, repeated-agent confidence interval or
claim that those temporal/provider-cache effects were controlled.

The assisted arms use one reviewed differential oracle against a pinned upstream
reference, the same admitted domain per task, seed 20261019, at most 256 contract
calls including shrinking, and a 12-second search deadline. Source examples and
engine feedback can overlap private inputs by discovery, but the private case
list and final results are never repair feedback. Invalid or unsupported inputs
cannot become semantic failures merely because they raise: the product boundary
owns admission and typed `pass`/`fail`/`inconclusive` evidence.

The **matched comparison is by attempt count and wall-budget ceilings**, not
actual token spend. Every arm has the same two 100-second repair slots and two
12-second feedback slots, a common 224-second allocation; unused feedback time
is not transferred into additional repair. Actual setup, feedback, repair and
final evaluator times are reported separately. A 6,000-output-token CLI setting
was requested per call but the actual CLI explicitly logged that it ignored
`model_max_output_tokens`; it is **not an enforced token cap**. Actual input,
cached-input and output tokens are retained. Subscription marginal dollar pricing
is unavailable, so no invented dollar cost or equal-token claim is made.

This is a matched automated run-budget comparison, **not a fully matched
setup-inclusive human/engineering cost comparison**: authoring was not timed,
native installation was reused, and integration fixes incurred real additional
cost. Those unmatched costs, including both excluded pilots, are reported rather
than used to claim matched total-cost utility. Shared download/fixture work is
common to all arms; engine startup and feedback are charged to their actual arms.

Shared source download took 3.29 seconds and fixture preparation 0.0294 seconds.
The successful provider handshake consumed 13,501 input tokens (6,912 cached)
and five output tokens; unsuccessful provider selection and manual task/contract
authoring were not stopwatch-measured. These shared costs and unknowns must not
be hidden in an assertion of measured total dollar efficiency. Native-engine
installation was reused from the [prior experiment](baseconv-comparison-2026-10-19.md#setup-cost-and-interpretation), not counted as
free fresh-machine setup. Measured engine environment is Python 3.9.6,
Hypothesis 6.141.1 and Atheris 2.3.0 on macOS 15.1 arm64.

## Completed baseline repair measurements

The initial nine baseline cells made 18 real provider calls, with no model timeout
or repair-application failure. Entire baseline invocation wall time was 122.74
seconds with at most six cells running concurrently. Summed per-cell times are
not the same quantity as elapsed campaign wall time.

| Arm | Final compatibility | Input tokens | Cached input tokens | Output tokens | Sum of cell wall seconds |
|---|---:|---:|---:|---:|---:|
| No verifier | 2/3 | 95,364 | 50,944 | 8,098 | 173.75 |
| Public-test repair | 3/3 | 95,023 | 46,848 | 10,356 | 233.12 |
| Blind retry | 2/3 | 101,275 | 55,808 | 11,113 | 166.59 |

Cached input is a subset of input tokens, not an extra token category to add to
the input total. Model generation, rather than a script, determines every edit.

The no-verifier ShortUUID second review changed the correct factor-times-byte
ceiling into a logarithm of the full bit width. That produced real compatibility
regressions on the private custom-alphabet cases, e.g. 31 bytes in alphabet `01`
returned 249 instead of upstream 248. The blind-retry final candidate also failed
private scoring. These final observations were **not** fed back to any repair
call. The public-test arm's successful outcome does not establish that its tiny
public suite would detect those custom-alphabet regressions; stochastic model
variation and three tasks cannot support that causal claim.

## Native setup experiment: genuine finding downgrade

Before the final Rust CLI was available, 18 actual clean/fault engine control
runs used the *same product Python runtime*, not a separate oracle/search
implementation. The [experimental adapter](../../bench/heldout_library_direct_contract.py)
imports that runtime, executes disposable candidate/reference copies with an
external deadline, and hashes references before and after. The results explicitly
say `product_cli:false` and record runtime SHA-256
`b757d1e03858f85ec1d785aff6de1f2e06e4735702c196626aa8b64c655f9682`.

[Raw preview controls](../../bench/heldout_library_artifacts/preview-controls.json)
and [exact preview runtime/adapter evidence](../../bench/heldout_library_artifacts/preview-evidence.tar.gz)
are separate from definitive product-CLI evidence. This setup experiment took
47.82 seconds. All nine clean controls passed; deterministic and Hypothesis
reported all three seeded defects. All three native fault runs produced actual
in-domain differential counterexamples, but their top-level verdict was
incorrectly downgraded to `inconclusive` with `SystemExit: -1` after Atheris
returned. That observed integration defect was reported for correction, not
silently counted as native success. Every original and disposable reference hash
remained unchanged.

## Preliminary actual-CLI infrastructure failure and its full cost

The first integrated Rust binary was pinned as
`c22dfd754dc6debe39f07f51695d50673e5bf115e88d3c2ba37627283d788fb3`.
Its actual sandbox rejected the macOS `/tmp` versus `/private/tmp` source alias:
`execution source is outside the owned workspace`. The observed reports had
zero oracle calls and typed `inconclusive`, not target defects or successful
checking. This preliminary run is excluded from the definitive comparison.

[Preliminary costs](../../bench/heldout_library_artifacts/preliminary-costs.json),
[summary](../../bench/heldout_library_artifacts/preliminary-summary.json), and
[raw CLI/agent evidence](../../bench/heldout_library_artifacts/preliminary-cli-evidence.tar.gz)
retain all 18 started/completed provider calls: 319,270 input tokens (181,760
cached), 32,231 output tokens, 489.698 summed provider seconds and 1.390 feedback
seconds. The entire invocation took 108.87 seconds and also attempted 27
clean/fault/branch control calls. The parent's cancellation request arrived
simultaneously with automatic completion; no process remained to stop.

The definitive restart uses a new canonical isolated root, unchanged frozen task
manifest, pristine original faulty candidates and a separately pinned corrected
binary. The original nine binary-independent baseline cells are retained. No
preliminary assisted candidate, repair history, private scoring result, extra
model attempt or extra private witness is carried into the definitive run.

## Second CLI pilot: nested-layout failures and misleading repair feedback

The next binary was pinned as
`247429a048ee1e8c80f8ad4b2aa1289b901c7e27828ea1cb1fc09a0662728eb1`.
Actual source loading failed for `inflection/__init__.py` and `src/roman.py`:
the subprocess CWD was already the source parent, while the contract target
remained project-relative, producing paths such as `workspace/src/src/roman.py`.
The reports correctly abstained with zero evaluated oracles, although an
admitted-call attempt had begun. Five second model calls then copied those
incorrect diagnostic paths into their requested edits; the repair runner's
source allowlist correctly rejected these outside-source edits. Infrastructure
feedback can therefore actively misdirect repairs, not merely consume time.

ShortUUID's three cells did execute the actual engines: clean controls evaluated
256/130/256 oracles for deterministic/Hypothesis/Atheris and passed; fault
controls failed after 7/7/16 oracle evaluations. Nevertheless, the final product
revision also changed native instrumentation, integer mapping and completed-call
accounting, so **none of these assisted cells is retained in the definitive
comparison**. Every assisted arm restarts from the frozen faulty source and gets
exactly two new calls; old candidates, private results and extra repair history
are not carried forward.

[Second-pilot raw evidence](../../bench/heldout_library_artifacts/nested-layout-cli-evidence.tar.gz)
and [separated costs](../../bench/heldout_library_artifacts/nested-layout-costs.json)
retain all 18 provider calls: 319,194 input tokens (198,144 cached), 31,642 output
tokens, 507.443 summed provider seconds and 29.581 feedback seconds. The full
invocation, including supplemental search and aggregation, took 121.76 seconds.
The 12 infrastructure-affected calls and six operational ShortUUID pilot calls
are distinguished in the artifact rather than erased. All three original
reference trees still matched their frozen source hashes.

## Definitive product-CLI results

The final binary is pinned as
`12a0127f6f9b0bdb9b97ca865a5d37c80dfc6afdbc208f45ace8113ffc252d64`;
see [binary provenance](../../bench/heldout_library_artifacts/binary-provenance.json).
All nine assisted cells restarted from pristine frozen faults after the parent
completed its product smoke. None of either pilot's assisted candidates or
feedback was retained. The nine original binary-independent baseline cells were
reused transparently, so the temporal-cohort limitation remains.

The definitive comparison contains **18 task/arm cells, 36 actual repair-model
calls, and 30,522 private compatibility case evaluations**. Every cell completed
its two-call protocol within the common 224-second agent-plus-feedback
allocation; the largest actual cell total was 141.699 seconds. No final provider
call timed out or failed edit application, and all recorded model tool-use
event lists were empty. Input and actual token spending are **not** matched.

| Arm | Final compatible packages | Input tokens | Cached subset | Output tokens | Agent seconds | Feedback seconds | Inconclusive feedback |
|---|---:|---:|---:|---:|---:|---:|---:|
| No verifier | 2/3 | 95,364 | 50,944 | 8,098 | 173.678 | 0 | Not requested |
| Public-test repair | 3/3 | 95,023 | 46,848 | 10,356 | 233.036 | 0.015 | 0/6 |
| Blind retry | 2/3 | 101,275 | 55,808 | 11,113 | 166.507 | 0 | Not requested |
| CJ + approved contract | 2/3 | 105,987 | 53,248 | 9,045 | 187.579 | 47.433 | 0/6 |
| Hypothesis + same contract | 3/3 | 106,418 | 69,120 | 10,848 | 214.615 | 64.651 | 4/6 |
| Atheris + same contract | 2/3 | 107,465 | 75,264 | 8,979 | 202.927 | 59.077 | 0/6 |

Full [final analysis](../../bench/heldout_library_artifacts/final-analysis.json),
[per-cell scores and hashes](../../bench/heldout_library_artifacts/summary.json),
[raw model/CLI evidence](../../bench/heldout_library_artifacts/final-cli-evidence.tar.gz),
and [total cost accounting](../../bench/heldout_library_artifacts/total-costs.json)
retain failures as well as successes.

Every arm repaired inflection and roman according to private scoring. ShortUUID
failed in four arms: no verifier, blind retry, CJ and Atheris each returned 249
instead of 248 for 31 bytes with alphabet `01`, and 63 instead of 62 for the
hexadecimal alphabet. Both CJ and Atheris nevertheless passed their two bounded
contract runs. The frozen constructor contract covers the default alphabet, not
all custom alphabets. This is **contract-domain incompleteness**, not evidence
that more search within that same domain would catch the private regression.
The domain was not expanded after seeing private results.

Hypothesis returned `inconclusive` on both inflection and roman feedback rounds
because the subprocess reached its 12-second deadline. Those cases still
finished privately compatible, so the 3/3 repair result cannot be attributed to
successful Hypothesis feedback on them. The two corresponding clean controls
also timed out (`memory_error:false`), with no persisted oracle result report.
Reported zero counters after a killed process must not be read as proof that
the process performed no work, and neither timeout is a behavioral pass.

## Clean controls, structured search and witness replay

All three engines were genuinely available; there are **zero engine-unavailable
final cells**. Across nine clean controls there were **zero false gates**, seven
bounded passes and two Hypothesis timeout abstentions:

| Engine | Clean pass / false gate / abstention | Seeded faults found | Fault oracle counts: inflection / roman / shortuuid |
|---|---|---:|---|
| CJ deterministic | 3 / 0 / 0 | 3/3 | 12 / 256 / 7 |
| Hypothesis | 1 / 0 / 2 | 3/3 | 30 / 30 / 7 |
| Atheris | 3 / 0 / 0 | 3/3 | 146 / 256 / 17 |

Hypothesis produced domain-admitted minimized witnesses `underscore("AAa")`,
`toRoman(899)` and `ShortUUID().encoded_length(1)`. All three were actually
replayed through the final product CLI's deterministic `--replay-json` route:
each reproduced the same expected/actual differential failure with exactly one
completed oracle invocation. [Replay evidence](../../bench/heldout_library_artifacts/replays.json)
includes exact commands and outputs; the three replays took 0.636 seconds
combined. “Minimized” records the engine's shrink result, not a proof of global
minimality over a discontinuous failure region.

This supports the usefulness of established structured shrinking, but does not
satisfy a clean no-regression/default-backend claim at the frozen 12-second
budget. The three clean Hypothesis outcomes must remain visible alongside its
three successful seeded-fault discoveries.

## Branch/loop lane: native incremental value was negative

Both lanes use the frozen faults, domain and differential oracle, seeds 1/2/3,
256 calls including shrinking and the same 12-second process limit. The
[supplemental protocol](../../bench/heldout_library_artifacts/branch-protocol.json)
adds the Roman converter's nested digit-dispatch loops because the string lane
uses native regex internals that Python bytecode coverage cannot fully observe.
Sampling distributions differ between engines; common admission is not a claim
of identical generated inputs.

| Lane / engine | Findings | Median end-to-end completion seconds | Oracle calls across seeds 1/2/3 |
|---|---:|---:|---|
| Inflection / CJ | 3/3 | 0.474 | 22 / 10 / 12 |
| Inflection / Hypothesis | 3/3 | 2.344 | 36 / 36 / 32 |
| Inflection / Atheris | 2/3 | 5.783 | 114 / 256 / 161 |
| Roman / CJ | 3/3 | 6.923 | 256 / 256 / 256 |
| Roman / Hypothesis | 3/3 | 2.949 | 47 / 53 / 28 |
| Roman / Atheris | 3/3 | 4.936 | 256 / 119 / 137 |

Atheris missed the inflection fault on seed 2 despite 256 admitted oracle
evaluations; its bounded `pass` is not proof the known mutant is correct.
Native search found **zero additional failures beyond both controls**. It
completed Roman findings sooner than deterministic CJ on two of three seeds,
but slower than Hypothesis on all three. These times include startup and
shrinking; they are not isolated time-to-first-counterexample measurements.
The inflection median includes the no-finding cell's completion time.
Native libFuzzer logs, instrumentation metadata and bounded/missed cells remain
in the raw artifact rather than being filtered away.

## Full cost, integrity and interpretation

The final assisted invocation, including clean/fault controls, both search
lanes and aggregation, took **343.41 elapsed seconds**; the original baseline
invocation took 122.74 seconds. Final clean/fault control subprocesses consumed
106.601 summed seconds and branch/loop cells 74.578 seconds. The final product
CLI executed 57 real commands: 18 repair-feedback runs, 18 clean/fault controls,
18 branch/loop runs and three witness replays. All original reference trees
still match every frozen source hash in the
[post-replay integrity audit](../../bench/heldout_library_artifacts/reference-integrity-final.json).

The final 36 repair calls consumed 611,532 input tokens (351,232 cached) and
58,439 output tokens. **Including the 36 excluded pilot repair calls**, actual
repair-provider use was 72 calls, 1,249,996 input tokens (731,136 cached) and
122,312 output tokens. The successful provider handshake is additional; its
13,501 input and five output tokens are recorded separately. Failed-provider
billing, manual pre-freeze authoring and this assistant's engineering usage
are not known, so these are observed costs, not an invented complete dollar bill.

[Observed integration waits](../../bench/heldout_library_artifacts/integration-wait.json)
totaled 1,969.40 seconds while the parent corrected and smoke-tested the product.
At first final aggregation, 3,473.71 seconds (57.90 minutes) had elapsed since
the immutable task freeze. That includes pilots and intervening engineering,
not just the fast successful search cells. This distinction matters for setup
cost and product-readiness conclusions.

The private cases were withheld from repair, and these packages/task variants
were not baseconv reruns. They are **not demonstrably held out from model
training**: the libraries are public and memorization is possible. They are
also not held out from the campaign author. There are only three packages,
one final repair trajectory per task/arm, no repeated model seeds, no confidence
intervals and no significance or causality claim. The strongest public-test
control already achieved 3/3, matching Hypothesis and exceeding CJ/native here.
The evidence therefore does not justify default native expansion, a claim of
general verifier-assisted repair superiority, or wholesale product replacement.

## Reproduction

Use an actual authenticated provider and a newly built product binary with the
documented fixes. Do not replace the repair agent with a scripted gold patch.
The frozen runner deliberately rejects changes to its own source or manifest.
For an independent fresh cohort, copy the retained release archives into a new
root's `downloads/`, then:

```sh
PY=/tmp/cj-baseconv-eval-20261019/venv39/bin/python
ROOT=/private/tmp/cj-heldout-libraries-new-cohort
$PY heldout_library_campaign.py prepare --root \"$ROOT\"
$PY heldout_library_campaign.py run --root \"$ROOT\" --binary /absolute/path/court-jester --workers 6
$PY heldout_library_branch_lane.py --root \"$ROOT\" --binary /absolute/path/court-jester
$PY heldout_library_replay.py --root \"$ROOT\" --binary /absolute/path/court-jester
$PY heldout_library_summarize.py \"$ROOT\" --output \"$ROOT/analysis.json\"
```

Place those scripts in the root or otherwise retain the frozen campaign script
there for the supplemental/replay imports. A new cohort gets a new freeze
timestamp/hash; compare its pinned archive, task source and public/private
definition hashes to the published manifest rather than expecting its runtime
timestamps to match. The checked-in raw artifacts reproduce this observed
cohort without another paid provider run. No repository build, test suite,
formatter or linter was run by this measurement worker.
