# m-dialect — Database Dialect & Portability

Every dialect-specific SQL decision **MUST** be localized in a driver-free dialect
layer, separate from the code above it, and every concrete database answers each
decision in this catalog. The catalog is normative as a set of decisions and their
answers; how a binding factors them into operations, or delegates spelling to an
external SQL library inside `m-sql`, is the binding's own.
`m-dialect` depends only on `m-core`.

## Selection belongs to the adapter that holds the connection

Every statement takes its `Dialect` from the executing adapter (`m-db-port`).
No global registry intervenes. Multiple adapters may declare the same
dialect. Never choose a port, connection or adapter from a dialect.
Reject an unclaimed requested dialect name before consulting a port.
The name cannot determine SQL spelling. Pure compilation and lowering
without a port take the dialect explicitly.

This layer owns SQL spelling, type mapping and portable cell parsing.
It performs no I/O. Adapters deploy independently. `m-db-error` owns
error classification.

## The decision catalog

| Decision point | Postgres | MariaDB |
|---|---|---|
| `dialect` identifier | `postgres` | `mariadb` |
| type mapping (neutral type → column type) | per the `m-core` Postgres column | see MariaDB type mapping below |
| **bytes projection** (`m-sql`) | `encode(col, ?) col_hex`, binding `hex` — lowercase | `hex(col) col_hex`, no bind — uppercase |
| `SELECT` shape (column list, alias scheme) | `select t0.col, … from tbl t0 where …` | identical |
| identifier quoting | unquoted lowercase; `"…"` quote on demand | unquoted lowercase; **backtick** quote on demand (divergent quote char) |
| row-limit clause | `limit ?` | `limit ?` |
| **optimizer-fence form** (`m-sql`) | append `offset 0` to each tag-filtered branch; no bind | append `limit ?` to each tag-filtered branch; bind unsigned maximum `18446744073709551615` immediately after the tag bind |
| **read-lock application** (`m-sql` *Read-lock suffix*) | an object find that must take the shared row lock: `for share of t0` | an object find that must take the shared row lock: **`lock in share mode`** (no `for share`; MDEV-17514) |
| **infinity representation** | native `'infinity'::timestamptz` | **max-sentinel** `datetime` (no native infinity) |
| error-code classification | SQLSTATE (`m-db-error`) | errno (`m-db-error`) |

### MariaDB type mapping (the `m-core` table, MariaDB column)

The dialect maps each `m-core` neutral type to a concrete MariaDB column type. The
mappings that **differ** from Postgres:

| Neutral type | Postgres | MariaDB | Why it differs |
|---|---|---|---|
| `boolean` | `boolean` | `tinyint(1)` | MariaDB has no native boolean (`true`/`false` alias `1`/`0`) |
| `timestamp` | `timestamptz` at core microsecond precision | `datetime(6)` | MariaDB `TIMESTAMP` is range-limited (2038) and auto-updates; `DATETIME(6)` is the UTC instant store, preserves the core microsecond precision, and has **no native infinity** |
| `float64` | `double precision` | `double` | spelling |
| `bytes` | `bytea` | `longblob` | |
| `uuid` | `uuid` | `char(36)` | no native UUID type |
| `json` | `jsonb` | `json` | structured-document storage; MariaDB `JSON` is a `longtext` alias |

`int32`/`int64`/`date`/`time`/`numeric(p,s)`/`string` map the same in spirit
(`int`/`bigint`/`date`/`time`/`decimal(p,s)`/`varchar(n)|text`).

### Nested extraction form (`m-value-object`)

| Aspect | Postgres | MariaDB |
|---|---|---|
| text extraction | `col -> 'geo' ->> 'country'` | `json_value(col, ?)` |
| document extraction | `col -> 'geo' -> 'point'` | — |
| path | one string literal per segment, in path order | one `?` for the whole JSON-path string (`'$.geo.country'`) |

Postgres reaches every segment but the last with `->`. Text extraction reads the
last with `->>`, and a document extraction, for a presence probe, an array guard or
a containment test, with `->`. Its path segments are structural literals, never
binds: a generic plan uses an expression index only when the statement holds the
indexed expression, and both directions spell it once, so `->>` is also the only
text extraction. A segment is a declared member name, whose letters, digits and
underscores need no escaping.

MariaDB binds its path before the comparison operands. Both dialects yield SQL
`NULL` for absent scalar fields (`m-predicate`). JSON booleans extract as
`true` / `false` on Postgres and `1` / `0` on MariaDB.

