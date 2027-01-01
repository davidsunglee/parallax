# parallax root orchestration.
#
# `just` is the language-agnostic orchestrator that ties the polyglot modules
# together. Each module (core/, reference-harness/, languages/<lang>/) uses its
# own native toolchain; this file only fans out into them.
#
# The scopes this file fans out into:
#   (bare)     repository-wide gates, reports, and graph introspection
#   core-      validation of the core spec + compatibility corpus
#   harness-   the reference harness's own code health and test suite
#   infra-     the infrastructure the provider-hosted test environments come from
#   python-    the Python implementation
#   rust-      the Rust implementation
#
# Every public recipe reads `<scope>-<operation>[-<qualifier>]`, drawing its
# operation from the closed vocabulary in `core/spec/language-testing.md` — the
# normative contract for the grammar, the roles, the scheduling partition, and
# the order the sections below are declared in. `just check-gates` fails when
# this file stops matching it.
#
# A scope names the subject under validation, not the module implementing it:
# the `core-*` tools live in the harness, and `harness-*` is the harness's own
# health.
#
# Runtime classes, scheduling classes and build variants are declared as
# `[metadata("runtime:<class>")]`, `[metadata("scheduling:<class>")]` and
# `[metadata("variant:<name>")]`, which `just show-gates` reads.
# `[group(...)]` is not a class carrier: `just` organizes `--list` by group, so
# classifying that way would segregate this listing and repeat every recipe once
# per class.
#
# A recipe declaring `[metadata("scheduling:db")]` starts database containers
# and needs a reachable Docker daemon. The Python and harness ones start them
# through Testcontainers, and README.md "Developing Parallax" has the one-time
# ~/.testcontainers.properties fix for runtimes other than Docker Desktop; the
# Rust one runs `docker` itself, on OrbStack's context on macOS. One declaring `[metadata("scheduling:cloud")]`
# needs a deployed provider environment and credentials for it, which only CI
# holds.

# ===========================================================================
# Configuration: the recipe shell, lock resolution, module paths, and the recipe
# listing.
# ===========================================================================

# Every recipe body below is POSIX shell. `just` reaches for `sh -cu` by default
# but for `cmd.exe` here, so this holds the whole file to one dialect.
set windows-shell := ["sh", "-cu"]

# Every uv command runs from the committed lock. An unfrozen `uv run` re-resolves
# a lock its manifest no longer matches and rewrites it, so the stale lock a
# `*-check-lock` recipe exists to reject would be gone before it looked.
export UV_FROZEN := "1"

# Path to the reference harness module.
harness := "reference-harness"

# Path to the infrastructure workspace.
infra := "infra"

# Path to the Python implementation module.
python := "languages/python"

# Where the Python test classes leave coverage data, relative to that module: one
# directory per class, because the classes run concurrently and each run erases
# the data file it writes.
python_coverage := "reports/coverage"

# What a class names its coverage data: the tree under test, commit and uncommitted
# edits alike, read before the tests start. Each scope's changed-line gate reads only
# the data bearing the name of the tree it grades, so what another tree left is never
# evidence.
tree_id := "{ git rev-parse 'HEAD^{tree}'; git diff HEAD; } | git hash-object --stdin"

# Path to the Rust implementation module.
rust := "languages/rust"

# Where each Rust test class leaves its lcov report, relative to that module, in a
# directory of its own as the Python classes do.
rust_coverage := "reports/coverage"

# Every Rust source and manifest under the module, outside Cargo's target directory,
# that git does not track, ignored or not: each file the untracked-source check
# refuses, since Cargo builds an ignored source from disk all the same.
rust_untracked_sources := "git ls-files --others --full-name -- ':(glob)**/*.rs' ':(glob)**/Cargo.toml' ':(exclude)target'"

# What a Rust test class names its report: the tree under test as `tree_id` names
# it, plus each untracked Rust source by path and content, so the two agree whenever
# there is none. A report measured beside an untracked source then names a tree the
# changed-line gate, which refuses one, never grades.
rust_tree_id := "{ git rev-parse 'HEAD^{tree}'; git diff HEAD; " + rust_untracked_sources + "; " + rust_untracked_sources + " | git hash-object --stdin-paths; } | git hash-object --stdin"

# The dated nightly a Rust recipe runs on when its tool needs an unstable toolchain
# feature. Nothing it builds is a product: every other Rust recipe runs on the
# stable release rust-toolchain.toml pins.
rust_nightly := "nightly-2026-12-07"

# The crates under languages/rust/crates that spec/rust.md §8 makes development-only.
# Every other crate there is a production crate with a public API listing.
rust_development_crates := "parallax-case-runner parallax-conformance parallax-lifecycle-recorder parallax-telemetry-capture"

# The production crates that declare features. An application gets each with only the
# features it asks for, a build the workspace-wide commands never make. A crate left
# out loses the lint of it with its features off, and the powerset variant still
# lints it.
rust_feature_crates := "parallax parallax-core parallax-telemetry"

# The build both test classes instrument and share, and what points cargo-llvm-cov
# at it. Cargo locks the build, so of two classes started together one compiles and
# the other waits. cargo-llvm-cov reads its own build directory only where Cargo's is
# set, and `target` is Cargo's default.
rust_coverage_build := "target/coverage-build"
rust_coverage_environment := 'CARGO_BUILD_BUILD_DIR=target CARGO_LLVM_COV_BUILD_DIR=' + rust_coverage_build + ' RUSTC_WRAPPER="$(pwd)/xtask/keep-macro-profile.sh"'

# What no coverage report lists: the development-only crates, as Python's leaves out
# its tools, and every in-crate test module, which lives in a `tests.rs` of its own.
# cargo-llvm-cov leaves the test root out by default.
rust_unreported := '/languages/rust/(xtask|crates/(' + replace(rust_development_crates, " ", "|") + '))/|/tests\.rs$'

# The environment every infrastructure command runs in: no AWS credential, profile,
# or role can reach it, and the instance metadata service is never asked, so no
# verification of the infrastructure can authenticate to an account or look
# anything up in one.
infra_isolated := "env -u AWS_ACCESS_KEY_ID -u AWS_SECRET_ACCESS_KEY -u AWS_SESSION_TOKEN -u AWS_SECURITY_TOKEN -u AWS_PROFILE -u AWS_DEFAULT_PROFILE -u AWS_ROLE_ARN -u AWS_ROLE_SESSION_NAME -u AWS_WEB_IDENTITY_TOKEN_FILE -u AWS_CONTAINER_CREDENTIALS_RELATIVE_URI -u AWS_CONTAINER_CREDENTIALS_FULL_URI -u AWS_CONTAINER_AUTHORIZATION_TOKEN -u AWS_CONTAINER_AUTHORIZATION_TOKEN_FILE -u CDK_DEFAULT_ACCOUNT -u CDK_DEFAULT_REGION AWS_CONFIG_FILE=/dev/null AWS_SHARED_CREDENTIALS_FILE=/dev/null AWS_EC2_METADATA_DISABLED=true"

