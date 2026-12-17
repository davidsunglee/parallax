# m-sql — SQL Generation & Equivalence Contract

`m-sql` lowers resolved reads and Planned Steps to canonical SQL and
binds for the selected [dialect](m-dialect.md).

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
- a structural bind with no declared type — a MariaDB JSON path, a discriminator tag, a
  row cap — that is already an ordinary Wire Value reports as itself.

A carrier with no such report is a SQL-generation error rather than a guessed
encoding.

## The equivalence contract

Match the case's [read result](m-case-format.md#read-result-form)
(`then.rows`, `then.graph` or `then.graphs`) and cross-check against
`then.referenceSql` where `m-case-format` calls for it. Each normalized
statement must match the dialect's `sql` in `then.statements`.
The implementation may use any intermediate representation.

## Canonical normalization rules

The same rules normalize emitted SQL and define the required form of golden SQL.

1. **Read aliases.** Qualify columns by alias. Number table sources
   `t0, t1, …` in left-to-right textual order, continuing across sibling
   and nested subqueries. Restart only for independent `union all` branches,
   a locking offset page's candidate relation, and a locking union's
   lock enclosures and candidate relation. Reassociate `and` and `or` chains
   to left-deep spines.
2. **Lowercase keywords and identifiers.** SQL keywords and unquoted identifiers
   are lowercased.
3. **Whitespace collapsed.** Runs of whitespace collapse to a single space;
   no leading/trailing whitespace; canonical single-space token separation.
4. **Bind placeholders.** Represent parameters as `?` and list `binds`
   in left-to-right placeholder order.
5. **Deterministic clause order.** Clauses appear in the fixed order
   `select … from … [where …] [order by …] [limit …]
   [offset …]`. Two reads emit `offset`: an offset page's window binds it as
   `offset ?` directly after its `limit ?` (*Offset pages*), and the
   optimizer-fence form's dialect-owned fenced branch ends in the literal clause
   `offset 0`. One read prefixes the order: a capped locking union read declares
   its candidate relation as `with p as (…)` before its `select` (*Locking union
   read*).

Every runner re-renders rules 2, 3, 5 and boolean reassociation, rejecting
incorrect read aliases, unqualified read columns and inline parameters.
Golden SQL must already satisfy `normalize(sql) == sql` (`m-case-format`,
layer 3). Structural literals remain as specified, including `1 = 0`,
`select 1`, the optimizer fence `offset 0` and Postgres document path segments
(`m-dialect` *Nested extraction form*). Other offsets are binds.
Rule 1 covers reads, including key selections nested in readless writes.
DML uses bare columns and an unaliased target unless its template below
specifies aliases.

## What is normative vs. dialect-local

Logical results are invariant across dialects. The [dialect](m-dialect.md)
chooses physical types, casts and SQL spellings.

### The cross-dialect cases (Postgres + MariaDB)

Cases with both dialect keys run on both databases. Identical SQL can
bind different physical values (native infinity versus max sentinel).
Membership and shared locks illustrate different SQL for the same result.

## Read projection

The model, target, result narrowing and result form determine the
projected slots. No caller selects a subset. Filtering, ordering and
limits do not change these slots. Stream captures are additional metadata
(*Continuation coordinates*). Internal row acquisitions project what the
write needs (`m-unit-work` *Row acquisition*).

The target's Concrete Selection fixes the logical cells and their mappings
to each physical Table (`m-storage-layout`).

For each physical branch, SQL selects from the layout values as follows:

1. Project every applicable Attribute slot regardless of tier. Scalar
   collections use classified collection decoding.
2. Project the table-per-hierarchy discriminator iff the queried target
   is abstract, even when narrowed to one concrete.
3. Project every applicable top-level Value Object `Document` slot on
   instance-form reads. The codec classifies the occurrence from its
   `DocumentRead` before any occurrence cursor exists.
4. In a table-per-concrete-subtype union append `family_variant` to each
   branch. This literal, typed `NULL` padding and collision-safe aliases
   are SQL renderings, not layout slots.
5. Project a Relational Document Layout's Structured Column exactly once
   if a requested member uses a Document Path, or the read is instance-form
   or retains a Predecessor Row. This includes a stored document with no
   declared resident members. Otherwise omit it. Classify requested members
   through `m-document-codec` as for direct slots. The raw document belongs
   to the observation, never to the result fields.

Within one Table, selected physical slots retain `TableLayout.columns` order:
`Identity`, `Discriminator`, `Domain`, `Temporal`, `Audit`, then `Document`, with
stable declaration order inside each tier. A cross-table
table-per-concrete-subtype union uses the Concrete Selection Mapping's one
logical cell sequence and aligns each branch through its mapped table's
Column-or-absence entries. Duplicate removal is by declaration identity, never by
a Column or result-key spelling. Per-type rendering seams — the `bytes`
`encode(t0.payload, ?) payload_hex` form (`m-dialect` *Bytes cell*) or reserved-word
quoting `t0."order"` — render a selected slot without changing its position.

