# m-conformance-adapter — Conformance Adapter Contract

A conformance runner grades a language implementation against the same
corpus that [`m-case-format`](m-case-format.md) validates.

## Purpose

The adapter MUST NOT expose internal classes, finder builders, cache objects, or
language-specific query surfaces. It accepts compatibility corpus files and
returns JSON observations.

Every modeled scalar leaf in an observation MUST be the canonical
`m-wire.encodeWire(declaredType, managedValue)` output for its resolved
declaration. This applies to rows, graphs, milestone pins, step observations,
table state, and modeled statement binds. Declared Value Object documents apply
the rule recursively; opaque Json is one recursive value and receives no inferred
leaf types. Null is an enclosing member-presence value, not a typed literal.

An adapter MUST fail conformance production rather than stringify, coerce, or
otherwise repair a non-member carrier. The runner validates observations with
canonical Wire decoding, so a noncanonical Numeric, bytes, UUID, temporal,
integer, or float observation is an adapter failure even when it denotes the
expected managed value. Dialect-native control binds that are not modeled values
retain their owning SQL or dialect representation.

The adapter SHOULD implement the shared CLI contract and MAY also offer
the same interface as an in-process test helper.

## Commands

An adapter binary SHOULD be named `parallax-conformance` or exposed through a
language-native wrapper that accepts the same commands.

```text
parallax-conformance describe
parallax-conformance compile --case <case.yaml> --dialect <dialect>
parallax-conformance run --case <case.yaml> --profile <profile>
```

`compile` takes a dialect. `run` takes one declared
[database matrix profile](database-provider-test-contract.md) per invocation.
The caller iterates the matrix.

Each command writes exactly one JSON document to stdout. It MUST validate
against the [adapter schema](../schemas/conformance-adapter.schema.json),
resolving cross-file `$ref`s by schema `$id`. Logs MAY go to stderr.

### Exit Codes

| Code | Meaning |
| --- | --- |
| `0` | Command completed and stdout contains `status: "ok"` |
| `10` | Requested capability is intentionally unsupported and stdout contains `status: "unsupported"` |
| `11` | `compile` targets a claimed but compile-ineligible (run-only) case and stdout contains `status: "run-only"` |
| `1` | Command failed and stdout contains `status: "error"` |
| `2` | CLI usage error, such as a missing flag or unreadable file |

## Common Output Envelope

Every response carries `schemaVersion`, `command`, `status` and `adapter`
as defined by the [schema](../schemas/conformance-adapter.schema.json).
`unsupported` and `error` responses MUST include at least one diagnostic.

## `describe`

`describe` reports the adapter's claimed capability set. It does not read cases
or connect to a database.

