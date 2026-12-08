# python-baseconv comparative experiment — 2026-10-19

## Scope and provenance

This experiment compares a small explicit semantic contract driven by real Hypothesis and real Atheris/libFuzzer with Court Jester (CJ), both without that contract and as its authoritative-test runner. It is **not** an equal-oracle three-engine leaderboard: CJ's zero-contract arm does not consume the contract, and the authoritative arm uses Hypothesis rather than an independent CJ generator.

The workload is the pinned upstream `python-baseconv==1.2.2` source plus six explicitly seeded mutants. A separately labeled `rebuild` control uses the parent's source-informed reconstruction. It is not a blind or clean-room reconstruction, and seeded defects are not naturally discovered defects in it.

- Upstream: <https://github.com/semente/python-baseconv>.
- Release archive: <https://files.pythonhosted.org/packages/33/d0/9297d7d8dd74767b4d5560d834b30b2fff17d39987c23ed8656f476e0d9b/python-baseconv-1.2.2.tar.gz>.
- Archive SHA-256: `0539f8bd0464013b05ad62e0a1673f0ac9086c76b43ebf9f833053527cd9931b`.
- License: Python Software Foundation License version 2; `prepare` retains the complete upstream license and the fixture's copyright header. The JSON provenance records every mutation and fixture SHA-256.
- Actual public methods are `encode(number)` and `decode(number)`, both returning strings; `_convert(number, from_digits, to_digits)` is private. There is no public four-argument `convert`. The seven predefined converters are base2/16/36/56/58/62/64. Base64 uses `$` as its sign. The oracle preserves negative zero and normalizes leading zero digits, matching the inspected source.

## Shared explicit semantic oracle

`bench/baseconv_comparison.py` implements an independent integer/divmod renderer, not a roundtrip assertion or a call into the upstream conversion routine. A mapped case specifies a predefined converter, encode/decode operation, unsigned 64-bit magnitude, sign, and up to three leading zero digits. It checks **exact string type and value**, including the custom base64 sign. Decode inputs come from the independent renderer; encode inputs are decimal strings. Every generated primary input is admitted by this contract. No crash from an unknown invalid input is counted as a semantic finding.

Both Hypothesis and Atheris call the same `Observer.check` and `case_from_bytes` functions. Hypothesis generates fixed-length 11-byte values. Atheris mutates up-to-11-byte values, zero-padded by the mapping. Thus they share a semantic oracle and admissible domain, but not identical distributions or algorithms. Hypothesis shrinking is disabled (`Phase.generate` only), so time to first failure does not include shrink work; Hypothesis can still reconfirm a failing example. JSON retains the first failing call and elapsed time separately from final call count and total subprocess wall time.

A separate fixed invalid-input suite records expected `ValueError` for decimal floats-as-strings, invalid encoded digits, and plus signs, and expected `IndexError` for empty public inputs. These are compatibility observations, not mutant kills, and are not included in discovery percentages. Custom alphabets, constructor validation, repr, integer inputs, arbitrary objects, and unbounded-size integers are outside this benchmark's primary contract; the parent's reconstruction contract has broader coverage.

## Seeded variants and controls

| Variant | Explicit modification |
|---|---|
| `clean` | Unmodified upstream release |
| `rebuild` | Independently labeled parent's source-informed reconstruction |
| `zero_digit` | Return final alphabet digit instead of zero digit for zero |
| `encode_sign` | Drop negative sign on encode |
| `decode_sign` | Drop negative sign on decode |
| `precision_loss` | Convert intermediate arbitrary-precision integer to float before division |
| `decode_type` | Return integer instead of string for nonnegative decode |
| `rare_65537` | Treat magnitude 65537 as zero |

The rare mutant intentionally tests a narrow trigger without adding its witness to either generator's corpus. A budget-exhausted run is not evidence that the mutant is correct. The precise patch pairs and source hashes are machine-readable.

## Execution design

All experiments run over SSH on `mac-mini`, an arm64 Darwin host with 12 CPUs and 64 GiB RAM. Files live exclusively in `/tmp/cj-baseconv-eval-20261019`; no user's remote repository is edited. Jobs run sequentially to avoid CPU contention, with a deterministic shuffled order (`20261019`). The definitive campaign uses three seeds (`104729`, `130363`, `155921`) per variant/arm, 2,000 oracle-call maximum and five-second in-worker budget. A subprocess has a 25-second outer deadline; CJ's stage timeout is five seconds with 2,048 MiB memory cap. CJ zero-contract cannot accept a seed/call cap for its built-in generator; repeated labels are repeat identifiers, **not** a claim that CJ's generator was seed-controlled. Its actual generated-case/oracle counts are in the report.

The zero-contract arm runs CJ's normal pipeline without a semantic test file. The authoritative arm uses `--test-file ... --tests-only`, invoking the identical Hypothesis contract and seed. `--coverage-gate none` avoids confusing this source-level generation comparison with a required-export coverage gate; it does not invent behavioral evidence. `--complexity-threshold 100` prevents intentionally unchanged complexity from being the test outcome. Static/lint findings remain in the CJ report and must not be mistaken for detecting a seeded semantic bug.

