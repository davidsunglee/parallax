# m-api-conformance — API Conformance Suite Contract

The **API Conformance Suite** exercises the developer surface described in
the language binding. It supplements the official adapter grade. Passing it
cannot compensate for a failed adapter grade.

## Two proof paths

The [conformance adapter](m-conformance-adapter.md) accepts corpus files and
reports wire observations. The API suite exercises idiomatic application code
against the same oracles and checks query construction. It SHOULD also
check public value shapes. It never changes the adapter grade.

## Required properties

A language implementation whose adapter reports `m-api-conformance` in its
capability set MUST ship an API Conformance Suite with all of the following
properties. They are stated as portable requirements; the mechanism that
satisfies each is language-local.

1. **Idiomatic public API only.** The suite MUST exercise the same public surface
   an application developer uses — the finders, predicate builders, transaction
   blocks, and write operations described in the language spec's API surface
   section. It MUST NOT reach into internal compilers, runtime seams, or the
   conformance adapter's CLI.
2. **Shipped adapter, real database.** The suite MUST run through the shipped
   database adapter against a real database of a claimed dialect (not a mock, an
   in-memory fake, or the conformance grader's provisioning path used as a
   shortcut around the developer surface). **Carve-out for `api-conformance`-lane
   fault injection.** A boundary case that declares a `given.fault` (a portable
   transient / conflict a single-connection suite cannot provoke by real
   contention) MAY be driven by a **thin fault-injecting decorator wrapped around
   the shipped adapter** at the database-port seam — the decorator injects the
   declared fault on a chosen attempt and delegates every other call to the
   shipped adapter, so the real database work still runs the production path. This
   is **not** a substitute adapter: it is the shipped adapter plus a seam-level
   fault, the minimum needed to exercise a retry-loop branch deterministically.
3. **Coverage partition over the adapter-described case set.** The suite MUST
   mechanically assert that the cases it exercises and the cases it explicitly
   skips partition exactly the cases selected by the adapter's reported module,
   dialect, case-shape, and case-tag capabilities: exercised ∪ skipped equals
   the selected set, the two sets are disjoint, no exercised or skipped id is
   stale (every id is a real selected case), and every skip records a non-empty
   reason. A silent gap — a selected case that is neither exercised nor
   reasoned-skipped — MUST fail the build. The partition covers **every** selected
   case regardless of lane: an
   `api-conformance`-lane case (a boundary retry case, a read-lock-matrix read,
   or a native edit case) is
   satisfied here — by construction, since the `m-case-format` harness only
   schema-validates it — so its id MUST be exercised or reasoned-skipped exactly
   like a harness-lane case.
4. **Expected results match the corpus oracles.** For every exercised case the
   suite MUST assert the developer surface produces the corpus's expected results
   (`then.rows`, `then.graph`, `then.graphs`, `then.tableState`, a conflict
   attempt's `affectedRows`, Database Call counts, and snapshot view-preservation
   expectations), using the same comparison rules the conformance grade uses.
   For per-step `sameObjectAs` or `expectError`, the suite MUST verify the
   corresponding developer-surface observable. A snapshot view
   preservation check uses reference identity on the developer surface; a
   declared refusal is verified through the error the verb actually raised.

5. **No-drift guard.** For cases whose behavior is a query, the suite MUST assert
   that the query the idiomatic API builds canonically equals the corpus
   Object Query for that case. This ties the developer-facing snippet to the graded
   behavior: a snippet that stops matching its case fails the build rather than
   silently drifting into a different query that happens to return the same rows.
6. **Golden SQL text is out of scope.** The suite MUST NOT assert emitted SQL
   text. The adapter grade owns SQL comparison, including run-only cases.

## Optional properties

- The suite SHOULD assert language-specific **value shapes** the wire grade
  deliberately ignores — for example that a returned scalar is its managed carrier
  type (a big integer, a decimal, a temporal instant) rather than a bare wire
  value, and that no physical column name leaks through the published object. What
  counts as a language-specific shape is language-local, so this is a SHOULD/MAY
  rather than a portable MUST.

## Usage Guide

A language implementation MUST also ship a **Usage Guide**: a rendered document
that teaches idiomatic usage through a curated selection of executable examples.
Every example it shows MUST execute as part of the API Conformance Suite, and a
blocking check MUST fail when a shown example differs from what executes.
Selection for the guide MUST NOT change the suite's coverage
partition or which examples execute. The guide need not reproduce every case or
variant the suite grades.

Explanatory prose is non-normative and should explain how to use the API rather
than restate its complete contract. That check covers examples; it does not prove
prose correct. The mechanism is language-local.

## Mechanism is language-local

Nothing in this contract mandates a particular mechanism. A language
implementation satisfies it with its own test framework, its own coverage
partition assertion, its own no-drift and value-shape guards, and its own guide
renderer, as long as the required properties above hold.