The binding selects a canonical claim. The adapter describes its [effective claim](slices.md#adopting-a-slice)
under its own `adapter` identity, adding the transport exclusion below if needed.

A case command is claimed only when **all** of these are true:

- the command is listed in `commands`
- the dialect the case is requested in is listed in `dialects` — the one named by
  `compile --dialect`, or the one the profile named by `run --profile` executes in
- the case shape is listed in `caseShapes`
- every module-like tag on the case (`m-core`, `m-predicate`, …) is
  listed in `modules`
- if `caseTags.include` is present, the case has at least one listed tag
- if `caseTags.exclude` is present, the case has none of the listed tags
- for `run`, if the case carries the `ordered-write-transport` tag
  (`m-case-format`), the connection the profile runs it on holds ordered write
  transport (`m-db-port`); an adapter whose run connections hold none lists the
  tag in `caseTags.exclude`

Apply the optional tag filters last, matching exact strings including spaces.
Without them all otherwise matching cases are selected.

A claimed command MUST return `ok` or `error`, or `run-only` for an
[ineligible compile](#compile). Only unclaimed requests (including undeclared
profiles) may return `unsupported`. The diagnostic SHOULD name the first
failed filter.

With `provisioning: external-url` the caller supplies the database URL or
equivalent. With `self-managed` the adapter provisions and resets its own
database for each isolated case (empty state, derived DDL, fixtures).
See the [provider test contract](database-provider-test-contract.md).

## `compile`

`compile` reads one compatibility case and emits the SQL statements and binds
the implementation would execute for the requested dialect. It MUST NOT execute
SQL.

The command is valid for any case shape whose behavior can be represented as
SQL emissions. A scenario step that performs no database work produces no
emission and contributes `0` Database Calls.

For scenario writes, both `compile` and `run` consume the structured
`/scenario/<n>/write` input. They MUST NOT use or reverse-engineer golden SQL
as the operation. Submit every buffered entry in order to one unit of work
and let the `m-unit-work` flush determine emissions.

### Compile eligibility

For a claimed case declared [run-only](m-case-format.md#compile-eligibility),
`compile` returns `status: "run-only"`, exit code `11`, echoes `case`,
`dialect` and `caseShape`, and includes a `compile-run-only` diagnostic.
`rejected` and `evolution` cases implicitly receive this response because
they carry no golden SQL. Eligibility belongs to the case, never to `describe`.

For an eligible case compare emissions derived from `when` and `given`
against the golden. An emission's `casePointer` is a JSON Pointer relative
to `when` for reads, write sequences and scenarios (for example `/objectQuery`
or `/writeSequence/0`). A conflict attempt uses `/when/attempts/<n>/write`
and a single-connection error trigger uses `/then/statements/<n>`, both
relative to the case root.

Compare each scenario pointer exactly at the step that presented the
statement ([step ownership](m-case-format.md#which-step-a-statement-belongs-to)):
`/scenario/<n>/flush` before a find, `/scenario/<n>/objectQuery` for its
read and `/scenario/<n>/write` for a write (including a predicate write's
whole Flush or the group's last step presenting a commit Flush).

Deep-fetch and write-sequence emissions follow execution order, one per
physical statement even for a multi-row insert spanning Planned Steps.
Every native key reservation emits one item with `purpose: reservation`.
No other emission carries `purpose`.

## `run`

Echo the requested `profile` and report the `dialect` of the adapter it
opens. Compare against that dialect's goldens, including SQL and binds
for predicate-selected and buffered writes. Multiple profiles may share
a dialect. For an undeclared profile, return `unsupported` with a diagnostic
naming it and provision nothing.

Run the implementation's public behavior on a clean database with schema
and fixtures according to the provisioning mode. Report `databaseCalls`
from execution (`m-execution-lifecycle`), including retries and failed,
not-executed or unconfirmed calls, excluding begin, commit and rollback.
Only `compile` uses the emitted-statement count. Report affected rows as
returned. The adapter MUST NOT add dialect-specific row-returning clauses
solely to compute them.

Observations depend on case shape:

- reads report `rows`, `graph` or ordered per-milestone `graphs`. For `graph`
  and `graphs` results report `storedDataIssues` at the diagnosed result
  positions, omitting the key if none. See streamed and paged reads below.
- write-sequence cases report `tableState`
- conflict cases report `affectedRows`, the final attempt's count, and MAY report
  `tableState`
- scenarios report the per-step observations and unit fates below, and
  `tableState` where authored
- single-connection error cases report the final trigger failure's neutral
  `m-db-error` category (`errorClass`) and preserved `nativeCode` (Postgres
  SQLSTATE string or MariaDB vendor errno integer). Compare both against
  `then` for the dialect. Count executed triggers including the raising one.
- for `when.concurrency` (error or concurrency-success), return `error`
  with a diagnostic naming the harness's two-session provider choreography
- `rejected` and `evolution` require no provisioning. Both report
  `databaseCalls: 0` and no emissions. The envelope still identifies the
  requested profile and its dialect. Report `rejectedRule` or `rejectedIssues`
  for a rejected case, or the complete `evolution` plus
  `schema` or `migration` for an evolution case, including explicit exclusions
  as specified in `m-case-format` *Evolution cases*.

### Streamed reads (`when.stream`)

Drive the implementation's own streamed read of `objectQuery` at the
declared `batchSize` to exhaustion. Use the surface delivering classified
roots in band. The API suite grades the refusing surface's fail-fast behavior.
An eager read cannot satisfy the stream oracle.

- Accumulate published roots in delivery order as `graph`. Reporting memory
  belongs to the runner. For a scanned axis report `graphs` instead, grouping
  roots by their milestone pins even across nonadjacent runs. Order entries
  by milestone rank (Valid Time before Transaction Time), as for eager reads.
- Report `storedDataIssues` at the same ordinals as for an eager read.
- Report every Database Call and the entire delivery's `emissions` in
  execution order, each page's root followed by its child levels. Use
  canonical lowered statements, never driver text.

For a scenario stream, drain within its `uow`, reporting all pages under
the step's pointer and all roots in delivery order as `stepRows`. A later
`on` write settles against that delivery's recorded observation.
Every stream makes its case run-only.

### Paged reads (`when.page`)

Use the implementation's own paged read with the declared `size` and
`offset`, never an eager slice or stopped stream. Report the page's:

- `graph` in Continuation Order or `graphs` grouped as for a stream
- `page: { hasNext }` from the public result, never recomputed
- `storedDataIssues`, `databaseCalls` and `emissions` as for eager reads
  (one root statement then child levels reached by kept roots, or none
  for a page issuing no statement).

Read a scenario page inside its `uow`. Report its statement and `stepRows`
in Continuation Order under the step's pointer, without `hasNext`.
Paging alone leaves compile eligibility unchanged.

### Sharing Scope

A case names no Sharing Scope (`m-case-format` *Sharing Scope invariance*), so the
adapter runs each read at the default, `root`. Grading a graph read at every other
Sharing Scope is the binding's own runner's obligation, not the envelope's.

### Execution lifecycle (`executionLifecycle`)

An adapter claiming `m-execution-lifecycle` MUST report `executionLifecycle`
whenever the case authors it. Compare structurally in the
[oracle's normalized form](m-case-format.md#the-execution-lifecycle-oracle-m-execution-lifecycle)
using events received by the installed recording Handler. The adapter
MUST NOT synthesize them from goldens. Prepare one Model Edition for the entire
case, using the model descriptor's file stem as the literal `edition` on
applicable Started transitions. The API suite owns mid-run publication.

Database Calls index this envelope's `emissions`. Calls without an emitted
statement omit the index. The adapter and harness check that indices cover
the array exactly once in delivery order, each in range and matching the
call kind (read for query, write for DML).

### Application lifecycle errors (`errors`)

Report `{ at, errorClass, native? }` for each scenario step or buffered
submission declaring `expectError`, naming the step or submission pointer
(`/scenario/<n>/write/<k>`). Use the neutral application-lifecycle class
of the raised error (`m-case-format` *Per-step lifecycle observables*
and *State-graded scenarios*),
distinct from `m-db-error`. `native` may carry the raw implementation
error. Catch a declared submission refusal at the verb and continue in
the same unit of work. Omit `errors` if none.

### Unit fates (`units`)

Report each `uow` label's observed fate against `then.units` (default
`committed`), omitting `units` without groups. For a flush failure use
the failure's own canonical Entity, key and Shortfall or `temporalConflict`,
never a re-read. Name the step whose read or predicate write flushed,
or `commit`.

Drive a state-graded scenario through public verbs alone. Use the value
named by `on` for a keyed write, the caller's revision for a target write
and the predicate verb for a readless predicate write. Catch exactly the
declared submission refusals. Abandon a plain rollback group after its
last step and otherwise run to commit, recording failures where the Flush
ran. Read back `tableState` after all steps. Report no emissions. Report
`databaseCalls` without grading it.

### Per-step row observations (`stepRows`)

For all four per-step arrays below, report one entry per applicable step
in step order. `at` is its JSON Pointer. Missing entries fail the grade.
Omit an array with no applicable step.

Report `{ at, rows }` for every read and each `mutate` declaring
`expectRows`, in its physically keyed form. Use published roots (all pages
in delivery order for a stream), never driver result sets or a re-read.
For `mutate` report the derived Wire mapping after whole-binding replacement.

### Per-step affected-row counts (`stepAffectedRows`)

For every direct predicate-write step compare `{ at, affectedRows }`
exactly against `expectAffectedRows`. Extra entries fail. Report the
integer returned by the verb, never a lifecycle or Flush total.

### Per-step Database Calls (`stepDatabaseCalls`)

Compare `{ at, databaseCalls }` exactly for every golden-graded scenario
step. Count actual calls as for the total, to which the entries must sum.
Charge the presenting step for its Flush including coverage reads, and
the calling step for resolving or acquisition reads even without emissions.
State-graded scenarios omit this array.

### Per-step graph observations (`stepGraphs`)

Report `{ at, graph }` for each `expectGraph` in entity-keyed graph form.
A read reports its own roots and included relationships. An access reports
the retained view it navigates, never a re-read. Apply the
[null-branch rule](m-case-format.md#relationship-contents-at-a-step-expectgraph)
independently of the language's traversal API.

Each observed row and each `graph` node of an inheritance participant additionally
carries the **`_type`** key (`m-inheritance` *Materialized field keys*),
concrete-target reads included. It rides inside the already-open `rows` / `graph`
observation objects, so the adapter output gains no field for it.

## Comparison Rules

Apply [case comparison rules](m-case-format.md#the-layered-assertion-model)
to every oracle. Normalize emitted SQL and compare each statement to the
dialect's golden, with binds in authored order except for unordered
deep-fetch parent keys. Compare milestone `{pin, graph}` entries in order
and `page` member for member. Compare `run` calls against `then.databaseCalls` (including
its default) except for state-graded scenarios. A rejected input MUST be
refused with exactly the single rule or complete ordered issue list specified
by the [rejected case](m-case-format.md).

The adapter output is not allowed to weaken the core corpus. If an
implementation disagrees with a case, fix the implementation or update the core
spec, schemas, fixtures, and cases together.
