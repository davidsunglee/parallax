# m-inheritance — Inheritance Mapping

An inheritance family is a closed tree of Entities. Each participant declares
a role. Each returned row represents exactly one concrete variant, even when
the strategy uses no discriminator column. Formation consumes the normalized
Metamodel through `m-model-formation`.

## Roles

| Role | Meaning | Table / rows |
|---|---|---|
| `root` | the abstract hierarchy root; declares the family strategy and (for table-per-hierarchy) the shared table plus `tag` column | **rowless and non-instantiable** — a polymorphic position naming the whole family |
| `abstract-subtype` | an abstract interior node between the root and its concrete descendants | **tableless, rowless** — a polymorphic position naming its concrete descendants |
| `concrete-subtype` | an instantiable participant, always a leaf, the only one that owns rows | uses the root table under TPH; owns its table under TPCS |

## Strategies

Only the root declares a strategy. Descendants inherit it and MUST NOT
redeclare it. The schema admits exactly two strategies.

- `table-per-hierarchy` (TPH) stores all variants in the root's shared table.
  The root's `tag` column carries each concrete subtype's `tagValue`.
- `table-per-concrete-subtype` (TPCS) gives each concrete subtype its own
  table, without a tag.

Other spellings, including `table-per-leaf` and `table-per-class`, MUST fail
schema validation.

## Descriptor surface

| Property | Values / meaning |
|---|---|
| `role` | `root` \| `abstract-subtype` \| `concrete-subtype` (REQUIRED) |
| `strategy` | `table-per-hierarchy` \| `table-per-concrete-subtype`; declared by the `root` ONLY (REQUIRED there, FORBIDDEN on any descendant) |
| `parent` | the entity this node directly extends (REQUIRED for a non-root, FORBIDDEN for a root) |
| `tag` | `{ column }`, the shared-table discriminator column — declared on the `table-per-hierarchy` ROOT only (FORBIDDEN elsewhere and under table-per-concrete-subtype) |
| `tagValue` | the value the tag column carries for THIS concrete subtype's rows — a `concrete-subtype` under `table-per-hierarchy` only |

The inheritance block is closed. It rejects `discriminator` and
`discriminatorValue`. A bare `parent` resolves in the declaring Entity's
namespace. Canonical export writes the resolved Entity Identity
(`m-descriptor`).

### Canonical descriptor blocks

See the [Animal hierarchy](../compatibility/models/animal.yaml) and
[Document hierarchy](../compatibility/models/document.yaml) for the
two strategies, each with an intermediate abstract subtype.

## Inherited members

Every descendant inherits its ancestors' Attributes, Value Objects and
relationships in root-to-self order. Derive the chain even for TPCS.
A subtype with no local Attributes omits `attributes`.

The root alone may declare the following family-wide facts. Descendants
MUST NOT repeat or override them, even with the same value.

| Root declaration | Effect throughout the family |
|---|---|
| `temporality` | All positions use the same profile and derived axes for reads, navigation and physical keys. Without a temporal profile the whole family is non-temporal. |
| `optimisticLocking` Attribute | All variants inherit and advance the same version column and gate on it in optimistic mode. A temporal family uses its Transaction-Time start instead and cannot declare an explicit version (`m-concurrency`). |
| `persistence` | All descendants inherit the root's normalized Persistence Mode. |
| `layout` | The same layout applies to the shared table or to every concrete table, including the Structured Column name under Document layout. |

