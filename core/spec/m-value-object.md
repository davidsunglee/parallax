# m-value-object — Embedded Value Objects

`m-value-object` is the **embedded composite element** a normalized Entity may
declare. Its Model Formation Rule Set consumes `m-metamodel` through
`m-model-formation`; `m-descriptor` is only an authoring/serde adapter.

## Formation contribution

The Rule Set owns exactly these stable codes:

- `value-object-empty` — an occurrence shape has neither scalar nor nested
  members;
- `value-object-containment-cycle` — the reusable shape graph contains a direct
  or indirect cycle;
- `value-object-many-nullable` — a Many occurrence is nullable, making null and
  empty ambiguous; and
- `value-object-nesting-too-deep` — an occurrence is nested more than 32 levels
  deep.

A top-level occurrence is level 1, and each nested occurrence is one level
deeper than the occurrence that contains it. The depth issue names the
level-33 occurrence of each containment path, and none below it. An
occurrence that closes a cycle is reported as
`value-object-containment-cycle` alone, and a cycle whose loop runs past level
33 is still reported. The limit keeps every accepted model's descriptor, and
every document it declares, within the nesting a binding's document readers
accept.

After validation, the mandatory Metadata Compiler expands reusable shapes into
distinct path-identified occurrence Metadata. `m-value-object` contributes no
facet and never patches accepted Metadata.

## Declared structure