### Document cells

Every selected `Document` slot projects as one cell, its slot expression, or the
typed `NULL` placeholder for an absent branch Column. The statement names these
cells for `m-db-port`, which returns one `DocumentRead` under the ordinary result
key: `NoDocument` for SQL `NULL` and a whole-cell JSON null alike, or
`StructuredDocument(document)`. Pass it unchanged to classified materialization or
retain the document unchanged for observation.

### Result form

Caller and case reads are **instance-form** at the root and every child
level. Each entity's documents travel in its own statement. See
`m-case-format` *Read result form* for assertions. A write's row acquisition
constructs no instance. Its **predecessor projection** includes every
declared Document slot when retaining a Predecessor Row (`m-planned-step`).

## Physical DML ordering

An `INSERT` lists the caller-present and framework-derived cells, and an `UPDATE`
the present assignable cells after excluding semantic keys and gates from the `set`
clause, each in the concrete Entity's complete Table slot order (`m-storage-layout`).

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

Include each executed resident member once in canonical logical placement
order, including its binds. A top-level Value Object assignment replaces
one entire subtree with the encoded object or ordered array, and an assigned
nullable member with no value removes its key. Keys outside the assignments
survive. No ordinary update binds the whole Structured Column or reads it
first for a readless write.

An `INSERT` binds the Structured Column exactly once, as one complete encoded
document, in its layout position — the same shape a conventional Value Object
column already has. A temporal successor is an insert, and the document it binds
is the one `m-write-payload` prepared, carrying the predecessor's retained
undeclared keys outside the successor's executed assignments.

## Per-operator SQL emission

Canonical Postgres fragments for `m-predicate` follow.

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
| `in` over an empty list | `(t0.col is null and null)` |
| `notIn` over an empty list | `not (t0.col is null and null)` |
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

Authored membership binds values in list order. Child fetches bind the
**deferred key set** of distinct gathered parent keys where the
membership appears, preserving surrounding bind order. An empty gathered set
issues no statement.

An empty authored list binds nothing and has one form on every dialect,
`(t0.col is null and null)`: false for a subject that is not null, and unknown
for one that is. An empty array is no substitute, since `t0.col = any('{}')` is
false for a null subject and its negation would select that row.

Postgres uses one array carrier and the `m-dialect` array parameter cast
for the comparison type. Elements are managed values of the declared type,
except that text-compared document extractions use canonical comparison
strings. MariaDB uses `t0.col in (?, …)` with one bind per element.

### Normalization notes (the surprising fixed points)

Use a leading `not` for `not t0.col is null` and `not t0.col in (…)`.
Function names are lowercase with no space before `(`.

### Wildcard / escape rendering

For the affix string forms the wildcard chars are placed by the implementation and
the literal value is escaped: `contains '50%'` lowers to
`t0.sku like ? escape ?` with binds `['%50\%%', '\\']`, so the embedded `%` is
matched literally. `like`/`notLike` pass the bind through verbatim (the value is
already a pattern, no escape clause). The `escape ?` clause and its second bind
appear **only** when escaping actually changed the literal: `startsWith 'A-'`
lowers to the bare `t0.sku like ?` with a single `'A-%'` bind.

### `order by` key terms

Emit comma-separated terms in authored order. Non-nullable keys always
use `t0.col [asc|desc]`. For nullable keys [Null Placement](m-dialect.md#null-ordering)
defines the whole term, including any leading rank.

### Continuation coordinates — capture, seek, rebind

Use one resolution rule per Continuation Order term for ordering,
capture and seek. Repeat each document extraction, with its own path binds where
the dialect binds a path.

**Capture.** Append one hidden cell per term in order, as
`<expression> parallax_seek_N`. Allocate from 0, skipping allocated names
and every authored result key in the model (all physical Column names
and document-resident member spellings used by fan-out).

Always emit the compared expression separately, even when already
projected. Use the qualified Column or the dialect's extraction with
its declared cast. Capture inside each table-per-concrete-subtype
branch. When ordering a variant-partitioned union by wrapped aliases,
capture and compare those aliases as rendered, including hex TEXT for
`bytes`. Keep the raw coordinate usable after connection release,
without decoding it, admitting it as a managed value or publishing it.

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

`<strict>` is `>` ascending and `<` descending. Disjoin surviving branches
and group every top-level `or`, even inside a lone branch. Use `1 = 0` if
none survive. Follow the **emitted** NULL placement even for invalid
stored data: authored for nullable terms, native for others.

**Direct leading Column.** For a non-null leading carrier always hoist
`col >= ?` (ascending) or `col <= ?` (descending) as a top-level conjunct
for index seeking. If NULLs sort last, add a disjoint second branch with
the caller's predicate and `col is null`, without seek ties. Each branch
carries the page order and limit. Combine with `union all`, ordering by
the capture aliases outside and applying the same limit again. With
NULLs first use only the range branch.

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
observes*). Include temporal edges in the key and compare encoded keys
through the same lossless projection. Acquire locks atomically in one
statement. For multiple base Tables see *Locking union read*.

