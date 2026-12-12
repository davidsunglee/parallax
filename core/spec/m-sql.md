# m-sql — SQL Generation & Equivalence Contract

`m-sql` is the contract that turns resolved read and planned-step products
into per-dialect SQL, and the rules that make "equivalent SQL per database"
**testable**. `m-sql` depends on `m-object-query` and `m-read-planning` (resolved
flat reads), `m-predicate` (elaborated selections), `m-planned-step` (Planned
Steps), `m-document-codec` and `m-wire` (canonical document values), and
`m-dialect` (the dialect that decides concrete SQL).
It reads canonical model identities from `m-metamodel`, family and
discriminator semantics from `m-inheritance`, physical Tables and slots from
`m-storage-layout`, and compiled relationship directions from `m-relationship`.

## Compilation boundary

Model-aware rejection is complete before SQL generation begins (`m-object-query`), so
generation adds no portable rejection beyond the refusals this module and `m-dialect`
name. What a write stores is assembled by `m-write-payload` (`m-planned-step` *Write
payloads*); SQL generation places, renders, and binds it and assembles nothing. No
public surface offers a raw-SQL escape hatch around SQL generation.

## Binds and their canonical report

A statement's binds follow its placeholders (rule 4). SQL chooses each value's
physical form: a direct typed column or typed document cast binds the managed value,
and document text extraction binds the canonical comparison text `m-document-codec`
supplies. Driver adaptation happens below this module, after semantic conversion: it
cannot repair or reinterpret a managed value, and cannot alter what a statement
reports.

A statement reports its binds in canonical Wire (`m-conformance-adapter`), and never
infers a `NeutralType` from a runtime carrier:

- a managed value reports as `encodeWire` under the declared type of the member it
  compares or stores;
- comparison text reports as the canonical string it already is;
- a document reports as that document;
- an array bind reports as a JSON array of each element's report under the carrier's
  element type, in order, with a null element as `null` and the open upper bound as
  its canonical literal;
- a framework bind whose driver form differs from its Wire form, such as a
  dialect-specific temporal sentinel, reports its canonical Wire literal;
- a structural bind with no declared type — a path segment, a discriminator tag, a
  row cap — that is already an ordinary Wire Value reports as itself.

A carrier with no such report is a SQL-generation error rather than a guessed
encoding.

The core does **not** mandate *how* an implementation produces SQL (a language
MAY lower the algebra onto an external SQL IR inside `m-sql`). The core mandates
the **output**: for each case, the SQL an implementation emits, after
normalization, **MUST** equal the case's golden `then.statements` for that
dialect, and **MUST** return the case's `then.rows`.

## The equivalence contract (DQ1)

The contract is layered. For a given dialect, an implementation is correct iff:

1. **Result equivalence.** The query returns exactly `then.rows`. The suite
   cross-checks this with an independent `then.referenceSql` oracle
   (`m-case-format`).
2. **Golden-SQL equivalence.** The SQL the implementation emits, **after
   normalization**, equals the per-dialect `sql` in `then.statements`.

Golden SQL is per-dialect: a dialect adds a per-dialect `sql` key in each
`then.statements` entry (e.g. `mariadb`) without changing the rules. **MariaDB**
is the second concrete dialect (a representative subset of cases carries a
`mariadb` key in their `then.statements` entries), proving the per-dialect
contract beyond Postgres.

## Canonical normalization rules

Golden SQL is stored in **canonical normalized form**, and an implementation's
emitted SQL is compared **after applying the same normalization**. Normalization
makes the comparison deterministic and language-neutral. The rules:

1. **Table-alias scheme `t0, t1, …`.** Every table reference is aliased; aliases
   are assigned `t0`, `t1`, … in **source order** — the left-to-right textual order
   the table sources first appear reading the statement as written. This is a
   **single global sequence** over the whole read: a correlated `EXISTS`
   sub-select's table **continues** the outer numbering (the outer query is `t0`,
   the first sub-select's table is `t1`) and **sibling** sub-selects do **not**
   restart — two independent `EXISTS` in one predicate alias `t1` and `t2`, a
   sub-select nested inside `t1` aliases `t2`. (The per-branch restart to `t0`
   applies only across the independent branches of a `union all`, below, to
   the candidate relation a locking offset page joins back from, *Offset pages*,
   and to the lock enclosure and candidate relation of a locking union read,
   *Locking union read*.) Column
   references are always qualified by alias (`t0.id`, never bare `id`). Because
   `and` / `or` are associative, a grouped predicate is stored in its **left-deep**
   spine — `a or b or c`, never the right-nested `a or (b or c)` — so a chain has
   one canonical shape and the branches number in source order without a hand-fold.
2. **Lowercase keywords and identifiers.** SQL keywords and unquoted identifiers
   are lowercased.
3. **Whitespace collapsed.** Runs of whitespace collapse to a single space;
   no leading/trailing whitespace; canonical single-space token separation.
4. **Bind placeholders, sorted.** Literal parameters are represented as bind
   placeholders (`?`), and each statement entry's `binds` list is the ordered set
   of values. The placeholder ordering follows left-to-right appearance in the
   normalized statement.
5. **Deterministic clause order.** Clauses appear in the fixed order
   `select … from … [where …] [order by …] [limit …]
   [offset …]`. Two reads emit `offset`: an offset page's window binds it as
   `offset ?` directly after its `limit ?` (*Offset pages*), and the
   optimizer-fence form's dialect-owned fenced branch ends in the literal clause
   `offset 0`. One read prefixes the order: a capped locking union read declares
   its candidate relation as `with p as (…)` before its `select` (*Locking union
   read*).

These rules are normative and define the comparison every runner applies; where
a runner's comparator and these rules disagree, the disagreement is resolved
explicitly. A golden statement's `sql` text is valid only if `normalize(sql) == sql` — i.e. the
stored form is already a fixed point of normalization. The harness asserts this
per case (`m-case-format`, layer 3).

> **Idempotence is the test.** Because normalization is idempotent, the stored
> golden SQL being a fixed point is exactly the property the harness checks.
> A contributor who hand-writes non-canonical golden SQL fails this check
> immediately, before any database is touched.

The textual rules (2 lowercase, 3 whitespace, 5 clause order) are produced by
re-rendering, and the left-deep reassociation of `and` / `or` chains (rule 1) is
applied during re-rendering, so a violation of any of these simply changes the
string. The remaining structural rules are enforced by **rejection**, since
re-rendering alone would pass a lowercase-but-non-canonical statement through
unchanged: a **read** (`select`) whose table aliases are not `t0, t1, …` in source
order, or whose columns are not alias-qualified (rule 1), and **any** statement
carrying an inline literal where a `?` bind belongs (rule 4), is not canonical.
Three literals are *not* parameters and remain canonical: the `1 = 0`
`none`-identity, the `select 1` `EXISTS` probe, and the optimizer-fence
`offset 0`; any other offset is a parameter and crosses as `offset ?`. DML keeps its own canonical shape — an **unaliased** target table with
**bare** columns (`update balance set out_z = ? where bal_id = ?`) — so rule 1
applies to reads only, the key selection a readless write nests among them.

## What is normative vs. dialect-local

- **Normative:** the **result** (`then.rows`) — every dialect MUST return the
  same logical rows for a query — and, **per dialect**, the golden SQL after
  normalization. The result is the cross-dialect invariant; the golden SQL is the
  per-dialect contract.
- **Dialect-local:** the concrete SQL text itself — chosen by the `m-dialect`
  layer. Two dialects legitimately emit *different* golden SQL for the same
  query (different type casts, limit syntax, lock suffixes); both are
  normative for their dialect and both must return the same logical rows.

### The cross-dialect cases (Postgres + MariaDB)

The MariaDB dialect (`m-dialect`) exercises two genuine divergences; a
representative subset of cases carries a `mariadb` key in their `then.statements`
entries and the harness runs them against **both** databases, proving the result
invariant while each dialect emits its own optimized SQL:

- **Identical SQL, different physical binds — the infinity fallback.** For most
  reads (`eq`, `in`, a relationship quantifier, the as-of-Latest read, the
  milestone insert) Postgres and MariaDB emit the **same** golden SQL text. The
  temporal cases additionally exercise the **max-sentinel infinity convention**
  (`m-core` / `m-dialect`): the open upper bound `out_z = ?` is carried as the
  `infinity` literal bind, which Postgres binds as native `'infinity'::timestamptz`
  and MariaDB — having no native timestamp infinity — binds as the documented
  max-sentinel `9999-12-31 23:59:59.999999`, reading it back as `infinity`. The
  fixture history, golden SQL, and asserted table state are authored once and hold
  on both. The independent oracle for an infinity-fallback read is
  **dialect-neutral** by design (`out_z > '9000-01-01'` rather than the
  Postgres-only `'infinity'::timestamptz` cast), so it runs verbatim on both
  dialects.
- **Different SQL — the read-lock divergence.** The shared-row-lock suffix is the
  one case where the two dialects emit *different* canonical golden SQL for the
  same query: Postgres `… for share of t0`, MariaDB `… lock in share mode`.
  Both are normalizer fixed points for their dialect; both return the same rows.

## Read projection

The predicate fragments in this module fix a read's **`where` clause**; this section
fixes its **`select` list**. A read's projected column list is a **pure function of
the model and the read's target (`objectQuery.target`, `m-object-query`) plus its result
form — never of the predicate**. The internal read a write's row acquisition makes
(`m-unit-work` *Row acquisition*) is the one exception: it reads what the write
needs (*Result form*, below). The Object Query deliberately
carries **no projection clause** (`m-object-query`): no read may project
a proper subset of the derived list. The `orderBy` and `limit` clauses never
change the list.

Inheritance first resolves the target and every narrowing to one canonical
effective concrete-Entity sequence, its Concrete Selection, whose mapping fixes
one logical cell order and, for each physical Table, the Columns that Table
supplies (`m-storage-layout`).

For each physical branch, SQL selects from the layout values as follows:

1. Every applicable Attribute slot is projected. This includes model identity,
   optimistic version, ordinary Domain, Temporal start/end, and future Audit
   slots; a designation changes the slot's tier, not whether the Attribute is
   readable. A scalar collection's own `Document`-tier slot is projected as the
   document read pair defined below rather than through a
   native scalar rendering, and its `DocumentRead` reaches `m-document-codec`'s
   classified collection decoding exactly as a direct occurrence's does.
2. A table-per-hierarchy discriminator slot is projected **iff** the read's
   the queried `target` is abstract, regardless of whether result narrowing reduces the
   effective set to one concrete. A concrete target uses the same slot for its
   tag predicate but does not project it.
3. Every applicable top-level Value Object `Document` slot is projected for an
   **instance-form** read. Each selected slot expands to the document read pair
   defined below; it is never projected as one ambiguous raw value. Before any
   occurrence cursor exists, instance materialization passes the resulting
   `m-core` `DocumentRead` to `m-document-codec`, which classifies the top-level
   occurrence.
4. A table-per-concrete-subtype abstract read appends the SQL-owned
   `family_variant` literal to each branch. It is not a layout slot. Typed `NULL`
   placeholders and collision-safe aliases are likewise SQL renderings over a
   branch's padded cells.
5. Under Relational Document Layout, the shared Structured Column is
   projected **once** for a branch that needs it, and not at all for a branch
   that does not. Two independent needs reach it. A read whose requested members
   include one placed at a Document Path needs it to produce that member. An
   instance-form read, and a row acquisition whose observation is a Predecessor
   Row, needs it whenever the branch's Table carries one at all, because the
   stored document is itself part of what such a read observes: a Predecessor Row
   retains the raw document (`m-planned-step`), and an owner declaring no
   document-resident member still holds whatever keys a newer application version
   wrote. The
   Structured Column is never a result field: a row's requested logical members —
   none, where the read requested none — are classified from its document through
   `m-document-codec`'s classified decoding, and the raw value is not among them.
   A document-resident top-level Value Object and the direct slot in step 3 receive
   the same classification.

Within one Table, selected physical slots retain `TableLayout.columns` order:
`Identity`, `Discriminator`, `Domain`, `Temporal`, `Audit`, then `Document`, with
stable declaration order inside each tier. A cross-table
table-per-concrete-subtype union uses the Concrete Selection Mapping's one
logical cell sequence and aligns each branch through its mapped table's
Column-or-absence entries. Duplicate removal is by declaration identity, never by
a Column or result-key spelling. Per-type rendering seams — the `bytes`
`encode(t0.payload, ?) payload_hex` form (`m-dialect` *Bytes cell*) or reserved-word
quoting `t0."order"` — render a selected slot without changing its position.

### Document read pair

Every selected `Document` slot expands in place to two adjacent projected cells,
in this order:

```text
not <slot expression> is null, <slot expression>
```

The first cell is the explicit **SQL presence discriminator**: `false` means the
slot is SQL `NULL`; `true` means it is not SQL `NULL`. The second is the raw
structured-document cell. The discriminator introduces no bind. Its `not … is
null` spelling is the canonical normalizer form of `is not null` on both current
dialects. Repeating the slot expression is required: no driver-decoded value may
stand in for the SQL-level discriminator.

Pairs appear in slot order. The presence cell is execution metadata, not a result
alias or an observable result field. A branch whose Table stores no Column for a
`Document` cell projects `false` as its presence cell and the existing typed `NULL`
placeholder as its document cell. The pair occupies the `Document` cell's one
position in layout ordering; the presence cell does not become a second logical
cell.

Each pair crosses the port as one `m-core` `DocumentRead` under the document cell's
ordinary result key, with the presence cell gone (`m-db-port`). Consequently no row
transform sees a provider value for a document slot, and neither SQL `NULL` nor JSON
null is inferred from a host-language null sentinel. The row transform receives `SqlNull` or
`StructuredDocument(document)`, retains the latter's document unchanged when it is
an observation carrier, and sends the same tagged input to classified
materialization when the slot is a logical occurrence carrier.

### Result form

Every read a caller or a case makes is **instance-form**: the result materializes
into instances, a snapshot-graph read or an eager fetch, including its root and
every child level. It projects Document slots, so a value-object-bearing entity's
whole document rides the owner's single statement (`m-value-object`). Each child
level projects its entity's own instance-form list: its scalars plus its declared
value-object document columns.

A write's row acquisition constructs no instance. Where it retains a Predecessor
Row (`m-planned-step`) it reads every declared Document slot — the **predecessor
projection**.

What a case asserts of a read is `m-case-format`'s (*Read result
form*).

Everything already specified composes with this rule unchanged: a version
Attribute is an applicable Attribute slot; a TPH abstract read selects its
discriminator slot; a TPCS abstract read appends its per-branch synthetic
variant; and a deep-fetch child level includes its declared join-key Attribute
slots. The whole-value-object projection `t0.address` is a selected Document
slot on an instance-form read. A `history` read's interval Attributes are
Temporal slots and are projected automatically.

## Physical DML ordering

An `INSERT` lists the caller-present and framework-derived cells, and an `UPDATE`
the present assignable cells after excluding semantic keys and gates from the `set`
clause, each in the concrete Entity's complete Table slot order (`m-storage-layout`).

Accepted Storage Layout ownership guarantees that a concrete Entity's Table belongs
to exactly one standalone mapping, one complete TPH family, or one TPCS concrete mapping.
Its physical primary key therefore contains only that owner's model-key and
temporal-end slots: DML never targets a layout whose key combines independent
Entity mappings that can supply only disjoint subsets.

The predicate order and bind order specified by each DML template below remain
normative even when they differ from complete table order. `_type`, SQL
aliases, and typed `NULL` expressions never become DML slots.

### Document-resident assignments

Under Relational Document Layout an `UPDATE` splits its assignments by Member
Placement. A `DirectColumn` assignment is an ordinary `set <column> = ?` term in
layout order, unchanged. Every `DocumentPath` assignment instead composes into
**one** `set <structured column> = <mutation expression>` term, in the Structured
Column's own layout position, rendered through `m-dialect`'s document
mutation-expression form.

The composition order is **canonical logical placement order** — the order the
assigned members occupy in the Table's logical placement order — never caller
mapping order and never a hash or set iteration order. It fixes the order of the
assigned members inside the expression and its binds, which is what makes a
golden statement stable to author. Assignments are not deduplicated: each
executed resident member is exactly one key — one member of the object a
Postgres merge binds, one path and value of a MariaDB `json_set` — and no key
appears twice.

A top-level Value Object assignment is one key in this order, at either
cardinality: it carries that occurrence's complete encoded document — the object
a `one` holds, the ordered array a `many` holds, or JSON null — and replaces the
subtree stored there whole, so an omitted declared member and an undeclared key
inside the occurrence are both gone afterwards. A merge binds the assigned
members, never a replacement document for the stored column: every key it does
not assign stands. No ordinary update binds the whole Structured Column, and an
accepted readless update does not read the row first to rewrite it.

```yaml
- sql:
    postgres: update traveler set payload = payload || cast(? as jsonb), version = ? where id = ? and version = ?
    mariadb: update traveler set payload = json_set(payload, ?, json_extract(?, '$'), ?, json_extract(?, '$')), version = ? where id = ? and version = ?
  binds:
    postgres: [{ displayName: Dagny, score: 21 }, <new-version>, <pk>, <observed>]
    mariadb: ['$.displayName', Dagny, '$.score', 21, <new-version>, <pk>, <observed>]
```

An `INSERT` binds the Structured Column exactly once, as one complete encoded
document, in its layout position — the same shape a conventional Value Object
column already has. A temporal successor is an insert, and the document it binds
is the one `m-write-payload` prepared by patching the retained raw predecessor
document at the successor's executed assignments, never re-encoded from decoded
members.

Assignments to a document-resident member never appear in a primary-key,
discriminator, optimistic, or temporal gate, because no direct role is
document-resident.

## Per-operator SQL emission

The table below fixes the **canonical Postgres golden SQL** each `m-predicate`
node lowers to. The golden form is what the `m-sql` normalizer (and the harness,
layer 3) treats as the fixed point; an implementation's emitted SQL must equal it
after normalization. The `?` placeholders consume the statement entry's `binds`
left-to-right.

