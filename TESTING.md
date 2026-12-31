# Testing Parallax

## Workflow

1. While iterating, select the tests or execution command covering the change.
   Each target's testing map covers its placement and fixtures:
   [Python](languages/python/TESTING.md), [Rust](languages/rust/TESTING.md).
2. Before running an aggregate, inspect its execution owners with
   `just show-gates <command>`.
3. After a phase's last relevant change, run the merge gate its changes call
   for, directly:

   | The phase's changes | Its merge gate |
   |---|---|
   | confined to `languages/<language>/` | `just <language>-check` |
   | touch anything else: `core/`, the corpus, the harness, `infra/`, the justfile, CI, root documents | `just check` |

   Before calling the work merge-ready, run `just check` once. Report each
   result and any skipped database checks.
4. After a failure, fix and rerun the focused owner. Repeat the gate only after
   relevant changes.

A change to anything shared can break another language, which only
`just check` shows before CI.

The merge gates omit the `cost` and `cloud` classes and the
[build variants](#build-variants). CI owns them and the
complete aggregates, `just check-all` and `just <language>-check-all`; do not
run the complete, cost, cloud, or variant aggregates locally. The `cloud` class needs the
deployed AWS environment and credentials only CI's runner holds, and its
required `cloud-verdict` check fails, rather than passes, when that environment
is missing.
While changing memory instruments or a suite that reads a whole interpreter,
`just python-check-cost` is the focused iteration command for that work.

### Build variants

A build variant repeats what its base command validates under a build or a
resolution the base does not use: a class's tests with a dependency at its
declared floor, or a lint under every combination of a package's features. A
change can pass `just check` and fail a variant in CI, so a change that touches a
variant's subject, or tests that only its build compiles, runs that variant's
command by hand. `just show-gates check-variants` lists them, and
[the testing contract](core/spec/language-testing.md#build-variants) defines the
role.

## Finding a command

`just --list` is the command catalog. `just show-gates` renders the command
graph; add a command name to inspect its closure. The [justfile](justfile) owns
commands, execution ownership, and scheduling metadata. This document does not
maintain a second inventory.

Useful focused selectors include `just python-test-<surface>` for a Python
semantic surface, `just rust-test-<surface>` for a Rust one
([entrypoints](languages/rust/TESTING.md#entrypoints)), and
`just harness-test-contract-tools` for language-contract diagnostics. Select a
specific test module through that scope's test runner when the change is
narrower. A focused pass is not a merge-gate result.

[The testing contract](core/spec/language-testing.md) defines the command
grammar and scheduling rules. Its one exception to a class command's single
test-runner invocation is why `just rust-test-dbfree` also runs the Rust
documentation examples. `just check-gates` checks the graph, test layout,
runner configuration, cited command names, and actual CI execution coverage.

Nothing derives the checks a language's merge gate composes through
`<language>-check-shared`, such as `just python-check-shared`: a new check
outside a language's scope that reads its files joins that language's
`<language>-check-shared` in the same change.

## Quality exceptions

Tool configuration owns the complexity ceiling, the duplication threshold, and
the dependency rules. An exception records why a finding stays, and is
reviewed like code:

- A `# noqa: C901` covers one declaration, and only where decomposing it would
  obscure an exhaustive dispatcher, state machine, protocol, or similarly
  cohesive unit, or where every decomposition would add work to a per-row or
  per-value loop the cost instruments measure. Say why beside it unless the
  shape makes that evident; a cost-based exception always names its loop.
- A duplication ignore covers only generated or vendored code, or a repetition
  reviewed as required. A clone below the threshold is code review's to judge.
- A deptry exception names one package, gives a durable reason — a dynamic
  import, a plugin, a metadata use, or a packaging or runtime capability — and
  has a test exercising that use. A sibling that already installs a package is
  no reason to import it undeclared.

## Databases

Database-backed commands need a reachable Docker daemon. See
[Docker setup](README.md#developing-parallax) for alternative
runtimes. The Python fixture's `PARALLAX_REQUIRE_DB=1` mode turns a skipped
database into a failure; always report unavailable providers.

## CI and cost evidence

[ci.yml](.github/workflows/ci.yml) owns job names, matrices, and shard counts.
Its job union covers the complete required graph, including the cost class.
Event checks such as secret scanning and commit-message validation remain
native workflow steps.

Committed cost evidence is also checked for freshness by CI. A change to a
digested workload input can require a new capture even when the local merge
gate passes. [cost-report.yml](.github/workflows/cost-report.yml) owns automated
captures: the `cost-report` pull-request label, manual dispatch, and scheduled
runs. The Python [cost report tool](languages/python/tools/cost_report.py)
owns measurement and comparison; the
[event adapter](languages/python/tools/cost_report_adapter.py) owns request
pinning and artifact selection.

For a local capture use `just python-report-cost`. For a diagnostic subset,
run `uv run python tools/cost_report.py --help` from `languages/python`.
Diagnostic output is not a retained evidence envelope. Cost gates and
measurement budgets remain in their executable configuration.

## Measurement retention

Python cost captures live under
[`languages/python/evidence/cost/`](languages/python/evidence/cost/README.md).
Keep the canonical portfolio, comparison bases that checks still read, and
their provenance and collection and member durations. Archive nested setup,
workload and case timings with the raw run. The portfolio owns its member
envelopes, including the samples required to verify their counts and medians;
standalone member exports and generated summaries or comparisons are run
artifacts. Keep concise conclusions and measurement limits beside the evidence
instead of committing generated tables.

Raw campaign samples, profiles, and logs belong outside Git, such as
`~/.local/share/parallax/evidence/<ticket>/`, or in CI workflow artifacts.
Retained research summaries cite their raw archive and SHA-256 when needed to
judge their conclusions. Research evidence stays with its subject and follows
this rule; operational inputs such as shard weights and independent functional
oracles are not measurement reports.

Remove a superseded capture when its replacement lands, unless a check or an
active comparison still needs it. Preserve any unique conclusion and the
provenance needed to assess it. Local collector output belongs in the ignored
`languages/python/reports/` directory; only retained envelopes and their
supporting records move into the evidence directory.

## Local permissions

Tracked command permissions live in `.claude/settings.json`. Untracked local
overrides may contain obsolete names; prune those locally when necessary.