Raw per-run commands, versions, binary/source SHA-256 values, seed, budget, subprocess return code, compact CJ stages, first counterexample, in-worker timing, and end-to-end first-counterexample timing are retained in the checked-in results JSON. Remote `.stdout`/`.stderr` and fixture/provenance files remain in the isolated workspace. Installation failures are recorded separately in `bench/baseconv_evaluation/setup-attempts.json`, not counted as misses or clean passes.

## Reproduction

Start with the freshly built CJ binary supplied by the parent, not a stale local release artifact. The build includes the user's pre-existing dirty changes; it is not a release-tag binary. The results identify the exact binary by SHA-256. The parent report records base-commit/dirty provenance.

```sh
ssh mac-mini '/usr/bin/python3 -m venv /tmp/cj-baseconv-eval-20261019/venv39'
ssh mac-mini '/tmp/cj-baseconv-eval-20261019/venv39/bin/python -m pip install hypothesis==6.141.1 ruff==0.17.1'
ssh mac-mini 'ARCHFLAGS="-arch arm64" CC=/opt/homebrew/opt/llvm/bin/clang CXX=/opt/homebrew/opt/llvm/bin/clang++ CLANG_BIN=/opt/homebrew/opt/llvm/bin/clang /tmp/cj-baseconv-eval-20261019/venv39/bin/python -m pip install atheris==2.3.0'
scp target/release/court-jester bench/baseconv_comparison.py bench/baseconv_rebuild/baseconv.py mac-mini:/tmp/cj-baseconv-eval-20261019/
ssh mac-mini '/tmp/cj-baseconv-eval-20261019/venv39/bin/python /tmp/cj-baseconv-eval-20261019/baseconv_comparison.py run --workspace /tmp/cj-baseconv-eval-20261019/target-instrumented --cj /tmp/cj-baseconv-eval-20261019/court-jester --rebuild /tmp/cj-baseconv-eval-20261019/baseconv.py --repeats 3 --budget 2000 --seconds 5'
```

Use the exact definitive campaign command from `results.json` metadata. A new workspace prevents reuse of stale observation files. `prepare` verifies the archive digest before generating fixtures. Each variant includes a copy of the benchmark module so CJ's sandboxed authoritative entrypoint resolves the exact shared contract without relying on a preserved `PYTHONPATH`.

## Setup cost and interpretation

The built-in CJ arm requires a source file and CLI command, but on an unsupported public surface that convenience can yield no behavioral checks. The explicit contract requires knowledge of alphabet ordering, string return types, sign conversion, leading zeros, and a valid-input generator. That semantic work is shared by the Hypothesis, Atheris, and CJ-authoritative arms. Authoring time was not stopwatch-measured, so there is no fabricated setup-time number. The runnable oracle/generator/observer and CJ adapter are present in the benchmark source, allowing inspection of the actual setup burden.

Atheris initially failed with Apple Clang's missing libFuzzer, then Atheris 3.0.0 failed against Python 3.9's missing `Py_IsNone`. Atheris 2.3.0 built successfully with Homebrew LLVM and arm64 flags in 39.30 seconds. An earlier combined Python 3.14 installation failed while resolving PythonFuzz's old NumPy pin; that is not evidence that Atheris itself failed on 3.14. PythonFuzz was installed with modern dependencies while evaluating a fallback, but installation alone is not a benchmark result and it is not counted as an exercised engine.

The final Atheris adapter explicitly instruments every Python function on `BaseConverter`, plus the shared oracle/mapper/check and fuzz callback. This is important: manually loading a file through `importlib` must not be assumed to pass through Atheris's import finder. The exact instrumented method names are retained in each observation. Successful bounded fuzz runs persist their observation and exit normally from the callback at the exact oracle-call limit, because libFuzzer otherwise terminates the interpreter before post-`Fuzz()` Python code executes. This controlled stop is not a counterexample. Actual contract failures are uncaught by the fuzz callback and Atheris exits 77 with its normal crash artifact/log.

Environment details, full dependency versions and setup failures are retained in `bench/baseconv_evaluation/environment.json` and `setup-attempts.json`. CJ was built on base commit `97aef34f4d1dbb2b795e06d757dff446d6f8f83d` with pre-existing dirty changes. This is a snapshot experiment, not a claim about the unmodified commit or release.

## Observed results

The final target-instrumented campaign completed **96 real subprocess runs**: eight variants × four arms × three repeats. Summed subprocess wall time was 26.605 seconds, excluding installation, fixture preparation and JSON aggregation. All admitted-contract runs without a finding reached exactly 2,000 calls. No final run timed out or had a harness/infrastructure failure. Preliminary failures are separately documented and excluded from the following denominators.

