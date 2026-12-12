# m-dialect — Database Dialect & Portability

Every dialect-specific SQL decision **MUST** be localized in a driver-free dialect
layer, separate from the code above it, and every concrete database answers each
decision in this catalog. The catalog is normative as a set of decisions and their
answers; how a binding factors them into operations, or delegates spelling to an
external SQL library inside `m-sql`, is the binding's own.
`m-dialect` depends only on `m-core`.

This mirrors Reladomo's `DatabaseType` seam — obtained from the connection
manager at every SQL decision point, never from a global registry.

## Selection belongs to the adapter that holds the connection

A `Dialect` is **selected by the concrete adapter** (`m-db-port`) that will
execute the SQL, and every runtime statement is spelled in the dialect of the port
that executes it. No process-wide dialect registry stands between them, so a caller
cannot compile for one database while executing against another.

The direction is one-way. An adapter declares its dialect; no code selects an
adapter, port, or connection *from* a dialect, and two adapters MAY declare the
same one. So whatever chooses a port has chosen the dialect, with no second
decision that could disagree with it.

Pure compile and lowering work, which holds no port, is told its dialect explicitly.

The rule binds the `Dialect` a statement is **spelled and executed in**. A
**requested dialect name** is a different thing and MAY accompany a port: it is
the caller's target, matched against what an implementation claims so that an
unclaimed target is refused — a refusal owed *before* any port is consulted,
which is why the name cannot be read off one. What such a name MUST NOT do is
decide how a statement is spelled. That `Dialect` comes from the executing port
alone, so no request can make a caller compile SQL for a database other than the
one about to run it.

The database seam comprises this **pure dialect / portability layer**
(`m-dialect`), an **abstract runtime database port** (`m-db-port`) implemented by
**N independently deployable concrete adapter artifacts**, and **error
classification** (`m-db-error`). The pure dialect layer performs **no I/O**: it
holds no connection, opens no socket, and imports no database driver. It is the
single source of truth for every dialect-specific string — SQL-fragment production
(SELECT shape, identifier quoting, row-limit clause, read-lock application) and the
neutral-type → column-type mapping. A dialect also states the portable rule for
reading a structured-document pair (*Document-read parsing*) and a `bytes` cell
(*Bytes cell*).

## The decision catalog

A `Dialect` is the abstract authority for every dialect-specific decision. With
the second concrete dialect (**MariaDB**) added behind the seam, the full
decision-point catalog covers every construct currently emitted. Two dialects legitimately make *different*
choices at each point; both are normative for their dialect (`m-sql`). The catalog
(derived from the research matrix, research §11):

| Decision point | Postgres (first concrete) | MariaDB (second concrete) |
|---|---|---|
| `dialect` identifier | `postgres` | `mariadb` |
| type mapping (neutral type → column type) | per the `m-core` Postgres column | per the `m-core` MariaDB column (see below) |
| **bytes projection** (`m-sql`) | `encode(col, ?) col_hex`, binding `hex` — lowercase | `hex(col) col_hex`, no bind — uppercase |
| **document-read parsing** | SQL-false presence → `SqlNull`; SQL-true presence + parsed `jsonb` datum → `StructuredDocument`, including JSON null | SQL-false presence → `SqlNull`; SQL-true presence + parsed `json` datum → `StructuredDocument`, including JSON null |
| **nested extraction form** (`m-value-object` / `m-sql`) | `jsonb_extract_path_text(col, ?, …)` — one `?` bind per path segment | `json_value(col, ?)` — one `?` bind for the whole `'$.a.b'` path (see below) |
| **typed cast form** (`m-value-object` / `m-sql`) | `cast(<extraction> as double precision)` / `… as bigint` (the `<extraction>::type` surface normalizes to the same) | `cast(<extraction> as double)` / `… as signed` (see below) — the numeric family and `boolean`; the six text-compared types compare as the canonical document text on both dialects |
| **array traversal form** (`m-value-object` / `m-sql`) | correlated `exists (select 1 from jsonb_array_elements(<array-guard>) t1 …)` — a set-returning unnest, the array reached through a `case`/`jsonb_typeof` guard so a non-array yields zero elements | the JSON **containment family** — `json_contains(col, ?, ?)` / `json_length(col, ?)` under a `json_type(json_extract(col, ?)) = 'ARRAY'` guard (see below) |
| **array parameter cast form** (`m-sql` membership, deferred key set, collapsed key target, multi-row insert, and grouped effect) | `cast(? as <type>[])` — the one list or key-set array cast to the array of the unmodified type its subject compares in, a collapsed update or delete's key membership over one such array per key Column, a multi-row insert's `select * from unnest(…)` over one such array per Column, and a grouped effect's `unnest(…) with ordinality` source over one such array per source column, returning each changed or removed row's ordinal (see below) | none — the list, key set, or collapsed key target expands to one placeholder per element, a multi-row insert is multi-row `VALUES`, and each keyed effect of a grouped effect runs as its own statement |
| **scalar element projection** (`m-predicate` scalar quantifiers) | `case when jsonb_typeof(t1.value) = ? then <typed projection of t1.value #>> ?> end` — the element's declared JSON kind guards the projection (see below) | none — a filtered scalar quantifier is outside the MariaDB lane and is refused (see below) |
| **single-object presence** (`m-predicate` `exists` over a value object) | `coalesce(jsonb_typeof(jsonb_extract_path(col, ?, …)) = ?, false)` | none — outside the MariaDB lane |
| **Boolean result envelope** (`m-sql` target-local narrowing with an operand) | `(coalesce((select array [ <boolean> ] …), array [ false ])) [ 1 ]` — keeps a selected target's unknown apart from an absent target (see below) | none — outside the MariaDB lane |
| **document mutation-expression form** (`m-storage-layout` / `m-sql`) | **merge** `col \|\| cast(? as jsonb)` — one object bind holding every assigned member, whatever their number | **native N-pair** `json_set(col, ?, json_extract(?, '$'), …)` — one call, one pair per assigned member (see below) |
| `SELECT` shape (column list, alias scheme) | `select t0.col, … from tbl t0 where …` | identical |
| identifier quoting | unquoted lowercase; `"…"` quote on demand | unquoted lowercase; **backtick** quote on demand (divergent quote char) |
| row-limit clause | `limit ?` | `limit ?` |
| **optimizer-fence form** (`m-sql`) | append `offset 0` to each tag-filtered branch; no bind | append `limit ?` to each tag-filtered branch; bind unsigned maximum `18446744073709551615` immediately after the tag bind |
| **read-lock application** (`m-sql` *Read-lock suffix*) | an object find that must take the shared row lock: `for share of t0` | an object find that must take the shared row lock: **`lock in share mode`** (no `for share`; MDEV-17514) |
| **schema DDL primitives** (`m-schema-delta`) | `create extension if not exists …` / `create table` / `alter table … add column` / `alter table … alter column …` / `create [unique] index … on …` / `drop index …`; a created temporal table carries its named key, interval checks, and immediate GiST exclusion inline, behind the `btree_gist` prerequisite; a created Document table carries its named root-object check `jsonb_typeof(<col>) = 'object'` inline | the same Table and Index statements, with `modify` restating a whole column and `drop index … on <table>` naming its Table, and no prerequisite, key name, interval check, or exclusion; a created Document table carries its named root-object check `json_type(<col>) = 'OBJECT'` inline (see below) |
| **identifier byte limit** (`m-schema-delta`) | 63 | 64 |
| **bind parameter limit** | 65535 | 65535 |
| **infinity representation** | native `'infinity'::timestamptz` | **max-sentinel** `datetime` (no native infinity) |
| error-code classification | SQLSTATE (`m-db-error`) | errno (`m-db-error`) |
| **unchanged-row count** (`m-unit-work` / `m-db-port`) | yes — an `UPDATE`'s count includes every row it matched | yes — every connection negotiates `CLIENT_FOUND_ROWS`, so an `UPDATE`'s count includes every row it matched (see below) |