An Entity MAY embed any number of Value Objects. Each occurrence is a typed,
identity-free composite of scalar members and nested occurrences, at most 32
levels deep. A `one` occurrence holds one document and may be nullable. A
`many` holds an ordered array of documents and MUST NOT be nullable. Scalar members may
themselves be collections. [`m-descriptor`](m-descriptor.md#valueobject--an-embedded-composite)
owns the authoring shape and defaults.

## One column — never extra columns, rows, or joins

Each top-level occurrence and its entire subtree occupy one Structured Column.
[`m-storage-layout`](m-storage-layout.md) determines the placement:

- Under `Columns` the occurrence claims its own `Document`-tier Column, named
  by `defaultColumn(name)` unless overridden. Its physical name MUST NOT
  collide with another claim in that Table (`storage-layout-column-collision`).
  Database Binding resolves whether independent owners share a physical table.
- Under `Document` the occurrence occupies a Document Path in the Entity's
  shared Structured Column. It claims no Column and permits no override.

Nested occurrences and inner attributes MUST NOT declare a `column` or
introduce extra columns, rows, joins, or identities. The harness derives the
concrete document type through `m-dialect`.

Graph keys use canonical occurrence names. A storage override may therefore
equal a relationship's local name when the occurrence's name differs.
Relationship attachment MUST preserve both values. `m-inheritance` owns
`inheritance-materialization-key-collision`.

The port returns one `DocumentRead` per projected Structured Column, reading a
whole JSON null as SQL null (`m-core`). Under either layout `m-document-codec` classifies
the occurrence at its placement before descending. Only a conforming `One`
object or `Many` array of objects opens the occurrence root.

## Inherited temporality

A Value Object declares no As-Of Axes. Its owner's as-of predicate selects
the milestone and its document. A close changes only the interval bound.
Successors carry the occurrence like any other member, preserving unassigned
state, undeclared keys included, across rectangle splits under either layout
(`m-temporal-write`, `m-planned-step` *Predecessor Row*).

## Reading and filtering inner fields

The inner fields are **read and filtered** with dotted `m-predicate` paths
through the value object (`Class.valueObject.path`), and the elements of a `many`
occurrence through an explicit quantifier over it; `m-sql` lowers both to
dialect-specific document extraction and array traversal. Because a value object
has no identity of its own, it is accessed by value only and is never a
relationship target.

The declared Neutral Type of the leaf governs extraction and predicate
applicability. Casts bind the managed value directly. `m-document-codec` supplies
comparison text for text extraction and document-encoded leaves for
containment. [`m-sql`](m-sql.md) and [`m-dialect`](m-dialect.md)
own the SQL and bind forms.

## Writing — one atomic document bind

An assignment replaces the **entire top-level occurrence**. A write MUST NOT
assign nested paths independently or merge the assigned occurrence with its
prior value. Its declared role determines how to interpret the value: an
object is a literal document at a Value Object position and a type mismatch
at a scalar leaf.

- Under `Columns` the occurrence takes one document bind in its Storage Layout
  position. A null nullable `one` binds SQL `NULL`.
- Under `Document` an update replaces the occurrence subtree, or removes its
  key for a null nullable `one`, and preserves every unassigned key outside it.
  Inserts bind the full Entity document.
  [`m-storage-layout`](m-storage-layout.md#assignment-paths-and-mutation-composition-order)
  owns composition and `m-dialect` owns bind grouping.

Typed and serialized inputs follow the same structural rules and report
findings at the same paths. Scalar conversion follows the input surface.
A complete input missing a required authored attribute or required `one`
MUST be refused before SQL. An omitted `many` encodes as `[]` at any depth. Explicitly
authoring a null `many` is refused. [`m-document-codec`](m-document-codec.md)
owns document encoding, presence, and the noncanonical stored aliases accepted
on read.

## Materialization and navigation contract

1. **Getters exist to arbitrary depth.** An implementation MUST expose a typed
   getter for every declared inner member — each `attribute` and each nested
   `valueObject`, at every depth — reachable from the owning entity (owner →
   top-level value object → nested value object → … → leaf attribute). A `one`
   member's getter yields a single value (or null); a `many` member's getter
   yields the ordered collection of element values. **Element order within a
   `many` member is semantic** and MUST preserve authored/wire document order.
   Accordingly compatibility `then.graph` comparison for value-object arrays is
   order-sensitive; duplicate values remain distinct. A getter answers what its
   member **reads as**, which is a different question from which members a
   materialized value carries. Neither is answered here: what a member the stored
   document did not hold reads as, and which members that value carries, are both
   fixed where materialization is (`m-snapshot-read`, *What a materialized value
   carries*). A getter's answer never decides the second — reading a member is not
   what makes it part of the value.
2. **They materialize with the owner in one Database Call.** A value object
   materializes **with its owning entity in the same read**: the owner's single
   statement projects the whole structured-document column, and every nested
   to-one and to-many value is decoded from that one column. Invoking a getter
   MUST NOT take a lock or emit **any** statement —
   there is no per-value-object fetch, and `m-read-planning` never applies. This
   whole-document projection is the owner's applicable Storage Layout
   `Document` slot (`m-sql`, *Read projection*): it is selected on every read a
   developer or a case makes, because materialization requires the document
   (`m-sql` *Result form*).
3. **No reverse getters.** A value object has no identity and holds no reference
   back to its owner; a reverse (value-object → owner) getter MUST NOT exist.
4. **Not a navigation or deep-fetch target.** An Include Path (`m-read-planning`)
   traverses relationships **between identity-bearing entities**; a value-object
   segment is invalid there and MUST be rejected. Value objects carry no
   correlation columns, no portal, and no reverse relationship to navigate: a
   predicate reaches them by value — a dotted path, a presence test, or a
   quantifier — never as a relationship target (`m-navigate`).
5. **No `find()` root.** `find()` MUST NOT be rooted at a value object — a value
   object is not a queryable root entity. It is queried only *through* its owner
   (a predicate path through the owner, `m-predicate`).
6. **Inherited temporality, no unit of work.** A value object inherits the
   owner's temporality (see [Inherited temporality](#inherited-temporality)) and
   participates in **no unit-of-work semantics of its own** — it holds no
   independent transaction, lock, identity, cache, or dirty-tracking state.

An Include Path through a Value Object is syntactically valid. A model-aware
resolver must reject it before SQL.

Rooting a `find()` at a value object is refused earlier, and by a different
authority. An occurrence name begins lowercase while an Entity's local name is
capitalized (`m-metamodel`), so a value object can never occupy the Entity segment
of a serialized reference — a value-object-rooted reference matches no reference
grammar, and the refusal in a serialized document is grammar-level rather than
model-aware. The `find-root-value-object` rule remains in force for a query
constructed natively, where no grammar stands between the caller and the resolver;
the compatibility corpus therefore carries no `rejected` case for it.