# The minimum Pydantic release `parallax-core` declares. The floor and the locked
# release are the two ends of the supported range, and the parity corpus is graded
# on both.
pydantic_floor := "2.13.0"

# The bare `just` entry point. Private because it is the listing itself rather
# than a verification command, and the grammar governs the public interface.
[private]
default:
    @just --list

# ===========================================================================
# Repository-wide: the aggregates every scope composes into, plus the gates
# that belong to no single scope.
# ===========================================================================

# The success summary is a terminal dependency rather than a command body: an
# aggregate carrying a body cannot be composed without re-running it, and a
# `report` passes no judgement about what this file validated, so it adds output
# and no second verdict. It could still fail this aggregate by failing to print
# its line at all, which the contract permits of a non-blocking command and which
# says nothing about any gate above it.
#
# Each scope's coverage command reads what its lanes measured, so it follows them.
[doc("Merge gate: every blocking check a merge waits on.")]
check: check-gates check-lanes python-check-coverage rust-check-coverage report-check-summary

[private]
[parallel]
check-lanes: check-dbfree check-db

[doc("Complete gate: the merge gate plus the cost and cloud classes and the build variants CI also runs.")]
check-all: check check-cost check-cloud check-variants report-check-all-summary

[doc("Every merge-gating check that needs no live database.")]
check-dbfree: core-check lint-markdown lint-duplication harness-check-dbfree infra-check-dbfree python-check-dbfree rust-check-dbfree

[doc("Every merge-gating check that needs a live database (Docker).")]
check-db: harness-check-db python-check-db rust-check-db

[doc("Every blocking check needing a measurement process no other test shares, or the committed cost evidence.")]
check-cost: python-check-cost

# CI's alone: what it needs is a deployed environment and the credentials that
# reach it, which no local run holds (core/spec/language-testing.md §7).
[doc("Every blocking check needing resources a provider hosts.")]
check-cloud: python-check-cloud

[doc("Every build variant: a base command's validation repeated under a build or resolution it does not use.")]
check-variants: python-check-variants rust-check-variants

[doc("Duplicated-code scans, one per codebase, each against its own threshold.")]
lint-duplication: harness-lint-duplication infra-lint-duplication python-lint-duplication rust-lint-duplication

[metadata("runtime:fast")]
[doc("This file matches the grammar, roles, and composition core/spec/language-testing.md fixes.")]
check-gates:
    cd {{harness}} && uv run python -m reference_harness.check_gates ..

[metadata("runtime:fast")]
[doc("Markdown lint over the globs .markdownlint-cli2.jsonc declares.")]
lint-markdown:
    pnpm exec markdownlint-cli2

# ===========================================================================
# Introspection and reports: non-blocking output that describes the repository
# rather than judging it. A gate may depend on one for its output without
# acquiring a second verdict.
# ===========================================================================

[metadata("runtime:fast")]
[doc("Resolved gate graph: roles, execution owners, prerequisites, and runtime classes.")]
show-gates *recipes:
    cd {{harness}} && uv run python -m reference_harness.show_gates .. {{recipes}}

[metadata("runtime:slow")]
[doc("Compatibility-matrix report (implementations x databases; Postgres + MariaDB).")]
report-matrix:
    cd {{harness}} && uv run python -m reference_harness.matrix ../core/compatibility

[metadata("runtime:fast")]
[doc("The line `just check` ends with when every gate it runs passed.")]
report-check-summary:
    @echo 'check OK: every merge-gating check in this repository passed. The cost and cloud classes and the build variants are not among them: `just check-all` adds them, and CI runs them.'

[metadata("runtime:fast")]
[doc("The line `just check-all` ends with when every gate passed.")]
report-check-all-summary:
    @echo "check-all OK: every blocking check in this repository passed."

# ===========================================================================
# Core spec: validation of the core specification and compatibility corpus.
# ===========================================================================

[doc("Every blocking check over the core spec and compatibility corpus.")]
core-check: core-check-module-graph core-check-slice-profiles core-check-schemas core-check-contract-tools core-check-twin-layouts core-check-batch-size-twins core-check-language-spec core-check-api-conformance-partitions

[metadata("runtime:fast")]
[doc("modules.md DAG legality, per-module fixture coverage, and the active-to-deferred rule.")]
core-check-module-graph:
    cd {{harness}} && uv run python -m reference_harness.dep_graph_check --coverage ../core/spec ../core/compatibility

[metadata("runtime:fast")]
[doc("Every slice's tagged cases agree with its canonical describe claim in slices.md.")]
core-check-slice-profiles:
    cd {{harness}} && uv run python -m reference_harness.dep_graph_check --profile ../core/spec ../core/compatibility

[metadata("runtime:fast")]
[doc("The meta-schema, every fixture, and a sqlglot parse of all golden/reference SQL.")]
core-check-schemas:
    cd {{harness}} && uv run python -m reference_harness.schema_validate ../core/compatibility
    cd {{harness}} && uv run python -m reference_harness.sql_lint ../core/compatibility

# Each diagnostic's own tests live in the harness suite, so `harness-test-dbfree`
# owns them and this recipe stays one operation over one subject: running the
# diagnostics against the canonical inputs they govern.
[metadata("runtime:fast")]
[doc("Every language-contract diagnostic against the real core spec and corpus.")]
core-check-contract-tools:
    cd {{harness}} && uv run python -m reference_harness.case_identity_check ../core/compatibility
    cd {{harness}} && uv run python -m reference_harness.slice_inspect --check-all ../core/spec ../core/compatibility
    cd {{harness}} && uv run python -m reference_harness.case_format_vocab_check ../core/spec
    cd {{harness}} && uv run python -m reference_harness.neutral_type_vocab_check ../core/spec
    cd {{harness}} && uv run python -m reference_harness.descriptor_contract_check ../core/compatibility
    cd {{harness}} && uv run python -m reference_harness.retired_vocab_check ..
    cd {{harness}} && uv run python -m reference_harness.canonical_spelling_check ../core/compatibility