See [Family invariants](#family-invariants) for validation and
[`m-storage-layout`](m-storage-layout.md) for placement.

## Physical mapping

TPH stores the [family declaration sequence](#the-family-declaration-sequence)
in the shared table. Branch-only Columns permit SQL NULL for other
branches without relaxing the declaring Entity's nullability. The tag is
framework metadata. A concrete read filters on its `tagValue` and an
abstract read projects the raw tag for materialization (`m-sql`).

Each TPCS table stores the concrete subtype's own and inherited members
under the family's Storage Layout. The table identifies the subtype.

### Validation-time table-group projection

Inheritance supplies a pure, total **table-group projection** of Candidate
Metamodel family facts for `m-storage-layout`'s validation. It reads only the
Candidate Metamodel, reports no Issue, and assumes no Rule Set has run. Each group
names its Table, its mapping owner, its mapping provenance, its row owners, and the
declarations its Table stores: Attribute, top-level Value Object, and
table-per-hierarchy tag declarations.

The projection returns one mapping-owner group per standalone Entity, one per
unambiguous table-per-hierarchy family, and one per unambiguous table-per-
concrete-subtype concrete Entity, ordered by canonical mapping-owner Entity
Identity. A standalone Entity is its owner; a TPH root represents its whole
family owner, including all family participants; and a TPCS concrete Entity is
its own owner. A group's mapping provenance is that owner's `EntityLocation`, the
precise Model Location available for its Table declaration. TPH descendants are family
participants and never appear as competing owners.

Keep independent owners separate even when they declare equal `Table(name)`
values. [Database Binding](m-database-binding.md) rejects owners that
resolve to the same physical table (`binding-table-collision`).

"Unambiguous" means that family membership, root, strategy, ancestry, and each
group's intended Table are uniquely derivable. The projection omits a group
when malformed topology makes one of those answers ambiguous; this Rule Set
retains exclusive ownership of the corresponding `inheritance-*` issue and the
dependent module never guesses. A distinct invalid property that does not
obscure the segment does not require the projection to suppress an otherwise
unambiguous contribution.

Each uniquely owned group's diagnostic declaration sequence preserves accepted
provenance through four stable category passes: model primary-key Attributes,
the optional root-owned
TPH tag, remaining Attributes, then top-level Value Objects. Within an Attribute
or Value Object pass, a concrete-table group visits root-to-concrete ancestry,
and a shared-table group visits its family's declarations in the family
declaration sequence order (*The family declaration sequence*), dormant participants
included; a candidate family with no concrete subtype visits its root first,
then its other participants in canonical Entity Identity order. Every local
category retains declaration order, and a declaration reached through several
concrete chains appears once.

[Storage Layout](m-storage-layout.md) validates Columns per
owner and determines physical order, nullability, Entity Mappings and keys.
A union preserves branch provenance even when two tables use the same
Column spelling.

### Materialized field keys

Physical row keys and materialized graph keys are related but not identical. A
materialized Entity node has four provenance-bearing key categories:

1. scalar Attributes render under their declared member names, never the
   physical Columns that store them (`m-case-format`
   [*Graph keys and back-reference cycles*](m-case-format.md#graph-keys-and-back-reference-cycles));
2. top-level Value Objects render under their canonical occurrence names, even
   when their document storage columns differ;
3. loaded relationships render under their canonical local relationship names,
   or under a narrowed-view key; and
4. an inheritance participant renders the synthetic `_type` key.

Every Wire node of a family member carries `_type`, the canonical name
of its concrete Entity, regardless of position, view or delivery mode.
A standalone Entity and a Typed result omit it.

Those categories stay distinct in the rendered node. In
particular, a Value Object document column whose physical name equals a
relationship name is legal when the Value Object's canonical occurrence name is
different: attaching the relationship MUST neither overwrite the document nor
cause the relationship to be renamed as the Value Object. Every physical Column
spelling, a document's included, is an input-row key, never a rendered graph key.

Keys that coexist on a node MUST be distinct. Member names are unique
across the ancestry, start with a lowercase letter and cannot contain
`[`, leaving `_type` and narrowed-view keys unambiguous.

Formation additionally constrains physical Column spellings against those key
categories. This is a rule over physical Columns, not a guard against a rendered
key collision. Formation rejects an Attribute physical column that equals an
applicable Value Object occurrence name or broad relationship name. It also
reserves every `<relationshipName>[` prefix, the derived narrowed-view key
spelling, from applicable Attribute physical columns. No Entity, inheritance
participant or not, may store an Attribute or a Value Object in a Column spelled
`_type`, and no family may name its tag column `_type`. These rejections are
`inheritance-materialization-key-collision`; duplicate physical Column claims
remain `storage-layout-column-collision` (`m-storage-layout`).

## Subtype Selection

A **Subtype Selection** is one non-empty value shared by every narrowing
position. Its canonical encoding is an array of Entity spellings:

```yaml
to: [catalog.Cat, catalog.Dog]
```

Construction is model-independent:

- Selection equality is order-insensitive.
- Each resolved Entity Identity may occur exactly once. An exact duplicate is
  invalid construction (`subtype-selection-duplicate-alternative`), never a
  redundant union member.
- Serialization orders alternatives by `EntityIdentity.sort_key`; a consumer
  does not preserve a different authored order.

Model-aware validation then resolves one selection inside one active
polymorphic position. It runs before SQL and applies these steps:

1. Take the active position from context: a query's `target`, the related
   Entity a relationship quantifier binds, a path-targeted narrow's reached
   target, a deep-fetch navigation's relationship target, or an enclosing narrow's
   resolved position.
2. Resolve every alternative to its effective concrete-subtype set: a concrete
   subtype resolves to itself and an abstract position to its concrete
   descendants.
3. Require the alternatives' resolved sets to be pairwise disjoint, then union
   them in canonical concrete-subtype order. Two distinct alternatives whose
   sets intersect are `subtype-selection-overlapping-alternatives`.
4. Require the union to be non-empty and a subset of the active position. An
   empty union is `narrow-empty-effective-set`. An escaping result, predicate, or
   path-guard selection is `narrow-outside-position`; an escaping selection over a
   relationship target — inside a quantifier, at a path-targeted narrow's reached
   target, or on an Include segment — is `narrow-outside-relationship-target`.

The pairwise rule is scoped to one selection. Separate sibling selections are
independent: two deep-fetch root guards may overlap, including sharing one
concrete subtype, and remain legal. A redundant selection whose union equals the
active position is also legal.

The four consumers add only their own surrounding behavior:

| Position | Shape | Active position supplied by | Produces |
|---|---|---|---|
| query result (`narrowTo`) | the bare selection | the query's `target` | the result position, which the predicate and Sort Keys resolve over |
| predicate (`narrow`) | `{ path?, to, operand }` | the current predicate position, or the to-one target `path` reaches | the position `operand` evaluates over |
| Include Path guard (`appliesTo`) | the bare selection | the queried root position | a source guard, with no view key |
| Include Path segment (`narrowTo`) | the bare selection | the navigation's relationship target | a distinct narrowed view key |

## Abstract-position reads

An abstract read covers the effective concrete set after any narrowing.
Each node is a complete instance of its own branch, including inherited
members and excluding sibling padding. Inheritance determines applicability,
`m-sql` the projection, and `m-case-format` the result assertions.

A narrowed view key and a TPCS branch literal use the concrete subtype's
**variant spelling**. Use the local name if unique among the family's
concrete subtypes, otherwise the canonical qualified name
([example](../compatibility/cases/m-inheritance-120-qualified-duplicate-local-variants-graph.yaml)).
The node's `_type` always uses its canonical name.

### Partially composed families

Only composed concrete leaves are known to the model. Under TPH the
unnarrowed root admits the whole shared table. All other positions,
including an explicit selection of every composed leaf, admit only
their effective tags. TPCS reads only the composed leaves' tables.

This applies to query targets, Includes and relationship predicates.
An unknown tag may belong to an omitted leaf or be corrupt. Classify
the row as `stored-data-family-tag-unknown` without hydration
(`m-read-delivery`). Predicate candidates contribute without delivery or
diagnosis. Variant-partitioned reads exclude unknown tags (`m-sql`,
*Variant partitioning for a non-uniform path*).

### Positions with no composed concrete subtype

An abstract subtype with no composed concrete descendant is **dormant**.
Its effective set is empty. Reading it is valid under either strategy
and layout, and issues no statement.

| Read targeting the dormant position | Result |
|---|---|
| a query's own `target` | no roots, eager or streamed |
| a to-many Include navigation, for each admitted parent | the requested view loaded empty |
| a to-one Include navigation, for each admitted parent | the requested view loaded null |

Further Includes below that position attach nothing. Sibling navigations
are unaffected. A selection resolving to no concrete subtype still fails
with `narrow-empty-effective-set`. A predicate reaching a dormant target
uses the absent-candidate rules in `m-sql` (*Correlated scalar subqueries*).

### The path root as a resolvable position

Resolve a path's `appliesTo` guard as a [Subtype Selection](#subtype-selection)
inside the queried position. It restricts which roots the path traverses,
leaving the read's effective set, projection and tagging unchanged.
Inherited relationships keep the declaring ancestor's identity.
`m-read-planning` defines navigation identity and views.

## Concrete-subtype writes

A create, update, delete or terminate MUST name one concrete subtype.
A write cannot change an existing row's subtype. Before SQL, a model-aware
validator MUST apply these checks in order, reporting the first violation.

| Check | Refusal |
|---|---|
| A write lacks a key. Count a key stated separately from the payload and, on insert, a key the Entity will allocate ([`m-pk-gen`](m-pk-gen.md#native-key-sequences)). | `subtype-write-set-based-unsupported` |
| The payload names the tag column, `tag`, `tagValue` or `_type`. | `subtype-write-metadata-field` |
| No single concrete subtype in the target's effective set accepts every family-declared field in the payload. | `subtype-write-sibling-attribute` |
| The target is a root or abstract subtype. | `abstract-write-target` |

A concrete subtype accepts the Attributes and Value Objects on its
root-to-self chain. The sibling check considers names declared anywhere
in the family. The admitting surface handles names declared nowhere.

TPH inserts derive the tag from the subtype's `tagValue`. Updates, deletes
and temporal closes guard the identity with the same tag. TPCS writes
target the subtype's own table. `m-sql` defines DML, bind order and
version gates.

## Canonical concrete-subtype ordering

Enumerate effective concrete sets by ascending Entity Identity
`(namespace or "", name)`, comparing codepoints independently of declaration
order or file layout. This order governs tag binds, SQL branches, narrowed
view keys and Storage Layout's per-subtype traversal.

Inherited declarations retain root-to-self order and local members retain
declaration order within each storage tier. A Subtype Selection serializes
its alternatives in canonical selection order without expanding them.
Thus `[Pet]` and `[Cat, Dog]` can resolve alike but round-trip distinctly.

## Family invariants

The following cross-Entity invariants are the complete `m-inheritance` Model
Formation Rule Set. They are semantic (not expressible per Entity in the
schema) and are reported before any SQL. The authoritative formation manifest
owns the complete code-set declaration; this module owns each code's meaning.

- **Parent resolution** is foundational `m-metamodel` reference resolution;
  an unknown parent is `metamodel-unresolved-entity-reference`, not a duplicate
  inheritance-owned code.
- **Acyclicity** — parent links form no cycle (`inheritance-cycle`).
- **Single root** — judge each independent family separately. Each has
  exactly one root. An abstract orphan is `inheritance-missing-root`.
- **Concrete under an abstract root** — every concrete subtype has an abstract
  root ancestor (`inheritance-concrete-without-abstract-root`).
- **Concrete leaves** — report `inheritance-concrete-subtype-with-children`
  once per concrete parent, relating all its children in canonical order.
- **At least one concrete subtype** — a partially composed family is valid
  only if it contains a concrete leaf (`inheritance-missing-concrete-subtype`).
- **TPH table ownership** — the root declares exactly one table
  (`inheritance-tph-root-table-required`) and every descendant omits it
  (`inheritance-tph-descendant-table-forbidden`). The root remains abstract,
  rowless, and non-instantiable despite owning the shared mapping.
- **TPCS table ownership** — the root and abstract subtypes omit tables
  (`inheritance-tpcs-abstract-table-forbidden`) and every concrete subtype
  declares one (`inheritance-tpcs-concrete-table-required`). Fixture rows under
  abstract nodes remain a case-format/fixture error rather than a Metamodel
  Issue because fixtures are not Candidate Metamodel input.
- **One family primary key** — the applicable ancestry chain contains exactly
  one primary-key Attribute (`inheritance-primary-key-missing` /
  `inheritance-primary-key-multiple`). Declaration identity stays with the
  ancestor that introduced it, and so does the key's generation: every
  position inherits that one declaration, so a family draws its generated keys
  from one logical allocator (`m-pk-gen`).
- **Root-only strategy** — a non-root does not redeclare the strategy
  (`inheritance-strategy-redeclared`).
- **Tag presence** — under table-per-hierarchy, **every** concrete subtype
  declares a `tagValue` (`inheritance-missing-tag-value`); the shared table cannot
  discriminate a subtype's rows without one. The per-entity schema leaves
  `tagValue` optional and delegates this presence rule (a family-strategy fact) to
  semantic validation.
- **Family-wide tag uniqueness** — under table-per-hierarchy, `tagValue` values
  are unique across the **whole family**, not just siblings
  (`inheritance-duplicate-tag-value`).
- **Tag placement** — a table-per-concrete-subtype family declares no `tag` /
  `tagValue` anywhere (`inheritance-tag-on-concrete-subtype-strategy`).
- **Root-only declarations** — reject any descendant declaration of
  `temporality` (`inheritance-temporality-not-root-owned`), a version
  Attribute (`inheritance-optimistic-locking-not-root-owned`),
  `persistence` (`inheritance-persistence-not-root-owned`) or `layout`
  (`inheritance-layout-not-root-owned`), regardless of the root's choices.
  Carry a descendant's profile, including explicit `nontemporal`, into
  formation without deriving axes or endpoints. Report it once at the
  descendant Entity and relate the root.
- **Members do not shadow across ancestry** — a descendant cannot redeclare an
  ancestor Attribute, Relationship, or top-level Value Object name, including
  cross-category shadowing (`inheritance-member-shadowing`). Disjoint sibling
  branches may reuse a name.
- **Physical Columns and graph keys** — apply the
  [materialization restrictions](#materialized-field-keys)
  (`inheritance-materialization-key-collision`) to every Entity.

## The Inheritance Facet

After validation, the `m-inheritance` Model Compiler produces the immutable
`InheritanceFacet`. The facet owns family meaning: ancestry, family identity,
strategy, table selection, tags, and each position's concrete-subtype set.
Membership — the members an Entity has through its ancestry and the root-owned
facts it reads, its key, version, Persistence Mode, and temporality among
them — is resolution's ([m-metamodel](m-metamodel.md#entity-metadata)), so the
facet's member views and root-owned answers read that membership rather than
deriving it again. Every Metadata value the facet returns keeps its declaring
identity and provenance, so an inherited member still names the ancestor that
introduced it.

The facet answers three questions: `entity(...)` gives one Entity's view,
`position(...)` the view of an arbitrary resolved position, and `family(...)` one
family's complete declaration sequences.

`entity(...)` is total and nonthrowing; it returns
absent only for an identity outside the accepted Metamodel. It covers
**every** accepted Entity, not only inheritance participants: a standalone
Entity has the trivial view whose `root` is itself, whose `ancestry` and
`concrete_subtypes` are `[entity]`, and whose `strategy`, `tag_column`, and
`tag_value` are absent. `primary_key` is the family's one primary-key
Attribute as its root declares it, so every position of one family answers the
same value. These answers are settled at formation, so behavioral modules never
repeat ancestry walks or key searches at query or write time.

`member_selection` is the one complete inheritance-effective Attribute and
top-level Value Object selection for the Entity. It composes every applicable
Attribute in root-to-descendant declaration order, then every applicable Value
Object occurrence in that order. Its `shape.members` and `bindings` are aligned;
the shape references declaration-owned member definitions while each binding
retains its contextual Entity identity and storage metadata.

- `root` names the family's root (the family identity); `ancestry` is the
  parent chain `root -> … -> entity` in that order.
- `concrete_subtypes` is the position's **effective concrete-subtype set** in
  the canonical Entity Identity order above: the position itself when it is
  concrete, otherwise every concrete leaf below it.
- `strategy` is the root-declared family strategy, present on every
  participant's view.
- `container` is the one physical Storage Container a read or write of the
  position targets: the root's shared table on every table-per-hierarchy view,
  the concrete subtype's own table under table-per-concrete-subtype, and the
  declared table of a standalone Entity. It is absent exactly for a
  table-per-concrete-subtype root or abstract subtype, whose reads lower to
  per-concrete branches (`m-sql`).
- `tag_column` is the root strategy's tag column, present on every
  table-per-hierarchy view; `tag_value` is additionally present on a
  table-per-hierarchy concrete subtype's view. Both are absent under
  table-per-concrete-subtype and for a standalone Entity.
- `persistence` is the effective root-owned Persistence Mode and is never
  absent; a standalone Entity's view carries its own normalized value.
- The `applicable_*` sequences are the position's effective navigable members,
  its membership: the ancestry chain's declared members in ancestry order, each
  ancestor's in declaration order. The `applicable_*` lookups resolve one local name across
  the whole chain; ancestry-wide name uniqueness
  (`inheritance-member-shadowing`) makes each lookup unambiguous. A concrete
  subtype's `applicable_attributes` is exactly the accepted-field chain of a
  concrete-subtype write and the declaration chain Storage Layout composes for
  that Entity's Table.
- `applicable_document_shape` is the document shape of every applicable
  Attribute and Value Object occurrence, in the same order as the corresponding
  `applicable_*` sequences. It is composed once with the Entity view and reuses
  each occurrence metadata value's retained nested shape.
- `superset_attributes` and `superset_value_objects` are the abstract-read
  projection supersets (`m-sql`) and equal the corresponding
  `position([entity])` members exactly (the ordering rule below).

`position(...)` is the projection contract for an **arbitrary resolved
position**: the resolved members of a validated Subtype Selection — each a
root, abstract subtype, or concrete subtype — or one member for an ordinary
position; a standalone Entity is its own trivial one-member position. It is
total and nonthrowing, returning absent exactly when a member identity is
outside the accepted Metamodel or the members do not all belong to one
inheritance family (a standalone Entity forms a position only alone).
The caller supplies nonempty, canonical, duplicate-free, pairwise-disjoint members under
the Subtype Selection contract above. The facet resolves without re-validating
that construction; a position whose effective set is empty returns empty
sequences rather than absence so the validator can classify the empty selection.

- `concrete_subtypes` is the position's effective concrete-subtype set — the
  union of every member's effective set — in the canonical Entity Identity order
  above.
- `superset_attributes` and `superset_value_objects` are the projection
  supersets over that effective set. Ancestors contribute first: every
  ancestor of an effective-set member that is not itself in the set
  contributes its declared members, with ancestors ordered by traversing the
  effective set in canonical order and appending each member's root-first
  ancestor chain, keeping first encounters. Then every effective-set member,
  in canonical order, contributes its own declared members. Each declaring
  Entity contributes exactly once, its members in declaration order, so every
  Attribute and Value Object appears exactly once with its declaring identity
  preserved. The framework-owned tag column is not a declared Attribute and
  is never in these sequences; Storage Layout supplies its physical Column and
  `m-sql` retains the semantics for when that Column is projected or filtered.

`position(...)` resolves over per-Entity formation output, never a repeated
whole-model walk, and every returned sequence is immutable.

### The family declaration sequence

A family's **complete declaration sequence** holds every family participant's
declared Attributes and top-level Value Objects, in the order below.
`m-storage-layout` composes shared Tables and Concrete Selection Mappings from it.

1. The root's projection over its effective concrete-subtype set, exactly as
   `superset_attributes` and `superset_value_objects` order it above.
2. Then every **dormant participant** — an abstract participant whose
   effective concrete-subtype set is empty — contributes in canonical Entity
   Identity order. A dormant participant sorting before its dormant parent
   therefore contributes before it.

Each participant contributes its own declarations once, in declaration
order, preserving declaring identity. A dormant participant's projection
supersets stay empty. A standalone Entity contributes its own declarations.

`family(root)` answers the two complete sequences for a family root, including
every standalone Entity, and is absent for any other identity. The sequences are
the accepted declaration values, and reading them never recomputes their
order.

## Prior art (Reladomo)

See [ADR 0020](../../docs/adr/0020-inheritance-families-are-closed-trees-with-explicit-concrete-writes.md)
for strategy and dispatch, [ADR 0026](../../docs/adr/0026-inheritance-family-temporal-axes-are-declared-only-by-the-root.md)
for temporal ownership and [ADR 0027](../../docs/adr/0027-inheritance-family-optimistic-locking-is-declared-only-by-the-root.md)
for versioning.