| Predicate | Canonical predicate fragment |
|---|---|
| `true` | *(no `where` clause)* |
| `false` | `where 1 = 0` |
| `eq` | `t0.col = ?` |
| `notEq` | `t0.col <> ?` |
| `greaterThan` | `t0.col > ?` |
| `greaterThanEquals` | `t0.col >= ?` |
| `lessThan` | `t0.col < ?` |
| `lessThanEquals` | `t0.col <= ?` |
| `between` | `t0.col between ? and ?` |
| `isNull` | `t0.col is null` |
| `isNotNull` | `not t0.col is null` |
| `like` | `t0.col like ?` |
| `notLike` | `t0.col not like ?` |
| `startsWith`/`endsWith`/`contains` | `t0.col like ?` (affix pattern in the bind) |
| `like … escape` (literal wildcard) | `t0.col like ? escape ?` |
| case-insensitive string | `lower(t0.col) like lower(?)` |
| `in` | `t0.col = any(cast(? as <type>[]))` (one array bind; see below) |
| `notIn` | `not t0.col = any(cast(? as <type>[]))` |
| `and` | operands joined by ` and ` |
| `or` | operands joined by ` or ` |
| `not` | `not <operand>`; `not (<operand>)` when the operand is an `and` or `or` |
| `group` | `( <operand> )` |
| `orderBy` | `order by <key term>[, …]`, one term per key — `t0.col [asc\|desc]` for a non-nullable key, else the `m-dialect` Null Placement term |
| `limit` | `limit ?` |
| `any` over a to-many relationship | `exists (select 1 from child t1 where t1.fk = t0.key [and <where>])` |
| `none` over a to-many relationship | `not exists (select 1 from child t1 where t1.fk = t0.key [and <where>])` |
| `all` over a to-many relationship | `not exists (select 1 from child t1 where t1.fk = t0.key and not (<where>) is true)` |
| `exists` / `notExists` of a to-one relationship | `[not] exists (select 1 from target t1 where t1.key = t0.fk [and <where>])` |
| a field through a to-one relationship | `(select t1.col from target t1 where t1.key = t0.fk) <op> ?` |
| a field through a shared to-one relationship | `… left join target t1 on t1.key = t0.fk where t1.col <op> ?` |
| a `narrow` of a shared to-one relationship's target | `… left join target t1 on t1.key = t0.fk where (not t1.pk is null and t1.tag = ?)` |
| a quantifier over a related collection of a shared target | `… left join target t1 on t1.key = t0.fk where exists (select 1 from child t2 where t2.fk = t1.key [and <where>])` |
| a quantifier over a document collection of a shared target | `… left join target t1 on t1.key = t0.fk left join (select t3.pk, <quantifier over t3> q0 from target t3) r0 on r0.pk = t1.pk where coalesce(r0.q0, false)` |

The operator rows show a field of the queried row (`t0.col`); every operation
lowers identically over the subject its position supplies — a field of a related
row inside a sub-select's alias, a value-object extraction (*valueObject*), or a
scalar element's kind-guarded projection (*Scalar collection quantifiers*).

A complete predicate stays whole where it is composed: a quantifier's `where`
beside the sub-select's correlation, a `narrow`'s operand beside its tag guard,
and a query's predicate beside a seek, tag guard, or injected temporal term are
each parenthesized when their own text has a top-level `or`, so a conjoined term
cannot re-associate into the disjunction's last branch. A `narrow`'s operand
standing in for the `narrow` in a concrete table's branch is parenthesized when
it is an `and` or `or`, so the narrowing stays one term, as its tag-guarded form
does, and a `not` over it negates it whole.

An authored `in` or `notIn` binds its whole list as **one array parameter** on
Postgres: `t0.col = any(cast(? as <type>[]))`, under a leading `not` for `notIn`,
whose bind is the list's values in list order. The cast names the type the
subject compares in, through the `m-dialect` **array parameter cast form** — the
column's own type, or, for a document extraction, the type its typed cast form
casts to and otherwise text — so the comparison stays same-typed however the
driver types the array. The statement's text and bind arity are therefore
independent of the list's length. The bind is one array carrier (`m-dialect`)
whose elements are managed values of the subject's declared type, or, for a
text-compared extraction, the `string` comparison texts it compares with.
MariaDB has no array parameter and renders `t0.col in (?, ?, …)` with one
placeholder and bind per value. A list is never empty (`m-predicate`); no dialect array-binds an empty
one, since `not t0.col = any(…)` over an empty array is true even for a null
subject, which `notIn` excludes.

A framework-generated child-level membership binds the distinct parent keys the
level gathered, its **deferred key set**. Postgres renders
`t0.col = any(cast(? as <type>[]))` and binds the complete key set as one array
carrier of the key's declared type; its SQL text and bind arity are therefore
constant across pages. The cast names the key's own type through the
`m-dialect` **array parameter cast form**, so the comparison stays same-typed
however the driver types the array. MariaDB renders `t0.col in (?, ..., ?)` with
one placeholder and bind per key. Other predicate
binds retain their authored order around the rendered key-set bind(s). An empty
gathered key set issues no child statement, so no dialect renders an empty
membership list.

### Normalization notes (the surprising fixed points)

Three of the `m-sql` normalizer's outputs are worth calling out because the golden
SQL must match them exactly:

1. **`is not null` → `not t0.col is null`.** The negation normalizes to a leading
   `not`; golden SQL for `isNotNull` is stored in that form.
2. **`not in (…)` → `not t0.col in (…)`.** Likewise for negated membership.
3. **Function names are lowercased and tight.** `LOWER(...)` normalizes to
   `lower(...)` (rule 2 — lowercase unquoted identifiers; the renderer keeps the
   function name tight against its `(`). The case-insensitive golden SQL is stored
   as `lower(t0.col) like lower(?)`.

### Wildcard / escape rendering

For the affix string forms the wildcard chars are placed by the implementation and
the literal value is escaped: `contains '50%'` lowers to
`t0.sku like ? escape ?` with binds `['%50\%%', '\\']`, so the embedded `%` is
matched literally. `like`/`notLike` pass the bind through verbatim (the value is
already a pattern, no escape clause). The `escape ?` clause and its second bind
appear **only** when escaping actually changed the literal: `startsWith 'A-'`
lowers to the bare `t0.sku like ?` with a single `'A-%'` bind.

A string predicate over a value-object field or a scalar element renders
identically against the extraction or projection its subject resolved
(`<extraction> like ?`, and the infix `<extraction> not like ?` for `notLike`), so
the rule above is stated once and reused rather than restated per scope.

### `order by` key terms

`orderBy` emits one comma-separated term per key, in the authored key order. A key
over a **non-nullable** attribute lowers to the plain `t0.col [asc|desc]` term
under either Null Placement — the placements denote the same order there, so
neither dialect compensates. A key over a **nullable** attribute delegates its
whole term to the `m-dialect` Null Placement seam, which owns both the suffix form
and the leading-rank-term form. The canonical Postgres terms are `t0.col asc`,
`t0.col asc nulls first`, `t0.col desc nulls last`, and `t0.col desc` for
`asc`/`last`, `asc`/`first`, `desc`/`last`, and `desc`/`first` respectively;
`m-dialect`'s table is normative for every dialect.

### Continuation coordinates — capture, seek, rebind

A page of a streamed delivery (`m-read-delivery`) lowers three things from ONE
resolution RULE for each Continuation Order term: the `order by` term itself, a
hidden result cell capturing what that term evaluated to, and — on a continuing page
— the comparisons the next page admits roots through. All three MUST resolve the term the same way,
which for a document-resident member means the same expression emitted again with
its own path binds rather than one expression reused. Deriving them independently
makes their agreement a coincidence of construction, and a coordinate that differs
from what the database ordered by silently skips or repeats roots.

**Capture.** A paging read projects one additional select-list cell per term, in
term order, under a `parallax_seek_N` result alias, in the alias spelling every
projected cell uses (`<expression> <alias>`, no `as`), appended after
every cell the read's own projection decided. Aliases are allocated
**hygienically**, as a wrapped union's result aliases are: the complete
reservation set is every result key a read of the model can carry under an
authored name — every physical Column spelling it declares, and every member
spelling a Relational Document Layout's fan-out writes a document-resident
member under, which claims no Column and is therefore free to spell one — and
each term in turn takes the first unallocated `parallax_seek_N` starting at
`N = 0`, skipping candidates in that set. So an authored `parallax_seek_0` keeps
its own result key whether it is a Column or a document-resident member, and the
coordinate that would have collided with it takes the next index — two cells
under one result key would be one entry in the row the page returns, a fan-out
writing that key would overwrite the raw capture cell before the coordinate is
lifted off, and lifting it off would then take the authored member's value or
delete the member. The cell's expression is the term's
own compared expression — the alias-qualified Column for a direct member, the
dialect's extraction under the declared type's cast for a document-resident one —
and it is emitted from the same resolution rule as the ordering term, path binds
included. No projected cell is ever reused as a coordinate, even where it would be
identical: a `bytes` member projects hex-encoded while its ordering expression does
not, a document-resident member has no projected cell at all, and casts apply on
the ordering path but never on projection, so the slice where reuse is provable is
too thin to be worth being wrong about. A table-per-concrete-subtype union
captures in each branch, against that branch's own Table (*Ordered or limited
abstract read*). Where the ordering is instead emitted against a wrapped
`union all`'s own result aliases — a variant-partitioned read's (*Variant
partitioning for a non-uniform path*) — so are the capture cells, and a member
whose branches already rendered it into that alias is named and compared as the
alias carries it, a `bytes` member being the hex-encoded TEXT the branches
projected rather than the `bytea` column no branch yields.

A capture cell is not a result member. It is not decoded, admitted as a managed
value, or published in any result form, so a coordinate holds exactly what the
ordering expression evaluated to, and it remains usable after the page's connection
is released (`m-read-delivery`).

**Seek.** A continuing page's seek lowers to the lexicographic branch tree,
conjoined after the caller's own predicate:

```text
after(d)   carrier is null and the emitted clause placed NULLs first -> col is not null
           carrier is null and it placed them last                   -> the branch is dropped
           carrier is non-null and it placed them last               -> col <strict> ? or col is null
           otherwise                                                 -> col <strict> ?

tie(d)     carrier is null -> col is null
           otherwise       -> col = ?

branch(d)  tie(0) and … and tie(d-1) and after(d), grouped where it is a conjunction,
           with after(d) grouped in turn where it is itself a disjunction
```

`<strict>` is `>` for an ascending term and `<` for a descending one. The branches
that survive are disjoined, and the disjunction is grouped wherever it carries a
top-level `or` — including the case of one surviving branch whose own `after` is a
disjunction — because the caller conjoins the fragment with `and`, which binds
tighter.

Every one of those rules turns on where the **emitted** clause placed a `NULL`, and
on nothing else: the authored placement for a nullable term, whose clause
compensated, and `m-dialect`'s native placement for every other term, whose clause
went out plain. Declared nullability decides none of them. A term the model says
cannot hold a `NULL` still ranks one where the emitted clause puts it, so the same
branch admits it — which is what lets a delivery continue past storage that is not
conforming. A coordinate the emitted ordering placed last leaves every branch
dropped; the seek then admits nothing (`1 = 0`) and the page is an ordinary
statement returning no root.

**A continuing page over a direct leading Column has two branches where its NULLs
come last.** For any non-null leading carrier, regardless of the term's declared
nullability or the number of terms, the first branch hoists the redundant non-strict
range `col >=|<= ?` as its own top-level conjunct. The disjunction alone offers a
planner nothing to push down, so the hoist is the range the planner can seek on. It
also excludes `NULL`; where the emitted placement ranks `NULL` after the coordinate,
a second disjoint branch applies the caller's predicate with `col is null` and no seek
ties, so it admits the whole NULL tail. Each branch carries the continuing page's order
and limit. They join with `union all` under an outer order by the capture aliases and
an outer limit of the same size. The non-NULL branch therefore keeps the seekable range
without omitting a root from the ordered result, including a stored `NULL` under a
dropped `NOT NULL` constraint. Where placement ranks `NULL` first, the range branch alone
is complete because the NULL region is already behind the coordinate.

When a read must take the shared row lock on PostgreSQL, the
two-branch form keeps both union inputs unlocked: PostgreSQL permits no locking
clause on a `UNION` result or either input. The outer SELECT joins the derived
relation back to the read's one physical base Table as `t0`, equating EVERY
column of that Table Layout's `physical_primary_key` in canonical key order,
then projects, orders, and caps the physical base rows and ends with
`for share of t0`. The outer projection reads payload, revision evidence, and
hidden capture cells from `t0`, using the same expressions and result layout
as an ordinary read of that Table. It MUST NOT return those values from the
derived relation: a row updated while the statement waits must be observed as
the state protected by the acquired lock (`m-unit-work` *What a locking read
observes*). The derived relation
selects candidate identities; it supplies no returned state. A temporal key
therefore includes all of its physical edge components, and a TPH or single-concrete inheritance read
uses its shared or concrete Table's complete key. A key projected through an
encoded result alias compares the base key through that same lossless projection.
The form remains one statement and one atomic shared-lock acquisition, so every
published unversioned row retains the pessimistic authority `m-unit-work`
requires (*What licenses a Locking write*). A table-per-concrete-subtype union has
one base Table per branch, so it locks inside its branches instead (*Locking union
read*).

Nothing is hoisted where the leading term is **document-resident**. Its extraction
evaluates to `NULL` for a missing member, an explicit JSON null, or a parent document
of the wrong kind — ordinary invalid stored data that `m-read-delivery` guarantees is
delivered — while a range over an extraction is no index range to buy. Member
Placement is therefore part of the hoist's own guard, asked of the read's resolution
scope rather than by resolving the term, since resolving one binds an extraction's
path segments ahead of text that may not be emitted.

**Rebind.** Each comparison binds its carrier in the form its own expression
compares — a direct Column in the engine's own column type, a document extraction
that casts in the declared type, and one that does not — a wrapped union's
already-encoded `bytes` alias included — as the codec's comparison text. That is
the split an authored predicate over the same member already takes. One carrier
is neither: the open upper bound of a temporal interval reads back as the
`m-core` temporal sentinel, which is a member of no declared value space, so it
crosses as a framework bind whose canonical Wire report is the `infinity`
literal — the form a written temporal row already binds it in.

**A coordinate bind's reported form is that same split, and it is total over every
carrier a delivery can reach.** A statement reports its binds in canonical Wire
(*Binds and their canonical report*), and a carrier is reportable
exactly where the form it was bound in already answers one: a comparison-text
bind reports the extracted text as it stands, and a managed bind reports the canonical Wire rendering of a value the
declared type admits. Both hold for storage the model contradicts, which is the
point — a text-compared extraction reports whatever text the document held, and a
casting extraction reports the engine's own cast result, which is a member of the
declared value space because the engine produced it as one. The single carrier the
rule does not cover is a **direct Column** holding a value outside its declared
type: no canonical Wire spelling exists for a value the type does not admit, and
conforming DDL cannot store one, so a coordinate of that shape is unreachable rather
than unreported. That is what lets a compatibility case corrupt a member the
Continuation Order names and still author the pages that continue past it
(`m-case-format` *Corrupting stored state*).

Seek binds append after the caller's authored predicate binds, so bind order stays
caller-first; the ordering clause's own path binds follow them, and the cap last.
In a two-branch continuing page all binds of the non-NULL range branch precede all
binds of the NULL-tail branch. In PostgreSQL's locking form, the outer projection's scalar
encoding and capture-path binds precede both branches. Encoded base-key expressions in
the identity join follow both branches in physical-key order, followed by the outer
physical ordering's path binds and the cap. All three cap binds carry the same requested page size. A capture cell's path
binds precede every bind below them in the select projecting the cell — a wrapped
`union all`'s branch binds included — because the cell's holes precede them in the text. A statement whose
fragments are assembled in any other order sends one fragment's data to another's
placeholder.

### Clause order

The query's ordering and cap fields lower into the fixed clause order
(rule 5):
`select … from … [where …] [order by …] [limit …] [offset …]`. `orderBy` and
`limit` therefore always follow any predicate. A paging read's capture cells sit
inside the select list and its seek inside the `where` clause, and an offset page's
offset follows its cap, so the clause order is the same one every read has.

### Offset pages

A page of a paged delivery (`m-read-delivery` *Paged delivery*) is the ordinary
read of its query in the Continuation Order, carrying one **window**: `limit ?`
binding the root count the page requests, then `offset ?` binding the roots it
skips. Both are always bound, an offset of `0` included, so every page of a query
is one statement text. The page captures no coordinate and carries no seek, and
the query's own predicate, ordering, and projection lower exactly as they do for
any read of it. A page issuing no statement emits nothing.

An **unlocked** page carries the window as its outermost tail:

```sql
select t0.id, t0.owner, t0.balance, t0.version from px.account t0
where t0.owner = ? order by t0.id asc limit ? offset ?
```

Its binds follow SQL text order (rule 4), including any projection binds before
the predicate and temporal binds of a single-table read. The requested count
and offset follow the ordering clause's path binds. A wrapped `union all`
(*Ordered or limited abstract read*, *Variant partitioning for a non-uniform
path*) carries `limit ? offset ?` on its outer select alone, after every branch
bind, and each Relational Document Layout branch keeps its optimizer fence
unchanged. A table-per-concrete-subtype union also bounds each branch by the
requested count plus the offset; the offset itself applies only outside.

A **locking** page must not put the window on the locking select: both dialects
lock what a locking select scans, which includes every row an `offset` skips.
It selects the window in an **unlocked candidate relation** `p` instead — the
query's predicate, the Continuation Order, and `limit ? offset ?` over the read's
physical base Table, projecting the candidate identities — and joins it back to
that Table as `t0` on EVERY column of its `physical_primary_key`, in canonical key
order, exactly as the two-branch locking continuation does (*Continuation
coordinates*). The outer select projects payload and revision evidence from `t0`,
orders by the Continuation Order over `t0`, carries no predicate, cap, or offset
of its own, and ends with the dialect's shared-row-lock suffix:

```sql
select t0.id, t0.owner, t0.balance, t0.version from
  (select t0.id from px.account t0 where t0.owner = ? order by t0.id asc limit ? offset ?) p
  join px.account t0 on p.id = t0.id
order by t0.id asc for share of t0                     -- MariaDB: … lock in share mode
```

The candidate relation restarts rule 1's alias sequence, as a wrapped union's
branches do. It returns no state the page publishes, and the predicate is not
re-applied outside it. The form is one statement and one atomic shared-lock
acquisition covering exactly the delivered roots and the lookahead. The key rules
of the two-branch form carry over: a temporal key includes every physical edge
component, a table-per-hierarchy or single-concrete read joins its shared or
concrete Table's complete key, an encoded key compares the base key through the
same lossless projection, and a variant-partitioned read's tag-filtered branches
and the window both sit inside the candidate relation. A table-per-concrete-subtype
union has one base Table per branch, so its candidate relation is joined back by
each branch in turn (*Locking union read*).

A locking page's binds follow its text: any outer projection binds first, then the
candidate relation's predicate and temporal binds, its ordering path binds, the
requested count, and the offset, then the identity join's encoded key binds, then
the outer ordering's path binds.

## Relationship predicates

A quantifier over a to-many relationship lowers to a **correlated `EXISTS`
sub-select**, so a to-many traversal never multiplies the queried entity's rows.
The correlated alias is the next alias after the enclosing ones; the correlation
predicate joins the related entity's foreign-key column to the queried entity's
key column, derived from the relationship's `join`. The `where`, its relative paths
resolved against the related entity, is appended with `and`:

```text
any(Order.items, eq(sku, 'A-100'))
  → select t0.id, t0.name, t0.sku, t0.qty, t0.price, t0.active, t0.ordered_on from orders t0
    where exists (select 1 from order_item t1 where t1.order_id = t0.id and t1.sku = ?)

none(Order.items)
  → select t0.id, t0.name, t0.sku, t0.qty, t0.price, t0.active, t0.ordered_on from orders t0
    where not exists (select 1 from order_item t1 where t1.order_id = t0.id)
```

`all` searches for a counterexample and negates its existence: an element where
the **complete** `where` is not true — false or unknown — fails the quantifier, so
the truth test wraps the whole predicate, never a leaf:
`not exists (select 1 from child t1 where <correlation> and not (<where>) is true)`.
A bare quantifier carries no interior beyond the correlation (and the target's
own tag and temporal terms).