[metadata("runtime:fast")]
[doc("Cross-layout descriptor and case twins have equal logical models and observations.")]
core-check-twin-layouts:
    cd {{harness}} && uv run python -m reference_harness.twin_layout_check ../core/compatibility

[metadata("runtime:fast")]
[doc("Streamed batch-size case twins state one read at every page size.")]
core-check-batch-size-twins:
    cd {{harness}} && uv run python -m reference_harness.batch_size_twin_check ../core/compatibility

[metadata("runtime:fast")]
[doc("Language binding claims and required topology declarations are valid.")]
core-check-language-spec:
    cd {{harness}} && uv run python -m reference_harness.language_spec_validate ..

[metadata("runtime:fast")]
[doc("Each binding's API conformance partition places every claimed case and exercises what it owes.")]
core-check-api-conformance-partitions:
    cd {{harness}} && uv run python -m reference_harness.api_conformance_partition_check ..

[metadata("runtime:fast")]
[doc("Inspect one canonical slice using the claims, module DAG, and compatibility corpus.")]
core-show-slice slice:
    cd {{harness}} && uv run python -m reference_harness.slice_inspect ../core/spec ../core/compatibility {{slice}}

[metadata("runtime:fast")]
[doc("Validate one root-relative language-spec path, drafted or complete, against the template.")]
core-show-language-spec language_spec:
    cd {{harness}} && uv run python -m reference_harness.language_spec_validate ../{{language_spec}} ../core/spec

# ===========================================================================
# Harness: the reference harness's own code health and its test suite, which
# runs the compatibility corpus as the executable oracle.
# ===========================================================================

[doc("Every harness check that needs no live database.")]
harness-check-dbfree: harness-check-database-access harness-format-check harness-lint harness-typecheck harness-check-lock harness-audit-dependencies harness-test-dbfree

[doc("Every harness check that needs a live database (Docker).")]
harness-check-db: harness-test-db

[metadata("runtime:medium", "scheduling:dbfree")]
[doc("Every harness test whose fixture closure reaches no database provider.")]
harness-test-dbfree:
    cd {{harness}} && uv run pytest -m dbfree -n auto

[metadata("runtime:slow", "scheduling:db")]
[doc("The compatibility corpus against every selected provider (Testcontainers; Docker).")]
harness-test-db:
    cd {{harness}} && uv run pytest -m db -n 4

# A focused selector for iterating on the language-contract diagnostics, and
# deliberately no gate's dependency: it cuts across the scheduling partition, so
# an aggregate composing it would run these tests a second time.
[metadata("runtime:medium")]
[doc("Focused: the language-contract diagnostics' own tests.")]
harness-test-contract-tools:
    cd {{harness}} && uv run pytest tests/contract_tools

# A focused selector for iterating on the accepted Object Query read oracle, and
# deliberately no gate's dependency for the opposite reason to the one above: every
# test it selects is `dbfree`, so an aggregate composing it would run them a second
# time inside `harness-test-dbfree`.
[metadata("runtime:fast")]
[doc("Focused: the accepted Object Query read oracle's own tests.")]
harness-test-oracle:
    cd {{harness}} && uv run pytest tests/oracle

# A focused selector for iterating on Unit Work Scenario grading, no gate's
# dependency for the same reason as the one above: every test it selects is
# `dbfree`.
[metadata("runtime:fast")]
[doc("Focused: the Unit Work Scenario package's own tests.")]
harness-test-unit-work-scenario:
    cd {{harness}} && uv run pytest tests/unit_work_scenario

# A scheduling class is only as honest as the restriction on the resource that
# defines it: an item acquiring a provider outside the designated fixture would
# be classified `dbfree` and would still pass on a host with Docker.
[metadata("runtime:fast")]
[doc("Live database access in the harness suite goes through the designated fixture.")]
harness-check-database-access:
    cd {{harness}} && uv run python -m reference_harness.check_database_access

[metadata("runtime:fast")]
[doc("Harness formatting is deterministic and already applied.")]
harness-format-check:
    cd {{harness}} && uv run ruff format --check .

[metadata("runtime:fast")]
[doc("Ruff lint rules over the harness.")]
harness-lint:
    cd {{harness}} && uv run ruff check .

[metadata("runtime:fast")]
[doc("Duplicated-code scan over the harness source.")]
harness-lint-duplication:
    pnpm exec jscpd --config {{harness}}/.jscpd.json

[metadata("runtime:fast")]
[doc("Typecheck the harness with basedpyright.")]
harness-typecheck:
    cd {{harness}} && uv run basedpyright

[metadata("runtime:fast")]
[doc("The committed harness lockfile agrees with the declared dependencies.")]
harness-check-lock:
    cd {{harness}} && uv lock --check

[metadata("runtime:fast")]
[doc("Harness dependency declarations match its imports, and every development dependency is used.")]
harness-audit-dependencies:
    cd {{harness}} && uv run deptry src
    cd {{harness}} && uv run python -m reference_harness.dev_dependency_inventory . ..

[metadata("runtime:fast")]
[doc("Format the harness in place (rewrites tracked sources).")]
harness-format:
    cd {{harness}} && uv run ruff format .

# ===========================================================================
# Infrastructure: the TypeScript CDK packages under infra/, one pnpm workspace
# sharing the root lockfile. Every command runs workspace-wide, so a provider
# package added beside infra/aws is covered without a change here, and every
# body runs under `infra_isolated`. The tools and thresholds are the workspace's
# own configuration files.
# ===========================================================================

[doc("Every blocking check over the infrastructure workspace.")]
infra-check: infra-check-dbfree

[doc("Every infrastructure check; none needs a database or an AWS account.")]
infra-check-dbfree: infra-format-check infra-lint infra-typecheck infra-check-dead-code infra-check-imports infra-check-sources infra-check-generated infra-check-lock infra-audit infra-audit-dependencies infra-check-assembly infra-coverage-diff

[metadata("runtime:medium", "scheduling:dbfree")]
[doc("Every infrastructure test, measuring every authored source's coverage.")]
infra-test-dbfree:
    cd {{infra}} && {{infra_isolated}} pnpm exec vitest run --project dbfree --coverage

# Both prerequisites are soundness conditions, as for the Python scope's: an
# authored source outside git, or outside the coverage inventory, would score no
# changed line at all.
[metadata("runtime:medium")]
[doc("Every changed infrastructure line is covered.")]
infra-coverage-diff: infra-test-dbfree infra-check-sources
    cd {{infra}} && {{infra_isolated}} uv run --project ../{{harness}} diff-cover coverage/lcov.info --compare-branch origin/main --fail-under 100