The read-lock application and infinity representation are the original two
decision points the second dialect was chosen to exercise; they are detailed
below. The catalog also records the dialects' other settled divergences, including
the optimizer fence that protects tag-disjoint document casts. The divergent **type mappings** are
round-tripped against real MariaDB by the scalar witness (compatibility case
`m-core-004`), and the UTC-instant normalization + microsecond precision of
`datetime(6)` by the timestamp write cases (`m-core-002`/`m-core-003`). Error-code
classification is `m-db-error`.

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

Future dialects with a different document type, such as Snowflake `VARIANT`,
map the same `m-core` `json` neutral type behind this seam; the metamodel does not
name the concrete storage type.

### Nested extraction form (`m-value-object`)

Reading or filtering an inner attribute of a `valueObject` (`m-value-object`,
a dotted `m-predicate` path through the value object) is a text/value extraction from the
structured-document column, and its **spelling and bind shape are a dialect
decision** owned here — the algebra fixes only the path, not the SQL:

| Aspect | Postgres | MariaDB |
|---|---|---|
| extraction function | `jsonb_extract_path_text(col, ?, …)` | `json_value(col, ?)` |
| path binds | one `?` per path segment, in path order (`?, ?` for `geo.country`) | one `?` for the whole JSON-path string (`'$.geo.country'`) |

So the same nested read binds differently per dialect: Postgres carries the path
segments as *separate* key binds (`['geo', 'country']`), MariaDB carries a *single*
`'$.a.b'` path bind (`['$.geo.country']`). This is why a nested case's `binds`
are authored as a **per-dialect map** (`m-case-format`). The comparison value bind
follows the path binds in both. A future dialect with a different document type —
Snowflake `VARIANT` — slots its own extraction (`GET_PATH(col, '…')` / the `:`
path operator) behind this same decision point; nothing above the seam names the
extraction function.