A relationship match (`exists` / `notExists` of a to-one relationship with a
`where`) lowers as `any` / `none` do: its complete `where`, resolved against the
target, follows the candidate correlation, and a polymorphic target's branches
are the grouped `or` of one `exists` each, which `notExists` negates whole. Only
a target another demand already joins is matched through that join instead
(*Shared to-one joins*):

```text
exists(OrderItem.order, eq(name, 'Ada'))
  → select t0.id, t0.order_id, t0.sku, t0.quantity, t0.shipped_on from order_item t0
    where exists (select 1 from orders t1 where t1.id = t0.order_id and t1.name = ?)
```

The independent `then.referenceSql` oracle for a relationship predicate is the
naive `id in (select fk from child where <where>)` subquery form — a different
formulation that must return the same rows (`m-case-format`).

### Single-valued traversal

An operation reading through a to-one navigation either reads a **shared join** of a
target proven to reach at most one row, or lowers to a **correlated scalar
subquery** over the target's candidates.

#### Shared to-one joins

A navigation is **proven unique** when it reads exactly one physical candidate table — a
standalone target, a table-per-hierarchy family, or a table-per-concrete-subtype
family with one effective concrete — and either

- the strict equalities of its correlation and its temporal perspective fix every
  Column of one of that table's unique keys (`m-storage-layout` *Physical
  indices*), an axis at **latest** fixing its end `to = ?` (infinity); or
- its correlation fixes the target family's logical primary key and its temporal
  perspective selects one coordinate on every As-Of Axis the target declares:
  **latest**, or **at** one finite instant, lowered to the containment pair
  `from <= ? and to > ?`.

Strict equality matches no `NULL`, so a nullable unique Column qualifies. The
perspective is the one propagated to the navigation (`m-navigate`), not the
read's own temporal selection. Declared cardinality, an authored field condition, and
operand-local subtype selection prove nothing, and one concrete table's unique key
proves nothing about another's rows. The second proof rests on the full-history
non-overlap invariant (`m-temporal-write` *Milestones of one object never
overlap*), which a join trusts rather than checks: over storage that breaks it, a
join may supply one row per overlapping milestone where the scalar form would
fail.

At a lexical scope's own row — the queried Entity, one branch of a
table-per-concrete-subtype union, one partition of a table-per-hierarchy read, or
the candidate of a correlated `exists` that tests a relationship match's or a
relationship quantifier's operand — a field operation, a presence test, a
path-targeted `narrow`, or a quantifier over a collection reached only through
proven navigations reads them as `left join`s following that row's own table:

```text
eq(OrderStatus.orderItem.order.name, 'Ada')
  → … from order_status t0
      left join order_item t1 on t1.id = t0.order_item_id
      left join orders t2 on t2.id = t1.order_id
      where t2.name = ?
```

A join's `on` is its correlation, then its visibility terms, then its target's tag
guard. Joins appear in the order their occurrences are first demanded, each after
the join it is reached from, so they take their aliases (rule 1) and push their
binds before anything in the `where`. Every demand reaching the same
**occurrence** — the same relationship direction from the same source, with the
same target family and visibility, in the same lexical scope — reads the same
join, so repeated fields and the common prefixes of paths of several navigations share it;
another relationship to the same Entity, or an operand's own scope, opens its own.
A `left join` keeps every row and supplies `NULL` for a missing target, so a field
read past any missing navigation is unknown and a null check over it is true, exactly as
the scalar form answers, and a proven navigation never multiplies the rows it is joined
to.

A presence test or relationship match reached through proven navigations tests its own
target at the joined prefix, without the scalar form's `coalesce`: a missing
prefix correlates nothing, so the presence or match is false (`… left join
basket_owner t1 on t1.id = t0.owner_id where not exists (select 1 from
basket_owner t2 where t2.id = t1.manager_id and t2.name = ?)`). Where a field
operation already joins the presence's own target, presence reads that join's
first physical primary-key Column, which a present target never holds null —
`not t1.id is null`, and `t1.id is null` for absence:

```text
and(exists(OrderItem.order), eq(OrderItem.order.name, 'Ada'))
  → … from order_item t0 left join orders t1 on t1.id = t0.order_id
      where not t1.id is null and t1.name = ?
```

A match then tests its complete `where` for truth beneath that presence,
`case when t1.id is null then false else (<where>) is true end`, which
`notExists` negates whole: a present target whose `where` is unknown does not
match. Presence or matching alone opens no join for its own target.

A path-targeted `narrow` of a joined target tests the join's presence and its own
subtype selection — the tag test under table-per-hierarchy — as one grouped term,
`(not t1.id is null and t1.kind = ?)`, so a missing or unselected target is false.
With an operand it keeps a selected target's unknown, without the scalar form's
envelope: `case when not t1.id is null and t1.kind = ? then <operand> else false
end`.

A quantifier over a collection a joined target holds is evaluated at that target.
Over a related Entity collection it is the quantifier's own correlated `exists`
(*Relationship predicates*), correlated to the joined row; a missing target
correlates no element, so the empty collection's answer stands. A scalar
collection or a `many` Value Object is held in the target's row itself, so the
scope reads it from that target's **owner results**: a derived relation that
reads the target's Table again, one row per stored row, projecting every Column
of its physical primary key in key order and then each quantifier the scope
reaches there, evaluated over that row exactly as over a queried row (*Scalar
collection quantifiers*, *Quantifiers over a many value object*). Each quantifier
takes its own result Column, `q0`, `q1`, … in first-demand order, skipping any
name a key Column spells, so separate quantifiers keep separate answers and
`and(any(p), any(q))` may be answered by two elements where `any(and(p, q))`
needs one. The relation is `left join`ed on the complete physical key after
every join of the scope, one per joined target in the order its collections are
first quantified, and aliased `r0`, `r1`, …, a sequence of its own beside rule
1's table aliases; its table's alias follows the aliases its select list
declares. A quantifier reads `coalesce(r0.q0, <default>)`, defaulting to the
absent target's answer — `false` for `any`, `true` for `none` and `all`:

```text
and(any(Basket.owner.tags, startsWith(n)), any(Basket.owner.tags, endsWith(p)))
  → … from basket t0
      left join basket_owner t1 on t1.id = t0.owner_id
      left join (select t4.id,
                   exists (select 1 from jsonb_array_elements(<arr over t4.tags>) t2
                           where <t2 element> like ?) q0,
                   exists (select 1 from jsonb_array_elements(<arr over t4.tags>) t3
                           where <t3 element> like ?) q1
                 from basket_owner t4) r0 on r0.id = t1.id
      where coalesce(r0.q0, false) and coalesce(r0.q1, false)
```

A term of a scope's `where` may be evaluated over joined target rows that no row
of the scope reaches, and owner results read every row of their table. So a
comparison, range, or membership test of a document-resident member whose
comparison casts to its declared type (`m-dialect`) does not read a joined row:
that conversion can fail on stored text the scalar form's candidate test
excludes. A match, a `narrow`, or a quantifier tested over a joined row or in
owner results likewise does not when its operand holds such a conversion — for a
quantifier, over any element, a scalar element's projection included — or reads
beyond its target's own row or element: through a further navigation, a quantifier, a
`narrow` with an operand, or another match.

Such a demand, and one crossing a navigation that is not proven unique, shares the
proven navigations it starts with — every navigation but its last where all are proven — and
continues from the last of them through **confined** correlated scalar
subqueries (*Correlated scalar subqueries*). The first of them repeats, after its
own candidate terms, the `on` terms of each join it is reached through, in join
order, so its candidates are those of the joined row the scope's row reaches and
its select list evaluates exactly what the unshared scalar form evaluates,
wherever the database evaluates the term:

```text
eq(Ticket.parking.vehicle.dealer.name, 'Nordic')
  → … from traversal_ticket t0
      left join traversal_parking t1 on t1.id = t0.parking_id
      where (select (select t2.name from traversal_dealer t2 where t2.id = t3.dealer_id)
             from traversal_bike t3 where t3.id = t1.vehicle_id and t1.id = t0.parking_id
             union all
             select (select t4.name from traversal_dealer t4 where t4.id = t5.dealer_id)
             from traversal_car t5 where t5.id = t1.vehicle_id and t1.id = t0.parking_id) = ?
```

A readless predicate write (`m-predicate-write`) has no `from` of its own to join.
Where a demand of its predicate reads a shared join at the target's own row, the
write instead **selects its keys**: a read of the target's Table, aliased `t0`,
projecting every Column of its physical primary key in key order, followed by
the joins and `where` a read of the same predicate renders — every demand
planned, placed, and guarded as there — and the write tests its own key's
membership in it, the key a parenthesized row where it has several Columns.
The selection follows the `set` assignments, so its binds follow theirs:

```text
amend(OrderItem, sku = 'Z') where not(and(exists(OrderItem.order), eq(OrderItem.order.name, 'Ada')))
  → update order_item set sku = ? where id in (select t0.id from order_item t0
      left join orders t1 on t1.id = t0.order_id where not (not t1.id is null and t1.name = ?))
```

A readless write whose demands share nothing keeps its predicate in place,
unaliased, as the `where` of its `update` or `delete`.

Every other demand keeps its scalar form: one left with no proven navigation to share,
a quantifier over a relationship with no candidate, which answers inside its
navigations, every demand of a path-targeted `narrow`'s operand, which its target's
joined row or subquery evaluates, and every demand of a readless write's
predicate rendered in place, those of a match's or quantifier's operand
included. A locking read keeps its scalar forms on a dialect whose shared-row
lock cannot be limited to the root alias (`m-dialect`).

#### Correlated scalar subqueries

An operation reading through a navigation that is not shared lowers to a **correlated
scalar subquery** over the target, specific to that operation: a field's
comparison selects the field (`(select t1.name from orders t1 where t1.id =
t0.order_id) = ?`), a presence test is a correlated `exists` (bare presence is not
a value dereference and asserts nothing about cardinality), a relationship match
is that `exists` with its complete `where` beside the candidate correlation, as a
quantifier's is (*Relationship predicates*), a quantifier over a
collection the target holds selects the quantifier's Boolean, and a
path-targeted `narrow` selects its subtype test. Each further navigation nests another
scalar subquery inside the one before it, its select list read through the inner
navigation, whether or not that navigation is proven: a subquery the database evaluates once per
row joins nothing of its own, nor does a correlated `exists` nested inside it.
A readless write rendering its predicate in place reaches past a navigation that is not
proven so:

```text
eq(Parking.vehicle.dealer.name, 'Nordic')
  → … where (select (select t1.name from traversal_dealer t1 where t1.id = t2.dealer_id)
             from traversal_bike t2 where t2.id = vehicle_id
             union all
             select (select t3.name from traversal_dealer t3 where t3.id = t4.dealer_id)
             from traversal_car t4 where t4.id = vehicle_id) = ?
```

Aliases follow **source order** (rule 1): the inner navigation's sub-select precedes the
outer navigation's `from` in the statement text, so it takes the lower alias.

The scalar subquery is the cardinality assertion: it evaluates **every declared
candidate** of the target at the propagated temporal coordinates (`m-navigate`),
so zero candidates yield SQL `NULL`, one yields its value, and several fail the
statement (Postgres SQLSTATE `21000`, MariaDB errno `1242`) through the execution
error route. A **polymorphic** target reads its effective concrete set:
table-per-hierarchy one shared table, table-per-concrete-subtype every concrete
table, the branches joined by `union all` inside the one subquery
(`(select t1.maker from traversal_bike t1 where t1.id = t0.vehicle_id union all
select t2.maker from traversal_car t2 where t2.id = t0.vehicle_id)`), each branch
its own source-ordered alias. An authored subtype selection or field condition is
evaluated over those candidates, never used to drop one. A **confined** subquery
(*Shared to-one joins*) appends the join terms it repeats after each branch's
candidate terms.

Where a navigation's result is Boolean, the subquery's absence default is the empty
collection's or the absent target's answer, applied with `coalesce`: `any` and
presence default to `false`, `none` and `all` to `true`, a bare subtype test to
`false`. A field read through a navigation has no default — absence stays unknown.

A relationship whose target's effective concrete set is empty (`m-inheritance`
lets a model compose a family partially) has no candidate table to read, so it
lowers to its absent answer at that navigation: its `any` and presence to `1 = 0`, its
`none`, `all`, and `notExists` to `1 = 1`, a Boolean read past it to that navigation's
default, and a field operation past it to unknown — except a null check, which
sees the missing value (`isNull` is `1 = 1`, `isNotNull` `1 = 0`). Every navigation
before it is still evaluated, selecting that answer from each of its candidates
with the answer as its absence default, so a preceding navigation still asserts its
cardinality. The unknown is a Boolean-typed null (Postgres
`cast(null as boolean)`), because an untyped `null` a scalar subquery selects
is text.

**Path-targeted narrowing.** A bare `narrow` with a `path` whose target is not
joined selects the reached target's subtype membership: under table-per-hierarchy
its tag test (`coalesce((select t1.kind = ? from traversal_pet t1 where t1.id =
t0.pet_id), false)`), under table-per-concrete-subtype one constant per branch —
`true` for a selected concrete's table, `false` for every other — joined by `union
all`, so a nonselected branch still contributes its candidate. With an operand the
node must keep a selected target's unknown apart from an absent target's false, so
Postgres carries the result in `m-dialect`'s **Boolean result envelope**: each
branch selects `array [ case when <selected> then <operand> else false end ]`, the
navigation defaults to `array [ false ]`, and the element is extracted once, after the
outermost navigation.

### Polymorphic relationship quantifiers

When a to-many relationship's target is a **polymorphic position** (`m-inheritance`
— an abstract root or abstract subtype), the quantifier's sub-select ranges over the
target's **effective concrete-subtype set**. The shape depends on the strategy:

- **`table-per-hierarchy`** — one shared child table, so the navigation is a **single**
  correlated `EXISTS` with the **interior tag predicate** over the effective set,
  appended after the correlation predicate. An abstract-**root** target spans the
  whole shared table and injects **no** tag predicate, so a candidate whose stored
  tag no composed subtype carries takes part in the predicate's answer; a
  predicate materializes no candidate and so classifies none. An abstract-**subtype**
  target injects `t1.kind in (?, …)` (or `t1.kind = ?` for one concrete), in the
  family's canonical alphabetical order (`m-inheritance`), excluding sibling
  branches:

  ```text
  any(Person.pets)  # Pet -> {Cat, Dog}, a proper subset of the animal table
    → select … from person t0
      where exists (select 1 from animal t1
                    where t1.owner_id = t0.id and t1.kind in (?, ?))
      binds: ['cat', 'dog']
  ```

- **`table-per-concrete-subtype`** — each concrete subtype has its own table, so
  the navigation is a **grouped `OR` of one correlated `EXISTS` per effective concrete
  subtype**, in the family's canonical **alphabetical order** (`m-inheritance`; a
  single concrete is one ungrouped `EXISTS`):

  ```text
  any(Folder.documents)  # Document -> {Invoice, Memo, Receipt}
    → select … from folder t0
      where (exists (select 1 from invoice t1 where t1.folder_id = t0.id)
          or exists (select 1 from memo    t2 where t2.folder_id = t0.id)
          or exists (select 1 from receipt t3 where t3.folder_id = t0.id))
  ```

An `any` or `none` whose `where` narrows the element may open only the branches the
selection reaches. `all` never drops a branch: its counterexample may live in any
of them, so every branch is searched and `not (… or …)` negates the group.

## Deep fetch — one statement per navigation

Includes does **not** emit a single joined statement. It emits the **root
query** followed by **one `IN`-keyed statement per distinct navigation**
across the declared paths. Each child level selects the related rows whose
foreign key is `in` the **distinct parent keys gathered from the previous
level** — so the Database Call count is `1 + L` for `L` distinct navigations,
never one query per parent (N+1 elimination):

```text
objectQuery(Order, all, includes = [ { segments: [{ rel: Order.items }] },
                                { segments: [{ rel: Order.items }, { rel: OrderItem.statuses }] } ])
  level 0 (root)  : select t0.id, t0.name, t0.sku, t0.qty, t0.price, t0.active, t0.ordered_on from orders t0
  level 1 (items) : select t0.id, t0.order_id, t0.sku, t0.quantity, t0.shipped_on from order_item t0
                    where t0.order_id in (?, ?)          -- distinct Order.id values
  level 2 (statuses):
                    select t0.id, t0.order_id, t0.order_item_id, t0.code from order_status t0
                    where t0.order_item_id in (?, ?, ?)  -- distinct OrderItem.id values
```

This is the **1 → N → N** shape that resolves in exactly **3 statements**, not
`1 + N + N`. Each child level is **instance-form** (*Read projection*), so it projects
the child entity's full scalar set; this **subsumes** the join key columns the harness
needs to fan results back to their parents (the FK that correlates to the parent, and
the child's own key when it is itself a parent of a deeper level).

A **path-root guard** (`m-object-query`'s `appliesTo` beside `segments`) emits
**no statement and no clause of its own**. It restricts which already-fetched root
rows a path's first level gathers its keys from, so it is observable only in that
level's `IN` list — which carries the guarded roots' keys alone — and, through it,
in the rows that level returns. The root query itself is unchanged, because the
guard does not change the read's own result set (`m-inheritance`), and a level
beneath a guarded one carries no guard term either: its parents are already the
guarded branch's rows.

```text
# target: Animal (Dog 1 -> owner 10, Dog 2 -> owner 11, Cat 3 -> owner 10,
# WildBoar 4 -> owner 12), one path guarded to the Dogs:
objectQuery(Animal, all, includes = [ { appliesTo: [Dog],
                                   segments: [{ rel: Animal.owner }] } ])
  level 0 (root)  : select t0.id, t0.kind, t0.name, t0.owner_id, t0.license_id,
                    t0.indoor, t0.bark_volume, t0.tusk_length from animal t0
  level 1 (owner) : select t0.id, t0.name from person t0 where t0.id in (?, ?)
                    -- the DOG rows' distinct owner_id values, never the Cat's or the WildBoar's
```

A **polymorphic** navigation (relationship target abstract, optionally narrowed by a
segment's `narrowTo`, `m-object-query` / `m-read-planning`) stays **one statement
per level**. Under
`table-per-hierarchy` the child level is the shared-table `IN` read with the
effective set's tag predicate appended after the `IN` list (`… where t0.owner_id in
(?, …) and t0.kind in (?, …)`); a polymorphic view projects the raw tag column so
`_type` can be materialized, a single-concrete narrowed view projects only
that concrete's columns. Only an authored narrowing that resolves to one concrete
subtype makes that subtype the child level's target. An unnarrowed navigation keeps its
declared target even when its effective set holds a single composed concrete: an
abstract-root target still injects no tag predicate and projects the raw tag
column, so the child level admits and classifies exactly the rows a root read of
that target would. Under `table-per-concrete-subtype` the child level is a
single **`union all`** statement whose branches — one per effective concrete
subtype in canonical alphabetical order (`m-inheritance`) — share the **same**
parent-id `IN` list (the stable superset projection + per-branch `family_variant`
literal of the abstract-read lowering below); the navigation remains one statement,
preserving `1 + L`. A navigation over a relationship declaring `orderBy` applies the
declared keys as *Ordered or limited abstract read* applies Sort Keys: it wraps
that union as the derived table `u` and orders against the union's result aliases,
with the gathered keys and any as-of fragment staying inside each branch. A navigation
whose target position has no concrete subtype issues none (*Inheritance — a position
with no concrete subtype*), and neither does a back-reference level, narrowed or not
(`m-read-planning`).

## Temporal predicates and write sequences

### As-of read predicates

An `asOf` / defaulted as-of pin lowers to an **auto-injected** interval predicate
(the user never writes it). For the Transaction-Time dimension pinned to
coordinate `d`, with the exclusive `[in_z, out_z)` closure:

| Pin | Canonical predicate fragment | Binds |
|---|---|---|
| Latest | `t0.out_z = ?` | `[infinity]` |
| finite instant `d` | `t0.in_z <= ? and t0.out_z > ?` | `[d, d]` |

The open bound is the dialect's native infinity (`m-dialect`) — for Postgres the
literal `infinity`, carried as a `?` bind exactly like every other literal
(rule 4), so the current-row golden SQL is `… where t0.out_z = ?` with
`binds: [infinity]`. The injected term composes with a user predicate via `and`
and is appended **after** it (binds read user-first, then the as-of bind):

```yaml
# eq(Balance.acctNum,'A') with transaction-time: asOf(latest) lowers to the entry:
- sql:
    postgres: select t0.bal_id, t0.val from balance t0 where t0.acct_num = ? and t0.out_z = ?
  binds: ['A', infinity]