[metadata("runtime:fast")]
[doc("Infrastructure formatting is deterministic and already applied.")]
infra-format-check:
    cd {{infra}} && {{infra_isolated}} pnpm exec prettier --check .

[metadata("runtime:fast")]
[doc("Type-aware ESLint over the infrastructure workspace, complexity ceiling included.")]
infra-lint:
    cd {{infra}} && {{infra_isolated}} pnpm exec eslint --max-warnings 0 .

[metadata("runtime:fast")]
[doc("Duplicated-code scan over the infrastructure workspace.")]
infra-lint-duplication:
    {{infra_isolated}} pnpm exec jscpd --config {{infra}}/.jscpd.json

[metadata("runtime:fast")]
[doc("Strict TypeScript over every infrastructure source, tool, and test.")]
infra-typecheck:
    cd {{infra}} && {{infra_isolated}} pnpm exec tsc --noEmit -p tsconfig.json

[metadata("runtime:fast")]
[doc("No unused file, export, or dependency, and no import of an undeclared package.")]
infra-check-dead-code:
    cd {{infra}} && {{infra_isolated}} pnpm exec knip --directory .. --config infra/knip.jsonc --workspace ./infra --workspace './infra/*'

[metadata("runtime:fast")]
[doc("Every infrastructure import keeps to the allowed dependencies and boundaries.")]
infra-check-imports:
    cd {{infra}} && {{infra_isolated}} pnpm exec depcruise --config .dependency-cruiser.json .

[metadata("runtime:fast")]
[doc("Every authored infrastructure source is tracked, type-checked, and tested or measured.")]
infra-check-sources:
    cd {{infra}} && {{infra_isolated}} node tools/check-sources.ts

[metadata("runtime:fast")]
[doc("Every type derived from an infrastructure schema is current.")]
infra-check-generated:
    cd {{infra}} && {{infra_isolated}} node tools/check-generated.ts

[metadata("runtime:fast")]
[doc("The shared pnpm lockfile agrees with every workspace manifest.")]
infra-check-lock:
    {{infra_isolated}} pnpm install --frozen-lockfile --lockfile-only

[metadata("runtime:fast")]
[doc("No known advisory reaches an infrastructure dependency, development ones included, beyond a reviewed exception.")]
infra-audit:
    cd {{infra}} && {{infra_isolated}} node tools/audit.ts

[metadata("runtime:fast")]
[doc("Every infrastructure dependency is pinned exactly, once, in the workspace catalog.")]
infra-audit-dependencies:
    cd {{infra}} && {{infra_isolated}} node tools/audit-dependencies.ts

[metadata("runtime:medium")]
[doc("Compile every provider package, then synthesize it from compiled output in an isolated environment.")]
infra-build:
    cd {{infra}} && {{infra_isolated}} node tools/build.ts

[metadata("runtime:medium")]
[doc("Every synthesized cloud assembly is complete and needed no uncommitted context.")]
infra-check-assembly: infra-build
    cd {{infra}} && {{infra_isolated}} node tools/check-assembly.ts

[metadata("runtime:fast")]
[doc("Format the infrastructure workspace in place (rewrites tracked sources).")]
infra-format:
    cd {{infra}} && {{infra_isolated}} pnpm exec prettier --write .

# ===========================================================================
# Language: Python. The uv workspace lives under languages/python/packages/*;
# these fan out into it via uv. Recipe names are pinned by
# languages/python/pyproject.toml and package metadata.
# ===========================================================================

[doc("Merge gate over the Python implementation: every check a change confined to it can fail, less the cost and cloud classes and the build variants.")]
python-check: python-check-dbfree python-check-db python-check-coverage python-check-shared

[doc("Complete gate over the Python implementation: its merge gate plus the cost and cloud classes and the build variants CI also runs.")]
python-check-all: python-check python-check-cost python-check-cloud python-check-variants

[doc("Checks outside Python's class aggregates that a change confined to it can fail.")]
python-check-shared: check-gates lint-markdown core-check-language-spec core-check-contract-tools core-check-api-conformance-partitions python-lint-duplication harness-test-dbfree

[doc("Every merge-gating Python check that needs no live database.")]
python-check-dbfree: python-check-static python-check-imports python-test-dbfree

[doc("Every merge-gating Python check that needs a live database (Docker).")]
python-check-db shard="1/1": (python-test-db shard)

[doc("Every Python check needing an interpreter no other test shares, or the committed cost evidence.")]
python-check-cost shard="1/1": python-check-instrument-access python-check-evidence (python-test-cost shard)

[doc("Every Python check needing resources a provider hosts (CI only; credentials).")]
python-check-cloud: python-test-cloud

[doc("Every Python build variant.")]
python-check-variants: python-test-dbfree-pydantic-floor python-test-dbfree-psycopg-c python-test-db-psycopg-c

[doc("Independent Python source, packaging, and dependency validation.")]
python-check-static: python-format-check python-lint python-typecheck python-check-database-access python-check-cloud-access python-check-dead-code python-check-distribution-metadata python-check-lock python-audit python-audit-dependencies

[doc("Changed-line coverage and the source boundaries its exemptions require.")]
python-check-coverage: python-check-imports python-coverage-diff

[metadata("runtime:slow", "scheduling:dbfree")]
[doc("Every Python test whose fixture closure reaches no database, plus branch coverage.")]
python-test-dbfree:
    cd {{python}} && rm -rf {{python_coverage}}/dbfree && COVERAGE_FILE={{python_coverage}}/dbfree/$({{tree_id}}) uv run pytest -m dbfree -n auto --cov --cov-branch --cov-report=term-missing --cov-fail-under=95

# A fixed worker count rather than one per core: each worker provisions a
# Postgres container of its own, so what bounds the count is containers a host
# can start at once, not cores. `loadgroup` keeps every test of one
# `xdist_group` on one worker, so the replication proofs share the one
# primary/standby pair that worker opens; ungrouped tests distribute as `load`.
# `test_scheduling_partition.py` reads that selection and distribution from the end
# of this line, so the coverage options arrive through the environment, ahead of
# any a caller set there.
[metadata("runtime:slow", "scheduling:db")]
[doc("Every Python test whose fixture closure reaches a database (Testcontainers; Docker), plus branch coverage.")]
python-test-db shard="1/1":
    cd {{python}} && rm -rf {{python_coverage}}/db && COVERAGE_FILE={{python_coverage}}/db/$({{tree_id}}) PYTEST_ADDOPTS="--cov --cov-branch --cov-report= ${PYTEST_ADDOPTS:-}" uv run pytest -m db -n 4 --dist loadgroup --db-shard {{shard}}