**Why `json_value`, not `json_unquote(json_extract(…))`.** The MariaDB golden
extraction is `json_value` precisely because it maps an explicit JSON `null` leaf
— **and** a missing path, **and** a non-object intermediate descent — to SQL
`NULL`, exactly as Postgres `jsonb_extract_path_text` does. `json_unquote(json_extract(…))`
would instead yield the *string* `'null'` for a JSON `null` leaf, so that one
not-present state would fail to collapse on MariaDB and diverge from Postgres. With
`json_value` all four not-present states (`m-predicate`'s absence-collapse rule)
resolve identically on both dialects, so the observable behavior is portable — the
whole point of localizing the extraction here. `json_value` returns SQL `NULL` for
a non-scalar (object/array) target as well, but the algebra only ever extracts a
declared **scalar** leaf, so that is never reached.

The one place the two dialects' extractions return **different characters** for
one document value is a JSON boolean: `json_value` yields `1` / `0` where
`jsonb_extract_path_text` yields `true` / `false`. That is why `boolean` compares
through a cast rather than as text (below), and it is a property of the extraction
rather than of the encoding — the document still carries a JSON boolean on both
engines.

### Typed cast form (`m-value-object` / `m-storage-layout`)

A document-resident member has a declared `m-core` neutral type — a `valueObject`
inner attribute (`m-value-object`) or a document-resident Attribute under
Relational Document Layout (`m-storage-layout`). The document extraction above
yields **text**, and whether a comparison casts that text is fixed by the declared
type. Both halves of the answer are owned here, and between them the two tables
below cover **every declarable neutral type**, so no type is left without a
comparison form.

**A type casts for one of two reasons.** The **numeric family** casts because its
document spelling does not compare in value order as text — `'10'` is less than
`'9'`. **`boolean`** casts because the two extraction forms above do not yield the
same text for it: `jsonb_extract_path_text` returns `true` / `false` where
`json_value` returns `1` / `0` — MariaDB's scalar extraction hands back a SQL
value, and MariaDB has no boolean SQL type, the same absence the `tinyint(1)` row
of the type mapping records — so no single bound text matches on both engines.
Either way the cast spelling is a dialect decision:

| Neutral type | Postgres | MariaDB |
|---|---|---|
| `int32` / `int64` | `cast(<extraction> as bigint)` | `cast(<extraction> as signed)` |
| `float32` | `cast(<extraction> as real)` | `cast(<extraction> as float)` |
| `float64` | `cast(<extraction> as double precision)` | `cast(<extraction> as double)` |
| `numeric(p,s)` | `cast(<extraction> as decimal(p, s))` | `cast(<extraction> as decimal(p, s))` |
| `boolean` | `cast(<extraction> as boolean)` | `cast(<extraction> as signed)` — MariaDB's `CAST` grammar admits no `boolean` target, and the extracted `1` / `0` is already the value in that dialect's boolean representation |

**A cast comparison binds the value, never the document encoding.** The cast moves
the comparison into the engine's own type system, so the bound operand is the
managed `m-core` value in the member's declared Neutral Type, exactly what an
ordinary Column comparison of that type binds. A `numeric(p, s)` therefore binds the **exact decimal**: its document form
is a digit string precisely because no JSON number carries the type's contract
(`m-wire`), and binding a JSON number instead compares a binary float,
which matches stored decimals that are merely near the literal. A `boolean` binds
the boolean, which each dialect renders for its own cast target.

**Six types compare as the extracted text, with no cast on either dialect**,
because the canonical Wire spelling `m-wire` defines and `m-document-codec`
stores already equates and orders correctly as text. `m-document-codec` owns the
comparison-text projection from those stored leaves, not their spelling.
Membership is fixed by comparison behavior, not by document form:
`numeric(p, s)`'s document form is a JSON string as well and it casts with the
rest of the numeric family, because its integer part has no fixed width, so
`10.00` sorts below `9.00` as text.

| Neutral type | Canonical leaf spelling (`m-wire`) | Why no cast |
|---|---|---|
| `string` | JSON string | the extraction already **is** the text the predicate compares |
| `bytes` | lowercase hex, two digits per byte | equal texts are equal octet sequences, and text order is octet order |
| `date` | ISO-8601 `YYYY-MM-DD` | fixed width, most-significant field first — text order is calendar order |
| `time` | ISO-8601 `hh:mm:ss[.ffffff]` | zero-padded, most-significant field first — text order is clock order |
| `timestamp` | ISO-8601 UTC `YYYY-MM-DDThh:mm:ss.ffffffZ` | fixed width, already UTC-normalized — text order is instant order |
| `uuid` | canonical lowercase 8-4-4-4-12 | equal texts are equal 128-bit values |

`json` needs no row: it is the one variant no member may declare (`m-core`), so it
never reaches a comparison as a leaf.

The no-cast half is a claim about these ASCII spellings under both concrete
dialects' text comparison, not a general claim that text comparison is enough. A
future dialect whose text comparison does not equate or order them in value order —
or whose extraction does not yield those characters at all, which is what moved
`boolean` into the cast table above — supplies a cast for those types **at this
decision point**, rather than changing the spelling: the spelling is shared with
every other consumer of the document and is not a dialect's to move, while the
cast table is exactly where a dialect's own extraction behavior is allowed to
surface.

Postgres also admits the `<extraction>::type` surface; it denotes the same
cast and normalizes to the `cast(… as …)` canonical form (`m-sql`). Because every
not-present state casts SQL `NULL` (never a spurious value), the numeric predicates
obey the same absence-collapse rule as the text ones (`m-predicate`). A future
dialect (Snowflake `VARIANT`) supplies its own cast spelling behind this same
decision point.

### Placeholder cast form (`m-sql` inheritance `union all`)

A `table-per-concrete-subtype` abstract read lowers to `union all` over the effective
concrete tables (`m-sql`); a column not applicable to a branch is a `cast(null as
<type>)` placeholder in the column's declared type, so the union's result column types
resolve deterministically. The **CAST target-type spelling is a dialect decision owned
here**, separate from the DDL column type, and this table covers every declared column
type:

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

MariaDB's `CAST` target grammar accepts `varchar(n)` but rejects bare `varchar`, while
`char` is legal both bare and with a length. `char` is therefore the one spelling that
serves every string placeholder, so a bounded-string placeholder casts to `char(n)` even
though the *column* type is `varchar(n)` on both dialects (the general rule: **string
types map to `char` under a MariaDB `CAST`**).
That grammar admits no unbounded character target but `char`, and no document target
at all — MariaDB's `JSON` is an alias for `LONGTEXT`, and neither spelling is a legal
`CAST` target — so an unbounded string and a Structured Column both place bare `char`
there, while Postgres casts each to its own type. The same grammar admits neither
`bigint`, `boolean`, nor `tinyint`, so every integer and boolean places `signed`, and
neither `longblob` nor `blob`, so bytes place `binary`. A placeholder need only be a
legal target the branch's real column unions with: a `boolean` union resolves wider than
its `tinyint(1)` column, and its values remain `0` and `1`. A future dialect supplies its own
placeholder-cast spelling behind this same decision point; nothing above the seam
names the concrete cast type.

### Array carrier

One array bind is one **array carrier**, which names the Neutral Type its elements
share and keeps them in order. A null element is SQL NULL under every element type, and a `timestamp` element may be the open upper
bound (`m-core`). Under `json` every other element is one portable codec document,
and a JSON array is one element, never a further array dimension. The literal JSON
`null` document is a distinct element marker the carrier owns; the null element
never spells it. The carrier is the only owner of the element type. `m-sql` builds
carriers and `m-db-port` states what an adapter does with one.

### Array parameter cast form (`m-sql` membership, deferred key set, collapsed key target, multi-row insert, and grouped effect)

Postgres binds an authored membership's list, and a child level's gathered key
set, as one array parameter (`m-sql`), crossing the port as one array carrier
(*Array carrier*). The carrier's element type is the subject's declared type, or
`string` for comparison texts, which need not be the type the subject compares
in, and a driver without native arrays binds an untyped literal; against a
wider subject the comparison would then be cross-type, which forgoes hashed
evaluation of a long array and misleads plan choice. The array is therefore
cast to the array of the type its subject compares in: a column's own type, or,
for a document extraction, the type the typed cast form above casts it to, and
text for one of the six text-compared types. The element type carries **no length or
precision modifier**: a cast to `varchar(n)` truncates and one to `decimal(p, s)`
rounds, so either could make an element equal a value it does not equal, while
comparing against the unmodified type uses the subject's own equality and index.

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

A text-compared extraction's array carrier holds the `string` comparison texts
its elements bind as (`m-sql`). MariaDB has no array parameter and expands the
list or key set instead.

A multi-row insert binds one array per Column it lists, in column-list order,
through the same casts: `insert into <table>(<columns>) select * from
unnest(cast(? as <type>[]), …)` (`m-sql` *Batched insert / update*). Each
array's carrier names its Column's Neutral Type: a whole stored document's is
`json`, cast to `jsonb[]`, and the table-per-hierarchy discriminator's is
`string`, cast to `text[]`. Because the cast is unmodified, each element
converts into its Column by assignment exactly as a single bound value does, so
an over-long string or an out-of-range number fails as it would alone rather
than being truncated or rounded by the cast. MariaDB has no array parameter and
spells a multi-row insert as multi-row `VALUES`, one placeholder per cell.

A collapsed update or delete's Key Target (`m-sql` *Batched insert / update*)
binds one array per key Column through the same casts, each holding that
Column's values in the target's planner order: `<key> = any(cast(? as
<type>[]))` for a one-Column key, and `(<key1>, <key2>) in (select * from
unnest(cast(? as <type1>[]), cast(? as <type2>[])))` for a several-Column key.
MariaDB has no array parameter and lists one placeholder per key value.

A grouped effect (`m-sql` *Grouped effects*) binds one array per source column
through the same casts — a key, axis end, gate, or assigned Column's array cast
as that Column's, an open Valid-Time end as the native `infinity` element, and an assigned document path's encoded values as `jsonb[]` — and
spells `update <table> t set … from unnest(…) with ordinality v(c1, …, ord) where
… returning v.ord`, or `delete from <table> t using unnest(…) …` for a delete or
removal, so PostgreSQL reports which source row each changed or removed target
row came from. MariaDB has no array parameter, and its joined update reports
one aggregate count with no multi-table `RETURNING`, so it has no grouped effect
and runs each keyed effect as its own statement.

### Array traversal form (`m-value-object`)

A `many` value object and a scalar collection are JSON **arrays** — of documents
or of scalars — in their structured column or document member. A quantifier over
one (`m-predicate` `any` / `all` / `none`) requires **traversing the array**, and
the spelling is a dialect decision owned here. The two concrete dialects pick
genuinely different function families; both produce the identical observable row
set wherever both are goldened (the independent `referenceSql` oracle proves it
per case, `m-case-format`):

Both dialects **guard against a non-array** carrier. A member is a real,
schema-flexible JSON value, so it may be stored not just as a SQL `NULL` column, a
missing key, or an empty array, but as an explicit JSON `null`, a JSON **scalar**,
or a JSON **object**. A quantifier reads every non-array as **zero elements**
(`m-predicate`), never as an error or a spurious element. On Postgres the array is
reached through a **`case`/`jsonb_typeof` array guard** (`<array-guard>` below); on
MariaDB a **`json_type(json_extract(col, ?)) = 'ARRAY'` guard** (`<g>` below)
precedes the containment / length test. A collection that is its column's whole
value (a top-level scalar collection under Columns) is guarded over the column
itself: Postgres `case when jsonb_typeof(col) = ? then col else cast(? as jsonb)
end`, MariaDB with the root path `'$'`.

| Aspect | Postgres | MariaDB |
|---|---|---|
| array guard | `<array-guard>` = `case when jsonb_typeof(jsonb_extract_path(col, ?)) = ? then jsonb_extract_path(col, ?) else cast(? as jsonb) end` — yields the array only when it **is** a JSON array, else an empty `[]`; the path binds **twice**, plus the type name `array` and `[]` | `<g>` = `json_type(json_extract(col, ?)) = ?` — true only when the member **is** a JSON array (bind: the path, then the type name `ARRAY`) |
| element unnest | `jsonb_array_elements(<array-guard>)` inside a correlated `exists (select 1 from … t1 where <element-predicate>)` — the element alias binds one row per element; `jsonb_array_elements` is **strict** and errors on a non-array, so the guard is required — a NULL column / missing key / JSON `null` / JSON scalar / JSON object all yield **zero** elements | none — MariaDB has no set-returning array unnest usable as golden SQL (see below); the containment family under `<g>` expresses the forms it covers directly |
| value-object `any` with an equality `where` | `exists (select 1 from jsonb_array_elements(<array-guard>) t1 where <ext>(t1.value, ?) = ?)` | `<g> and json_contains(col, ?, ?)` — bind a candidate JSON **document** (the codec's `{"type": "home"}`, adapted to this dialect's structured-document type at bind time exactly as a written document is) and the array path (`'$.phones'`); containment against an array is **any-element**. The `<g>` guard is required because `json_contains` matches a JSON **object** that contains the candidate |
| one `where` conjunction | one `exists` with every element predicate on the **same** `t1` alias | one `<g> and json_contains(col, ?, ?)` whose candidate object carries **every** required field, one key per constrained path — a single element must contain all of them |
| bare `any` | `exists (select 1 from jsonb_array_elements(<array-guard>) t1)` | `<g> and json_length(col, ?) > ?` (`> 0`) — the `<g>` guard is required because `json_length` of a JSON scalar (or JSON `null`) is `1` |
| bare `none`, and `none` with an equality `where` | `not exists (…)` — `not exists` over zero elements is **true**, so an empty array, a NULL column, and a non-array value all match | wrap the guarded containment / length in `coalesce(<g> and …, ?)` so a NULL column, missing key, non-array value, and empty array all read as the "no match" value the leading `not` then admits |

`all` lowers on Postgres to the absence of a counterexample — `not exists (select 1
from jsonb_array_elements(<array-guard>) t1 where not (<where>) is true)` — and has
no MariaDB form (*The MariaDB lane*).

**The candidate document is not this seam's to spell.** `json_contains` binds a
candidate document, and its content — each constrained leaf's **document
encoding**, placed where the stored element places it — is `m-document-codec`'s
(`encodeCandidate`), not a dialect literal. Containment compares JSON values
rather than extracted text, so neither of this seam's two comparison forms fits:
the managed `boolean` this dialect's cast takes is `1`, and `{"flag": 1}` matches
no element storing a JSON boolean. What this seam owns is the containment
*spelling* — the function family, the guard, and the bind order — exactly as it
owns the extraction spelling without owning the text the codec writes. The
candidate reaches the driver the way a written document does: SQL binds the
finished `Document`, and **serializing it to this dialect's `json` text happens
here, below the bind**, so no golden and no lowering ever names a key order or a
separator (`m-sql`, `m-case-format`).

**Why MariaDB uses the containment family, not `JSON_TABLE`.** The natural
element-unnest on MariaDB is `JSON_TABLE(col, '$.phones[*]' columns (…))`, and it is
what a future set-returning dialect (Snowflake `LATERAL FLATTEN`) mirrors. But
`JSON_TABLE`'s path arguments are **literal syntax that cannot be a `?` bind**, and
the `m-sql` canonical normalizer does not round-trip the `COLUMNS ( … PATH '…')`
clause to a stable, re-parseable, executable form. So golden SQL — which MUST be a normalizer fixed point — cannot use
`JSON_TABLE`. The **containment family** (`json_contains` / `json_length`) expresses
the equality and occupancy forms as scalar functions that keep their paths and
candidates as `?` binds and normalize cleanly; it is the MariaDB golden form.
`JSON_TABLE` still appears — as the **independent `referenceSql` oracle**
(parse-only, executed against real MariaDB), a deliberately different element-unnest
formulation that the harness asserts returns the same rows.

**Scope of the containment golden — equality only.** `json_contains` is a
**containment** predicate: it expresses value-object element predicates that are
equality against a fixed candidate. It covers exactly `any` and `none` over a `many`
value object whose `where` is an equality or a conjunction of equalities over
distinct paths, carried in one candidate object. It **cannot** express:

- a `where` containing any other leaf — a range, `notEq`, a membership, a string
  predicate, or a null check;
- a `where` whose combinator is not a plain conjunction — an `or`, a `not`, or a
  `group` around a disjunction;
- a `where` whose equalities constrain one element-relative path with two
  different values — `type = 'home' and type = 'work'` on the same element. A
  candidate object carries **one value per key**, so the two constraints cannot
  both ride it, and lowering either one alone produces a `json_contains` that
  matches elements the predicate excludes. Two equalities on one path that carry
  the **same** value are one constraint, not two, and the candidate expresses them
  exactly (`m-sql`);
- `all`, whose counterexample search needs one row per element.

Each of those requires a **set-returning element unnest** that binds one row per
element (`JSON_TABLE`), which golden SQL cannot normalize (above). The algebra and
the Postgres lowering support them; a case exercising one carries a Postgres golden
only.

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
object at its path: `coalesce(jsonb_typeof(jsonb_extract_path(col, ?, …)) = ?,
false)`, binding each path segment and then `object`, and `not coalesce(…)` for
absence. The `coalesce` folds a SQL-`NULL` column's unknown into absence, so the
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

A Relational Document Layout `UPDATE` assigns one or more top-level members
inside one Structured Column and MUST NOT rewrite the column whole
(`m-storage-layout`). The seam receives those assignments as one ordered mapping
from each assigned member's name to its complete encoded value — a leaf's
canonical spelling, a scalar collection's array, an occurrence's complete
document, or JSON null — in canonical logical placement order, one key per
assigned member. A leaf and a whole occurrence render identically, because each
is one already-encoded value under one top-level key. Composing those
assignments into one `SET` expression is a dialect decision owned here, and the
two engines take genuinely different shapes:

| Aspect | Postgres | MariaDB |
|---|---|---|
| one assignment | `col \|\| cast(? as jsonb)` | `json_set(col, ?, json_extract(?, '$'))` |
| N assignments | **merge** — the same term: `col \|\| cast(? as jsonb)` | **native N-pair** — one call: `json_set(col, ?, json_extract(?, '$'), ?, json_extract(?, '$'))` |
| member key | a key of the bound object (`displayName`) | one `?` carrying the JSON-path string (`$.displayName`) |
| value bind | one `?` for every assignment: the object of assigned members, crossing as one structured document inside the **value expression** below | one `?` per assignment, the encoded document value, wrapped in the **value expression** below |

```sql
-- two assignments, canonical logical placement order
-- postgres
set payload = payload || cast(? as jsonb)
-- mariadb
set payload = json_set(payload, ?, json_extract(?, '$'), ?, json_extract(?, '$'))
```

Postgres `||` over two objects keeps every key of the stored object the bound
one does not name and replaces each key it does name with the bound value, whole:
the merge does not recurse, so an assigned occurrence replaces its subtree and
nothing inside the stored one survives. Because every assigned member is a
top-level key (`m-storage-layout`), the shallow merge is exactly "assign these
members". JSON null and the empty array a replacement completes with are values
inside the bound object; the object itself is never SQL NULL.

**The value hole needs a per-dialect expression, and a bare `?` works on
neither engine.** Both spellings are this decision point's own, for reasons that
are properties of the two engines rather than of the value being written:

- On **Postgres** `||` is overloaded — `jsonb || jsonb` merges while
  `anynonarray || text` concatenates text — so a bare `?` takes whichever
  operator the driver's bind type selects, and a text-typed bind turns the term
  into text concatenation. `cast(? as jsonb)` pins the merge whatever the bind's
  type, and admits the object adapted to the driver's `jsonb` type.
- On **MariaDB** a bare `?` in `json_set`'s value position accepts a scalar but
  **silently escapes a composite** — `json_set(payload, '$.addr', '{"city": "Oslo"}')`
  stores the *string* `"{\"city\": \"Oslo\"}"` rather than an object — because
  MariaDB's `json` is a `longtext` alias with no JSON-typed bind. `CAST(… AS JSON)`
  is a MySQL feature MariaDB does not have, and of the two functions that do
  unwrap a value only `json_extract(?, '$')` unwraps a scalar as well as a
  composite, so it is the one expression that serves every assignment.

A grouped effect (`m-sql` *Grouped effects*) reads each effect's object of
assigned members from a per-row source column that already carries the document
type rather than from a bind, so on Postgres that column is the merge's right
operand — `t.payload || v.c4` — and the term binds nothing of its own. MariaDB
has no grouped effect.

A future dialect supplies its own value expression at this decision point.
Nothing above this seam wraps, quotes, or type-tags an assigned value: `m-sql`
hands the seam the encoded members and the seam decides how they reach the
engine, exactly as it does for the containment candidate.

An encoded value may use `m-core`'s recognized recursively immutable object and
array carriers, which Postgres binds inside its one structured document without
thawing them. MariaDB binds each composite value through the structured-document
route and each scalar or null value as the JSON text its value expression parses,
which the provider adapts from the plain value (`m-case-format`). The dialect
neither thaws an immutable composite nor treats an arbitrary mapping as a trusted
document. Concrete adapter serialization remains below this pure seam.

**Assignments keep canonical logical placement order on both dialects** — the
first MariaDB pair and the first key of the Postgres object are the first
assignment. The dialect does not choose that order: it renders the sequence
`m-sql` hands it. Each assigned member is a distinct top-level key, so one
assignment never overrides another; the order is what keeps the expression and
its binds deterministic. A dialect MUST NOT reorder or deduplicate assignments:
Postgres carries each assigned member as one key of its one object, and MariaDB
as one pair.

Both forms assign top-level keys only. MariaDB `json_set` creates only the
**final** path segment, so an assignment whose parent below the root is absent,
JSON null, or a non-object would silently leave the document unchanged; the
Postgres merge names no path at all. Neither needs more, because `m-storage-layout`
gives this seam its bound: every assigned Document Path is one segment, whose
parent is the Structured Column's own root object. A dialect therefore MUST NOT
substitute an empty object, type-test the root or a subtree, or write stored
state back; assigning an occurrence stores the document the mutation supplied,
and no stored state is read back into it.

Over an object root, the expression replaces or adds each assigned top-level key
and leaves every other key as stored, which is exactly what applying the same
prepared patches in memory predicts (`m-document-codec`). A root that is not an
object is external state no governed write produces. A Document Table the
generator creates carries the root-object check (*Schema DDL primitives*), so on
either dialect any write that would store a JSON-null, scalar, or array root
fails with the check's own name — Postgres `23514` (`constraintViolation`) —
and leaves the row unchanged. That includes a Table that adopted the check
without validating its existing rows: a merge over a legacy non-object root
there fails by the same name. On a Table without the check the engine's own
result stands, and the in-memory application, which builds an object, does not
predict it: on Postgres the merge wraps a JSON-null, scalar, or array root into
an array ending with the bound object (`null || {…}` stores `[null, {…}]`,
`["a"] || {…}` stores `["a", {…}]`), and a SQL NULL column stays SQL NULL.
MariaDB's behavior at a non-object root of a Table without the check is not
established here. A temporal revision that patches a row not known to hold an
object root is refused before it executes (`m-temporal-write` *Ownership
disposal*).

Because the bind-hole structure diverges — the same two assignments are one
object hole on Postgres and four holes inside one MariaDB call — a
document-mutation case authors its `binds` as a **per-dialect map**
(`m-case-format`), exactly as nested extraction does.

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
nullability. A read projects `m-sql`'s adjacent SQL presence and raw-value
cells, and the adapter boundary applies *Document-read parsing* to the pair and
returns a provider-neutral `m-core` `DocumentRead`. It returns `SqlNull` when the
SQL discriminator is false and MUST NOT attempt document parsing. When it is true,
it returns `StructuredDocument` containing the parsed `DocumentValue`, without
requiring an object or array kind. In particular, a driver null sentinel in the
true arm is JSON null, even when the same sentinel in the false arm denotes SQL
`NULL`. Materialization passes the tag to `m-document-codec`'s classified
decoding. The adapter boundary does not pre-classify JSON null, an object, a
scalar, an array, or an array containing a non-object element.

No generated `CHECK` constrains document contents below the root on either
dialect, and only a generated Document Table's shared column constrains its root.
A conventional Value Object or scalar collection Structured Column, and the shared
column of a Table created without the root-object check, therefore admit JSON
null, arrays, and scalars as well as objects. If external state contains one of
those non-object Entity carriers, each requested member of it reads as absent
(`m-document-codec`); the adapter boundary neither rejects the row nor invents a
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

Where a dialect places a `NULL` in a given direction when nothing asks is a dialect
fact that seek lowering depends on: `asc` places `NULL` last on Postgres and first on
MariaDB, `desc` the mirror. The rendered key term above and
this fact are one decision rather than two that could drift: the table compensates
in exactly the cells where the requested placement is not the native one.

A **nullable** key lowers through the compensating form, so its authored placement is
the effective one, and it renders plain exactly where that placement already is the
native answer. Every other key lowers to the plain `t0.c [asc|desc]` term in both
dialects under **either** requested placement — no compensation is emitted for it at
all — leaving the dialect's own convention in force.

That is not the same as having no consequence. A non-nullable key holds no `NULL`
under conforming storage, but a continuation seek past such a key is measured against
the placement the emitted clause actually has, and a stored `NULL` where a `NOT NULL`
constraint is gone falls on the side this fact names — so the seek's branches admit
it there, keyed on this answer rather than on what the model declares (`m-sql`
*Continuation coordinates*). Emitting an explicit placement on every continuation
term instead would make one placement true on both dialects, at the cost of a
backward index-ordered scan on Postgres for a descending term and, on MariaDB, a
leading rank term that defeats index-ordered paging on the appended primary key of
every Continuation Order — a price paid to relocate a `NULL` conforming storage
cannot hold, and one this seam declines rather than pays.

The compatibility suite proves the compensating and native
forms yield the identical observable order (case `m-read-planning-012` for the
`asc`/`last` default; `m-object-query-004` through `-007` for all four combinations on
an Object Query Sort Key, and `m-read-planning-021` through `-023` for the three a canonical
relationship declaration spells distinctly — canonical descriptor form omits a `nulls`
equal to the default, so an explicit `asc`/`last` on a declaration canonicalizes to the
placement-free spelling `m-read-planning-012` already witnesses).

## Decision points needed now

- **Type mapping.** The dialect maps each `m-core` neutral type to a concrete
  column type (the Postgres column on the right of the `m-core` table). DDL
  derivation (`m-case-format` harness) asks the dialect for these.
- **Timestamp precision.** The dialect MUST preserve the `m-core` `timestamp`
  contract at microsecond precision. Dialects with higher-resolution client
  types MUST reject or explicitly normalize non-zero sub-microsecond values
  before binding; dialects with lower-resolution storage cannot satisfy the core
  `timestamp` type without an additional adapter or degraded optional profile.
- **Document-read parsing.** The adapter boundary applies this rule to one SQL
  boolean presence cell and its adjacent raw structured-document cell together,
  forming exactly one `m-core` `DocumentRead`: false produces `SqlNull`; true
  produces `StructuredDocument` with a portable `DocumentValue`, including JSON
  null. It MUST use the discriminator before interpreting a driver null sentinel
  and MUST NOT return a driver document object above the adapter seam.
- **Bytes cell.** A `bytes` Column projects as hexadecimal text under
  `<column>_hex`, two digits per byte, spelled lowercase by Postgres's `encode` and
  uppercase by MariaDB's `hex`. That text is the dialect's spelling, not Wire text:
  the cell decodes to the same octets in either case, above the port (`m-db-port`).
  `m-wire`'s lowercase-only rule stays with Wire values and stored document leaves.
- **SELECT shape.** The canonical SELECT projects explicit, table-aliased columns
  (`t0.id, t0.name`) from a single aliased table (`from orders t0`), with each
  selected Structured Column expanded to `m-sql`'s adjacent presence/value pair.
  The alias scheme is `t0, t1, …` (see `m-sql` normalization). No `SELECT *`.
- **Identifier quoting.** Simple lowercase identifiers are unquoted unless they
  belong to the dialect's curated set in
  [`dialect-reserved-words.json`](../schemas/dialect-reserved-words.json).
  This normative artifact defines the exact canonical Parallax keyword-based
  quoting sets, not complete vendor keyword catalogs; it does not promise to
  cover every vendor-reserved identifier. A member of that set or otherwise
  non-simple name MUST be quoted, for every table, qualifier, and column
  component. The quote character is per-dialect: Postgres double-quotes
  (`"order"`), MariaDB backticks (`` `order` ``), and an embedded quote character
  is doubled. `position` belongs only to the MariaDB set, so the Bitemporal
  `m-temporal-write` cases quote it on MariaDB and leave it bare on Postgres.
  `m-descriptor-001` witnesses the shared `order` keyword, and the `m-sql`
  normalizer preserves quoted identifiers. Implementations derive their sets
  from the artifact; generated package copies are not independently authored.
- **Infinity representation.** The open upper bound of a temporal interval
  (`m-core`) is owned here. **Postgres** uses native `'infinity'::timestamptz`, so
  the current-row predicate is `to = infinity` and a milestone insert writes
  `out_z = infinity` directly. **MariaDB's `DATETIME` has no native `'infinity'`**,
  so the seam maps the open-bound sentinel to a documented **max-sentinel** —
  `9999-12-31 23:59:59.999999`, the largest `DATETIME(6)`. This is the **only**
  place the difference is allowed to surface: the suite authors the `infinity`
  literal once (against native-infinity Postgres), and the MariaDB dialect
  translates it to the max-sentinel on the way **in** (binds, fixture loads) and
  back to `infinity` on the way **out** (reads), so the golden SQL (`t0.out_z = ?`),
  the fixture history, and the asserted table state are all dialect-neutral. The
  sentinel orders correctly above every finite milestone, preserving the
  current-row predicate. (The cost relative to native infinity is the Y9999 cliff
  Postgres avoids — acceptable for a dialect that offers no alternative.) The
  sentinel is not a `Timestamp` value; it reports as the `infinity` literal wherever
  a statement reports its binds.
- **Read-lock application.** *Applying* the in-transaction shared read lock is a
  dialect decision of **where and how** it attaches, not whether: a read's owner
  decides that from the Effective Concurrency Strategy (`m-concurrency`). Given a
  compiled **object find** that must take the shared row lock, the dialect appends
  its shared-row-lock form after every other clause — **Postgres**
  `for share of t0` (the alias-qualified `for share`), **MariaDB** the unaliased
  **`lock in share mode`** (no `for share` keyword; MDEV-17514). An object find
  requesting no lock is returned unchanged. A table-per-concrete-subtype union
  appends the form to each branch's select inside its lock enclosure instead, since
  neither dialect locks a union (`m-sql` *Locking union read*).

  Only the root alias's rows are locked. Postgres's qualified form names the root
  alias, so a locking read may join shared to-one targets and their owner results
  (`m-sql` *Shared to-one joins*); MariaDB's unqualified form would also lock
  every joined row, so a locking MariaDB read joins nothing beside its root and
  keeps its to-one demands in their correlated subqueries.

  This decision point specifies object-find locking only; it defines no lock
  behavior for any other read shape. Prior art: Reladomo keeps aggregated-data
  selection never-locking beside object-find `getSelect(isInTransaction)`.

  This divergence is surfaced here and **only** here — the query, the result,
  and the independent oracle are identical; just the lock spelling differs. Each
  object-find form is the canonical fixed point of the `m-sql` normalizer for its
  own dialect (fully lowercase per rule 2).
- **Error-code classification.** A raised database error is mapped to a neutral
  category via this seam's per-dialect native code source; the category set and
  the per-dialect code tables are `m-db-error`.

## Two concrete dialects prove the seam, and it stays open

- **Postgres** is the first concrete dialect; **MariaDB** is the second,
  proving the seam beyond Postgres. Each dialect's golden SQL is normative for
  that dialect (`m-sql`); the harness boots real Postgres **and** real MariaDB via
  Testcontainers (`m-case-format`), and the compatibility-matrix report
  (implementations × databases) shows reference × {postgres, mariadb} green.
- **The matrix.** A golden statement's `sql` is **keyed by dialect from day one**
  (a `postgres` key, a `mariadb` key), and the database-provider seam in
  the harness selects a provider per dialect — so a third database is a new
  provider + a new per-dialect `sql` key in each statement entry, **not** a
  redesign.
