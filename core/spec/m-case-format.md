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

The canonical reference implementation is `reference-harness/` (Python + uv +
sqlglot). Its *contract* is language-neutral; another ecosystem can re-implement
the runner.

**The harness is not an input to a language implementation.** The reference
harness is an executable oracle for the compatibility corpus, not a reference
architecture. Its internals — the SQL normalization strategy, the provider
seam, the assertion layering, and the module layout — are non-normative and
MUST NOT be used as design input for a language implementation. The binding
inputs are the spec modules, `core/schemas/`, the compatibility corpus, and the
conformance-adapter contract.

## The compatibility case

A case is a YAML document under `core/compatibility/cases/`, validated against
[`core/schemas/compatibility-case.schema.json`](../schemas/compatibility-case.schema.json).

### The corpus YAML schema

Every compatibility-corpus document — case, model descriptor, and fixture alike —
is read under the **YAML 1.2 core schema**. A plain scalar resolves to one of
exactly four implicit types — `null`, boolean, integer, float, in the core schema's
own spellings — and **every other plain scalar is a string**.

Naming the schema is load-bearing, because "a YAML document" alone selects none and
the readers do not agree by default. Under the YAML 1.1 types most host libraries
still resolve, `yes` / `no` / `on` / `off` are booleans, so the ISO country code
`NO` reads as `false`; `1_000` and the sexagesimal `1:30` are integers; and a bare
`2024-01-01` becomes a host *date object* rather than the ISO string
`m-wire` defines as that declared type's Wire spelling. Each is a different
document, so two implementations reading one corpus file through two host defaults
grade two different inputs — an `owner: on` at a `string` Attribute is a
`neutral-literal-type-mismatch` for one reader and an accepted string for the other,
and neither is wrong about the file it was handed.

The corollary is that a corpus temporal, UUID, decimal, or `bytes` value is always
its **portable literal** (`m-wire`), read as text and decoded against the
declared type — never a value some loader happened to construct. Quoting such a
scalar remains optional and changes nothing; under this schema it is a string
either way.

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
catalog in [`modules.md`](modules.md); every other tag is a free-form feature tag. A
case ID (`m-pk-gen-001`) also matches that grammar — a harmless overlap, since module
identity is only ever resolved against the catalog, never inferred from a filename.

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

A case reads top-to-bottom as a behavioral sentence — **given** an ambient
world-state, **when** an action is performed, **then** these things hold. Identity
and routing (`model`, `tags`, `lane`) plus the explicit `shape` discriminator stay
**top-level**; everything else buckets into three closed groups:

- **`given`** — the world-state established BEFORE the action: `fixtures` (whether
  the model's rows are pre-loaded), `apply` (out-of-band naive SQL run verbatim),
  `corrupt` (stored state the model contradicts, written over the loaded fixtures),
  `provisioningModel` (the model a read case's database is provisioned from, when
  it is not the model the read executes through), `fault` (an injected fault
  kind), and `databaseOptions` (the transaction option
  defaults the Database Root the case runs through is configured with). Optional
  — a case that starts from the model's default fixtures, injects nothing, and
  configures no root omits `given` entirely.
- **`when`** — the action under test and how the client performs it. Exactly one
  **action** member per shape (`objectQuery` | `writeSequence` | `scenario` |
  `concurrency` | `boundary` | `edit` | `attempts`, plus the
  rejected case's `write`); the **context** members (`uow`, `stream`,
  `page`, `equivalentEncodings`) describe the unit-of-work mode, the
  streamed or paged delivery, and alternate surface encodings.
- **`then`** — everything the case asserts: the golden `statements`, the naive
  `referenceSql`, the observed data (`rows` / `graph` / the per-milestone `graphs` /
  `tableState`), a paged read's `page`, the counts and codes (`errorClass` / `nativeCode` /
  `databaseCalls`), the classified `storedDataIssues`, the portable boundary
  `outcome`, the edit `result` / `carry` / preserved `source`, the described
  `evolution` and its per-dialect `schema` or `migration`, and the numeric-comparison
  `tolerance`.

`model` / `tags` / `lane` stay top-level because they are routing/discovery fields
read by the coverage gate and the language gate; grouping them buys no readability.

#### Case shapes

A case is one of **ten shapes**, named by the required top-level `shape`:

- **`read`** — a queryable `when.objectQuery` naming its own `target`,
  asserting `then.rows` or a deep-fetch `then.graph`; a `when.stream` context
  member makes the same read a **streamed** one (see *Streamed reads*, below), and a
  `when.page` member a **paged** one (see *Paged reads*, below).
- **`writeSequence`** — ordered DML under `when.writeSequence`, asserting the
  resulting `then.tableState` (`m-temporal-write` temporal writes and
  `m-unit-work` buffered collapse).
- **`scenario`** — a `when.scenario` of ordered read, committed-write, *and*
  lifecycle-**action** steps, golden SQL per step (`m-unit-work` and the
  object-lifecycle modules — see *Lifecycle action steps*), or, under
  `grading: state`, no golden at all and the complete final `then.tableState`
  (see *State-graded scenarios*).
- **`conflict`** — an ordered `when.attempts` retry sequence of
  observation-requiring keyed `UPDATE`s against a non-temporal target, each
  attempt asserting its own affected-row count (`m-concurrency`).
- **`error`** — asserts `then.errorClass` + `then.nativeCode` (`m-db-error`),
  triggered by top-level `then.statements` (single-connection `uniqueViolation`) or
  a `when.concurrency` deadlock / lock-wait choreography.
- **`concurrencySuccess`** — a `when.concurrency` choreography with **no**
  `then.errorClass` — barrier-separated rounds on two held sessions that assert
  no error is raised; every present step declares an explicit `kind`, a `read`
  step's `expectRows` observed on its held session, a `write` step asserting that
  it did not raise and any `affectedRows` it states, a `commit` step ending that
  node's held transaction. It proves the shared read lock is compatible with a
  second reader (`m-concurrency`), and carries the two-session isolation witnesses
  whose schedules end without an error.
- **`boundary`** — `when.boundary` ordered actions + `then.outcome`
  (`m-auto-retry`, and a key handed out ahead of an insert for `m-pk-gen` — an
  `api-conformance`-lane case the harness schema-validates but does not execute,
  carrying no golden SQL).
- **`edit`** — one native edited value derived from the constructed or read-produced
  `when.edit.source`, with optional assignments under `when.edit.set`; asserts
  `then.result`, the native carry witnesses in `then.carry`, and source preservation
  in `then.source` (`m-edit` — an `api-conformance`-lane case the harness
  schema-validates but does not execute, carrying no golden SQL).
- **`rejected`** — a schema-valid `when.objectQuery`, a `when.write`, **or** an
  inline `when.model` a model-aware validator MUST refuse **before any SQL**,
  naming the violated normative rule in `then.rejectedRule` (`m-value-object` /
  `m-predicate` / `m-inheritance` / `m-storage-layout` / `m-relationship` / `m-unit-work` negative
  validation, carrying no golden SQL —
  see *Rejected cases*, below).
- **`evolution`** — the complete difference between the two accepted models
  `when.evolve` names, asserted in `then.evolution` and — for a unilateral
  expectation — in `then.schema`, or — for a coordinated one — in
  `then.migration`, each keyed by Dialect Identity (`m-model-evolution`,
  carrying no top-level `model` and no golden SQL — see *Evolution cases*,
  below).

#### The statement entry

Every SQL statement in a case — golden or naive — is a **statement entry**: a
closed `{sql, binds}` object carrying one statement together with its own
binds. This is the single most load-bearing structure in the format: one shared
vocabulary everywhere SQL appears (`then.statements`, every per-step `statements`
list, and `given.apply`), so there is **no positional pairing convention** to learn
— each statement's binds are attached to it structurally.

At **golden locations** (`then.statements`, the per-step `statements` lists in
scenario / attempts / concurrency) `sql` is a **dialect-keyed map**
(`postgres` / `mariadb`), the dialect texts side by side, and `binds` is authored
once wherever the dialects' bind holes agree, defaulting to `[]`:

```yaml
then:
  statements:
    - sql:
        postgres: select t0.id, t0.name, t0.sku, t0.qty, t0.price, t0.active, t0.ordered_on from orders t0 where t0.qty > ?
        mariadb: select t0.id, t0.name, t0.sku, t0.qty, t0.price, t0.active, t0.ordered_on from orders t0 where t0.qty > ?   # optional
      binds: [5]
```

A golden statement that serves something other than its step's own read or
write names it in `purpose`: a native key reservation is `purpose: reservation`
(*Reservation statements*).

**`binds` follows the same scalar-or-dialect-keyed form as `sql`.** The flat array
above is the authored form wherever the bind holes are shared across dialects.
Where the hole structure *diverges* — the structured-document extraction, where
Postgres carries one bind per JSON path segment while MariaDB carries a single
`'$.a.b'` path bind (`m-dialect`), a membership list, which Postgres binds as
one array and MariaDB as one bind per value, or a multi-row insert, which
Postgres binds as one array per Column and MariaDB as one bind per cell
(`m-sql`) — `binds` is a
**dialect-keyed map** whose keys **MUST** equal that statement's `sql` map's keys
(harness-asserted):

```yaml
then:
  statements:
    - sql:
        postgres: select t0.id from customer t0 where jsonb_extract_path_text(t0.address, ?, ?) = ?
        mariadb: select t0.id from customer t0 where json_value(t0.address, ?) = ?
      binds:
        postgres: ['geo', 'country', 'US']
        mariadb: ['$.geo.country', 'US']
```

`then.referenceSql` is polymorphic the same way: a plain string wherever one naive
spelling runs verbatim on every dialect (the authored default), or a dialect-keyed
map — whose keys **MUST** equal the golden `sql` map's keys (harness-asserted, exactly
as for a `binds` map) — where the naive spelling itself is dialect-specific (Postgres
reads the JSON with the `->>` operator and a bare key, MariaDB — a **different**
function family from its `json_value` golden — with
`nullif(json_unquote(json_extract(col, '$.path')), 'null')`). The harness runs the entry
matching the executing dialect; a map that omits a dialect its golden `sql` declares is
a **loud failure**, never a silently skipped oracle (which would let that dialect's
golden SQL go unchecked by the independent oracle).

At the **naive location** (`given.apply`) `sql` is a plain, dialect-agnostic
**string** run verbatim on every dialect:

```yaml
given:
  apply:
    - sql: update account set balance = 999.00, version = 2 where id = 2
```

A multi-statement (deep fetch) golden is an ordered list of entries — one per
deep-fetch level or per DML statement a write sequence executes, so openings one
multi-row insert carries are one entry (`m-sql` *Requested ranges*), and so are
the effects one grouped effect applies (`m-sql` *Grouped effects*), not one
per Planned Step; each entry carries only its own
`binds`, and a statement with no binds omits the `binds` key entirely:

```yaml
then:
  statements:
    - sql:
        postgres: select t0.id, t0.order_id, t0.sku, t0.quantity, t0.shipped_on from order_item t0
    - sql:
        postgres: select t0.id, t0.name, t0.sku, t0.qty, t0.price, t0.active, t0.ordered_on from orders t0 where t0.id in (?, ?, ?)
      binds: [1, 2, 42]
```

A deep-fetch child level's `IN`-list binds are an **unordered set** — authored
sorted for readability, but compared order-insensitively (see the fifth assertion
layer); an implementation MAY emit them in any order and MUST NOT sort at runtime
to match the fixture.

#### Row and table-state style

An expected row (`then.rows`, `then.graph` leaves, a `then.tableState` row) is
authored as an **inline flow map** whenever the rendered line fits the file's
line-length norm (~120 characters), and as a **block map** otherwise. Result rows
are almost always inline (`- { order_id: 2, total_quantity: 4 }`); wide bitemporal
table-state rows, which do not fit, stay readable as block maps. Timestamp columns
in `then.tableState` are ISO-8601 UTC strings at core microsecond precision, with
the open-bound `infinity` as the literal string `infinity`. A `bytes` cell under its
`<column>_hex` result key states its octets in `m-wire`'s lowercase spelling on every
dialect, and the runner reads the cell itself by `m-dialect` *Bytes cell*.

**A document-valued cell compares structurally, in every dialect.** Where a cell
holds a structured document — a Value Object column, or a Relational Document
Layout Structured Column — the comparison is by members and values, independent
of key order and insignificant whitespace (`m-document-codec`). The rule covers
both `then.tableState`, which asserts the document a write produced, and
`given.fixtures`, which supplies the document a read starts from.

This is normative here rather than left to each provider because the two engines
genuinely disagree: Postgres `jsonb` normalizes on storage and `=` is already
structural, while MariaDB `json` is a text alias whose `=` is key-order and
whitespace sensitive, so `=` cannot decide it. Under Relational Document Layout most
of an asserted row is one document cell, so a case author must be able to write it
in the order that reads best and get the same verdict on both dialects.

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
control binds such as `infinity`, path segments, and document mutation paths are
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