# No coverage here. Every reading is taken in a child interpreter the parent does
# not trace, so what this selects contributes nothing to a coverage report; the
# production lines these measurements drive are covered by the suites grading
# their behavior, which the `dbfree` and `db` classes own.
# `shard` is CI's: each cell of the job's shard matrix runs one I/N of the class,
# and the cells together are the one run the class command owns
# (core/spec/language-testing.md §9). The default is the whole class.
[metadata("runtime:slow", "scheduling:cost")]
[doc("Every Python test reading the whole interpreter, each in one of its own, or the committed cost evidence.")]
python-test-cost shard="1/1":
    cd {{python}} && uv run pytest -m cost -n auto --shard {{shard}}

# One process, because the suite holds one lock on the shared environment for
# its whole run. `PARALLAX_CLOUD_PROVIDERS` names the providers a CI cell runs;
# unset, no cloud test is selected, so the run collects nothing and pytest's own
# no-tests status fails it rather than passing it.
[metadata("runtime:slow", "scheduling:cloud")]
[doc("Every Python test whose fixture closure reaches a provider-hosted environment.")]
python-test-cloud:
    cd {{python}} && uv run pytest -m cloud

# `--with` overlays the declared floor onto the workspace resolution for one run and
# leaves the lock alone, so the class command grades the parity corpus on the locked
# release and this grades it on the other end of the supported range.
[metadata("runtime:medium", "scheduling:dbfree", "variant:pydantic-floor")]
[doc("Variant: the Pydantic parity corpus on the declared floor rather than the locked release.")]
python-test-dbfree-pydantic-floor:
    cd {{python}} && uv run --with 'pydantic=={{pydantic_floor}}' pytest -m dbfree tests/unit/core/entity/test_pydantic_parity.py

# psycopg's C build is compiled against the host's own libpq, which is why it is an
# overlay rather than a locked dependency, at exactly the locked psycopg release it
# must match. `PSYCOPG_IMPL` makes psycopg refuse to start rather than quietly fall
# back to the binary build. Each command selects the tests of what the build's own
# transformer calls, since that is what differs between the two builds.
[metadata("runtime:medium", "scheduling:dbfree", "variant:psycopg-c")]
[doc("Variant: what psycopg's transformer calls without a database, under its C build (system libpq).")]
python-test-dbfree-psycopg-c:
    cd {{python}} && PSYCOPG_IMPL=c uv run --with "psycopg-c==$(uv run python -c 'import psycopg; print(psycopg.__version__)')" python -m pytest -m dbfree tests/unit/postgres/test_postgres_compiled_loaders.py tests/provider_contract/test_postgres_compiled_loaders.py

[metadata("runtime:medium", "scheduling:db", "variant:psycopg-c")]
[doc("Variant: what psycopg's transformer calls on a live database, under its C build (Docker; system libpq).")]
python-test-db-psycopg-c:
    cd {{python}} && PSYCOPG_IMPL=c uv run --with "psycopg-c==$(uv run python -c 'import psycopg; print(psycopg.__version__)')" python -m pytest -m db tests/provider_contract/test_postgres_compiled_loaders.py tests/provider_contract/test_postgres_timestamp_delivery.py tests/provider_contract/test_postgres_open_bound_bind.py

# The six semantic surfaces are focused selectors for iteration, and deliberately
# no gate's dependencies: each cuts across the scheduling partition, so an
# aggregate composing one would run part of it a second time.
[metadata("runtime:slow")]
[doc("Focused: internal seams, diagnostics, and failure modes.")]
python-test-unit:
    cd {{python}} && uv run pytest tests/unit

[metadata("runtime:slow")]
[doc("Focused: the compatibility corpus — compile sweep, rejection sweep, run sweep (Docker).")]
python-test-compatibility:
    cd {{python}} && uv run pytest tests/compatibility

[metadata("runtime:slow")]
[doc("Focused: the API Conformance Suite, the Usage Guide, and the public-API snapshot (Docker).")]
python-test-api:
    cd {{python}} && uv run pytest tests/api

[metadata("runtime:fast")]
[doc("Focused: the pure m-dialect strategy — SQL spelling, quoting, error categories.")]
python-test-dialect:
    cd {{python}} && uv run pytest tests/dialect

[metadata("runtime:medium")]
[doc("Focused: the provider/matrix contract and the psycopg adapter smokes (Docker).")]
python-test-provider-contract:
    cd {{python}} && uv run pytest tests/provider_contract

[metadata("runtime:medium")]
[doc("Focused: built-wheel content and the clean-venv install topologies.")]
python-test-distribution:
    cd {{python}} && uv run pytest tests/distribution

# One subject of the provider surface, selected alone while iterating on the
# standby proofs; `python-test-db` runs them.
[metadata("runtime:medium")]
[doc("Focused: what a reader route observes on a real streaming standby (Docker).")]
python-test-replication:
    cd {{python}} && uv run pytest tests/provider_contract/replication

# Like the focused selectors above it this belongs to no aggregate, and for a
# different reason: a `report` passes no judgement, so no number it prints can
# fail a merge. That is deliberate — nothing in this repository is enforced
# against elapsed time, and every CI job runs the floating `ubuntu-latest` label.
[metadata("runtime:medium")]
[doc("Complete Snapshot delivery Budget Contract portfolio and geometry read families on every supported CPython minor, as one Cost Report Envelope.")]
python-report-snapshot-delivery:
    cd {{python}} && uv run python tools/snapshot_delivery_overhead.py

[metadata("runtime:medium")]
[doc("Structural write evidence: keyed writes through driver serialization, the public Wire insert, and model preparation, on every supported CPython minor.")]
python-report-write-lowering:
    cd {{python}} && uv run python tools/write_lowering_overhead.py

[metadata("runtime:medium")]
[doc("Typed predicate binding and cold planning, and scalar collection encoding and decoding, on every supported CPython minor.")]
python-report-feature-boundary:
    cd {{python}} && uv run python tools/feature_boundary_overhead.py

[metadata("runtime:medium")]
[doc("Fail-late collection of every quantitative Python cost report.")]
python-report-cost:
    cd {{python}} && uv run python tools/cost_report.py --out reports/

