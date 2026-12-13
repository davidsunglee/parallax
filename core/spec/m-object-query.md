# m-object-query — Object Query

An **Object Query** requests full objects and optional related objects
through Includes. Every read envelope carries just this flat value.
Clauses cannot nest. The canonical schema is
[`core/schemas/object-query.schema.json`](../schemas/object-query.schema.json).

## Canonical encoding

An Object Query is one object with a **format-agnostic canonical
serialization**, as `m-predicate` defines for a Predicate. Every implementation
MUST provide serde behavior over that document with round-trip tests:
`serialize(deserialize(query)) == query`.

Require `target` and `predicate`. Every other clause is optional and
occurs at most once. The query carries no projection, result form,
aggregate, `distinct` or page position (`m-read-delivery`).

## `target` — the queried position

`target` names the Entity a read starts from. It names the whole family for an
abstract root, its concrete descendants for an abstract subtype, and itself for a
concrete subtype (`m-inheritance`). It spells the Entity bare or canonically under
`m-predicate`'s *Entity spellings in a reference position* rule, and everything an
implementation serializes carries the resolved canonical spelling.

Resolve predicate paths and Sort Keys at their active positions
([applicability](m-predicate.md#subtype-narrowing)). The referenced
Entity must cover every concrete in that position. Resolve each Include
segment from its source position, starting at `target` with any
`appliesTo` guard.

## `predicate` — the selection

An unfiltered query states the `m-predicate` constant `{ "true": {} }`.

The position the predicate is evaluated at is the query's **result** position —
`target`, narrowed by `narrowTo` when present — so a concrete subtype's attribute
becomes referenceable exactly where the result narrowing establishes its scope.

## `narrowTo` — result narrowing

`narrowTo` is the shared **Subtype Selection** (`m-inheritance`) constraining the
query's RESULT position. It decides which objects come back and nothing else: it
creates no relationship view, never restates `target`, and is not a recursive
node. Its selection resolves inside `target`'s effective concrete set — outside
it is `narrow-outside-position`, and a selection resolving to nothing is
`narrow-empty-effective-set`.

Redundant narrowing is valid: narrowing a position to itself still lowers to the
tag/branch selection for those concretes.

## `temporal` — Temporal Selection per dimension

`temporal` maps declared dimensions to independent selections.

| Selection | Encoding | Meaning |
|---|---|---|
| `asOf` | `{ "asOf": "latest" \| "<instant>" }` | pin the dimension to Latest or a finite instant |
| `asOfRange` | `{ "asOfRange": { "start", "end" } }` | return milestones whose interval overlaps the half-open range `[start, end)` |
| `history` | `{ "history": {} }` | return the full milestone set on that dimension; no as-of predicate is injected for it |

Name exactly the target's effective axes (`valid-time` and/or
`transaction-time`), else `temporal-read-dimension-selection-cardinality`.
Instants are ISO-8601 UTC. Both range endpoints must be finite with
`start < end`. There is no `now` variant.

At authoring only, normalize omitted Transaction Time to `asOf: latest`.
Reject omitted Valid Time on a Bitemporal Entity. `m-temporal-read`
defines injection in axis order independent of map key order.

## `orderBy` — Sort Keys

`orderBy`, when present, is a **non-empty ordered list** whose list order is key
**precedence**. Each Sort Key carries an attribute reference, a `direction`
(`asc` default / `desc`), and a Null Placement `nulls` (`first` / `last`, default
`last`).

Placement is independent of direction. Preserve an authored value
distinctly from omission. Only nullable keys need compensation for a
dialect's native placement (`m-dialect`).

The query itself adds no tiebreaker. Equal keys leave relative order
unspecified unless [delivery](m-read-delivery.md#streamed-delivery)
requires Continuation Order.

A Sort Key addresses the RESULT position, so ordering an abstract position by a
concrete subtype's attribute is rejected while ordering that same position
narrowed to that subtype is not.

A Sort Key orders by one scalar value, so a key naming a scalar collection is
refused before SQL with the `m-predicate` rule `scalar-collection-unquantified`;
a collection has no whole-collection ordering.

Reject repeated resolved attributes before SQL with
`sort-key-duplicate-attribute`, regardless of spelling, direction or
Null Placement.

## `limit` — the row cap

`limit` is an optional positive integer capping the number of **root objects**
returned, applied after predicate filtering, result narrowing, Temporal Selection,
and ordering. Includes execute only for the selected roots, and included children
never count toward it.

An unordered limit is legal and returns an unspecified matching subset: it is a
**cap, not pagination**. When a Temporal Selection scans milestones, each returned
milestone counts independently, including several sharing one business primary
key.

## `includes` — the requested graph shape

`includes` requests the graph that `m-read-planning` fetches.

### Include Path grammar

Each Include Path is a **closed object** whose required `segments` member is the
ordered, non-empty chain to fetch, read left to right from the queried position.
Every segment is itself a closed object carrying the relationship to traverse
under `rel` (a `Class.relationship` reference) and, for a **polymorphic**
navigation (a relationship whose target is an abstract position,
`m-inheritance`), an optional `narrowTo` Subtype Selection.
A path requests the complete view. Relationship Metadata supplies
child ordering. Paths cannot filter, sort, cap or page a view.

A path ends at a back-reference level (`m-read-planning`): a segment continuing
past one is rejected with `deep-fetch-past-back-reference`.

### The two selection positions narrow opposite things

A path may carry an `appliesTo` Subtype Selection beside `segments`.
It leaves the root result unchanged.

- An `appliesTo` guard restricts a navigation's SOURCE objects and creates
  **no** view key — every navigation of a guarded path populates the view its
  unguarded spelling would, on fewer objects. Identity at the root keys on the
  **resolved source set** alone, so two guards resolving to the same concretes
  are one navigation and a guard admitting every queried object *is* the broad
  path. It resolves inside the QUERIED position (`target`), never the narrowed
  result: result narrowing decides which objects come back, not which sources a
  path may start from.
- A segment's `narrowTo` restricts a navigation's TARGET and creates a distinct
  narrowed view keyed `<rel>[<Concrete>,<Concrete>]`. Identity there keys on
  whether a selection was **authored** as well as on the set it resolves to,
  because the view key is derived from the authoring. It must resolve within the
  relationship target's effective set (`narrow-outside-relationship-target`).

[Deep fetch](m-read-planning.md#deep-fetch-one-query-per-non-empty-fetch)
shares common navigations and specifies which require a statement.

### Includes is an order-insensitive set

`includes` denotes a **set**, not a precedence list. Its canonical serialization
is the unique fixed point of these rules:

1. Canonicalize every `appliesTo` and `narrowTo` Subtype Selection in Entity
   Identity order while preserving the order of segments inside each path.
2. Sort paths lexicographically by each segment's structured Relationship Identity
   and optional target selection, using the optional `appliesTo` guard as the final
   tie-breaker. An absent selection sorts before an authored one.
3. Collapse structurally equal paths.
4. Retain only maximal paths: when one path is an exact segment prefix of an
   extension with the same source applicability and the same selection on every
   shared segment, remove the prefix. The extension still materializes every prefix
   level.

Broad and narrowed paths stay structurally distinct. In particular, an absent
segment selection does not equal an authored one, and different source guards do
not prefix one another. Canonicalization is idempotent and happens **before**
planning, so permuting paths, repeating one, or spelling an already-implied prefix
cannot change the canonical query or its planned levels.

This set rule is confined to `includes`. Boolean operand order, Sort Key
precedence, Subtype Selection authoring order at serialized ingress, and segment
order inside one path keep their own contracts.

### Includes with a scanned dimension

Includes is **legal** in the canonical query with point, `history`, and
`asOfRange` selections alike. Whether an implementation executes that combination
yet is a Feature classification owned by the lifecycle module that runs it
(`m-snapshot-read`'s `snapshot-history-includes`), never a shape this grammar
refuses.

## Clause invocation order is authoring syntax only

An authoring surface may fill clauses in any order. The Object Query value fixes
semantics directly, so no call sequence affects the result and every permutation
of the same clause calls produces the identical canonical query.

## Planning boundary

Every supported read entry point resolves and validates all of a query's clauses
against the accepted model, and classifies it, before SQL generation, connection
acquisition or port access, participating unit-of-work force-flush, and any other
observable side effect. Nothing downstream repeats that validation.

### Paging

`m-read-delivery` positions pages without changing the query or its
predicate. Only streams capture continuation coordinates. `m-sql` owns
capture, seek and offset forms.
