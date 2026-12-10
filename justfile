# Court Jester CLI — canonical commands.
#
# `just` is optional: every recipe is a short one-liner you can copy into a shell.
# This file just exists so the README, CI, and new contributors all read the same
# commands instead of drifting.

# Prefer rustup's cargo when it differs from an older system installation.
# This keeps contributor commands aligned with CI and the README.
export PATH := env_var_or_default("HOME", "") + "/.cargo/bin:" + env_var_or_default("PATH", "")

# List all recipes.
default:
    @just --list

# Build the release binary at target/release/court-jester.
build:
    cargo build --release

# Build debug binary (faster compile, slower runtime).
build-debug:
    cargo build

# Run the Rust integration test suite.
test:
    cargo test -- --test-threads=1

# End-to-end smoke test: help/version plus optional verify call.
smoke: build
    python3 scripts/smoke_cli.py --release

# End-to-end smoke test including a real verify call against the bundled fixture.
smoke-sample: build
    python3 scripts/smoke_cli.py --release --verify-sample

# One-shot verify of the bundled closed-domain sample fixture (aligned with smoke_cli.py --verify-sample).
verify-sample: build
    ./target/release/court-jester verify \
        --file bench/repos/mini_py_literal_domain_service/status.py \
        --language python \
        --project-dir bench/repos/mini_py_literal_domain_service

# Validate the Python benchmark matrix without running any agents.
bench-dry-run:
    python3 -m bench.run_matrix --dry-run

# Validate the heuristic-free realistic-repair-v1 task set without running agents.
bench-realistic-dry-run:
    python3 -m bench.run_matrix --task-set realistic-repair-v1 --models noop --policies baseline --dry-run

# Run the Python benchmark harness unit test suite.
bench-test:
    python3 -m unittest bench.test_run_matrix bench.test_runner bench.test_summarize_runs bench.test_agent_trace bench.test_evidence bench.test_materialize_mutation bench.test_fuzz_effectiveness bench.test_realistic_repair bench.test_test_quality_corpus bench.test_jev_compare bench.test_jev_hidden_compare

# Measure seeded bug recall, clean-control specificity, and abstention fidelity (fuzz-effectiveness-v5).
bench-fuzz-effectiveness: build
    python3 -m bench.fuzz_effectiveness --binary target/release/court-jester

# Run the full refreshed local benchmark lanes (effectiveness v5, contract smoke, realistic-repair dry-run, test-quality corpus).
bench-refreshed:
    cargo build --locked --release --bin court-jester --example test_quality_validation
    python3 -m bench.fuzz_effectiveness --binary target/release/court-jester
    python3 scripts/smoke_contracts.py --binary target/release/court-jester --output target/refreshed-bench/contract-smoke.json
    python3 -m bench.run_matrix --task-set realistic-repair-v1 --models noop --policies baseline --dry-run
    python3 -m bench.test_quality_corpus --binary target/release/court-jester --validation-binary target/release/examples/test_quality_validation

# Validate the Jev comparison matrix without running verification or contacting a gateway.
bench-jev-compare-dry-run:
    python3 -m bench.jev_compare --dry-run

# Run the repository-isolated hidden-evaluator Jev comparison with a provisioned key.
bench-jev-hidden-compare:
    python3 -m bench.jev_hidden_compare --live --key-file /private/tmp/court-jester-ai-gateway-key.txt --artifacts-dir /private/tmp/court-jester-jev-hidden-run

# Summarize benchmark results for a given output directory.
bench-summarize dir:
    python3 -m bench.summarize_runs {{dir}}

# Check the release binary's deterministic repair/replay/export contract.
repair-check: build
    python3 scripts/check_repair_loop.py --binary target/release/court-jester

# Fresh Python/TypeScript project config/readiness/entrypoint contracts (Node >=24).
onboarding-check: build
    python3 scripts/check_onboarding.py --binary target/release/court-jester
    python3 scripts/check_onboarding.py --binary target/release/court-jester --language typescript

# Reviewed-contract setup, whole-library differential checks, repair and replay.
contract-smoke: build
    python3 scripts/smoke_contracts.py --binary target/release/court-jester --output target/contract-smoke/results.json

# Requires real Hypothesis and Atheris in the supplied Python virtual environment.
contract-smoke-engines envdir: build
    python3 scripts/smoke_contracts.py --binary target/release/court-jester --engines deterministic,hypothesis,atheris --project-env "{{envdir}}" --output target/contract-smoke/engine-results.json

# Requires a running Docker daemon and the default Python/Node images already installed.
isolated-onboarding-check:
    cargo test --locked --test doctor_test -- --ignored --test-threads=1
    cargo test --locked --lib cancelled_real_container_worker -- --ignored --test-threads=1

# Runtime and fault-injected validation corpus for advisory test quality (no score).
test-quality-corpus:
    cargo build --locked --release --bin court-jester --example test_quality_validation
    python3 -m bench.test_quality_corpus --binary target/release/court-jester --validation-binary target/release/examples/test_quality_validation

# Format Rust sources.
fmt:
    cargo fmt

# Clippy lint the Rust sources.
clippy:
    cargo clippy --all-targets -- -D warnings

# Validate every local gate required before creating a release tag.
# Requires Docker and the default Python/Node images already installed.
release-check:
    python3 scripts/check_release.py --tag v0.2.21
    cargo fmt --all -- --check
    cargo clippy --locked --all-targets -- -D warnings
    cargo test --locked --tests -- --test-threads=1
    cargo test --locked --test doctor_test -- --ignored --test-threads=1
    cargo test --locked --lib cancelled_real_container_worker -- --ignored --test-threads=1
    python3 -m unittest bench.test_run_matrix bench.test_runner bench.test_summarize_runs bench.test_agent_trace bench.test_evidence bench.test_materialize_mutation bench.test_fuzz_effectiveness bench.test_realistic_repair
    python3 -m unittest discover -s tests -p 'release_test.py'
    python3 -m unittest discover -s tests -p 'repair_contract_test.py'
    python3 -m unittest discover -s tests -p 'onboarding_test.py'
    python3 -m unittest bench.test_test_quality_corpus
    cargo build --locked --release --bin court-jester --example test_quality_validation
    python3 scripts/smoke_cli.py --binary target/release/court-jester --verify-sample
    python3 scripts/check_repair_loop.py --binary target/release/court-jester
    python3 scripts/check_onboarding.py --binary target/release/court-jester
    python3 scripts/check_onboarding.py --binary target/release/court-jester --language typescript
    python3 scripts/smoke_contracts.py --binary target/release/court-jester --output target/release-check/contract-smoke.json
    python3 -m bench.test_quality_corpus --binary target/release/court-jester --validation-binary target/release/examples/test_quality_validation
    python3 -m bench.fuzz_effectiveness --binary target/release/court-jester
    python3 -m bench.run_matrix --task-set realistic-repair-v1 --models noop --policies baseline --dry-run --output-dir target/release-check/realistic-dry
    python3 scripts/prepare_release.py --binary target/release/court-jester --bundle-dir target/release-check/staged
    python3 -m bench.run_matrix --task-set swebench-lite-pilot --models noop --policies baseline --dry-run --enforce-heldout-lock --output-dir target/release-check/heldout-dry