### Typed cast form (`m-value-object` / `m-storage-layout`)

The declared Neutral Type determines how to compare an extracted field
under either layout. Cast numeric and boolean extractions as follows.

| Neutral type | Postgres | MariaDB |
|---|---|---|
| `int32` / `int64` | `cast(<extraction> as bigint)` | `cast(<extraction> as signed)` |
| `float32` | `cast(<extraction> as real)` | `cast(<extraction> as float)` |
| `float64` | `cast(<extraction> as double precision)` | `cast(<extraction> as double)` |
| `numeric(p,s)` | `cast(<extraction> as decimal(p, s))` | `cast(<extraction> as decimal(p, s))` |
| `boolean` | `cast(<extraction> as boolean)` | `cast(<extraction> as signed)` |

A cast comparison binds the declared managed value, including exact
decimal for `numeric(p, s)`. Compare `string`, `bytes`, `date`, `time`,
`timestamp` and `uuid` directly as `m-document-codec` comparison text
on both dialects, preserving `m-wire` spelling. A dialect whose text
comparison cannot preserve equality or order must supply its own cast.

Postgres `<extraction>::type` normalizes to `cast(… as …)`. Absent
values cast to SQL `NULL`.

### Placeholder cast form (`m-sql` inheritance `union all`)

For a cell inapplicable to a `union all` branch, use the placeholder
for its declared type, independently of the DDL spelling.

| Declared column type | Postgres | MariaDB |
|---|---|---|
| `boolean` | `cast(null as boolean)` | `cast(null as signed)` |
| `int32` | `cast(null as int)` | `cast(null as signed)` |
| `int64` | `cast(null as bigint)` | `cast(null as signed)` |
| `float32` | `cast(null as real)` | `cast(null as float)` |
| `float64` | `cast(null as double precision)` | `cast(null as double)` |
| `numeric(p, s)` | `cast(null as decimal(p, s))` | `cast(null as decimal(p, s))` |
| bounded `string` (`maxLength n`) | `cast(null as varchar(n))` | `cast(null as char(n))` |
| unbounded `string` | `cast(null as text)` | `cast(null as char)` |
| `bytes` | `cast(null as bytea)` | `cast(null as binary)` |
| `date` | `cast(null as date)` | `cast(null as date)` |
| `time` | `cast(null as time)` | `cast(null as time)` |
| `timestamp` | `cast(null as timestamptz)` | `cast(null as datetime(6))` |
| `uuid` | `cast(null as uuid)` | `cast(null as char(36))` |
| `json` (a Structured Column) | `cast(null as jsonb)` | `cast(null as char)` |

### Array carrier

One array bind is one **array carrier**, which names the Neutral Type its elements
share and keeps them in order. A null element is SQL NULL under every element type, and a `timestamp` element may be the open upper
bound (`m-core`). Under `json` every other element is one portable codec document,
and a JSON array is one element, never a further array dimension. The literal JSON
`null` document is a distinct element marker the carrier owns; the null element
never spells it. The carrier is the only owner of the element type. `m-sql` builds
carriers and `m-db-port` states what an adapter does with one.

### Array parameter cast form (`m-sql` membership, deferred key set, collapsed key target, multi-row insert, and grouped effect)

Postgres binds a membership list or gathered key set as one array
carrier of the declared type (`string` for comparison texts). Cast to
the subject's **comparison** type without length or precision modifiers
that could truncate or round elements.

| Neutral type | Postgres array cast, column | Postgres array cast, document extraction |
|---|---|---|
| `boolean` | `cast(? as boolean[])` | `cast(? as boolean[])` |
| `int32` | `cast(? as int[])` | `cast(? as bigint[])` |
| `int64` | `cast(? as bigint[])` | `cast(? as bigint[])` |
| `float32` | `cast(? as real[])` | `cast(? as real[])` |
| `float64` | `cast(? as double precision[])` | `cast(? as double precision[])` |
| `numeric(p, s)` | `cast(? as decimal[])` | `cast(? as decimal[])` |
| `string` (bounded or not) | `cast(? as text[])` | `cast(? as text[])` |
| `bytes` | `cast(? as bytea[])` | `cast(? as text[])` |
| `date` | `cast(? as date[])` | `cast(? as text[])` |
| `time` | `cast(? as time[])` | `cast(? as text[])` |
| `timestamp` | `cast(? as timestamptz[])` | `cast(? as text[])` |
| `uuid` | `cast(? as uuid[])` | `cast(? as text[])` |
| `json` | `cast(? as jsonb[])` | — |

