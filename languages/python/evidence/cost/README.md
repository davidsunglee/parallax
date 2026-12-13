# Python cost evidence

The [current portfolio](current/portfolio.json) is the canonical complete capture
used by the cost verifier and the [memory gates](../../spec/memory-gates.yaml).
The [measurement retention rule](../../../../TESTING.md#measurement-retention)
owns what belongs in Git and how future runs are stored.

## Capture roles and provenance

| Capture | Role | Producing commit | Captured |
|---|---|---|---|
| [current](current/portfolio.json) | Current verification input and memory-gate basis | `4f625ae6ed19d423e446ce43b3ae80ab852cfa4f` | 2026-12-01 |

The current portfolio is one clean collection with no replacement adjustment:
three exact member matrices and 2,480 readings, with no collector failures,
member errors, or incomplete cells. It supersedes the November 16 capture
because renaming the stream keyword `batch_size` to `page_size` changed the
executable source of the Snapshot delivery live-read workload, which a digest
restatement cannot cover. [Conditions](current/conditions.json) record runtime
identities and source hashes. Snapshot delivery is authoritative under its
embedded Budget Contract; the other members have their own protocols and are
non-authoritative.

The original collection included two retired, ungated members. The raw
archive retains all 3,263 readings, including instance-state (a comparison
with a deleted implementation) and lifecycle overhead (no stable baseline).
[Durations](current/durations.json) retains the collection and all five
member spans so the elapsed time accounts for the whole run. The
[full timing log](https://github.com/davidsunglee/parallax/blob/8a3650c91f990c876d644810a36903c55b53adc4/languages/python/evidence/cost/current/durations.json)
includes nested diagnostics outside the measured windows.

The collection ran from 10:41:33 to 11:24:47 EST on December 1 (43m14s), from
a clean checkout. The host was a Mac17,4 (Apple M5, 10 cores, 32 GiB), macOS
27.2.1, with CPython 3.14.10 and 3.15.2 and PostgreSQL 18.6 for Snapshot
delivery. The dependency lock differs
from the outgoing capture's; among runtime dependencies it moves psycopg to
3.3.9, Pydantic to 2.14.4, and sqlglot to 30.33.0. Load average was not sampled
during this collection. Child checkpoints and complete-member envelopes were
saved atomically during collection; [durations](current/durations.json) retain
collection telemetry. Verification reports three `repeated-fanout` publication
timing advisories, seven streamed-memory scaling advisories, no first-result
timing advisory; against the outgoing gates it also reported the three
memory-gate advisories described below.

Snapshot delivery's workload digest, its live-read and materialization control
sources, and its reading instrument changed, as did the write-lowering control
source and both members' dependency lock, so `--compare --require-compatible`
refuses the pair; the movement below comes from a plain `--compare`. Every count
reading in every member is unchanged. The unchanged 1.10-headroom derivation
keeps all 410 memory-gate addresses: 144 ceilings rise, 159 fall, and 107 are
unchanged. Three fresh readings exceeded their outgoing ceilings: CPython 3.14
transient bytes of `txtime.target-replace.columns.typed`,
`txtime.target-replace.columns.wire`, and `txtime.target-patch.columns.wire`,
16,821–16,853 B/row against 16,752–16,788. This capture's rederivation raises
those ceilings by 10.4–10.5%, to 18,504–18,539.

Bisection attributed most of the target-write increase to acquisition span
handling in `99fd41a06` (+1,512 transient B/row on both runtimes for
`txtime.target-replace.columns.typed`). Transaction-time unchanged Wire writes
used 41% fewer transient bytes, mainly after `1c5734054`. Snapshot live and
first-result times fell by a median 40% and 51% respectively. The comparisons
cannot isolate host effects. See the
[detailed attribution](https://github.com/davidsunglee/parallax/blob/8a3650c91f990c876d644810a36903c55b53adc4/languages/python/evidence/cost/README.md#capture-roles-and-provenance)
for the diagnostic workloads, individual movements and limitations.

The raw collection and checkpoints are outside Git in
`~/.local/share/parallax/evidence/canonical-cost-4f625ae6e/final-canonical-cost-4f625ae6e.tar.gz`,
1,963 files, archive SHA-256
`8ea23e3a68a494cbbc31e7d789a4321c9c8d33fd477048e1059f5b4a68bd4d29`. The
collector and verification logs, outgoing capture and gates, comparisons,
gate-derivation scripts, the bisection diagnostics, and the scheduled
write-lowering captures of main read beside them are in
`final-canonical-cost-4f625ae6e-review/`, verified by `SHA256SUMS` (manifest
SHA-256 `3e587ba604260a4080e1236c7be11245940d9d0b8d52fb91003ff933cf07df0b`).
The collected portfolio SHA-256 was
`8c3799e05c34b1ea715c8b4d9128aefde19831b498ad4bfd88fcb23a9f6a6b95` and its
conditions SHA-256
`60cfc9f8eb2f3f75bb6150a81306d4ff3d5197529443c59df6a82d4448d739d4`; with the
retired members removed, the committed portfolio SHA-256 is
`52beff5a4eb65e7561e881989bd6551b89d2865919e05ec6f0c4179a5ba4c9bd` and
conditions SHA-256 is
`660e1bb87b628c210a6db6e9c14bcb91752ecfa2757bdf30f6d54780d4c4cf26`.
The retained durations SHA-256 is
`1e503126289406a0dc1ac665b5875a6977869f23e8a904a3ab2f1b21badc561f`. The full timing log's
SHA-256 is `1524e036248b8d63a0ffa803ede555767577bb34354617ecaf533a5b9bd48316`.

## Earlier observations

- The [November comparison and page-sharing study](https://github.com/davidsunglee/parallax/blob/8a3650c91f990c876d644810a36903c55b53adc4/languages/python/evidence/cost/README.md#november-7-comparison-with-its-outgoing-capture)
  found that page sharing substantially reduced repeated-fanout publication
  time and retained heap on both runtimes. A shared Wire page could peak
  higher because it holds its graph until the page ends. Early close retained
  nothing. The live comparison with SQLAlchemy describes one host and seed.
- [Paired CPython timings and archive checksums](https://github.com/davidsunglee/parallax/blob/8a3650c91f990c876d644810a36903c55b53adc4/languages/python/evidence/cost/README.md#paired-runtime-timing)
  show no general 3.15 speedup over 3.14. All read and guarded-write timing
  ranges crossed zero. The comparisons measured uncontended success paths.

## Method and interpretation

The executable workload manifests and reading instruments own workload levels,
matrix addresses, and measurement windows. Start with
[`cost_report.py`](../../tools/cost_report.py) and
[`workloads.py`](../../packages/parallax-conformance/src/parallax/conformance/workloads.py).
The [Budget Contract](../../spec/budget-contract.yaml) owns capture authority
and its sampling requirements. Workload digests identify each workload's
measured fixture sections and parsed model, not comments, formatting, or
fixture keys no workload reads; conditions identify the instruments. A workload
digest alone does not establish that two instruments are equivalent.

Isolated cell readers use a fresh child interpreter, `PYTHONHASHSEED=0`, three
warm-ups, and nine measured samples per cell. The value is the median; samples
inside the envelope allow the verifier to recompute it. Structural matrices run
on both supported minors, with scalar-type families on the newest alone.

Timing changes within 5% and byte changes within 3% are noise allowances in the
comparison tool; counts are exact. These allowances came from repeated quiet
write captures, not a confidence interval applicable to every host or workload.
Near-boundary changes are weak evidence. Comparisons pair matching subject,
runtime, window, workload, cell, and unit; missing cells and zero bases need to
be read alongside any delta. Use `--require-compatible` when compatibility must
be established before arithmetic. Even compatible captures are not automatically
isolated causal trials.

Retained checkpoints run separately from uninterrupted elapsed and high-water
windows, after 200 seam warm-ups. They measure newly reachable bytes at the named
production stage. Shared subtrees count once; checkpoints are not additive.
The high-water mark is a net rise over a window floor, not cumulative allocation.
Warmed shared class/model metadata already belongs to that floor.

Window boundaries matter. Keyed writes include the public verb through commit,
production bind adaptation, and driver serialization, but exclude the preceding
read and caller-authored inputs. Target writes include their own coverage read,
so their delta against observed writes cannot price target addressing alone.
Positional materialization starts after root execution and stops at a finished
Page, before publication; deferred Document leaves are therefore not decoded in
that window. Read-plan
compilation prices one entry in an otherwise empty cache, excluding the cache
shell and model preparation; it says nothing about eviction or mixed-query reuse.
Json-leaf payload size and malformed-read evidence volume are not measured
dimensions. Provider-free delivery excludes parsing and provider work; live
delivery includes them.

October 7 diagnostic pairs on CPython 3.14.7/3.14.8 did not reproduce a consistent
interpreter-patch effect or explain an earlier live slowdown. They were sequential
and host activity remained a confounder. Historical recovered live timings were
excluded as a timing baseline; those diagnostics did not rehabilitate them.
Current cross-day comparisons likewise describe observations under their recorded
conditions rather than attributing every change to production code.

## Collect, compare, reclassify, redigest, and replace a member

Run from the repository root. Capture into a run directory outside Git:

```sh
uv run --project languages/python python languages/python/tools/cost_report.py \
  --out /tmp/parallax-cost-run
```

The collector checks authority before measuring. A canonical capture requires a
clean checkout and matching authority; `--diagnostic` produces explicitly
non-canonical observations. Consult [testing](../../TESTING.md) for verification
ownership and focused iteration commands.

Generate a comparison on demand, here of a run directory's capture against the
current one:

```sh
uv run --project languages/python python languages/python/tools/cost_report.py \
  --compare languages/python/evidence/cost/current/portfolio.json \
  /tmp/parallax-cost-run/portfolio.json > /tmp/cost-comparison.md
```

For an authority-only contract correction, first copy the capture directory,
including its conditions and durations, to a disposable directory, then run:

```sh
uv run --project languages/python python languages/python/tools/cost_report.py \
  --reclassify /tmp/parallax-cost-run/portfolio.json
```

Reclassification rewrites that portfolio, records the adjustment in conditions,
and regenerates its summary without taking measurements. It requires the same
authority minor, unchanged observations, and no prior adjustment. It does not
require separate member JSON files.

When the workload digest's definition changes without changing what was
measured, re-state a capture's digest instead of recapturing:

```sh
uv run --project languages/python python languages/python/tools/cost_report.py \
  --redigest languages/python/evidence/cost/current/portfolio.json
```

The command selects each stale digest family independently: Snapshot
delivery's, write lowering's, and feature boundaries'. One rule proves every family. The producing commit's own
digest code, run in a checkout of that commit through its frozen environment,
must reproduce the recorded digest, and HEAD's digest code must give the
producing commit's measured inputs exactly HEAD's digest. No older digest
definition is remembered at HEAD. Snapshot also requires its producing commit
to be an ancestor of HEAD, or to have exactly the tree of one of HEAD's nearest
ancestors within the tool's bounded search, which the adjustment names. The
commit's own code must report HEAD's generated-key offset, frozen manifests, and
generated dataset rows. Write lowering and feature boundaries check each
captured workload source hash against the exact producing commit of a clean
tree, and write lowering uses that commit's frozen structural and scalar-type
manifests.

Workload source enters each digest as executable syntax. Comments, formatting,
standalone documentation strings, import statements, and only the workload's
own digest declaration and write lowering's region-marking hook are ignored;
assigned literals, names, export strings, and operational expressions remain
part of the identity. Prose edits and moved imports therefore need no
amendment.

All required proofs finish before writing. The command amends only stale
workload digest fields and records their old and new values in conditions;
readings, samples, comparisons, durations, producing provenance, and captured
instrument hashes remain unchanged. It refuses a changed Budget Contract, a
prior adjustment, missing producing history or source proof, proof output of
the wrong shape, or a meaningful workload or frozen-input change and writes
nothing. Use a new capture for a
changed measured workload.

When a capture fails to produce required members, replace all failed subjects
in one run while retaining every complete member envelope:

```sh
uv run --project languages/python python languages/python/tools/cost_report.py \
  --replace-member snapshot-delivery --replace-member write-lowering \
  --from /tmp/parallax-cost-run --out /tmp/parallax-cost-run-completed
```

Each selected member must be absent with one recorded collection failure; no
complete member can be replaced. The clean checkout must descend from the kept
members' producing commit. Before measurement, the collector proves their
instrument, workload, production, dependency-lock, and Budget Contract inputs
unchanged. It permits changes only to the collector and selected members' own
instruments. The default full, shard, and replacement paths prepare fresh owned
runtime environments and import the actual workloads on both supported runtimes
before measuring any member. They save atomic child checkpoints and completed
member envelopes under `<out>/checkpoints`; a rerun with the same output reuses
valid saved work. A shard workflow places these checkpoints inside its uploaded
reports directory.

Replacement writes a new directory, preserving the input capture. Kept member
envelopes remain byte-identical. The conditions adjustment records every
replacement, the original and replacement commits, failed subjects, and
collection intervals. Verification accepts differing producer commits only as
that adjustment assigns them. An already adjusted input cannot be replaced.

### Retired comparison bases

[Recovery instructions and producing revisions](https://github.com/davidsunglee/parallax/blob/8a3650c91f990c876d644810a36903c55b53adc4/languages/python/evidence/cost/README.md#retired-comparison-bases)
cover the previous structural-metadata comparisons. Use the matching historical
tool for the September bases because their counters and case names have changed.

## Deferred-plan gate warmups

A diagnostic on 2026-11-04 measured the
`cross-object.bitemporal.deferred-32x32.columns.typed` gate with 200, 100, 50 and
20 retained-memory warmups. On the same Mac17,4 host, under the machine-wide
measurement lock, the retained stage took 74.72s of the 76.45s Python 3.15.2
baseline. All six byte readings were identical at each screened count. The
200-warmup baseline took 72.08s on Python 3.14.10; three fresh-child baseline
readings at 20 warmups had medians of about 9.5s and 9.1s respectively.

Across 19 fresh-child measurements, including three baseline/seed pairs per
runtime at 20 warmups, normal plan retention was 25,288 bytes. A seeded duplicate
registry of real settled-plan entries raised it to 34,254–34,304 bytes and failed
both plan-retention ceilings at 20 and 200 warmups. Within each runtime, repeated peak readings varied
by about 50 bytes. The gate therefore uses 20 retained warmups
only for this workload, preserving its geometry, work assertions, all ceilings,
three peak samples and both retained sampler runs. The benchmark reader and CLI
still default to 200. These local timings do not predict CI execution time or
establish convergence for other workloads.

Raw diagnostic scripts, source digests and readings are retained outside Git at
`~/.local/share/parallax/evidence/ci-follow-up/warmup-proof-20261104.tar.gz`,
SHA-256 `87b473c3bc445a6c570056a7e44a8bde64f102c4358d656cea9cbc54b363ee51`.
The accepted capture envelopes and workload inputs remain unchanged. The explicit
warmup option changes recorded instrument source hashes; strict compatibility
checks still reject comparisons between old and new instrument sources, even
when both captures use the unchanged default protocol.
