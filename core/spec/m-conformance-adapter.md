# m-conformance-adapter — Conformance Adapter Contract

The conformance adapter is the seam between the language-neutral compatibility
corpus and a concrete language implementation. It gives an external runner a
small interface for asking an implementation what it supports, what SQL it
emits for a case, and what observations it produces when it runs a case.

This contract is adjacent to `m-case-format`: the reference harness proves the
core corpus is internally coherent; a language implementation proves itself by
satisfying this adapter contract against that same corpus.

## Purpose

The adapter exists so a conformance runner can validate a TypeScript, Java,
Python, Rust, or other implementation without knowing that implementation's
internal modules or public developer API.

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

The adapter SHOULD be implemented as a CLI because a CLI is portable across
language ecosystems. A language MAY also expose the same interface as an
in-process test helper, but the CLI is the shared contract.

## Commands

An adapter binary SHOULD be named `parallax-conformance` or exposed through a
language-native wrapper that accepts the same commands.

```text
parallax-conformance describe
parallax-conformance compile --case <case.yaml> --dialect <dialect>
parallax-conformance run --case <case.yaml> --profile <profile>
```

`compile` executes nothing, so it is asked for a dialect: there is no adapter to
read one off. `run` executes, so it is asked for a **profile** —
the declared database matrix profile
([`database-provider-test-contract.md`](database-provider-test-contract.md)) naming
the adapter configuration to run against — and the dialect they report is the one
that adapter executes in rather than one the caller named beside it. One
invocation runs one profile; running the matrix is the caller's loop, not a
command-line option.

Each command writes exactly one JSON document to stdout. That JSON document MUST
validate against
[`core/schemas/conformance-adapter.schema.json`](../schemas/conformance-adapter.schema.json).
That schema references the observation shapes it shares with the case format in
[`compatibility-case.schema.json`](../schemas/compatibility-case.schema.json),
and through it other core schemas, so a validator resolves each cross-file
`$ref` by the referenced schema's `$id`.
Human-readable logs MAY be written to stderr.

### Exit Codes

| Code | Meaning |
| --- | --- |
| `0` | Command completed and stdout contains `status: "ok"` |
| `10` | Requested capability is intentionally unsupported and stdout contains `status: "unsupported"` |
| `11` | `compile` targets a claimed but compile-ineligible (run-only) case and stdout contains `status: "run-only"` |
| `1` | Command failed and stdout contains `status: "error"` |
| `2` | CLI usage error, such as a missing flag or unreadable file |

The `unsupported` result is only valid when the adapter has not claimed the
requested command, dialect, case shape, module tags, or case-tag selection in
`describe`, or when a `run` names a profile the implementation does
not declare. The `run-only` result is only valid for a `compile` command on a
**claimed** case the corpus declares run-only (`compileEligibility`, `m-case-format`).

## Common Output Envelope

Every JSON output document has these common fields:

```json
{
  "schemaVersion": "1",
  "command": "compile",
  "status": "ok",
  "adapter": {
    "language": "typescript",
    "name": "@parallax/typescript",
    "version": "0.1.0"
  }
}
```

`status` is one of:

- `ok`: the command completed and command-specific fields are present.
- `unsupported`: the request is outside the adapter's claimed capability set.
- `run-only`: a `compile`-only status — the requested case is claimed but the
  corpus declares it run-only (`compileEligibility`), so it can only be graded by
  `run` (see [`compile`](#compile) below).
- `error`: the adapter attempted the request and failed.

`unsupported` and `error` outputs MUST include at least one diagnostic:

```json
{
  "schemaVersion": "1",
  "command": "compile",
  "status": "unsupported",
  "adapter": {
    "language": "typescript",
    "name": "@parallax/typescript",
    "version": "0.1.0"
  },
  "diagnostics": [
    {
      "code": "unsupported-dialect",
      "message": "mariadb is not claimed by this adapter"
    }
  ]
}
```

## `describe`

`describe` reports the adapter's claimed capability set. It does not read cases
or connect to a database.

Example:

```json
{
  "schemaVersion": "1",
  "command": "describe",
  "status": "ok",
  "adapter": {
    "language": "typescript",
    "name": "@parallax/typescript",
    "version": "0.1.0"
  },
  "capabilities": {
    "modules": ["m-core", "m-descriptor", "m-predicate", "m-sql", "m-dialect", "m-case-format"],
    "dialects": ["postgres"],
    "caseShapes": ["read"],
    "caseTags": {
      "exclude": ["snapshot-history-includes"]
    },
    "commands": ["describe", "compile", "run"],
    "provisioning": "external-url"
  }
}
```

Capability claims are deliberately **case-tag aware**. `modules`,
`dialects`, and `caseShapes` are broad filters; `caseTags` is an optional
fine-grained filter over the compatibility case's own `tags` array. This lets a partial implementation claim a module while deferring an explicitly
feature-tagged subset, such as history reads with includes.

Inheritance capability follows this same shape and needs **no**
inheritance-specific adapter surface. An adapter claims it by listing
`m-inheritance` in `modules` and, where a claim defers part of the module, by the
ordinary `caseTags` filter; abstract-target reads, subtype narrowing, polymorphic
navigation, narrowed deep fetch, and concrete-subtype writes are all ordinary case
commands under the existing `describe` / `compile` / `run` contract, with no new
command, dialect, case shape, or observation field.

The example above is intentionally minimal. An include-driven claim selects an
exact case subset with `caseTags.include`, avoiding a fragile list of
exclusions. A language binding selects a canonical claim rather than restating it,
and may list the modules and feature tags it leaves unclaimed
([language-spec-template.md](language-spec-template.md)). Its adapter describes
the resulting effective claim, which differs from the canonical claim only in the
`adapter` identity, in what that list removes, and in the `ordered-write-transport`
exclusion below when its run connections need it.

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

`caseTags.include` and `caseTags.exclude` use exact tag strings from case files,
including tags that contain spaces such as `document layout`. The filters are
evaluated after the broad module/dialect/shape filters. If `caseTags` is omitted,
then the module, dialect, and shape claims are all-or-nothing for matching cases.

For a claimed case command, returning `unsupported` is invalid: the adapter MUST
return `ok` or `error` — or, for a `compile` on a case the corpus declares run-only,
the defined `run-only` answer (see [`compile`](#compile)). For an unclaimed case
command, including one for a case that carries a module or feature tag the binding
leaves unclaimed, returning `unsupported` is valid and SHOULD include a diagnostic
naming the first failed filter, such as `unsupported-case-tag` or
`unsupported-case-shape`.

`provisioning` is one of:

- `external-url`: `run` expects the caller to provide a database
  URL or equivalent language-specific connection configuration.
- `self-managed`: the adapter provisions its own clean database, for example
  with Testcontainers. The adapter owns the reset lifecycle needed to make each
  database-backed case isolated: reset to an empty state, apply the case model's
  derived DDL, and load fixtures according to the core case lifecycle. The
  contract does not assume any generic container snapshot API.

The reusable provider-test obligations for `reset`, `applyDdl`, fixture loading,
query/write execution, rollback execution, peer connections, and declared
full/partial database matrix profiles are recorded in
[`database-provider-test-contract.md`](database-provider-test-contract.md). That
document guides implementation suites; this adapter contract remains the
normative wire surface.

## `compile`

`compile` reads one compatibility case and emits the SQL statements and binds
the implementation would execute for the requested dialect. It MUST NOT execute
SQL.

The command is valid for any case shape whose behavior can be represented as
SQL emissions. A scenario step that performs no database work produces no
emission and contributes `0` Database Calls.
For a predicate-selected scenario write, the adapter consumes the structured
`/scenario/<n>/write` instruction as the requested operation; it MUST NOT treat
authored DML text as its only write input or reverse-engineer the operation from
golden SQL.

For a **buffered** scenario write — the **ordered keyed buffer** under
`/scenario/<n>/write` (`m-case-format`) — the adapter submits **every** entry to
**one** unit of work and lets the `m-unit-work` flush decide what it emits. It MUST
NOT treat the authored golden SQL as its write input or reverse-engineer the
operation from golden SQL, and under `compile` the buffer follows the same
compile-eligibility rules as any other write.

### Compile eligibility

`compile` applies only to a **compile-eligible** case. A case the corpus declares
**run-only** (`compileEligibility`, `m-case-format`) — because its emissions intend a
single-connection concurrency/locking interaction or depend on a query result — cannot
be compiled: the adapter neither derives its SQL (that would require executing a query)
nor returns `unsupported` (invalid for a claimed case command). Instead it returns the
defined **`status: "run-only"`** answer, exit code `11`, echoing the `case`, `dialect`,
and `caseShape` and carrying at least one diagnostic whose `code` is
**`compile-run-only`**:

```json
{
  "schemaVersion": "1",
  "command": "compile",
  "status": "run-only",
  "adapter": { "language": "python", "name": "parallax-conformance", "version": "0.1.0" },
  "case": "core/compatibility/cases/m-concurrency-009-conflict-auto-retry.yaml",
  "dialect": "postgres",
  "caseShape": "conflict",
  "diagnostics": [
    { "code": "compile-run-only", "message": "single-connection conflict case is run-only" }
  ]
}
```

Only `run` grades a run-only case. `compile` reads nothing from a database. An eligible
case is graded by comparing what `compile` derives from `when` and `given` to its golden,
so a case whose emissions need a query result fails there: `compile` errors, or what it
emits differs. Only a golden equal to what no rows would yield, such as an empty root's,
can pass while declared eligible, and `run` grades it either way. `describe` does not
enumerate run-only cases — eligibility is a per-case property the runner reads from each
case, not a capability claim.

A **rejected**-shape case (`m-case-format`) is **implicitly** run-only, by construction
rather than declaration: `then.statements` is disallowed for the shape, so it carries no
golden SQL to compile. `compile` on a rejected case therefore answers the same
`status: "run-only"` envelope with a `compile-run-only` diagnostic — a **shape-intrinsic**
rule needing no per-case `compileEligibility` authoring, unlike the query-result-dependent
run-only cases above.

Example:

```json
{
  "schemaVersion": "1",
  "command": "compile",
  "status": "ok",
  "adapter": {
    "language": "typescript",
    "name": "@parallax/typescript",
    "version": "0.1.0"
  },
  "case": "core/compatibility/cases/m-predicate-002-eq.yaml",
  "dialect": "postgres",
  "caseShape": "read",
  "emissions": [
    {
      "casePointer": "/objectQuery",
      "sql": "select t0.id, t0.name from account t0 where t0.id = ?",
      "binds": [1]
    }
  ],
  "databaseCalls": 1
}
```

`casePointer` is a JSON Pointer into the compatibility case. Common values are:

- `/objectQuery`
- `/writeSequence/0`
- `/scenario/0/objectQuery`
- `/scenario/1/write`
- `/scenario/2/flush`

A scenario emission's `casePointer` names the step whose call presented the
statement, the step where its golden is authored (`m-case-format` *Which step a
statement belongs to*): `/scenario/<n>/flush` for a statement of the Flush a find
ran before it read, `/scenario/<n>/objectQuery` for that find's own read, and
`/scenario/<n>/write` for a write step's statements — the whole Flush a predicate
write ran, and the commit's Flush its group's last step presents. A runner compares
each emission's pointer exactly against that step.

For deep-fetch and write-sequence cases, `emissions` contains one item per
statement in execution order — per physical statement, not per Planned Step, so
openings one multi-row insert carries are one item (`m-sql` *Requested ranges*).
A native key reservation a write makes is an item too, in that order, carrying
`purpose: reservation` exactly as its golden statement does (`m-case-format`
*Reservation statements*); no other emission carries a `purpose`.

## `run`

`run` executes a compatibility case through the language implementation and
returns the observations required to compare against the case.

It consumes the same structured predicate-write instruction as `compile`, then
compares emitted SQL and binds to the authored golden unchanged. The instruction
adds neutral write input; it does not relax SQL comparison.

It consumes the same ordered keyed buffer as `compile`, and the DML that flush emits
is compared to the authored golden unchanged.

`run` is asked for a **profile** rather than a dialect, and its envelope reports
both. `profile` echoes the requested profile — the adapter configuration the case
was run under. `dialect` is a **report of what executed**: the dialect the adapter
that profile opened spells its SQL in, which is the key a runner resolves the
case's per-dialect goldens under. The derivation runs one way only. A profile
fixes its dialect, by reading it back off the adapter it declares
(`database-provider-test-contract.md`); a dialect fixes no profile, because two
profiles may execute in the same one. Both are reported because a consumer of the
envelope holds neither the roster nor the adapter the derivation reaches through.
An adapter asked for a profile it does not declare returns `unsupported` with a
diagnostic naming it, exactly as an unclaimed dialect does under `compile`, and
provisions nothing.

The adapter is responsible for using a clean database according to its declared
provisioning mode, applying schema and fixtures, executing the implementation's
public behavior, and reporting observations. A runner may compare those
observations to `then.rows`, `then.graph`, `then.graphs`, `then.tableState`,
a conflict attempt's `affectedRows`, and `then.databaseCalls`.

The `databaseCalls` a `run` reports is what its execution actually cost: every
database call the run made, a failed, not-executed, or unconfirmed one included,
with begin, commit, and rollback counting none (`m-execution-lifecycle`). It is
therefore not a tally of the statements the adapter emitted — the two differ
whenever a statement is planned but never presented to the port, and whenever a retry re-executes one — so an adapter reports
the count its own execution recorded rather than the length of its `emissions`
array. `compile`, which executes nothing, reports the emitted-statement count
instead; that is the one place the two readings legitimately differ.

An adapter reports the affected-row count its writes return and MUST NOT weaken the
emitted SQL by adding dialect-specific row-returning clauses solely to compute
affected rows.

Example:

```json
{
  "schemaVersion": "1",
  "command": "run",
  "status": "ok",
  "adapter": {
    "language": "typescript",
    "name": "@parallax/typescript",
    "version": "0.1.0"
  },
  "case": "core/compatibility/cases/m-predicate-002-eq.yaml",
  "profile": "pg-full",
  "dialect": "postgres",
  "caseShape": "read",
  "emissions": [
    {
      "casePointer": "/objectQuery",
      "sql": "select t0.id, t0.name from account t0 where t0.id = ?",
      "binds": [1]
    }
  ],
  "observations": {
    "rows": [
      {
        "id": 1,
        "name": "Alice"
      }
    ],
    "databaseCalls": 1
  }
}
```

The observations object is intentionally shape-flexible because case shapes
assert different things:

- read cases report `rows`, `graph`, or `graphs`; `graphs` is the ordered
  per-milestone `{pin, graph}` observation for a milestone-set snapshot read. A
  graph-form read additionally reports `storedDataIssues` for the result positions
  whose stored state contradicted the declared model, and omits the key entirely
  when every position conformed. A read case carrying `when.stream` reports the
  same result observation its unstreamed peer would — `graph`, or `graphs` for a
  milestone-set read — delivered rather than materialized whole, and reports
  `storedDataIssues` for it on the same terms (see *Streamed reads*, below). A
  read case carrying `when.page` reports the page's roots the same way, plus its
  `page` observation (see *Paged reads*, below)
- write-sequence cases report `tableState`
- conflict cases report `affectedRows`, the final attempt's count, and MAY report
  `tableState`
- scenario cases report `databaseCalls`, plus
  `stepDatabaseCalls` for each step of a golden-graded scenario (see *Per-step
  Database Calls*, below),
  `stepRows` for the values their read steps and row-observing `mutate` steps published,
  `stepAffectedRows` for the count each direct predicate-write step's verb returned,
  `errors` for any step or submission declaring
  `expectError`, `units` for the fate of each `uow` group, and `tableState` where
  the case states one; a state-graded scenario reports no emissions (see *Unit fates*,
  below)
- error cases with a single-connection trigger (top-level `then.statements`)
  report `errorClass` — the neutral `m-db-error` category the final trigger
  statement's raised failure classified to — paired with `nativeCode`, the
  preserved native witness (Postgres SQLSTATE string, MariaDB vendor errno
  integer), compared against the case's `then.errorClass` / per-dialect
  `then.nativeCode`; `databaseCalls` counts the executed trigger statements,
  including the raising one. This pair is distinct from the
  application-lifecycle `errors` observation. An error case whose trigger is a
  `when.concurrency` choreography needs two barrier-synchronized sessions
  (`m-case-format`), which the single-connection `run` command cannot drive —
  the harness's provider choreography proves it instead, and an adapter asked
  to `run` one returns `error` with a diagnostic naming that lane.
- any case authoring `then.executionLifecycle` additionally reports
  `executionLifecycle` — the normalized transient Root Executions and events
  (see *Execution lifecycle*, below)
- a rejected case executes **no SQL** and requires **no provisioning or
  dialect**: an adapter whose claim includes the `rejected` caseShape **MUST**
  report `rejectedRule` — the classified normative rule identifier
  (`m-predicate` / `m-navigate` / `m-value-object` / `m-inheritance`) the
  input was refused with — with `databaseCalls: 0`. This obligation is
  unconditional for every claimant of the shape; the schema field itself stays
  optional and additive, exactly like `errorClass` before it, so an existing
  run output that never claims `rejected` stays valid unchanged.

### Streamed reads (`when.stream`)

A `read` case carrying `when.stream` (`m-case-format`) is satisfied by the
implementation's own **streamed** read, opened over the case's `when.objectQuery`
with the declared `when.stream.batchSize`, and by nothing else. Running the eager
read and reporting its result is a conformance failure even where the graph
matches: what the case states is the page partition — the requested size each
root statement binds, the Continuation Order coordinates each later page
continues from, and the page that came back short of what it asked for and so
ended the delivery — and an eager read produces none of it.

The case names **no representation**, because delivery is the verb and the
namespace stays the surface's. An adapter drives whichever streamed read it
exposes and reports:

- **`observations.graph`** — the roots the delivery published, in delivery order,
  in the same root-class-keyed shape an eager graph read reports. Delivery
  publishes one root at a time; the observation is what the case's `then.graph`
  is compared against, so an adapter accumulates the delivered roots for
  reporting and the memory that costs is the runner's, never a claim about the
  implementation's own working set.
- **`observations.graphs`** in its place, for a **milestone-set** delivery
  (`history` / `asOfRange`), reported exactly as the eager milestone-set read
  reports it: the ordered per-milestone `{pin, graph}` entries. A delivery has no
  graphs to report directly — it publishes roots — so the entries are recovered
  from each published root's own milestone pin, which is the coordinate the entry
  states. Roots of one milestone are grouped wherever they fall in the delivery
  and never only where they fall adjacently: a delivery arrives in the
  Continuation Order, the key before the edge, so several objects standing at one
  milestone reach the caller in as many runs as there are objects. The entries
  are ordered by **milestone rank**, Valid Time before Transaction Time — the eager
  order — because what a milestone-set result states is which milestones the read
  reached, and an order the delivery happened to visit them in would make the
  observation depend on the page size. An adapter reports whichever of the two
  its case authors, and the choice is the query's: a scanned axis makes the read
  milestone-set.
- **`observations.storedDataIssues`** — the diagnoses the delivery published for
  the result positions whose stored state contradicted the declared model, in the
  same shape and at the same ordinals an eager graph read reports them, and
  omitted entirely where every delivered position conformed. The adapter drives
  the reading surface that delivers classified roots **in band**, because a
  surface that refuses at the first one would end the delivery and report a
  prefix; the roots a delivery publishes are the roots the eager read of the same
  Object Query classifies, so the two observations agree position for position.
  The refusing surface's own fail-fast is a language-surface divergence
  (`m-read-delivery` *Where a stream diverges from a whole-result read*) and is graded by each
  language's API Conformance Suite rather than here, where a result form has no
  place to state a delivery that raised.
- **`observations.databaseCalls`** — every database call the delivery made.
- **`emissions`** — every statement the delivery executed, in execution order
  across pages: each page's root statement followed by the child levels that page
  ran. The list is the whole delivery's, not one page's. Each is the canonical
  lowered statement the delivery ran, never text recovered from a driver.

A **scenario read step** carrying `stream` (`m-case-format` *Streamed read
steps*) is satisfied the same way, inside the unit of work its `uow` group runs
in: the adapter opens its own streamed read over that step's `objectQuery` at
that step's `batchSize`, drains it, and reports the delivery's own statements
under the step's pointer — every page's, in execution order — exactly as an
ordinary find step reports its one. The roots the delivery publishes are what
the step's `expectRows` states, and the adapter reports them under the step's own
pointer as its `stepRows` entry (*Per-step row observations*, below) — across
every page, in delivery order — so a delivery that published its roots short,
duplicated, altered, or **reordered** fails against the rows the case states.
Those same roots are
the evidence a later write step naming that step with `on` settles against, and
that write's **gate** is the second observable holding an adapter to its own
delivery: resolving it from anything but the observation that delivery recorded
binds a generation the delivery never published, and the case fails there too.

Under `compile`, a case carrying a `stream` member anywhere is **always**
run-only: its later pages bind coordinates read off an earlier page's result,
which is the `query-result-dependent` criterion, so the adapter answers the
defined `status: "run-only"` envelope for one exactly as it does for a deep
fetch.

### Paged reads (`when.page`)

A `read` case carrying `when.page` (`m-case-format` *Paged reads*) is satisfied by
the implementation's own **paged** read, opened over the case's `when.objectQuery`
with the declared `size` and `offset`, and by nothing else. Running an eager read and
slicing its result, or a stream and stopping it, is a conformance failure even where
the roots match: what the case states is the one page statement and its window. The
case names no representation, and an adapter drives whichever paged read it exposes
and reports:

- **`observations.graph`** or **`observations.graphs`** — the page's roots in
  Continuation Order, in the shape an eager graph read reports; a milestone-set page
  groups its roots by milestone rank exactly as a streamed milestone-set delivery
  does.
- **`observations.page`** — `{ hasNext }`, the implementation's own fact as its
  public page result states it, never a value recomputed from the roots or the
  statements. It is compared to `then.page`.
- **`observations.storedDataIssues`**, **`observations.databaseCalls`**, and
  **`emissions`** on the terms an eager graph read reports them: the page's one root
  statement followed by the child levels its kept roots reached, or none for a page
  issuing no statement.

A **scenario read step** carrying `page` (`m-case-format` *Paged read steps*) is
satisfied the same way inside its `uow` group's unit of work: the adapter reads that
step's page and reports its statement under the step's pointer and its roots as the
step's `stepRows` entry, in Continuation Order. A step reports no `hasNext`.

Under `compile`, a page is compiled as an eager read is: paging alone does not make a
case run-only, because its statement binds its window rather than anything a result
decides.

### Sharing Scope

A case names no Sharing Scope (`m-case-format` *Sharing Scope invariance*), so the
adapter runs each read at the default, `root`. Grading a graph read at every other
Sharing Scope is the binding's own runner's obligation, not the envelope's.

### Execution lifecycle (`executionLifecycle`)

A case may author the `m-execution-lifecycle` oracle
`then.executionLifecycle` (`m-case-format`). The adapter answers it with the
same optional normalized `executionLifecycle` shape: ordered Root Executions
whose UUIDs are replaced by positive first-observation indices, each carrying
its kind and ordered correlated events. Mirroring the oracle lets a runner
compare the two structurally without making portable assertions about UUIDs,
durations or the timing identities calls share, runtime type names, or
diagnostic text.

The observation reports events the implementation's own installed recording
Handler received, never a re-derivation from the case. The adapter prepares a
case's model explicitly under one Model Edition, the model descriptor's file
stem — `account` for `models/account.yaml` — and hands its modeled execution surfaces that
prepared selection, so every Started transition that carries an `edition` states
that literal and a case can assert it. A case runs one edition end to end; a
publication landing mid-run is a language-level scenario the API Conformance
Suite owns. A Database Call names its
statement by index into this envelope's own `emissions` array, just as the oracle
uses the case's flattened authored statements. A call the envelope emits no
statement for — each read a case counts but authors no golden for, which
`m-case-format` *The execution lifecycle oracle* names — names no index, and the
indices the rest name are the emission order exactly, in delivery order and once
each. Every present index must be in range and be named
by a call of the kind its own emission is — a query by a read, DML by a write;
JSON Schema cannot express those cross-array relations, so the adapter and
reference harness enforce them semantically.

The key is optional and additive, but an adapter claiming
`m-execution-lifecycle` MUST report it for every case authoring the oracle. It
MUST NOT synthesize the observation from authored goldens.

### Application lifecycle errors (`errors`)

The optional **`errors`** observation carries one entry per scenario step
declaring `expectError`, and one per buffered submission declaring it, each
  `{ at, errorClass, native? }`: `at` the step pointer, or the submission's own
  `/scenario/<n>/write/<k>`, `errorClass` the neutral
  application-lifecycle error the verb raised (`transaction-time-pin-read-only` /
  `write-value-not-stored` / `write-value-already-stored` /
  `write-value-foreign-lifecycle` / `write-evidence-unavailable`, and for a
  submission `write-evidence-already-claimed` /
  `write-evidence-inserted` / `write-evidence-consumed` /
  `write-precondition-failed` — `m-temporal-write` /
  `m-unit-work`, **distinct** from the
  `m-db-error` taxonomy), and an optional `native` witness carrying the raw
  implementation error. A refused submission is one its verb refused at the call,
  which the adapter catches and continues past in the same unit of work, as the
  case states (`m-case-format` *State-graded scenarios*).

It is additive and optional: an adapter that observes no raised error simply
omits it, so an existing `run` output (`databaseCalls` plus
`rows` / `graph` / `storedDataIssues`) stays valid unchanged.

### Unit fates (`units`)

The optional **`units`** observation reports each `uow` group's fate as the run
observed it, keyed by its label: `{ outcome, flushFailure? }`, `outcome` being
`committed` or `rolledBack`, and `flushFailure` — for a group a flush failure ended —
`{ at, entity, key, shortfall | error }`: where that flush ran (the step whose read or
predicate write flushed, or `commit`), the canonical Entity spelling and primary key the failure reported,
and its Shortfall (`m-planned-step` *Affected Rows Policy*) or, for a Temporal Conflict
(`m-unit-work` *Closes the instant cannot follow*), the error `temporalConflict`. It is compared against the
case's `then.units` (`m-case-format` *Unit fates*), where a group the case states
no fate for commits. What is reported is what the failure itself carries, never a
re-read: a failed flush ends the unit of work, so there is nothing left to read.

A **state-graded** scenario (`m-case-format` *State-graded scenarios*) is run
through the implementation's public verbs alone. The adapter hands each submission
to the verb its form names — a keyed write through the value its `on` names, a
target write with its caller's revision, a readless predicate write
through its predicate verb — catches exactly the refusal a submission declares,
abandons a group whose fate is a plain rollback once its last step has run, and
otherwise runs each group to commit, recording a flush failure where the flush
ran. It reports `units`, `errors`, `stepRows`, and the `tableState` it reads back
once every step has run, and no emissions; its `databaseCalls` is reported and not
graded.

It is additive and optional in the same sense as `errors`: a run of a scenario
declaring no group omits it, and every existing `run` output stays valid
unchanged.

### Per-step row observations (`stepRows`)

A scenario has no single whole-read result, so a step's rows cannot ride the
`rows` key: they are one observation **per step**. `stepRows` is the optional
`observations` array carrying them — one `{ at, rows }` entry per scenario read
step, plus one per `mutate` step declaring `expectRows`; `at` is the JSON Pointer
naming the step and `rows` are the values that step published, in the
physically-keyed shape its `expectRows` is authored in (`m-case-format` *Row and
table-state style*).
Entries appear in step order.

What is reported is what the step **published** — the roots the read handed over
— never the result sets its statements returned. The two differ wherever a read
publishes something other than its rows: a deep fetch's child levels return rows
belonging UNDER the roots rather than beside them, and a streamed step returns one
result set per page while publishing one root at a time. A streamed step's entry
is therefore the roots of its whole delivery, across every page, in delivery order
(`m-case-format` *Streamed read steps*); an eager step's is the roots of its one
result, the child levels its Include Paths populated being graded by `stepGraphs`
instead. An adapter answering this from a re-read, or from the rows its driver
returned, reports that the database is right where the case asks what the caller
was handed — the same distinction the `access` placement of `stepGraphs` draws.
For a `mutate`, what is reported is the derived Wire mapping after its authored
assignments replace their bindings whole, never a re-read of the unchanged row.

Every read step owns an entry. A `mutate` owns one exactly when it
declares `expectRows`, and any step that owns an entry and is missing it is an
unanswered oracle rather than a pass.

It is additive and optional in the same sense as `errors` /
`stepGraphs`: a run reporting no such step omits it, and every existing `run`
output stays valid unchanged.

### Per-step affected-row counts (`stepAffectedRows`)

A predicate-selected write's public verb executes at its call and returns a count
(`m-predicate-write`), which is that step's own observation. `stepAffectedRows` is the
optional `observations` array carrying it — one `{ at, affectedRows }` entry per
direct predicate-write scenario step, `at` the JSON Pointer naming the step and
`affectedRows` the integer the verb returned — in step order, compared exactly
against the step's `expectAffectedRows` (`m-case-format` *Predicate-selected write
instruction*). What is reported is the verb's return value, never a count read off
the execution lifecycle or summed over the statements of the step's Flush, which
also delivers the writes buffered before it. A step stating the oracle whose entry
is missing is an unanswered oracle rather than a pass, and an entry naming a step
that states none is a mismatch.

It is additive and optional in the same sense as `errors`: a run reporting no such
step omits it, and every existing `run` output stays valid unchanged.

### Per-step Database Calls (`stepDatabaseCalls`)

A golden-graded scenario declares what each step costs, which the total alone
cannot grade: a run presenting a Flush at the wrong step costs the same total.
`stepDatabaseCalls` is the `observations` array carrying it — one
`{ at, databaseCalls }` entry per step of a golden-graded scenario, `at` the JSON
Pointer naming the step, in step order — compared exactly against each step's
declared `databaseCalls`. A step's count is every Database Call its call presented,
counted as the total `databaseCalls` is, so the entries sum to it. A Flush's calls
belong to the step that presented it (`m-case-format` *Which step a statement
belongs to*), its coverage reads included, and a resolving or acquisition read to
the step whose call made it. Those reads have no emission, so the counts are
reported from the run's own execution rather than derived from `emissions`. A
golden-graded scenario run missing an entry for a step is an unanswered oracle
rather than a pass. A state-graded scenario, whose per-step counts are not graded,
reports none.

It is additive and optional in the same sense as `errors`: a run of any other case
omits it, and every existing `run` output stays valid unchanged.

### Per-step graph observations (`stepGraphs`)

A scenario has no single whole-read graph, so a step's relationship contents
cannot ride the `graph` key: they are one observation **per step**. `stepGraphs`
is the optional `observations` array carrying them — one `{ at, graph }` entry
per scenario step declaring `expectGraph` (`m-case-format`), `at` the JSON
Pointer naming the step and `graph` the contents that step observed, in the same
entity-keyed shape a `graph` observation carries. Entries appear in step order,
and a step declaring the oracle whose entry is missing is an unanswered oracle
rather than a pass.

The contents reported are the ones **that step's own graph** holds, which the
observable's two placements make two different things. For an **access** step
they are what the already-materialized view the step navigates still holds —
**never a re-read**: an adapter that re-queries to answer it reports that the
database is right while the case asks whether the view survived, which is the
distinction the oracle exists to draw. For a **read** step they are what that
read itself materialized, roots and included relationships together — the same
value a whole-read `graph` observation carries, reported per step because a
scenario has many reads. An adapter answering a read step from some earlier
step's retained view would report the same confusion from the other side.

A multi-hop access `path` is walked under the null-branch rule `m-case-format` states:
a path fanning out through any to-many hop reports its **non-null** terminals,
and an all-to-one path reports one terminal per root, `null` where its branch
reached no row. That rule belongs to the observable rather than to any one
language's traversal API, so every adapter reports the contents the case states
instead of the shape its own inspection surface happens to answer.

It is additive and optional in the same sense as `errors`: a run
whose case declares no `expectGraph` omits it, and every existing `run` output
stays valid unchanged.

Each observed row and each `graph` node of an inheritance participant additionally
carries the **`_type`** key (`m-inheritance` *Materialized field keys*),
concrete-target reads included. It rides inside the already-open `rows` / `graph`
observation objects, so the adapter output gains no field for it.

## Comparison Rules

A conformance runner compares adapter output to the compatibility case using the
same rules as `m-case-format`:

- emitted SQL is normalized and compared to each `then.statements` entry's
  `sql[dialect]`
- binds compare in authored order (each statement entry's own `binds`)
- rows compare using the case's row comparison rules
- deep-fetch graphs compare to `then.graph`
- milestone-set snapshot graphs compare in authored order to `then.graphs`, with
  each observation's `pin` and `graph` compared to the corresponding oracle entry
- a paged read's `page` observation compares member for member to `then.page`
- write table state compares to `then.tableState`
- conflict affected rows compare to the final `when.attempts` entry's `affectedRows`
- Database Calls compare to the case's declared `then.databaseCalls`, and for a
  golden-graded scenario each `stepDatabaseCalls` entry compares to its step's
  declared `databaseCalls`
- a rejected case's `rejectedRule` compares **string-equal** to `then.rejectedRule`;
  accepting the input, omitting the observation, or naming a different rule all
  fail

The adapter output is not allowed to weaken the core corpus. If an
implementation disagrees with a case, fix the implementation or update the core
spec, schemas, fixtures, and cases together.