```

A `history` selection injects **no** as-of predicate for its dimension — it
returns every milestone — so its golden SQL is just the user predicate; its
projection **includes** the interval columns automatically — they are declared
attributes in the layout's Temporal tier — so the caller sees each milestone's
bounds (the current row's `out_z` reads back as `infinity`).

An `asOfRange(start, end)` selection reads the dimension as **edge points**
rather than a single pin: it returns every milestone whose `[in_z, out_z)`
interval **overlaps** the half-open window `[from, to)`. The canonical overlap
predicate compares the milestone's start to the window **end** and the
milestone's end to the window **start**, so the two binds are the window bounds
in `[to, from]` order:

| Read | Canonical predicate fragment | Binds |
|---|---|---|
| `asOfRange(from, to)` | `t0.in_z < ? and t0.out_z > ?` | `[to, from]` |

Unlike a single `asOf` pin (one milestone per key) or `history` (no predicate at
all), the range can return **several** milestones per key — every one the window
straddles — while still excluding milestones that closed before, or opened
after, it.

The independent `then.referenceSql` oracle for a temporal read spells the infinity /
instant literals inline (`out_z = 'infinity'::timestamptz`) — a different
formulation the harness asserts returns the same rows (`m-case-format`).

### Milestone-chaining write sequences

A Transaction-Time-Only write is an **ordered DML sequence**, not a single
statement. Let `txInstant` be the finite Transaction-Time instant supplied by the
Database Root's Clock Strategy. The canonical Postgres DML:

| Mutation | Golden DML |
|---|---|
| **insert** | `insert into balance(cols…) values (?, …, ?)` with `in_z = txInstant`, `out_z = infinity` |
| **amend** (close) | `update balance set out_z = ? where bal_id = ? and out_z = ?` — binds `[txInstant, pk, infinity]` |
| **amend** (chain) | `insert into balance(cols…) values (?, …, ?)` — new current row, `in_z = txInstant`, `out_z = infinity` |
| **terminate** | the close `update` only (no insert) |

> **The canonical `insert` form has no space before the column list** —
> `insert into balance(bal_id, …)`, not `insert into balance (bal_id, …)`. That
> is the fixed point of the `m-sql` normalizer (it renders an identifier
> immediately followed by `(` tight, as it does function names), so golden DML is
> stored that way and passes the layer-3 idempotence check.

The close `update` is keyed by the **current-row predicate** (`pk and
out_z = ?` / `infinity`), so only the open milestone is closed. The harness
**applies** this DML in order to an empty table and asserts the resulting
`then.tableState` — including the `out_z = infinity` current row — so the
chaining contract is proven against real data, not merely asserted. The full
milestone-write semantics are `m-temporal-write`.

**Optimistic-mode close (`m-concurrency` × `m-temporal-write`).** In optimistic mode the
close `update` gains an `and in_z = ?` gate on the observed `txStart` — the
version analogue for a temporal entity (`m-concurrency`, `m-concurrency -->
m-temporal-read`):

| Mutation | Golden DML | Binds |
|---|---|---|
| **close** (optimistic) | `update balance set out_z = ? where bal_id = ? and out_z = ? and in_z = ?` | `[txInstant, pk, infinity, observedTxStart]` |

The locking-mode close keeps the ungated form above (`… where bal_id = ? and
out_z = ?`). A close **MUST** affect exactly one row; a zero-row close is a
conflict (optimistic) or a stale/consistency error (locking), never silent
(`m-temporal-write`; `m-unit-work` *Affected-row enforcement*). Each close, guard, revision, and removal
stays its own step with that expectation; where a Write Group holds several
alike (`m-unit-work` *Write Group formation*), a dialect with array parameters
applies them as one grouped effect (*Grouped effects*, below), each still enforced
against its own source ordinal's count.

### Bitemporal as-of reads (both axes)

A Bitemporal Entity is pinned on both dimensions by one `asOf` selection each;
each dimension lowers to its own injected fragment (Latest equality or finite
containment), composed with `and`. Injection follows the declared axis rank —
Valid Time first, then Transaction Time — so binds follow the same order:

| Both-axis read | Golden predicate | Binds |
|---|---|---|
| Valid-Time Latest, Transaction-Time Latest | `t0.thru_z = ? and t0.out_z = ?` | `[infinity, infinity]` |
| Valid-Time finite `v`, Transaction-Time Latest | `t0.from_z <= ? and t0.thru_z > ? and t0.out_z = ?` | `[v, v, infinity]` |
| Valid-Time finite `v`, Transaction-Time finite `t` | `t0.from_z <= ? and t0.thru_z > ? and t0.in_z <= ? and t0.out_z > ?` | `[v, v, t, t]` |

### Bitemporal write sequences — the rectangle split

A Bitemporal write that bounds a change to a Valid-Time window is an ordered DML
sequence over both dimensions. Let `txInstant` be the Database Root-supplied
Transaction-Time instant and `[vf, until)` the Valid-Time window. The canonical
Postgres DML:

| Mutation | Golden DML |
|---|---|
| **insertUntil** | one `insert into position(cols…) values (?, …, ?)` with Valid Time `[vf, until)` and Transaction Time `[txInstant, infinity)` |
| **amendUntil** (inactivate) | `update position set out_z = ? where pos_id = ? and thru_z = ? and out_z = ?` — binds `[txInstant, pk, observedValidEnd, infinity]` (closes Transaction Time of the addressed rectangle) |
| **amendUntil** (head / middle / tail) | one `insert into position(cols…) select * from unnest(cast(? as bigint[]), …)` at Transaction Time `[txInstant, infinity)`, one array per Column (*Batched insert / update*) — `head` Valid Time `[from_z, vf)` old value, `middle` Valid Time `[vf, until)` new value, `tail` Valid Time `[until, infinity)` old value, one row each (*Requested ranges*) |
| **terminateUntil** | the inactivate `update` + one `insert` of the `head` and `tail` rows only (**no** `middle`) |

The inactivate `update` **addresses** the one rectangle it closes: the primary key
plus one exclusive upper bound **per As-Of Axis** — the observed rectangle's own
`thru_z`, then the invariant `out_z` / `infinity` that keeps the close on a row
current on Transaction Time. The key and `out_z` alone would be ambiguous, because
one key may hold several disjoint Valid-Time rectangles current at the same
Transaction Time. The new rows are inserted **after** it.

The harness **applies** this DML in order to an
empty table and asserts the resulting `then.tableState` — the inactivated
original (`out_z` finite) plus the `head` / `middle` / `tail` rectangles current
on Transaction Time (`out_z = infinity`) — so the rectangle split is proven against real
data, not merely asserted. The same multi-row physical primary key (domain key
plus each dimension's end column, `m-descriptor`) makes the chained rectangles
admissible. The full rectangle-split semantics are `m-temporal-write`.

**Plain (unbounded) writes.** Alongside the bounded `*Until` templates, the plain
(unbounded) `insert` / `amend` / `terminate` govern a value from an effective
Valid-Time instant `V` **through infinity** — the degenerate rectangle splits with no
`until` (`m-temporal-write`). Plain `insert` is a **single** fully-current `INSERT`;
plain `amend` is the inactivate `update` plus a `head` **and** a new `tail`; plain
`terminate` is the inactivate `update` plus a **single `head`** (no tail):

| Mutation | Golden DML | Binds |
|---|---|---|
| **insert** (plain) | `insert into position(cols…) values (?, …, ?)` — fully-current row, Valid Time `[V, infinity)`, Transaction Time `[txInstant, infinity)` | `[…row…, V, infinity, txInstant, infinity]` |
| **amend** (inactivate) | `update position set out_z = ? where pos_id = ? and thru_z = ? and out_z = ?` | `[txInstant, pk, observedValidEnd, infinity]` |
| **amend** (head + new tail) | `insert into position(cols…) select * from unnest(cast(? as bigint[]), …)`, one array per Column (*Batched insert / update*) — `head` old value, Valid Time `[from_z, V)`, then new `tail` new value, Valid Time `[V, infinity)`, both at Transaction Time `[txInstant, infinity)` | `[…[head, tail] per Column…, [from_z, V], [V, infinity], [txInstant, txInstant], [infinity, infinity]]` |
| **terminate** (inactivate) | `update position set out_z = ? where pos_id = ? and thru_z = ? and out_z = ?` | `[txInstant, pk, observedValidEnd, infinity]` |
| **terminate** (head) | `insert into position(cols…) values (?, …, ?)` — old value, Valid Time `[from_z, V)`, Transaction Time `[txInstant, infinity)` | `[…row…, from_z, V, txInstant, infinity]` |

Plain `insert` opens a fully-current rectangle (`thru_z = out_z = infinity`) with
**no** inactivation and no prior row to close — the `until = infinity`
degenerate of `insertUntil`, sharing that template's `INSERT` shape (so the optimistic
inactivation gate below does not apply to it). Plain `amend` is **two** statements
(inactivate + one `insert` of `head` and new `tail`) and plain `terminate` is
**two** (inactivate + `head`); neither chains a `middle` or an old-`tail`, so a plain `amend` runs the new
value unbounded to infinity and a plain `terminate` leaves `[V, infinity)` covered by
no current-on-Transaction-Time row. The inactivate `update` for both addresses its
rectangle exactly as the `*Until` inactivate above does, so the optimistic gate below
applies to it verbatim.

**Optimistic-mode inactivation (`m-concurrency` × `m-temporal-write`).** The address above
is what the inactivate `update` renders in **both** modes; optimistic mode only
**appends** the observed-`txStart` gate, and that gate binds last:

| Mutation | Golden DML | Binds |
|---|---|---|
| **inactivate** (optimistic) | `update position set out_z = ? where pos_id = ? and thru_z = ? and out_z = ? and in_z = ?` | `[txInstant, pk, observedValidEnd, infinity, observedTxStart]` |

`observedValidEnd` is the observed rectangle's own exclusive Valid-Time end and is
**finite** whenever that rectangle is bounded; only `out_z` is invariantly `infinity`.
The chained `head` / `middle` / `tail` rows stay ungated `INSERT`s at the fresh
`in_z`. A zero-row inactivation is a conflict (optimistic) or a stale error
(locking), never silent.

### Rows the attempt opened — in-place revision and removal

A later write of one attempt against a current row that attempt itself opened
revises or removes that row rather than closing it (`m-unit-work` *Rows the
attempt opened*). Both statements address the row by the same Milestone Target a
close renders and take the same optimistic gate, bound last; a revision assigns
the changed members — and a moved Valid-Time start — in Table Layout order, and
never an axis end or the Transaction-Time start:

| Step | Golden DML | Binds |
|---|---|---|
| **revision** (Transaction-Time-Only) | `update balance set val = ? where bal_id = ? and out_z = ?` | `[value, pk, infinity]` |
| **revision** (Bitemporal suffix) | `update position set val = ?, from_z = ? where pos_id = ? and thru_z = ? and out_z = ?` | `[value, V, pk, observedValidEnd, infinity]` |
| **removal** | `delete from position where pos_id = ? and thru_z = ? and out_z = ?` | `[pk, observedValidEnd, infinity]` |

Under Relational Document Layout a revision patches the Structured Column at the
assigned members exactly as a Non-Temporal update does. Each statement **MUST**
affect exactly one row, with the same shortfall classification as a close.

### Requested ranges — coverage read and statement order

An observed write whose requested extent reaches current rectangles no read of
it observed (`m-temporal-write` *Observed writes span their requested extent*)
reads those rectangles inside its flush, as a row acquisition of the object's
current coverage overlapping the part of its extent no row the unit already holds
covers. One statement selects the object's current milestones that overlap any of
its uncovered parts.

A Bitemporal object's uncovered parts are Valid-Time intervals, disjoint and never
adjacent, each bounded by its own endpoints. A Transaction-Time-Only object has no
Valid Time: its one part is its current row, uncovered unless a row the unit holds
is it. A statement names a bounded number of parts, so many parts take several
such reads, all before the range binds. The bound is the implementation's,
within the dialect's bind limit (`m-dialect` *Bind parameter limit*). A row
overlapping a part is read whole however little of it the part reaches, and a row two statements both return is
one row. Its projection is the predecessor projection (*Result form*), the
Structured Column included under Relational Document Layout, and under Locking
it carries the read-lock suffix below. The read belongs to the write step: it is
counted in that step's Database Calls, once per statement however many objects
it names, and a case authors no golden for it (`m-case-format`).

The writes of one acquisition span (`m-unit-work` *Shared coverage
acquisition*) share these reads. One statement names several objects' parts,
each object's key beside its own parts, and the bound counts the parts of every
object it names: one per Valid-Time interval, and one per Transaction-Time-Only
current row.

Parts are packed in the span's write order, a Bitemporal object's in Valid-Time
order, and a Bitemporal object's parts that do not fit continue in the next
statement; a current row is never split. A row belongs to the object its own
stored key names, wherever it stands in the result. The span's reads interleave
with its writes' statements: before each coverage read, every leading write of
the span with no part left unread binds and runs its statements below, so no
coverage read is issued while the span's next write could execute.

A Transaction-Time-Only statement selects each object's current row by its key:
equality for one object, and the key membership of *Batched insert / update* for
several, which binds one array where the dialect binds arrays, so its text does
not grow with the number of objects. A Bitemporal statement keys each object
beside the overlap of its own intervals.

| Objects | Transaction-Time-Only coverage read |
|---|---|
| One | `select t0.bal_id, t0.acct_num, t0.val, t0.in_z, t0.out_z from px.balance t0 where t0.bal_id = ? and t0.out_z = ?` |
| Several (array) | `… from px.balance t0 where t0.bal_id = any(cast(? as bigint[])) and t0.out_z = ?` |
| Several (no array) | `… from px.balance t0 where t0.bal_id in (?, ?) and t0.out_z = ?` |

| Objects | Bitemporal coverage read |
|---|---|
| One | `… from px.position t0 where t0.pos_id = ? and ((t0.thru_z > ? and t0.from_z < ?) or t0.thru_z > ?) and t0.out_z = ?` |
| Several | `… from px.position t0 where ((t0.pos_id = ? and t0.thru_z > ? and t0.from_z < ?) or (t0.pos_id = ? and t0.thru_z > ?)) and t0.out_z = ?` |

Under Locking each carries the read-lock suffix below.

Once a range's rectangles are known, every rectangle's inactivation,
revision, or removal is emitted before any successor is inserted — rectangles in
Valid-Time order, each revision after every inactivation and removal
(`m-temporal-write` *Predecessor Expansion*), each rectangle's successors in
Valid-Time order — so a lost condition fails before the range writes anything
new. A row merged from several
successors or gaps of identical stored state (`m-temporal-write` *Merging
produced successors*) is one insert, emitted where the first of them would have
been.

Each successor and gap row remains its own Planned Step; the statements that
carry them are physical realization. Contiguous openings of one Entity that
name the same members share one multi-row insert
of the *Batched insert / update* form below, one row per opening in the order
above (`m-execution` *Flush execution*). Such a statement succeeds or fails as
a whole, and its error is the statement's own rather than any one opening's.

A rectangle the write leaves unchanged (`m-temporal-write` *Unchanged milestones*) is
neither inactivated nor reopened. Under Optimistic, where the dialect's write
count includes unchanged rows (`m-dialect`), its place in that order is taken by
a guard on its own address, gated on its observed `in_z` — or, for the rectangle
holding a target write's start, on the caller's stated `ifTxStart`:

| Target | Guard | Binds |
|---|---|---|
| Bitemporal | `update position set in_z = in_z where pos_id = ? and thru_z = ? and out_z = ? and in_z = ?` | `[pk, validEnd, infinity, observedTxStart]` |
| Transaction-Time-Only | `update balance set in_z = in_z where bal_id = ? and out_z = ? and in_z = ?` | `[pk, infinity, observedTxStart]` |

A table-per-hierarchy subtype's tag guard follows the key, as in an
inactivation. Under Locking, and for a rectangle the attempt opened, nothing is
emitted for an unchanged rectangle.

A target temporal write (`m-temporal-write` *Target writes span
their requested extent*) observed nothing, so under Optimistic its coverage read
starts at its own `validFrom`; a Transaction-Time-Only one reads its current row,
unless it needs none of that row's cells beyond the key and `in_z` its caller
states — a termination — when it reads nothing and its close, gated on the stated
`ifTxStart`, is planned with the flush's other planned writes (`m-temporal-write`
*A target write*). Separate operations over
disjoint windows pending together read their enclosing window, from the earliest
window's start to the latest's end. Under Locking the rows the writes' submissions
acquired are held already where still current (`m-unit-work` *Retained starting
rows*), and only the enclosing window's parts they leave are read — nothing at all
where they cover it, as a Transaction-Time-Only object's acquired current row
always does. The
rectangles holding callers' starts are inactivated, revised, removed, or
guarded first, in the order the callers stated them, then the others in
Valid-Time order, except that every revision follows every inactivation, guard,
and removal. A
replacement's openings over the gaps of its extent follow every rectangle's
successors, in Valid-Time order. Under
Locking the write's submission first reads its starting rectangle alone, with
the predecessor projection and the read-lock suffix.

## Transactional SQL fragments

The unit-of-work layer (`m-unit-work`) is expressed in operations and object
state, not SQL — but it executes two dialect-specific SQL fragments through the
`m-dialect` seam, and their canonical Postgres golden form is fixed here.

### Read-lock suffix

An in-transaction **object find** that must take the shared row lock carries the
dialect's shared-row-lock suffix; one requesting no lock carries none. Whether it
locks is decided by the read's owner (`m-concurrency` *What each strategy
promises*), not here. The read-lock is an **object-find property**, and the
`m-dialect` layer **owns applying** the lock (where and how to append it — see
`m-dialect`'s *Read-lock application*).
For Postgres the suffix is `for share of t0` — `for share` qualified by the root
alias — appended **after** every other clause (it is the last thing in the
statement, after any `where`):

```yaml
- sql:
    postgres: select t0.id, t0.owner, t0.balance, t0.version from account t0 where t0.id = ? for share of t0
  binds: [<pk>]
```

> Lock-clause keywords are lowercased like any other keyword (rule 2), so the
> canonical golden SQL is `… for share of t0`.

For **MariaDB** the same in-transaction read appends `lock in share mode` instead
(MariaDB has no `for share`; `m-dialect`). It is the canonical fixed point for the
MariaDB dialect:

```yaml
- sql:
    mariadb: select t0.id, t0.owner, t0.balance, t0.version from account t0 where t0.id = ? lock in share mode
  binds: [<pk>]
```

The lock is a concurrency property; a single-connection harness proves the
locking read is **well-formed and result-correct** (it executes against real
Postgres **and** real MariaDB and returns the expected rows) — the observable
half of the contract.

### Batched insert / update

The unit of work flushes buffered writes as set-based SQL (`m-unit-work`). A
batched **insert** of N rows of one entity is a **single multi-row `INSERT`**,
not N statements. Its spelling is the dialect's multi-row insert form
(`m-dialect` **array parameter cast form**). On Postgres it binds **one array
per Column**, cast to that Column's array element type, and selects its rows
from them; the text and the bind count therefore follow the column list alone,
whatever N is:

```yaml
- sql:
    postgres: insert into account(id, owner, balance) select * from unnest(cast(? as bigint[]), cast(? as text[]), cast(? as decimal[]))
  binds: [[<id1>, <id2>, <id3>], [<owner1>, <owner2>, <owner3>], [<balance1>, <balance2>, <balance3>]]
```

Each array holds its Column's value from every row, in row order, so the arrays
are equally long and their elements at one index are one row. Each bind is one
array carrier (`m-dialect`) of the Column's own Neutral Type; a nullable
Column's array holds SQL NULL where a row states that member null. A Column
storing a whole document — a Value Object, a scalar collection, or the shared
Structured Column — binds a `json` array holding one complete document per row,
or SQL NULL for a row whose value object is null (`m-value-object`), cast to
`jsonb[]`; a table-per-hierarchy discriminator binds a `string` array repeating
the row's tag. A dialect without array
parameters spells the same rows as **multi-row `VALUES`**, one value tuple of
binds per row, and splits them across statements so each stays within its bind
limit (`m-dialect` *Bind parameter limit*):

```yaml
- sql:
    mariadb: insert into account(id, owner, balance) values (?, ?, ?), (?, ?, ?), (?, ?, ?)
  binds: [<row1…>, <row2…>, <row3…>]
```

A single-row insert keeps `values (?, …)` with one bind per cell on every
dialect.

Separate single-entry inserts of one entity naming the same members — inserts
of distinct objects one Write Group lays out together (`m-unit-work` *Write
Group formation*) — take the same multi-row form when they are adjacent, each
row still its own Planned Step (`m-execution` *Flush execution*). Two keys a
native reservation handed to two objects (`m-pk-gen-008`) insert in one
statement:

```yaml
- sql:
    postgres: insert into pass(id, zone) select * from unnest(cast(? as bigint[]), cast(? as text[]))
  binds: [[1, 2], [north, south]]
```

A batched **update** of the same column over several keys is a single statement
over a membership of its keys when the new value is uniform across the keys, and
a batched **delete** of a non-versioned Entity is one statement over the same
membership. A dialect with array parameters binds the membership as **one array
per key Column**, in key order, each cast in the **array parameter cast form**
(`m-dialect`) and holding that Column's values in the Key Target's planner
order, so the statement's text and bind count follow its key Columns and never
its keys: a one-Column key is `<key> = any(cast(? as <type>[]))`, and a
several-Column key is `(<key1>, <key2>) in (select * from unnest(cast(? as
<type1>[]), cast(? as <type2>[])))`. A dialect without array parameters lists
the keys, one placeholder per key value: `<key> in (?, ?)`, or `(<key1>, <key2>)
in ((?, ?), (?, ?))`. One key keys by equality on every dialect. The
table-per-hierarchy tag guard follows the membership as it follows a single key:

```yaml
- sql:
    postgres: update account set balance = ? where id = any(cast(? as bigint[]))
    mariadb: update account set balance = ? where id in (?, ?)
  binds:
    postgres: [<new-balance>, [<key1>, <key2>]]
    mariadb: [<new-balance>, <key1>, <key2>]
```

Otherwise each key stays its own keyed `UPDATE` (`m-unit-work`), which a dialect
with array parameters applies together as a grouped effect (*Grouped effects*,
below) and a dialect without them runs one statement per key.

### Grouped effects

A **grouped effect** applies like keyed effects of one Write Group (`m-unit-work`
*Write Group formation*; `m-execution` *Flush execution*) with one statement. Its
source is `unnest(…) with ordinality`: one array bind per **source column**,
each cast in the **array parameter cast form** (`m-dialect`), aliased `v` with
columns `c1` onward and the ordinal `ord`, while the target Table is aliased
`t`. Row *i* of the source holds effect *i*'s per-row values, and the statement
returns `v.ord` for every target row it changed or removed. An update, close,
guard, or revision is `update <table> t set … from <source> where … returning
v.ord`; a delete or removal is `delete from <table> t using <source> where …
returning v.ord`:

```yaml
- sql:
    postgres: update account t set balance = v.c3, version = v.c4 from unnest(cast(? as bigint[]), cast(? as int[]), cast(? as decimal[]), cast(? as int[])) with ordinality v(c1, c2, c3, c4, ord) where t.id = v.c1 and t.version = v.c2 returning v.ord
  binds: [[<pk1>, <pk2>], [<observed1>, <observed2>], [<balance1>, <balance2>], [<new-version1>, <new-version2>]]
- sql:
    postgres: delete from account t using unnest(cast(? as bigint[]), cast(? as int[])) with ordinality v(c1, c2, ord) where t.id = v.c1 and t.version = v.c2 returning v.ord
  binds: [[<pk1>, <pk2>], [<observed1>, <observed2>]]
```

The source columns are the key Columns in key order, then for a milestone each
As-Of Axis end its effects bind per row, then the gate's observed value — a
version gate's observed version or a temporal gate's observed Transaction-Time
start — where the effects are gated, then one column per cell the assignments
place, in Table Layout slot order; the shared Structured Column the effects
patch is one column whose element for each effect is the object of that
effect's assigned members, in canonical logical placement order. Every value a
lone effect binds per row — a key, a bounded or open Valid-Time end, an observed
version or start, an already planned version advance, the Transaction-Time end
a close assigns, an assigned value, the assigned-members object — is a source
column, never recomputed in SQL; a
value every row shares by construction binds once as a scalar: the
table-per-hierarchy tag and the open Transaction-Time end every current
milestone's address names. The assignments render in the clause grammar a lone
statement's do, each value read from its source column where the lone form
binds `?`, with the version advance last: a Column takes `col = v.cN`, a guard
assigns its Transaction-Time start to itself as `in_z = t.in_z`, and the shared
Structured Column takes the dialect's sourced document mutation expression over
`t.<column>` and its source column, which binds nothing of its own (`m-dialect`
*Document mutation-expression form*). An assigned member's null is JSON null
inside its effect's object, so no element of that column is SQL NULL:

```yaml
- sql:
    postgres: update tag_ledger t set payload = t.payload || v.c4, version = v.c3 from unnest(cast(? as bigint[]), cast(? as int[]), cast(? as int[]), cast(? as jsonb[])) with ordinality v(c1, c2, c3, c4, ord) where t.id = v.c1 and t.version = v.c2 returning v.ord
  binds: [[<pk1>, <pk2>], [<observed1>, <observed2>], [<new-version1>, <new-version2>], [{ tags: <tags1> }, { tags: <tags2> }]]
```

The predicate is the lone statement's, each conjunct qualified by `t` and each
per-row operand a source column: the key, then the tag guard, then each axis
end of a milestone address in canonical order, then the gate. A grouped close,
guard, revision, or removal therefore addresses exactly the milestone its lone
form does (*Milestone-chaining write sequences*, *Bitemporal write sequences*):

```yaml
- sql:
    postgres: update position t set out_z = v.c4 from unnest(cast(? as bigint[]), cast(? as timestamptz[]), cast(? as timestamptz[]), cast(? as timestamptz[])) with ordinality v(c1, c2, c3, c4, ord) where t.pos_id = v.c1 and t.thru_z = v.c2 and t.out_z = ? and t.in_z = v.c3 returning v.ord
  binds: [[<pk1>, <pk2>], [<thru1>, <thru2>], [<observedTxStart1>, <observedTxStart2>], [<txInstant>, <txInstant>], infinity]
- sql:
    postgres: update balance t set in_z = t.in_z from unnest(cast(? as bigint[]), cast(? as timestamptz[])) with ordinality v(c1, c2, ord) where t.bal_id = v.c1 and t.out_z = ? and t.in_z = v.c2 returning v.ord
  binds: [[<pk1>, <pk2>], [<observedTxStart1>, <observedTxStart2>], infinity]
```

Binds follow the text: the source arrays, then the tag and each shared open
end. A dialect without array parameters has no grouped effect.

The harness proves the batched forms against real data by **applying** the golden
DML in order to a loaded table and asserting the resulting table state (the
write-sequence machinery, `m-case-format`, reused for the non-temporal batched
case) — so "buffered writes flush as set-based SQL" is verified by the rows it
leaves behind, not merely asserted.

## Versioned UPDATE and DELETE

When an entity declares an `optimisticLocking` version attribute (`m-descriptor`),
an `UPDATE` against it always **bumps the version in the `set`**, and — in
**optimistic mode** — also **gates** on the version the unit of work observed. The
golden form is therefore **mode-dependent** (`m-concurrency` *Strategy derivation*).

**Optimistic mode** appends the version check to the primary-key predicate:

```yaml
- sql:
    postgres: update account set balance = ?, version = ? where id = ? and version = ?
  binds: [<new-balance>, <new-version>, <pk>, <observed-version>]
```

The `where id = ? and version = ?` predicate is the conflict gate: the
**observed version** is the value the unit of work read before mutating (never a
caller-authored number, `m-unit-work` *Version values are framework-owned*). If a
concurrent transaction committed first (incrementing the row's version), the gate
matches no row and the `UPDATE` affects **zero** rows — the conflict signal
`updatedRows != 1` (`m-unit-work` *Affected-row enforcement*). On
success exactly **one** row is affected and its version advances.

**Locking mode** issues the same statement **without** the version gate — the
shared read lock (`m-unit-work` *What licenses a Locking write*), not the version,
makes it correct — but still
advances the version (the `m-concurrency-002` locking-mode shape):

```yaml
- sql:
    postgres: update account set balance = ?, version = ? where id = ?
  binds: [<new-balance>, <new-version>, <pk>]
```

A keyed `DELETE` of a versioned row follows the same rule: it writes no version,
and gates on the observed one only in optimistic mode, binding it last
(`m-concurrency` *Effective Concurrency Strategy determines the gate
uniformly*):

```yaml
- sql:
    postgres: delete from account where id = ? and version = ?
  binds: [<pk>, <observed-version>]
- sql:
    postgres: delete from account where id = ?
  binds: [<pk>]
```

In either mode the new version is carried as a `?` bind like every other literal
(rule 4). A versioned `UPDATE` whose `set` changes **no** attribute issues **no
DML** at all (`m-unit-work` *Empty updates issue no DML*). The harness proves the optimistic halves — conflict
(0 rows) and success (1 row) — by **applying** the golden `UPDATE` to a loaded
table (after an optional out-of-band version mutation) and asserting the
**affected-row count** (`m-case-format` conflict case), and proves the
locking-mode advance by applying the ungated golden and asserting the resulting
table state (`m-case-format` write-sequence case), so both are verified against
real data.

### No versioned set-based update

There is **no** set-based versioned `UPDATE` template — no versioned analogue of
the batched `where <pk> in (…)` form above — because the gate binds a *per-row*
observed version a single shared predicate cannot carry. A predicate-selected
write over a versioned entity is therefore refused (`m-predicate-write`), and a
versioned entity's buffered keyed writes each lower to one per-object step of the
gated optimistic form or the ungated locking form above; a grouped effect
(*Grouped effects*) applies several of them in one statement with each object's
own observed version and advance as source columns.

### Versioned-read projection

A read of a versioned entity **projects the version column** alongside the row's
other columns because the `optimisticLocking` version is an applicable declared
Attribute slot — so the reader observes the
current version (the value a later optimistic gate binds). The canonical read golden
lists the version column in its projection like any other:

```text
select t0.id, t0.owner, t0.balance, t0.version from account t0 where t0.id = ?
```

## Metamodel-extension lowering — inheritance + valueObject

### Inheritance — table-per-hierarchy lowering

A `table-per-hierarchy` family stores every concrete subtype in one **shared
table**; rows are told apart by the root's **tag column** (`tag.column`, carrying
each concrete subtype's `tagValue`, `m-inheritance`). The tag is **framework-owned
metadata, not a declared attribute** (resolved Q6), so it appears in the golden
SQL only where the lowering puts it, never because a user named it.

#### Tag-predicate selection

A read's queried position (the query's `target`, optionally further constrained by
its `narrowTo`, `m-object-query`) resolves to an **effective concrete-subtype set**. The
lowering injects a tag predicate over the root alias `t0` from that set, composed
with any user predicate via `and` (appended **after** it, so binds read
user-first then tag):

| Position resolves to | Canonical tag fragment | Binds |
|---|---|---|
| the abstract root, no narrow | *(no tag predicate)* | — |
| one concrete subtype | `t0.kind = ?` | `[<tagValue>]` |
| several concrete subtypes (abstract subtype, or a narrow) | `t0.kind in (?, …)` | `[<tagValue>, …]` (canonical alphabetical order) |

An unnarrowed abstract **root** read spans the whole shared table, so it injects
**no** tag predicate; the *absence* is the contract. It holds however many of the
family's concrete subtypes the model composes, including one: a returned tag no
composed subtype carries is classified at row construction rather than filtered
(`m-inheritance` *Partially composed families*). An abstract **subtype** read, a
concrete read, and any narrow inject the tag predicate of their effective set, in
the family's canonical alphabetical order (`m-inheritance`), even when that set is
every composed concrete subtype, so a sibling branch in the same table is
excluded. A single concrete subtype lowers to `t0.kind = ?`. The rule is the same
for every position that reads the family: a root read, an Include child level, and
a relationship candidate under shared to-one traversal, correlated scalar
fallback, or a quantifier.

#### Grouped branch predicates

A predicate over a **concrete-subtype-declared** attribute is only meaningful for
that branch's rows, so it is **guarded by that branch's tag predicate**. The tag
guard is appended **after** the branch predicate (binds read branch-predicate-first
then tag), exactly as an injected tag composes after a user predicate above. When a
read ORs across two concrete branches, each branch is a **grouped** `(branch-
predicate AND tag)` and the branches are joined by `or`:

```text
# target: Animal, or( narrow[Dog] & barkVolume>5, narrow[Cat] & indoor=true ):
  → select … from animal t0
    where (t0.bark_volume > ? and t0.kind = ?) or (t0.indoor = ? and t0.kind = ?)
    binds: [5, 'dog', true, 'cat']
```

A single narrow to one concrete subtype with a branch predicate needs no grouping:
`narrow[Dog] & barkVolume>5` lowers to `t0.bark_volume > ? and t0.kind = ?` with
binds `[5, 'dog']`.

#### Abstract-read projection and `_type`

An **abstract-target** read must materialize complete concrete instances, so its
projection selects the complete Concrete Selection Mapping superset reachable from the
position plus the raw discriminator slot (resolved Q6). The slot sequence follows
the shared Table Layout's semantic tiers; canonical concrete order from
`m-inheritance` remains the stable encounter order within a tier. A subtype slot
not applicable to a returned row reads back `NULL`; SQL projects the discriminator
because an abstract target must materialize each concrete variant:

```yaml
# target: Animal (root over Cat / Dog / WildBoar) — the Identity slot, raw
# Discriminator slot, then Domain slots in stable declaration encounter order:
- sql:
    postgres: select t0.id, t0.kind, t0.name, t0.owner_id, t0.license_id, t0.indoor, t0.bark_volume, t0.tusk_length from animal t0
```

`_type` is **not projected as SQL**. It is materialized from the tag metadata map
(`tagValue` -> canonical Entity name) at row construction — the same independent,
metadata-derived recomputation as the as-of and PK-allocation oracles. It is a Wire
result key (`m-inheritance`), never a statement column. A **concrete-target** read needs no tag
in its projection, because its target already names the concrete Entity the
result's `_type` comes from: it projects the concrete instance's own columns
and injects `t0.kind = ?`.

The independent `then.referenceSql` oracle for a tag-filtered read spells the
value inline (`where kind = 'card'`); for an abstract-root read it is the plain
whole-table select. Table-per-concrete-subtype lowering (`union all` over the
effective concrete tables) is specified next.

### Inheritance — table-per-concrete-subtype lowering

A `table-per-concrete-subtype` family maps **each concrete subtype to its own
table** (`m-inheritance`); there is **no shared table and no tag column**. A
concrete table physically carries the full inherited attribute chain (root +
abstract-ancestor columns) plus that subtype's own columns in its canonical
Storage Layout.

#### Concrete-subtype read

A read whose queried position resolves to a **single** concrete subtype is an
**ordinary single-table read** of that subtype's table — no tag predicate, no
`union all`. The subtype is selected by *which* table is queried. The projection is
the Columns its Entity Layout lists, and it projects **no
`family_variant` literal**, because the queried concrete Entity supplies the result's
`_type`:

```yaml
# target: Invoice — ordinary single-table read of the concrete table:
- sql:
    postgres: select t0.id, t0.title, t0.currency, t0.amount_due from invoice t0
```

#### Abstract read — `union all` over the effective concrete tables

A read whose queried position resolves to **two or more** concrete subtypes — an
abstract root, an abstract subtype, or a `narrowTo` (`m-object-query`) to multiple
concretes — lowers to canonical **`union all`**, one branch per concrete subtype in
that effective set, in the family's canonical **alphabetical order** (by entity name,
`m-inheritance`). Each branch is an ordinary single-table read of that concrete's
table (each branch's alias scheme restarts at `t0`, and the branch order is
preserved). A sibling branch outside the effective set contributes no branch — an
abstract-subtype read `union all`s only that subtype's concrete descendants.

Every branch projects the **same stable Concrete Selection Mapping cell
sequence**. Declaration-backed cells follow `Identity`, `Domain`, `Temporal`,
`Audit`, then `Document` tier order (there is no physical discriminator), with
root-first ancestry, local declaration order, and canonical concrete order stable
within each tier. The SQL-owned **`family_variant`** literal follows those cells.

Result aliases for the declaration-backed cells are allocated
hygienically in that cell order. Before allocation, the complete
reservation set is every cell's physical column spelling plus the synthetic
`family_variant` carrier. A cell retains its physical spelling as the result
alias only when that spelling occurs once in the superset and is not
`family_variant`. Every other cell receives the first unallocated
`parallax_attr_N`, starting at `N = 0`; allocation skips candidates in the complete
reservation set and aliases already allocated. Thus an authored physical
`parallax_attr_0` remains reserved even when another cell needs an internal
alias, and a physical `family_variant` never collides with the synthetic carrier.
The same allocated alias occupies that cell's position in every branch, whether
the branch projects its column or a typed `NULL` placeholder.

After execution, materialization uses the selected branch's exact concrete identity
to remap each applicable result alias back to that cell's physical column
spelling and discards non-applicable duplicate-spelling cells. Internal aliases are
never member names and never appear in the materialized graph unless an authored
physical column itself has that spelling.

A column not applicable to a branch is a **`NULL` placeholder** — `cast(null as
<type>)` in that branch's declared column type, so the union's result column types
resolve deterministically rather than defaulting to an untyped `NULL`. The cast
**target-type spelling is a dialect decision**, and the
[`m-dialect` placeholder cast form](m-dialect.md#placeholder-cast-form-m-sql-inheritance-union-all)
owns it for every declared column type.

Because nothing else identifies a row's source table after the union, each branch
projects `family_variant` **as a subtype variant-spelling string literal** (the
family-unique bare name or ambiguity-required canonical qualified spelling,
`m-inheritance`, not the physical `tagValue` — there is none). Reading a row maps
that literal to its branch's concrete Entity, whose canonical name is the result's
`_type`. This is the settled asymmetry with table-per-hierarchy: TPH projects the raw
tag column and derives `_type` from it at materialization (resolved Q6), whereas TPCS
projects the variant literal directly:

```yaml
# target: Record (abstract root over two canonically qualified SharedVariant
# entities) — case 120's reservation and collision-skipping witness. Physical
# family_variant and parallax_attr_0 spellings are restored after alias remapping:
- sql:
    postgres: select t0.id, t0.family_variant parallax_attr_1, t0.parallax_attr_0 parallax_attr_2, cast(null as varchar(64)) parallax_attr_3, 'archive.SharedVariant' family_variant from archive_shared t0 union all select t0.id, t0.family_variant parallax_attr_1, cast(null as varchar(64)) parallax_attr_2, t0.parallax_attr_0 parallax_attr_3, 'catalog.SharedVariant' family_variant from catalog_shared t0
    mariadb: select t0.id, t0.family_variant parallax_attr_1, t0.parallax_attr_0 parallax_attr_2, cast(null as char(64)) parallax_attr_3, 'archive.SharedVariant' family_variant from archive_shared t0 union all select t0.id, t0.family_variant parallax_attr_1, cast(null as char(64)) parallax_attr_2, t0.parallax_attr_0 parallax_attr_3, 'catalog.SharedVariant' family_variant from catalog_shared t0
```

The equivalent authored spellings of a narrowing collapse to the same lowering: a
`narrowTo` naming an abstract subtype and one naming that subtype's explicit concrete
list produce the same effective set and therefore the same branches, in canonical
alphabetical order, regardless of the authored order. The projected `family_variant`
literal is the statement's carrier for the result's `_type`.

#### Ordered or limited abstract read

A `union all` has no clause tail of its own, so an abstract read declaring `orderBy`
or `limit` wraps the whole union as the derived table `u` and applies the
result-shape tail (*Clause order*) against that alias. A **capped** read — a
`limit`, an offset page, a stream page — also **bounds each branch**: every branch
is parenthesized and ends with the read's ordering, taken against its own Table
as a single-table read of that Table takes it, then `limit ?` binding the
**branch bound** — the cap the outer select binds, plus an offset page's offset.
The rows the outer window keeps are among the first that many rows of their own
branches in that order, so each Table stops at its own first rows and the outer
select still orders, caps, and skips the same page:

```yaml
# target: Document narrowed to Invoice / Memo, ordered by title desc, limit 2:
- sql:
    postgres: select u.id, u.title, u.currency, u.amount_due, u.body, u.paid_amount, u.family_variant from ((select t0.id, t0.title, t0.currency, t0.amount_due, cast(null as varchar(64)) body, cast(null as decimal(18, 2)) paid_amount, 'Invoice' family_variant from invoice t0 order by t0.title desc limit ?) union all (select t0.id, t0.title, cast(null as varchar(3)) currency, cast(null as decimal(18, 2)) amount_due, t0.body, cast(null as decimal(18, 2)) paid_amount, 'Memo' family_variant from memo t0 order by t0.title desc limit ?)) u order by u.title desc limit ?
  binds: [2, 2, 2]
```

Every clause but the tail stays where the unordered read puts it: the caller's
predicate keeps lowering **inside** each branch, where that branch's own Entity Mapping
resolves each member's Column, and each branch keeps restarting its own `t0, t1, …`
sequence (rule 1 scopes per branch, and the wrap adds one table-less outer scope).
The outer cap therefore applies to the union's rows. A branch binds in its own text
order — its predicate's binds, then its ordering's path binds, then its bound — and
the outer select's ordering path binds, cap, and offset follow every branch's. An
uncapped read, ordered or not, bounds no branch.

**A stream page seeks and captures in each branch.** Each branch projects the
page's capture cells (*Continuation coordinates*) after its variant literal and
conjoins a continuing page's seek after its predicate, both resolved against its
own Table exactly as a single-table read of that Table resolves them, hoisted range
included. The outer select projects the capture aliases through and orders by them,
as the two-branch continuation does. Where that continuation needs its NULL-tail
part, the union takes a second run of branches, one per Table in canonical order,
each reading the leading term's `is null` in place of the seek, after every branch
of the first run, under the same wrap; every bind of the first run precedes every
bind of the second.

A seek is a test of each row, so conjoining it inside each branch admits exactly
the rows a seek over the union's result aliases would. Each branch's terms are the
values the union carries for it: a direct Column the branch projects unchanged, a
document-resident member's extraction over the Structured Column the branch
projects unchanged, and a `bytes` member's octets, whose order is the order of the
hex text the branch projects (`m-dialect`). A capture therefore holds what a
single-table read of that Table captures, and rebinds as it does.

```yaml
# target: Vessel (abstract root over Barge / Ferry), a stream page requesting 4 rows
# after Cleo (id 2), ordered by name asc then id asc; PostgreSQL places NULLs last:
- sql:
    postgres: select u.id, u.name, u.harbor_id, u.cargo_tons, u.seats, u.family_variant, u.parallax_seek_0, u.parallax_seek_1 from ((select t0.id, t0.name, t0.harbor_id, t0.cargo_tons, cast(null as int) seats, 'Barge' family_variant, t0.name parallax_seek_0, t0.id parallax_seek_1 from px.vessel_barge t0 where t0.name >= ? and (t0.name > ? or t0.name is null or (t0.name = ? and (t0.id > ? or t0.id is null))) order by t0.name asc, t0.id asc limit ?) union all (select t0.id, t0.name, t0.harbor_id, cast(null as int) cargo_tons, t0.seats, 'Ferry' family_variant, t0.name parallax_seek_0, t0.id parallax_seek_1 from px.vessel_ferry t0 where t0.name >= ? and (t0.name > ? or t0.name is null or (t0.name = ? and (t0.id > ? or t0.id is null))) order by t0.name asc, t0.id asc limit ?) union all (select t0.id, t0.name, t0.harbor_id, t0.cargo_tons, cast(null as int) seats, 'Barge' family_variant, t0.name parallax_seek_0, t0.id parallax_seek_1 from px.vessel_barge t0 where t0.name is null order by t0.name asc, t0.id asc limit ?) union all (select t0.id, t0.name, t0.harbor_id, cast(null as int) cargo_tons, t0.seats, 'Ferry' family_variant, t0.name parallax_seek_0, t0.id parallax_seek_1 from px.vessel_ferry t0 where t0.name is null order by t0.name asc, t0.id asc limit ?)) u order by u.parallax_seek_0 asc, u.parallax_seek_1 asc limit ?
  binds: [Cleo, Cleo, Cleo, 2, 4, Cleo, Cleo, Cleo, 2, 4, 4, 4, 4]
```

For this unlocked multi-table read, the outer select projects the union's own
result aliases through; a `Document` slot
is the one exception, because a presence cell carries no result alias and so cannot
be addressed from outside the derived table — each branch projects that slot as a
single aliased cell **instead of** the *Document read pair* it projects unwrapped,
and the outer select expands the pair over that alias. That relocation is the one
respect in which a wrapped branch's projection differs from the same branch's
unwrapped: where the pair is assembled moves, and nothing a branch reads does.

An outer `order by` key names the **result alias** its cell was allocated above,
never a branch's physical spelling, so a cell holding an internal
`parallax_attr_N` alias is ordered by that alias; a stream page's names its term's
capture alias. A key over a member the layout placed inside a Structured Column
lowers to the same extraction and typed cast a predicate over it does, taken
against the union alias, and a branch's ordering takes it against the branch's own
Structured Column. The positional rule
(`m-object-query`) admits a Sort Key only over a member applicable to every concrete
in the read's position, so an ordering key is owned by every branch and never meets
a typed `NULL` placeholder; its Null Placement term follows its declared nullability
exactly as for a single-table read.

A **read-lock suffix** is the one part of the tail the wrap does not carry. A union
read requesting no lock is ordered, capped, and executed as above; one that must
take the shared row lock takes the form below.

#### Locking union read

A table-per-concrete-subtype union read that must take the shared row lock
(*Read-lock suffix*) locks inside its branches. Neither dialect locks the union
itself: PostgreSQL forbids a locking clause over a `UNION` result and over every
input of one, and MariaDB applies a trailing lock to the last branch alone. The lock
cannot be dropped either, because it is what licenses a later ungated write
(`m-unit-work` *What licenses a Locking write*). So each branch selects every cell
from a **lock enclosure**: a derived table holding the branch's own select, which
ends with the dialect's shared-row-lock suffix on that select's `t0`. The enclosures
are named `p1`, `p2`, … in branch order. The read remains one statement and one
atomic shared-lock acquisition, and each branch locks the rows it returns.

**An uncapped read** — an eager read with no `limit`, ordered or not, and a deep-fetch
level — encloses each branch exactly as the unlocked union renders it, with its
projection, predicate, and gathered-key membership, and adds the suffix inside:

```yaml
# target: Vessel (abstract root over Barge / Ferry), where t0.id < 3, locking:
- sql:
    postgres: select * from (select t0.id, t0.name, t0.harbor_id, t0.cargo_tons, cast(null as int) seats, 'Barge' family_variant from px.vessel_barge t0 where t0.id < ? for share of t0) p1 union all select * from (select t0.id, t0.name, t0.harbor_id, cast(null as int) cargo_tons, t0.seats, 'Ferry' family_variant from px.vessel_ferry t0 where t0.id < ? for share of t0) p2
    mariadb: select * from (select t0.id, t0.name, t0.harbor_id, t0.cargo_tons, cast(null as signed) seats, 'Barge' family_variant from px.vessel_barge t0 where t0.id < ? lock in share mode) p1 union all select * from (select t0.id, t0.name, t0.harbor_id, cast(null as signed) cargo_tons, t0.seats, 'Ferry' family_variant from px.vessel_ferry t0 where t0.id < ? lock in share mode) p2
  binds: [3, 3]
```

An ordered read wraps that union as `u` and orders it as above, each enclosure
holding the branch as a wrapped union projects it. Its binds are each branch's in
branch order, then the outer ordering's path binds.

**A capped read** — a `limit`, an offset page, a stream page — cannot lock in its
branches as they stand, because each branch would lock every row it selects, not
only those the outer cap keeps. It selects the window first, in an **unlocked
candidate relation** `p` declared ahead of the statement as `with p as (…)`. The
candidate relation is the unlocked read of the same query — its bounded branches
with a stream page's captures and seek, both runs of a continuing page's NULL tail,
and its wrap's ordering, cap, and offset (*Ordered or limited abstract read*) — whose
outermost select projects only the identity cells: the result alias of every primary-key cell
in canonical key order, then `family_variant`. Each branch of the statement then
reads `p` and joins its own Table to it as `t0`, matching every column of that
Table's primary key to the candidate's cell, in canonical key order, and then the
candidate's `family_variant` to the branch's own variant spelling, so a key another
concrete's Table also stores is never matched. The spelling is the literal the branch
projects, not a bind:

```yaml
# target: Vessel, ordered by name and capped, locking:
- sql:
    postgres: with p as (select u.id, u.family_variant from ((select t0.id, t0.name, t0.harbor_id, t0.cargo_tons, cast(null as int) seats, 'Barge' family_variant from px.vessel_barge t0 order by t0.name asc limit ?) union all (select t0.id, t0.name, t0.harbor_id, cast(null as int) cargo_tons, t0.seats, 'Ferry' family_variant from px.vessel_ferry t0 order by t0.name asc limit ?)) u order by u.name asc limit ?) select u.id, u.name, u.harbor_id, u.cargo_tons, u.seats, u.family_variant from (select * from (select t0.id, t0.name, t0.harbor_id, t0.cargo_tons, cast(null as int) seats, 'Barge' family_variant from p join px.vessel_barge t0 on p.id = t0.id and p.family_variant = 'Barge' for share of t0) p1 union all select * from (select t0.id, t0.name, t0.harbor_id, cast(null as int) cargo_tons, t0.seats, 'Ferry' family_variant from p join px.vessel_ferry t0 on p.id = t0.id and p.family_variant = 'Ferry' for share of t0) p2) u order by u.name asc
  binds: [3, 3, 3]
```

A join-back branch projects what the branch projects in the unlocked read — cells,
typed placeholders, the variant literal, and a stream page's capture cells — from
the locked row, and carries no predicate, seek, bound, cap, or offset: the
candidate relation applied them. The join-back branches form one per Table,
whatever runs a continuing page's candidate relation holds, and their union is
wrapped, projected, and ordered as the unlocked read's is, without its cap and
offset; a read with no ordering leaves it bare. As for a locking page of one Table (*Offset pages*), the
statement returns no value of the candidate relation, only the state the lock
protects (`m-unit-work` *What a locking read observes*), and a row the read waited
on is ordered by its committed state.

The candidate relation, each of its branches, and each join-back branch restart
rule 1's alias sequence. A capped locking union binds in text order: every bind of
the candidate relation first — each branch's in branch order, then its outer
ordering's path binds, the cap, and the offset — then each join-back branch's
projection binds, capture-path binds included, in branch order, then the outer
ordering's path binds.

Each branch's lock covers the rows that branch's select reads in its Table. On
PostgreSQL those are the rows it returns. MariaDB, as for any locking select, also
locks the rows its plan scans to find them, so a plan that scans a Table rather than
reading `p` first locks that Table's scanned rows as well.

### Inheritance — a position with no concrete subtype

A read position whose effective concrete-subtype set is empty (`m-inheritance`
*Positions with no composed concrete subtype*) has no table, `union all`
branch, or tag list to select from, so it lowers to **no statement**. Nothing
stands in for one: no `where 1 = 0` read, no probe of the database, and no
statement with an empty select list or an empty `in ()`.

- A query whose result position is empty issues no root statement and,
  having no root rows, no child statement either. Streamed, its first page
  ends the delivery without a page statement.
- An Include level whose target position is empty issues no child statement
  even when its admitted parents gathered non-null keys, and attaches the
  loaded-empty or loaded-null view instead (`m-read-planning`). A level beneath it
  has no parent rows and issues none. A back-reference level issues none either
  way (`m-read-planning`). Every other level issues its statement exactly as it
  would without the empty one.

This is a different fact from a statement that returns nothing. A query whose
predicate matches no stored row still issues its root statement, and a level
whose admitted parents gathered no key is skipped by the runtime (*Deep fetch*,
above); here the position itself is empty, before any statement or key exists.
A relationship predicate whose navigation reaches an empty target reads no position
either: it lowers, inside its enclosing statement, to that navigation's absent-candidate
answer (*Correlated scalar subqueries*).

### Inheritance — concrete-subtype DML

A create / update / delete of an inheritance participant is a **concrete-subtype
write** (`m-inheritance`): the payload's accepted fields are exactly the target's
ancestry chain, `tag` / `tagValue` / `_type` are never authored, and the
target is a concrete subtype (an abstract-target or keyless set-based write is
refused pre-SQL, `m-case-format`). The DML shape depends on the strategy.

#### Table-per-hierarchy DML

Every concrete subtype shares one table discriminated by the root's tag column. The
tag is **framework-owned metadata**: an **insert** sets it from the subtype's
`tagValue` (slotted at its Entity Layout's `Discriminator` position, after every
`Identity` slot, so
the value list carries the derived tag exactly as the versioned insert carries the
derived initial version); an existing-row statement (**update** / **delete**, and the
temporal closes of `m-temporal-write`) carries a **tag guard** —
`and <tag.column> = ?` — so it touches only that subtype's rows in the shared table.

| Mutation | Canonical Postgres DML | Binds |
|---|---|---|
| **insert** | `insert into payment(id, kind, amount, card_network) values (?, ?, ?, ?)` | `[<pk>, <tagValue>, …row…]` |
| **update** | `update payment set amount = ? where id = ? and kind = ?` | `[…set…, <pk>, <tagValue>]` |
| **delete** | `delete from payment where id = ? and kind = ?` | `[<pk>, <tagValue>]` |

The tag guard is positioned **immediately after the primary-key equality** — it
joins the **identity predicates**, not the tail of the `where` clause. The insert's
tag bind sits in layout order; the update/delete's tag bind sits with the
pk (right after it). DML keeps its canonical DML shape (`m-sql` rule 1): an
**unaliased** target table with **bare** columns, so the tag guard reads `kind`, not
`t0.kind`.

**Version-gate composition (`m-inheritance` × `m-concurrency`).** When the entity is
versioned and the unit of work runs optimistic (`m-concurrency`), a concrete-subtype
`UPDATE` advances the version in the `set` and **gates** on the observed version —
and the gate still **binds last**. The tag guard rides with the identity predicates
(after the pk); the version gate follows it:

```yaml
# concrete-subtype gated UPDATE (optimistic), the resolved Q9 bind order end to end:
- sql:
    postgres: update animal set name = ?, version = ? where id = ? and kind = ? and version = ?
  binds: [<new-name>, <new-version>, <pk>, <tagValue>, <observed-version>]
```

That is `[…set values…, pk, tagValue, observed-version]`: the tag guard binds with
the identity predicates immediately after the pk, and this module's invariant —
**the version gate binds last** — survives inheritance composition verbatim (there
is no inheritance exception to it). The locking-mode form drops the version gate and
keeps `… where id = ? and kind = ?` (tag guard still present, no gate).

#### Table-per-concrete-subtype DML

Each concrete subtype owns its **own table** and carries no tag, so the subtype is
selected by *which* table the DML targets. An **insert** writes the concrete table
with the present cells filtered from its Entity Layout; a **delete** removes the keyed row
from that same table. There is no tag column and therefore **no tag guard**:

| Mutation | Canonical Postgres DML | Binds |
|---|---|---|
| **insert** | `insert into invoice(id, title, currency, amount_due) values (?, ?, ?, ?)` | `[…full chain…]` |
| **delete** | `delete from invoice where id = ?` | `[<pk>]` |

The insert's column list is the target's layout-ordered slots present in the
payload (a nullable inherited slot the payload omits is simply absent from the
list, defaulting to `NULL`); a sibling branch's write names *its* table, never a
shared one (`memo` for a `Memo`, `invoice` for an `Invoice`). A concrete-subtype
`UPDATE` under table-per-concrete-subtype is the ordinary single-table versioned /
non-versioned form (`m-concurrency`); no tag guard applies.

### Inheritance — temporal composition

A temporal inheritance participant composes the milestone-chaining **writes**
(`m-temporal-write`) and the as-of **reads** (`m-temporal-read`)
with the strategy's routing and tag guard. The temporal semantics are
**unchanged** — the close/inactivate keying, the head/middle/tail chaining, and the
injected as-of predicate are exactly the standalone forms above; only the **table**
the DML names and the **identity predicates** it carries differ. The temporal axes
are declared on the family's abstract root and inherited by every concrete subtype
(`m-inheritance`), so every concrete instance is a milestone-owning row.

#### Table-per-hierarchy temporal writes — tag-guarded closes, tag-set chains

Under `table-per-hierarchy` the whole family shares one milestone table. Every
temporal statement that targets **existing** rows — the Transaction-Time-Only **close**
and the bitemporal **inactivation** (`m-temporal-write`) — carries
the **tag guard** among the identity predicates, immediately **after** the
primary-key equality and **before** the address's per-axis upper bounds; every
chained **insert** (the Transaction-Time-Only chain, or the bitemporal `head` / `middle` / `tail`)
sets the tag column from the subtype's `tagValue` in its Entity Layout position,
exactly as a non-temporal concrete-subtype insert does (above). There is no temporal
exception to the resolved-Q9 bind order: the tag guard rides with the identity
predicates; any gate the temporal write already carries (the optimistic
`txStart` / physical `in_z` gate, `m-temporal-write`) still binds
**last**.

| Statement | Canonical Postgres DML | Binds |
|---|---|---|
| **Transaction-Time-Only insert** | `insert into reading(id, kind, celsius, in_z, out_z) values (?, ?, ?, ?, ?)` | `[<pk>, <tagValue>, …row…, <txInstant>, infinity]` |
| **Transaction-Time-Only close** (`terminate` / `amend` step 1) | `update reading set out_z = ? where id = ? and kind = ? and out_z = ?` | `[<txInstant>, <pk>, <tagValue>, infinity]` |
| **bitemporal inactivation** (`terminate` / `terminateUntil` / `amend` / `*Until` step 1) | `update instrument set out_z = ? where id = ? and kind = ? and thru_z = ? and out_z = ?` | `[<txInstant>, <pk>, <tagValue>, <observedValidEnd>, infinity]` |
| **bitemporal head / middle / tail insert** | `insert into instrument(id, kind, price, coupon, from_z, thru_z, in_z, out_z) values (?, …, ?)` | `[<pk>, <tagValue>, …domain row…, <from_z>, <thru_z>, <txInstant>, infinity]` |

The close / inactivation addresses its milestone exactly as its standalone form does
(the Transaction-Time-Only / bitemporal write sequences above) — the primary key plus
one exclusive upper bound per As-Of Axis, which on a single axis is `out_z` /
`infinity` alone; the tag guard is inserted **between** the primary key and those
bounds — `… where id = ? and kind = ? and out_z = ?` for a Transaction-Time-Only
milestone, `… where id = ? and kind = ? and thru_z = ? and out_z = ?` for a
bitemporal rectangle — so it touches only the subtype's own milestones in the
shared table. The chained inserts write the full
physical row (a milestone always writes the whole row) with the tag column slotted
after the primary key. The corpus witnesses are `m-inheritance-090` (txtime terminate),
`-094` (bitemporal terminate), `-096` (bitemporal `terminateUntil`).

#### Table-per-concrete-subtype temporal writes — own-table routing

Under `table-per-concrete-subtype` each concrete subtype owns its milestone table and
carries no tag, so a temporal write is the ordinary standalone milestone-chaining
sequence (`m-temporal-write`) targeting **that subtype's own table** —
no tag guard, no shared table. The close / inactivation is `update <concrete> set
out_z = ? where <pk> = ? and out_z = ?` for a Transaction-Time-Only milestone and
`… where <pk> = ? and thru_z = ? and out_z = ?` for a bitemporal rectangle; every
chained insert writes `<concrete>`.
The witnesses are `m-inheritance-091` / `-095` / `-097`.

#### Temporal abstract reads — per-branch as-of

A temporal **abstract-target** read composes the injected as-of predicate
(`m-temporal-read`) with the strategy's abstract-read lowering. Under
`table-per-hierarchy` it is the single shared-table select of the abstract-read
lowering above with the injected as-of predicate appended after the tag predicate
(or, for an abstract-**root** read, after the projection with no tag predicate); the
raw tag column is still projected so `_type` materializes (`m-inheritance-092`).
Under `table-per-concrete-subtype` it is the `union all` of the abstract-read
lowering, and the injected as-of predicate is applied **per branch**: every branch
carries its own as-of `where` fragment over its own alias, in the same
Valid-Time-first bind order as a single-entity as-of read (`m-temporal-read` /
`m-navigate` as-of propagation). Because every concrete branch inherits the same axes
from the root, each branch's as-of fragment is identical, so the union's binds are
the per-branch as-of binds repeated in **alphabetical branch order**:

```yaml
# target: Rate (Bitemporal abstract root over DepositRate / LoanRate), Valid Time
# finite v, Transaction Time Latest — each branch injects `from_z <= ? and thru_z > ? and out_z = ?`
# (Valid-Time-first) and the binds repeat per branch in alphabetical branch order:
- sql:
    postgres: select t0.id, t0.amount, t0.grade, cast(null as decimal(18, 2)) spread, t0.from_z, t0.thru_z, t0.in_z, t0.out_z, 'DepositRate' family_variant from deposit_rate t0 where t0.from_z <= ? and t0.thru_z > ? and t0.out_z = ? union all select t0.id, t0.amount, cast(null as varchar(8)) grade, t0.spread, t0.from_z, t0.thru_z, t0.in_z, t0.out_z, 'LoanRate' family_variant from loan_rate t0 where t0.from_z <= ? and t0.thru_z > ? and t0.out_z = ?
  binds: [v, v, infinity, v, v, infinity]
```

The witness is `m-inheritance-093`. As with any abstract read, the projection is the
stable superset (here the interval columns are part of the inherited chain) plus the
per-branch `family_variant` literal; a column not applicable to a branch is the
`cast(null as <type>)` placeholder in that dialect's type (`m-dialect`).

### valueObject — structured-column read and filter

A `valueObject` is stored in **one structured-document column** (`m-core` /
`m-value-object`), not column-flattened. Reading the whole value object — an
**instance-form** read selecting its layout `Document` slot — projects that backing
column through its presence/value pair (`not t0.address is null, t0.address`).
Reading or filtering an **inner
attribute** uses a dotted `m-predicate` path through the value object and lowers
through the `m-dialect` **nested-extraction** seam to a per-dialect extraction. The JSON
path is always carried as `?` bind(s) (rule 4 — never inlined, which keeps the
golden SQL a normalizer fixed point); the extraction function and the bind shape
differ per dialect (`m-dialect`):

| Predicate | Postgres canonical fragment | MariaDB canonical fragment |
|---|---|---|
| project the whole object | `not t0.address is null, t0.address` (the adjacent document read pair) | identical |
| `eq(Class.vo.field, v)` | `jsonb_extract_path_text(t0.address, ?) = ?` | `json_value(t0.address, ?) = ?` |
| `notEq(Class.vo.field, v)` | `not jsonb_extract_path_text(t0.address, ?) = ?` | `not json_value(t0.address, ?) = ?` |
| deeper (`vo.a.b`) | `jsonb_extract_path_text(t0.address, ?, ?) = ?` | `json_value(t0.address, ?) = ?` |
| `greaterThan(vo.geo.num, v)` (numeric) | `cast(jsonb_extract_path_text(t0.address, ?, ?) as double precision) > ?` | `cast(json_value(t0.address, ?) as double) > ?` |
| `greaterThanEquals` / `lessThan` / `lessThanEquals` | as `greaterThan`, with `>=` / `<` / `<=` | as `greaterThan`, with `>=` / `<` / `<=` |
| `between(vo.geo.num, lo, hi)` (numeric) | `cast(jsonb_extract_path_text(t0.address, ?, ?) as double precision) between ? and ?` | `cast(json_value(t0.address, ?) as double) between ? and ?` |
| `in(vo.field, [v, …])` | `jsonb_extract_path_text(t0.address, ?) = any(cast(? as text[]))` | `json_value(t0.address, ?) in (?, …)` |
| `notIn(vo.field, [v, …])` | `not jsonb_extract_path_text(t0.address, ?) = any(cast(? as text[]))` | `not json_value(t0.address, ?) in (?, …)` |
| `like(vo.field, p)` | `jsonb_extract_path_text(t0.address, ?) like ?` | `json_value(t0.address, ?) like ?` |
| `notLike(vo.field, p)` | `jsonb_extract_path_text(t0.address, ?) not like ?` | `json_value(t0.address, ?) not like ?` |
| `startsWith` / `endsWith` / `contains` | as `like`, the affix pattern bound (plus `escape ?` when escaping changed it) | as `like`, identically |
| `like(vo.field, p)` (case-insensitive) | `lower(jsonb_extract_path_text(t0.address, ?)) like lower(?)` | `lower(json_value(t0.address, ?)) like lower(?)` |
| `isNull(vo.field)` | `jsonb_extract_path_text(t0.address, ?) is null` | `json_value(t0.address, ?) is null` |
| `isNotNull(vo.field)` | `not jsonb_extract_path_text(t0.address, ?) is null` | `not json_value(t0.address, ?) is null` |
| `exists(Class.vo.single)` | `coalesce(jsonb_typeof(jsonb_extract_path(t0.address, ?)) = ?, false)` | outside the MariaDB lane (`m-dialect`) |

The path bind(s) precede the comparison bind. **The bind order and count are
per-dialect** (`m-dialect`): Postgres carries **one bind per path segment** (in
`path` order) then the value; MariaDB carries **one `'$.a.b'` path bind** then the
value — so a deeper path is three binds on Postgres but two on MariaDB. Because the
hole structure diverges, the `binds` are authored as a **per-dialect map**
(`m-case-format`):

```yaml
# eq(Customer.address.city, 'Oslo'):
- sql:
    postgres: select t0.id, t0.name from customer t0 where jsonb_extract_path_text(t0.address, ?) = ?
    mariadb: select t0.id, t0.name from customer t0 where json_value(t0.address, ?) = ?
  binds:
    postgres: ['city', 'Oslo']
    mariadb: ['$.city', 'Oslo']
# eq(Customer.address.geo.country, 'US'):
- sql:
    postgres: select t0.id from customer t0 where jsonb_extract_path_text(t0.address, ?, ?) = ?
    mariadb: select t0.id from customer t0 where json_value(t0.address, ?) = ?
  binds:
    postgres: ['geo', 'country', 'US']
    mariadb: ['$.geo.country', 'US']
```

The compared `value` is a **typed** `m-predicate` literal, and which form is bound
follows `m-dialect`'s two typed-cast tables. An attribute in the **cast** table —
the numeric family and `boolean` — casts the extraction to its declared neutral
type before comparing (the fragments in the table above show the uncast form; the
`greaterThan` rows show the cast one) and binds the **managed value** in that type: a
`numeric(p, s)` field binds the exact decimal rather than a JSON number, and a
`boolean` field binds the boolean. Each of the six **text-compared** types —
`string` included — compares the extraction directly against that type's
**comparison text** (`m-document-codec`): the characters the extraction itself
returns, which is the stored text as above. That set is fixed by comparison
behavior rather than by document form, so `numeric(p, s)` — a JSON string in the
document — is not in it. A `boolean` field cannot join them either, because the
two extractions disagree on its characters —
`jsonb_extract_path_text` returns `true` / `false` where `json_value` returns `1` /
`0` — so one bound text would match on Postgres and silently match nothing on
MariaDB. A future dialect with a different
document type — Snowflake `VARIANT` — uses its own extraction (a `VARIANT` path
expression) behind the same seam while preserving the path order and result
semantics. The independent `then.referenceSql` oracle spells the extraction a
**different** way per dialect, authored as a **per-dialect map** — Postgres uses the
native `->>` operator with an inline bare key (`t0.address ->> 'city'`), MariaDB uses
`nullif(json_unquote(json_extract(t0.address, '$.city')), 'null')` (a different
function family from the `json_value` golden; the `nullif(…, 'null')` restores the
absence collapse the `json_unquote(json_extract(…))` pair would otherwise lose on a
JSON `null` leaf) — each a different formulation from its golden extraction that the
harness asserts returns the same rows (`m-case-format`).

#### Value-object field operators

The range operators (`greaterThan` / `greaterThanEquals` / `lessThan` /
`lessThanEquals`) apply
the **typed cast** (`m-dialect`) to the extraction before the SQL comparison when
the attribute's declared type is in that seam's cast table, since text order is not
numeric order; over a type whose canonical spelling already orders as text they
compare the extraction directly. `between` follows the same rule and lowers to **one**
`<extraction> between ? and ?` — never a pair of
comparisons (`m-predicate`) — binding the JSON path first, then `lower`, then
`upper`. `in` lowers the membership over the extraction — the cast extraction for
a casting type — to Postgres `<extraction> = any(cast(? as <type>[]))` and MariaDB
`<extraction> in (?, …)`: the JSON path bind(s) first, then the list in `values`
order, as one array bind on Postgres and one bind per value on MariaDB. `notIn`
is the same fragment under a **leading `not`**, adding no bind.

The five string predicates apply **no** cast — their leaf is `String` by the
non-string-member rule (`m-predicate`), so the extraction is already the text they
match — and lower to `<extraction> like ?`, `notLike` to
`<extraction> not like ?` (the **infix** negation the scalar `notLike` renders, not
the leading `not` the membership and presence forms normalize
to). The bind order is the JSON path bind(s), then the pattern, then
the escape character when the affix escaping actually changed the literal; the
`escape ?` clause and its bind are emitted **only** then, exactly as the scalar
affix forms do. Under `caseInsensitive` both sides fold —
`lower(<extraction>) like lower(?)` — which changes no bind count. The worked
escape example is the scalar one applied to a nested extraction:
`contains(Customer.address.street, '50%')` binds the path, then `'%50\%%'`,
then `'\'`.

`isNull` lowers to `<extraction> is null` and `isNotNull` to a
**leading `not`** (`not <extraction> is null`) — the same negation normalization the
column `isNotNull`/`notIn`/`notEq` forms use. Because every not-present state casts
or compares SQL `NULL` (the absence-collapse rule, `m-predicate`), all of these
exclude the four not-present states identically, and `isNull` matches
exactly them:

```yaml
# greaterThan(Customer.address.geo.elevation, 8) — a float64 two-level path, cast:
- sql:
    postgres: select t0.id, t0.name from customer t0 where cast(jsonb_extract_path_text(t0.address, ?, ?) as double precision) > ?
    mariadb: select t0.id, t0.name from customer t0 where cast(json_value(t0.address, ?) as double) > ?
  binds:
    postgres: ['geo', 'elevation', 8]
    mariadb: ['$.geo.elevation', 8]
# isNull(Customer.address.geo.country) — the not-present collapse:
- sql:
    postgres: select t0.id, t0.name from customer t0 where jsonb_extract_path_text(t0.address, ?, ?) is null
    mariadb: select t0.id, t0.name from customer t0 where json_value(t0.address, ?) is null
  binds:
    postgres: ['geo', 'country']
    mariadb: ['$.geo.country']
```

The `then.referenceSql` oracle for a numeric predicate coerces a **different** way
per dialect (Postgres `(t0.address -> 'geo' ->> 'elevation')::double precision`,
MariaDB `nullif(json_unquote(json_extract(t0.address, '$.geo.elevation')), 'null') + 0`
— arithmetic coercion of an independent extraction rather than the golden's explicit
`cast(json_value(…) as double)`), each an independent formulation returning the same
rows. **All accepted not-present paths collapse identically on both dialects.**
The MariaDB golden extraction is `json_value` precisely because it maps an
explicit JSON-null occurrence or leaf — like a missing key and a SQL `NULL`
column — to SQL `NULL` (as Postgres `jsonb_extract_path_text` does), so every
accepted not-present state casts or compares SQL `NULL` and the absence-collapse
rule (`m-predicate`) holds portably. The compatibility corpus pins those paths on
Postgres **and** MariaDB (`m-value-object-013` asserts them at `geo.country`);
wrong-kind stored state is covered by classified invalid-data tests.

#### Quantifiers over a many value object

A `multiplicity: many` value object is an ordered JSON **array** in the same column
(`m-value-object`). Filtering it lowers through the `m-dialect` **array-traversal**
seam, which the two dialects spell with **different function families** (Postgres a
correlated `jsonb_array_elements` unnest, MariaDB the `json_contains` / `json_length`
containment family — `m-dialect` explains why MariaDB does not use `JSON_TABLE`).
The path segment(s) reaching the array are `?` binds (rule 4) exactly as for the
scalar extraction, so the `binds` are a **per-dialect map** (`m-case-format`); the
element alias is the next alias after the root (`t1`, or `t1`/`t2` for two
independent quantifiers).

**Both dialects guard against a non-array `many` value.** A quantifier
(`m-predicate`) reads a member that is a SQL `NULL` column, a missing key, an
explicit JSON `null`, a JSON scalar, **or a JSON object** as **zero elements**. A member stored as a non-array is a real state (the JSON is
schema-flexible), and each dialect's traversal MUST read it as zero elements, never
as an error or a spurious element. So the canonical fragment carries an
**array-type guard**:

- **Postgres** — the strict `jsonb_array_elements` **errors** on a non-array
  argument, so the array is reached through a `case` that yields the extracted
  value only when it is an array and an empty `[]` otherwise:
  `case when jsonb_typeof(jsonb_extract_path(t0.address, ?)) = ? then
  jsonb_extract_path(t0.address, ?) else cast(? as jsonb) end` — abbreviated
  `<arr>` below (binds: the path, the type name `array`, the path **again**, and
  `[]`; the path is bound **twice**).
- **MariaDB** — `json_length` / `json_contains` of a JSON scalar or object is
  non-zero / can match, so an array-type guard
  `json_type(json_extract(t0.address, ?)) = ?` (bind: the path, then the type name
  `ARRAY`) — abbreviated `<g>` below — precedes the containment/length test.

| Predicate | Postgres canonical fragment | MariaDB canonical fragment |
|---|---|---|
| bare `any(Class.vo.arr)` (non-empty) | `exists (select 1 from jsonb_array_elements(<arr>) t1)` | `<g> and json_length(t0.address, ?) > ?` |
| bare `none(Class.vo.arr)` (empty-or-absent) | `not exists (select 1 from jsonb_array_elements(<arr>) t1)` | `not coalesce(<g> and json_length(t0.address, ?) > ?, ?)` |
| `any(Class.vo.arr, eq(field, v))` | `exists (select 1 from jsonb_array_elements(<arr>) t1 where jsonb_extract_path_text(t1.value, ?) = ?)` | `<g> and json_contains(t0.address, ?, ?)` |
| `any(Class.vo.arr, between(field, lo, hi))` | `exists (select 1 from jsonb_array_elements(<arr>) t1 where jsonb_extract_path_text(t1.value, ?) between ? and ?)` | — outside the containment golden; reject per `m-dialect` |
| `any(Class.vo.arr, notIn(field, [v, …]))` | `exists (select 1 from jsonb_array_elements(<arr>) t1 where not jsonb_extract_path_text(t1.value, ?) = any(cast(? as text[])))` | — outside the containment golden; reject per `m-dialect` |
| `any(Class.vo.arr, startsWith(field, s))` | `exists (select 1 from jsonb_array_elements(<arr>) t1 where jsonb_extract_path_text(t1.value, ?) like ?)` | — outside the containment golden; reject per `m-dialect` |
| `any(Class.vo.arr, <conjunction>)` (one element) | one `exists` with every element predicate on the **same** `t1` | `<g> and json_contains(t0.address, ?, ?)` with a candidate object carrying every field |
| `none(Class.vo.arr, <compound>)` (no element) | `not exists (select 1 from jsonb_array_elements(<arr>) t1 where <compound on t1>)` | `not coalesce(<g> and json_contains(t0.address, ?, ?), ?)` |
| `all(Class.vo.arr, <compound>)` (every element) | `not exists (select 1 from jsonb_array_elements(<arr>) t1 where not (<compound on t1>) is true)` | — outside the MariaDB lane; reject per `m-dialect` |

On Postgres the array is reached with `jsonb_extract_path` (the **jsonb** sibling of
the `jsonb_extract_path_text` extraction — it returns the array, not text) inside the
`<arr>` guard and unnested by the **strict** `jsonb_array_elements`, so a NULL
column, a missing key, a JSON `null`, a JSON scalar, or a JSON object all yield
**zero** elements; an element's own field is read with the ordinary
`jsonb_extract_path_text` over the element alias `t1.value`. On MariaDB the
`json_contains(col, candidate, path)` predicate binds a candidate JSON document and
the array path; containment against an array is **any-element**, and a candidate
object with several fields forces one element to carry **all** of them
(same-element). The `<g>` guard is required because `json_length` of a JSON scalar
(or JSON `null`) is `1` and `json_contains` matches a JSON **object** that happens
to contain the candidate — either would wrongly treat a non-array `phones` as
present without the guard. The negated forms wrap the guarded containment / length
in `coalesce(…, 0)` so an empty array, a NULL column, **and** a non-array value all
fall on the matching side of the leading `not` — all indistinguishable here, exactly
as `m-predicate`'s quantifier carriers require.

**The candidate document comes from `m-document-codec`, and it is a third bind
form.** It is that module's `encodeCandidate` over the element's own shape: each
constrained path placed where the stored element would place it — nesting through a
`one` occurrence exactly as the document nests — and spelled with that leaf's
**document encoding**. Neither literal of the scalar split above works here, and
neither fails loudly: `json_contains` compares **JSON values**, so a `boolean`
element bound as the managed value its cast comparison takes gives the candidate
`{"flag": 1}`, which matches no element storing a JSON boolean, and a
`numeric(p, s)` bound the same way gives `{"amt": 1.50}`, which matches no element
storing the exact digit string `"1.50"`. A `date`, `uuid`, or `bytes` candidate a
host serializer produced would miss for the same reason — the stored element
carries the codec's canonical spelling and containment is exact. So the candidate
is built through the codec, never assembled around a predicate literal, exactly as
the atomic document write is; the dialect adapts the finished candidate to its
structured-document type at bind time.

**The candidate therefore rides the bind list as a document, not as its rendered
text**, exactly as the atomic value-object write's document does (below): the
serialized form is what the MariaDB adapter produces *below* this seam, so it is
neither this lowering's output nor a golden's authored value (`m-case-format`). A
golden that spelled the candidate as text would fix a key order and a separator
convention that nothing specifies, and two conforming implementations whose
serializers differ by one space would then disagree on a document
`m-document-codec` says is one value.

**One constrained path, one candidate key.** The lowering builds
`encodeCandidate`'s constraints from the element predicates of the quantifier's
`where`, one entry per constrained element-relative path. A conjunction that constrains the **same** path twice with the same value is
one constraint and collapses to one entry; one that constrains it with two
**different** values has no candidate at all — an object carries one value per key,
and dropping either constraint yields a candidate that matches elements the
predicate excludes — so it is outside the containment seam and MariaDB rejects it
with the capability diagnostic (`m-dialect`, "Scope of the containment golden").
Postgres, whose element predicates ride one alias rather than one object, lowers it
unchanged and answers with no rows.

```yaml
# any(Customer.address.phones, eq(type, 'home')):
- sql:
    postgres: select t0.id, t0.name from customer t0 where exists (select 1 from jsonb_array_elements(case when jsonb_typeof(jsonb_extract_path(t0.address, ?)) = ? then jsonb_extract_path(t0.address, ?) else cast(? as jsonb) end) t1 where jsonb_extract_path_text(t1.value, ?) = ?)
    mariadb: select t0.id, t0.name from customer t0 where json_type(json_extract(t0.address, ?)) = ? and json_contains(t0.address, ?, ?)
  binds:
    postgres: [phones, 'array', phones, '[]', type, home]
    mariadb: ['$.phones', 'ARRAY', { type: home }, '$.phones']
# any(Customer.address.phones, type='home' AND number='555-9999') — one element:
- sql:
    postgres: select t0.id, t0.name from customer t0 where exists (select 1 from jsonb_array_elements(case when jsonb_typeof(jsonb_extract_path(t0.address, ?)) = ? then jsonb_extract_path(t0.address, ?) else cast(? as jsonb) end) t1 where jsonb_extract_path_text(t1.value, ?) = ? and jsonb_extract_path_text(t1.value, ?) = ?)
    mariadb: select t0.id, t0.name from customer t0 where json_type(json_extract(t0.address, ?)) = ? and json_contains(t0.address, ?, ?)
  binds:
    postgres: [phones, 'array', phones, '[]', type, home, number, '555-9999']
    mariadb: ['$.phones', 'ARRAY', { type: home, number: '555-9999' }, '$.phones']
```

Two quantifiers joined by `and` — `and(any(phones, eq(type, 'home')), any(phones,
eq(number, '555-9999')))` — lower to **two independent** checks (Postgres two
`exists` subqueries with aliases `t1`, `t2`, each with its own `<arr>` guard; MariaDB
two `<g> and json_contains` conjuncts — each quantifier self-guards), so a row whose
two fields live in *different* elements matches — the discriminating contrast with
the one-element form above (`m-predicate`; corpus
`m-value-object-018` vs `-019`). The independent `then.referenceSql` oracle spells
the traversal a **different** way per dialect: Postgres the `@>` containment operator
(`t0.address -> 'phones' @> '[{"type":"home"}]'`, which natively returns false on a
non-array) and `jsonb_array_length` (under a `jsonb_typeof` guard), MariaDB an
array-type-guarded `JSON_TABLE(…)` element unnest (parse-only, executed against real
MariaDB — the element-unnest golden SQL cannot use, since its `COLUMNS ( … PATH '…')`
paths cannot be `?` binds and do not normalize). Corpus `m-value-object-021` /
`-022` pin the positive and negated element semantics against valid arrays and
accepted absence states. The wrong-kind collapse remains a lowering requirement
so predicates are total over invalid stored state, but invalid fixture rows are
classified at publication rather than used as ordinary result witnesses.

A range, a negated membership, or a string predicate inside a quantifier's
`where` composes the same way. The bind order is the guarded unnest's own binds first, then the
element path segment(s), then the predicate's own binds in authored order — `lower`
then `upper` for a range, the list for a membership (one array bind on Postgres),
the pattern (then the
escape character, when escaping applies) for a string predicate. Because the whole
range, list, or pattern rides **one** element predicate on **one** alias, a single
element must satisfy it (`m-predicate`):

```yaml
# any(Customer.address.phones, between(number, '555-0000', '555-1234')):
- sql:
    postgres: select t0.id, t0.name from customer t0 where exists (select 1 from jsonb_array_elements(case when jsonb_typeof(jsonb_extract_path(t0.address, ?)) = ? then jsonb_extract_path(t0.address, ?) else cast(? as jsonb) end) t1 where jsonb_extract_path_text(t1.value, ?) between ? and ?)
  binds:
    postgres: [phones, 'array', phones, '[]', number, '555-0000', '555-1234']
# any(Customer.address.phones, startsWith(number, '555-1')):
- sql:
    postgres: select t0.id, t0.name from customer t0 where exists (select 1 from jsonb_array_elements(case when jsonb_typeof(jsonb_extract_path(t0.address, ?)) = ? then jsonb_extract_path(t0.address, ?) else cast(? as jsonb) end) t1 where jsonb_extract_path_text(t1.value, ?) like ?)
  binds:
    postgres: [phones, 'array', phones, '[]', number, '555-1%']
# any(Customer.address.phones, notIn(type, [work])):
- sql:
    postgres: select t0.id, t0.name from customer t0 where exists (select 1 from jsonb_array_elements(case when jsonb_typeof(jsonb_extract_path(t0.address, ?)) = ? then jsonb_extract_path(t0.address, ?) else cast(? as jsonb) end) t1 where not jsonb_extract_path_text(t1.value, ?) = any(cast(? as text[])))
  binds:
    postgres: [phones, 'array', phones, '[]', type, [work]]
```

The MariaDB `json_contains` golden expresses **equality/containment** element
predicates only (`any` / `none` whose `where` is an equality or a conjunction of
equalities **over distinct paths**); every other element predicate — a range,
`notEq`, a membership, a string predicate, an `or` / `not`, two values for one path
— and every `all` need a set-returning unnest, which lies **outside what the
MariaDB containment seam can express**; a MariaDB implementation rejects them with a
capability diagnostic rather than lowering them (`m-dialect`, *The MariaDB lane*).
Postgres's `jsonb_array_elements` lowering is fully general; the corpus's
**dual-dialect** value-object quantifier coverage is equality-based accordingly, so
these forms carry a Postgres golden only.

#### Scalar collection quantifiers

A scalar collection is traversed exactly as a `many` value object is — the same
array guard (over the column itself when the collection is its whole value, or
over its document path), the same correlated `exists` on Postgres, the same
`<g>`-guarded `json_length` occupancy on MariaDB — and its element is the unnested
value `t1.value` rather than a document. An operation over the element reads
`m-dialect`'s **scalar element projection**: the element's declared JSON kind
guards a typed projection, so a wrong-kind or JSON-`null` element is an unknown
candidate rather than a coerced value:

```yaml
# all(Basket.scores, greaterThan(0)):
- sql:
    postgres: … where not exists (select 1 from jsonb_array_elements(case when jsonb_typeof(t0.scores) = ? then t0.scores else cast(? as jsonb) end) t1 where not (case when jsonb_typeof(t1.value) = ? then cast(t1.value #>> ? as bigint) end > ?) is true)
  binds:
    postgres: ['array', '[]', 'number', '{}', 0]
```

The binds run guard first, then each operation's kind and empty-path binds before
its own operands. A collection read through a single value object or a to-one
relationship lowers inside that step, or in the owner results of a joined target
(*Single-valued traversal*), its Boolean defaulting to the empty collection's
answer. Only bare occupancy has a MariaDB form (`m-dialect`, *The MariaDB lane*).

#### valueObject — atomic document write

A `valueObject` is **written atomically as one document** (`m-value-object`). On
an insert or an update the backing column takes **one bind** in the entity's
layout `Document` position, carrying the whole embedded composite; the write path
**never** decomposes it into path-level binds. Unlike the read extraction — whose
per-dialect function family and bind holes diverge (`json_value` vs
`jsonb_extract_path_text`, one `'$.a.b'` bind vs per-segment binds) — the write DML
is **identical on both dialects**: a plain column bind, no JSON function. The
document value itself is adapted to the dialect's structured-document type at bind
time (Postgres wraps it as `jsonb`, MariaDB serializes it to `json` text), so the
**hole structure is shared** and the `binds` are authored as a single flat array
(`m-case-format` — the shared-hole form), the document riding as one element:

```yaml
# insert one Customer, binding the whole address document in layout position:
- sql:
    postgres: insert into customer(id, name, address) values (?, ?, ?)
    mariadb: insert into customer(id, name, address) values (?, ?, ?)
  binds:
    - 100
    - Solveig
    - { street: 12 Aurora Ave, city: Tromso, geo: { country: 'NO' }, phones: [ { type: home, number: '555-0001' } ] }
# replace the WHOLE document (no path-level update, no merge):
- sql:
    postgres: update customer set address = ? where id = ?
    mariadb: update customer set address = ? where id = ?
  binds:
    - { street: 9 New Way, city: Stavanger }
    - 100
# null out a nullable value object → SQL NULL (the whole column, not a document of nulls):
- sql:
    postgres: update customer set address = ? where id = ?
    mariadb: update customer set address = ? where id = ?
  binds: [null, 100]
```

The value-object column appears in the `INSERT` column list and the `UPDATE`
`set` clause **exactly like a scalar column** — one `?` in its layout position,
after every scalar tier. A whole-document update **replaces** the column value;
there is no `UPDATE` of a path inside the document (`m-value-object`). A null bind
stores SQL `NULL`. On a temporal owner the same document rides milestone chaining
like any scalar column (the milestone-chaining write sequences above); there is no
value-object-specific write machinery. The harness proves each form by **applying**
the golden DML and reading the resulting `then.tableState` document back (decoding
the structured-document column to its JSON value so both dialects compare
against the authored document), the write-sequence oracle (`m-case-format`) — corpus
`m-value-object-025` (insert), `-026` (whole-document update), `-027` (null-out).

### Relational Document Layout — document-path predicates and ordering

Under Relational Document Layout a predicate or ordering term over a
document-resident member lowers through the **same** `m-dialect` extraction and
typed-cast seams the nested value-object forms above already use. Two things
change, and nothing else does.

**The extraction target and path come from Member Placement, not from a string.**
The member's placement (`m-storage-layout`) supplies the Structured Column and
the complete Document Path; SQL binds that path's segments in the dialect's own
shape and never re-splits an authored dotted spelling, appends an occurrence name
by hand, or reconstructs a path from member names. A document-resident top-level
Attribute is a one-segment path — the ordinary scalar comparison that would have
been `t0.display_name = ?` under Columns layout becomes an extraction over
`t0.payload` with one path bind.

**Whether the extraction casts is fixed by the declared Neutral Type.** The
extraction yields text, and `m-dialect`'s two typed-cast tables say which types do
what: a member of the **numeric family** — `int32`, `int64`, `float32`, `float64`,
`numeric(p,s)` — and a `boolean` member cast through the typed-cast form before
comparing, exactly as a numeric value-object field does; each of the six
**text-compared** types — `string`, `bytes`, `date`, `time`, `timestamp`, `uuid` —
compares the extracted text directly, with no cast, because the canonical Wire
spelling `m-wire` defines and `m-document-codec` stores already equates and
orders correctly as text. Which family a type falls in is a comparison-behavior
question, not a document-form one: `numeric(p, s)` encodes as a JSON string and
casts with the numeric family regardless. Those two tables are closed over the
declarable types, so no document-resident member is left without a comparison
form.

**Which literal is bound follows the same split, and the two are not
interchangeable.** A text comparison binds the type's **comparison text**
(`m-document-codec`) — the characters the extraction itself returns, which for
those six spellings is the stored text unquoted. A cast comparison binds the
**managed value in its declared Neutral Type**, because the cast has already moved
the comparison into the engine's own type system. Neither side may substitute the member's document
encoding for the other's answer:

- a `numeric(p, s)` member encodes as an exact digit string, so there is no
  encoded JSON number to bind; producing one would compare
  `cast(<extraction> as decimal(p, s))` against a binary float and match every
  stored decimal that rounds to the same float, not the one that equals the
  literal;
- a `boolean` member encodes as a JSON boolean, and the two dialects extract it as
  different characters — `true` / `false` on Postgres, `1` / `0` on MariaDB — so it
  has no comparison text at all and compares through its cast instead.

Everything else is unchanged: the absence collapse, the operator-by-operator
fragments, the negation normalizations, the per-dialect bind-hole divergence that
makes `binds` a per-dialect map, and the `many` traversal seam with its MariaDB
containment scope.

#### Variant partitioning for a non-uniform path

A shared table-per-hierarchy document is **heterogeneous**: two disjoint sibling
branches may derive one Document Path (`m-storage-layout`), and a subtype-only
member's key is simply absent from a sibling variant's document. A cast over such
a path must therefore never evaluate against a row of the wrong variant.

**When a path is applicable to every concrete variant the statement selects,
nothing changes**: one statement, one extraction, the tag predicate composed as
today. Existing uniform-path statement counts, bind order, and golden SQL do not
move.

**When a path is not applicable to every concrete variant the statement selects,
the read is partitioned by variant** as one `union all` of tag-filtered branches,
so each branch's extraction and cast see only rows of its concrete variant. The
branches retain canonical concrete order and branch-local bind order; the read
remains one statement and one Database Call.

The branches are exactly the statement's selected composed variants, so a row
whose stored tag names no composed concrete subtype matches no branch. It never
reaches row construction — it is neither returned nor diagnosed — even where a
disjunct applicable to every variant would otherwise admit it. This exclusion is
a known limitation of the partitioned shape, not an eligibility rule other
statements share: an unpartitioned abstract-root read still admits and diagnoses
such a row (`m-inheritance` *Partially composed families*), and the query's
predicate is never copied into its Include child levels, which keep their own
eligibility.

Each tag-filtered branch is an optimizer barrier, not a flattenable derived
table. PostgreSQL appends `offset 0` to the inner tag-filtered SELECT; MariaDB
appends `limit ?` and binds its unsigned maximum row count,
`18446744073709551615`, immediately after the tag bind. These dialect forms
prevent the outer cast predicate from being pulled into the base-table scan, so
the tag filter completes before any variant-specific extraction or cast is
evaluated.

A locking partitioned read wraps that union as a derived identity relation,
joins it back to the shared TPH base Table on every primary-key column, projects
from the base alias, and applies the dialect's read-lock suffix to the outer
SELECT. PostgreSQL qualifies `for share` with that base alias; MariaDB's
`lock in share mode` is unqualified. The derived relation projects only the
identity needed for the join, so casts remain isolated in tag-disjoint branches
while the returned base rows—not a materialized derived result—are locked in one
atomic acquisition. Ordering, limit, projection order, result form, and document
decoding retain the same outer-read rules as an unpartitioned TPH
read, save that a locking offset page selects its window inside its candidate
relation rather than on the locking select (*Offset pages*).

Partitioning is required rather than merely preferred, because the alternative
was measured not to hold. Wrapping the cast in a tag-aware `case` is not
sufficient on PostgreSQL, whose documented constant-folding of a `case` branch
can raise from a branch no row reaches; and placing the tag predicate elsewhere
in the `where` clause is plan-dependent, since a subquery that becomes an
optimization barrier evaluates the cast before the filter. MariaDB fails
differently and worse: a failed `CAST` in a non-data-modifying statement is a
warning rather than an error under every `SQL_MODE`, so the same query returns a
**silently coerced** value instead of raising. One engine's hard error and the
other's wrong answer are not a portable contract, which is why the guard is a
statement-shape rule rather than an expression-shape rule.

A **broad polymorphic read** resolves the variant tag first and decodes only that
variant's applicable document shape, so projection needs no partitioning: the
Structured Column is projected as its document read pair and the row transform
chooses the shape from the resulting `StructuredDocument`.
Under table-per-concrete-subtype each branch projects its own Structured Column
and decodes against its own applicable shape before the union result is
normalized.