Never hoist a document-resident leading term. Test its placement without
binding a path for expressions that will not be emitted.

**Rebind.** Each comparison binds its carrier in the form its own expression
compares — a direct Column in the engine's own column type, a document extraction
that casts in the declared type, and one that does not — a wrapped union's
already-encoded `bytes` alias included — as the codec's comparison text. That is
the split an authored predicate over the same member already takes. One carrier
is neither: the open upper bound of a temporal interval reads back as the
`m-core` temporal sentinel, which is a member of no declared value space, so it
crosses as a framework bind whose canonical Wire report is the `infinity`
literal — the form a written temporal row already binds it in.

Report every reachable coordinate as in *Binds and their canonical
report*, including extraction text or the engine's cast result for
nonconforming stored data. A direct Column outside its declared type
has no canonical report and is unreachable under conforming DDL.

Seek binds append after the caller's authored predicate binds, so bind order stays
caller-first; the ordering clause's own path binds follow them, and the cap last.
In a two-branch continuing page all binds of the non-NULL range branch precede all
binds of the NULL-tail branch. In PostgreSQL's locking form, the outer projection's scalar
encoding and capture-path binds precede both branches. Encoded base-key expressions in
the identity join follow both branches in physical-key order, followed by the outer
physical ordering's path binds and the cap. All three cap binds carry the same requested page size. A capture cell's path
binds precede every bind below them in the select projecting the cell — a wrapped
`union all`'s branch binds included.

### Clause order

Follow rule 5. Stream captures belong in the select list and the
seek in `where`.

### Offset pages

An offset page in Continuation Order binds `limit ? offset ?` (requested
root count, skipped count, including zero), without captures or seek.
Where `m-read-delivery` requires no statement, emit nothing.

Place an unlocked page's window outermost, retaining each document
branch's optimizer fence. Also bound each table-per-concrete-subtype
union branch by count plus offset. Apply the offset only outside.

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

Restart aliases in `p`. As in the locking continuation, compare encoded
keys through the same lossless projection. Lock only delivered roots
and lookahead, atomically. For variant partitioning keep all tag-filtered
branches and the window in `p`. For multiple base Tables see *Locking
union read*. Rule 4 places outer projection binds before `p`'s, then
identity-join binds before outer ordering binds.

## Relationship predicates

Use a correlated `exists` over the compiled relationship join. Append
the quantifier's relative `where` with `and` in the related entity's scope.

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
(*Shared to-one joins*). `then.referenceSql` uses an independent
subquery formulation (`m-case-format`).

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
proven navigations reads them as `left join`s following that row's own table.

A join's `on` is its correlation, then its visibility terms, then its target's tag
guard. Joins appear in the order their occurrences are first demanded, each after
the join it is reached from, so they take their aliases (rule 1) and push their
binds before anything in the `where`. Every demand reaching the same
**occurrence** — the same relationship direction from the same source, with the
same target family and visibility, in the same lexical scope — reads the same
join, including common prefixes. A missing target supplies SQL `NULL`.

A presence test or relationship match reached through proven navigations tests its own
target at the joined prefix, without the scalar form's `coalesce`: a missing
prefix correlates nothing. Where another demand joins the target, test
its first physical primary-key Column for presence (`not t1.id is null`)
or absence (`t1.id is null`).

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
absent target's answer — `false` for `any`, `true` for `none` and `all`.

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
wherever the database evaluates the term.

A readless predicate write (`m-predicate-write`) has no `from` of its own to join.
Where a demand of its predicate reads a shared join at the target's own row, the
write instead **selects its keys**: a read of the target's Table, aliased `t0`,
projecting every Column of its physical primary key in key order, followed by
the joins and `where` a read of the same predicate renders — every demand
planned, placed, and guarded as there — and the write tests its own key's
membership in it, the key a parenthesized row where it has several Columns.
The selection's binds follow the `set` assignments' binds.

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
  family's canonical Entity Identity order (`m-inheritance`), excluding siblings.

- **`table-per-concrete-subtype`** — each concrete subtype has its own table, so
  the navigation is a **grouped `OR` of one correlated `EXISTS` per effective concrete
  subtype**, in the family's canonical **Entity Identity order** (`m-inheritance`; a
  single concrete is one ungrouped `EXISTS`).