# Reads the data the class commands left rather than depending on them: it spans
# two classes, so no class aggregate can hold it, and CI's classes run as other
# jobs, whose data it downloads into the same layout. Run alone it grades the
# last run of this very tree. A class that left no data for this tree costs its
# lines their coverage, and no class having left any leaves nothing to combine, so
# a missing input fails the gate rather than passing it.
#
# Both prerequisites are soundness conditions, not merely file dependencies.
# diff-cover derives its line inventory from git, so an untracked production
# module scores zero changed lines and `--fail-under 100` passes vacuously over
# whatever was tracked.
# The Cython sources are the one declared exemption, named in the configuration
# this reads, and `python-check-native-sources` is what keeps that list exact.
[metadata("runtime:fast")]
[doc("Every changed product line is covered by a database-free or database test.")]
python-coverage-diff: python-check-untracked-sources python-check-native-sources
    cd {{python}} && uv run coverage combine --keep --data-file={{python_coverage}}/merged {{python_coverage}}/*/$({{tree_id}})
    cd {{python}} && uv run coverage xml --data-file={{python_coverage}}/merged -o coverage.xml
    cd {{python}} && uv run diff-cover coverage.xml --compare-branch origin/main --fail-under 100 --config-file pyproject.toml

[metadata("runtime:fast")]
[doc("Python formatting is deterministic and already applied.")]
python-format-check:
    cd {{python}} && uv run ruff format --check .

[metadata("runtime:fast")]
[doc("Ruff lint rules over the Python workspace, and cython-lint over its Cython sources.")]
python-lint:
    cd {{python}} && uv run ruff check . && uv run cython-lint packages

[metadata("runtime:fast")]
[doc("Duplicated-code scan over the Python distributions' sources and tools.")]
python-lint-duplication:
    pnpm exec jscpd --config {{python}}/.jscpd.json

[metadata("runtime:fast")]
[doc("Typecheck the Python workspace with Pyright in strict mode.")]
python-typecheck:
    cd {{python}} && uv run pyright

# `check_scope_ownership.py` is a prerequisite rather than a neighbour, because
# lint-imports can only judge the files a declared scope covers: a production
# module outside every §7 scope passes it by never being examined. `check_dag_sync.py`
# generates the contracts lint-imports reads. lint-imports cannot parse a Cython
# source at all, so `check_native_sources.py` confines every one to the adapter
# scope that owns the compiled loaders.
[metadata("runtime:fast")]
[doc("Every production import stays inside the generated dependency closure.")]
python-check-imports: python-check-dag-sync python-check-scope-ownership python-check-native-sources
    cd {{python}} && uv run lint-imports

[metadata("runtime:fast")]
[doc("The generated import-linter contracts agree with modules.md and spec/python.md §7.")]
python-check-dag-sync:
    cd {{python}} && uv run python tools/check_dag_sync.py

[metadata("runtime:fast")]
[doc("Every production file resolves to exactly one most-specific §7 scope.")]
python-check-scope-ownership:
    cd {{python}} && uv run python tools/check_scope_ownership.py

[metadata("runtime:fast")]
[doc("Every Cython source stays in the adapter package and is a named diff-coverage exemption.")]
python-check-native-sources:
    cd {{python}} && uv run python tools/check_native_sources.py

[metadata("runtime:fast")]
[doc("No production or test source exists on disk but outside git.")]
python-check-untracked-sources:
    cd {{python}} && uv run python tools/check_untracked_sources.py

# A scheduling class is only as honest as the restriction on the resource that
# defines it: an item acquiring a database outside the designated fixture would
# be classified `dbfree` and would still pass on a host with Docker.
[metadata("runtime:fast")]
[doc("Live database access in the Python suite goes through the designated fixtures.")]
python-check-database-access:
    cd {{python}} && uv run python tools/check_resource_access.py --class db

# The same soundness condition for the provider-hosted class: an item reaching
# the provider outside its fixture would be classified `dbfree`, and fail only
# where credentials happen to be missing.
[metadata("runtime:fast")]
[doc("Provider-hosted access in the Python suite goes through the designated fixture.")]
python-check-cloud-access:
    cd {{python}} && uv run python tools/check_resource_access.py --class cloud

# The same soundness condition one class over: an item reading the whole
# interpreter without acquiring one of its own would be classified `dbfree`, and
# would still pass — against a heap the rest of the suite decided the size of.
[metadata("runtime:fast")]
[doc("Whole-interpreter readings in the Python suite go through the designated boundary, and committed cost evidence through its fixture.")]
python-check-instrument-access:
    cd {{python}} && uv run python tools/check_instrument_access.py

# A change to an input a recorded digest covers fails here until the evidence is
# retaken. Drift that leaves the capture evidence is printed as an advisory and
# blocks nothing.
[metadata("runtime:fast")]
[doc("The committed canonical cost capture is valid, current evidence for the inspected checkout.")]
python-check-evidence:
    cd {{python}} && uv run python tools/cost_report.py --verify evidence/cost/current/portfolio.json

[metadata("runtime:fast")]
[doc("Dead-code scan over the Python workspace.")]
python-check-dead-code:
    cd {{python}} && uv run vulture

[metadata("runtime:fast")]
[doc("Build every workspace distribution into languages/python/dist.")]
python-build:
    cd {{python}} && uv build --all-packages -o dist

[metadata("runtime:fast")]
[doc("Built distributions carry renderable, well-formed packaging metadata.")]
python-check-distribution-metadata: python-build
    cd {{python}} && uv run twine check dist/*

[metadata("runtime:fast")]
[doc("The committed lockfile agrees with the declared dependencies.")]
python-check-lock:
    cd {{python}} && uv lock --check

[metadata("runtime:fast")]
[doc("Every distribution's dependency declarations match its imports, and every development dependency is used.")]
python-audit-dependencies:
    cd {{python}} && uv run python tools/audit_dependencies.py

[metadata("runtime:fast")]
[doc("Audit the locked dependency set for known vulnerabilities.")]
python-audit:
    cd {{python}} && uv run pip-audit

[metadata("runtime:fast")]
[doc("Format the Python workspace in place (rewrites tracked sources).")]
python-format:
    cd {{python}} && uv run ruff format .

# ===========================================================================
# Language: Rust. The Cargo workspace lives under languages/rust; these fan out
# into it via cargo, on the toolchain languages/rust/rust-toolchain.toml pins.
# ===========================================================================

[doc("Merge gate over the Rust implementation: every check a change confined to it can fail, less the build variants.")]
rust-check: rust-check-dbfree rust-check-db rust-check-coverage rust-check-shared

[doc("Complete gate over the Rust implementation: its merge gate plus the build variants CI also runs.")]
rust-check-all: rust-check rust-check-variants

[doc("Checks outside Rust's class aggregates that a change confined to it can fail.")]
rust-check-shared: check-gates lint-markdown core-check-language-spec core-check-contract-tools core-check-api-conformance-partitions rust-lint-duplication harness-test-dbfree

[doc("Every merge-gating Rust check that needs no live database.")]
rust-check-dbfree: rust-check-static rust-test-dbfree

[doc("Every merge-gating Rust check that needs a live database (Docker).")]
rust-check-db: rust-test-db

[doc("Every Rust build variant.")]
rust-check-variants: rust-test-dbfree-arbitrary-precision rust-test-dbfree-log-bridge rust-test-db-log-bridge rust-lint-feature-powerset

[doc("Independent Rust source, dependency, and documentation validation.")]
rust-check-static: rust-format-check rust-lint rust-check-dependency-floor rust-check-topology rust-check-database-access rust-check-guide rust-check-toolchain rust-check-rustdoc rust-check-public-api rust-check-lock rust-audit

[doc("Changed-line coverage, the line floor, and the source inventory they rely on.")]
rust-check-coverage: rust-coverage-diff

# Each class runs the shared build, keeps what its own tests measured in a directory
# of its own, and reports that with the profiles the build kept, so the two can run at
# once and a run that compiles nothing reports what one that compiles everything does.
# The documentation examples are a selection nextest cannot run, so they are the
# second step the testing contract admits, and measuring them would need a nightly.
# The line floor is graded once both classes have measured, by the coverage gate.
[metadata("runtime:medium", "scheduling:dbfree")]
[doc("Every Rust test of the default build that reaches no database, measuring the production crates' coverage, then the documentation examples.")]
rust-test-dbfree:
    cd {{rust}} && rm -rf {{rust_coverage}}/dbfree target/coverage-dbfree && mkdir -p {{rust_coverage}}/dbfree && cargo xtask prepare-coverage-build {{rust_coverage_build}}
    cd {{rust}} && {{rust_coverage_environment}} CARGO_LLVM_COV_TARGET_DIR=target/coverage-dbfree cargo llvm-cov nextest --profile dbfree --locked --no-report
    cd {{rust}} && find {{rust_coverage_build}} -name '*.profraw' -exec ln {} target/coverage-dbfree \;
    cd {{rust}} && {{rust_coverage_environment}} CARGO_LLVM_COV_TARGET_DIR=target/coverage-dbfree cargo llvm-cov report --ignore-filename-regex '{{rust_unreported}}' --lcov --output-path {{rust_coverage}}/dbfree/$({{rust_tree_id}}).lcov
    cd {{rust}} && cargo test --doc --workspace --locked

# The fixture crate finds or starts the shared server itself.
[metadata("runtime:slow", "scheduling:db")]
[doc("Every Rust test of the default build that reaches a database (Docker), measuring the production crates' coverage.")]
rust-test-db:
    cd {{rust}} && rm -rf {{rust_coverage}}/db target/coverage-db && mkdir -p {{rust_coverage}}/db && cargo xtask prepare-coverage-build {{rust_coverage_build}}
    cd {{rust}} && CARGO_TARGET_DIR=target/db {{rust_coverage_environment}} CARGO_LLVM_COV_TARGET_DIR=target/coverage-db cargo llvm-cov nextest --profile db --locked --no-report
    cd {{rust}} && find {{rust_coverage_build}} -name '*.profraw' -exec ln {} target/coverage-db \;
    cd {{rust}} && CARGO_TARGET_DIR=target/db {{rust_coverage_environment}} CARGO_LLVM_COV_TARGET_DIR=target/coverage-db cargo llvm-cov report --ignore-filename-regex '{{rust_unreported}}' --lcov --output-path {{rust_coverage}}/db/$({{rust_tree_id}}).lcov

# Cargo unifies a feature across an application's graph, so each test variant forwards one
# through a feature of the test packages and builds into a target directory of its own,
# where it cannot change what the class commands build. The directory is absolute
# because trybuild reads it from the package directory it runs in.
[metadata("runtime:medium", "scheduling:dbfree", "variant:arbitrary-precision")]
[doc("Variant: every database-free Rust test with serde_json's arbitrary_precision feature on.")]
rust-test-dbfree-arbitrary-precision:
    cd {{rust}} && CARGO_TARGET_DIR="$(pwd)/target/dbfree-arbitrary-precision" cargo nextest run --profile dbfree --locked --features parallax-test-unit-dbfree/arbitrary-precision,parallax-test-api-dbfree/arbitrary-precision

[metadata("runtime:medium", "scheduling:dbfree", "variant:log-bridge")]
[doc("Variant: the database-free Rust telemetry tests with parallax-telemetry's log feature on.")]
rust-test-dbfree-log-bridge:
    cd {{rust}} && CARGO_TARGET_DIR="$(pwd)/target/dbfree-log-bridge" cargo nextest run --profile dbfree --locked --package parallax-test-unit-dbfree --features parallax-test-unit-dbfree/log-bridge --filterset 'binary(/^telemetry/)'

[metadata("runtime:medium", "scheduling:db", "variant:log-bridge")]
[doc("Variant: the Rust telemetry tests that reach a database with parallax-telemetry's log feature on (Docker).")]
rust-test-db-log-bridge:
    cd {{rust}} && CARGO_TARGET_DIR="$(pwd)/target/db-log-bridge" cargo nextest run --profile db --locked --package parallax-test-api-db --features parallax-test-api-db/log-bridge --filterset 'binary(/^telemetry/)'

# Each crate is linted alone under every combination of its features, so code
# that compiles only beside another feature, or only without one, fails here
# rather than in an application.
[metadata("runtime:medium", "variant:feature-powerset")]
[doc("Variant: Clippy over every Rust crate under every combination of its features, warnings denied.")]
rust-lint-feature-powerset:
    cd {{rust}} && CARGO_TARGET_DIR=target/feature-powerset cargo hack clippy --feature-powerset --workspace --all-targets --locked -- -D warnings

# The six semantic surfaces are focused selectors for iteration, and deliberately
# no gate's dependencies: each cuts across the scheduling partition, so an
# aggregate composing one would run part of it a second time.
[metadata("runtime:medium")]
[doc("Focused: internal behavior, including the tests compiled into each crate.")]
rust-test-unit:
    cd {{rust}} && cargo xtask test-surface tests/unit

[metadata("runtime:medium")]
[doc("Focused: the compatibility corpus.")]
rust-test-compatibility:
    cd {{rust}} && cargo xtask test-surface tests/compatibility

[metadata("runtime:medium")]
[doc("Focused: the idiomatic public API.")]
rust-test-api:
    cd {{rust}} && cargo xtask test-surface tests/api

[metadata("runtime:medium")]
[doc("Focused: the pure m-dialect strategy.")]
rust-test-dialect:
    cd {{rust}} && cargo xtask test-surface tests/dialect

[metadata("runtime:medium")]
[doc("Focused: the database provider contract.")]
rust-test-provider-contract:
    cd {{rust}} && cargo xtask test-surface tests/provider_contract

[metadata("runtime:medium")]
[doc("Focused: shipped and installed output.")]
rust-test-distribution:
    cd {{rust}} && cargo xtask test-surface tests/distribution

# Reads the reports the class commands left rather than depending on them, as
# python-coverage-diff does: in CI each class runs as another job, whose report
# lands in a directory of its own under the same root. Only the reports named for
# this tree count, and the floor names both, so a missing or stale one fails the
# gate rather than passing it. The untracked-source check is a soundness
# condition: diff-cover takes its line inventory from git.
[metadata("runtime:fast")]
[doc("Every changed production line is covered by a test, and the production crates' line coverage holds its floor.")]
rust-coverage-diff: rust-check-untracked-sources
    cd {{rust}} && tree=$({{rust_tree_id}}) && cargo xtask coverage-floor 95 {{rust_coverage}}/dbfree/$tree.lcov {{rust_coverage}}/db/$tree.lcov
    cd {{rust}} && uv run --project ../../{{harness}} diff-cover {{rust_coverage}}/*/$({{rust_tree_id}}).lcov --compare-branch origin/main --fail-under 100