| Field | Group | Required | Meaning |
|---|---|---|---|
| `model` | top-level | every shape but `evolution` | path (relative to `core/compatibility/`) to the model descriptor. An `evolution` case names two endpoints under `when.evolve` instead, and carries no top-level `model` beside them; its LATER endpoint is the model every per-case check reads |
| `tags` | top-level | yes | module/feature tags (e.g. `["m-predicate", "eq"]`); drive coverage + test selection |
| `lane` | top-level | no | which executor satisfies the case (default `harness`): `harness` — the harness runs it as today; `api-conformance` — schema-validated by the harness but satisfied by each language's API Conformance Suite (see *Case lanes*, below) |
| `shape` | top-level | yes | the explicit shape discriminator — one of the ten shapes above; the schema `oneOf` keys on this `const` |
| `grading` | top-level | no | scenario only: `state` grades the case on the state it states rather than on golden SQL per step (see *State-graded scenarios*, below); omitted, every step's golden is graded |
| `given.fixtures` | `given` | no | load the model's fixtures BEFORE the action (default `false`), so a sequence can mutate pre-existing persisted rows |
| `given.apply` | `given` | no | an ordered list of out-of-band **naive statement entries** (`sql` a plain string) the harness applies verbatim after the case's own provisioning and before its lane's first golden statement or step; admitted on `conflict`, `writeSequence`, and `scenario` cases. What the entries stand for is the lane's: a concurrent transaction's stale-version mutation or row removal on a conflict case, and otherwise state no authored member of the model could produce |
| `given.corrupt` | `given` | no | an ordered list of stored-state corruptions applied after the model's conforming fixtures load and before the action, admitted on `read` cases; each entry addresses one occurrence by `entity` + primary `key` + logical `member` path and states the raw stored `value` that replaces it (see *Corrupting stored state*, below) |
| `given.provisioningModel` | `given` | no | a `read` case only: the path (relative to `core/compatibility/`) of the model descriptor whose DDL and fixtures provision the database and against which `given.corrupt` resolves; the top-level `model` still owns the query, its execution, and every expectation. Absent, the top-level `model` provisions too (see *Provisioning through another model*, below) |
| `given.fault` | `given` | boundary | an injected portable fault kind (`serialization-failure` / `deadlock` / `lock-wait-timeout` / `optimistic-lock-conflict`) driving the retry loop, or one of the four that are not failures of the work: `isolation-setup-failure` and `access-mode-setup-failure` — the session setup opening the boundary at its requested level, or in its requested access mode, failing, so the boundary never opens and the one attempt that adopted before it finishes `beginFailed`; `connection-acquisition-failure` — the attempt's Acquisition granting no connection, so the attempt finishes `beginFailed` caused by it; `connection-cleanup-failure` — the attempt's Release reaching `release-unconfirmed`, which is diagnostic and leaves the boundary committed |
| `given.sessionDefault` | `given` | boundary | the Isolation Level the connection ALREADY defaults to when the adapter takes it (`read-uncommitted`), established before intake — the seam `m-db-port` puts the once-per-connection floor check at |
| `given.databaseOptions` | `given` | no | the transaction option defaults the Database Root every unit of work of the case runs through is CONFIGURED with at connect — the same three fields as `when.uow` (`retry`, `concurrency`, `isolation`) under the same definitions; a field the case omits is the root's built-in default (the built-in Retry Policy / `optimistic` / `read-committed`), and no field may be `null`. Configuration, not a request: an outer invocation resolves each option as its explicit `when.uow` value, else this root value, and a joining call compares against the ACTIVE transaction's resolved values, never against this record (see *Root configuration*, below) |
| `when.objectQuery` | `when` | read / rejected | a canonical `m-object-query` document, validated against the Object Query schema; it names its own queried `target` (see *Read targeting*, below) |
| `when.writeSequence` | `when` | writeSequence | an ordered list of mutations a write case realizes: `insert` / `amend` / `terminate` (Transaction-Time-Only and Bitemporal; the plain Bitemporal writes are unbounded Valid-Time rectangle splits), `delete`, plus `insertUntil` / `amendUntil` / `terminateUntil` for bounded Bitemporal rectangle splits |
| `when.scenario` | `when` | scenario | an ordered list of read / committed-write / lifecycle-**action** steps (`action` + `on`, plus `set` / `path` and the per-step lifecycle observables `expectRows` / `expectError` / `sameObjectAs`, plus `expectGraph` in either of its two placements — an `access` step or an include-bearing read step), each carrying its own per-step golden `statements`, and a `uow`-grouped find the Flush its call ran as its `flush` (see *Which step a statement belongs to*, below); a `uow`-grouped read step MAY carry `stream`, making its own statements the pages of a streamed delivery (see *Streamed read steps*, below), or `page`, making its one statement a paged read (see *Paged read steps*, below), and each submission of a `uow`-grouped write step MAY carry `on`, naming the read step it settles against or the insert whose value it writes through (see *Settling against a grouped find*, below) |
| `when.concurrency` | `when` | error / concurrencySuccess | a two-connection, barrier-separated `rounds` choreography; each node step carries per-step golden `statements`, except a `kind: commit` step, which carries none because what it performs is that node's own commit. A statement step MAY declare `blocks`, a `write` step MAY state `affectedRows`, and an `error` case marks each step that MAY raise its error `raises` (see *Error cases*, below) |
| `when.boundary` | `when` | boundary | an ordered list of portable unit-of-work actions (`read` / `amend`; `allocate` — hand out one key ahead of an insert — and `insert` — insert its `row` stating the key the latest `allocate` handed out (*Keys handed out ahead of an insert*, below); plus `join` — open a joined unit of work that shares the current one, the actions after it running inside that joined boundary, optionally naming the `accessMode` its entrypoint selects and any of the three transaction options — `retry`, `concurrency`, `isolation` — THAT joining call explicitly requests) |
| `when.edit` | `when` | edit | the native edit under test: `source.origin` is `constructed` or `read`; a constructed source carries its whole authored `value`, while a read source carries the canonical `objectQuery` that produces its containing Entity; optional `source.path` names the Value Object occurrence to edit instead of that Entity. Optional `set` maps canonical member names to complete assigned values; omitting it spells a change-free edit |
| `when.attempts` | `when` | conflict | an ordered retry sequence of optimistic-lock keyed `UPDATE` attempts, each carrying its own `statements` + `affectedRows` + `write` |
| `when.write` | `when` | rejected | a write the validator MUST refuse pre-SQL — a row, or a predicate-selected, keyed, or target instruction, dispatched on the members it carries (see *Rejected cases*) |
| `when.model` | `when` | rejected | an inline model descriptor whose accepted-model formation is invalid — a standalone/table-level defect, cross-entity family invariant, or relationship join type mismatch a model-aware validator MUST reject pre-SQL; kept inline so the shared `models/` registry stays loadable (see *Rejected cases*) |
| `when.evolve` | `when` | evolution | the two accepted models the case evolves between: `earlier`, a model descriptor path or the explicit fresh-provisioning sentinel `null`, and `later`, a model descriptor path. It is an `evolution` case's ONLY `when` member (see *Evolution cases*, below) |
| `when.uow` | `when` | no | the transaction options the action's outer invocation EXPLICITLY requests (`concurrency: locking \| optimistic`, `retry`, `isolation`); a field the case omits is omitted at the invocation and resolves to the Database Root's configured default — `given.databaseOptions`, else the built-in (`m-unit-work`, `m-auto-retry`, `m-db-port`) — and no field may be `null`; `concurrency` is the requested Concurrency Preference, not a claim that every Entity uses one strategy; descriptive apart from `isolation` |
| `when.uow.accessMode` | `when.uow` | no | admitted on `read` and `boundary` cases alone: the Access Mode (`m-db-port`) the outer invocation's entrypoint selects (`m-execution` *Read-only transactions*) — `read-write`, the default when omitted, or `read-only`, whose request names no `concurrency`. **Prescriptive** like `isolation`: an API Conformance Suite invokes the matching entrypoint. No root configures it, because the mode is the entrypoint's rather than an option |
| `when.uow.isolation` | `when.uow` | no | the portable Isolation Level (`m-db-port`) every held session or `uow` group the case opens is opened at — `read-committed` \| `repeatable-read` \| `serializable`, the core serialized values. **Prescriptive**: the harness opens each held session at it through the provider seam, and an API Conformance Suite passes it to each group's own transaction. Omitted means the invocation requests the Database Root's configured default (`given.databaseOptions.isolation`, built-in `read-committed`), which the harness resolves the same way for the sessions it holds. A case never names an engine's own level or a session variable |
| `when.stream` | `when` or a scenario read step | no | the streamed delivery of a `read` case (`{batchSize}`) — its presence makes the read streamed rather than eager, and its `batchSize` is the page size in ROOT positions; admitted only beside `then.graph`, and in its second placement on a `uow`-grouped scenario read step whose own `statements` are the delivery's pages (see *Streamed reads* and *Streamed read steps*, below) |
| `when.page` | `when` or a scenario read step | no | the paged delivery of a `read` case (`{size, offset}`) — its presence makes the read deliver one atomic page of the Continuation Order: the `size` roots after the first `offset`, within any declared `limit`. Admitted only beside `then.graph` / `then.graphs` and the required `then.page`, never beside `when.stream`, and in its second placement on a `uow`-grouped scenario read step whose one statement is the page (see *Paged reads* and *Paged read steps*, below) |
| `when.equivalentEncodings` | `when` or a scenario read step | no | alternate authoring encodings of the sibling `objectQuery`; each MUST normalize and canonicalize to it |
| `then.statements` | `then` | yes* | the golden SQL an impl must emit — an ordered list of `{sql, binds}` statement entries (dialect-keyed map form), one per deep-fetch level or write-sequence DML step; empty only for a read whose result position has no concrete subtype, or a page starting at or past its declared `limit` (see *Structurally empty reads*, below). *Absent for scenario / attempts cases, whose golden SQL lives per step; disallowed on boundary and edit cases |
| `then.referenceSql` | `then` | conditional | an independent naive oracle (see below) — a plain string, OR a dialect-keyed map where the naive spelling is dialect-specific; for a deep fetch it is the naive single-statement oracle for the **root** row set |
| `then.rows` | `then` | read | the rows the query must return (single-statement / flat-result cases) |
| `then.graph` | `then` | read | the assembled object graph a deep fetch must produce (one of `then.rows` / `then.graph` / `then.graphs` is REQUIRED for a read case) |
| `then.graphs` | `then` | read | an ORDERED array of per-milestone graphs a `history` / `asOfRange` snapshot read materializes (see *Milestone-set graphs*, below) — each entry `{pin, graph}`; coexists with `then.graph` exactly as `then.rows` does |
| `then.page` | `then` | paged read | what a paged read observed beyond its roots, `{hasNext}`: whether a root follows the page. Required exactly beside `when.page` (see *Paged reads*, below) |
| `then.storedDataIssues` | `then` | read | the stored-data diagnoses a graph-form read publishes for the result positions whose stored state contradicted the declared model — one `{ordinal, hydrated, issues}` entry per invalid position, in result order (see *Classified stored data*, below) |
| `then.tableState` | `then` | writeSequence | the resulting table state a writeSequence, conflict, scenario, `when.concurrency`, or boundary case asserts once its writes have run, keyed by each table's resolved location qualifier and then its resolved physical name — `px` under the corpus default binding (REQUIRED for a writeSequence case and a state-graded scenario) |
| `binding` | top level | no | the Database Binding every database-backed observation resolves the case's model under, keyed by Dialect Identity, each value a binding document (`m-database-binding`); a dialect it does not name, and every case without one, uses that dialect's corpus default binding (`bindings/default.yaml`, placing everything in `px`). Golden SQL, naive SQL, and `then.tableState` name every table exactly as the binding places it |
| `when.evolve.earlierBinding` / `laterBinding` | `when.evolve` | no | evolution cases only: the dialect-keyed binding each endpoint resolves under, each independently inheriting the case `binding`, else the corpus default; an absent (`null`) earlier model has no earlier endpoint to bind |
| `then.units` | `then` | state-graded scenario | each `uow` group's fate, keyed by its label: `outcome` `committed` or `rolledBack`, and for a group a flush failure ended, its `flushFailure` (see *Unit fates*, below); a golden-graded group stating none commits |
| `then.errorClass` | `then` | error | the neutral `m-db-error` category a triggered error must classify to (`uniqueViolation` / `constraintViolation` / `deadlock` / `lockWaitTimeout`) |
| `then.nativeCode` | `then` | error | the per-dialect native code each driver must surface (Postgres SQLSTATE string, MariaDB vendor errno) |
| `then.outcome` | `then` | boundary | the portable expected outcome (`committed` / `aborted` / a surfaced error kind / a refused boundary option — `option-conflict`, `boundary-failed`, `connection-refused`), stated directly or as a dialect-keyed map whose omitted dialect the case makes no claim about |
| `then.result` | `then` | edit | `members` is the complete expected declared-member observation of the edited value. Omission is meaningful for presence-aware Value Objects: a member absent from this map must remain unpopulated rather than becoming present with `null` |
| `then.carry` | `then` | edit | native witnesses for `m-edit`'s complement contract: `auxiliary` requires a shared payload identity, independent source/result bindings, and no hook dispatch; `derivedCache` requires the expected recomputed `value` and exact evaluation count after the source cache was warmed |
| `then.source` | `then` | edit | source preservation after derivation; `unchanged: true` requires all declared source members and warmed native witness state to remain unchanged |
| `then.rejectedRule` | `then` | rejected | the normative rule the input violates, from the closed vocabulary a model-aware pre-SQL validator MUST enforce (see *Rejected cases*) |
| `then.evolution` | `then` | evolution | the COMPLETE Evolution `evolve` returns for the two endpoints — its `kind`, `operations`, `behavioralImpacts`, `overlapVisibleOperations`, and `coordinationRequirements`, every member authored even when empty (see *Evolution cases*, below) |
| `then.schema` | `then` | unilateral evolution | the Schema Delta expectation for every supported Dialect, keyed by Dialect Identity; each cell is exactly one of `delta` (that dialect's ordered `statements` and `createdIndices`) or `unsupported` (the complete ordered physical operations it cannot render). REQUIRED of a UNILATERAL `evolution` expectation, which is exactly what schema generation accepts, and FORBIDDEN on a coordinated one, which is not an accepted input |
| `then.migration` | `then` | coordinated evolution | the Coordinated Migration expectation for every supported Dialect, keyed by Dialect Identity; each cell is exactly one of `steps` (that dialect's ordered steps, each a generated `statement` or a `manual` action, with its `causedBy` operations) or `unsupported` (the complete ordered physical operations it cannot render). REQUIRED of a COORDINATED `evolution` expectation, which is exactly what coordinated migration accepts, and FORBIDDEN on a unilateral one (see *Evolution cases*, below) |
| `then.executionLifecycle` | `then` | no | the transient execution-lifecycle oracle (`m-execution-lifecycle`) — normalized Root Executions and their ordered Started and Finished events (see *The execution lifecycle oracle*, below); disallowed on a `rejected` case, which reaches no database |
| `then.databaseCalls` | `then` | no | the DATABASE CALLS the case costs — every statement presented to the port, a FAILED, not-executed, or unconfirmed one included, with transaction demarcation (begin, commit, rollback) counting none, exactly as `m-execution-lifecycle` counts them, so a case authoring both this and `then.executionLifecycle` states one number twice and the two MUST agree. Default `1` for the shapes that reach the database, `0` for a `rejected` case and for an `evolution` case. For a deep-fetch case it MUST equal the authored/executed `then.statements` count (child SQL is omitted after an empty parent-key level, at a level whose target position has no concrete subtype, and at a back-reference level); for a write sequence it MUST equal the ordered DML statement count PLUS its reservation statements PLUS the resolving reads the sequence owes (see *Resolving reads a write owes*, below); for a scenario the SUM of per-step Database Calls — `0` where every step costs none; for a RETRY-shaped case (a `when.attempts` conflict, or a `boundary` case whose fault is retried) the sum across EVERY attempt, not the last one's alone, each attempt's own resolving read included. A `rejected` case is refused pre-SQL and an `evolution` case describes two accepted models without executing anything, so each costs `0` declared or not: the count a consumer derives for one that omits the field is `0`, not the global default, which is why every such case in the corpus omits it. Those three shapes, one outcome, and one read are the whole of the relaxation — a case whose `then.outcome` is `boundary-failed` costs `0` too, its boundary having never opened and its callback never run, in either form that outcome may be stated in: directly, or as a dialect-keyed map whose EVERY named dialect fails to open, since one count answers for every dialect the case claims anything about; and a read whose result position has no concrete subtype, or whose page starts at or past its declared `limit`, declares `0` beside its empty `then.statements` (see *Structurally empty reads*, below) — and every other case asserts one operation that reaches the database |
| `then.tolerance` | `then` | no | absolute numeric comparison tolerance; omit for exact comparison (the default). Declare only where an inexact numeric representation requires it |

#### How a case spells an Entity

Every case field that ROUTES by model identity — an `objectQuery`'s own
`target`, a `writeSequence[].entity`, a
keyed or conflict write's `entity`, and a predicate write's `target.entity` —
carries an Entity spelling under `m-metamodel`'s identifier constraint and parse
rule: an Entity's local name begins capitalized and every namespace segment is
lowercase. Each admits the two spellings a reference position admits
(`m-predicate`) — the bare local name, legal wherever it names exactly one
declared Entity of the case's model, or the canonical `<namespace>.<Entity>` —
and resolves by the same rule.

This is addressing vocabulary. It is distinct from the *result* vocabulary a
case asserts — `then.graph` root keys, narrowed-view keys, and `_type` —
which names what a read materialized rather than what it addressed, and keeps
its own rule stated with each. The two are spelled differently on purpose, and a `then.graph` root key is where that is easiest to
get wrong: it is the queried Entity's **local** name, derived by resolving the
query's own `target` and taking the resolved Entity's local name, never the
canonical spelling `target` itself now carries. `_type` is what disambiguates
inside a graph whose family shares a local name across namespaces: it always states
the node's canonical Entity name.

#### Read targeting (`objectQuery.target`)

Every read names the entity it targets, **inside its own query**. A read case
carries one `when.objectQuery`, and every **read step** of a scenario
case carries one `objectQuery` of its own; each names its `target`. No envelope
repeats it as a sibling field, so a read is ONE document and the pairing cannot be
half-authored.

`target` names the **queried position** the query starts from. When an
entity participates in an inheritance family (`m-inheritance`), that position may
be abstract: an abstract **root** targets the whole family (its **effective
concrete set**), an abstract **subtype** targets its concrete descendants, and a
concrete subtype targets itself. A non-inheritance entity's effective concrete set
is the entity itself.

`target` is a first-class, machine-checkable field, not documentation: a
model-aware harness cross-checks the query against ITSELF — every queried-entity
`Class.attribute` / `Class.relationship` reference it carries (the class part of
each top-level predicate, Sort Key, nested-value-object path, navigation
relationship, and the relationship of each Include Path's first segment) MUST be **consistent** with `target`; a
navigation's inner predicate resolves against the *related* entity and is not
cross-checked. The
cross-check is **family-aware**: a reference class `C` is consistent with the
target `T` when `C`'s effective concrete set is a **subset** of `T`'s — a subtype
of an abstract target is consistent, a sibling or a broader position is not. For a
non-inheritance entity the effective set is the entity itself, so "subset" reduces
to the pre-inheritance "equal".

This cross-check reads the query's declared `target` and is deliberately
weaker than the rule it guards: `m-predicate`'s positional rule asks
each reference of the **active position** — the queried position as narrowed by
the query's `narrowTo` clause and re-narrowed by every enclosing `narrow`, and,
for a Sort Key, the position the ordered rows
occupy — and classifies a violation as `subtype-attribute-outside-narrow-scope`
or `attribute-outside-active-position` (below). A read case whose references pass
this cross-check can still be refused by that rule, and MUST be authored so it is
not: a `rejected` case is the shape that pins the refusal.

An abstract-target read (an abstract `target`, or an abstract position constrained
by the query's `narrowTo` clause) materializes complete concrete
instances. Every leaf stating an inheritance participant, whatever its target — a
`then.rows` entry, an `expectRows` entry, or a graph node — carries the
**`_type`** key (`m-inheritance` *Materialized field keys*). It is **not
projected as SQL**: under `table-per-hierarchy` an abstract target's golden SQL
projects the **raw tag column** (`m-sql`, resolved Q6) and the harness materializes
`_type` from the tag metadata map (`tagValue` -> canonical Entity name) — an
independent, metadata-derived recomputation like the as-of and PK-allocation
oracles. A **concrete-target** read projects only that concrete instance's columns,
and the harness derives its `_type` from the target Entity. Every Subtype
Selection a query carries is validated pre-SQL against the family's effective
concrete-subtype set (`m-inheritance`); an invalid selection is a `rejected` case
(see the narrow rules in *Rejected cases*).

**A "complete concrete instance" reads differently through each result
member** (*Read result form*, below), so what ELSE a leaf carries beyond
`_type` diverges by assertion over one and the same read:

- **`then.rows`** is the flat view of the read's scalar columns: every leaf carries
  the full non-Document **Concrete Selection Mapping** cell sequence in table-wide
  semantic tier order, with root-first ancestry, local declaration order, and
  canonical concrete order stable only within a tier. A cell whose member does not
  apply to the row's concrete is `null`, the fixed superset every row of the
  position occupies (`m-sql` *Read projection*).
- **`then.graph`**, at **every level** — a root or an included level, of a read
  or of a scenario step's `expectGraph` — is the
  **per-variant node shape**: each node carries **only its own branch's
  members** — its inherited chain plus its own declared attributes — and
  **omits every sibling branch's column entirely**, with **no null sibling
  padding** — a materialized `Dog` node has no `indoor` key to be null, exactly
  as an ordinary (non-inheritance) instance never carries an undeclared member.
  This per-variant reduction is **materialization-time** narrowing: the target
  position fixes the family, physical Table/branch shape, and Concrete Selection
  Mapping cells, and the read's SQL is the same under either assertion (`m-sql`
  *Read projection*). Graph assembly — never branch shape or the sequence —
  narrows values to the variant's own declared shape.
  `m-inheritance-003`/`-013`/`-015`/`-052` (`then.rows`) and their `then.graph`
  siblings `m-inheritance-106`/`-107`/`-108`/`-109` are this divergence's own
  pair: one read, stated both ways.

A **deep-fetch `then.graph`** keys each eager-fetched related set under the
**relationship name** — or, for a **narrowed polymorphic navigation** (`m-read-planning`,
`m-inheritance`), under the **derived narrowed view key** `<rel>[<Concrete>,
<Concrete>]` (the local relationship name, the effective concrete-subtype set in
canonical alphabetical order by entity name, no spaces). Equivalent authored
narrowings (`narrowTo: [Pet]` vs `[Cat, Dog]`) key the same view; a broad and a narrowed navigation over one relationship
key **different** views. A segment `narrowTo` escaping the relationship target's effective set is a
`rejected` case (`narrow-outside-relationship-target`).

Graph comparison distinguishes collection kinds. Root result sets and
relationship collections compare as multisets (relationship `orderBy` is graded
separately), while a Value Object occurrence with `multiplicity: many` and a
scalar collection — an Attribute or Value Object Attribute with
`multiplicity: many` — compare positionally because their order is semantic.
Duplicate Value Object elements and duplicate scalar elements remain distinct.

#### Structurally empty reads

A read whose result position resolves to **no** concrete subtype — an
unnarrowed abstract target with no composed concrete descendant (`m-inheritance`
*Positions with no composed concrete subtype*) — issues no statement (`m-sql`
*Inheritance — a position with no concrete subtype*). Its case authors that
observation rather than omitting it:

```yaml
shape: read
when:
  objectQuery:
    target: parallax.compatibility.Concept   # composes no concrete subtype
    predicate: { "true": {} }
then:
  statements: []
  rows: []
  databaseCalls: 0
```

`then.statements` stays required and is empty, `then.databaseCalls` is required and
`0`, and the result member is the empty observation its result form already has:
`then.rows: []`, a `then.graph` whose root list is empty, or `then.graphs: []`.
The case carries no `referenceSql`, since no naive statement can read a position
no table describes, and no `storedDataIssues`, since no row reaches delivery.
Includes and a `when.stream` or `when.page` member change none of this: there are
no root rows to fetch beneath, a delivery ends at its first page, and a page states
`then.page: { hasNext: false }`.

A paged read is the one other read that issues no statement: a page whose
`when.page.offset` is at or past the query's declared `limit` (`m-read-delivery`
*Paged delivery*). Its case authors the same empty observation, for the same
reasons — no statement runs for a naive one to cross-check, and no row reaches
delivery — beside `then.page: { hasNext: false }`. Its emptiness follows from the
declared limit and the position alone, which is what grades it.

The relaxation is the ordinary `read` shape's alone, and the schema can only
admit it. Model- and query-aware validation decides it: an empty statement list
is valid exactly where the reader's result position is empty or its page starts at
or past its declared limit, such a read authors no statement, and every other read
authors and executes its statement even when no stored row matches. A live root whose Include targets an empty
position needs nothing new: the root and every live level author their
statements, the empty level authors none, and `then.graph` shows the requested
view loaded empty (`[]`) or null.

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
    document-resident scalar are scalar columns and are stated. A position whose only
    stored-data issues lie in those left-out occurrences still reads as a row, because
    nothing the row states contradicted the model. Any other record is not a row:
    `then.rows` cannot state one, and `then.graph` grades its diagnoses through
    `then.storedDataIssues`.
  - **`then.graph`** / **`then.graphs`** — the read's instances (a snapshot graph,
    per-milestone graphs, or a deep-fetch tree), each declared value object decoded
    (`m-value-object`).
- **A scenario or concurrency read step** asserts its read with step-level
  **`expectRows`**, a flat observation of its instance-form result. Unlike
  `then.rows`, a step's row also states each top-level Value Object occurrence,
  as its document. An `access` step navigates an already-materialized snapshot
  relationship and issues no read.

`then.rows` and `then.graph` differ only in what they state of one read: the
`then.rows` reads over `customer` state its scalars while their statements carry
`address`. Abstract-target per-variant narrowing (`then.graph`'s per-variant
node shape versus `then.rows`'s concrete-superset row) is a graph-assembly shape
difference over the same Concrete Selection Mapping, not a projection difference.

#### Milestone-set graphs (`then.graphs`)

A single-instant read materializes **one** snapshot graph, asserted by
`then.graph`. A **milestone-set** read — `history` (the full milestone set) or
`asOfRange` (every milestone overlapping the window) — materializes **one graph
per milestone**, asserted by **`then.graphs`**: an ordered array of `{pin, graph}`
entries. `then.graphs` coexists with `then.graph` exactly as `then.rows` does — a
single-instant read carries `graph`, a milestone-set read carries `graphs` — and a
read case satisfies its `then` requirement with any one of `rows` / `graph` /
`graphs`.

Each entry's **`pin`** is the milestone's OWN edge coordinate — its from-instant
per declared dimension, keyed by `valid-time` or `transaction-time` — and its
**`graph`** is the plain-value graph materialized at that
pin, the same root-class-keyed shape as `then.graph`. The pins are **milestone
pins, not a shared root pin**: `history` returns each milestone pinned to its own
from-instant, and `asOfRange` returns every overlapping milestone independently
pinned to its own from-instant (never to the window bounds) — the
`m-temporal-read` edge-point read, now observed as a graph per milestone. The
single root query returns the whole milestone set in one Database Call; the
harness partitions those rows by milestone pin (matching each pin's per-axis
from-instant to the row's from-column) and asserts each partition equals its
declared graph. The pins are **pairwise disjoint** — every milestone belongs to
**exactly one** declared graph, so an overlapping or duplicated pin (two graphs
claiming the same milestone) is a loud failure, as is a milestone matched by no
pin. (A v1 milestone-set graph carries **no** deep-fetch includes —
history-with-includes is the `snapshot-history-includes` feature
(`m-snapshot-read`) — so each graph is rooted at the read's own query `target`.)

#### Streamed reads (`when.stream`)

A read case is **streamed** when its `when` carries the context member
**`stream`**, whose sole field **`batchSize`** is the page size the client asks
for, counted in **root positions** and never in included relationship rows. The
member is **prescriptive**, as `when.uow.concurrency` is: its presence states
that the read is delivered one root at a time in the Continuation Order over
keyset-paged root statements, not that an eager read happened to be executed
that way.

It names **no representation**. Delivery is the verb and the namespace stays the
surface's, so an implementation satisfies a streamed case through whichever
streamed read it exposes; two surfaces over one materialization are `m-wire`'s
subject, not this one's.

`when.stream` is admitted beside `then.graph` and beside `then.graphs`, and never
beside `then.rows`, which has no streamed peer: its flat observation states a whole
result rather than roots delivered one at a time.

The member has a **second placement**: a scenario READ step (*Streamed read
steps*, below). It means one thing in both — this read is delivered one root at a
time — and is graded by the same properties in both. What differs is only where
the pages are authored: a `read` case's whole `then.statements`, a step's own
`statements`.

**What the case asserts is the whole delivery, page boundaries included.**
`then.statements` is the ordered concatenation of the pages' own statement
groups: each page is an ordinary read of a bounded root query (`m-read-delivery`),
so a page costs the ordinary `1 + L` — its root statement plus one statement per
child level `m-read-planning` does not elide — and the page loop adds nothing to
that ceiling. The root
statements are **not one repeating text**: the first page's carries no seek
conjunct, so it differs from every later page's; two continuing pages differ from
each other wherever their coordinates differ in NULLNESS, a null one being sought
through a null test rather than through a comparison; and two child levels of the
same relationship differ whenever their pages gathered different numbers of
parent keys. A flat ordered list of `{sql, binds}` states all of that with no new
authoring form.

Three properties of that list are graded independently of the SQL text:

- **The page size is honored.** A page's root statement binds its requested size,
  which is `batchSize` plus the one **lookahead** root a page reads past its batch
  and never delivers — or, where a declared `limit` leaves no more than a batch
  undelivered, exactly that remainder, which carries no lookahead because the
  limit is a read boundary rather than a filter. The page delivers at most
  `batchSize` roots either way.
- **The continuation is the previous page's own last root.** A page after the
  first binds the Continuation Order coordinates of the root the previous page
  delivered last — one per term of that order. This is what makes a streamed case
  `query-result-dependent` even when it declares no includes at all (see *Compile
  eligibility*, below). A milestone-set read's order carries the milestone edge
  after the key, so its coordinates include each declared axis's own start
  instant, bound in the canonical instant spelling every other instant bind
  carries.
- **Exhaustion is proven, not assumed.** A page shorter than the size it
  requested ends the delivery; one that came back full proves another page
  follows. The lookahead root is what decides that, so exhaustion costs **no**
  terminal statement of its own, not even where the delivered roots fill the
  final page exactly. A final page the declared `limit` capped ends the delivery
  on the limit alone, having read nothing the limit excludes.

The result member is the one the same Object Query carries unstreamed, stating
the same thing: `batchSize` changes neither membership nor order nor what a root
carries, so a streamed case needs no authoring form of its own for its result.
`then.graph` is the roots an **eager** read publishes, in the same order.
`then.graphs` is a **streamed milestone-set read** (*Milestone-set graphs*,
above), whose roots the delivery publishes one at a time, each standing at its
own milestone pin: the graphs are recovered by partitioning the delivered roots by
that pin under the same pairwise-disjointness rule the eager form states, so what
the two forms assert is one milestone set either way.

A **batch-size pair** — two cases sharing one model, one `when.objectQuery`, and one
`then.graph`, differing only in `batchSize` and in the physical observations that
follow from it — is how the corpus proves that invariance, on the file-based
precedent *Cross-layout twin proofs* sets: the corpus executes authored goldens
rather than compiling them, so a second page size needs authored goldens of its
own, and a within-case re-run field would be ungradeable by the corpus's own
primary oracle. Such a pair is named
`<module>-NNN-<proof>-batch-size-twin-<batchSize>.yaml`, its pair identity is
`<module>-<proof>`, and a static gate asserts the members agree on everything
their shared claim covers.

`then.databaseCalls` needs no rule of its own: every authored page statement
executes, so the deep-fetch rule (the count equals the authored statement count)
already holds across pages.

#### Paged reads (`when.page`)

A read case is **paged** when its `when` carries the context member **`page`**,
whose fields **`size`** and **`offset`** state the window the client asks for: the
`size` roots of the Continuation Order that follow the first `offset`, within any
declared `limit` (`m-read-delivery` *Paged delivery*). Both are required and count
root positions, never included relationship rows; `size` is at least `1` and
`offset` at least `0`. Like `when.stream`, the member is **prescriptive** and names
no representation, and a read is delivered one way, so a case never carries both.

`when.page` is admitted beside `then.graph` and beside a milestone-set
`then.graphs`, never beside `then.rows`, and always beside **`then.page`**, the
group of what the page observed beyond its roots. Its one member, **`hasNext`**,
states whether a root follows the page; a later observation joins it additively.

```yaml
when:
  objectQuery: { target: parallax.compatibility.Order, predicate: { "true": {} } }
  page: { size: 2, offset: 2 }
then:
  statements: [ … one root statement binding [ …, 3, 2 ] … ]
  referenceSql: select id, … from px.orders order by id
  graph: { Order: [ … the two roots … ] }
  page: { hasNext: false }
  databaseCalls: 1
```

`then.statements` is that one page's own `1 + L` group — its root statement and one
statement per child level its kept roots reach — or empty where `offset` is at or
past the declared `limit` (*Structurally empty reads*, above). The result member
states the page's roots in the Continuation Order. What is graded independently of
the SQL text:

- **The window is bound.** The root statement binds its requested root count and
  then the offset in its one `limit ? offset ?` window (`m-sql` *Offset pages*).
  The count is `size` plus the one lookahead root, or — where the declared `limit`
  leaves no more than a page after the offset — exactly that remainder. The
  statement returns no more rows than it asked for, and the page keeps the first
  `size`.
- **The next root is derived.** `then.page.hasNext` is true exactly where the
  statement returned more than `size` rows, so it is false for a page the limit
  capped, a page issuing no statement, and a page of a position with no concrete
  subtype.
- **The lookahead reaches nothing.** Child levels gather keys from the kept roots
  alone, so a level fetching the lookahead root's children binds keys the page does
  not reach, and every listed child statement must run.
- **No coordinate is captured.** A page is no page of a streamed delivery and its
  statement carries no capture cell (`m-object-query` *Paging*).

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

A paged case needs no compile-eligibility declaration on account of paging: a page
binds nothing its own result decides, so only what makes any read
query-result-dependent — Include levels binding gathered keys — makes a paged one so
(*Compile eligibility*, below).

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

A snapshot graph is a plain-value tree, but an included **back-reference** can
reach a node already on the current path — `[items, items.order]` navigates
`Order → items → order`, and `items[0].order` is the ROOT `Order`. This is a legal
in-memory cycle (`m-snapshot-read`). What keeps the graph JSON finite is the
**requested include tree**, not a cycle detector: each level is unwound under the
subtree still admitted below it, that subtree strictly shrinks with depth, and the
walk therefore terminates. A back-reference level (`m-read-planning`) renders its
target once, in full, and ends its path (`deep-fetch-past-back-reference`), so no
level remains below it. A level reaching an ancestor through another association
is unwound like any other, with whatever levels remain below it:

```yaml
then:
  graph:
    Order:
      - id: 1
        name: Ada
        items:
          - id: 11
            orderId: 1
            sku: A-100
            order: { id: 1, name: Ada }   # the last level: rendered whole, no relationship left
```

A **diamond-shared** node at a non-cyclic position (two include paths reaching the
same row that is not an ancestor, as in `m-snapshot-read-001`) is likewise rendered
in full at each position.

#### Classified stored data

A result position whose stored state contradicted the declared model publishes a
classification rather than itself (`m-snapshot-read`). Its `then.graph` position
carries the collapsed node when hydration completed and `null` when no value could
be produced without inventing one, and the diagnoses ride
**`then.storedDataIssues`** — one entry per invalid position, in result order:

```yaml
then:
  storedDataIssues:
    - ordinal: 5
      hydrated: true
      issues:
        - code: stored-data-one-wrong-kind
          entity: parallax.compatibility.Customer
          member: parallax.compatibility.Customer.address.geo
          objectKey: { entity: parallax.compatibility.Customer, key: { id: 6 } }
```

`ordinal` is the position's zero-based place in the ordered result, `hydrated`
distinguishes a collapsed value from an absent one, and `issues` is the closed
diagnosis set that position carries — deduplicated within the position and repeated
in every position that reaches the same invalid node. A conforming read authors the
key not at all.

A **streamed** read states the key exactly as its eager peer does. A delivery
classifies the same positions at the same ordinals — a page size decides nothing
about which roots contradict the model — so the observation is the delivery's own
and never a second eager read's.

An issue names its `code`, `entity`, `member`, and `objectKey` and deliberately
states **no rejected value and no occurrence path**. Both are part of the public
diagnosis (`m-read-delivery` *Evidence a public issue carries*), and neither is
statable here as one comparison: a rejected structured value is a detached
read-only mapping whose equality is object-key-order-insensitive and whose
absent-member marker is a language singleton, and a path addresses array
positions a `member` identity cannot. What a case CAN state portably is which
occurrence earned which verdict, which the four fields already fix — and
`given.corrupt` states the rejected value on the other side of the same case, so
a corpus case that corrupts a location and asserts a diagnosis at it already
pins the pairing the evidence fields would restate. The evidence values
themselves are graded per language, against the same stored states.

#### Corrupting stored state

A case that needs storage its own model contradicts names the corruption rather
than authoring a fixture wrong. **`given.corrupt`** is an ordered list applied
after the model's conforming fixtures load and before the action, and each entry
addresses one occurrence with the vocabulary `then.storedDataIssues` reports one
in:

```yaml
given:
  corrupt:
    - entity: parallax.compatibility.StreamCoordinate
      key: 102
      member: [day]
      value: "0000-13-99"
```

`entity` is the canonical Entity spelling, `key` the row's model primary-key value,
`member` the entity-relative logical path — declared member names, with an integer
for an array position — and `value` the raw stored value written there, authored
as the JSON it becomes and never re-encoded. Sharing the addressing with
`StoredDataIssue.path` is what makes a case read as one sentence: corrupt this
location, expect a diagnosis at this location. Nothing is translated between the
setup and the assertion, so a disagreement between them is a defect the case
exposes rather than absorbs.

**An addressed Entity MUST be non-temporal.** `m-metamodel` admits no composite
primary key, so one `key` value addresses one row — but only where the row's
PHYSICAL key is that model key. A temporal Entity's rows are keyed by the model
key together with each As-Of Axis's end instant (`m-storage-layout`), so one
value there addresses a milestone CHAIN and names no single row in it. Left
admitted, the same address would mean two different things — every milestone of
the key corrupted, or none — so it is refused instead: by every adapter, in the
same terms, and by the corpus's own static validation before any adapter runs.
This refusal is about the CASE rather than about one entry, so an adapter judges
every entry's Entity before it applies any entry: a legal entry standing before a
temporal one leaves no corrupted state behind. Every other refusal this grammar
states is reached by resolving one entry's own address, so it MAY follow earlier
entries' writes; the case is ungradeable either way, and no adapter is required
to undo them.

The consequence is deliberate and bounded: a temporal Entity's document-resident
state has no corpus expression, and giving it one means adding a per-milestone
locator to this grammar first, which is a specification change and the
prerequisite for the first case that wants a temporal stored-data verdict.

The address is **logical**, so it names one occurrence under either Storage
Layout and stops wherever the case means it to. One that stops at a top-level
Value Object occurrence names the OCCURRENCE, and `value` replaces what the whole
occurrence is stored as — which is how a case states a wrong-kind verdict at a
`One` or a `Many`. One that stops at a scalar collection names the whole
collection in the same way, and one that adds an array position names one
element. Under `Columns` such an occurrence or top-level scalar collection keeps a
Structured Column of its own, whose stored root is the object or the array it is,
so an address descending past it indexes that value directly rather than a member
of a shared document.

Each adapter realizes the step in its own way — the case states what is wrong
once, portably. Raw post-load SQL would be authored per dialect, which is
tolerable where `given.apply`'s statements arrange timing but not here, where the
corrupt value is the subject of the assertion and must mean the same thing on
every provider and in every language target.

**The corrupt value bypasses the canonical-literal oracle, and only it.** A
fixture leaf is authored in canonical Wire output and re-decoded at authoring
time, which is why the six issue codes below the document level cannot be seeded
from a fixture at all; a corruption is stated as raw storage and written as
authored. Canonical fixtures and ordinary writes therefore stay conforming by
construction, and relaxing the authoring oracle — which protects every fixture —
is never traded for the few deliberately broken rows.

**An addressed member MUST be stored in a Structured Column** — document-resident,
or a top-level scalar collection's own structured Column. A member value inside a
Structured Column, and a `Columns` occurrence's or scalar collection's own
Structured Column, hold any JSON value. A generated `Document` Table's shared
Structured Column constrains only its root to an object (`m-storage-layout`
*Document root constraint*), and every address names a member beneath that root,
never the root itself. Every corruption a case can state is therefore storable on
both dialects without touching DDL. A typed, constrained Column can be made to hold a
non-conforming value only by first removing the constraint that forbids it, and a
case that altered its schema would no longer be reading the model it declares. Two
consequences are deliberate and permanent: `stored-data-primary-key-null` and
`stored-data-primary-key-undecodable` have no corpus expression, because a model
primary key holds a direct-column role under either Storage Layout
(`m-storage-layout` *Direct roles and document residency*), and neither does a
`stored-data-family-tag-unknown`, whose discriminator is framework-owned and names
no declared member. The two primary-key codes stay graded per language, against
rows built directly, and the corpus grades the six a document can carry. An
unknown family tag reaches the corpus another way, without corruption: a canonical
row of a concrete subtype the reading model does not compose (*Provisioning
through another model*, below).

**A corrupted Continuation Order member stays reportable.** A streamed page rebinds
each coordinate carrier in the form its own expression compares (`m-sql`
*Continuation coordinates*), so a text-compared document extraction reports the
stored text itself and a casting extraction reports the database's own cast result,
which is in the declared value space by construction. A case may therefore corrupt
a member the Continuation Order names and still author that page's binds — and the
two values it then shows are deliberately different things: `given.corrupt` states
the logical value the read rejects, and the page's coordinate bind states what the
database's own `ORDER BY` expression evaluated.

#### Provisioning through another model

A read case normally provisions its database from the model it reads through.
**`given.provisioningModel`** separates the two roles: it names a second model
descriptor, by the same path convention as `model`, whose derived DDL and
canonical fixtures establish the stored state, while the top-level `model` forms
the query and executes it. This is how a case observes storage another accepted
model legitimately wrote — such as rows of a concrete subtype a newer model
composes and the reading model omits — rather than storage corrupted in place:

```yaml
model: models/composed-beast-reader.yaml        # Beast + Wolf: the reader
given:
  provisioningModel: models/composed-beast-provisioning.yaml  # Beast + Wolf + Bear
```

The roles do not overlap:

| Role | Model | Owns |
|---|---|---|
| setup | `given.provisioningModel`, else `model` | DDL, fixture validation and loading, `given.corrupt` addressing |
| reader | `model` | query validation and execution, projection, discriminator interpretation, every `then` observation |

Both descriptors are independently accepted models, and the pair is otherwise
unconstrained: a provisioning model may add Entities, members, or concrete
subtypes, and nothing requires the pair to be an evolution `m-model-evolution`
classifies one way or another. The field states a freshly provisioned starting
state, not a migration between the two, and no setup statement counts toward the
read's statements or Database Calls. Storage the reader cannot execute against
fails the case visibly; nothing repairs it. Expectations stay the reader's: an
expected issue names the reader's Entities, never a subtype only the provisioning
model declares, so an unknown tag is reported at the reader's family root:

```yaml
then:
  graph:
    Beast: [null]
  storedDataIssues:
    - ordinal: 0
      hydrated: false
      issues:
        - code: stored-data-family-tag-unknown
          entity: parallax.compatibility.Beast
```

An unknown tag names no member and no object key: the row resolved to no concrete
identity. The member is admitted on `read` cases alone, the one shape whose
observation is what the reader makes of stored state.

### `then.statements`, `then.referenceSql`, `then.rows` (the oracle question)

Each case carries **three independent things**, and the harness cross-checks all
three:

- **`then.statements`** — the *optimized* golden SQL an implementation is
  **expected to emit** (the per-dialect `sql` inside each statement entry). This is
  the normative, per-dialect SQL contract a real ORM is graded against.
- **`then.rows`** — the result the query must return, authored against the small
  fixture dataset.
- **`then.referenceSql`** — a deliberately *naive, obviously-correct* second
  formulation of the same query (e.g. a plain `IN (subquery)` instead of an
  optimized `EXISTS` join). An **independent oracle**.

Why the oracle matters: if a human hand-authors the golden `then.statements` and
`then.rows`, both can be wrong *in the same way*, and a harness that only runs the
golden SQL and compares to `then.rows` would still pass — self-consistent but
incorrect. The independent `then.referenceSql`, written naively, is unlikely to
share the bug; if both return identical rows against real data, we have high
confidence the golden SQL is correct. (This is Reladomo's own
`validateMithraResult(op, rawSql)` discipline, made portable.)

**Policy.** `then.referenceSql` is **REQUIRED for non-trivial cases** (joins, deep
fetch, temporal predicates) and **OPTIONAL for trivial single-table
predicate cases** where `then.rows` is obviously verifiable by eye. Paged cases
follow [*Paged reads*](#paged-reads-whenpage).

## The layered assertion model

Per case, against a freshly-provisioned database selected via the provider seam,
the harness asserts:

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

A fifth layer — **Database Call count consistency** — applies to relationship /
deep-fetch cases: the number of authored/executed golden SQL statements equals
the declared `then.databaseCalls`, each non-empty child level executes keyed by the
distinct parent keys gathered from the previous level (an **unordered set** — the
`IN`-list bind order is *not* part of the contract, since it never changes which
children match, and child result order is fixed by the level's own `orderBy`; the
harness therefore compares each level's binds order-insensitively, consistent with
the order-insensitive row comparison of layer 2, and an implementation MUST NOT
sort these keys at runtime to match the fixture), empty parent-key levels,
levels whose target position has no concrete subtype, and back-reference levels
execute no child SQL, and the in-memory-assembled object graph equals the case's
`then.graph`. This is what proves N+1 elimination automatically (a 1 → N → N
deep fetch with non-empty levels must run in exactly 3 statements, not 1 + N +
N; a deep fetch whose root is empty runs only the root statement, and one whose
root position has no concrete subtype runs none). For these
cases `then.statements` is an **ordered list** of statement entries (root plus
the child levels that execute) rather than a single entry, and `then.graph`
replaces (or accompanies) `then.rows`.

For a **streamed** read (*Streamed reads*, above) this layer applies **per page**
rather than once over the whole list: the statements partition into the pages'
own `1 + L` groups, and a group's child levels are keyed by the distinct parent
keys **that page's** roots gathered, never the whole result's. The partition
itself is graded beside them — the requested size each root statement binds, the
page size plus the one lookahead root a page reads past its batch; the
Continuation Order coordinates a page after the first seeks from, which are the
previous page's last KEPT root's; and whether a page that came back with every
root it asked for is followed by another — so a delivery that reached the same
rows through different pages fails the case rather than passing on its graph
alone.

A **path-root guard** (`m-object-query`'s `appliesTo` beside a path's
`segments`) participates in this layer twice, and both are declared rather than
inferred. Its level's authored `IN` binds must equal the keys gathered from the
**guarded** root objects alone, so a guard that a case declares but an
implementation ignores fails on the bind comparison rather than passing quietly.
And per-path statement counts follow the guard's **resolved source set**, so
`then.databaseCalls` must be derived under the new shape rather than carried over:
two paths whose guards resolve to the same set are **one** navigation, while every other
relation between two guards — disjoint, overlapping, or one containing the other
— is two, even where the second fetches nothing the first did not
(`m-read-planning`). Since a guard creates no view key, a case whose extra navigation is
subsumed observes it in `databaseCalls` and nowhere else: its `then.graph` is
identical to the covering path's alone, and a root object outside every guard
carries **no** entry for that path's relationship rather than an empty one.

For each deep-fetch level whose child entity is temporal, the harness derives the
**propagated as-of binds independently** (an oracle, parallel to the ordering
oracle): it reads the root pin from the query's own Temporal Selections, matches
each axis to the child entity's as-of dimension, and computes the expected child
as-of binds (the `infinity` equality for latest, the `[D, D]` range for an
instant, Valid Time first and Transaction Time second). It then splits the authored child binds into the
IN-list slice and the as-of suffix, asserting the slice equals the gathered
parent keys and the suffix equals the computed expectation — so a dropped or
wrong propagated as-of fails the case automatically. A non-temporal child has an
empty suffix.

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
rows (the zero-row shortfall, the `updatedRows != 1` signal) and is replayed, and
a retry that re-reads the now-fresh version and re-applies affects `1`. Every
attempt but the last therefore comes up short; the last comes up short only under
a bound that leaves it unreplayed (below). The final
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
replay is the next authored attempt (`m-auto-retry`). Because a gated shortfall is
replayed within the bound, a case whose final attempt comes up short resolves the
bound that leaves it unreplayed, and a case whose bound admits fewer attempts than
it authors is refused before any read. An
invocation that replays past the last authored attempt, or ends before it, fails
the case.

### Scenario cases (`m-unit-work`)

A **scenario** case proves the unit-of-work contract as an ordered list of
steps over one provisioned database. A **read step** issues an `objectQuery`
(naming its own `target`, as a read case does) with its declared Database Call
count. A **write step** (`write`) commits golden DML between finds, so later
reads observe its effects. With **`rollback: true`** an ungrouped step's unit
of work aborts once the step's call has run instead of committing: what that call
presented — a predicate write's statement, the reads its writes owe — stands in
its golden as a committed step's does, and its still-buffered writes issue
nothing (`m-unit-work` *Abort*); a later find observes the original rows. A
grouped step states no fate of its own: its group's is stated once, in
`then.units` (*Unit fates*, below).

A write step with **`databaseCalls: 0`** and no golden SQL is a **no-op** write —
a versioned `UPDATE` whose `set` changes no attribute issues no DML
(`m-unit-work` *Empty updates issue no DML*), unless it is a grouped step whose
writes a later step's Flush presents (*Which step a statement belongs to*, below),
or a keyed write owing no read whose unit of work aborts with it still buffered.
The harness checks per-step call / golden-SQL count consistency and executes each
step; it never compiles a query to SQL. A scenario authoring `then.tableState`
also grades the final table state.

A scenario case MAY carry an out-of-band **`given.apply`**, applied after the
model's fixtures load and **before the first step** — the same position the
conflict and writeSequence lanes apply it in. Here it is setup rather than a
concurrent writer: it is the only way to put state into a persisted row that no
authored member of the model can produce, such as a key inside a Structured
Column the model declares nowhere (`m-storage-layout`), which is what a newer
version of an application writing that table leaves behind for an older one to
read and carry forward. Carrying it makes the case `single-connection` run-only
like any other (see *Compile eligibility*).

#### Grouping steps into one unit of work (`uow`)

A read or write step MAY carry an OPTIONAL **`uow: <label>`** key — a
string grouping label (an action step MAY NOT). Steps sharing one label execute
inside **one held transaction** (one unit of work, one connection) instead of
each step's own default boundary; a step carrying no `uow` key keeps **exactly** today's
semantics (an ungrouped write step is its own commit/rollback boundary, an
ungrouped find runs on the autocommit connection). This is what lets a story
whose observing find, versioned write, and dependent find all belong to one
unit of work (`m-unit-work`'s prior-observation rule) be authored as the SAME
unit of work the story runs, rather than three separate ones. Grouping is
opt-in: it changes the meaning of no existing (unlabeled) case.

Steps execute in **authored order**; a group's own steps need **not** be
contiguous — two groups MAY interleave, which is how a scenario represents the
classic optimistic-lock race as two competing units of work: one group's
observing find, then a second (concurrent) group's own observe-and-commit,
then back to the first group's conflicting write. Each group is one attempt of
its own invocation, so a case whose `then.units` grades a group rolled back by an
optimistic conflict resolves a `maxRetries` of `0`: under a positive bound the
implementation would replay that conflict (`m-auto-retry`), and such a case is
refused before either group runs. A group **commits** after its
LAST step, **unless** `then.units` states it `rolledBack` — then the WHOLE GROUP
rolls back after its last step instead, exactly the `m-unit-work` **abort
contract** applied to the group rather than one step (*Unit fates*, below). This
is what lets a step later in the SAME rolled-back group (a find re-issued to
force-flush a pending write) observe the mid-transaction state the eventual
abort then erases, before any find outside the group re-resolves the restored,
pre-transaction rows. A **read step inside a group** reads THROUGH the group's
own transaction (read-your-own-writes): its `expectRows` are what THAT
connection observes mid-transaction, never the post-commit / post-rollback
state a later, ungrouped find would see.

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

Attribution follows presentation, not queuing: admission folds, merges, and moves
the writes a group queues, and Write Group formation (`m-unit-work`) orders and
merges them further, so one statement of a Flush may carry writes several steps
queued. Every Flush sits wholly inside one step, so no statement is ever split
between steps.

#### Settling against a grouped find

Each keyed submission of a `uow`-grouped write step MAY carry **`on: <index>`**,
naming the earlier find step of its OWN group whose result it settles against. The
reference spells one thing the write row cannot: which of the group's reads handed
over the value being written. It reuses the action step's own `on` spelling, and
takes only the single index form — a keyed write settles against the one observed
state its value came from, so a set of sources would name none. A write step
carries no `on` of its own: the value a write is handed belongs to each
submission.

A submission's `on` MAY instead be the pointer `/scenario/<n>/write/<k>` of an
earlier insert submission of its own group, naming the value that insert answered,
which the write revises through the insertion's authority (`m-unit-work`
*Insertion authority*). It names a submission the verb accepted: a refused insert
answered no value. With no `on`, a write takes the value its group's own insert of
the object answered, else the group's latest reading of it.

Everywhere else, a keyed write's observed row comes from **case state**: an
ungrouped existing-state write observes the persisted state the case's own fixtures
and earlier entries left current through the counted resolving reads of its writing
attempt (*Resolving reads a write owes*). All of that unit's reads precede its
writes, grouped by Entity and Valid-Time pin; an insert, a write through the same
unit's insertion, and caller-stated target and predicate writes retain their
exemptions. These reads are adapter choreography, not reads public write verbs
perform implicitly. A write whose emissions depend on that state is run-only (see
*Compile eligibility*). This
reference is the one place that rule is displaced. Where it appears, the write
**MUST** settle against the state the named find observed in this unit of work, and
**MUST NOT** settle against case state. Two obligations follow:

- The named find MUST have observed a row of the write's own key, and the write
  MUST settle against **that** row's observed state — its milestone on a temporal
  target, its version on a versioned one. A write whose named find observed no
  such row is refused; it names evidence that does not exist. On a Bitemporal
  target the write's `validFrom` MUST equal the named find's Valid-Time pin,
  where a write from that source starts.
- Two finds of one key that observed different states — as-of coordinates
  resolving to different milestones, or generations a write of the group moved
  between — stay distinct evidence: a write naming the earlier find settles against
  the earlier find's row, never the later find's.

The reference is legal only where every part of it is meaningful: on an observed
keyed submission (an insert opens its row, and a target or predicate
submission names its own) of a step that declares `uow` (evidence is
transaction-scoped, and an ungrouped write shares a unit of work with no find),
naming an EARLIER step of the SAME group that is a find.

Every profile a keyed write settles against is nameable, because on every one of
them a unit of work may hold more than one piece of evidence about a key. A
milestone chain holds several ROWS per key: a Bitemporal key may hold several
disjoint rectangles current at once, and a **Transaction-Time-Only** key, though
only one of its milestones is ever current, is read at as-of Transaction-Time
coordinates that resolve to milestones of any age, so a group that reads such a
key's current milestone and then reads the same key as of an earlier instant holds
two. A **versioned Non-Temporal** key holds one row, but a group that observes it,
writes it, and reads it again holds one observed **generation** per read, and the
Object State Key `m-unit-work` files evidence under distinguishes them by the
observed version. Naming the find is what says which of them the write was handed.

An implementation keying by identity alone answers only one of the several, and
which one it loses depends on the profile: a temporal write settles against a
historical milestone while the current one its value came from is the one it can
close, and a versioned write gates on a generation its value never saw. Where a
write names no find, its evidence is the group's **latest** reading of that key,
which is the only reading an unnamed reference could mean.

The profiles differ only in **which bind** a misresolution moves. A Bitemporal
close addresses the observed rectangle's Valid-Time exclusive upper bound, so
naming the wrong milestone changes the address. A Transaction-Time-Only close
addresses the key plus the invariant open Transaction-Time bound — an address every
observation of that key shares — so there the whole of the difference lands on the
optimistic **gate**, which binds the observed milestone's own Transaction-Time
start. A versioned Non-Temporal write is addressed by its key alone, so the whole
of the difference lands on its gate too, which binds the observed version.
No profile is the weaker witness; the two whose difference lands on the gate grade
its derivation.

A write settling against a find's result is **query-result-dependent**: the state
it settles against is read off a row no compile lane executes, so such a case
declares `compileEligibility: run-only` (see *Compile eligibility*).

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

A scenario READ step MAY carry the same **`stream`** context member a `read`
case's `when` does, with the same sole field `batchSize` and the same meaning
(*Streamed reads*, above): the step's `objectQuery` is delivered one root at a
time in the Continuation Order over keyset-paged root statements rather than
resolved eagerly. Its own `statements` are that delivery's pages, in delivery
order, exactly as a streamed `read` case's `then.statements` are — so its
declared `databaseCalls` is the length of that list plus its `flush` (*Which step
a statement belongs to*), and the per-step count rule needs no clause of its own. The three properties graded independently of the SQL
text are the same three, derived the same way: the size each page asks for, the
Continuation Order coordinates each page after the first seeks from, and the
page that came back short of what it asked for and so ended the delivery. Its `expectRows` are the
roots the delivery published, across every page, in delivery order.

That order is **compared positionally**, as a paged step's is and no whole-result
row oracle is: `then.rows` and every find step's `expectRows` state a result set, whose order the case does
not fix (*The layered assertion model*, layer 2), while a delivery's order IS the
Continuation Order the stream exists to hold to. Its page partition alone cannot
grade it — the seek coordinates pin only the root each page ended on, leaving a
delivery free to publish a page's own roots in any order — so the step's rows are
where a reordered delivery is refused.

This placement is what makes a streamed root's **evidence** gradeable by the
corpus rather than by one language's own tests. A `uow`-grouped write step naming
such a step with `on` (*Settling against a grouped find*, above) settles against
the observation the DELIVERY recorded, so a portable case states what would
otherwise be a per-implementation claim: claim scope is derived structurally from
evidence data rather than from the value it travelled on, and **which delivery a
root arrived through does not change the write it licenses**. A root delivered on
a page the stream has long since left licenses exactly what a root of the page
still open does, and a delivery re-reading a key it already delivered files a
second observation of it exactly as a second find does.

A streamed step declares **`uow`**, for the reason `on` itself does: what a
delivery retains is transaction-scoped evidence, and a scenario opens a streamed
delivery to settle against it. It states its roots and nothing under them: its
query declares no **`includes`** and the step no **`expectGraph`**. The step's
own content oracle is `expectRows`, which carries roots; the format's step-level
oracle for what a read materialized BELOW its roots is `expectGraph` in its read
placement (*Relationship contents at a step*, below), which grades one read's
whole graph as a single value — the eager result a delivery exists not to
assemble. What a streamed delivery materializes below its roots is graded where a
streamed `read` case states it, in `then.graph` (*Streamed reads*, above), so
admitting a level HERE would add a shape the corpus does not grade rather than
reaching one it cannot otherwise. Each page of a step's delivery is therefore one
root statement and no more, which is what makes its `statements` a flat
page-per-entry list.

A case carrying a streamed step is **query-result-dependent** and therefore
`run-only` (see *Compile eligibility*), for the reason a streamed `read` case is:
each continuing page binds coordinates read off the previous page's own result.

#### Paged read steps (`page`)

A scenario READ step MAY carry the same **`page`** context member a `read` case's
`when` does, with the same fields and meaning (*Paged reads*, above): the step's
`objectQuery` is delivered as one atomic page, and its one golden statement is that
page's root statement, bound and graded as a paged case's is — inside the unit of
work its `uow` group runs, so it observes the group's flushed writes and, under
Locking, takes the shared lock in the page's own statement (`m-sql` *Offset pages*).
A step states no `hasNext`: that observation is a `read` case's `then.page`. Its
`expectRows` are the page's roots, compared positionally in the Continuation
Order as a streamed step's are. Its required `referenceSql` follows *Paged reads*,
including the uniquely determined window and positional slice comparison. The step
carries the restrictions a streamed step does, for the same
reasons: it declares `uow`, its query declares no `includes`, and it states no
`expectGraph`. It carries `stream` or `page`, never both, and it issues its root
statement, so a page at or past its declared `limit` is a `read` case's form.

#### Predicate-selected write instruction

A scenario write uses the canonical object form below. This object is the
language-neutral requested write consumed by `compile`, `run`, and API no-drift
checks; golden SQL remains the independent expected lowering, never the source
from which an adapter deduces the write.

The canonical write-instruction vocabulary — this predicate-selected shape and
the keyed `writeSequence` shape — is **hosted in
[`write-instruction.schema.json`](../schemas/write-instruction.schema.json)**
(`m-unit-work`, the write-side analogue of `object-query.schema.json`); this document
references that canonical shape rather than redefining it. A predicate-selected
write's target is unversioned and non-temporal (`m-predicate-write`), so it carries no
Valid-Time bound and no Transaction-Time context. The schema and corpus adopt
these final spellings; no translation alias is conforming.

```yaml
- write:
    mutation: amend                     # amend | replace | delete
    target:
      entity: Account
      predicate:
        lessThan: { path: Account.balance, value: 200.00 }
    assignments:
      - { attr: Account.balance, value: 100.00 }
  databaseCalls: 1
  expectAffectedRows: 2
```

The canonical case pointer for this input is **`/scenario/<n>/write`**. Its fields
are deliberately small and structural:

| Field | Required | Rule |
|---|---|---|
| `mutation` | yes | one of `amend`, `replace`, `delete` |
| `target.entity` | yes | exact concrete descriptor entity the write begins from |
| `target.predicate` | yes | one schema-valid `m-predicate` node; a set-based write shapes no result, so the Object Query clauses have no spelling in this position |
| `assignments` | only `amend` | ordered `{attr, value}` data, unique, and empty for the empty amendment, which emits no statement (`m-predicate-write`); `attr` names an assignable qualified top-level attribute or value object. An attribute takes a neutral scalar/null literal; a value object takes its complete object/array document or null according to its declared multiplicity/nullability. |
| `row` | only `replace` | the selected objects' complete writable state, keyed by member name like a keyed row and possibly `{}`; it is completed as every replacement is (`m-unit-work`), and a primary-key member it states is accepted and never written (`m-predicate-write`) |

The step carrying this instruction states **`expectAffectedRows`**, the count
its public verb returns at the call (`m-predicate-write`): the rows its one statement
matched — an updated row whose values it left unchanged included — or deleted, and
`0` for an empty mutation, which runs no statement. Every such step states it, and
no other step carries it, a predicate submission inside a buffer included. An
adapter reports the count as the step's `stepAffectedRows` observation
(`m-conformance-adapter`), and a statement's own affected rows in the execution
lifecycle are a separate observation. Inside a `uow` group the step's `statements`
are the whole Flush its call ran — the writes its group had pending first, its own
statement last (*Which step a statement belongs to*) — so the count is its last
statement's.

A delete carries **no** assignments and no row, and a replace carries a row and
no assignments. Neither assignment list order nor row member order is SQL
order: the target's Entity Layout order determines the emitted `set` columns
and assignment binds. The model-aware validator validates the predicate
against `predicate.schema.json` and checks its entity scope, and rejects
duplicate or framework-owned/unassignable assignments, and a replacement row
naming an undeclared or unassignable member or omitting a required one. It states no rule refusing a query-wide
clause: `write-instruction.schema.json` reaches the Predicate grammar directly,
where ordering, the cap, Temporal Selections, result narrowing, and Includes have
no spelling, so a result-shaping input never survives ingress to be classified. It rejects a predicate-selected
write whose target is versioned or temporal before its predicate is judged
(`set-based-write-target-unsupported`, `m-predicate-write`), and a predicate-selected
inheritance-family write before SQL, as `m-inheritance` requires.

A non-trivial scenario read without `page` MAY carry `referenceSql`,
with the same string-or-dialect-map shape
as `then.referenceSql`; it is self-contained (rather than reusing golden binds)
and must agree with its golden rows as the third oracle.

##### Buffered keyed write instructions (the ordered flush buffer)

A scenario write step MAY carry an **ordered buffer** in place of a single
instruction: `/scenario/<n>/write` is then a list of **one or more submissions**
a single unit of work accumulates and **flushes together** (`m-unit-work`
buffered, batched, ordered writes), each addressed by its own pointer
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
its caller states (*Aligning a target submission*, below). A state-graded case's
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

The buffer is **general**: it spans a **single** keyed write (a buffer of one), a
**mixed multi-object flush** — an `insert`, `amend`, and `delete` of **different**
objects, foreign-key-ordered at flush — and the **same-object coalescing** case
alike. **Same-object folding at flush is the coalescing rule**, a runtime/planner
property rather than a structural one: when two buffered instructions name the
**same** entity and primary-key identity the flush combines them — insert-then-amend
writes the **final** value in place (`databaseCalls: 1`), insert-then-delete **cancels**
to **no** DML (`databaseCalls: 0`, no `statements`). The two-keyed same-object
insert-then-amend / insert-then-delete pair is that rule's **single-object special
case**, not a separate shape. The JSON Schema pins only the structural shape (one or
more keyed entries); it imposes **no** cross-entry same-object equality, and the
retained static check is per-entry **member-name honesty** (each keyed row key
names a declared attribute / value object of its entity), which is model-aware
and so not expressible in the JSON Schema. Coalescing and
foreign-key-ordering correctness are proven where they always were — the step's
golden SQL executed verbatim, plus `tableState` / `expectRows`.

```yaml
- write:                                    # an ordered keyed buffer (here, the coalescing special case)
    - mutation: insert
      entity: Balance
      row: { id: 9, acctNum: D, value: 100.00 }
      at: "2024-06-01T00:00:00+00:00"       # Transaction-Time Clock context, not an instruction field
    - mutation: amend
      entity: Balance
      row: { id: 9, value: 150.00 }
      at: "2024-06-01T00:00:00+00:00"
  databaseCalls: 1                             # same-object fold ⇒ ONE final-value INSERT (value 150)
```

A case MAY carry a **`when.uow`** block (`{ concurrency: locking |
optimistic }`) declaring the unit-of-work Concurrency Preference its golden SQL runs under
(`m-unit-work` strategy selection). The block is **descriptive**: the harness
executes the authored golden SQL either way — the block records which mode produced
it, so an optimistic conflict case's gated `UPDATE` and a locking-strategy case's
ungated version-advancing `UPDATE` are self-describing. Omitted, the preference is
the Database Root's configured default (`given.databaseOptions.concurrency`, built-in
`optimistic`); the target Entity's version source then decides whether that
preference yields Optimistic or the mandatory Locking fallback. A case whose SQL
depends on that effective choice SHOULD declare the preference that produces it —
explicitly under `when.uow`, or as the root's default where the case is about the
root: `m-concurrency-061` moves `m-concurrency-060`'s locking preference into
`given.databaseOptions` and keeps its shared-lock goldens, proving the group's
transaction inherits the root's preference, while `m-concurrency-062` overrides that
locking root with an explicit `optimistic` request and expects the lock-free pages.

**`when.uow.isolation`** is the block's one prescriptive member. It names a
portable Isolation Level (`m-db-port`) in the core serialized spelling, and every
boundary the case opens is opened at it: each held session of a `when.concurrency`
choreography, and each `uow` group of a scenario. It changes no authored SQL —
setting a level is boundary mechanics like begin and commit, so it appears in no
golden statement and costs no Database Call — and a runner that opens no boundary
at all carries it nowhere. A case names the portable level only; which statements
or session variables an engine needs to forbid that level's anomalies is the
adapter's, and the harness provider's, own work.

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
  its object (`m-unit-work` *Observed-State Coalescing*);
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
recoverable conflict, replayed within the case's resolved bound (`m-auto-retry`):
each replay runs at the group's same `at` and refuses again, so the group reports
the failure once the bound is exhausted.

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

A case MAY carry **`given.databaseOptions`**, the transaction option defaults the
Database Root its units of work run through is configured with at connect (ADR
0065). It spells the same three fields as `when.uow` under the same definitions,
and it is configuration rather than a request: how an outer invocation and a
joining call resolve each option against it, and the built-in record an
unconfigured root carries, are `m-execution`'s (*Option resolution*). A field
the case omits from either
placement is omitted, never authored as `null`, and a runner MUST carry each
placement to its own seam: the root record to the connect that composes the
case's Database, and only the fields `when.uow` authors to the transaction it
opens, so that resolving the omission is the implementation's own work rather
than the runner's. A runner that opens no transaction at all — a standalone read
or a standalone stream — carries the root record nowhere, so a locking root does
not turn a standalone read into a locking one (`m-concurrency-063`). What makes a
`read` case transactional is the presence of its `when.uow` block, never any one
field inside it: a block that requests nothing still puts the read inside a unit
of work, whose preference is then resolved against the root (`m-concurrency-064`
renders the shared-lock suffix under a locking root with an empty block). The harness
resolves the same explicit-over-root-over-built-in values for the sessions it
holds and the strategy it grades, and executes the authored golden SQL as it
always has.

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
| `mutate` | derive an edited copy by assigning the members in `set`, without SQL | prior object (`on` required) | `m-edit` |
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
- **`invalidRoot`** — this source published the value only as diagnostic data
  inside a hydratable invalid root and did not admit it as a keyed source.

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

A case states the provenance and never how to obtain it. How an implementation
retains which source produced a value is its own affair, so an adapter arranges a
value of the stated provenance through its own managed reads — the same reason
the vocabulary names sources rather than markers. `thisSource` is a read through
the source under test, which every implementation has. `anotherSource` is a read
through a **second** framework-managed source; an implementation whose runtime is
one lifecycle **supplies** that second source for the arrangement — the source
being machinery that materializes values from reads and recognizes its own
(`m-unit-work`), not a shipped product. `unmanaged` is the one token no read
arranges, being the absence of one. `invalidRoot` is arranged through a read
whose checked result exposes hydratable diagnostic data; it names the first
provenance answer, NotStored, rather than a fourth source relation.

A value the named read did not produce witnesses nothing, however the
implementation's own classifier answers for it: a marker, a stub, a synthesized
lifecycle state, and a substituted classifier all arrange the **token** rather
than the value. An implementation that can arrange no second source therefore
does not witness `anotherSource` at all, and says so, rather than presenting a
value it built to be classified.

Such a step carries **no golden SQL** and declares `databaseCalls: 0`: a refused
value stops the verb before it buffers anything, and the one acceptance this
shape admits — fixed below — buffers nothing either, so neither owes a statement.
Its observable is the per-step `expectError`, and a step that declares no
`expectError` asserts the value is **accepted**: the verb takes it and raises
nothing.

A scenario carrying one is `lane: api-conformance` **throughout**, and the schema
requires it. The wire harness holds no client value to hand a verb, so it can
neither arrange the step's provenance nor execute the step; and a scenario is
**one ordered execution**, not a set of steps to divide between executors — a
`harness` lane would report the case run while the step it turns on never ran.
So the API Conformance Suite runs the whole case (`m-conformance-adapter`,
`m-api-conformance`), which is what makes grading it in part a reported pass for
steps that never ran.

Every step of such a scenario is a keyed write action step, and the schema
requires that too. The suite that runs the case asserts no golden SQL
(`m-api-conformance`) and a scenario asserts no `then.tableState`, so a
neighbouring read / write / lifecycle step would carry an oracle nobody here can
grade: the harness that owns golden SQL never runs the case, and the suite that
runs it may not assert that SQL. The case's total is therefore the sum of its
steps' zeros — **zero Database Calls end to end** — and that zero counts the
statements the steps' own verbs cost, never the reads that arrange a value of the
stated provenance, which are the adapter's own affair. The suite verifies it the
only way this lane can, as the absence of any durable effect: a statement that ran
would have left one. So an accepted step here is one whose write **materializes
nothing** — an `amend` of a value no author changed, which buffers nothing. An
accepted `insert` is never that: it opens a row, so the verb buffers a write the
committing unit of work flushes, and the step emits DML the declared zero denies.
An `insert` step therefore **MUST** declare an `expectError` — the refusal its
value's provenance earns — and the schema requires it. A keyed write whose
acceptance is observable as an emitted statement is authored where that statement
has an oracle, never in this shape.

```yaml
- action: amend
  value: unmanaged                          # no managed read produced it
  databaseCalls: 0
  expectError: write-value-not-stored       # ... so `amend` addresses no stored row
```

`set` is legal **only** on a `mutate` action, and a `mutate` carrying none is the
**change-free** derivation: an edit that assigns nothing is legal and produces a
copy of the value's own state, so the two forms are the two kinds of edit a case
may compose (`m-edit`). Because a `mutate` derives a copy
rather than rewriting the object it names, its own step is a source a later
**`mutate`** may name in turn — a chain of edits is a chain of copies, and the
step the chain starts from still answers what it held. An `access` stating
relationship contents still names the **read** that materialized them (see
*Relationship contents at a step*, below): a copy carries a view it never
fetched, so what a case observes of a copy's own view is the reference-identity
assertion each language's API Conformance Suite runs, not an `expectGraph`.
A `mutate` MAY declare `expectRows`; when it does, those rows are the Wire value
the step's derived copy publishes, not a re-read. This is the portable result
oracle for whole-occurrence replacement: assigning a `one` document or a
`many` list replaces that binding whole, so an omitted child is absent and no
source element is merged into the result.

**What a `set` may state.** Every key must name an **assignable member** of the
Entity the edited node is — an **applicable** Attribute or Value Object
occurrence, one the Entity declares or inherits from an ancestor
(`m-inheritance`), that is not a primary key, a read-only member, or a
framework-owned one — and every value must be one that member admits, judged
exactly as a write row's value is (*What decides a bare write row*), a Value
Object occurrence binding one whole document. A `set` that states otherwise is a
**case-authoring failure**, refused before any executor runs the case, exactly as
a bare write row naming an undeclared member is. It is deliberately **not** an
`expectError`: that vocabulary is closed and carries no edit-validation member,
so an edit refusal is not a declarable observation and a case states edits the
model admits and nothing else.
A language whose edit verb validates will reach the same verdict at run
time, and MAY refuse there, but no case may depend on it — an executor that
models `mutate` as its authored golden DML alone reaches no verdict at all, and
two executors must agree on every case the corpus admits. The node an edit is
about is the one its `on` chain reaches: a `mutate` result stands where the step
it names stands, while an `access` stands at
the **terminal** position of the `path` it navigated — so a `set` on an edit
reached through an access on `items` states a member of an ITEM, and none of the
object that access started from. Where that position is **polymorphic** — an
abstract-targeted read, or a relationship whose target is abstract — the case does
not say which concrete instance the node is, so the whole `set` must be one
**every** concrete that position can answer admits; a read's position is its
**result** position, `target` as narrowed by `narrowTo` (`m-object-query`). Only
that keeps the run-time verdict above the same verdict: a set every candidate
admits is admitted by whichever candidate the executor was handed, while one that
merely SOME candidate admits describes a node the step may never reach. A member
some concrete of the family does not have is therefore assignable only under a
read **narrowed** to a position every concrete of which DOES have it — one
concrete for a concrete's own member (`Cat`'s `indoor`), an abstract subtype for a
member all of its concretes inherit (`Pet`'s `licenseId`, which `Pet` declares and
both `Cat` and `Dog` inherit) — and a set drawing one key from one branch and
another from a sibling names no node at all, exactly as a concrete-subtype write
payload may carry no sibling field (`m-inheritance`).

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
  (`m-snapshot-read` *Closed world*), whose coverage partition's reasoned skip
  applies here as to any other case. This is a preservation check over one retained
  graph, not an identity guarantee across independent reads.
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

A step's only content oracle is otherwise `expectRows`, which carries flat root
rows and says nothing about what a relationship holds. **`expectGraph`** is the
step-level analogue of `then.graph` exactly as `expectRows` is the step-level
analogue of `then.rows`: it carries `then.graph`'s own shape — an
entity-name-keyed map whose value is a list of nodes, every key a declared member
name, every leaf a canonical Wire Value, a to-many member a list and a to-one
member a single node or null. Collection kinds compare exactly as `then.graph`'s
do (entity collections as multisets, a `multiplicity: many` Value Object
positionally), and an unattached slot is authored **absent** rather than empty,
because a key one side carries and the other does not is simply unequal.

It has exactly **two placements**, and they state different things about
different graphs. Both require Include Paths, because relationship contents are
what the observable carries; no other step admits it, a write step and every
other action verb materializing no graph and navigating no relationship.

**On an `action: access` step** the contents are the ones an
**already-materialized** view still holds, so what the step proves is that the
**view survived** whatever the steps in between did. The access names the read
that materialized the view (`on`), and that read MUST carry
`objectQuery.includes` covering the accessed path — an access over a relationship
no read included has no materialized contents to state, and asserting some would
be asserting a fresh read. It also names the navigated relationship itself
(`path`), which is the path whose **target** entity keys the contents and whose
coverage the source read's includes are judged against. The access requires a `path` naming the relationship it navigates.

**On a read step carrying `objectQuery.includes`** the contents are the ones
**that read materialized**: the whole graph it produced, keyed by its own
`objectQuery.target` under the local name `then.graph` uses, each root carrying
the relationship members its own Include Paths populated. What such a step proves
is what its own connection **observed** — for an ungrouped read, that the
**database** is right; for a read inside a `uow` group, what that transaction
sees mid-flight, which is read-your-own-writes stated over a relationship rather
than over a scalar (`m-unit-work`). It proves nothing about survival, because it
re-queries: a step that re-read every row can satisfy it while holding no view at
all. The two placements are therefore not interchangeable, and a case asking
whether a materialized view outlived a write reaches for the access placement
while one asking what a write left behind reaches for the read placement.

A read step declaring no `includes` admits no `expectGraph`: it materializes root
rows and no relationship, which is exactly what `expectRows` already states.

An access `path` of several navigations is walked one navigation at a time over the materialized view, and a branch
that reached **no row** contributes what the fetch left behind: such a branch
hands its deeper levels an **empty parent set** (`m-read-planning`), so nothing
below it was ever materialized to state. A path with **any to-many navigation** reaches
a set of terminals, and the contents are its **non-null** ones — a null or empty
branch drops out at the navigation it appears on, the **terminal** navigation included, because
a fanned-out position carries the rows the fetch attached and a null is not one
of them. A path whose navigations are **all to-one** reaches one terminal per object the
source read produced, and that terminal is the node or the `null` the last navigation
holds — the "single node or null" the shape gives a to-one member. An access over
`statuses.orderItem` therefore states the order items its statuses reach and no
null among them, while one over `orderItem` states `null` for a status that
reaches none. This is the walk every executor performs and every conforming
adapter reports (`m-conformance-adapter`), so one authored `expectGraph` grades
the same contents in every lane.

An access's `on` is a **single index** naming the read whose materialized
view it observes. A case observing several views states each on its own access.

A step declares `expectRows` or `expectGraph`, never both — one content oracle
per step, in each placement for its own reason. On an access step they would
describe two different entities: `expectRows` states the rows of the step's own
source result while `expectGraph` states the contents of the relationship it
navigated **to**. On a read step they describe the same roots in two
vocabularies — `expectRows` in the projection's physical column spelling,
`expectGraph` in declared member names — and the graph's roots already carry
every value the rows do, so stating both restates one observation twice and lets
the two drift. An author wanting the navigated entity's rows states them as
`expectGraph` nodes.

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

A **boundary** case proves the unit-of-work **bounded automatic retry** contract
(`m-auto-retry`): a loop-mechanics branch
whose observable — a retriable failure auto-retried away, a conflict a zero
bound leaves unreplayed, a disabled loop (a `maxRetries` of `0`), an exhausted bound, a callback
value withheld on abort, a boundary option refused — a **single-connection**
harness cannot provoke, because it needs an **injected failure**, a re-executed
closure, or a connection configured before the adapter took it. It carries a
portable `when.boundary` (the ordered unit-of-work actions), an OPTIONAL
`given.fault` (a portable fault kind — `serialization-failure` / `deadlock` /
`lock-wait-timeout` / `optimistic-lock-conflict` / `isolation-setup-failure` /
`access-mode-setup-failure` / `connection-acquisition-failure` /
`connection-cleanup-failure`, the first four aligned with the `m-db-error` `errorClass` vocabulary), an OPTIONAL
`given.sessionDefault`, a `then.outcome` (the portable outcome — `committed`, a
surfaced error kind, or a refused boundary option), and the transaction options
its outer invocation explicitly requests under `when.uow` (`retry` /
`concurrency` / `isolation`, beside the
`accessMode` its entrypoint selects), every omitted option
resolving to the Database Root's configured default — `given.databaseOptions`,
else the built-in (*Root configuration*, above). It carries **no** golden SQL — the concrete DML and
error types stay per-language. Every boundary case is on the `api-conformance`
lane. The root-driven witnesses state each configured default through what the
loop then does: a `maxRetries` of `0` on the root disables the loop for an invocation
that names no policy (`m-auto-retry-007`) and an explicit policy overrides it
(`-008`); a root level is the level the outer invocation reports and every attempt
opens at (`-009`), and an explicit level overrides it (`-010`); a zero root bound
leaves a conflict unreplayed (`m-concurrency-024`), and an explicit bound replays it
(`-025`). A tuned root policy governs an invocation naming none and is reported
whole (`m-auto-retry-011`), an explicit policy replaces it whole (`-012`), and a
partial one takes built-in rather than inherited values (`-013`).

#### Retry policies

Every placement of `retry` is one Retry Policy (`m-auto-retry`), spelled in
seconds as `{maxRetries, backoff: {baseDelay, maxDelay}}`. On a configuring or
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
policy is compared whole once its built-in values are filled, so a policy spelled
out in full may equal one that omitted them (`m-auto-retry-015`), and the same
bound under another backoff is a different policy (`-016`). The
root's default never enters that comparison on its own: a join naming the root's
value under an outer call that overrode it is a conflict. No other action may
carry one, because every other action runs inside a boundary that is already
open. `m-unit-work-035` states the rule for an explicitly requested level;
`m-unit-work-037` states it for all three fields inherited from a configured root
at once, and `-038`, `-040`, and `-041` state it one field at a time under an outer
call that overrode the root, each with an accepted outer-equal join and a refused
root-equal one. An accepted join opens no Transaction Attempt of its own, and a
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

Four elements of the grammar exist for the isolation obligations an adapter owes
above the wire (`m-db-port` *Mapping obligations*), and all four are portable:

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
It is optional on every shape that reaches the database and disallowed on a
`rejected` case. It contains ordered `roots`; each root replaces its runtime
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
binding error's code only when it is one the core spec authors. A Database Call names its statement by
zero-based index into the case's flattened authored golden statement order (for
a scenario, as *Which step a statement belongs to* reads it).
Four calls name none: every call on the `api-conformance` lane, where a case
authors no golden SQL at all, a **resolving read** a write owes
(*Resolving reads a write owes*), a Locking target's **acquisition**, the read
inside the `row-acquisition` Read that runs it (`m-unit-work` *Target writes*),
and a **coverage read** a flush makes, a read inside the Flush that issues it
(`m-sql` *Requested ranges*); each reaches the database and is counted, but the
case authors no golden for it. The indices the remaining calls name ARE that order
— in delivery order, once each — so a record naming a statement twice, or
leaving one unnamed, contradicts its own goldens. Each index is named by a call
of the KIND its own statement is — a query by a read, DML by a write — so a
resolving read carrying a golden DML index leaves the write that ran it absent
from a record whose coverage is otherwise complete. `then.statements` remains
the sole SQL and bind oracle, and `then.databaseCalls` the sole count oracle.

An `outer` `transactionInvocationStarted` states the retry policy it runs
under — and, for a read/write invocation, its resolved Concurrency Preference,
which a read-only one does not have — together with the `accessMode` and the
`isolation` it **requested**, spelled as `when.uow` spells them. A
Database-driven invocation always states both, because its entrypoint fixes the
mode and it always resolves a level — the case's explicit level, else the
Database Root's default, `read-committed` on an unconfigured root. The two stay
optional in the schema because the lifecycle vocabulary also serves a
lower-level caller that can ask the port for neither; both are forbidden on a
`joined` invocation for the reason the policy is: a joined boundary renegotiates
none of them. They are stated once, above every Transaction Attempt, because
every attempt of one invocation opens in the same requested mode and level.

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

A **rejected** case proves a **negative**: that a model-aware validator refuses an
invalid input **before any SQL is emitted** (resolved question 7). It carries the
invalid input under `when` — **exactly one** of an `objectQuery` (a schema-valid
`m-object-query` document, its predicate included), a `write` (a neutral write
row, ①), a `model` (an inline invalid model descriptor, below), **or** a
`binding` (a dialect-keyed Database Binding, below) — and a
`then.rejectedRule` naming the violated normative rule. A rejected read names its
own queried position inside that document, so no lane falls back to a default
root. A rejected case pins a **single** invalid input: carrying **more than one**
of `objectQuery` / `write` / `model` / `binding`, or **none**, is
invalid — enforced by the schema `oneOf` (paired with the `propertyNames` enum
that forbids other keys) and mirrored by a harness guard, so the "exactly one
invalid input" rule holds even for a caller that reaches the runner without schema
validation. It carries **no** golden SQL (`then.statements` is disallowed): the
assertion is that the input never *reaches* SQL. The harness (and every language
implementation) resolves the input against the queried entity's **declared**
value-object structure and asserts the refusal happens pre-SQL with **exactly** the
named rule; a run that accepts the input, or rejects it with a different rule,
**fails**. Rejection is **dialect-agnostic** — no dialect,
provisioning, or execution — so a rejected case is checked once, with no database.
The adapter-side answer for a rejected-case `run` is the `m-conformance-adapter`
`rejectedRule` observation; see `m-conformance-adapter`.
This is the portable analogue of Reladomo refusing a structurally-invalid
embedded-value use (an embedded value is not a relationship target and cannot be
reverse-navigated); Parallax pins the same "these operations are structurally
invalid" semantics as a language-neutral pre-SQL rejection.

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
- `narrow-outside-position` — a result, predicate, or path-guard Subtype
  Selection's resolved effective concrete-subtype set is not a **subset** of the
  **active** polymorphic position supplied by context: the query's own `target`
  for its `narrowTo` and for an Include Path's `appliesTo`, and for a `narrow`
  node the target as narrowed by `narrowTo` or the enclosing `narrow`'s resolved
  set, so a nested `narrow` cannot broaden back out
  (`m-object-query` × `m-predicate` × `m-inheritance`).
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
  sharing the family root (`m-navigate` / `m-read-planning` × `m-inheritance`,
  resolved Q10).

**Write** rules (`m-value-object` write validation — a value object is written
atomically as one whole document):

- `write-required-attribute-missing` — a required (`nullable: false`) attribute is
  absent (or null) at any depth.
- `write-required-value-object-missing` — a required `one` value object is absent
  (or null) at any depth, or a `many` occurrence is present as an explicit null. An
  **absent** `many` is not a violation: `Missing` and the empty array are one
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

- `subtype-write-set-based-unsupported` — a **keyless** / predicate-driven write to
  an inheritance family (a payload carrying no primary-key attribute): a per-object
  concrete-subtype write is keyed (the tag guard rides with the identity predicates,
  `m-sql`), so a keyless write is an unsupported **set-based** inheritance write.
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

**Model** rules (accepted-model formation — foundational, Inheritance, Storage Layout, and Relationship invariants that per-entity schema validation cannot express,
carried inline under `when.model`):
`relationship-join-type-mismatch`: a defining join's resolved endpoints have
unequal declared neutral types, `relationship-join-source-invalid`,
`relationship-cardinality-join-mismatch`,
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
`m-storage-layout` for each invariant).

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
| `not` at an Entity | `inheritance-tph-descendant-table-forbidden`, `inheritance-tpcs-abstract-table-forbidden` |
| `not` at an Entity's `inheritance` | `inheritance-strategy-redeclared`, `inheritance-tag-on-concrete-subtype-strategy` |

Strict ingestion is unchanged: an application's descriptor with such a shape is
refused as `descriptor-schema-invalid` and never forms, and the case is not
round-tripped. A language's rejected-model lane diagnoses the case instead. It
forms the declarations as written, carrying a strategy a subtype states or a tag
column a table-per-concrete-subtype root states into formation, and passes only
when formation reports exactly one issue, located at the violating Entity, under
the case's rule, which is one its shape admits. Any other violation, a second
violation, or any other formation answer leaves the schema's refusal standing,
and the diagnosis never publishes a model. One schema violation can cover more
than one fact, so an Entity that also states an `inheritance` key its role never
takes — a root's `parent` or `tagValue`, an abstract subtype's `tag` or
`tagValue`, a concrete subtype's `tag` — has such another violation.

#### What decides a bare write row

The four forms above close the **dispatch** question by construction: the schema
admits exactly those objects, their discriminators are mutually reserved, and the
array is refused outright, so every reader picks the same form for every admitted
input. Nothing in the schema closes the question that follows it — *which rule an
admitted bare row violates* — because the schema is model-blind: a row's members are
attribute and value-object names it cannot know, and its values are the unrestricted
`writeRowValue`. Two independent graders can agree there only if this specification
decides every position a row can occupy, so it is enumerated rather than left to
each implementation's reading of the three rules.

A bare row is resolved **member by member against the target's declared structure**,
in **declaration order** — every declared Attribute, then every declared Value
Object, each document depth-first. Declaration order is normative: it makes the rule
a row of two defects violates a property of the *model* rather than of the row's
authoring order, so two implementations classify one row identically. The row is
graded as a **full document** — it carries no mutation to make it sparse.

Every key it names must name a declared member. A key that names none resolves to no
position, so no rule of the closed vocabulary is *about* it, and grading the row
regardless would report whichever rule some other member happens to violate — the
case would pass while testing something it never claimed. Such a row is therefore a
**case-authoring failure**, refused before the walk and never classified as a
`rejectedRule`, exactly as a keyed instruction's row is. The one key that is
not a member is `observedVersion`, which the shared row vocabulary admits as
flush-time context. The refusal is asked **after** the Subtype-write rules below,
which own the family-specific names a row may not carry and classify them, and
after an authored framework-owned name (the table's last row), which is a
declared member the row may not name.

A keyed instruction first admits its target, operation, and window under
[`m-unit-work`](m-unit-work.md). Only then is its row judged: subtype shape,
assignment names and member honesty, then values. An admitted keyed `amend` of a concrete subtype carrying a sibling
branch's attribute is therefore `subtype-write-sibling-attribute`, as a bare row
carrying that name is. A bare row has no operation or window to admit and keeps
the full-document grading above.

That ordering only works because the two checks divide the names between them
rather than both claiming every name. The Subtype-write rules are about names the
**family declares**: the tag column and the `tag` / `tagValue` / `_type`
handles are `subtype-write-metadata-field`, and a member declared on a sibling or
unrelated branch is `subtype-write-sibling-attribute`. A name the family declares
**nowhere** sits on no branch at all, so it is no part of the sibling comparison —
including it would make every candidate ancestry chain fail and report a sibling
attribute for a name that is simply not real. Restricted that way, a payload
carrying a globally undeclared key falls through to the member-honesty refusal
above, which is the judgement that key actually needs.

Each position is one of six declared kinds, and the value authored at it falls in
one of the classes below. The cells are the complete enumeration:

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

The kinds compose: a nested Attribute or Value Object inside a present document
answers to its own row of the table, so the three rules hold "at any depth" by
recursion rather than by a separate depth rule. Where the target participates in an
inheritance family, the **Subtype-write** rules above run **first**
and over the family-effective member set, so an inherited required member is
required of a subtype write. Ahead of all of it — the Subtype-write rules, the
member-honesty refusal, and the walk — a target whose family is `ReadOnly` is
refused `read-only-write-target`, whatever the row carries.

### Evolution cases (`m-model-evolution`)

An **evolution** case is the corpus's one **pure** shape over two models. It
names both accepted endpoints under `when.evolve` — `earlier`, a model descriptor
path or the explicit fresh-provisioning sentinel `null`, and `later`, a model
descriptor path — and so carries no top-level `model`. The later endpoint IS the
case's model: every per-case check written against one model keeps holding, and
an evolution case's Entity spellings resolve against it.

```yaml
tags: [m-model-evolution, slice-snapshot-1]
shape: evolution
when:
  evolve:
    earlier: null                       # or models/<scenario>-v1.yaml
    later: models/<scenario>-v2.yaml
then:
  evolution:
    kind: unilateral
    operations:
      - { kind: EntityAdded, entity: parallax.compatibility.Widget }
    behavioralImpacts: []
    overlapVisibleOperations: []
    coordinationRequirements: []
```

`then.evolution` asserts the **complete** value together — kind, ordered
operations, ordered Behavioral Impacts, ordered Overlap-Visible Operations, and
Coordination Requirements — with every member authored even when empty. Splitting
one transition across classification-only or operation-only cases is **not
conforming**, because the returned Evolution is one internally consistent value.
The closed vocabularies each member draws from are `m-model-evolution`'s and equal
the case schema's enums.

An operation names its position by the identity kind its own `kind` fixes —
`entity`, `attribute`, `relationship`, `valueObject`, `valueObjectAttribute`,
`index`, or an `entity` plus `dimension` pair for an As-Of Axis — in the
`identity.schema.json` grammars, canonically spelled. A Behavioral Impact instead
names a single-key `scope` object, because one dotted spelling is a legal
Attribute, Relationship, and Value Object reference alike and the impact's own
kind does not decide which.

A **unilateral** expectation MUST carry `then.schema`, keyed by Dialect Identity.
A Unilateral Evolution is exactly what schema generation accepts, so a case
describing one and authoring no Schema Delta would leave the generator ungraded;
that is a static failure rather than a quieter run later. Each cell is the closed
choice of `delta` — that dialect's complete ordered `statements` as plain
strings, plus its `createdIndices` provenance — or `unsupported`, the complete
ordered physical operations that dialect cannot render. Statement count and
support may differ between dialects, which is why evolution DDL does **not** use
the dialect-keyed statement entry every DML golden uses. The keys under
`then.schema` MUST equal the complete supported Dialect catalog: an omitted
dialect is never an implicit skip, so adding a Dialect makes every unilateral
evolution case incomplete until its cell is authored. A **coordinated**
expectation MUST omit `then.schema` entirely.

A **coordinated** expectation MUST carry `then.migration` instead, keyed the same
way and complete over the same catalog, because a Coordinated Evolution is
exactly what coordinated migration accepts (`m-schema-delta` *Coordinated
migration*). Each cell is the closed choice of `steps` — the dialect's complete
ordered Coordinated Migration, each step either one generated `statement` or one
`manual` action (`DrainEarlierRoots`, `TransformStoredData`, `Relocate`,
`UpdateAuthoringSurface`), each naming its `causedBy` operations as an impact
does — or `unsupported`, the complete ordered operations that dialect cannot
render. Manual steps are dialect-independent and repeat in every cell; a cell
differs only in its statements.

An evolution whose Schema Delta is empty authors that: both cells carry a `delta`
with no statement and no created Index. Equal endpoints, and every unilateral
change the physical schema is indifferent to, say so explicitly rather than by an
absent member.

An implementation that ships no dialect strategy for a catalog entry still
answers for that cell: it reports an explicit **exclusion** naming its reason
(`m-conformance-adapter`'s `schema` observation), never an omitted key and never
a silent pass. The cell stays authored, so the day that dialect's strategy lands
it is graded with no corpus change.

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

Every case declares a **lane** (`lane`, default `harness`) naming which executor
satisfies it:

- **`harness`** — the harness executes the case as today: it runs the golden
  SQL / data observables against a provisioned database.
- **`api-conformance`** — the harness **schema-validates** the case (layer 1) but
  does **not** execute it: its observable requires a native runtime value, a
  runtime loop, or a read-lock-matrix branch (an edited value and its carried
  state, an injected transient, retry counting, error surfacing, or the emitted
  read-lock proof) that the serialized or single-connection harness cannot
  provoke. **Each
  language's API Conformance Suite MUST satisfy every `api-conformance`-lane
  case**, with coverage enforced by the suite's own partition assertion. This
  keeps every clarified branch specified in
  core and executably covered, even the ones the harness itself cannot run. Every
  `boundary`-shape and `edit`-shape case is `api-conformance`; the read-lock
  matrix reads (locking object find, locking deep fetch, optimistic object find)
  are `read`-shape `api-conformance` cases.

Two shapes reach no database on the `harness` lane at all — a `rejected` case,
refused pre-SQL, and an `evolution` case, which describes two accepted models —
so each is executed once by its own dialect-independent runner rather than once
per available dialect. That is a property of the shape, not a second lane: both
stay `harness`-lane cases the harness itself satisfies.

## Compile eligibility

Beyond the `lane` routing above, a case declares whether an adapter's **`compile`**
command can derive its emissions statically. By default a case is
**compile-eligible**: `compile` emits its SQL without executing anything. A case is
declared **run-only** — via a top-level **`compileEligibility`** block
(`{ mode: run-only, reason, note? }`) — when its emissions cannot be derived without
executing SQL, so only `run` grades it. Two criteria make a case run-only:

- **`single-connection`** — the case intends to exercise database **concurrency or
  locking** behavior: a `conflict` / `concurrencySuccess` / `boundary` shape, a
  `when.concurrency` choreography, or a `given.apply` / `given.fault`. Such a case is
  run-only **regardless** of whether its emissions happen to be statically derivable,
  because its point is a runtime interaction a single `compile` cannot represent.
- **`query-result-dependent`** — the emissions depend on a **query result**:
  deep-fetch fan-out binds, keys a native reservation answers (*Reservation
  statements*, below),
  framework-owned observed-version / `in_z` binds, a close whose address is read
  off the milestone a find of its own unit of work observed (*Settling against a
  grouped find*, above), or a streamed read's **keyset seek** — a page after the
  first binds the Continuation Order coordinates of the root the previous page
  delivered last, so **every** case carrying a `stream` member — a streamed
  `read` case or a scenario carrying a streamed read step — is run-only, including
  one declaring no includes at all. A `page` member is not such a criterion: a page
  binds its window, never a value its own result decides. Stored state is a query result whoever left it:
  a write that settles against a stored milestone, binds a range to stored rows, or
  acquires a stored row under Locking is run-only, whether `given` fixtures or an
  earlier entry stored it. `then` expectations are never fed back.

Eligibility is an **authored, reviewed** declaration — intent is a human judgment.
The harness **mechanically backstops** the detectable `single-connection` cases: a
case carrying a `given.apply` / `given.fault`, a `when.concurrency`, or a `conflict`
/ `concurrencySuccess` / `boundary` shape **MUST** carry the run-only declaration with
reason `single-connection`, and leaving it eligible (or mis-reasoning it) is a loud
failure. The `query-result-dependent` criterion is **not** detectable from the case
document; grading `compile` against the golden exposes a mis-declaration, short of a
golden equal to what no rows would yield (`m-conformance-adapter`).

The adapter's answer for a claimed-but-run-only case under `compile` is a defined
`status: run-only` with a `compile-run-only` diagnostic, **not** `unsupported`
(which is invalid for a claimed case command); see `m-conformance-adapter`.

## Provisioning ↔ runner seam (DQ15)

The harness keeps provisioning separate from its assertions, so a database can be
added without touching the assertion layer. A provider yields a clean, isolated
database for one dialect; [`database-provider-test-contract.md`](database-provider-test-contract.md)
states what one proves.

This seam is also the **database-provider seam** that grows the matrix: adding a
dialect is a new provider behind the same protocol, and the
**compatibility-matrix report** (implementations × databases) is produced by
running the suite across every available provider.

## Test-double integration

Per DQ8, most tests **SHOULD** live at this compatibility-suite level — the suite
is the primary behavioral surface across all languages — rather than buried in
per-language unit tests.

## Language implementation conformance adapter

The reference harness proves the corpus itself is coherent. A concrete language
implementation proves conformance through the adjacent adapter contract in
[`m-conformance-adapter.md`](m-conformance-adapter.md).

That adapter is the external seam between a corpus runner and a language
implementation. It exposes a small command surface (`describe`, `compile`,
and `run`) and emits JSON documents validated by
[`../schemas/conformance-adapter.schema.json`](../schemas/conformance-adapter.schema.json).
It MUST accept compatibility corpus files as input and MUST report SQL
emissions or runtime observations without exposing implementation internals.