An `any` or `none` whose `where` narrows the element may open only the branches the
selection reaches. `all` never drops a branch: its counterexample may live in any
of them, so every branch is searched and `not (… or …)` negates the group.

## Deep fetch — one statement per navigation

Emit the root query, then one instance-form child statement per nonempty
fetch, including correlation keys. [Read planning](m-read-planning.md#deep-fetch-one-query-per-non-empty-fetch)
owns the `1 + L` upper bound, including empty targets and back references.
Use deferred key-set membership for the distinct parent keys. A path-root
guard restricts the first fetch's key gathering only. It emits no SQL
of its own.

For a polymorphic navigation use the inheritance rules below. Only
an authored narrowing resolving to one concrete makes that concrete
the child target. Otherwise retain the declared target, even for an
abstract root with one composed concrete. On a shared Table append
any tag predicate after the membership. In a concrete-table union
repeat the same gathered keys and any as-of fragment per branch.
Apply relationship ordering to the union's result aliases through
`u` (*Ordered or limited abstract read*).

## Temporal predicates and write sequences

### As-of read predicates

An `asOf` / defaulted as-of pin lowers to an **auto-injected** interval predicate
(the user never writes it). For the Transaction-Time dimension pinned to
coordinate `d`, with the exclusive `[in_z, out_z)` closure:

| Pin | Canonical predicate fragment | Binds |
|---|---|---|
| Latest | `t0.out_z = ?` | `[infinity]` |
| finite instant `d` | `t0.in_z <= ? and t0.out_z > ?` | `[d, d]` |
| `history` | no predicate on this dimension | none |
| `asOfRange(from, to)` | `t0.in_z < ? and t0.out_z > ?` | `[to, from]` |

Bind the dialect's infinity for the open end. Append injected predicates
with `and` [after the user predicate](../compatibility/cases/m-temporal-read-005-as-of-latest-with-predicate.yaml).
Project interval bounds as Temporal slots.

### Milestone-chaining write sequences

Transaction-Time-Only steps use the root's finite `txInstant` in this order:

| Mutation | Golden DML |
|---|---|
| **insert** | `insert into balance(cols…) values (?, …, ?)` with `in_z = txInstant`, `out_z = infinity` |
| **amend** (close) | `update balance set out_z = ? where bal_id = ? and out_z = ?` — binds `[txInstant, pk, infinity]` |
| **amend** (chain) | `insert into balance(cols…) values (?, …, ?)` — new current row, `in_z = txInstant`, `out_z = infinity` |
| **terminate** | the close `update` only (no insert) |

Canonical `insert into balance(…)` has no space before the column list.
Only Optimistic appends `and in_z = ?` to the close, binding the
Transaction-Time start last. Each close, guard, revision and removal must
affect one row (`m-unit-work` *Affected-row enforcement*), counted per
source ordinal even for *Grouped effects*.

### Bitemporal as-of reads (both axes)

Conjoin injected fragments and bind in axis rank order, Valid Time then
Transaction Time.

### Bitemporal write sequences — the rectangle split

For a close use
`update position set out_z = ? where pos_id = ? and thru_z = ? and out_z = ?`
with `[txInstant, pk, observedValidEnd, infinity]`. Address each
rectangle by the key and every axis end in rank order, including its
own finite or open Valid-Time end. As above, only Optimistic appends
`and in_z = ?` with the starting Transaction-Time gate bound last.

Render the openings `m-temporal-write` produces for the requested window
(through infinity if unbounded) as ungated inserts after the closes.
Each row binds its own Valid-Time bounds and `[txInstant, infinity)`
in Transaction Time. An insertion alone closes nothing. See *Requested
ranges* for successor order and *Batched insert / update* for grouping.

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

At flush an observed write acquires current coverage overlapping the
parts of its requested extent the unit does not already hold (`m-temporal-write`).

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

Pack parts across objects in an acquisition span (`m-unit-work` *Shared
coverage acquisition*), counting each interval or current row toward the
bound. Keep each object's key beside its own parts.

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

### Read-lock suffix

Apply the [dialect](m-dialect.md) suffix exactly when the read's owner
requests a shared lock. It comes last: `for share of t0` on Postgres,
`lock in share mode` on MariaDB. See *Offset pages* and *Locking union read*
for the selects that carry it.

### Batched insert / update

Batch inserts of one Entity in one multi-row `INSERT` subject to dialect
bind limits. Postgres uses `insert into <table>(…) select * from
unnest(cast(? as <type>[]), …)`, one array per Column.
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
limit (`m-dialect` *Bind parameter limit*).

A single-row insert keeps `values (?, …)` with one bind per cell on every
dialect.

Separate single-entry inserts of one entity naming the same members — inserts
of distinct objects one Write Group lays out together (`m-unit-work` *Write
Group formation*) — take the same multi-row form when they are adjacent, each
row still its own Planned Step (`m-execution` *Flush execution*).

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
table-per-hierarchy tag guard follows the membership as it follows a single key.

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
returning v.ord`.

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
value every row shares by construction binds once: the table-per-hierarchy
tag, the open Transaction-Time end every current milestone's address names, and
the keys a Postgres document mutation removes. The assignments render in the clause grammar a lone
statement's do, each value read from its source column where the lone form
binds `?`, with the version advance last: a Column takes `col = v.cN`, a guard
assigns its Transaction-Time start to itself as `in_z = t.in_z`, and the shared
Structured Column takes the dialect's sourced document mutation expression over
`t.<column>` and its source column, which binds nothing of its own beyond those
removed keys (`m-dialect` *Document mutation-expression form*). An assigned
member with no value is left out of its effect's object, so no element of that
column is SQL NULL.

The predicate is the lone statement's, each conjunct qualified by `t` and each
per-row operand a source column: the key, then the tag guard, then each axis
end of a milestone address in canonical order, then the gate.

Binds follow the text: any removed keys, then the source arrays, then the tag
and each shared open end. A dialect without array parameters has no grouped effect.

## Versioned UPDATE and DELETE

For a versioned entity bind the framework's version advance last in
`set`. An empty update emits no DML (`m-unit-work` *Empty updates issue
no DML*). A keyed delete assigns nothing.

Both verbs append `and version = ?` after the key and any tag guard
only under Optimistic. Bind the version the write starts from, including
[the caller's precondition](../compatibility/cases/m-concurrency-027-a-target-patch-gates-on-its-callers-version.yaml)
for a target write. The caller cannot assign the version itself.
Under Locking omit the gate but keep the update's advance. Enforce
the affected count per step (`m-unit-work` *Affected-row enforcement*).

### No versioned set-based update

Versioned writes cannot use shared key membership or predicate selection
(`m-predicate-write`). Each keyed effect stays a per-object step even
when *Grouped effects* uses one statement with per-row gates and advances.

### Versioned-read projection

Project the version as an Attribute slot (*Read projection*).

## Metamodel-extension lowering — inheritance + valueObject

### Inheritance — table-per-hierarchy lowering

A shared table uses the root's framework-owned `tag.column` to distinguish
concrete subtypes by `tagValue` (`m-inheritance`).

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
| several concrete subtypes (abstract subtype, or a narrow) | `t0.kind in (?, …)` | `[<tagValue>, …]` (canonical Entity Identity order) |

Apply the table at roots, Include levels, shared joins, scalar fallbacks
and quantifiers. Even with one composed subtype, an unnarrowed abstract
root leaves unknown tags for row classification (`m-inheritance`).
An abstract subtype or authored narrow tests the tag even when its set
includes every composed concrete.

#### Grouped branch predicates

Guard a predicate on a concrete-subtype-declared Attribute by appending
that branch's tag predicate and binds. Group each `(branch predicate and
tag)` when combining branches with `or`. A single conjunction needs no group.

#### Abstract-read projection and `_type`

An **abstract-target** read must materialize complete concrete instances, so its
projection selects the complete Concrete Selection Mapping superset reachable from the
position plus the raw discriminator slot. The slot sequence follows
the shared Table Layout's semantic tiers; canonical concrete order from
`m-inheritance` remains the stable encounter order within a tier. A subtype slot
not applicable to a returned row reads back `NULL`. See the
[Animal projection](../compatibility/cases/m-inheritance-004-tph-abstract-root-read-animal.yaml).

Resolve the Wire key `_type` from the tag map at construction. A concrete
target supplies its own identity, projects its own columns without the
tag and filters by tag.

### Inheritance — table-per-concrete-subtype lowering

Each concrete table carries its full inherited chain in canonical Storage
Layout, without a tag column (`m-inheritance`).

#### Concrete-subtype read

When the queried position resolves to a **single** concrete subtype,
[read only its table](../compatibility/cases/m-inheritance-005-tpcs-concrete-read-invoice.yaml)
and project its Entity Layout columns. That subtype supplies `_type`, so
omit the tag predicate, `union all` and `family_variant` literal.

#### Abstract read — `union all` over the effective concrete tables

For two or more effective concretes emit one `union all` branch per
selected Table in canonical family order (`m-inheritance`). Restart aliases
at `t0` per branch.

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
`_type`. See the
[qualified variants case](../compatibility/cases/m-inheritance-120-qualified-duplicate-local-variants-graph.yaml)
for alias allocation when a physical column already uses `family_variant`
or `parallax_attr_0`.

#### Ordered or limited abstract read

A `union all` has no clause tail of its own, so an abstract read declaring `orderBy`
or `limit` wraps the whole union as the derived table `u` and applies the
result-shape tail (*Clause order*) against that alias. A **capped** read — a
`limit`, an offset page, a stream page — also **bounds each branch**: every branch
is parenthesized and ends with the read's ordering, taken against its own Table
as a single-table read of that Table takes it, then `limit ?` binding the
**branch bound** — the cap the outer select binds, plus an offset page's offset.
The rows the outer window keeps are among the first that many rows of their own
branches in that order. The [limited Document read](../compatibility/cases/m-inheritance-135-tpcs-union-limited.yaml)
binds one limit for each concrete table and one for the union.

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

Capture and rebind a `bytes` key as octets within its branch. The hex
text projected from it has the same order (`m-dialect`).

Project all result aliases through `u`. Each wrapped branch returns a
`Document` slot as one aliased cell, which the outer select projects through.
Order by allocated result aliases (capture aliases for streams). Apply
a document key's extraction and typed cast to the Structured Column's
alias outside and to each branch's own Structured Column inside.
`m-object-query` requires applicability across the position. Null Placement
uses declared nullability. The outer wrapper carries no lock.

#### Locking union read

For a shared row lock, each branch selects every cell from a **lock
enclosure**, a derived table holding that branch's own select with the
dialect's shared-row-lock suffix on its `t0`. Name enclosures `p1`, `p2`, …
in branch order. This locks the returned rows in one atomic statement.

**An uncapped read** — an eager read with no `limit`, ordered or not, and a deep-fetch
level — [encloses each branch](../compatibility/cases/m-inheritance-180-a-locking-union-read-locks-inside-each-branch.yaml)
with its unlocked projection, predicate and gathered-key membership, adding
the suffix inside.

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
concrete's Table also stores is never matched. The
[capped locking read](../compatibility/cases/m-inheritance-182-a-capped-locking-union-read-joins-its-candidates-back-per-branch.yaml)
matches the same variant literal the branch projects.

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

An empty effective concrete set emits no statement or probe. At the root
this skips descendants and ends a stream on the first page. An empty
Include target loads empty or null even with nonempty parent keys.
Other branches are unaffected (`m-read-planning`). A predicate matching
no stored row still executes. Within a relationship predicate use the
navigation's absent-candidate answer (*Correlated scalar subqueries*).

### Inheritance — concrete-subtype DML

A create / update / delete of an inheritance participant is a **concrete-subtype
write** (`m-inheritance`): the payload's accepted fields are exactly the target's
ancestry chain, `tag` / `tagValue` / `_type` are never authored, and the
target is a concrete subtype (an abstract-target or keyless set-based write is
refused pre-SQL, `m-case-format`). The DML shape depends on the strategy.

#### Table-per-hierarchy DML

On insert bind the subtype's `tagValue` in the `Discriminator` slot after
all `Identity` slots. On updates, deletes and temporal closes append the
**tag guard** `and <tag.column> = ?` immediately after the primary-key
equality.

**Version-gate composition.** A [versioned optimistic update](../compatibility/cases/m-inheritance-084-tph-optlock-composition.yaml)
advances the version in the `set`. Bind the assigned values, primary key,
tag and observed version in that order. A Locking update keeps the tag
guard and omits the version gate.

#### Table-per-concrete-subtype DML

Use ordinary single-table DML on the concrete subtype's own Table
without a tag guard. Insert present slots in Entity Layout order,
including inherited slots. Omitted nullable slots default to `NULL`.

### Inheritance — temporal composition

Apply `m-temporal-write` and `m-temporal-read` to the axes inherited
from the root, with the strategy's table routing and identity predicates.

#### Table-per-hierarchy temporal writes — tag-guarded closes, tag-set chains

Close or inactivate in the shared table. Bind the tag guard between the
primary key and the per-axis exclusive upper bounds, with any optimistic
`txStart` gate last. Each chained insert writes the full milestone row,
including the subtype's `tagValue` in layout order.

#### Table-per-concrete-subtype temporal writes — own-table routing

Close, inactivate and chain on the concrete subtype's own milestone
table without a tag guard.

#### Temporal abstract reads — per-branch as-of

On the shared table, project the raw tag and append the as-of predicate
after any tag predicate. For concrete tables, apply it within each branch
on its own alias, binding Valid Time first in each branch.
The [Rate read](../compatibility/cases/m-inheritance-093-tpcs-temporal-union-read.yaml)
shows both dialects projecting the inherited interval columns and casting
the placeholders for branch-specific columns.

### valueObject — structured-column read and filter

Under `Columns`, project the whole object as the Structured Column's
document cell. For inner fields use `m-dialect` nested extraction: literal
segments on Postgres, and on MariaDB one bind for the entire path before the
operands (`m-case-format` per-dialect binds).

Compare the [single-segment](../compatibility/cases/m-value-object-001-nested-eq.yaml)
and [nested](../compatibility/cases/m-value-object-002-nested-deep-eq.yaml)
equality cases for both dialects.

For typed `m-predicate` literals, follow `m-dialect`'s typed-cast tables.
Cast comparisons bind the managed value in its declared Neutral Type,
including exact `numeric(p, s)` and `boolean`. Uncast comparisons bind
`m-document-codec` comparison text.

#### Value-object field operators

Apply the scalar operator forms to the extraction, including typed
casts for ranges and membership, an empty list included. Bind each MariaDB
path before that operator's operands. Keep one `between`, membership's
dialect-specific list form,
infix `not like` and leading `not` for `notIn`, `notEq` and `isNotNull`.
Apply case folding to both sides and bind `escape ?` only where the
scalar form does. For `exists` on a single occurrence Postgres uses
`coalesce(jsonb_typeof(t0.address -> 'geo') = ?, false)`, outside the MariaDB
lane.

See the [numeric cast](../compatibility/cases/m-value-object-009-nested-gt-cast.yaml),
[absence](../compatibility/cases/m-value-object-013-nested-is-null-collapse.yaml)
and [empty membership](../compatibility/cases/m-value-object-080-nested-not-in-an-empty-list-excludes-absence.yaml) cases.

Every accepted absence state collapses to SQL `NULL` (`m-predicate`).

#### Quantifiers over a many value object

Reach a `many` array as above. Both dialects must treat SQL `NULL`, missing
keys and every non-array JSON value as zero elements.

- **Postgres** — an `any` or `none` inside the containment scope (`m-dialect`
  *Array traversal form*) tests `<path> @> cast(? as jsonb)`, where `<path>` is the
  unguarded document extraction of the array (`t0.address -> 'phones'`) and the
  bind is a one-element array of the `encodeCandidate` document. `@>` is false for
  a non-array and unknown for a missing array. A `where` treats unknown as false,
  so a positive `any` stands bare, which lets an expression index on the array
  serve it. `none`, and an `any` beneath a `not` that no enclosing `exists`
  separates from it, test `coalesce(<path> @> cast(? as jsonb), false)` and negate
  that. Every other quantifier unnests the array. The strict
  `jsonb_array_elements` **errors** on a non-array argument, so the array is
  reached through a `case` that yields the extracted value only when it is an
  array and an empty `[]` otherwise:
  `case when jsonb_typeof(t0.address -> 'phones') = ? then t0.address -> 'phones'
  else cast(? as jsonb) end` — abbreviated `<arr>` below (binds: the type name
  `array`, then `[]`). Allocate the next alias per unnesting quantifier.
- **MariaDB** — `json_length` / `json_contains` of a JSON scalar or object is
  non-zero / can match, so an array-type guard
  `json_type(json_extract(t0.address, ?)) = ?` (bind: the path, then the type name
  `ARRAY`) — abbreviated `<g>` below — precedes the containment/length test.

| Predicate | Postgres canonical fragment | MariaDB canonical fragment |
|---|---|---|
| bare `any(Class.vo.arr)` (non-empty) | `exists (select 1 from jsonb_array_elements(<arr>) t1)` | `<g> and json_length(t0.address, ?) > ?` |
| bare `none(Class.vo.arr)` (empty-or-absent) | `not exists (select 1 from jsonb_array_elements(<arr>) t1)` | `not coalesce(<g> and json_length(t0.address, ?) > ?, ?)` |
| `any(Class.vo.arr, eq(field, v))` | `t0.address -> 'arr' @> cast(? as jsonb)` | `<g> and json_contains(t0.address, ?, ?)` |
| `not any(Class.vo.arr, eq(field, v))` | `not coalesce(t0.address -> 'arr' @> cast(? as jsonb), false)` | `not coalesce(<g> and json_contains(t0.address, ?, ?), ?)` |
| `any(Class.vo.arr, between(field, lo, hi))` | `exists (select 1 from jsonb_array_elements(<arr>) t1 where t1.value ->> 'field' between ? and ?)` | — outside the containment golden; reject per `m-dialect` |
| `any(Class.vo.arr, notIn(field, [v, …]))` | `exists (select 1 from jsonb_array_elements(<arr>) t1 where not t1.value ->> 'field' = any(cast(? as text[])))` | — outside the containment golden; reject per `m-dialect` |
| `any(Class.vo.arr, startsWith(field, s))` | `exists (select 1 from jsonb_array_elements(<arr>) t1 where t1.value ->> 'field' like ?)` | — outside the containment golden; reject per `m-dialect` |
| `any(Class.vo.arr, <conjunction of equalities>)` (one element) | `t0.address -> 'arr' @> cast(? as jsonb)` with a candidate object carrying every field | `<g> and json_contains(t0.address, ?, ?)` with a candidate object carrying every field |
| `any(Class.vo.arr, <other conjunction>)` (one element) | one `exists` with every element predicate on the **same** `t1` | — outside the containment golden; reject per `m-dialect` |
| `none(Class.vo.arr, <conjunction of equalities>)` (no element) | `not coalesce(t0.address -> 'arr' @> cast(? as jsonb), false)` | `not coalesce(<g> and json_contains(t0.address, ?, ?), ?)` |
| `none(Class.vo.arr, <other compound>)` (no element) | `not exists (select 1 from jsonb_array_elements(<arr>) t1 where <compound on t1>)` | — outside the containment golden; reject per `m-dialect` |
| `all(Class.vo.arr, <compound>)` (every element) | `not exists (select 1 from jsonb_array_elements(<arr>) t1 where not (<compound on t1>) is true)` | — outside the MariaDB lane; reject per `m-dialect` |

On Postgres read element fields with `m-dialect` nested extraction on
`t1.value`. MariaDB binds `json_contains(col, candidate, path)` with one
candidate per quantifier. All constrained paths must match within one element.
Wrap negated guarded length and containment in `coalesce(…, 0)` under `not`.

Bind a document from `m-document-codec` `encodeCandidate` over the
element shape. The adapter handles serialization. Use each leaf's
document encoding and nest through `one` occurrences. Collapse equal
constraints on one path into one key. Different values for one path
require a MariaDB capability diagnostic. Postgres unnests them and evaluates
both on one alias. Containment compares each leaf as its document encoding, so a
stored leaf whose kind or spelling the model does not allow matches no candidate.

Compare the [single equality](../compatibility/cases/m-value-object-017-nested-any-element-eq.yaml)
and [same-element conjunction](../compatibility/cases/m-value-object-019-nested-exists-scoped-where.yaml).

Each quantifier has its own guard and alias or containment test. Bind
the guarded unnest first, then each MariaDB element path and its predicate's
operands in authored order. Wrong-kind collapse applies even over
invalid stored state. Publication owns classification.

Examples cover a [range](../compatibility/cases/m-value-object-050-nested-any-element-between.yaml),
a [prefix](../compatibility/cases/m-value-object-058-nested-any-element-starts-with.yaml)
and [negated membership](../compatibility/cases/m-value-object-051-nested-any-element-not-in.yaml).

For the containment capability boundary see `m-dialect`, *The MariaDB lane*.

#### Scalar collection quantifiers

A scalar collection is traversed exactly as a `many` value object is — the same
containment test and array guard (over the column itself when the collection is
its whole value, or over its document path), the same correlated `exists` on
Postgres, the same `<g>`-guarded `json_length` occupancy on MariaDB — and its
element is the unnested value `t1.value` rather than a document. An equality
inside the containment scope binds the one-element array of its value's document
encoding (`t0.tags @> cast(? as jsonb)` with `["gift"]`), so only an element of
the declared kind can match it. Any other operation over the element reads
`m-dialect`'s **scalar element projection**: the element's declared JSON kind
guards a typed projection, so a wrong-kind or JSON-`null` element is an unknown
candidate.

The binds run guard first, then each operation's kind and empty-path binds before
its own operands. A collection read through a single value object or a to-one
relationship lowers inside that step, or in the owner results of a joined target
(*Single-valued traversal*), its Boolean defaulting to the empty collection's
answer. Only bare occupancy has a MariaDB form (`m-dialect`, *The MariaDB lane*).

#### valueObject — atomic document write

Under `Columns` an assigned top-level occurrence takes one `?` in its
`Document`-tier position. Both dialects bind the whole document or SQL `NULL`
without a JSON function. The driver adapts the document to the dialect's
storage type. Under `Document` the same atomic replacement uses the shared
Column's mutation expression (`m-dialect`). See [`m-value-object`](m-value-object.md#writing--one-atomic-document-bind)
for the replacement boundary.

### Relational Document Layout — document-path predicates and ordering

Use Member Placement's Structured Column and complete Document Path
(`m-storage-layout`), spelling its segments in dialect order without rebuilding
the path from names. A document-resident top-level Attribute has one
segment. Apply the same extraction, typed casts, comparison binds,
absence collapse and traversal as for nested fields, including typed
extraction for ordering.

#### Variant partitioning for a non-uniform path

Use ordinary shared-table lowering when a path applies to every selected
concrete variant. Otherwise isolate extraction and casts in a single
`union all` of tag-filtered branches in canonical concrete order with
branch-local bind order. This remains one statement and one Database Call.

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

A **broad polymorphic read** resolves the variant tag first and decodes only that
variant's applicable document shape, so projection needs no partitioning: the
Structured Column is projected as its document cell and the row transform
chooses the shape from the resulting `StructuredDocument`.
Under table-per-concrete-subtype each branch projects its own Structured Column
and decodes against its own applicable shape before the union result is
normalized.