[metadata("runtime:fast")]
[doc("Rust formatting is deterministic and already applied.")]
rust-format-check:
    cd {{rust}} && cargo fmt --all --check

[metadata("runtime:medium")]
[doc("Clippy over every Rust target, compiler warnings, unused dependencies, and the branch-count and nesting ceilings included, then over each crate declaring features with them off.")]
rust-lint:
    cd {{rust}} && cargo clippy --workspace --all-targets --locked -- -D warnings
    cd {{rust}} && for crate in {{rust_feature_crates}}; do cargo clippy --package "$crate" --no-default-features --all-targets --locked -- -D warnings || exit 1; done

# Only a nightly resolves direct dependencies to their lowest admitted versions.
# It resolves a copy of the workspace as it stands on disk, build output left
# out, under target/, so the committed lockfile stays as it is, and the pinned
# stable toolchain checks the copy. The copy holds every target Cargo discovers,
# tracked or not, and the archive is a file, so a path tar cannot copy fails the
# gate rather than leaving a partial tree.
[metadata("runtime:medium")]
[doc("The Rust workspace builds with each direct dependency at the lowest version its requirement admits.")]
rust-check-dependency-floor:
    cd {{rust}} && floor="$(pwd)/target/dependency-floor" && rm -rf "$floor/tree" "$floor/tree.tar" && mkdir -p "$floor/tree" && (cd ../.. && tar -cf "$floor/tree.tar" --exclude languages/rust/target --exclude languages/rust/reports languages/rust core/schemas) && tar -xf "$floor/tree.tar" -C "$floor/tree" && cd "$floor/tree/languages/rust" && cargo +{{rust_nightly}} generate-lockfile -Z direct-minimal-versions && CARGO_TARGET_DIR="$floor/target" cargo check --workspace --all-targets --all-features --locked