Use the Column casts above for each Column of a multi-row insert,
each key Column of a collapsed Key Target and each source column of
a grouped effect, in `m-sql` order. Use `jsonb[]` for whole documents
and encoded document assignments, `text[]` for the discriminator and
native `infinity` for open Valid-Time ends in timestamp arrays.

MariaDB expands lists and key sets to one placeholder per element, uses
multi-row `VALUES` for inserts and runs each keyed effect separately.

### Array traversal form (`m-value-object`)

Treat non-arrays as zero elements for both scalar collections and `many`
value objects. A collection that is its column's whole
value (a top-level scalar collection under Columns) is guarded over the column
itself: Postgres `case when jsonb_typeof(col) = ? then col else cast(? as jsonb)
end`, MariaDB with the root path `'$'`.

For nested arrays use the [canonical guard and quantifier forms](m-sql.md#quantifiers-over-a-many-value-object).
Postgres tests containment where it applies and otherwise unnests the guarded
array with `jsonb_array_elements`. MariaDB tests guarded length or containment,
binding paths and candidates.

**Scope of containment — equality only.** Filtered containment covers `any` and
`none` with an equality or a plain conjunction of equalities expressible in one
`encodeCandidate` document, each path constrained once, so a statement's
shape never depends on its operand values. MariaDB's containment golden covers a `many` value object.
Postgres tests the same scope with `@>` over a `many` value object and a scalar
collection alike, and unnests every other element predicate, including `all`.
Serialize the document only at the adapter boundary.

### Scalar element projection (`m-predicate` scalar quantifiers)

Inside a quantifier over a scalar collection, each element is an unnested JSON
value (`t1.value`). Before it is compared, its JSON **kind** is checked against the
kind its declared Neutral Type encodes as — a typed fact SQL lowering takes from
`m-wire` once per operation and passes here; this seam reads no Wire table of its
own. The projection is a `case` whose matching-kind arm extracts the scalar and
whose other arm is SQL `NULL`:

```text
case when jsonb_typeof(t1.value) = ? then <projection> end
  binds: the kind ('boolean' | 'number' | 'string'), then the projection's own
```

The `<projection>` extracts the element's text with `t1.value #>> ?` (bind `'{}'`,
the empty path, so no member segment is invented) and applies the **typed cast
form** above for the cast table's types (`cast(t1.value #>> ? as bigint)`, `… as
real`, `… as decimal(p, s)`, `… as boolean`), comparing the six text-compared types
as that text directly. The cast stays inside the matching arm: a separate kind
conjunct would not order the cast after the check, and a wrong-kind element would
reach it. A wrong-kind element or a JSON `null` element therefore projects SQL
`NULL` and every comparison over it is unknown (`m-predicate`); a correct-kind
element the cast cannot convert fails the statement through the database
execution error route.

### Single-object presence

Presence of a single value object (`m-predicate` `exists` / `notExists`) is an
object at its path: `coalesce(jsonb_typeof(col -> 'a' -> …) = ?, false)`,
binding `object`, and `not coalesce(…)` for absence. An empty path probes `col`
itself. The `coalesce` folds a SQL-`NULL` column's unknown into absence, so the
test is never unknown.

### Boolean result envelope

A path-targeted `narrow` with an operand (`m-sql`) must return three outcomes from
one scalar subquery — false for an absent or unselected target, and the operand's
true, false, or unknown for a selected one. A scalar subquery returning a
nullable Boolean cannot tell an absent target's empty result from a selected
target's unknown, so Postgres carries the Boolean in a one-element array:
`(coalesce((select array [ <boolean> ] from … ), array [ false ])) [ 1 ]`. An absent
target yields no array and takes the `array [ false ]` default; a selected target's
`array [ null ]` is non-null and survives every enclosing navigation's default, and the
element is extracted only after the outermost navigation.

### The MariaDB lane

MariaDB executes an exact bounded subset of the algebra: scalar operations through
any number of single value-object steps and to-one navigations (the nested
extraction and typed cast forms above, inside the shared joins and scalar
subqueries `m-sql` emits),
to-one relationship presence and matching whose `where` holds only forms this lane
executes, bare path-targeted subtype tests, bare scalar-collection and value-object occupancy
(`any` / `none` with no `where`) under the `<g>` guard, in owner results too, and the value-object
containment forms the containment golden covers. A MariaDB implementation **MUST
reject**, with a capability diagnostic naming the unsupported form, a filtered
scalar quantifier (`any` / `none` with a `where`), every `all`, a path-targeted
`narrow` with an operand, a `where` outside the containment golden's scope, and a
predicate that nests any of them inside an otherwise supported expression — never
lowering an approximation. MariaDB's native cardinality failure (errno `1242`) for
a to-one navigation reaching several candidates follows the execution error route as
Postgres's `21000` does (`m-db-error`).

A readless write's key selection (`m-sql` *Shared to-one joins*) reads the very
Table its `update` or `delete` modifies. MariaDB admits that subquery and
evaluates it completely before modifying a row, so both dialects spell the same
membership; its affected-row count keeps the *Unchanged-row count* rule below.

### Document mutation-expression form (`m-storage-layout`)

Under Relational Document Layout, render all assignments to one
Structured Column in one `SET` expression. Preserve the canonical logical
placement order `m-sql` supplies, one top-level key per assigned member.
Each value arrives completely encoded, including arrays and occurrences. An
assigned nullable member with no value removes its key, because a document never
stores JSON null for a declared member (`m-document-codec` *Presence*).

| Aspect | Postgres | MariaDB |
|---|---|---|
| one assignment | `col \|\| cast(? as jsonb)` | `json_set(col, ?, json_extract(?, '$'))` |
| N assignments | **merge** — the same term: `col \|\| cast(? as jsonb)` | **native N-pair** — one call: `json_set(col, ?, json_extract(?, '$'), ?, json_extract(?, '$'))` |
| a nullable member assigned | **remove, then merge**: `(col - cast(? as text[])) \|\| cast(? as jsonb)` | — |
| a member assigned no value | its key is in the removed array and not in the merged object | **remove** — one call around the root: `json_remove(col, ?)`, with `json_set` around it for the members that have a value |
| member key | a key of the bound object (`displayName`) | one `?` carrying the JSON-path string (`$.displayName`) |
| value bind | one `?` for the entire object of assigned members with a value | one `?` per encoded member value |

Postgres merges shallowly with a bound object that is never SQL NULL.
The cast selects JSON merge even for a text-typed bind. Its removal follows
the statement's shape, not its values: the removed array binds the key of every
assigned nullable member, in placement order, and the term takes that form
whenever any assigned member is nullable, so rows clearing different members
share one statement. Removing a key the document does not hold changes nothing.
MariaDB follows the values instead, because it has no grouped effect: its
`json_remove` names, in placement order, the members assigned no value, and its
`json_set` the members assigned one, so `json_set(json_remove(col, ?), ?,
json_extract(?, '$'))` clears one member and sets another. MariaDB's
`json_extract(?, '$')` accepts scalars and composites without quoting
composites as strings.

A grouped effect (`m-sql` *Grouped effects*) reads each effect's object of
assigned members from a per-row source column that already carries the document
type rather than from a bind, so on Postgres that column is the merge's right
operand — `t.payload || v.c4` — and the term binds nothing of its own except the
removed array, which every row of the statement shares:
`(t.payload - cast(? as text[])) || v.c4`. MariaDB has no grouped effect.

An encoded value may use `m-core`'s recognized recursively immutable object and
array carriers, which Postgres binds inside its one structured document without
thawing them. MariaDB binds each composite value through the structured-document
route and each scalar or null value as the JSON text its value expression parses,
which the provider adapts from the plain value (`m-case-format`). The dialect
neither thaws an immutable composite nor treats an arbitrary mapping as a trusted
document. Concrete adapter serialization remains below this pure seam.

Never reorder or deduplicate assignments, substitute an empty root,
type-test the root or subtree, or read stored state into a replacement.

The root is an object: every Document Table carries the root-object check
(*Schema DDL primitives*, `m-storage-layout` *Document root constraint*). Over
it, the expression removes or replaces each assigned top-level key, adds the
assigned keys it lacks, and leaves every other key as stored, which is exactly
what applying the same prepared patches in memory predicts (`m-document-codec`).

Use a per-dialect bind map (`m-case-format`).

### Document column DDL (`m-storage-layout`)

A Relational Document Layout Structured Column renders as `jsonb not null` on
Postgres and `json not null` on MariaDB. It carries no database default, because
every write this contract admits binds a complete object explicitly, including
the empty object. The non-null spelling is not a dialect choice — it is the
slot's `effectiveNullable` answer (`m-storage-layout`), rendered here. Its Table's
root-object check is spelled with the other checks (*Schema DDL primitives*).

A conventional Value Object Structured Column keeps its existing derivation: the
`json` neutral type through the mapping table above, with the occurrence's own
declared nullability. A top-level scalar collection's own Structured Column under
`Columns` derives the same way: its `Document`-tier slot (`m-storage-layout`)
renders the `json` type, never its element type, with the slot's effective
nullability. A read projects the Structured Column as one cell, and the adapter
boundary applies *Document-read parsing* to it and returns a provider-neutral
`m-core` `DocumentRead`. Materialization passes it to `m-document-codec`'s
classified decoding. The adapter boundary does not pre-classify an object, a
scalar, an array, or an array containing a non-object element.

No generated `CHECK` constrains document contents below the root on either
dialect, and only a Document Table's shared column constrains its root. A
conventional Value Object or scalar collection Structured Column therefore admits
JSON null, arrays, and scalars as well as objects, which `m-document-codec`
classifies; the adapter boundary neither rejects the row nor invents a
provider-specific corruption result.

### Schema DDL primitives (`m-schema-delta`)

Rendering a schema change has an invariant half and a vendor half. Resolution —
turning a Table Layout and its slots into Column names, Column types, effective
nullability, and the physical primary key — needs the Metamodel and is the same
for every vendor. Spelling varies. The seam sits between them, exactly as it does
for DML: the generator composes over the layout and asks the `Dialect` only for
statement fragments, so a `Dialect` never sees a layout type and `m-dialect` keeps
its single edge to `m-core`.

A dialect answers each of these schema changes — installing a provider
prerequisite, creating a Table, adding a Column, restating a Column, creating an
Index, dropping an Index — with its statement, or, for the first, fourth, and
fifth, with a dialect-neutral reason it cannot spell one, carried verbatim.
Creating a Table, adding a Column, and dropping an Index are never unsupported.
Answering with the statement or with why not keeps a capability check from
drifting away from its renderer.

Restating a Column depends on the whole earlier-to-later Column change rather than
one clause, because the dialects factor it differently: Postgres spells a type change
and a relaxed `not null` as separate actions of one `alter table`, while MariaDB
restates the whole Column with `modify`. Nullability only ever relaxes across this
seam — `m-schema-delta` asks for a domain restatement in exactly two shapes, and
neither can tighten one — so a dropped `not null` is the only nullability action a
caller can request.

Creating a Table depends on each of its checks, in the caller's order: each
temporal axis's interval check, then a Document Table's root-object check. Postgres
spells each interval check inline after the key clause as
`constraint <name> check (<start> < <end>)`, so every row the Table stores —
whoever writes it — has a nonempty, non-inverted interval on that axis, and a
violating row fails with the check's own name. MariaDB spells none: its generated
temporal tables carry no native temporal constraint.

Both dialects spell the root-object check over the shared Structured Column, as
`constraint <name> check (jsonb_typeof(<column>) = 'object')` on Postgres and
`constraint <name> check (json_type(<column>) = 'OBJECT')` on MariaDB. Every
writer of a created Document Table — an insert, an update, or an external
statement — that would store a JSON-null, scalar, or array root fails with the
check's own name, which Postgres reports as `23514` (`constraintViolation`). A
SQL NULL root passes the check and is refused by the column's `not null`
instead. The check is independent of the temporal checks, so a MariaDB Document
Table carries it although its temporal tables carry none.

A temporal Table's key carries its compiled name, which Postgres spells as
`constraint <name> primary key (…)`; a key without one is left for the database
to name. Its exclusion is the key Columns compared for equality and one
`(start, end)` pair per axis. Postgres spells it last, as
`constraint <name> exclude using gist (<key> with =, …, tstzrange(<start>,
<end>) with &&, …)`: half-open Timestamp ranges, so intervals that only meet do
not overlap, and a non-deferrable constraint checked as each statement runs. A
violating row fails with the exclusion's own name under the exclusion-violation
kind `23P01`; an inverted interval cannot even form its range and fails `22000`,
which the interval checks preclude on a generated Table. MariaDB spells neither a
key name nor an exclusion, and reports no exclusion-violation kind.

A provider prerequisite is installed only where the database lacks it. Postgres
needs `btree_gist` for an exclusion's scalar equality operands —
every accepted key type, Int32, Int64, String, and Uuid, has its operator class —
and spells `create extension if not exists <name>`; installing it needs the
`CREATE` privilege on the database, which suffices because the extension is
trusted. A dialect with no exclusion names no prerequisite.

Creating an Index depends on each component's Neutral Type and String bound beside
its Column, because that is what index admissibility depends on: Postgres indexes
every Column type this system spells, while InnoDB refuses an index over an
unbounded String without a key length and therefore answers with why not for such
a component. Dropping an Index depends on its physical table: Postgres names the
Index within that table's schema (`drop index <schema>.<index>`), never through
the connection's search path, and MariaDB names the qualified table
(`drop index <index> on <database>.<table>`).

A Physical Index Name need only be a nonempty identifier. A name read back off a
driver diagnostic is as legitimate as a generated one, and the identifier byte
limit is the generating rule's concern — `m-schema-delta`'s — rather than the
value's.

### Unchanged-row count

Whether a write count proves a match is a dialect fact: **`countsUnchangedRows`**
says that the native affected-row count an `UPDATE` reports through `executeWrite`
(`m-db-port`) includes every row its predicate matched, rows whose values it left
unchanged among them. Only then can an `UPDATE` that changes nothing prove that
the row it addresses still stands as observed, which is what an unchanged
milestone's guard relies on (`m-temporal-write` *Unchanged milestones*).

Postgres answers **yes**: its command tag counts every row the `UPDATE` wrote,
including matched rows whose values did not change. A row a `BEFORE UPDATE`
trigger skips — `suppress_redundant_updates_trigger` skips exactly the unchanged
ones — is not written and not counted, so a guard on such a table matches nothing
and fails as the milestone's conflict rather than passing unproven. MariaDB
answers **yes** too, under a connection requirement: its default count reports
only rows whose values changed, so an unchanged match and a missing row would
both count zero, and every connection an adapter opens — a transaction's own, a
held session, and a peer alike — therefore negotiates the `CLIENT_FOUND_ROWS`
capability, under which the server reports every row an `UPDATE` matched. The
requirement is not caller-selectable, and it governs every write's count:
predicate-selected writes' public counts (`m-predicate-write`), affected-row
enforcement (`m-unit-work`), and the unchanged-milestone guard alike. A dialect
answering no keeps every write's ordinary close-and-chain, and no planning or
lowering step substitutes another proof for the count.

### Native sequences

A dialect states the values its native sequences hold, or that it has none, and
the native codes that report a sequence past its bound. Postgres sequences hold
`[-2^63, 2^63 - 1]` and report exhaustion as `2200H`
(`sequence_generator_limit_exceeded`); MariaDB sequences hold
`[-2^63 + 1, 2^63 - 2]` as signed values and report exhaustion as error `4084`.
`m-database-binding` intersects a key type's values with these bounds, and refuses
an allocator a dialect cannot represent before anything executes.

Every sequence statement is the dialect's, taking a rendered sequence reference
(*Physical table references*) and a small definition value, never a binding:

- **Creating** one takes its data type, its increment, its inclusive bounds, and
  its start. Postgres spells
  `create sequence <name> as <type> increment by <n> minvalue <min> maxvalue <max>
  start with <start> no cycle`, which leaves the server-side cache at one value.
- **Reserving** from one is a single row-returning statement answering one row —
  the reservation's first value, then the live definition the sequence holds —
  or no row where the name resolves to no sequence. Postgres binds the rendered
  name and reads back the increment, minimum, maximum, whether the sequence
  cycles, and its data type:
  `select pg_catalog.nextval(t0.seqrelid) first_key, t0.seqincrement increment,
  t0.seqmin minimum, t0.seqmax maximum, t0.seqcycle cycles,
  pg_catalog.format_type(t0.seqtypid, null) data_type from pg_catalog.pg_sequence t0
  where t0.seqrelid = pg_catalog.to_regclass(?)`. Every catalog name is qualified
  and the bind is resolved as written, so neither the session's search path nor
  its role redirects which sequence it reserves from or reads back. MariaDB's
  `nextval` takes no bound name, so it renders the name into the statement and
  reads the sequence's own settings columns, which hold no data type:
  `select nextval(<name>) first_key, t0.increment, t0.minimum_value minimum,
  t0.maximum_value maximum, t0.cycle_option cycles from <name> t0`.
- **Altering** one takes its earlier and later definitions and restates only the
  settings that differ — data type, increment, minimum, maximum — never its start
  and never its position: `alter sequence <name> [as <type>] [increment by <n>]
  [minvalue <min>] [maxvalue <max>]` on both dialects. A Postgres sequence keeps
  its last value and whether it was called; a MariaDB one keeps its next value.
- **Positioning** one takes its definition, each consuming table's rendered name
  and key column, and the physical step its last reservation was taken under,
  and moves it forward only: its next reservation answers the greatest of one
  past each table's largest key and its own next value, and a position past its
  maximum leaves it exhausted. Postgres computes in exact numeric arithmetic and
  reads its own next value from the sequence relation:
  `select case when t0.next_key > <max> then pg_catalog.setval('<name>', <max>,
  true) else pg_catalog.setval('<name>', cast(t0.next_key as <type>), false) end
  from (select greatest((select case when t1.is_called then cast(t1.last_value as
  numeric) + <reserved step> else t1.last_value end from <name> t1), (select
  cast(max(t2.<key>) as numeric) + 1 from <table> t2), …) next_key) t0`, the name
  inside each string literal with its quotes doubled. MariaDB's `setval` takes
  only literal arguments and itself never moves a sequence backward or past
  exhaustion, so one anonymous block computes the floor and spells the call:
  `begin not atomic declare next_key decimal(65) default (select greatest(<min>,
  coalesce((select cast(max(t1.<key>) as decimal(65)) + 1 from <table> t1),
  <min>), …)); execute immediate concat('select setval(<name>, ', next_key, ',
  0)'); end`. An altered MariaDB sequence already starts its next block where the
  earlier step left it.