| Arm | Seeded variants found | Mutant-repeat findings | Clean/rebuild false positives | Outcome without finding |
|---|---:|---:|---:|---|
| Hypothesis 6.141.1 + contract | 5/6 | 15/18 | 0/6 | Call budget exhausted |
| Atheris 2.3.0/libFuzzer + same contract | 5/6 | 15/18 | 0/6 | Call budget exhausted |
| CJ without contract | Not behaviorally evaluated | Not applicable | Not a pass/false-positive measurement | 24/24 `inconclusive`, `static_checked` |
| CJ authoritative + same Hypothesis contract | 5/6 | 15/18 | 0/6 | Test passed; overall `inconclusive` |

The five broad mutants were detected in every repeat by both explicit-contract generators. Both missed `rare_65537` in all repeats. That common miss is meaningful: having a precise oracle does not guarantee reaching a narrow trigger, and 6,000 generated cases per arm on that mutant did not substitute for a targeted example.

A separate post-campaign direct invocation on the Mac mini confirmed the missed
mutant: `base2.encode(65537)` returned `'0'`, while the independent oracle
expected `'10000000000000001'`. This witness was not fed into either generator
or included in detection counts. See
[targeted confirmation](../../bench/baseconv_evaluation/rare-trigger-confirmation.json).

CJ without the contract reported `no_fuzzable_targets`, five methods skipped, zero generated cases and zero evaluated oracles. Its 24 inconclusive outcomes are an **unsupported class-only public surface**, not 18 semantic misses and certainly not 24 passes. CJ's authoritative stage failed on all 15 discovered mutant cases and passed on the nine no-finding cases. Even then, the overall no-finding verdict remained inconclusive because tests-only mode selected no required exported surfaces; `authoritative_test_covered_surfaces` was zero. The external observer proves actual oracle invocations, while CJ's coverage report explicitly does not attest exact-method coverage. These are distinct facts, not contradictory scores.

### Time to first counterexample and call efficiency

Times below are medians over the 15 detected mutant-repeat cases for each contract arm; they exclude censored no-finding runs. They are descriptive measurements of this tiny workload, not a general ranking. The “in-worker” timer starts after library/contract imports; “end-to-end” starts before launching the subprocess and therefore includes engine imports and, for CJ, static stages, sandbox/project staging and authoritative-runner overhead.

| Arm | Median in-worker first counterexample | Median end-to-end first counterexample | Median wall time across all 24 runs |
|---|---:|---:|---:|
| Hypothesis | 5.387 ms | 101.916 ms | 130.816 ms |
| Atheris | 9.267 ms | 61.592 ms | 73.929 ms |
| CJ authoritative + Hypothesis | 5.798 ms | 460.657 ms | 530.392 ms |
| CJ without contract | Not observed | Not observed | 41.703 ms |

The low CJ zero-contract wall time bought no semantic checking. Atheris's lower end-to-end median is not an oracle advantage; both engines had the same oracle and different initialization costs. Hypothesis found `precision_loss` on call **2** in every repeat, whereas target-instrumented Atheris needed **1,282–1,398** calls: libFuzzer starts with short byte strings and grows toward the large-magnitude region. Atheris still found all three precision-loss instances before the call cap. Both found `zero_digit` on the first call. These observations demonstrate why retaining both call counts and wall clocks matters.

The checked-in `results.json` is 218,870 bytes (approximately 214 KiB) of compact per-run observations and CJ stages; `summary.json` is a derived aggregate. It includes exact first counterexamples rather than just aggregate hit rates. An actual clean Atheris run reported `cov: 46`, `ft: 64` and a 19-unit corpus before the callback's controlled budget stop, corroborating coverage-guided execution rather than a renamed random loop.

### What this establishes, and what it does not

1. A lightweight explicit property contract was sufficient for both real engines to reject five broad semantic defect classes quickly, with no false positives on these two scoped controls.
2. CJ can execute that same contract authoritatively and propagate its failures; this does **not** show independent CJ semantic generation or an equal-oracle win.
3. On this exact class-only library interface, zero-contract CJ did not exercise the functions. A top-level wrapper would change the exposed surface and therefore belongs in a separately labeled experiment, not a silent fix to this result.
4. The source-informed rebuild survived 6,000 valid generated cases per contract arm. This is bounded evidence for the stated seven-converter string-input domain, not proof of API compatibility or overall correctness.
5. No admission ambiguity inflated the semantic kill rate: the five invalid-input controls all produced their expected exception class and remained outside discovery denominators.
6. Setup friction was real: installing a named fuzz package was not enough. Compatible Python/Atheris/LLVM versions, explicit target instrumentation and sandbox-visible contract imports were necessary. The comparison retains those costs rather than silently reporting only successful steady-state execution.
7. Three repeats, one small library and six hand-seeded mutants cannot support broad superiority claims. Absolute inputs and call distributions differ between generators; the contract supplies semantics absent from the zero-contract arm. No paid LLM seed generation, sanitizer-based native-memory checks, or CJ native-Atheris integration arm was exercised.

Only the requested experimental CLI/benchmark workloads were executed; no repository-wide build, lint, formatter or test suite was run by this worker.
