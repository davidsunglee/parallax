# m-storage-layout - Canonical Physical Table Layout

The Storage Layout Rule Set checks Column claims per mapping owner over
the Candidate Metamodel. After validation, the Model Compiler combines
Compiled Metadata with the Inheritance and Relationship Facets to publish
an immutable `StorageLayoutFacet`. Every physical consumer uses that layout.

A member may declare a Column Override but never its own placement policy
or path. Temporal axes and Audit Metadata designate existing Attributes.
Relationships, views, SQL aliases and `_type` add no Columns.

## Storage Layout selection

```text
StorageLayout =
    Columns
  | Document(column: Column)
```

A standalone Entity or family root selects the layout. Descendants inherit
it unchanged ([`m-inheritance`](m-inheritance.md#inherited-members)).
The selection and any Structured Column name apply to every table in the
family, including separate TPCS tables.

- `Columns` (default) gives each Attribute a direct Column and each
  top-level Value Object its own Structured Column. A scalar collection's
  direct Column is structured and holds the encoded array.
- `Document` keeps [direct roles](#direct-roles-and-document-residency)
  in their own Columns and stores all remaining members in one Structured
  Column per row. Frontends may supply a conventional name but must
  resolve it before acceptance. Facets and diagnostics carry resolved names.

Each stored object occupies one relational row. Independent roots may
differ in layout. Changing layouts requires an external schema migration.
A mapping never mixes layouts or falls back to a legacy Column for a
missing Document Path.

## Storage Layout transparency

Storage Layout is a physical policy and is not observable as domain behavior.
For two accepted descriptors that declare one equal logical model and differ only
by root-owned `layout` blocks, the same logical stored state and the same authored
operation MUST produce equal logical observations under `Columns` and `Document`.
In particular:

- read result membership, ordering, declared member values, graph shape, and
  stored-data classification MUST NOT depend on the layout;
- a write MUST leave the same declared member values and the same occurrence
  replacement or preservation effects under either layout; and
- round-trip behavior promised by the operation's owning module MUST NOT change
  merely because several logical members share one Structured Column.

Physical observations are deliberately outside this equality. Tables, Columns,
Structured Column documents, SQL text, bind grouping, and physical table-state
rows may differ because expressing those differences is this module's purpose.
The invariant is that no module consuming Member Placement may branch on its arm
to choose a different logical verdict or write meaning. It may branch only to
locate, encode, decode, project, or mutate the same logical member.

The invariant does not make a migration transparent: changing an already
deployed mapping still requires an external schema and data migration. It says
that once either accepted mapping represents the same logical stored state,
callers above the physical seam cannot tell which mapping was selected.

### Logical judging roots

Stored-shape classification is derived from the logical model before Member
Placement is consulted. Each Entity is one Logical Judging Root over its
applicable top-level members, and each top-level Value Object occurrence is one
root over its member tree (`m-document-codec`). The root set and member trees are
therefore equal under `Columns` and `Document`; neither a physical Structured
Column boundary nor the depth of a derived Document Path is a judging boundary.

For a requested non-nullable top-level Entity Attribute, an absent or
JSON-null member under `Document` yields `stored-data-attribute-null`
without hydration. SQL NULL under `Columns` yields the same where the
host checks the native Column
([`m-read-delivery`](m-read-delivery.md#invalid-stored-data)). A
shared Column is non-SQL-null and constrained to a root object
(*Document root constraint*). Judge occurrences and collections by the same presence and kind rules
under both layouts. A scalar collection's Column is never a native
scalar.

Only a conforming, requested nested carrier advances the existing root's
Logical Judging Cursor (`m-document-codec`). Decode and judge only requested
branches. Predicate extraction alone creates no classification work.

## Direct roles and document residency

Under `Document`, the direct-column role set is closed:

1. every model primary-key Attribute;
2. every Attribute named by either endpoint of an accepted Relationship Join;
3. every Attribute designated as the start or end of a temporal axis;
4. every Attribute designated by accepted Audit Metadata;
5. an explicit Non-Temporal optimistic-lock Attribute; and
6. the framework-owned table-per-hierarchy variant tag.

A member has one placement. Overlapping roles still claim one Column.
Join direction does not affect endpoint placement. With no accepted Audit
Metadata, role 4 selects nothing. All remaining Attributes and top-level
Value Objects reside in the document.

Under `Columns` every top-level member is direct and this role test is unused.

## Physical table ownership and groups

A layout belongs to a mapping owner. The declared `Table(name)` supplies
a default local name. Only [Database Binding](m-database-binding.md)
resolves physical identity and rejects a collision between independent
owners (`binding-table-collision`).

During validation use the issue-free projections over the Candidate Metamodel.

- [Inheritance](m-inheritance.md#validation-time-table-group-projection)
  supplies unambiguous owner groups in canonical owner Identity order.
  A standalone Entity owns its table, a TPH root the family table, and
  each TPCS concrete subtype its own table. Inheritance diagnoses ambiguous
  topology. Never guess a group or duplicate its issue.
- [Relationship](m-relationship.md#validation-time-join-endpoint-projection)
  supplies locally resolvable defining join endpoints for role 2, including
  when deciding whether an Index component resides in a document.

After validation use the corresponding facets. Publish one layout per
owner. Use local declaration order for a standalone Entity, root-to-leaf
ancestry for TPCS and the complete family sequence (including dormant
participants) for TPH. Keep local Attribute and Value Object order and
map a declaration reached through multiple concretes once per table.

## Layout values

The terms here and under *Entity and selection views* name the derived facts other
modules cite. Their field sets, accessor spellings, and representation are not a
binding contract; the ordering, applicability, nullability, and placement rules
stated over them are.

The Metamodel holds declarations. Table Layouts describe ordered Columns,
types and nullability. Entity and Concrete Selection Mappings associate
those Columns with members and the rows storing them.

The closed semantic tiers, in canonical order, are:

```text
ColumnTier =
    Identity
  | Discriminator
  | Domain
  | Temporal
  | Audit
  | Document
```

### Tables and Columns

A **Table Layout** (`TableLayout`) is the composed physical shape of one Table,
the table of one mapping owner: its `mappingOwner`, its declared `table`, its
`columns`, its `physicalPrimaryKey`, its `indices` with their `primaryKeyIndex`
and `uniqueKeys`, its `temporalConstraints`, and its `documentRootConstraint`. It
answers a Column's position by name. The mapping owner is the Table's identity;
the declared `table` is that owner's storage name, carried as data.

A **Column** is one physical column of one Table. It names its `name`, its data
type, its `effectiveNullable` answer, and its `tier`. The name is the accepted
Metamodel Column value, not a copied declaration or rendered string. The data type
is a scalar Neutral Type, or the document type of a Structured Column. The tier
orders the Column in its Table and also names the two framework-owned Columns: a
Table's `Discriminator`-tier Column is its table-per-hierarchy tag, and a
`Document` Table's one `Document`-tier Column is its shared Structured Column.

`TableLayout.columns` is the complete physical Table sequence and is the sole
physical order exposed to consumers. `physicalPrimaryKey` selects the same
immutable Column values from `columns`. A Column's structural identity is its
Table's mapping owner together with its name. An inherited Attribute in two
table-per-concrete-subtype Tables therefore has one distinct Column per Table
even though both store the same declaration.
Allocation identity is not contractual.

### Column claims

Composing a Table classifies what each of its Columns stores. Each Column has
exactly one **claim**, from this closed algebra:

```text
InheritanceDiscriminator
  root: EntityIdentity

RelationalDocument
  layoutOwner: EntityIdentity

ColumnClaim =
    AttributeIdentity
  | ValueObjectIdentity
  | InheritanceDiscriminator
  | RelationalDocument
```

The claim decides the Column's tier, nullability, and collision verdict (*Tier
classification and ordering*, *Effective physical nullability*, and the Rule Set
below); it is not a fact the Column carries. Which member a Column stores is
stated by the Entity Mappings alone.

Only a top-level Value Object occurrence is a `ValueObjectIdentity` claim. Its
nested occurrences and scalar fields live inside the document that Column
carries and claim no Column of their own, under either layout.

`RelationalDocument` is the shared Structured Column of a `Document` layout. Its
`layoutOwner` is the standalone Entity or family root whose declaration selected
the layout, so one TPH family has one such claim for its shared Table and a TPCS
family has one per concrete Table, all naming the same owner and the same
Column. It is the **only** claim on a Structured Column under `Document`:
document-resident members make no Column claim at all.

A claim's **declaring owner** is the Entity that declares its Attribute or
top-level Value Object. The discriminator's declaring owner is its family root,
and so is the shared Structured Column's, which is its layout owner. Every
returned identity and Column is the accepted Metamodel value, not a copied
declaration.

### Entity Mappings

An **Entity Mapping** maps one row-owning Entity — a standalone Entity or a
concrete family participant — onto its mapping owner's Table. It gives every
member applicable to that Entity its one Member Placement, and it is the only
statement of which Column stores which member.

A **Member Placement** (`MemberPlacement`) locates one logical member. Its two arms
are `DirectColumn(column)` and `DocumentPath(column, path)`, whose `path` is a
nonempty sequence of `MemberName`.

`MemberName` is a canonical local declared member name — the same spelling the
Metamodel and a materialized result use. A `DocumentPath` therefore names no
physical spelling, no dotted string, no JSON Pointer, and no provider-native
path expression; rendering one into a dialect path expression is `m-dialect`'s
job and happens below this contract, never inside it.

`DocumentPath.column` is the Column of the document the member lives in, and
`path` locates the member *within that document*: the Table's shared Structured
Column under `Document`, and the containing top-level Value Object occurrence's
own Structured Column under `Columns`. `DirectColumn.column` is always the Column
the member itself claims, so under `Columns` layout every applicable member that
claims a Column — a top-level Attribute or a top-level Value Object occurrence —
is placed over that Column.

The Entity Mappings also say which rows store each Column. A Column's **storing
concretes** are the row owners of its Table whose Entity Mapping places a
top-level member on it. For a standalone owner that is the standalone Entity. For
a shared table it may be the complete concrete family, a strict subset, or no
concrete at all for a Column only dormant participants declare. For a
table-per-concrete-subtype owner group it is that group's concrete owner. The
discriminator and the shared Structured Column store no member, and every row
owner of their Table stores them: every shared-table row carries its tag, and
every governed row carries a document even when that document is the empty
object.

All sequences and sets are immutable. Lookups are total and nonthrowing; they
return absent for an unknown Column, member, or Entity. Physical-column
uniqueness makes a Column's lookup by name unambiguous.

## Member Placement is the sole logical locator

Member Placement is the one answer to where a logical member lives; *Storage
Layout transparency* states what no consumer's use of it may change.

Each applicable member of a row-owning Entity has exactly one placement.
Only an unknown or inapplicable member returns absence. Consumers locate
members through the Entity Mapping under either layout.

- under `Columns`, a top-level Attribute — a scalar collection included — and a
  top-level Value Object occurrence are placed `DirectColumn(column)` over the
  Column it claims, and
  every member *inside* a top-level occurrence — a nested occurrence or a Value
  Object Attribute — is placed `DocumentPath(column, path)` over that occurrence's
  own Structured Column;
- under `Document`, a direct-role Attribute's placement is `DirectColumn(column)`
  and every other applicable member's placement is `DocumentPath(column, path)`
  over the Table's shared Structured Column.

Derive every Document Path relative to the document in its Column.
Under `Document`, start with the top-level member's canonical name.
Under `Columns`, start just below the occurrence owning the Column.
Thus `address.city` maps to `("address", "city")` in a shared document
and `("city")` in the occurrence's own Column. Append one canonical
name per contained member. A `Many` occurrence contributes one segment
like any other. Its multiplicity records the collection boundary.

Only a top-level Attribute or a complete top-level Value Object occurrence is
assignable, so deeper paths exist for predicates, ordering, and materialization
and do not make a nested member independently writable.

**Logical placement order** is the order members occupy in the Table's
declaration sequence (*Physical table ownership and groups*), before the
tier partition that fixes physical Column order. It is a member order, not a
Column order, and it is what consumers use when several members must be applied
in one deterministic sequence.

Because a `DocumentPath` claims no Column, two declarations that can never apply
to the same concrete row may derive the same path over one Structured Column.
Disjoint sibling branches of
one table-per-hierarchy family reusing one Document Path is therefore not a
Column collision and is not rejected — see the Rule Set below. The Navigable
Member Namespace (`m-metamodel`) already prevents two declarations that *can*
apply to one row from deriving one path, because it prevents them from sharing
one canonical name.

## Assignment paths and mutation composition order

Only top-level members are assignable. Apply assignments to the shared
Structured Column in logical placement order, independent of caller order.
Their paths are disjoint and each has just one segment beneath the root
object. A mutation creates only the final segment (`m-dialect`).

| Assignment | Effect on the Structured Column | What survives |
|---|---|---|
| a document-resident top-level Attribute | writes that one path in place, or removes its key where a nullable Attribute is assigned no value | every other key, including keys no accepted member declares |
| a top-level Value Object occurrence, `one` or `many` | replaces the subtree at that one path, or removes its key where a nullable `one` is assigned no value | every key outside it; nothing inside it |
| an insert, including a temporal successor | binds one complete document | whatever the bound document carries |

An ordinary update never replaces the shared document. Replacing a
Value Object discards every omitted or undeclared key within it at any
depth, just as under `Columns` ([`m-value-object`](m-value-object.md)).
Unassigned keys outside it survive, including those unknown to the writer.

## Tier classification and ordering

Every Column claim is classified exactly once:

1. A model primary-key Attribute is `Identity`.
2. The table-per-hierarchy tag is `Discriminator`.
3. An Attribute designated as the start or end of a temporal axis is
   `Temporal`.
4. An Attribute designated by accepted Audit Metadata is `Audit`.
5. A scalar collection Attribute (`multiplicity: many`) is `Document`.
6. Every other Attribute is `Domain`.
7. A top-level Value Object is `Document`.
8. The shared Structured Column of a `Document` layout is `Document`.

Under `Document`, rules 1 through 6 classify only the direct-role Attributes:
a document-resident Attribute or top-level Value Object claims no Column and
receives no tier. A scalar collection holds no direct role (`m-metamodel`), so
under `Document` it is always document-resident. The governed Table's claims are therefore its direct
Attributes, its table-per-hierarchy tag if any, and exactly one
`RelationalDocument`, whose Column is the last Column of the last tier. Relationship-
join and explicit optimistic-lock Attributes that are not primary keys remain
`Domain`.

The precedence above resolves overlapping designations. In particular, an
Attribute that is both Transaction-Time start and the audit revision-instant
alias is one `Temporal` claim and one Column; it does not also appear in the
Audit tier. A primary-key Attribute remains `Identity` if another designation
also names it. Absence of temporal axes or Audit Metadata leaves the
corresponding tier empty.

The compiler performs a stable partition of the deterministic declaration
sequence by `ColumnTier` order. Declaration order remains stable inside each
tier, but tier precedence is table-wide and takes precedence over ancestry. A
descendant Domain Attribute may therefore precede a root-owned Temporal or
Audit Attribute. No per-ancestor or pre-capability column prefix is preserved.

## Effective physical nullability

Let `rowOwners(layout)` be the complete set of concrete Entities whose rows are
stored in the layout's Table. Effective physical nullability is determined in
this order:

```text
false                                      when the Column is in physicalPrimaryKey
false                                      when the tier is Discriminator
false                                      when the claim is RelationalDocument
true                                       when storingConcretes(column) != rowOwners(layout)
the claimed member's declared nullability  otherwise
```

The shared Structured Column is never nullable. Every governed row carries a
document, and a row with no applicable document-resident member carries the
empty object rather than `NULL`, so the family's physical shape stays uniform
and no consumer distinguishes "no document" from "an empty document". It also
takes no database default: every write this contract admits binds the complete
object explicitly.

This physical non-null guarantee does not assert that stored JSON is object-shaped;
the separate root-object constraint does, for a Table created with it (*Document root
constraint*). Neither is a deep shape constraint: no member inside the root is
validated by the DDL. Read materialization treats a JSON-null, array, or scalar
carrier, which a Table without the constraint can hold, by the member-local missing
projection, and creates no cursor for it.

The fourth rule makes a required subtype-only member nullable in a shared
table-per-hierarchy Table, because rows of a sibling subtype have no value for
it. Entity-level write validation still requires that member for every Entity
to which it applies. A required root member applies to every shared-table row
owner and remains physically non-null. The Columns of a standalone or
table-per-concrete-subtype Table are normally stored by every row owner and
retain declared nullability unless selected into the physical primary key.

The DDL surface must implement this answer. A dialect may omit a redundant
explicit `NOT NULL` on a primary-key column, but no consumer may substitute
authored nullability or an all-columns-nullable policy for
`effectiveNullable`.

## Physical primary key

The Physical Primary Key is the Column selection of the derived primary-key Index
of the Entity that declares the family's primary key, in that Index's own
component order:

1. every model primary-key Attribute's Column, in model-key order; then
2. each temporal dimension's **end** Attribute's Column, the Transaction-Time end
   first.

Reuse those Columns in place, even across tiers. The temporal-end order
applies to keys only. Every table in a temporal family uses the root's
axes. Each TPCS table maps the same root Index onto its own Columns.

## Physical indices

Map each accepted Index once onto every Table carrying its components.
This includes all concrete tables below a TPCS declaration. An Index
constrains rows within one table only.

1. Put the derived `primaryKeyIndex` first. Its declaration equals the
   key owner's derived Index by `m-descriptor`'s rule, without looking it
   up among accepted Indices. Its Columns are exactly `physicalPrimaryKey`.
2. Follow with references to authored Indices in canonical declaring
   Entity order, then declaration order.
3. Select each entry's existing Columns in component order, preserving
   `effectiveNullable`. On a temporal Table append the same axis ends as
   the primary key to every secondary entry, unique or otherwise,
   Transaction-Time end first. Include each end Column once. Decide
   applicability before appending ends and leave authored components intact.

`indices` exposes these entries and `uniqueKeys` selects the unique ones
in the same order. Consumers use the entries directly.

A DDL consumer creates **every** entry of `indices` except `primaryKeyIndex` —
unique and non-unique alike — as a separately named statement of its own, never
as an inline table constraint and never suppressed for spanning Columns another
Index already spans. Only the derived primary-key Index is inline, as the
Table's key. That is what lets a uniqueness violation report a physical name the
consumer can correlate with the Index it created; the naming rule is
`m-schema-delta`'s.

Under `Document`, an Index may name only direct-role Attributes, so every
component still has a direct Column and the mapping above is unchanged. An Index
naming a document-resident Attribute is rejected by the Rule Set below.
Document-path indices, expression indices, generated columns, and
provider-native document indices are outside this contract; adding one requires
its own design rather than a looser index rule.

## Temporal history constraints

`temporalConstraints` is a temporal Table's own constraint definitions, compiled
once with the layout and retained for the accepted model's lifetime; it is absent
exactly when the family mapped to the Table declares no As-Of Axis. Each of its axes
references the family root's accepted `AsOfAxisMetadata` and selects the Table's
existing Columns for its start and end Attributes, resolved through its
concretes' Entity Mappings exactly as the physical primary key's components are. So a
table-per-hierarchy Table and every table-per-concrete-subtype concrete Table
carry the root's axes over their own Columns, and no consumer infers an axis from a
Column tier, a Column spelling, or the physical key.

Each axis carries one **interval check**: every row of the Table has `start <
end` on that axis, so no stored interval is empty or inverted. `transactionAxis`
is present on every temporal Table and `validAxis` on a Bitemporal one. The
checks constrain each row alone.

The **exclusion** constrains how rows relate: no two rows equal on every
`logicalKey` Column overlap, as half-open intervals, on every axis at once — in
Transaction Time on a Transaction-Time-only Table, and in both periods on a
Bitemporal one. This is *Milestones of one object never overlap*
(`m-temporal-write`) stated over the Table's own rows, so it governs history as
well as current coverage and every writer of the Table. Intervals that only meet
do not overlap.

`logicalKey` selects the Table's Columns for the family root's declared
primary-key Attributes in declaration order: `primaryKey` without the axis end
Attributes it derives from them. It never includes the table-per-hierarchy
discriminator, so a shared Table protects an object's history whatever concrete
shape each row was written as, while a table-per-concrete-subtype family is
protected per concrete Table, matching its physical key. `primaryKey` is the
Table's own `primaryKeyIndex`; its Columns are unchanged.

These definitions carry no names. A constraint's name is a fact of the physical
table a Database Binding resolves for the mapping owner, derived once at
resolution from the definitions here (`m-database-binding`).

Rendering the checks, the key name, and the exclusion is `m-schema-delta`'s and
`m-dialect`'s.

## Document root constraint

`documentRootConstraint` is a `Document` Table's requirement that every row's shared
Structured Column hold a JSON object. The codec and the document mutation
expression rely on it (`m-document-codec`, `m-dialect`), so no rule covers a
shared column holding anything else. It selects that Column and is present
exactly when the Table has one, so a table-per-hierarchy family's
shared Table carries one and each table-per-concrete-subtype concrete Table carries
its own over its own Column. No consumer infers it from a Column tier or spelling. A
`Columns` Table has none: a top-level Value Object occurrence's or scalar
collection's own Structured Column legitimately holds SQL NULL or an array.

The constraint is shallow. It governs the root's kind alone, never a member's
presence, kind, or value inside it, so member-local stored-data verdicts are
unchanged. Like the temporal constraints it carries no name; its name is derived at
binding resolution (`m-database-binding`), and rendering it is `m-schema-delta`'s and
`m-dialect`'s.

## Constraint names

Each constraint's name — the primary key's, the exclusion's, each axis's
interval check's, and the document root check's — is:

```text
pxc_<kind>_<readable-table-prefix>_<fingerprint>
kind: pk | tx | valid | excl | doc
```

The **fingerprint** is the first 128 bits of SHA-256, as 32 lowercase
hexadecimal characters, over this sequence of UTF-8 fields, each preceded by its
byte length as four big-endian bytes:

```text
"pxc-1", Table name, kind,
operand-group count, then per group: semantics, operand count, each operand Column
```

An interval check has one operand group, semantics `lt`, whose operands are the
start Column then the end Column. A primary key has one group, semantics
`unique`, whose operands are its Columns in key order. An exclusion has a group
of semantics `eq` over the `logicalKey` Columns, then one group of semantics
`overlap` per axis — its start then its end Column — Valid Time before
Transaction Time. A document root check has one group, semantics `object`, whose
operand is the shared Structured Column. Prefixing each group with its semantics and
operand count keeps group boundaries in the digest, and the version field makes
a later change to what is hashed produce different names by construction. The
Table name is the resolved physical table's raw local name, never its qualifier
or a quoted or qualified spelling: a binding that overrides the local name
changes every name, and a binding that only changes the location changes none.

The **readable prefix** is the Table name with every maximal run of characters
other than ASCII letters and digits replaced by one underscore, surrounding
underscores trimmed, and ASCII letters lowercased; an empty result becomes
`table`. Only that prefix is truncated, so that the whole name fits **63 bytes**
whatever the Dialect, and the trim and empty-result rules apply again after the
cut. The kind and the fingerprint are never truncated.

Every input is a fact of the constraint's own physical definition. A change to
the physical local table name or an operand Column changes the name; the
declared Table name a binding overrides, the qualifier, an unrelated Entity or
Class name, another Table, compilation order, and the model edition do not. Physical
Index Names are `m-schema-delta`'s separate convention.

## Entity and selection views

The facet exposes table layouts plus Entity Mappings and selections that reference
their existing Columns. `tables` is deterministic and contains exactly one layout
per mapping owner. `table(mappingOwner)` is total and returns absent for any Entity
that owns no Table: an unknown Entity, a table-per-hierarchy descendant, or a
table-per-concrete-subtype abstract position.

`entity(...)` returns an **Entity Layout** for a standalone or concrete row-owning
Entity and returns absent for an unknown or rowless abstract Entity. It names its
Entity, its Table Layout, and its Entity Mapping. Its `columns` are the Columns that
Entity stores (*Entity Mappings*), retained in complete table order; the
shared-table discriminator is included and its derived concrete tag value is
exposed by `discriminator`. The sequence references the Table Layout's Columns and
creates no second physical order.

`memberSelection` references the Entity's Inheritance selection.
Only `Document` has `documentResidents`. It selects the concrete Entity's
applicable positions in the shared document, in logical placement order,
aligned with prepared paths. Reuse the definitions and bindings from
`memberSelection`, including where variants share a table.

`selection(...)` maps the canonical effective concrete sequence of a
read position. Unknown Entities, noncanonical sequences and mixed
families return absence. A valid empty sequence returns an empty mapping.

A Concrete Selection Mapping names the selection and its mapped tables.
TPH has one shared table, TPCS one per selected concrete in canonical
order. Each mapped table names its owner's layout and the selected
concretes it stores. Align two independent sequences per table.

| Logical sequence | Per-table answers |
|---|---|
| `members` — applicable top-level Attributes and Value Objects in complete family declaration order, each once | `placements` — reuse the member's placement from the applicable Entity Mapping |
| `cells` — Column-claiming members of that union, stable-partitioned by tier, retaining tier and declaring owner | `cellColumns` — the corresponding Column |

Each answer is absent when the member applies to no selected concrete
in that table. Correlate the two sequences by declaration. Indices may
differ and document residents have no cell. Locate nested leaves through
the selected concrete's Entity Mapping.

`discriminatorColumn` carries the TPH tag separately. SQL owns typed
NULL padding, aliases, variant literals and branches, which may read a
mapped table more than once.

Facet and view indices are immutable and bounded by the accepted model, and public
values preserve structural equality and immutable access.
Concrete Selection Mappings are statement-scoped and must not create an unbounded
model-lifetime cache.

## Layout and physical-column Rule Set

The Rule Set receives projected owner groups in canonical mapping-owner Entity
Identity order and validates each owner's Columns independently. Owners
declaring equal Table names are not compared with each other here: physical
table ownership is a resolution rule (`m-database-binding`).

For every uniquely owned Table, Column claims (*Column claims*) share one registry. Their
diagnostic encounter order is an explicit stable category pass over that
owner's declaration sequence:

1. model primary-key Attributes;
2. TPH discriminators;
3. all remaining Attributes;
4. top-level Value Objects; and
5. the shared Structured Column, when the owner's layout is `Document`.

Within each Attribute or Value Object category, claims follow the
owner group's declaration sequence (*Physical table ownership and groups*), and
each local category retains declaration order. The category pass determines
diagnostics only; the compiler's six-tier stable partition remains the sole
accepted physical order. A declaration reached repeatedly through several
applicable concrete chains is one claim.

Only Column claims enter this registry. Under `Document`, categories 3 and 4
therefore contain the owner's direct-role Attributes alone: a document-resident
Attribute or top-level Value Object claims no Column, so it can neither
establish a claim nor collide with one. Two disjoint sibling branches whose
members derive one Document Path are not a collision, because neither member is
a claimant. An implementation that modelled document-resident members as
claimants would re-create exactly the conflict this rule is written to
exclude.

The first claim on a Column establishes that physical claim. A later distinct
claim on the same Column emits:

```text
storage-layout-column-collision
```

The Issue location is the second claim's declaration, or the root
declaration when the claim is framework-owned: the tag declaration for a
discriminator, and the layout declaration — `EntityLocation(layoutOwner)` — for
a shared Structured Column. Its related location is the first claim's
declaration, under the same rule. Repeated applicability of the same structural
claim is not a collision. The boundary is the uniquely owned structural
Table: TPCS mappings with structurally distinct Tables may reuse a Column
spelling, while sibling or otherwise co-located claims within one owner
may not.

Category 5 is last, so a Structured Column colliding with a direct Attribute
Column or a TPH tag is always the *later* claimant: the Issue is located at the
layout declaration and relates the direct claim's declaration. That is
where an author fixes it, by naming a different Structured Column, and it needs
no separate code — the existing rule already locates a framework-owned
claim at its root declaration rather than at a member's.

A member declaring a Column Override it cannot have emits:

```text
storage-layout-document-member-column-override
```

Under `Document`, a document-resident Attribute or top-level Value Object may
not carry a Column Override: the override would name a Column the member does
not occupy, so accepting it silently would let a model state two contradictory
placements for one member. The Issue location is the member's own declaration —
`AttributeLocation` or `ValueObjectLocation` — and its related sequence contains
`EntityLocation(layoutOwner)`, the layout declaration the override contradicts.
A direct-role Attribute may still carry an override wherever the module owning
that role permits one, and framework-fixed temporal and audit spellings stay
fixed. Writing a member's conventional Column spelling is normalized to absence
before this rule sees it, so restating the default is never a rejection.

An Index reaching into a document emits:

```text
storage-layout-index-over-document-member
```

Under `Document`, every Index component must be a direct-role Attribute. A
component naming a document-resident Attribute has no Column to index, and this
contract adds no document-path, expression, or provider-native index form. Under
either layout a component naming a scalar collection emits the same Issue: under
`Columns` its Column holds a structured document rather than an indexable
scalar. The
Issue location is the Index declaration, `IndexLocation`, because the Index is
what must change; its related sequence contains the offending Attribute's
`AttributeLocation`.

### Rule Set boundary

This Rule Set receives only the Candidate Metamodel and owns exactly
`storage-layout-column-collision`,
`storage-layout-document-member-column-override`, and
`storage-layout-index-over-document-member`. The Column
collision code remains exclusive to distinct physical Column claims. The Rule
Set assumes no other Rule Set has run and makes no topology decision. The
post-validation Model Compiler
emits no Issue and never chooses a winner for duplicate Table or Column claims.

[`m-model-formation`](m-model-formation.md#invocation-and-ordering)
fixes invocation and issue order. Independent defects may coexist.
An unresolved defining join contributes neither endpoint. Absent another
direct role, its Attribute is document-resident under `Document`.
Report any resulting layout issue alongside the relationship failure.

Inheritance owns `inheritance-layout-not-root-owned` and
`inheritance-materialization-key-collision`.

## Consumer contract

The raw Structured Column value is never an Entity member, a result field, or a
navigable member: it reaches a consumer only as the carrier the codec decodes and
the writer patches.