- **Dropping** one is `drop sequence <name>` on both dialects.

### Identifier byte limit

`maxIdentifierBytes` is how many bytes of an identifier the database stores
without truncating it: **63** on Postgres and **64** on MariaDB. A Physical
Index Name is shortened to this limit by `m-schema-delta`'s rule, and a table
constraint name is fitted to a fixed 63 bytes, within both limits, by
`m-storage-layout`'s rule. A resolved table or sequence component is never
shortened: the dialect's **identifier validity** refuses an empty component, one
containing NUL, or one longer than this limit, which `m-database-binding`
reports as `binding-identifier-invalid` before anything executes. An authored
Column name is spelled as declared.

### Physical table references

A physical table is structured components — its location's qualifier
components, then its local name — and the dialect renders it by quoting each
component alone under the identifier-quoting rule and joining them with `.`
(`px.account`, `"legacy.crm"."Customer"`, `` px.`position` ``). A dot inside a
component is part of it, never qualification. Quoting doubles an embedded quote
character (`"a""b"`). Only resolution renders table references
(`m-database-binding`); statements and DDL reuse the rendering.

### Object-name scopes

Tables and sequences share one relation namespace per qualifier on both
dialects, and CHECK constraints are scoped per table on both. Index names —
including the indexes backing PRIMARY KEY, UNIQUE, and EXCLUDE constraints —
are scoped per qualifier on Postgres (they share the relation namespace) and per
table on MariaDB. `m-database-binding` and `m-schema-delta` consult this scope
rather than assuming either.

