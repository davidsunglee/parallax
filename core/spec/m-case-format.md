# m-case-format — Compatibility Case Format & Harness

`m-case-format` is the **compatibility-case contract** and the no-mock,
real-database harness that proves it. It is **tooling, not an ORM**: it **never
compiles a query to SQL** — that is exactly what a real implementation must do
and prove against the golden SQL. The harness only proves the *suite itself* is
internally consistent and that the golden SQL is correct for the data, across
every database behind the provider seam. As a conformance-family module,
`m-case-format` declares only the structural edge `m-case-format --> m-core`; by
construction it harnesses (references) every behavioral module it grades.
Serialized typed-literal meaning is never redefined here: `m-wire` is the
authoritative codec and closed failure taxonomy this corpus observes.

The [reference harness](../../reference-harness/) proves corpus consistency.
Its internals MUST NOT guide a language implementation
([core overview](00-overview.md#how-to-read-a-compatibility-case)).

## The compatibility case

A case is a YAML document under `core/compatibility/cases/`, validated against
[`core/schemas/compatibility-case.schema.json`](../schemas/compatibility-case.schema.json).

### The corpus YAML schema

Every compatibility-corpus document — case, model descriptor, and fixture alike —
is read under the **YAML 1.2 core schema**. A plain scalar resolves to one of
exactly four implicit types — `null`, boolean, integer, float, in the core schema's
own spellings — and **every other plain scalar is a string**.

For example, `NO`, `on`, `1_000`, `1:30` and `2024-01-01` are strings.
Read portable literals as `m-wire` specifies. Quote text that would resolve
to a different implicit type, including numeric-looking decimal strings.

A fixture document sits beside its model as `fixtures/<model-stem>.yaml` and maps
each row-owning Entity to its rows. Its top-level keys are **canonical Entity
spellings** (`m-metamodel`) — `parallax.compatibility.Grade`, not `Grade` — so a
fixture names its Entity by the same identity every other shipped document does,
and a model declaring one local name in two namespaces keys each twin's rows
without ambiguity. A loader **MAY** additionally accept an unambiguous bare local
name, matching the permissive input every reference position allows; shipped
fixtures do not rely on it. Each row names only members its Entity's family
declares, and a loader refuses any other member name rather than dropping it:
a temporal row is the complete state a later write carries forward.

A case's identity is its **filename**, `<module>-NNN-<slug>.yaml`: `<module>` is the
primary module slug the case chiefly proves (the first module tag in its `tags`),
`NNN` is a 3-digit sequence number unique **within that module** (not globally), and
`<slug>` is a short descriptive name. The case **ID** is the `<module>-NNN` prefix
(e.g. `m-unit-work-101`); a case carries no separate `id` field, and IDs need only
be unique per primary module — numbering is never coordinated across modules.

`m-` is a **reserved tag namespace**: a `tags` entry matching
`^m-[a-z0-9]+(-[a-z0-9]+)*$` names a module and is validated against the closed
catalog in [`modules.md`](modules.md); every other tag is a feature tag.
Module identity is resolved against the catalog, never inferred from a filename.

One feature tag carries a contract. `ordered-write-transport` marks a case whose
oracle holds only on a run connection holding ordered write transport
(`m-db-port`) — an execution-lifecycle oracle in which one invocation presents
several Database Calls (`m-execution-lifecycle`) — and gates the case's claim
(`m-conformance-adapter`).

### Cross-layout twin proofs

A bounded set of cases proves that Storage Layout does not change logical
behavior by authoring the same logical model and operation once per physical arm.
The convention is intentionally file-based; it adds no case-schema field and no
adapter-only way to reinterpret a production descriptor.

Twin model descriptors are named
`<name>-layout-twin-columns.yaml` and
`<name>-layout-twin-document.yaml`. The `columns` descriptor uses the ordinary
production spelling for `Columns` — omission of `layout`. The `document`
descriptor uses ordinary root-owned `layout.document` declarations on every
standalone Entity and inheritance root; descendants omit the declaration they
inherit. Removing those `layout` blocks MUST leave canonically equal descriptor
documents. Both descriptors are independently schema-validated, formed,
provisioned, and consumed exactly like every other model in the corpus. Their
fixture files use the same stems and MUST author equal logical fixture documents.

Twin cases are named
`<module>-NNN-<proof>-layout-twin-columns.yaml` and
`<module>-NNN-<proof>-layout-twin-document.yaml`. The sequence numbers remain
ordinary unique case numbers and need not match; the pair identity is
`<module>-<proof>`. The leading module is resolved against the closed module
catalog before the three-digit sequence and proof are separated, so a proof slug
may itself contain numeric segments without changing pair identity. Each case MUST
reference the matching descriptor arm, and every twin descriptor pair MUST be used
by at least one complete case pair. An unpaired descriptor or case is invalid
corpus state.

The two case documents MUST be canonically equal after normalizing their model
references, omitting routing tags, and removing physical observations. Physical
observations are `given.apply`, every `statements` group (including its SQL and
binds), `referenceSql`, and `tableState`; each remains authored and graded
independently in its own file. Everything else is layout-invariant,
including the action, `rows`, `graph` / `graphs`, nested step observations,
errors, affected-row outcomes, and `databaseCalls`. The static equality gate plus
the ordinary corpus sweep of both members is the proof: no harness provisions
one descriptor under a layout it did not declare.

### Its fields — grouped `given` / `when` / `then`

The [case schema](../schemas/compatibility-case.schema.json) defines the
envelope and which fields each `shape` admits. `given` establishes state
before the action, `when` describes the action and its context, and `then`
states the expected observations. A step or attempt can carry its own oracles.

#### Case shapes

| `shape` | Subject |
|---|---|
| `read` | Object Query results as rows, a graph, or milestone graphs |
| `writeSequence` | Ordered mutations and resulting table state |
| `scenario` | Read, write and lifecycle steps, graded by goldens or final state |
| `conflict` | Affected rows on successive optimistic write attempts |
| `error` | Classification and native code of a real database error |
| `concurrencySuccess` | Two held sessions completing a schedule without error |
| `boundary` | Transaction actions and their outcome |
| `edit` | Native derivation, carry and source preservation |
| `rejected` | The rule violated by a query, write, binding or inline model before SQL |
| `evolution` | Two model endpoints and their Schema Delta or Coordinated Migration |

#### The statement entry

Each entry carries one physical statement and its own binds. A multi-row
insert or grouped effect is one entry regardless of the number of Planned
Steps. A native key reservation carries `purpose: reservation`.

- In golden statements (top-level or per step or attempt), `sql` is a
  dialect-keyed map. Omit `binds` when empty (default `[]`). Use one
  [flat array](../compatibility/cases/m-predicate-002-eq.yaml) for shared
  placeholders. Where the dialects' placeholders or values differ, use a
  [dialect-keyed map](../compatibility/cases/m-value-object-001-nested-eq.yaml).
- `then.referenceSql` is a plain string if one naive formulation works on
  every dialect, otherwise a dialect-keyed map.
- Every entry in a nonempty `then.statements` sequence MUST declare the
  same set of dialects. Each named dialect executes the complete sequence.
- A `binds` or `then.referenceSql` map MUST have exactly the golden `sql`
  map's keys. The harness checks the keys and uses the executing dialect's
  entry.
- `given.apply` entries use plain SQL strings run verbatim on every dialect.
  Omit empty binds or supply one flat array shared by every dialect.

A deep-fetch child's parent keys are authored sorted for readability but
compared as an unordered set (*The layered assertion model*). Implementations
MAY emit these keys in any order and MUST NOT sort them to match the fixture.

#### Row and table-state style

An expected row (`then.rows`, `then.graph` leaves, a `then.tableState` row) is
authored as an **inline flow map** whenever the rendered line fits the file's
line-length norm (~120 characters), and as a **block map** otherwise. Result rows
are almost always inline (`- { order_id: 2, total_quantity: 4 }`); wide bitemporal
table-state rows, which do not fit, stay readable as block maps. Timestamp columns
in `then.tableState` are ISO-8601 UTC strings at core microsecond precision, with
the open-bound `infinity` as the literal string `infinity`. A `bytes` cell, under its
column's ordinary result key, states its octets in `m-wire`'s lowercase hexadecimal
spelling on every dialect, and the runner compares the octets.

**A document-valued cell compares structurally, in every dialect.** Where a cell
holds a structured document — a Value Object, scalar collection or shared
Entity document — the comparison is by members and values, independent
of key order and insignificant whitespace (`m-document-codec`). The rule covers
both `then.tableState`, which asserts the document a write produced, and
`given.fixtures`, which supplies the document a read starts from.

**A document-valued bind is authored as the document, never as its rendered text.**
Wherever a `?` carries a **composite** structured document — an object or an array:
the atomic value-object write bind, a Relational Document Layout `INSERT`'s complete
document, the object of assigned members a Postgres document merge binds, a complete
`many`-occurrence array replacement, and the MariaDB `json_contains` candidate an
element predicate binds (`m-sql`) — the `binds` entry is the document
itself, in the same style as a document cell, and the provider adapts it at bind time
(Postgres wraps it as `jsonb`, MariaDB serializes it to `json` text). A text spelling
would put a key order and a separator convention into the golden that no contract
fixes, and would compare two documents `m-document-codec` says are one value as two
different binds.

**A document-valued bind that is a JSON scalar is authored as its plain value.** A
leaf assignment inside the MariaDB document mutation expression (`m-dialect`) binds
a JSON string, number, boolean, or null through `json_extract(?, '$')`, which parses
JSON text. The case authors that value as it authors any scalar (`Solveig`, `42`,
`true`, `null`), and the provider adapts it to the JSON text (`"Solveig"`, `42`,
`true`, `null`) at bind time, exactly as it adapts a composite. No authored form
distinguishes the two adaptations; the statement's own value expression decides
which a bind receives. A JSON scalar has no key order or separator convention, so
the rule above loses nothing here. The array guard's `cast(? as jsonb)` draws a
different boundary: that `?` takes the two characters `[]` because it is a text
argument the dialect spells (`m-dialect`), not a document the codec built.

The complementary rule is on the construction side, not here: binds are built in
canonical logical placement order so a golden document is deterministic to
author (`m-storage-layout`). Deterministic construction and order-insensitive
comparison are complementary — the first makes a golden bind stable, the second
keeps the assertion honest across engines.

#### Canonical literal oracles

Fixture scalar leaves, expected rows/graphs/table state, statement binds, and
document-valued binds are authored in the canonical output of
`m-wire.encodeWire` for their resolved declaration. This is a static corpus
oracle, not another decoder: the harness resolves the location's declared type,
calls `decodeCanonicalWire`, and rejects the case document if canonical decoding
fails. Public `when.objectQuery` predicate literals and `when.write` scalar leaves
are ingress under test and instead call `decodeWire`, so negative cases can
deliberately author noncanonical or out-of-space literals.

Canonical checking is recursive through declared Value Object documents. Opaque
Json values are checked as one recursive JSON value and never treated as inferred
neutral leaves. Null is checked by the enclosing position's presence/nullability
contract, never by the Neutral Wire Codec. Golden SQL text and dialect-native
control binds such as `infinity`, JSON paths, and document mutation paths are
not typed literal positions unless the statement metadata identifies them as
modeled values.

A bind or write value graded against a canonical expectation — a statement
bind, a document-valued bind, or a value derived from a case's neutral write
input — compares by `m-wire`'s variant-aware canonical comparison for its
resolved declaration. At a declared `float32` or `float64` position, including a
Value Object leaf, that comparison observes zero sign, so `-0.0` never equals the
canonical `0.0`. A Json position — an opaque Json value, or a document key its
declaration does not name — compares by JSON-value equality. Row comparison
(*The layered assertion model*, layer 2) is a separate rule: its numerics compare
in decimal space under any authored `tolerance`.

#### Field table

| Field | Interpretation |
|---|---|
| `model` | Descriptor path relative to `core/compatibility/`. An evolution case uses `when.evolve.later` instead. An invalid model for rejection stays inline under `when.model`. |
| `tags` | Coverage and case selection. [Case lanes](#case-lanes) select the executor. |
| `binding` | Database Binding by Dialect Identity. A missing dialect inherits the corpus default (`bindings/default.yaml`). Golden and naive SQL and table state use the resolved placement. |
| `when.evolve.earlierBinding` / `laterBinding` | Each endpoint independently inherits `binding`, then the corpus default. A null earlier model has no binding. |
| `given.apply` | Ordered naive statements after provisioning, before the first golden statement or step, for `conflict`, `writeSequence` and `scenario`. See *Conflict cases* for the concurrent writer's timing. |
| `given.fault` / `given.sessionDefault` | Optional boundary-only inputs. See *Boundary cases*. |
| `when.uow.accessMode` | On `read` and `boundary` the runner selects the matching entrypoint, default `read-write`. A `read-only` invocation requests no `concurrency`. Access Mode is never a root option. |
| `then.tableState` | Rows keyed by resolved location qualifier, then physical table name. Required for a write sequence and a state-graded scenario. |
| `then.tolerance` | Absolute tolerance for inexact numerics only. Omission means exact comparison. |

`then.databaseCalls` counts every statement presented to the port, including
failed, not-executed and unconfirmed calls. Begin, commit and rollback count
none. The count MUST agree with `then.executionLifecycle` wherever stated.
Count every attempt of a retry, including its resolving reads. For a
golden-graded scenario sum the steps. For a write sequence count DML,
reservations and resolving reads. For an `error` or `concurrencySuccess` case
count every statement it authors, the one that raises included. For an `edit` case
count what obtaining its source cost (*Edit cases*). The sections below
define those costs and the read page and deep-fetch counts. State-graded scenarios
do not grade counts.

Where graded, the count defaults to `1` except for `rejected` and `evolution`,
which always cost `0`. A case graded on any other number MUST state it. A read
with empty `then.statements` declares `0`. A golden-graded scenario can total
`0` when every step costs nothing. An edit or a boundary can cost `0`, and only a
boundary case can key its count by dialect (*Boundary cases*).

#### How a case spells an Entity

Route queries and writes by Entity reference (`m-metamodel`, `m-predicate`):
canonical `<namespace>.<Entity>` or a bare local name unique in the case
model. The local name starts capitalized and namespace segments are lowercase.
Result keys follow separate rules. `then.graph` uses the queried Entity's
local name, while `_type` always names the node's canonical Entity.

#### Read targeting (`objectQuery.target`)

A read case and every scenario read step carry `target` only inside
`objectQuery`. It identifies the queried position (`m-inheritance`), which
can be abstract.

Before SQL, the harness checks references and Subtype Selections at
their [active positions](m-object-query.md#target--the-queried-position).
Use `rejected` cases to assert refusals.

Abstract targets materialize complete concrete instances. Every
materialized inheritance participant carries `_type` in `then.rows`,
`expectRows` and graphs. Never project `_type` as SQL. For an abstract
table-per-hierarchy target project the raw tag and derive `_type` from
the `tagValue` map. Concrete-target reads project only the concrete
instance's columns and derive `_type` from the target.

Both assertions use the same SQL (`m-sql` *Read projection*):

- `then.rows` states the full non-Document Concrete Selection Mapping in
  table-wide semantic tier order (root-first ancestry, local declaration
  and canonical concrete order within tiers). Inapplicable cells are null.
- Graph nodes at every level, including `expectGraph`, carry only inherited
  and own members. Omit sibling columns entirely.

Key deep-fetch views by relationship name. For narrowed polymorphic
navigation use `<rel>[<Concrete>,<Concrete>]` with the local relationship
name and family variant spellings in canonical Entity Identity order
without spaces ([view keys](m-read-planning.md#polymorphic-and-narrowed-deep-fetch)).
Equivalent narrowings share a key distinct from the broad view. Use `narrow-outside-relationship-target` for a selection escaping
the relationship target.

Compare roots and relationships as multisets, grading relationship
`orderBy` separately. Compare `multiplicity: many` Value Objects and
scalar collections positionally, preserving duplicates.

#### Structurally empty reads

Only ordinary `read` cases can author an empty statement list. Model-
and query-aware validation requires it exactly when the result position
has no concrete subtype or a page starts at or beyond the declared
`limit`. Every other read executes even if no stored row matches.

Author `then.statements: []`, `then.databaseCalls: 0` and the empty result
(`rows: []`, empty graph root list or `graphs: []`). Omit `referenceSql`
and `storedDataIssues`. Includes and streams follow the same rule. A page
also states `then.page: { hasNext: false }`.

A live root with an empty Include position still authors statements for
the root and each live level. The empty level has no statement and its
loaded view is `[]` or null.

#### Read result form

**Every** read a case asserts is **instance-form** (`m-sql` *Result form*), so it
projects every applicable top-level Value Object `Document` slot (`m-sql`, *Read
projection*). A write's row acquisition is no read a case asserts. What a case
chooses is an **assertion over that read**, never the read itself, keyed on
**where** the read is asserted:

- **A top-level read case** states one result member:
  - **`then.rows`** — a flat observation of the read's **scalar columns**, one row per
    result position. It leaves every top-level Value Object occurrence out: a value-object
    document column is read, and is not stated. A scalar collection and a
    document-resident scalar are scalar columns and are stated. A classified root
    publishes no value, so its row states only its Object Key columns and
    `then.storedDataIssues` names it (*Classified stored data*).
  - **`then.graph`** / **`then.graphs`** — the read's instances (a snapshot graph,
    per-milestone graphs, or a deep-fetch tree), each declared value object decoded
    (`m-value-object`).
- **A scenario or concurrency read step** asserts its read with step-level
  **`expectRows`**, a flat observation of its instance-form result. Unlike
  `then.rows`, a step's row also states each top-level Value Object occurrence,
  as its document. An `access` step navigates an already-materialized snapshot
  relationship and issues no read.

#### Milestone-set graphs (`then.graphs`)

Use `then.graph` for a single-instant graph. For `history` (all milestones)
or `asOfRange` (all overlapping milestones), `then.graphs` is an ordered
array of `{pin, graph}`. Each pin names the milestone's own from-instant
per declared dimension (`valid-time` or `transaction-time`), never the
window bounds. Each graph uses `then.graph`'s shape at that pin and query
target without deep-fetch includes (`m-snapshot-read`).

The eager root query fetches the set in one Database Call. The harness
matches each row's per-axis from-columns to exactly one pin and checks
each partition against its graph. Duplicate pins and unmatched rows fail.

#### Streamed reads (`when.stream`)

`when.stream.batchSize` prescribes keyset delivery of one root at a time
in Continuation Order, independent of representation. Count root positions,
never child rows. Author `then.graph` or `then.graphs` as for an eager read,
preserving membership, order, contents and milestone partition. Do not
use `then.rows`.

Concatenate each page's statements in order in `then.statements` (or the
scenario read step's `statements`). Each page costs `1 + L`: its root plus
one statement per non-elided child level. Count every authored statement.
Grade these properties independently of SQL text (`m-read-delivery`):

- Bind `batchSize` plus one lookahead root, capped at the remaining
  declared `limit`. Deliver at most `batchSize`, excluding the lookahead.
- The first page has no seek. Each subsequent page continues from the
  previous page's last delivered root, using all Continuation Order
  coordinates (null tests for nulls). Milestone edges follow the key,
  with each axis start bound as a canonical instant.
- Stop on a short response or the declared limit. Otherwise continue
  on a full response. Never issue a terminal probe.

A **batch-size pair** shares model, `when.objectQuery` and `then.graph`,
differing only in size and consequent physical observations. Name members
`<module>-NNN-<proof>-batch-size-twin-<batchSize>.yaml`. A static gate
checks agreement on the shared claim by pair identity `<module>-<proof>`.

#### Paged reads (`when.page`)

`when.page` prescribes one window in Continuation Order within the query's
`limit`, independent of representation. Require `size` ≥ 1 and `offset` ≥ 0
in root positions. Never combine with `when.stream` or `then.rows`.
Author `then.graph` or `then.graphs` in Continuation Order plus `then.page`.

Except for [structurally empty reads](#structurally-empty-reads), author
one root statement followed by one statement per reached child level.
Independently of SQL text, check:

- Bind `size` plus one lookahead (capped at the remaining limit after
  `offset`), then `offset` in one `limit ? offset ?` window. The root
  returns at most the requested count, with no capture cell.
- Keep the first `size` roots. `then.page.hasNext` is true exactly if
  more than `size` returned.
- Gather child keys only from kept roots and execute every listed statement.

A paged case that issues a statement requires **`referenceSql`**, the **ordered
whole** the page is a slice of. It is the naive read of the same query with its own
`order by` over the Continuation Order and no `limit` or `offset`, and it projects
each root's identity. A page issuing no statement carries no reference.

The page's window must be uniquely determined. In the ordered whole, adjacent
roots must have distinct identities from the row before `offset` through the
first row after the requested rows, wherever those rows exist. The scan includes
the row after a lookahead or immediately beyond a declared `limit` when it caps
the request. For a milestone-set read, adjacent roots must differ by identity or
milestone edge. Binding tests against a real database prove tie behavior over
storage with a lost constraint (see
[*No tie rule*](m-read-delivery.md#paged-delivery)).

The harness bounds the ordered whole by any declared `limit`, takes the rows the
page requested from its offset — its `size` roots and any lookahead root — and
compares them with the rows the root statement returned **position by position**,
because which ordered slice arrived is the page's claim. The same comparison derives
`hasNext` a second way and grades which root the lookahead is.

#### Sharing Scope invariance

A Sharing Scope governs which published nodes are reused across a result's roots,
which a tree-shaped `then.graph` cannot show. It changes no statement and no Wire
document (`m-snapshot-read` *Node sharing*), so a graph read, a `read` case stating
`then.graph` or `then.graphs`, states one observation at every Sharing Scope, and a
case names none. A binding's runner **MUST** grade each graph read at every Sharing
Scope its API supports.

#### Graph keys and back-reference cycles

Every key in a `then.graph` node is a **declared model member name** — an Attribute
by the name the model declares, never the physical column it is stored under — and
every leaf is that member's canonical Wire Value (`m-wire`). A Value Object
occurrence appears under its own declared name at every depth, a relationship under
its local name (or its narrowed view key), and an inheritance participant
additionally carries `_type`, and a node of any other Entity carries no such key.

Render the requested Include tree, even through in-memory cycles.
A back-reference renders its target in full once and ends the path
(`deep-fetch-past-back-reference`). Reaching an ancestor through
another association still renders the remaining requested subtree.
Render diamond-shared nodes in full at every position.

#### Classified stored data

A result position whose stored state contradicted the declared model publishes a
classification rather than itself (`m-snapshot-read`). Its `then.graph` position
carries `null`, as does its place in the `then.graphs` entry at its own milestone
pin; its `then.rows` row states the columns of its Object Key and no other.
The diagnoses ride **`then.storedDataIssues`** — one entry per invalid
position, in result order:

```yaml
then:
  storedDataIssues:
    - ordinal: 5
      issues:
        - code: stored-data-one-wrong-kind
          entity: parallax.compatibility.Customer
          member: parallax.compatibility.Customer.address.geo
          objectKey: { entity: parallax.compatibility.Customer, key: { id: 6 } }
```

`ordinal` is the position's zero-based place in the ordered result, before a
milestone set is grouped into `then.graphs`, and `issues` is the closed
diagnosis set that position carries — deduplicated within the position and
repeated in every position that reaches the same invalid node. A conforming
read authors the key not at all.

Beside `then.rows`, an `ordinal` also indexes the stated row, so those rows are
stated in result order. An entry whose row states a column outside the Object
Key is refused. At a named position, the comparison reads only the key columns,
both against `referenceSql` and against the binding's published record; every
other row is compared whole.

A **streamed** read states the key exactly as its eager peer does. A delivery
classifies the same positions at the same ordinals — a page size decides nothing
about which roots contradict the model — so the observation is the delivery's own
and never a second eager read's.

An issue names its `code`, `entity`, `member`, and `objectKey` and deliberately
states **no rejected value and no occurrence path**. Both are part of the public
diagnosis (`m-read-delivery` *Evidence a public issue carries*), and neither is
statable here as one comparison: a rejected structured value is a detached
read-only mapping or its JSON text, each compared insensitively to object key
order; the absent-member marker is a language singleton; and a path addresses
array positions a `member` identity cannot. What a case CAN state portably is which
occurrence earned which verdict, which the four fields already fix — and
`given.corrupt` states the rejected value on the other side of the same case, so
a corpus case that corrupts a location and asserts a diagnosis at it already
pins the pairing the evidence fields would restate. The evidence values
themselves are graded per language, against the same stored states.

#### Corrupting stored state

Apply `given.corrupt` in order after loading conforming fixtures and
before the action. Each entry names the canonical `entity`, model primary
`key`, entity-relative `member` path (declared names and integer array
indices as in `StoredDataIssue.path`) and raw JSON `value`. Only this
value bypasses the canonical-literal oracle. Write it without re-encoding.

The addressed Entity MUST be non-temporal. A model key alone cannot
identify a milestone. Static validation and every adapter MUST check
all Entities before any corruption. Other address failures may follow
earlier writes, which need no undo.

Each address MUST reach a Structured Column. Replace the whole named
occurrence, collection or element. Under `Columns` descend directly
into a top-level occurrence's or scalar collection's own Structured
Column. Under `Document` address only members beneath the shared object
root. Never alter DDL.

The corpus grades the six document issues. Direct primary-key columns
cannot be corrupted here. Grade `stored-data-primary-key-null` and
`stored-data-primary-key-undecodable` per language against constructed
rows. Family discriminators are framework-owned and unaddressable.
Use another provisioning model for `stored-data-family-tag-unknown`.

A corrupted Continuation Order member remains reportable. The seek bind
uses the database's comparison value (stored text or cast result under
`m-sql` *Continuation coordinates*), even when different from the raw
logical value the read rejects.

#### Provisioning through another model

Only `read` cases may name `given.provisioningModel`, using the same
descriptor path convention as `model`.

| Role | Model | Owns |
|---|---|---|
| setup | `given.provisioningModel`, else `model` | DDL, fixture validation and loading, `given.corrupt` addressing |
| reader | `model` | query validation and execution, projection, discriminator interpretation, every `then` observation |

Both models must be independently accepted. No Evolution relation is
required. Exclude setup from statements and Database Calls. Fail visibly
if the reader cannot execute against that storage. Name only reader
Entities in issues. Report an unknown tag at the reader's family root
without a member or object key.

### `then.statements`, `then.referenceSql`, `then.rows` (the oracle question)

For a read, `then.statements` grades the implementation's SQL and the
result member grades what the query returns. `then.referenceSql` independently
checks the golden against a deliberately simple formulation of the query.
For a deep fetch it checks the root rows in a single statement.

Where a read issues SQL, `then.referenceSql` is **REQUIRED** for non-trivial
queries (joins, deep fetch, temporal predicates) and **OPTIONAL** for trivial
single-table predicates whose rows are verifiable by inspection. [Paged
reads](#paged-reads-whenpage) have their own rule.

## The layered assertion model

These layers describe a flat read against a freshly provisioned database.
Graph reads and other shapes specialize them below.

1. **Schema conformance** — the model descriptor validates against the metamodel
   schema; the `objectQuery` against the Object Query schema, which reaches the
   Predicate grammar through it; the case against the compatibility-case schema.
2. **Triple equivalence** — load the database from the descriptor + fixture data,
   then assert `exec(then.statements[].sql[dialect]) == exec(then.referenceSql) ==
   then.rows` (the `then.referenceSql` term is included only when present). Row
   comparison is
   order-insensitive, and **numerics compare exactly in decimal space** (never
   through binary `float`), so a `numeric(p,s)` money column matches to the cent
   and a value's type never depends on whether it is whole. A case whose result
   uses an inexact numeric representation — and so
   cannot be authored exactly and differs in scale across dialects — MAY declare
   a `tolerance`, making the numeric comparison `abs(actual - expected) <=
   tolerance`. Booleans compare only to booleans (`true` is never `1`).
3. **Normalization determinism** — `normalize(then.statements[].sql[dialect]) ==
   then.statements[].sql[dialect]`, per the `m-sql` rules (alias scheme `t0,t1,…`,
   sorted binds, whitespace-collapsed, deterministic clause order).
4. **Serde round-trip** — `serialize(deserialize(x)) == x` for **both** the
   `objectQuery` encoding *and* the model descriptor (the descriptor **is** the
   serialized metamodel), in **both** JSON and YAML. When a case declares
   `equivalentEncodings`, each alternate authoring encoding MUST normalize and
   canonicalize to the sibling `objectQuery` — a
   dialect-agnostic check that proves precedence / serialization fidelity and
   authoring defaults (including omitted Transaction Time becoming explicit
   Latest) in the fixture itself.
5. **Database Call count consistency** — for a `read`, `error` or
   `concurrencySuccess` case `then.databaseCalls`, stated or defaulted, equals the
   number of golden statements the case authors for the dialect, in
   `then.statements` or across the steps of `when.concurrency`. For a golden-graded
   scenario it equals the sum of its steps' `databaseCalls`, and for an edit of a
   constructed source `0`. These hold on both lanes (*Case lanes*). For a relationship
   or deep-fetch case execute every statement and compare the assembled graph
   against `then.graph`.
   Apply these rules per page for streams, grading the page partition
   separately (*Streamed reads*).

For each live child level, compare its `IN` binds as the unordered set of
distinct parent keys from the preceding level. Implementations MUST NOT
sort keys at runtime to match the fixture. Execute no child SQL for empty
keys, positions without concrete subtypes or back-references.

A path-root guard (`appliesTo`) gathers only guarded roots' keys. Count
paths with equal resolved source sets as one navigation and different sets
separately even if they overlap or subsume one another. Guards create no
view key. Omit the relationship for roots outside every guard.

Check the child as-of suffix separately. Derive it independently from
root Temporal Selections matched to child dimensions, Valid Time before
Transaction Time: `infinity` for latest and `[D, D]` for an instant.
Non-temporal children have no suffix.

For a writeSequence case inserting keyless rows of a `key-sequence` entity, the
harness derives the **PK-generation oracle** from the declared `pkGeneration`
settings alone (*Reservation statements*, below), proving the golden's
hand-authored keys follow the declared block reservation, gaps, and stride.

### Write-sequence cases

A **writeSequence** case proves a write contract by *application*, not
introspection. The harness provisions a table, **applies the ordered DML golden
SQL in order** (each `then.statements` entry with its own `binds`), then asserts
the resulting rows equal `then.tableState`. This covers milestone-chaining
temporal writes (`insert` / `amend` / `terminate` and the bitemporal `*Until`
trio), batched non-temporal writes, and ordinary `delete`. The DML statement count —
every `then.statements` entry but a reservation (*Reservation statements*, below) —
MUST equal the sum of the `when.writeSequence` steps' declared statement counts, and
`then.databaseCalls` MUST equal that total plus the reservations plus the resolving
reads the sequence owes (*Resolving reads a write owes*, below). A grouped effect is one statement and
one Database Call however many keyed effects it applies, so where PostgreSQL
groups effects that MariaDB runs one statement each, the dialects' counts
differ and the case is authored once per dialect. A keyed step's `rows` is a
writeSequence authoring convenience: that many one-row keyed instructions
(`m-unit-work` *Write instruction vocabulary*) of the step's `mutation` on its
`entity`, submitted in order within the step's one choreography unit. A scenario
write states each keyed instruction as its own submission instead (*Buffered keyed
write instructions*, below). A
Transaction-Time-Only `amend` declaring **one** statement is the guard that keeps
the current milestone every assigned value of which it already holds
(`m-temporal-write` *Unchanged milestones*): its golden assigns `in_z` to itself on the
milestone's address and gates on the observed `in_z`, the harness checks that its
row assigns exactly the values the case's history leaves current, and a later
step finds that milestone still current. Such a case states the dialects whose
count proves a guard (`m-dialect` *Unchanged-row count*) and no other. The model descriptor's serde round-trip (layer 4b) still
runs; there is no `when.objectQuery` to serde (layer 4a) and no normalization
difference — the DML golden SQL is normalized to a fixed point exactly like read
SQL (layer 3).

A **value-object** column's neutral write input (①) value is **always** the literal
document (a JSON object, a JSON array, or `NULL`), whatever members it holds, while
an object at a **scalar** attribute is no value its codec admits; the two are
disambiguated by the field's declared metamodel role (resolved from the member
the Entity Mapping places on the Column), not by the value's shape (`m-value-object`,
`m-storage-layout`).

A step MAY instead be a **target** write: it carries one `row`
rather than `rows`, a `mutation` of `amend` / `amendUntil` (an amendment),
`replace` / `replaceUntil` (a complete replacement), `delete` (a deletion), or
`terminate` / `terminateUntil` (a termination), and exactly one caller's
revision member — `ifVersion` or `ifTxStart` — exactly as
`write-instruction.schema.json`'s target instruction does (`m-unit-work` *Write
instruction vocabulary*). Its row carries no `observedVersion`: the stated
revision is the step's whole condition, and its golden gate binds that
revision. A replacement's ① names the members the caller states; the members it
omits are written empty in the golden, which is what distinguishes it from a
patch of the same row. A deletion's or termination's ① names the key alone. A temporal target step
carries its window as a keyed temporal step does — `validFrom` and, when
bounded, `until` on a Bitemporal Entity, neither on a Transaction-Time-Only one —
beside `at`; its starting inactivation's gate binds `ifTxStart`, which the
case's own history leaves as the starting milestone's `in_z`.

A writeSequence case MAY set **`given.fixtures: true`** to load the model's
fixtures **before** the ordered DML (instead of starting empty) — so a sequence
can mutate a *pre-existing* persisted row. The original rows exist, the ordered
DML mutates them, and the asserted table state shows which rows changed or
were removed.

#### Reservation statements

An insert row omitting a `key-sequence` key (`m-pk-gen` *Native key sequences*)
is **keyless**: the key is allocated at the insert's call, from a block a native
reservation holds. A reservation is one of the case's Database Calls, so its
statement is golden, tagged **`purpose: reservation`**, and listed in
`then.statements` in execution order, before the write that binds its keys. Its
own acquisition runs it and it commits on its own (`m-execution-lifecycle`), so it
counts toward `then.databaseCalls` and never toward a step's declared
`statements`. Only a writeSequence's `then.statements` carries one.

A step's keyless rows take keys, in row order, only from the blocks its own
reservations reserve, in order, and a step reserves a block only once the one
before it runs out: each step is a unit of work of its own, so what one step's
block leaves unused is abandoned rather than handed to the next step. Each reservation of an allocator answers the block after the
one its previous reservation in the case answered: the first starts at
`initialValue`, each next one `batchSize × incrementSize` higher, and a block holds
`batchSize` keys `incrementSize` apart, clipped to the key range. The keys a
keyless row binds and stores are authored as literals.

The harness grades a reservation independently of any implementation's
allocator. It provisions each `key-sequence` allocator's native sequence beside
the tables, where the binding places it, from the declaration alone. It derives
every key and reservation from the declarations as above, checks each golden
insert's binds against those keys, runs each golden reservation and requires it to
answer its block's first key, and after the last statement requires the sequence's
next reservation to answer the block after the case's last, or, where that block
lies past the key range, to fail with the dialect's exhaustion code (`m-dialect`
*Native sequences*).

#### Resolving reads a write owes

`then.databaseCalls` counts every Database Call (`m-execution-lifecycle`), so a case's total
is the DML it authors plus the **resolving reads** its choreography owes — the
reads a unit runs to hold the state it writes against. This section states how
many of those a case document accounts for and where they run, never what
entitles a verb to write: `m-unit-work` *Write value provenance* owns which
values a value-taking verb accepts, and `m-planned-step` *State Observation*,
with `m-unit-work` *Observation ownership and lifetime*, owns what a surviving
write against existing state retains,
which is what `delete`, `terminate`, and `terminateUntil` answer to — those
verbs take no position on provenance at all.

A source is **not** a transaction, but a source write is admitted only by a read
of its own attempt (`m-unit-work` *Current-attempt source admission*), so every
resolving read a unit owes runs inside the transaction of the unit that writes.

The count is structural, derivable from the case document and its model alone.
For each choreography unit — one `writeSequence` entry, or one ungrouped scenario
write step — it is **one read per target Entity** the unit writes against existing
state:

- **one per Entity, not per row**: one read resolves every row of that Entity the
  unit addresses, which is what a caller holding several writes of one Entity
  does. A read *interleaved between* two writes would force-flush the first and
  destroy the batch collapse the goldens pin, so all of a unit's reads precede
  all of its writes.
- an **insert OPENS** its row, so it owes none;
- a row an **earlier entry of the same unit inserted** owes none: that is
  read-your-own-writes, and no read could return a row the flush has not written;
- a **target** entry resolves no source: its caller states the object
  and the revision. Under the Locking strategy its target Entity's Effective
  Concurrency Strategy takes, it owes instead **one acquisition per object** —
  the locked point read that participation requires (`m-unit-work` *Target
  writes*) — and none under Optimistic. A temporal one also owes the **coverage
  reads** its flush makes for the window its entries reach together
  (`m-temporal-write`), counted below — none for an object whose acquisitions,
  under Locking, already read rows covering that window (`m-unit-work`
  *Retained starting rows*): a Transaction-Time-Only object's always do, and a
  Bitemporal one's do where the rectangles the case's own history leaves current
  at each `validFrom` cover it. Under Optimistic a Transaction-Time-Only object
  none of whose unit's writes assigns — every one a termination — owes none
  either: needing nothing of its current row but the key and `in_z` its callers
  state, its write settles at planning without reading (`m-temporal-write` *A
  target write*). A live read may stand in for an acquisition, and
  whether one does can vary with what the caller still holds (`m-unit-work`
  *Target writes*), so these counts are derivable only for an object its unit did
  not read first. A case that reads one before a Locking target write is a
  state-graded scenario, whose count is not graded (*State-graded scenarios*).

A **grouped** scenario write step owes no resolving read of its own: its group's
find steps are what publish the values it settles against, and those finds already
declare their own `databaseCalls`. What it owes at its own call is what its target
submissions cost: under the Locking strategy each object its target submissions
write owes one acquisition at its call, as a target entry's does above; under
Optimistic none. The coverage reads its writes' Flush makes are owed by the step
that presents that Flush (*Which step a statement belongs to*), which is the
write step itself only when it is its group's last. An empty amendment owes nothing, being dropped
with no database work (`m-unit-work` *Target writes*). A temporal object whose
write defers owes its uncovered parts to the flush's coverage reads, counted as
below:

- a **target** submission observed nothing, so it reads its object's one part —
  the enclosing window of its entries on a Bitemporal object, the current row on
  a Transaction-Time-Only one — except that under Locking its acquisition already
  holds a Transaction-Time-Only object's current row, and under Optimistic one
  assigning nothing on a Transaction-Time-Only object, a termination, needs no
  cell of that row: it does not defer, reads nothing, and settles at planning
  like any write a find observed;
- a write through the value of an insert an **earlier flush of its group**
  executed reads its object's one part the same way, since the insertion's
  authority observed nothing;
- a write settling against a find reads, on a Bitemporal object, the part of its
  requested extent the find's rectangle leaves uncovered, and on a
  Transaction-Time-Only object nothing, its find having observed the current row.

Every such count is structural, from the case document and its model. A target
submission whose cost would depend on anything else — an acquisition a live read
or pending write could stand in for, or a Bitemporal Locking acquisition's held
coverage, which is stored state the document does not state — belongs to a
state-graded scenario (*Buffered keyed write instructions*).

Each **conflict attempt** owes one, because every attempt settles against a
state of its own (*Conflict cases*).

A Bitemporal entry's resolving read is pinned at the Valid-Time instant the
entry's `validFrom` states, because a source-backed write starts where its source
was read (`m-temporal-write` *Observed writes span their requested extent*); one
read per Entity becomes one per Entity and pin.

A unit whose observed write reaches current coverage its sources did not observe
also owes the **coverage reads** its flush makes (`m-sql` *Requested ranges*),
counted in the Database Calls of the entry that flushes it, or of the scenario step
whose call presented that flush (*Which step a statement belongs to*). Where a
case's own fixtures and earlier entries leave that coverage known, the count is
derivable like every other. Coverage reads are the statements the flush
actually issues, not one per object: `m-unit-work` *Shared coverage acquisition*
and `m-sql` *Requested ranges* state which objects share a read, and a case's
count follows them. Each read's bound and a span's are an implementation's own, and
a case stays beneath them.

A resolving read, a Locking target's acquisition, or a coverage read is counted
and never authored: `then.statements` is the DML a case states, so none appears
in it, and none names a statement index in `then.executionLifecycle` either (*The
execution lifecycle oracle*).

### Conflict cases (`m-concurrency`)

A **conflict** case proves optimistic-lock conflict detection and the
**`m-auto-retry` retry contract** end-to-end by the **affected-row count** each
attempt's golden statement leaves behind. It carries a **`when.attempts`** retry
sequence — an ordered list of golden keyed `UPDATE`s, each with its own
`statements` + `affectedRows` + `write` (its neutral input). The harness loads the model's
fixtures (the versioned row exists), applies an OPTIONAL out-of-band
**`given.apply`** (naive statement entries simulating a concurrent transaction
that bumped the version or removed the row), then applies each attempt in order
and asserts its affected-row count: a stale-version attempt affects `0`
rows (the zero-row shortfall, the `updatedRows != 1` signal), and
a retry that re-reads the now-fresh version and re-applies affects `1`. Every
attempt but the last therefore comes up short; the last comes up short only under
a policy that leaves it unreplayed (below). The final
`then.tableState`, when authored, states the committed rows the attempts leave —
the retried write's when the last attempt meets its count, the concurrent
writer's when it comes up short. Golden SQL lives per attempt, so there is no top-level
`then.statements`. As with writeSequence cases, only the descriptor serde
round-trip and the golden-SQL normalization layers apply (there is no
`when.objectQuery`).

**The interference a conflict case describes must be one a correct client can
meet.** A conflict write is settled against a value a real read of its own
attempt published — one of the calls `then.databaseCalls` counts (*Resolving reads
a write owes*) — and `given.apply`'s concurrent writer commits, on another
session, BETWEEN that read and the write it invalidates; a later attempt reads
the state that writer left. That is why an attempt's `observedVersion` is a
declared fact cross-checked against the read rather than evidence handed to the
write. That ordering is reachable only under the **Optimistic** strategy, whose
read takes no lock. A Locking target's read holds the shared row lock its keyed
write is licensed by, so nothing can commit against it in between: a case that
stages one is describing interference no client can meet, and the zero-row
outcome it would grade says only that the framework's own locking failed. The
conflict shape is therefore Optimistic-only, and the
Locking arm of the zero-row classification — the non-retriable stale
write, and the never-retriable missing target an unversioned target earns — is a
language-internal claim about the planner, the affected-row enforcer, and the
retry loop rather than a corpus observable.

That ordering also needs **Read Committed**. Above it, the read fixes the
attempt's snapshot, so the write meets the row the writer changed as a
serialization failure — or, where the read takes a shared lock, the writer
cannot commit at all — rather than leaving the zero-row shortfall an attempt's `affectedRows` grades (`m-db-port` *Adapter
profile*). A case that stages `given.apply` therefore resolves its attempts to
`read-committed`, and one whose `when.uow` or `given.databaseOptions` resolves
a stronger level is refused before any read. That race is a two-session case's
to witness.

The write's target is **non-temporal**, and a case whose target is temporal is
refused rather than run. A temporal write settles against a whole observed
milestone, which no conflict attempt's row can state: its race is a scenario of
two interleaved `uow` groups whose losing group's fate `then.units` states
(*Grouping steps into one unit of work*, *Unit fates*), and its retry loop is a
`boundary` case's (*Boundary cases*).

The authored attempts are the attempts of **one** outer invocation: an
implementation's own bounded retry loop replays the conflicting attempt, and each
replay is the next authored attempt (`m-auto-retry`). The effective bound for
these shortfalls is zero when the policy disables optimistic conflicts and
`maxRetries` otherwise. Refuse a case before any read if it authors more retries
than that bound or ends with a shortfall while a retry remains. An invocation
that replays past the last authored attempt, or ends before it, fails the case.

### Scenario cases (`m-unit-work`)

Execute steps in authored order over one provisioned database. Optional
`given.apply` runs after fixtures and before the first step as setup,
making the case `single-connection` run-only. For golden grading the
harness checks each step's Database Calls and executes authored SQL
without compiling queries. Check final `then.tableState` when present.

An ungrouped write commits unless `rollback: true` aborts its unit after
the call. Author statements already presented even on abort. A zero-call
write without SQL may be an empty update, a deferred grouped write or an
aborted buffered write owing no read.

#### Grouping steps into one unit of work (`uow`)

Only read and write steps MAY carry `uow: <label>`. A label holds one
transaction on one connection across its steps, which may interleave
with other groups. Grouped reads assert `expectRows` from that transaction
including its own writes. Ungrouped finds run on the autocommit connection,
except a read of a pinned view that a `mutate` names (*Lifecycle action steps*).

Each group is one attempt. Commit after its last step unless `then.units`
states `rolledBack` for the whole group. Never state a grouped step's
fate individually. Reject before execution an optimistic-conflict rollback
case that would replay. Disable optimistic conflict retries or set the bound to zero.

#### Which step a statement belongs to

A golden-graded scenario lists each statement at **the step whose call presented
it to the database**. An ungrouped step presents its own statements, its commit's
included; one carrying `rollback: true` runs no commit, so a keyed write it
leaves buffered presents nothing. Inside a `uow` group a keyed write step's call
queues its writes rather than presenting them: they reach the database in the
next Flush its group runs (`m-execution-lifecycle`), and that Flush belongs to the
step whose call ran it.

- A **find** runs a Flush of what its group has pending before it reads, and
  lists that Flush in its **`flush`** member. Its `statements` stay its read: the
  root statement and its include levels, or its delivery's pages. A find whose
  group has writes pending carries `flush`, and one whose group has none carries
  no `flush`; an empty amendment issues no DML (`m-unit-work` *Empty updates
  issue no DML*) and leaves nothing pending.
- A **predicate write** step runs a Flush of what its group has pending and
  executes in it, so its `statements` list that whole Flush: the statements of
  the writes its group had pending first, then its own statement, last.
- The group's **commit** flushes what is still pending after its last step, and
  that Flush belongs to the last step, as an ungrouped step's commit belongs to
  it. A group its callback abandons (*Unit fates*) runs no commit: what it still
  has pending after its last step issues nothing (`m-unit-work` *Abort*).

A **keyed write** step of a group therefore lists what its own call presents and,
when it is the last step of a group that runs to commit, its commit's Flush. A
keyed write step that is not its group's last, or that ends a group its callback
abandons, lists no statements, since its call presents none: what a Locking
target submission acquires at its call is counted and never authored
(*Resolving reads a write owes*). A step's `databaseCalls` counts everything its
call presented — its `flush`, its `statements`, and the reads it owes. Wherever a
scenario's statements are read as one sequence, a step's `flush` precedes its
`statements`.

Never split a Flush between steps, even when it settles in several stages
(`m-unit-work` *Flush stages*) or Write Group formation combines queued
writes.

#### Settling against a grouped find

Only observed keyed submissions in a `uow` group may name `on`. It belongs
to the submission, never the write step, and names one earlier source
in that group:

- A find's step index. The find MUST have observed the key. Settle
  against that observation's milestone or version, never case state or
  another find. On a Bitemporal target `validFrom` MUST equal the find's
  Valid-Time pin.
- An accepted insert submission's pointer `/scenario/<n>/write/<k>`.
  Revise its returned value under `m-unit-work` *Insertion authority*.

Without `on` use the group's own insertion if present, else the latest
reading of that key. Ungrouped existing-state writes follow *Resolving
reads a write owes*. Cases settling against a find are
`query-result-dependent` and run-only.

Keep observations distinct even for one key. A Bitemporal close addresses
the observed rectangle's exclusive Valid-Time end. Transaction-Time-Only
and versioned Non-Temporal gates bind the observed Transaction-Time start
and version respectively.

#### Aligning a target submission

A target submission of a golden-graded step names no find: its caller states the
revision it starts from, and that revision is what its golden is aligned with.
Every existing-row statement addressing its object belongs to it, a grouped
effect read as the lone statement each of its source rows stands for (`m-sql`
*Grouped effects*). Under Optimistic a temporal target's starting row is closed or
guarded exactly once, gated on the stated `ifTxStart`. On a Bitemporal object that
row is the rectangle holding `validFrom`, so its statement addresses the earliest
Valid-Time end of the object's statements; each later rectangle's gates on its own
start, which the table state grades. Under Locking its start was proven when its
row was acquired, so no statement states it, and the table state grades what the
write did. A versioned target's statement gates on the stated `ifVersion` and
advances it, as a write settling against a find does on the generation that find
observed. An empty amendment, and a write of the object a Temporal Conflict of its
flush names (*Unit fates*), address no statement; another write of that flush
may address none, since the refusal precedes the execution of every write of its
Write Group (`m-unit-work` *Shared coverage acquisition*). What a target write does
depends on stored state it does not state — what its read returns, or whether its
gate matches a row — so a case carrying one is query-result-dependent and
run-only.

#### Streamed read steps (`stream`)

A scenario read step MAY declare `stream` as in [Streamed reads](#streamed-reads-whenstream).
Require `uow` and omit `includes` and `expectGraph`. List one root statement
per page in delivery order and count those calls plus the step's Flush.
Grade the same page partition as for a streamed case. Compare `expectRows`
positionally across all pages, unlike an eager find's unordered rows.

A write naming the step with `on` uses the recorded delivery evidence
even after its page closes. Re-reading a key records another observation
as a second find would. The case is run-only.

#### Paged read steps (`page`)

A scenario read step MAY declare `page` instead of `stream`. Require `uow`
and omit `includes`, `expectGraph` and `hasNext`. Grade one atomic root
statement and required `referenceSql` under [Paged reads](#paged-reads-whenpage),
including window uniqueness and positional comparison. Compare `expectRows`
in Continuation Order. The page sees its group's flushed writes and takes
the shared lock in that statement under Locking. A page issuing no statement
belongs in a `read` case.

#### Predicate-selected write instruction

`compile`, `run` and API no-drift checks consume the canonical
[write instruction](../schemas/write-instruction.schema.json) at
`/scenario/<n>/write`, never aliases or operations inferred from goldens.
A predicate write names an unversioned, non-temporal target with no
Valid-Time bounds or Transaction-Time context.

| Field | Required | Rule |
|---|---|---|
| `mutation` | yes | one of `amend`, `replace`, `delete` |
| `target.entity` | yes | exact concrete descriptor entity the write begins from |
| `target.predicate` | yes | one schema-valid `m-predicate` node; a set-based write shapes no result, so the Object Query clauses have no spelling in this position |
| `assignments` | only `amend` | ordered `{attr, value}` data, unique, and empty for the empty amendment, which emits no statement (`m-predicate-write`); `attr` names an assignable qualified top-level attribute or value object. An attribute takes a neutral scalar/null literal; a value object takes its complete object/array document or null according to its declared multiplicity/nullability. |
| `row` | only `replace` | the selected objects' complete writable state, keyed by member name like a keyed row and possibly `{}`; it is completed as every replacement is (`m-unit-work`), and a primary-key member it states is accepted and never written (`m-predicate-write`) |

Exactly direct predicate-write steps require `expectAffectedRows`, never
buffered submissions. Assert the verb's count of matched (including
unchanged) or deleted rows, zero for an empty mutation. Compare against
`stepAffectedRows` separately from lifecycle counts. A group's earlier
pending writes contribute to its Flush but never to this count.

Delete takes neither assignments nor row. Emit `set` columns and binds in
Entity Layout order. Reject versioned or temporal targets before judging
the predicate (`set-based-write-target-unsupported`) and inheritance-family
writes before SQL. Validate predicate grammar and Entity scope, duplicate
and unassignable assignments (including framework-owned ones), and
undeclared, unassignable or missing required replacement members.

A non-trivial scenario read without `page` MAY carry `referenceSql`,
with the same string-or-dialect-map shape
as `then.referenceSql`; it is self-contained (rather than reusing golden binds)
and must agree with its golden rows as the third oracle.

##### Buffered keyed write instructions (the ordered flush buffer)

A scenario write step MAY carry an **ordered buffer** in place of a single
instruction: `/scenario/<n>/write` is then a list of **one or more submissions**
a single unit of work accumulates and **flushes together** (`m-unit-work`
*Authored write order*), each addressed by its own pointer
`/scenario/<n>/write/<k>`. Each entry **references** the canonical
write-instruction `$defs` rather than redefining them: a keyed or target entry
is one serialized write instruction — `mutation`, `entity`, its one `row`, and
`validFrom` / `until` — beside only the case context `at` and the entry's own `on`
and `expectError`, so one pointer names one verb call writing one object. The
entries are told apart as write-instruction serde tells documents apart: a
`target` names a **predicate** write, a `row` stating a revision (`ifVersion` or
`ifTxStart`) a **target** submission, and a `row` stating none a **keyed** one. In
a golden-graded case every entry is a **keyed** instruction (the
`write-instruction.schema.json` `keyedWriteInstruction`) its verb accepts, never a
source-authorized `replace` / `replaceUntil`, or a **target** submission (the
`targetWriteInstruction`, stating exactly one of `ifVersion` and `ifTxStart`)
whose cost the document alone states: the only
submission of its group naming its object, of an object no earlier find of its
group may have returned a row of, and, under the Locking strategy, of an Entity
with no Valid Time (*Resolving reads a write owes*). A find may have returned a
row of every object of an inheritance family its include paths reach, whose rows
its document need not state, and of an object of its root's family unless its
stated root rows omit that object. Its golden aligns with the revision
its caller states ([target alignment](#aligning-a-target-submission)). A state-graded case's
buffer MAY also carry such a replacement, whose coverage depends on what its
flush reads, any other target submission, a submission its verb refuses, and a
**predicate** write (*State-graded scenarios*, below). A predicate write executes
at its submission, after a Flush of the entries buffered before it, so a later
entry flushes after it. The golden SQL of the Flush that delivers the buffer is the
**independent expected lowering of that flush**, listed at the step whose call
presented it (*Which step a statement belongs to*) — the buffer's own step when it
is ungrouped or its group's last, else the find or predicate write step that next
flushes its group, and nowhere when an abort discards the buffer unsent — and
never the source an adapter deduces the writes from, so the step encodes
**every** requested mutation explicitly and an adapter exercises the flush from
the instructions themselves. Valid-Time bounds are `validFrom` and `until`; the
Transaction-Time instant rides as Clock-context `at`, never an instruction field.

A buffer can span one object or many. Check each keyed row's member
names against its Entity independently. Grade coalescing and authored write
order through the executed goldens and `tableState` or `expectRows`. For one
identity an insert followed by amendment writes the final value once, unless a
write authored between them keeps the two apart, when the amendment emits its
own statements after the insert's (`m-unit-work` *Where a combined write
stands*); an insert followed by deletion emits what `m-unit-work`
*Insert-then-delete cancels* says.

A case whose SQL depends on the Effective Concurrency Strategy SHOULD state
the Concurrency Preference that produces it, through `when.uow.concurrency`
or the root default (*Root configuration*). The harness executes the authored
SQL under either preference. `m-concurrency` determines the strategy per Entity.

`when.uow.isolation` selects the portable level every boundary opens at,
including held sessions and scenario groups. The adapter or provider maps it
to engine operations. These cost no Database Call and appear in no golden SQL.
A runner opening no boundary applies no level.

#### State-graded scenarios (`grading: state`)

A golden-graded group pins one lowering of every Flush it runs, each at the step
that presented it (*Which step a statement belongs to*). Where `m-unit-work`
*Write Group formation* leaves which statements a flush issues, or their order, to
the implementation in a way a case cannot pin, any lowering producing the effects
that module specifies conforms, so the case is graded on its state instead.
A scenario declaring top-level **`grading: state`** is graded on the state
it states. Such a case states its inputs — its steps and their submissions — the
refusal each submission's verb raises, each group's fate (*Unit fates*, below), and
the **complete** final `then.tableState`: every row, current and history, of every
table a submission writes. Its steps are finds and buffered write steps. A step carries only what such a step is run by or
graded on — a find its `objectQuery`, `equivalentEncodings`, `stream` and
`expectRows`, a write step its `write`, and either its `uow` — beside `databaseCalls`,
which MAY be stated and is not graded, and `note`. Any other step member is refused:
an action, golden SQL (`flush`, `statements`, `referenceSql`), a graph or identity
observable, and a step-level `on` or `expectError`, which belong to a submission,
are all things nothing a state-graded run reports could grade. `then` states no
`executionLifecycle`, whose events name golden statements. The case is
`compileEligibility: run-only`, since no golden exists for a compile lane to
compare against.

Every write step of a state-graded case belongs to a `uow` group, and every
group's fate is stated. A submission declaring **`expectError`** is one its verb
refuses at the call, before anything is buffered; the entry stands for a caller
that catches the refusal and continues in the same unit of work, which keeps
every earlier submission. A refusal the caller did not catch would end the
callback and roll the unit of work back, and a flush failure dooms the unit of
work whether caught or not (`m-unit-work` *Abort*). The refusals a submission may
declare are a closed vocabulary naming refusals `m-unit-work` owns:

- `write-evidence-already-claimed` — the write cannot join the pending writes of
  its object under its Inheritance Family's primary key (`m-unit-work`
  *Observed-State Coalescing*, *Same-transaction write coalescing*);
- `write-evidence-inserted` — a target write of an object its unit of
  work admitted an insertion of (`m-unit-work` *Target writes*);
- `write-evidence-consumed` — a source-backed write whose source reaches no
  state its unit of work still protects, such as one whose object an earlier
  flush of that unit of work deleted (`m-unit-work` *Observation ownership and
  lifetime*);
- `write-precondition-failed` — a target write under Locking whose stated
  revision the row its acquisition holds does not stand at, or for which no row
  stands: a failed precondition refused at the call (`m-unit-work` *Target
  writes*).

The harness grades that a state-graded case is **consistent**, not that SQL
produces it: it provisions, reads back the rows the case starts from, and proves
the stated rows against them. A table no committed predicate submission writes
keeps every row of a key no committed submission names exactly as it started.
Every row of a temporal table is a starting row, unchanged or closed at a
committed group's Transaction Instant, or a row such a group opened, current or
closed by a later one, and every starting row survives so. No two current rows of
one key overlap in Valid Time. An already-claimed refusal meets an earlier write of
its object still pending in its group — no find of the group runs between them —
and an inserted-object refusal is a target write of an object its group
inserted earlier. A rolled-back group's instant stands on no row, and what only it
names stands as it started. A flush failure names an object the failing flush
writes, through a submission still pending when that flush began and its
Shortfall can arise from. The document's own rules are
refused before any database: a submission's `on` resolves as *Settling against a
grouped find* states, every `then.units` label names a group, a flush failure is
reported where the group last flushes, and one group's submissions state one
Transaction Instant. A find flushes what its group has pending, and so does a
predicate submission that writes something, which then executes in that flush;
so neither an already-claimed refusal's earlier write nor a failing flush's
submissions are separated from it by either, and a flush failure a predicate
submission's flush reports is at that submission's step. An empty predicate
submission opens no flush (`m-predicate-write`) and separates nothing. For a committed group the independent evidence that the
stated rows are right is each language runner's real-database run against them.

An adapter runs a state-graded case through its public verbs alone and reports
what the run left (`m-conformance-adapter` *Unit fates*): each group's fate, each
refusal at its submission's pointer, each find's published rows, and the tables read
back. It reports no emissions: nothing grades which statements a flush chose.

#### Unit fates (`then.units`)

**`then.units`** states each `uow` group's fate as one unit of work, keyed by its
label. **`outcome`** is `committed` — the group commits after its last step, the
fate a golden-graded group stating none takes — or `rolledBack`: the group rolls
back after its last step instead. A rolled-back group stating no flush failure is
one its callback abandons once its last step has run, so the writes it still has
pending issue nothing (`m-unit-work` *Abort*). A group stating a
**`flushFailure`** is one a flush ended: `at` is where that flush ran — the
group's last step, where that is a find or a write step whose predicate
submission runs the group's last flush, or `commit`, where
the group's last step leaves writes pending — and `entity` and `key` are the
object the failure reports, beside exactly one of `shortfall`, its Shortfall
(`missingTarget` / `staleWrite` / `optimisticConflict` / `failedPrecondition`,
`m-planned-step` *Affected Rows Policy*), or `error`, a flush failure that is no
Shortfall — `temporalConflict`, a close the attempt's instant cannot follow
(`m-unit-work` *Closes the instant cannot follow*) — matching the error's own
payload rather than a statement index. A failed flush ends the unit of work, so
the group rolls back and nothing it did stands. A Temporal Conflict is a
recoverable conflict. When the policy enables temporal retries (`m-auto-retry`),
each replay runs at the group's same `at` and refuses again. Report the failure
when no replay remains.

A golden-graded group's flush failure is graded on the golden of the step that
presented the failing flush (*Which step a statement belongs to*): the step `at`
names — a find's `flush`, or a predicate write step's `statements` — or, where
`at` is `commit`, the group's last step. A grouped effect is read as
the lone statement each of its source rows stands for, affecting the rows the
effect returns that row's ordinal for (`m-sql` *Grouped effects*). For a
Shortfall, exactly one statement addressing the object it names affected no row,
gated where
the Shortfall is a gate's — an optimistic conflict, or a failed precondition,
under `concurrency: optimistic` — and ungated otherwise, so a rollback that merely
discarded writes that all succeeded fails the case rather than passing on the
rollback. A Temporal Conflict is refused before the close it names executes, so
no statement of that flush addresses its object.

#### Root configuration

`given.databaseOptions` configures `retry`, `concurrency` and `isolation` at
connect. `when.uow` requests options at the outer invocation. A runner MUST
pass each record to its own seam, preserving omissions and never supplying
`null`. `m-execution` (*Option resolution*) owns built-in defaults, precedence
and joins. The harness uses the same resolution for its sessions and strategy.

A `read` runs in a transaction exactly when `when.uow` is present, even if
empty. A standalone read or stream takes no transaction options from the root.

#### Lifecycle action steps

A golden-graded Object Query read carries a non-empty `statements` list and
executes its own read. Retained snapshot access is an action, never a cache-hit
form of an independent read; a state-graded read states no authored SQL.

Beyond read and write steps, a scenario carries **action steps** over an
already-published value or a value handed to a keyed write verb. An action
carries an **`action`** verb, an **`on`** source where applicable, per-step
`databaseCalls`, and the same per-step observables as a read.

| Verb | Meaning | Targets | Module |
|---|---|---|---|
| `mutate` | edit an object by assigning the members in `set`, without SQL | prior object (`on` required) | `m-edit` |
| `access` | navigate an already-loaded relationship, without SQL | prior object (`on` required) | `m-snapshot-read` |
| `insert` / `amend` | hand the keyed write verb a value of stated provenance (`value`) | a value (`on` inapplicable) | `m-unit-work` |

**`on` is REQUIRED for `mutate` and `access`** and names the earlier step whose
result the action uses. Every `on` index MUST name an earlier step; a forward,
self, or out-of-range index is a harness failure.

##### Keyed write action steps (the value's provenance)

The `insert` / `amend` action verbs name the **keyed write verb** a client calls,
and what such a step observes is which verbs accept the **value** it is handed.
Provenance is a property of that value rather than of a prior step's result, so
the step names no `on`; it carries a **`value`** token instead, drawn from the
closed arrangement vocabulary over the partition `m-unit-work` *Write value
provenance* fixes:

- **`unmanaged`** — no managed read produced the value.
- **`thisSource`** — a read through the **very source this verb writes through**
  admitted it as valid stored Entity State.
- **`anotherSource`** — a read through some **other** framework-managed source
  admitted it as valid stored Entity State, the same store or not.

A `thisSource` value handed to `amend` MAY also state **`sourceRead`**, the
read that published it when that read ran outside the writing attempt:
`standalone` (a read in no transaction), `readOnlyTransaction` (a read of a
read-only transaction that committed before the writing one began), or
`earlierAttempt` (a read of an earlier writable attempt). Omitted, the read ran
in the writing attempt itself. Provenance is unchanged — the same source
produced the value — but the value licenses no write (`m-unit-work`
*Current-attempt source admission*), so such a step declares
`expectError: write-evidence-unavailable`, and the schema requires it. Because
the value is unchanged, every such step is also the empty amendment that
admission precedes.

Arrange each managed provenance through actual reads, never a marker,
stub, synthesized state or substituted classifier. Supply a second
framework-managed source for `anotherSource` even in a single-lifecycle
runtime. Report inability to witness it if none can be arranged.

The schema requires `lane: api-conformance` and only keyed write action
steps throughout such a scenario. The API suite runs it as one ordered
execution. No golden SQL is authored. Each step and the total state
`databaseCalls: 0`, excluding arrangement reads. Verify no durable effect.
An `insert` MUST declare `expectError`. Without `expectError` the verb
must accept the value, possible here only for an unchanged `amend`.
Author writes that emit SQL in a shape that grades it.

Only `mutate` admits `set`. Without it the edit assigns nothing. A later
`mutate` can name the copy an earlier one derived, leaving the source intact.
Optional `expectRows` states the derived Wire value. Each assigned document or
list replaces its binding whole without merging omitted children or elements.
The API suite checks view identity on copies. `expectGraph` on access names the
materializing read.

**A `mutate` of a pinned view.** Where its own `on` names a read whose Object
Query states `temporal`, as every read of a temporal Entity does, at `latest` or
at a finite instant, a `mutate` is where [`m-temporal-write`](m-temporal-write.md)
judges the pin. In the attempt that read the view, the API suite hands the edit
to the write verb of its form and meets the step's `expectError`, or no refusal
where it states none. It abandons the attempt after the last such step, so the
step issues no DML either way. The read carries no `uow`, since a labelled group
has a fate of its own. A form whose verb takes the view and its assignments
derives no copy, so it cannot perform a step that states `expectRows` or that a
later step names. Every other `mutate`, such as one of a copy or of an object an
`access` reached, derives its copy in memory and meets no refusal.

**What a `set` may state.** Require each key to name a declared or inherited
Attribute or Value Object occurrence other than a primary key, read-only
or framework-owned member. Apply *What decides a bare write row* to its
value. Invalid assignments fail case authoring before execution, never
as `expectError`, even if the language also validates at runtime.

Follow `on` to determine the edited position. A mutation keeps its
source's position, an access takes its `path` terminal and a read takes
its `target` narrowed by `narrowTo`. Every concrete Entity the position
admits must accept the entire `set`.

`path` (the navigated relationship, e.g. `items` or `items.statuses`) is legal
only on `access`. An access walks the retained snapshot graph and issues no SQL.
Golden SQL lives per step, so a scenario with action steps carries no top-level
`then.statements`.

#### Per-step lifecycle observables

Read and action steps carry observables beyond any golden SQL. The harness
grades `sameObjectAs`, `expectRows`, and `expectGraph`; application-lifecycle
`expectError` observations are adapter-delegated and verified by each language's API
Conformance Suite (`m-conformance-adapter`, `m-api-conformance`).

- **`sameObjectAs`** — a zero-based earlier-step index. On an access step it
  asserts that the already-materialized relationship view still refers to the
  objects that the named read populated, without a new read. It has two graders,
  and an adapter reports no identity observation: the wire harness checks their
  primary-key identity, and the API Conformance Suite checks reference identity
  (`m-snapshot-read` *Closed world*), whose partition places the case like any
  other. This is a preservation check over one retained graph, not an identity
  guarantee across independent reads.
- **`expectRows`** — the flat values a read publishes, or the derived Wire value
  a `mutate` declaring this oracle publishes without a re-read.
- **`expectGraph`** — the relationship contents a step observes, in `then.graph`'s
  own shape (see *Relationship contents at a step*, below).
- **`expectError`** — a neutral **application-lifecycle** error the step's verb
  raises. It is a closed vocabulary, defined normatively where each error is
  defined and **distinct from the `m-db-error` DB-error taxonomy** (which pairs
  `errorClass` with a `nativeCode` an application error has no analogue for); a
  state-graded buffer's submission carries its own, from the refusals listed under
  *State-graded scenarios*:
  - `transaction-time-pin-read-only` — a mutation through a finite
    Transaction-Time pinned view, which records what the system knew and is never rewritten
    (`m-temporal-write`).
  - `write-value-not-stored` — an `amend` verb handed a value no managed read
    produced, which therefore addresses no stored row (`m-unit-work`).
  - `write-value-already-stored` — an `insert` verb handed a value produced by a
    read through the very source it writes through, which therefore already
    denotes a row that source stores (`m-unit-work`).
  - `write-value-foreign-lifecycle` — a write verb handed a value produced by a
    read through some other framework-managed source than the one it writes
    through, the same store or not (`m-unit-work`).
  - `write-evidence-unavailable` — an `amend` verb handed a value this source
    produced outside the writing attempt, which therefore licenses no write
    (`m-unit-work` *Current-attempt source admission*).

##### Relationship contents at a step (`expectGraph`)

Use `then.graph` shape and comparison rules, with declared member names,
canonical Wire leaves, to-many lists and to-one nodes or null. Omit
unattached slots. A step may state `expectRows` or `expectGraph`, never
both. Only these steps admit `expectGraph`:

- A read with `objectQuery.includes` states the entire graph that read
  materialized, keyed by the query target's local name, including its
  transaction's own writes.
- An `access` names one materializing read index with `on`. Its required
  `path` MUST be covered by that read's Include Paths. Key the retained
  contents by the path's target Entity, without re-reading. `expectRows`
  would describe the source instead.

Walk an access path one navigation at a time. If any navigation is
to-many, report only non-null terminals, dropping null and empty branches
even at the last navigation. An all-to-one path reports one terminal
per source root, null where the branch reached no row.

### Error cases (`m-db-error`)

- **error** (`m-db-error` error-code classification) — triggers a *real* database
  error and asserts the neutral category it classifies to (`then.errorClass`) plus
  the per-dialect native code (`then.nativeCode`). `uniqueViolation` cases trigger
  single-connection: ordered golden DML (top-level `then.statements`) whose final
  statement raises (a duplicate insert / a colliding update). `deadlock` and
  `lockWaitTimeout` cases trigger two-connection: a `when.concurrency` choreography
  of barrier-separated rounds, each naming the statements nodes A and B run that
  round. The harness runs each node on its own **non-autocommit session**, opened at
  the level the case resolves — its explicit `when.uow.isolation`, else its root's
  `given.databaseOptions.isolation`, else the built-in `read-committed` (*Root
  configuration*, above) — with lock contention tuned so a blocked lock fails fast,
  synchronizes the nodes at each round's barrier, and classifies the error raised in
  the contention round — the steps the case marks `raises` (below) — into the
  shared `m-db-error` categories, asserting the call-site predicate partition.

A node's step takes one of two forms. A **statement step** carries the golden
`statements` its node runs that round; on an `error` case it declares no `kind` at
all, and on a `concurrencySuccess` case it declares the `read` / `write` kind that
shape requires. The second form is **`kind: commit`**: the node
commits its own held transaction at that round. It is legal on the two shapes that
carry `when.concurrency` — `error` and `concurrencySuccess` — carries no
`statements` and no `expectRows`, and **MUST be that node's last step**, because a
held session is one transaction opened once at the declared level and a step after
the commit would run in a second transaction the case never described. A raise at
the commit is that node's classified error exactly as a mid-round raise is. The
step exists so that a choreography needing a peer's write to land mid-flight, or
one whose conflict can only surface at commit, authors that moment rather than
leaving a runner to infer it: `m-db-error-009` declares `serializable` and commits
both nodes as its final round, and its refusal arrives as Postgres `40001` or
MariaDB `1213` from the same authored choreography.

A statement step MAY declare **`blocks: true`**: its one statement waits for a lock
its peer holds. A barrier alone cannot author that moment, because a waiting
statement never reaches the round's end. The runner lifts the session's lowered
lock-wait budget for that statement, issues it, and ends the round only once the
engine's own lock-wait view reports a transaction of the case's database
waiting; a statement that finishes without ever being seen waiting fails the
case. That view is the database's rather than the statement's, so a blocking
step waits alone: its round carries no peer step, and it does not come between
a peer's blocking step and that peer's next step. The statement finishes when a later round's peer step — typically the
peer's commit — releases the lock, and its rows, counts, or error are graded as
that step's own. The node's next step waits for it, so a peer step MUST come
between the blocking step and the node's next one. This is how a schedule states
the order a commit-time check depends on: a statement that took its view of the
data before the peer committed, and acted after.

A step of an `error` case MAY declare **`raises`**: the case's error may be raised
there. It follows the scalar-or-dialect-keyed form of `binds`: `true` for every
dialect, or a dialect-keyed map of booleans, at least one `true`, whose keys
**MUST** equal the dialects the case's golden `sql` declares (harness-asserted). A
step is **marked** for a dialect when `raises` is `true` or maps that dialect to
`true`. The steps marked for the executing dialect are the choreography's
**contention round**, which may span authored rounds, and every error choreography
marks at least one step for each dialect it declares. The choreography raises
exactly one error, and a raise on a step not marked for the executing dialect
fails the case however it classifies: a runner that attributed the error to an
uncontended preparation statement, or to a later round than the blocking step that
raised it, would otherwise pass. The marks are authored rather than derived from
the rounds, so they name every step where an engine may legitimately raise. A
deadlock marks both contenders, because the engine chooses the victim
(`m-db-error-004`). Where engines raise at different moments, each step is marked
for the engine that raises there: `m-db-error-009` marks its crossed writes for
MariaDB, whose shared-locking Serializable refuses them, and both commits for
Postgres, which detects the cycle at commit. A blocking step's error is that
step's own, so the blocking step is marked rather than the peer step that released
it. A `concurrencySuccess` case raises nothing and marks no step.

A `write` step MAY state **`affectedRows`**, the count each of its statements
reports, in statement order; omitted, a write step asserts only that it did not
raise. Either shape MAY state **`then.tableState`**: the tables once both held
sessions have ended, each node's authored commit applied and any transaction
still open rolled back. Where engines reach different outcomes for one
schedule — a refusal on one, a write on the other — each is its own case, whose
goldens name only the dialect it describes.

### Boundary cases (`m-auto-retry`)

A `boundary` case exercises transaction actions through the API Conformance
Suite and asserts `then.outcome` without golden SQL. It may inject a portable
`given.fault` or set `given.sessionDefault` before connection intake. The
[case schema](../schemas/compatibility-case.schema.json) defines the vocabulary.
Work faults exercise the retry policy (`m-auto-retry`). Setup and resource
faults exercise the adapter obligations below.

A **work fault** (`serialization-failure`, `deadlock`, `lock-wait-timeout` or
`optimistic-lock-conflict`) strikes once, at the invocation's first write, where
the executing dialect's outcome is `committed`, and otherwise at the first write
of every attempt.

#### Retry policies

Every placement of `retry` is one [Retry Policy](m-auto-retry.md#the-retry-policy)
with delays in seconds. On a configuring or
requesting placement — `given.databaseOptions`, `when.uow`, a `join` step — every
field is optional and takes its built-in value, never one from another
placement, so a policy resolves whole. The outer `transactionInvocationStarted`
observation states every field, because it reports the resolved policy.

Two rules hold for every placement, the observation included, and are
case-authoring rules rather than schema constraints, because a schema can neither
compare two members, see a built-in a member omitted, nor refuse a YAML `.inf` or
`.nan` as a number. Each delay is **finite**, and `maxDelay` is at least
`baseDelay` once built-in values are filled: `retry: {backoff: {baseDelay: 2}}`
is refused, because the omitted `maxDelay` is `1`. The case-authoring validation
stage refuses both before any lane runs.

The action list also spells the **joined** boundary (`m-unit-work`): a `join`
action opens a unit of work that shares the current one rather than a nested
boundary of its own, and every action after it runs inside that joined scope.
The list stays flat because the arrangement is one linear body; what a case
asserts about the sharing rides `then.outcome` and `then.executionLifecycle`, never the
list's shape. A `join` step MAY carry any of the three transaction options —
`retry`, `concurrency`, `isolation` — each the
value **that joining call explicitly names**, spelled as `when.uow` spells it:
omitted it inherits the active transaction's resolved value, equal to that value
it is accepted, and different it is refused before the joined callback runs. A
policy is compared whole once its built-in values are filled. A root default
overridden by the outer invocation has no bearing on this comparison.
Only a `join` action can request transaction options.
An accepted join opens no Transaction Attempt of its own, and a
refused one leaves no joined activity in the stream.

A `join` step MAY also carry `accessMode`, the entrypoint **that joining call**
is made through, spelled as `when.uow.accessMode` is; omitted, the join is made
through the outer invocation's own entrypoint. A join whose mode differs from
the active transaction's is refused before its callback runs, as `then.outcome:
access-mode-mismatch` states, and a `read-only` join names no `concurrency`.

Boundary cases select authority independently from transaction options through
`when.actorIdentity` and, for subject mode, `when.databaseAuthorization`
(`m-execution-authority`). A joining boundary action may carry the same pair to
select its own scope; absence on a joining action means reuse of the enclosing
scope. A case naming no selector runs in database-login mode: the language
runner selects that mode explicitly before invoking production code.

The selector `{kind: subject, value: S}` requires a nonempty sibling
`databaseAuthorization` fixture name. `{kind: database-login}` carries neither a
value nor an authorization. The fixture name is provider-neutral test
vocabulary; each provider owns its concrete Database Authorization values.

Session defaults and setup faults exercise `m-db-port` *Mapping obligations*:

- `given.sessionDefault` is the Isolation Level the connection **already defaults
  to** when the adapter takes it, established on that connection before intake.
  Its one value, `read-uncommitted`, is deliberately outside the portable
  vocabulary: it is the default an adapter must refuse rather than silently
  upgrade, on an engine that honors it.
- `given.fault: isolation-setup-failure` is the session setup that opens a
  boundary at a level failing, so the boundary **never opens**: the one attempt
  that adopted its edition and started before it finishes `beginFailed`, and
  the callback is never called. `given.fault: access-mode-setup-failure` is the
  same failure of the setup that opens a boundary in an access mode.

Two further kinds are resource faults rather than isolation ones, and both are
about the connection an attempt holds rather than about the work it does
(`m-db-port`, `m-execution-lifecycle`):

- `given.fault: connection-acquisition-failure` is the Acquisition an attempt
  runs before its boundary granting **no connection**. The attempt finishes
  `beginFailed` **caused by** that Acquisition, the callback never runs, and no
  Release follows: nothing was granted for a release to end. It is terminal
  whatever the retry configuration says, because an acquisition failure is
  outside the `m-db-error` categories and no retry rule reads it.
- `given.fault: connection-cleanup-failure` is the Release an attempt runs after
  settling with **release unconfirmed**. It is diagnostic rather than an outcome:
  the attempt commits, the invocation commits, and what the release established
  is reported on the Release alone.
- `then.outcome` adds `option-conflict` (a joining call named an option the
  boundary it joined was not opened with, refused before the joined callback
  runs), `access-mode-mismatch` (a joining call's entrypoint selected the other
  access mode, refused after authority and before options), `boundary-failed` (the boundary never opened), and `connection-refused`
  (the adapter refused the connection it was handed, before any boundary).
- `then.outcome` also admits a **dialect-keyed map**, the same form
  `then.statements`' `sql` and `then.nativeCode` use and with the same rule: a dialect the map omits is one the
  case makes no claim about. That is how a nonportable engine floor is graded
  where it holds without asserting anything about an engine that meets it another
  way.
- `then.databaseCalls` is one number, which holds on every dialect the case
  applies to, or a **dialect-keyed map** naming exactly the dialects a keyed
  `then.outcome` names. A dialect whose outcome is `boundary-failed` or
  `connection-refused` costs `0`, because the callback never runs, and every other
  dialect costs at least `1`. A case whose boundary opens on some of its dialects
  alone therefore keys its count. A runner compares the count of the dialect it
  runs.

#### Keys handed out ahead of an insert

A language binding MAY offer an operation that hands out a key of an Entity's
`key-sequence` allocator ahead of an insert (`m-pk-gen` *Native key sequences*),
and the action list spells it so a case can state what follows from one. An
`allocate` step hands out one key of the case model's `key-sequence` Entity and
inserts nothing. An `insert` step inserts a row of that Entity: its `row` states
every member but the key, and the row states the key the latest earlier
`allocate` handed out, as a supplied key. Every `insert` follows an `allocate`,
a case-authoring rule the schema cannot state. Such a case grades the stored
keys through `then.tableState`, read once its outer invocation has ended, and
counts each reservation statement among its Database Calls.

### Edit cases (`m-edit`)

An **edit** case proves `m-edit` through a language's native value and copy API,
which the serialized compatibility harness cannot construct or observe. It is
therefore always `lane: api-conformance`, carries no golden SQL, and is satisfied
by each language's API Conformance Suite. The harness still validates the complete
case, including model-aware path resolution and the assignability of every member
named by `when.edit.set`.

`when.edit.source.origin` names how the containing Entity is obtained. A
`constructed` source carries its complete application-authored value inline under
`source.value`. A `read` source carries the canonical `source.objectQuery` whose
single result supplies the Entity. Omitting `source.path` edits that Entity;
supplying it names one Value Object occurrence under the Entity by canonical path.
`when.edit.set` is the complete assignment map passed to the edit operation and is
omitted, rather than authored empty, for a change-free edit.

An edit presents no statement of its own, so `then.databaseCalls` is what obtaining
its source cost: `0` for a constructed source, and what the read costs for a read
source.

The three required result oracles divide the observation by ownership:

- `then.result.members` states the edited value's declared members. Key omission
  observes presence for a Value Object and is distinct from a present `null`.
- `then.carry.auxiliary` states that the source and result initially bind the same
  reference-valued auxiliary payload, that rebinding the result leaves the source
  binding independent, and that carry dispatches no hooks.
- `then.carry.derivedCache` states the value and exact evaluation count observed
  after warming the source cache and reading the result. The changed witnesses
  assign a member the cached computation does not read, so recomputation proves
  unconditional cache dropping rather than dependency tracking.
- `then.source.unchanged` states that derivation leaves the source's declared
  members, auxiliary binding, and warmed cache unchanged. The result is also a
  distinct value; payload identity does not permit result identity.

### The execution lifecycle oracle (`m-execution-lifecycle`)

`then.executionLifecycle` states the transient lifecycle events a run produces.
It is optional on database-backed cases except state-graded scenarios,
and disallowed on a `rejected` case. It contains ordered `roots`. Each root replaces its runtime
UUID with a positive first-observation `execution` index, names its `kind`, and
contains ordered events. Every event names its one-based `sequence`,
`activity`, nullable `parent`, and exactly one concrete transition wrapper.

The portable projection retains activity topology, stable outcomes and codes,
database categories, physical row counts, retry classification, and statement
indices. A Database Call finishes with any `m-execution-lifecycle` outcome,
`notExecuted` and `unconfirmed` included, and an unconfirmed call states the
category of the interruption that left it so. It omits UUIDs, durations and the
timing identities calls share, implementation type names, messages, stack
traces, and native database codes. A code a language binding authors for its
own errors is no more portable than its type name, so the projection retains a
binding error's code only when it is one the core spec authors. Index Database Calls
from zero in flattened golden statement order (*Which step a statement
belongs to*), covering each index exactly once in delivery order with
matching kind (query by read, DML by write). Omit indices for calls on
the `api-conformance` lane, resolving reads, Locking target acquisitions
inside a `row-acquisition` Read and coverage reads inside a Flush.
Count those calls even without goldens. SQL, binds and counts retain
their own oracles.

An `outer` `transactionInvocationStarted` states retry policy and, only
for read/write, resolved Concurrency Preference. State requested
`accessMode` and `isolation` as in `when.uow` once across all attempts.
Database invocations require both (entrypoint mode and explicit isolation
or Database Root default, `read-committed` when unconfigured). Lower-level
callers may omit both. Joined invocations state none of these settings.

An operation's connection is observable as two more activities. A standalone
Read, a Transaction Attempt, and each Stream Batch of a standalone Stream each
carry an `acquisitionStarted`/`acquisitionFinished` pair as their FIRST child
and — where that acquisition granted a connection — a
`releaseStarted`/`releaseFinished` pair as their LAST. They are siblings of the
execution activities between them and contain nothing; work that inherits a connection carries neither pair.
`acquisitionStarted` names the read `policy` it requested (`m-execution` *Read
routing*). `acquisitionFinished` names the `route` it landed on and any
`fallback` that put it there, the `m-db-port` `reason` it failed for, and the
partial cleanup it ran, and a failed acquisition is followed by no release. A
strict policy lands only on its own route, a preferred one reaches the writer
only by a fallback it names, an attempt of a writable invocation requests
`writer-only`, and once an acquisition of a root falls back every later one in
that root requests `writer-only` — relations the harness checks across events.
`releaseFinished` names the `m-db-port` disposition its cleanup established and
the finite conditions it met, and never rewrites the outcome of the activity
above it. Both omit their monotonic durations for the reason a Database Call
does.

Every Started transition of an adoption-owning activity — a standalone Read, a
standalone Stream, and every Transaction Attempt — asserts the literal edition
the conformance adapter prepared the case's model under
(`m-conformance-adapter`); a Read or stream under an attempt asserts none.

The shape is a case assertion format, not a public serialization contract. The
compatibility harness validates `then.executionLifecycle` without producing
events of its own; each language grades it through the conformance adapter's
identically shaped `executionLifecycle` observation (`m-conformance-adapter`).

### Rejected cases (`m-value-object` / `m-predicate` / `m-inheritance` / `m-storage-layout` / `m-relationship` / `m-unit-work`)

A `rejected` case carries exactly one input under `when`, enforced both
by the schema and by the runner. The input is an `objectQuery` naming its
own target, a `write`, an inline `model` or a dialect-keyed `binding`.
It carries no golden SQL. The harness and every claiming implementation
MUST refuse the input before SQL. Check the case once without provisioning a
database. Derive the refusal from the input alone and compare it exactly:

- A single refusal reports `rejectedRule` equal to `then.rejectedRule`.
- For a schema-valid inline `when.model` with multiple formation issues,
  `rejectedIssues` MUST match `then.rejectedIssues` in full. Project each
  [Metamodel Issue](m-metamodel.md) to its code, location and ordered related
  locations, preserving canonical issue order. A location names the Entity,
  Attribute or Relationship by its qualified identity. Omit messages.
  The case schema limits the codes and locations this form can express.

Never select one issue from several, omit an unsupported issue or reorder the
related declarations to match the expectation.

A `when.write` is one of four inputs, and an implementation **MUST** dispatch on
the members the input itself carries, in this order — never on the case's tags,
filename, or named rule, which no adapter is obliged to read before validating. A
`target` names a **predicate-selected instruction**; otherwise a singular `row`
names a **target instruction** (`write-instruction.schema.json`
`targetWriteInstruction`, the `m-unit-work` *Target writes* form) when it states a
revision (`ifVersion` or `ifTxStart`), and a **keyed instruction**
(`keyedWriteInstruction`) when it states none; anything else is the **bare
neutral write row** (①). Each of the three instructions is a write-instruction
document dispatched exactly as its serde dispatches one. The order is what keeps
a predicate replacement, which carries its complete writable state as a `row`
beside its `target`, a predicate-selected instruction. Each explicit form is
validated whole against its own definition, so an input carrying members no one
form states together — an `entity` beside a `target`, or a `rows` list beside a
`row` — is **invalid** rather than graded as whichever form the dispatch reached
first: discarding the other members would turn an authoring mistake into a case
that grades a rule it never meant to reach. The four differ in what supplies the
entity handle, which is why the distinction is load-bearing rather than cosmetic:
the three instructions name their own target, so a validator checks the payload
against the entity the input authored, while a bare
row names none at all and is resolved against the model's default write root: the
inheritance-family root when the model declares exactly one family, else — when it
declares no family at all — its own first entity. A model declaring **several**
families names no single root and therefore has no default; a bare row against one
is a case-authoring failure, not a rule to grade, because resolving it to whichever
entity happens to be declared first would grade a rule against an entity the case
never named. A `when.objectQuery` names its own queried position and reaches none
of this.

All four are **objects**, and a `when.write` that is not one is **invalid**: it
carries no member to dispatch on, so admitting one would leave each implementation
to invent an answer — the schema refuses it, and both graders refuse it by shape
before asking for a member.

`target` and `row` are therefore **reserved** at this position: a bare write row
authors neither of them, exactly as it authors neither half of an observed
milestone's own edge coordinate. A row is a row only because nothing on it names
an instruction, so without the reservation the row form would admit every
instruction, the three instruction forms would decide nothing, and a legitimate
row for an entity whose model declares a member named `row` would be re-read by
every dispatcher as an instruction. Such a row is **refused**
rather than reclassified — a silent reclassification turns an authoring mistake
into a case that grades a rule it never meant to reach — and its entity is written
through the keyed form, which names its own handle. The reservation is
positional: it holds where a row and an instruction can stand in the same place,
so the rows nested inside an instruction or a `writeSequence` step keep the full
member vocabulary, a member named `row` included.

A keyed or target instruction is admissible **only** here: everywhere else a
keyed instruction reaches an implementation through `when.writeSequence` or a
`when.scenario` step's own buffer, and a target instruction through a scenario's
target submission, where the state or golden SQL it produces is what grades it.
The rejected lane emits no SQL, so it is the one lane in which the instruction
itself — its verb, its target, and its revision together — is the input under
test rather than a row's contents.

`then.rejectedRule` is a **closed vocabulary**, each identifier naming a normative
MUST — the `m-predicate` predicate rules (bound ordering, and the path and
scope resolver), the `m-value-object` materialization/navigation and
write-validation contracts, and accepted-model formation rules. **Predicate**
rules:

- `neutral-literal-type-mismatch` — a serialized scalar literal's JSON carrier or
  semantics cannot denote the resolved member's declared neutral type (`m-wire`).
- `neutral-literal-noncanonical` — a serialized scalar literal denotes an
  in-space value but violates an admitted representation rule (`m-wire`).
- `neutral-literal-out-of-space` — a serialized scalar literal has the declared
  type's shape but denotes no managed member (`m-wire`).

- `between-bounds-inverted` — after both bounds decode successfully against the
  same resolved declaration, the managed `lower` value is strictly greater than
  the managed `upper` value, so the range is empty by construction
  (`m-predicate` bound ordering).
- `null-check-non-nullable-member` — an `isNull` / `isNotNull` resolves to a
  field whose declaration is non-nullable, so the model-aware resolver rejects the
  predicate before SQL.
- `scalar-collection-unquantified` — a comparison, range, membership, or string
  predicate on a field, or an Object Query Sort Key, resolves to a scalar
  collection rather than one scalar value (`m-predicate`, `m-object-query`).
- `path-unknown-member` — a predicate path segment names no member declared at
  its position, or continues past a scalar field (`m-predicate`).
- `path-crosses-many` — a predicate path continues past a member holding many
  objects — a `many` value object or a to-many relationship — instead of binding
  it with a quantifier (`m-predicate`).
- `path-target-kind-mismatch` — a path ends on a member of the wrong kind for its
  node: a quantifier over a single object or scalar, a presence test of a
  collection or scalar, a path-targeted `narrow` of anything but a to-one
  relationship, or a scalar operation on an object (`m-predicate`).
- `predicate-subject-outside-scope` — a subject's form does not match its scope:
  a subjectless operation outside a scalar-collection quantifier, a field path
  inside one, an Entity-qualified path inside a bound scope, a relative path at
  the queried position, or a `narrow` of a bound element (`m-predicate`).
- `string-predicate-non-string-member` — a string predicate resolves to a field
  or element whose declared neutral type is not `String` (`m-predicate`
  non-string-member rule). Checked **before** the typed-literal rule, so a
  `date` / `time` / `timestamp` / `uuid` / `bytes` member — which carries the
  portable `string` literal and so satisfies the typed-literal check — is named
  here rather than silently accepted.
- `sort-key-duplicate-attribute` — an Object Query's `orderBy` names one
  resolved attribute in more than one Sort Key, whatever direction or Null
  Placement each carries (`m-object-query`).
- `deep-fetch-value-object-segment` — an Include Path segment names a value
  object (`m-value-object` contract 4, `m-read-planning`).
- `deep-fetch-past-back-reference` — an Include Path continues past a
  back-reference level, which ends its path (`m-read-planning`).
- `find-root-value-object` — a `find()` is rooted at a value object
  (`m-value-object` contract 5).
- `subtype-selection-duplicate-alternative` — one Subtype Selection repeats the
  same resolved Entity Identity; exact duplicates are invalid construction rather
  than redundant union members (`m-inheritance`).
- `subtype-selection-overlapping-alternatives` — two distinct alternatives in one
  Subtype Selection resolve to effective concrete-subtype sets with a non-empty
  intersection; alternatives must be pairwise disjoint (`m-inheritance`). The rule
  does not compare sibling selections.
- `narrow-outside-position` — a result, predicate or Include guard selection
  reaches outside its [active position](m-inheritance.md#subtype-selection).
- `narrow-empty-effective-set` — an authored Subtype Selection — a `narrow`'s `to`
  list, the query's `narrowTo`, or an Include Path's `appliesTo` / a segment's
  `narrowTo` — resolves to the **empty** concrete-subtype set (`m-inheritance` ×
  `m-object-query` × `m-predicate`).
- `subtype-attribute-outside-narrow-scope` — a predicate or order key references a
  concrete-subtype-declared attribute at a polymorphic position that is not
  `narrow`ed to that subtype, so the attribute is not available to every concrete
  in the effective set (`m-predicate` × `m-inheritance`). The reference and the
  position share an inheritance family, so narrowing is the remedy; when they do
  not, the rule is `attribute-outside-active-position` below.
- `attribute-outside-active-position` — a predicate or order key references an
  attribute of an Entity that shares **no** inheritance family with the active
  position, so the reference is applicable nowhere in the read and no `narrow`
  can make it so (`m-predicate` positional rule). An order key is asked of the
  position its ordered rows occupy, which the query's `narrowTo` moves.
- `reference-ambiguous-entity-name` — a reference position names an Entity by a
  **bare local name** that two namespaces of the model declare, so it resolves to
  no single Entity and the reference resolves nowhere (`m-predicate` reference
  resolution). It is the resolution half of the two positional rules above, which
  presuppose a reference that resolved: they fire when a reference resolves to an
  Entity **outside** the position, this one when it resolves to **more than one**
  and therefore to none. The rule refuses the **reference**, never the
  declarations — each Entity stays declarable, materializable under its exact
  qualified identity, and readable through a position naming it unambiguously.
- `narrow-outside-relationship-target` — a `narrow` in a navigation filter's `op`,
  or a deep-fetch path segment's `narrowTo`, whose Subtype Selection resolves to a
  concrete-subtype set that is **not a subset** of the relationship target's
  effective concrete set — narrowing a
  polymorphic relationship to a concrete outside its reachable set, even a **sibling**
  sharing the family root (`m-navigate` / `m-read-planning` × `m-inheritance`).

**Write** rules (`m-value-object` write validation — a value object is written
atomically as one whole document):

- `write-required-attribute-missing` — a required (`nullable: false`) attribute is
  absent (or null) at any depth.
- `write-required-value-object-missing` — a required `one` value object is absent
  (or null) at any depth, or a `many` occurrence is present as an explicit null. An
  **absent** `many` is not a violation: a missing key and the empty array are one
  logical zero state, so an unnamed `many` occurrence stores `[]`
  (`m-value-object`, `m-document-codec`).
- `write-value-type-mismatch` — a Value Object occurrence has the wrong
  document/list carrier for its declared multiplicity, or a `many` array contains
  a non-document element. This legacy name is structural only; it MUST NOT
  classify a resolved scalar literal (`m-value-object`).

The retired `nested-literal-type-mismatch` identifier is not an alias. The
`write-value-type-mismatch` identifier remains only for structural/container
positions; using it for a resolved scalar leaf is a corpus or adapter error.

**Subtype-write** rules (`m-inheritance` concrete-subtype write protocol — a
schema-valid neutral write input a model-aware validator MUST refuse pre-SQL,
checked payload-shape-first then target-validity):

- `subtype-write-set-based-unsupported` — a keyless inheritance write
  ([`m-inheritance`](m-inheritance.md#concrete-subtype-writes)).
  A bare rejected row has neither a separately supplied key nor an
  insert's key allocation. Omitting all primary-key attributes makes
  that row keyless.
- `subtype-write-metadata-field` — a payload carries **framework-owned metadata**:
  the tag column, `tag`, `tagValue`, or `_type`. A concrete-subtype write
  derives the tag from the subtype's `tagValue` and never accepts it (or the
  read-time `_type`) as input.
- `subtype-write-sibling-attribute` — a payload carries an attribute declared on a
  **sibling** / unrelated concrete branch, so no single concrete subtype in the
  target's effective set accepts every field. The accepted fields are exactly the
  target's ancestry chain (root + abstract ancestors + own).
- `abstract-write-target` — a create / update / delete / terminate handle aimed at
  an **abstract** root or abstract subtype. Writes are concrete-subtype only.

**Instruction** rules (`m-unit-work`, `m-predicate-write` — a schema-valid instruction
whose own shape a model-aware validator MUST refuse pre-SQL, judged against the
target family's Persistence Mode, temporal profile, and versioning rather than
against any row's contents):

- `read-only-write-target` — a write of **any** form whose resolved target
  family's effective Persistence Mode is `ReadOnly` (`m-unit-work` *Writes to a
  ReadOnly family*). It is judged once the target resolves and before every other
  rule a write can violate — the Subtype-write and Write rules a row carries, the
  other Instruction rules, and a predicate-selected instruction's predicate —
  because no verb, row, or predicate could make the write admissible. The mode is
  family-wide and root-owned, so a write at any position of a ReadOnly family,
  abstract positions included, is this rule rather than `abstract-write-target`.

- `framework-owned-member-assigned` — a keyed opening, amendment, or
  replacement, or a bare row, which states an opening, names an optimistic-lock
  version or As-Of Axis endpoint as caller authoring.
  Preparation refuses the member name before its value, using the derived
  framework-owned designation ([`m-metamodel`](m-metamodel.md)); assignment
  admissibility belongs to [`m-unit-work`](m-unit-work.md), version ownership to
  [`m-unit-work`](m-unit-work.md#version-values-are-framework-owned), and interval
  construction to [`m-temporal-write`](m-temporal-write.md). Carried state is
  not a caller assignment.

- `set-based-write-target-unsupported` — a **predicate-selected** instruction
  whose target is versioned or temporal. Each object such a target holds is
  written against an observation of it — its version, or the milestone the write
  closes — and a predicate-selected write is one readless statement that observes
  nothing (`m-predicate-write`). The rule is judged before the instruction's
  predicate, inheritance family, and assignments, because no predicate or payload
  could make the write admissible.

**Temporal reads**:

- `temporal-read-dimension-selection-cardinality` — the selection does not
  name exactly the target's effective axes (`m-object-query`).

**Model** rules (accepted-model formation — foundational, Inheritance, Storage Layout, Value Object, and Relationship invariants that per-entity schema validation cannot express,
carried inline under `when.model`):
`relationship-join-type-mismatch`: a defining join's resolved endpoints have
unequal declared neutral types, `relationship-join-source-invalid`,
`relationship-cardinality-join-mismatch`,
`relationship-reverse-cycle`, `relationship-reverse-not-defining`,
`relationship-reverse-inconsistent`, `relationship-defining-duplicate`,
`relationship-order-on-to-one`, `relationship-order-attribute-invalid`
(see `m-relationship`),
`metamodel-duplicate-entity-identity`,
`metamodel-unresolved-entity-reference`,
`metamodel-unresolved-attribute-reference`,
`metamodel-unresolved-relationship-reference`,
`metamodel-local-member-collision`, `metamodel-primary-key-missing`,
`metamodel-primary-key-multiple`,
`metamodel-index-identity-duplicate`: two Indices of one Entity bear one name,
counting the derived primary-key Index a frontend hands over,
`metamodel-index-attribute-missing`, `metamodel-index-attribute-not-local`,
`metamodel-index-attribute-duplicate`,
`metamodel-index-temporal-attribute`: an authored Index component is an As-Of Axis
endpoint of its Entity (see `m-metamodel`),
`metamodel-temporal-member-reserved`: a top-level member other than an As-Of Axis
endpoint bears a reserved temporal endpoint name (see `m-metamodel`),
`pk-gen-key-sequence-conflict`: two key declarations share a KeySequence
allocator key but disagree on its settings or key type (see `m-pk-gen`),
`pk-gen-key-sequence-subtype-override`: an inheritance subtype declares a
KeySequence key of its own (see `m-pk-gen`),
`inheritance-cycle`,
`inheritance-missing-root`,
`inheritance-concrete-without-abstract-root`,
`inheritance-concrete-subtype-with-children`,
`inheritance-missing-concrete-subtype`,
`inheritance-tph-root-table-required`,
`inheritance-tph-descendant-table-forbidden`,
`inheritance-tpcs-abstract-table-forbidden`,
`inheritance-tpcs-concrete-table-required`,
`inheritance-primary-key-missing`, `inheritance-primary-key-multiple`,
`inheritance-abstract-node-fixture-rows`,
`inheritance-strategy-redeclared`, `inheritance-missing-tag-value`,
`inheritance-duplicate-tag-value`,
`inheritance-tag-on-concrete-subtype-strategy`,
`inheritance-temporality-not-root-owned`,
`inheritance-optimistic-locking-not-root-owned`,
`inheritance-persistence-not-root-owned`,
`inheritance-layout-not-root-owned`, `inheritance-member-shadowing`,
`inheritance-materialization-key-collision` (see `m-inheritance`),
`storage-layout-column-collision`: within one uniquely owned Table, distinct
Attributes, top-level Value Objects, a TPH discriminator, or a shared Structured
Column claim one physical Column,
`storage-layout-document-member-column-override`: a document-resident Attribute
or top-level Value Object carries a Column Override its root-owned Relational
Document Layout contradicts,
`storage-layout-index-over-document-member`: an Index component names a
document-resident Attribute, which has no Column to index (see
`m-storage-layout` for each invariant),
`value-object-nesting-too-deep`: a Value Object occurrence is nested more than
32 levels deep (see `m-value-object` for the invariant).

**Binding** rules (a Database Binding refused when it is read or resolved
against a model; `m-database-binding` defines each issue code — a `when.binding`
case reaches either phase, and a `when.model` case reaches resolution under the
case binding):

- `binding-syntax-invalid`
- `binding-value-invalid`
- `binding-field-unknown`
- `binding-field-missing`
- `binding-version-unsupported`
- `binding-backend-mismatch`
- `binding-namespace-key-invalid`
- `binding-entity-key-invalid`
- `binding-sequence-key-invalid`
- `binding-identifier-invalid`
- `binding-entity-unknown`
- `binding-entity-owns-no-table`
- `binding-namespace-unknown`
- `binding-sequence-unknown`
- `binding-table-unresolved`
- `binding-sequence-unresolved`
- `binding-table-collision`
- `binding-sequence-collision`
- `binding-sequence-table-collision`

A `when.model` case carries an **inline** model descriptor — an
instance of `metamodel.schema.json` with an accepted-model formation defect, or
one of the bounded family shapes below — kept inside the
case rather than in the shared `models/` registry, so an invalid model cannot
break the sibling cases that load real models. A schema-valid inline descriptor
is **round-tripped through descriptor serde** (layer 4) like any other model
before semantic validation asserts the rejection; the case's top-level `model:` still
names a real, loadable descriptor (its identity/registry role is unchanged). A
model-aware validator (and every language implementation) MUST reject the inline
model pre-SQL with **exactly** the named rule.

Storage Layout validation is keyed by mapping owner. A standalone Entity is one
mapping owner, a whole TPH family represented by its root is one owner, and each
TPCS concrete mapping is one owner; TPH participants do not compete with their
family. Equal declared table names are no formation defect. An inline model
formation accepts is then resolved under the corpus default binding, so two
owners declaring one name are refused there as `binding-table-collision` at the
later owner's entry, the earlier owner related.

A `when.binding` case carries a dialect-keyed binding — one binding document per
dialect it is read by — which the validator reads for its backend and resolves
against the case's top-level `model`, asserting exactly the one named binding
rule, from either the definition or the resolution phase.

Within every uniquely owned Table, `storage-layout-column-collision` applies to
a standalone Entity's local Column claims, one table-per-concrete-subtype
concrete's inherited declaration chain, or the full table-per-hierarchy shared-
table superset including its tag. Inline rejected models separately witness the
same-Table owner collision, an Attribute/Value Object Column collision, an
inherited table-per-concrete-subtype Column collision, sibling declarations in
one shared Table, and a member colliding with the shared-table tag. This keeps
invalid models out of the reusable model registry while making each boundary
executable.

Purely **regex-level** negatives — an empty path after the value-object name, a
bad-cased segment — are the Predicate schema's job (the predicate path grammar) and
stay **schema-validation unit tests**, never `rejected` cases: a syntactically
malformed query is refused at layer 1 (schema conformance) before a model-aware
resolver ever runs. Likewise, purely **schema-expressible per-entity** inheritance negatives (a
rejected `strategy` enum value or the retired `discriminator` vocabulary) are
refused at layer 1 and stay schema-validation unit tests; `when.model` cases pin all
schema-valid accepted-model formation defects, including standalone/table-level
collisions and cross-entity family invariants. Table legality is strategy-relative
and therefore belongs to whole-model formation: a TPH root owns the shared table,
whereas a TPCS concrete subtype owns its table.

#### Family shapes the schema also refuses

The schema states a few family rules for one Entity, so a model breaking one is
refused at layer 1 although the defect is a family invariant with its own
formation rule. A `when.model` case may pin such a model with that rule when its
inline descriptor has **exactly one** schema violation and the violation is one
of these shapes:

| Schema violation | Admitted rules |
|---|---|
| `required` at an Entity | `inheritance-tph-root-table-required` |
| `not` at an Entity | `inheritance-tph-descendant-table-forbidden`, `inheritance-tpcs-abstract-table-forbidden`, `inheritance-persistence-not-root-owned` |
| `not` at an Entity's `inheritance` | `inheritance-strategy-redeclared`, `inheritance-tag-on-concrete-subtype-strategy` |

Strict ingestion is unchanged: an application's descriptor with such a shape is
refused as `descriptor-schema-invalid` and never forms, and the case is not
round-tripped. A language's rejected-model lane diagnoses the case instead. It
forms the declarations as written, including an explicit subtype `persistence`
even when it repeats the default. The diagnosis passes only
when formation reports exactly one issue, located at the violating Entity, under
the case's rule, which is one its shape admits. Any other violation, a second
violation, or any other formation answer leaves the schema's refusal standing,
and the diagnosis never publishes a model. One schema violation can cover more
than one fact, so an Entity that also states an `inheritance` key its role never
takes — a root's `parent` or `tagValue`, an abstract subtype's `tag` or
`tagValue`, a concrete subtype's `tag` — has such another violation.

#### What decides a bare write row

A keyed instruction admits its target, operation and window under
[`m-unit-work`](m-unit-work.md) before row checks. A bare row states a full
document, with no operation or window. Apply these checks in order:

1. Refuse a `ReadOnly` family as `read-only-write-target`.
2. Apply the Subtype-write rules over the family-effective member set,
   including inherited members. Only family-declared names count toward
   sibling checks. The tag column belongs to the metadata refusal.
3. Refuse framework-owned assignments before member honesty or values.
4. Reject undeclared names as case-authoring failures, never `rejectedRule`.
   `observedVersion` is allowed as flush-time context.
5. Walk declared Attributes then Value Objects in declaration order,
   descending depth-first into each document regardless of authored order.

| declared position | absent | explicit `null` | admitted value | scalar codec failure | value the position cannot hold |
| --- | --- | --- | --- | --- | --- |
| Attribute, `nullable: false` | `write-required-attribute-missing` | `write-required-attribute-missing` | accepted managed value | matching `neutral-literal-*` reason | `neutral-literal-type-mismatch` |
| Attribute, `nullable: true` | accepted | accepted | accepted managed value | matching `neutral-literal-*` reason | `neutral-literal-type-mismatch` |
| Value Object `one`, `nullable: false` | `write-required-value-object-missing` | `write-required-value-object-missing` | accepted document | — | `write-value-type-mismatch` |
| Value Object `one`, `nullable: true` | accepted | accepted | accepted document | — | `write-value-type-mismatch` |
| Value Object `many` | accepted (the empty collection) | `write-required-value-object-missing` | accepted list of documents, `[]` included | — | `write-value-type-mismatch` |
| framework-owned Attribute | accepted | `framework-owned-member-assigned` | `framework-owned-member-assigned` | `framework-owned-member-assigned` | `framework-owned-member-assigned` |

Reading the columns:

- **Admitted value** is what the position holds: an in-space scalar literal at an
  Attribute, one document at a `one` occurrence, a list of documents at a `many` one.
  A present document is not a leaf verdict — each member inside it answers its own
  row of this table, which is how the three rules hold at any depth.
- **Scalar codec classification** is exactly `m-wire.decodeWire` against the
  resolved declaration. This module owns no widened grammar, host-parser
  exception, or carrier-specific conversion. The authored token's exact numeric
  provenance reaches the codec when the corpus came from text.
- **A value the position cannot hold** is the multiplicity and document rules: a
  non-document at a `one` occurrence, a non-list at a `many` one, a non-document
  element inside a `many` list, and a document or list at a scalar Attribute. It is a
  structural Value Object shape mismatch except at a scalar Attribute, where the
  resolved codec reports a type mismatch. It is not absence: the member was named.
- A **framework-owned** Attribute (the optimistic-lock version, an As-Of Axis
  endpoint, a table-per-hierarchy tag column) is outside the walk entirely: the
  framework supplies its value, so its absence is no caller omission. A row that
  *names* the version or an endpoint authors it, which is refused by that name,
  after the Subtype-write rules and before member honesty and every value,
  whatever value it states. A payload that *carries* the tag column violates the
  concrete-subtype protocol above instead.

### Evolution cases (`m-model-evolution`)

An **evolution** case is the corpus's one **pure** shape over two models. It
names both accepted endpoints under `when.evolve` — `earlier`, a model descriptor
path or the explicit fresh-provisioning sentinel `null`, and `later`, a model
descriptor path — and so carries no top-level `model`. The later endpoint IS the
case's model: every per-case check written against one model keeps holding, and
an evolution case's Entity spellings resolve against it.

Author `then.evolution` in full even for empty members: kind, ordered
operations, ordered Behavioral Impacts, ordered Overlap-Visible Operations
and Coordination Requirements. Use the closed `m-model-evolution` and
case-schema vocabularies.

An operation names its position by the identity kind its own `kind` fixes —
`entity`, `attribute`, `relationship`, `valueObject`, `valueObjectAttribute`,
`index`, or an `entity` plus `dimension` pair for an As-Of Axis — in the
`identity.schema.json` grammars, canonically spelled. A Behavioral Impact instead
names a single-key `scope` object, because one dotted spelling is a legal
Attribute, Relationship, and Value Object reference alike and the impact's own
kind does not decide which.

Each case MUST cover the complete supported Dialect catalog, keyed by
Dialect Identity. A dialect cell can state `unsupported` with the complete
ordered operations that dialect cannot render. The enclosing member
is required even for unsupported cells:

- A unilateral expectation MUST carry `then.schema`. Each supported cell
  states a `delta` with
  all ordered statement strings and `createdIndices` provenance, explicitly
  empty for an empty Schema Delta. Missing `then.schema` fails statically.
- A coordinated expectation MUST omit `then.schema` and carry
  `then.migration`. In a supported cell report the complete ordered
  `steps`. Each names its `causedBy` operations and carries either a
  generated `statement` or a `manual` action (`DrainEarlierRoots`,
  `TransformStoredData`, `Relocate`, `UpdateAuthoringSurface`). Repeat the
  same manual steps in every supported cell.

A binding without a dialect strategy reports an explicit exclusion with
a reason for that cell. Never omit the authored or reported key.

Describing two accepted models reaches no database and emits no DML, so an
evolution case carries **no** golden SQL, costs `0` Database Calls, and is graded
once rather than once per dialect. The harness checks the authored Evolution
structurally — closed vocabularies, every identity resolving in the endpoint that
must hold it, and every ordered sequence actually ordered — and a language
implementation grades the value itself through the conformance adapter's
`evolution` observation. The harness checks each migration cell structurally
too — every step naming only reported operations, the steps in their
prerequisite-first order, and every requirement and relocation named by a step of
its kind — and EXECUTES the cell's statements on a database provisioned at the
earlier endpoint wherever no step transforms stored data or relocates: the
native sequences either endpoint places, and where every manual step is a drain
the later tables too, must then match the later model's own provisioning. A
language implementation grades the cell itself through the adapter's `migration`
observation, reporting a dialect it ships no strategy for as an exclusion.

## Case comments

Comments are optional. Use them only for non-obvious rationale or constraints
the case data cannot express. The case name, inputs, and assertions describe
its scenario and expected behavior; do not repeat those in a required header.

## Case lanes

`lane` selects the executor:

- `harness` (default) grades each case by shape. Rejection and evolution
  are each judged once, without executing the operation against a database.
  Migration DDL is checked separately (*Evolution cases*).
- `api-conformance` cases are schema-validated by the harness and executed
  through the public API. Every `boundary` and `edit` case uses this lane,
  as do the read-lock matrix reads. Each language's API Conformance Suite
  MUST satisfy the lane for its claim, with coverage enforced by the
  [partition](m-api-conformance.md#the-partition).

## Compile eligibility

`compile` emits SQL without executing it. [`m-conformance-adapter`](m-conformance-adapter.md#compile-eligibility)
defines the response and the shapes implicitly graded by `run`. Otherwise
a case defaults to compile-eligible. Mark a run-only case with top-level
`compileEligibility` with `mode: run-only`, a `reason` and an optional `note`.

- `single-connection` is REQUIRED for `conflict`, `concurrencySuccess`,
  `boundary`, `when.concurrency`, `given.apply` or `given.fault`, even if
  SQL is statically derivable. The harness checks both presence and reason.
- `query-result-dependent` covers emissions depending on query results,
  including deep-fetch binds, native key reservations, observed versions or
  milestone addresses, ranges bound to stored rows and Locking acquisitions.
  Stored state counts whether from fixtures or earlier entries. Every stream,
  including a scenario step, is run-only because its continuation depends on
  the preceding page. A page window alone creates no such dependence.

State-graded scenarios also declare run-only (*State-graded scenarios*).
Authors review eligibility. A compile mismatch can expose a missed dependency
unless the golden matches what no rows would yield. `then` expectations are
never inputs.

## Provisioning ↔ runner seam

Keep provisioning separate from assertions. Each [database provider](database-provider-test-contract.md)
yields a clean isolated database for one dialect. Run the suite across every
available provider for the compatibility-matrix report (implementations × databases).

## Test-double integration

Most behavioral tests SHOULD live in this shared compatibility suite.

## Language implementation conformance adapter

The reference harness checks corpus coherence. Implementations MUST accept
corpus files and report SQL emissions or runtime observations through the
[adapter contract](m-conformance-adapter.md) without exposing internals.