[metadata("runtime:fast")]
[doc("Duplicated-code scan over the Rust crates and tooling.")]
rust-lint-duplication:
    pnpm exec jscpd --config {{rust}}/.jscpd.json

[metadata("runtime:fast")]
[doc("The crates, their manifests and the test packages agree with spec/rust.md §7 and §8 and core's module graph.")]
rust-check-topology:
    cd {{rust}} && cargo xtask check-topology

[metadata("runtime:fast")]
[doc("Only the db fixture crate reaches the test server, and tests and conformance take their endpoints from it.")]
rust-check-database-access:
    cd {{rust}} && cargo xtask check-database-access

[metadata("runtime:fast")]
[doc("Every Rust example the usage guide shows is the code of a test that runs.")]
rust-check-guide:
    cd {{rust}} && cargo xtask check-guide

[metadata("runtime:fast")]
[doc("The pinned toolchain is a release of the workspace rust-version every member states.")]
rust-check-toolchain:
    cd {{rust}} && cargo xtask check-toolchain

[metadata("runtime:fast")]
[doc("No Rust source or manifest exists on disk but outside git.")]
rust-check-untracked-sources:
    cd {{rust}} && cargo xtask check-untracked-sources

[metadata("runtime:medium")]
[doc("The Rust documentation builds with warnings denied.")]
rust-check-rustdoc:
    cd {{rust}} && RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps --locked

# cargo-public-api reads rustdoc's JSON, which only a nightly writes, and resolves
# without `--locked`: the lockfile check runs first so the nightly finds nothing to
# rewrite. The crates directory, less the development-only crates, is the inventory:
# a production crate without a listing fails the diff, and a listing that names no
# production crate fails on its own. A listing is named for the crate it lists, and
# the API read lands under target/public-api/ by the same name. Blanket
# implementations are left out: they follow from each type's existence. Every
# feature is on, so the listing holds what each feature adds.
[metadata("runtime:medium")]
[doc("Each production crate's public API matches its committed listing under languages/rust/public-api.")]
rust-check-public-api: rust-check-lock
    cd {{rust}} && rm -rf target/public-api && mkdir -p target/public-api && production=$(ls crates | grep -vxF "$(printf '%s\n' {{rust_development_crates}})") && status=0 && for crate in $production; do cargo +{{rust_nightly}} public-api --package "$crate" --all-features --simplified --color never > "target/public-api/$crate.txt" && diff -u "public-api/$crate.txt" "target/public-api/$crate.txt" || status=1; done; for listing in public-api/*.txt; do echo "$production" | grep -qxF "$(basename "$listing" .txt)" || { echo "$listing lists no production crate" >&2; status=1; }; done; exit $status

[metadata("runtime:fast")]
[doc("The committed Cargo.lock agrees with the manifests.")]
rust-check-lock:
    cd {{rust}} && cargo metadata --locked --format-version 1 > /dev/null

[metadata("runtime:fast")]
[doc("No known advisory, refused licence, banned crate, or unknown source reaches the locked Rust dependencies.")]
rust-audit:
    cd {{rust}} && cargo deny --locked check

[metadata("runtime:fast")]
[doc("Format the Rust workspace in place (rewrites tracked sources).")]
rust-format:
    cd {{rust}} && cargo fmt --all