### Bind parameter limit

`maxBindParameters` is the most bind parameters one statement may carry:
**65535** on both Postgres and MariaDB, the largest count their protocols'
two-byte parameter-count field expresses. Every dialect declares it as a
positive integer. It bounds each statement alone: statements a transport sends
together each carry their own allowance rather than sharing one, and every
insert statement stays within it however many rows its steps hold. On a
dialect with the array parameter cast form a multi-row insert binds one array
per Column, so its bind count follows its column list and never its rows. On a
dialect without it, a multi-row insert's `VALUES` holds as many rows as fit
within the limit and the remaining rows continue in the next statement of the
same form; one logical multi-entry insert then spans several statements, each
failing with its own error, inside one transaction. Otherwise a statement whose
bind count one Planned Step already fixes is neither split nor refused on this
account, and the database's own refusal stands. A collapsed update or delete is
such a statement; with the array parameter cast form its key membership binds
one array per key Column, so its bind count follows its key Columns and never
its keys.

### `NULL` ordering

An ordering key carries an authored **Null Placement** alongside its direction —
the Object Query Sort Key's `nulls` member (`m-object-query`) and the relationship
declaration's (`m-relationship`), which lower through this one seam; an omitted
placement is `last`,
the canonical dialect-independent default in both directions (`m-read-planning`). The two
dialects reach a requested placement differently, because their native `ORDER BY`
`NULL` placement diverges:

| direction | placement | Postgres | MariaDB |
|---|---|---|---|
| `asc` | `last` | `order by t0.c asc` (NULLs last by default) | `order by t0.c is null, t0.c asc` |
| `desc` | `last` | `order by t0.c desc nulls last` | `order by t0.c desc` (NULLs last by default) |
| `asc` | `first` | `order by t0.c asc nulls first` | `order by t0.c asc` (NULLs first by default) |
| `desc` | `first` | `order by t0.c desc` (NULLs first by default) | `order by not t0.c is null, t0.c desc` |

Postgres treats `NULL` as the largest value, MariaDB/MySQL as the smallest, so
exactly one dialect compensates per row and the two placements are mirror images.
Postgres spells its compensation as a `nulls first`/`nulls last` suffix; MariaDB has
**no** `NULLS FIRST/LAST` syntax at all, so it compensates with a leading boolean
rank term (`t0.c is null` sorts `NULL`s last, `not t0.c is null` sorts them first —
the `m-sql` normalizer's canonical spelling of `is not null`). Where a dialect's
native default already yields the requested placement it emits neither form: that is
a deliberate lowering decision recorded here, not an omission.

### Native placement

Ascending places `NULL` last on Postgres and first on MariaDB. Descending
reverses these defaults. Compensate only for nullable keys. A continuation
seek uses the placement actually emitted, including native placement for a
non-nullable key encountering a stored `NULL` (`m-sql`).

## Decision points needed now

- **Type mapping.** The dialect maps each `m-core` neutral type to a concrete
  column type (the Postgres column on the right of the `m-core` table). DDL
  derivation (`m-case-format` harness) asks the dialect for these.
- **Timestamp precision.** The dialect MUST preserve the `m-core` `timestamp`
  contract at microsecond precision. Dialects with higher-resolution client
  types MUST reject or explicitly normalize non-zero sub-microsecond values
  before binding; dialects with lower-resolution storage cannot satisfy the core
  `timestamp` type without an additional adapter or degraded optional profile.
- **Document-read parsing.** The adapter boundary forms exactly one `m-core`
  `DocumentRead` from each structured-document cell: `NoDocument` for SQL `NULL`
  and for a whole-cell JSON null alike, else `StructuredDocument` with a portable
  `DocumentValue` or the cell's JSON text. It MUST NOT return a driver document
  object above the adapter seam.
- **Bytes cell.** A `bytes` Column projects as hexadecimal text under
  `<column>_hex`, two digits per byte, spelled lowercase by Postgres's `encode` and
  uppercase by MariaDB's `hex`. That text is the dialect's spelling, not Wire text:
  the cell decodes to the same octets in either case, above the port (`m-db-port`).
  `m-wire`'s lowercase-only rule stays with Wire values and stored document leaves.
- **SELECT shape.** The canonical SELECT projects explicit, table-aliased columns
  (`t0.id, t0.name`) from a single aliased table (`from orders t0`), each
  selected Structured Column included as one cell.
  The alias scheme is `t0, t1, …` (see `m-sql` normalization). No `SELECT *`.
- **Identifier quoting.** Simple lowercase identifiers are unquoted unless they
  belong to the dialect's curated set in
  [`dialect-reserved-words.json`](../schemas/dialect-reserved-words.json).
  Derive quoting sets from that artifact. Quote each listed or non-simple
  table, qualifier and column component using the dialect's quote character.
  Double embedded quotes and preserve quoting through normalization.
- **Infinity representation.** Postgres uses native infinity. MariaDB
  maps `infinity` to `9999-12-31 23:59:59.999999` in `datetime(6)` for binds
  and fixtures. Map the sentinel back to `infinity` on reads and in bind
  reports. It lies outside finite `Timestamp` values.
- **Read-lock application.** For object finds only, apply the catalog's
  shared-lock suffix last when the read's owner requests it. Leave other
  finds unchanged. For locking unions attach it inside each branch's
  enclosure (`m-sql`).
  Only the root alias's rows are locked. Postgres's qualified form names the root
  alias, so a locking read may join shared to-one targets and their owner results
  (`m-sql` *Shared to-one joins*); MariaDB's unqualified form would also lock
  every joined row, so a locking MariaDB read joins nothing beside its root and
  keeps its to-one demands in their correlated subqueries.
- **Error-code classification.** A raised database error is mapped to a neutral
  category via this seam's per-dialect native code source; the category set and
  the per-dialect code tables are `m-db-error`.

## Two concrete dialects prove the seam, and it stays open

Each supported dialect has a database provider and its own normative
`sql` key in golden statements (`m-case-format`).
