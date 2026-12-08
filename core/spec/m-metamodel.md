# m-metamodel — Normalized Metamodel

`m-metamodel` defines Parallax's representation-independent model contract.
It owns normalized declarations, canonical model identities, foundational
resolution, membership — what an Entity has through its ancestry — immutable
accepted Metadata, document shapes derived from it, and model-relative lookup.
It does not own JSON/YAML spelling, family meaning such as strategy, tables,
tags, and concrete subtypes, query behavior, SQL lowering, lifecycle behavior,
or database execution.

The canonical descriptor (`m-descriptor`) and each native language declaration
frontend are inputs to this contract. They do not become alternative accepted
metamodel implementations.

## Formation states

Formation has three distinct immutable values:

```text
UnresolvedMetamodel -> CandidateMetamodel -> Metamodel
```

- **Unresolved Metamodel** is a nonempty enumeration-only frontend view. It may
  contain structured relative references and makes no uniqueness, lookup, or
  semantic source-order promise.
- **Candidate Metamodel** exists only after foundational resolution succeeds.
  All model-relative references are canonical Identities, Entity enumeration
  is canonical, and exact Entity lookup is total and nonthrowing. It retains
  owner-specific declaration structure for semantic validation.
- **Metamodel** exists only after every formation rule succeeds and compilation
  completes. It is not a subtype of either input state.

Neither formation input is behavioral authority. A frontend MAY expose native
read-only objects at the Unresolved boundary, but MUST NOT bypass formation or
present those objects as an accepted Metamodel.

Every frontend resolves member storage before this boundary. A descriptor
frontend applies `m-descriptor`'s `effectiveColumn(name, suppliedColumn)` after
reading the canonical member name; a native frontend first resolves its own
source spelling to a canonical member name and then applies the same portable
default unless its language surface supplies an explicit override. Therefore
every `AttributeMetadata.storage` and top-level
`ValueObjectOccurrenceDeclaration.storage` entering an Unresolved Metamodel is
a concrete `Column`. Nested Value Object occurrences and fields remain
storage-neutral and acquire no column during formation.

## Sole accepted metadata ownership

The mandatory Metadata Compiler produces one formation's **Compiled Metadata**:
the immutable canonical Entity sequence and its accepted local lookup. One
formation produces exactly one accepted Metamodel holding it, the sole authority
for that formation's accepted Metadata and compiled facts, whichever frontend
supplied the model. A language-level model object may add binding state around
it, such as export context or class bindings, and answers every accepted-model
question from it. Canonical descriptor export derives from the accepted
Metamodel, never from a retained source document.

## Canonical identities and order

```text
EntityIdentity(namespace: dotted lowercase segments | absent,
               name: capitalized dot-free string)
AttributeIdentity(entity: EntityIdentity, name: nonempty string)
RelationshipIdentity(source: EntityIdentity, name: nonempty string)
IndexIdentity(entity: EntityIdentity, name: nonempty string)
ValueObjectIdentity(entity: EntityIdentity,
                    path: nonempty sequence<nonempty string>)
ValueObjectAttributeIdentity(value_object: ValueObjectIdentity,
                             name: nonempty string)

MemberIdentity =
    AttributeIdentity
  | ValueObjectIdentity
  | ValueObjectAttributeIdentity
```

`MemberIdentity` is the closed union of the identity types that address one
logical member of an Entity: a top-level Attribute, a Value Object occurrence at
any containment depth, or a scalar field inside one. Relationships, Indices, and
Temporal Dimensions are not members in this sense and are not union arms.
The union names no new identity and adds no lookup; it is the addressing
vocabulary a consumer uses when it must denote a member without caring where
that member is stored, and it is what `m-storage-layout` accepts when it answers
where a member lives.

`MemberIdentity` is the successor to dotted-string member addressing. Nested
members travel some existing surfaces as an authored `Entity.occurrence.field`
string that each consumer re-splits; every such string denotes exactly one
`MemberIdentity`, and a consumer that resolves the string once and then carries
the identity is conforming. Replacing those authored spellings is not required
by this contract: the Predicate algebra's wire form is unchanged, and no
descriptor or query position accepts a `MemberIdentity` as a serialized
value.

An empty namespace is invalid. The canonical Entity spelling is
`<namespace>.<name>` when namespaced and `<name>` otherwise. Namespaced export
is always qualified. `*Id` remains reserved for Entity instance primary-key
values.

### The identifier constraint and the parse rule

Three character-level constraints hold over every Identity, and they exist
together for one reason — to make a serialized dotted reference splittable into
an Entity spelling and a member path **from the text alone**, without consulting
a model:

- an Entity's **local name** MUST begin with an uppercase letter and continue
  with letters and digits; it is dot-free;
- every **namespace segment** MUST begin with a lowercase letter and continue
  with lowercase letters and digits; a namespace is one or more such segments
  joined by dots; and
- a **member identifier** — an Attribute, Relationship, Index, or Value Object
  occurrence name — MUST begin with a lowercase letter and continue with
  letters, digits, and underscores.

A model that violates any of them is invalid; a resolver MUST refuse it rather
than normalize it. Of Index names the constraint binds the authored ones: the
derived primary-key Index's name is folded from its Entity's table or name
(`m-descriptor`), and an authored Index name that breaks the constraint is
refused as `metamodel-invalid-index-identity`.

**The parse rule.** Split a serialized reference on its dots. Because a
namespace segment and a member identifier both begin lowercase and only an
Entity's local name begins uppercase, at most one segment begins with an
uppercase letter. **The last capitalized segment is the Entity's local name**:
every segment before it is the namespace, and every segment after it is the
member path. A reference with no capitalized segment names no Entity at all —
it is element-relative, resolved against a subject supplied by its position
rather than by its own text.

```text
parallax.compatibility.Order.id   ->  Entity parallax.compatibility.Order  member (id)
Order.address.city                ->  Entity Order                        member (address, city)
catalog.SharedVariant             ->  Entity catalog.SharedVariant        member ()
address.city                      ->  no Entity                          member (address, city)
```

The rule is total and position-independent: one implementation of it serves
every reference position on every serialized surface. It is what allows a
namespaced Entity to be named exactly where a bare local name would resolve to
two Entities and therefore to none.

Entity sets enumerate by ascending `(namespace or "", name)` codepoint order.
All local declared sequences preserve authoring order, including attributes,
relationships, Value Objects and their recursive members, As-Of Axes, indices,
key/index components, and ordering clauses.

## References and foundational resolution

```text
EntityReference =
    RelativeEntityReference(name: capitalized dot-free string)
  | ExactEntityReference(identity: EntityIdentity)

resolve(owner, RelativeEntityReference(name)) =
  EntityIdentity(owner.namespace, name)
resolve(owner, ExactEntityReference(identity)) = identity
```

Bare declaration strings are Relative. Qualified strings parse immediately to
Exact. Native class targets are Exact even when unnamespaced. There is no
module-global evaluation, global unique-name fallback, or retained source
spelling. Ownerless core calls consume exact Identities.

A descriptor spells a bare name relative to the declaring Entity's namespace and
qualifies a name only with a namespace, so it has no spelling for an ownerless
Entity from a namespaced one. Every Entity Reference position therefore refuses
a reference that a namespaced Entity declares and that resolves to an ownerless
Entity (`metamodel-entity-reference-not-expressible`), at the location an
unresolved reference in that position takes. Only an Exact reference can do so,
and every accepted model exports and re-reads to the same Identities.

The fixed foundational resolver aggregates every foundational issue and
returns either one Candidate Metamodel or no resolved value. Semantic rule sets
never run after resolution issues. The resolver performs only identity,
reference, and foundational local-shape checks assigned to `m-metamodel`; it
does not implement another module's semantic rules.

## Formation-input facts

The structures below name the normalized facts a frontend supplies and
foundational resolution produces. They fix what each state knows, not a binding's
type decomposition: a binding may realize the states as distinct values, as one
value, or as views over native objects.

```text
UnresolvedMetamodel
  entities: nonempty immutable sequence<UnresolvedEntityDeclaration>

CandidateMetamodel
  entities: canonical nonempty immutable sequence<EntityDeclaration>
  entity(EntityIdentity) -> EntityDeclaration | absent

UnresolvedEntityDeclaration
  identity: EntityIdentity
  container: StorageContainer | absent
  persistence: PersistenceMode | absent
  layout: StorageLayout | absent
  attributes: immutable sequence<AttributeMetadata>
  relationships: immutable sequence<UnresolvedRelationshipDeclaration>
  value_objects: immutable sequence<ValueObjectOccurrenceDeclaration>
  as_of_axes: immutable sequence<AsOfAxisMetadata>
  inheritance: Inheritance<EntityReference> | absent
  declared_primary_key_index: IndexMetadata | absent
  authored_indices: immutable sequence<IndexMetadata>
  indices: immutable sequence<IndexMetadata>

EntityDeclaration
  identity: EntityIdentity
  container: StorageContainer | absent
  persistence: PersistenceMode | absent
  layout: StorageLayout | absent
  attributes: immutable sequence<AttributeMetadata>
  relationships: immutable sequence<RelationshipDeclaration>
  value_objects: immutable sequence<ValueObjectOccurrenceDeclaration>
  as_of_axes: immutable sequence<AsOfAxisMetadata>
  inheritance: InheritanceMetadata | absent
  declared_primary_key_index: IndexMetadata | absent
  authored_indices: immutable sequence<IndexMetadata>
  indices: immutable sequence<IndexMetadata>
```

Unresolved Metamodel is enumeration-only. It has no Entity or member lookup,
facet access, effective view, uniqueness guarantee, or semantic source order.
Its outer sequence MAY retain frontend order for diagnostics, but that order is
not observable model semantics. Each Entity's local sequences preserve authored
order. No Unresolved declaration exposes lookup.

Only reference-bearing or occurrence-relative facts have separate Declaration
types. Attribute, As-Of Axis, and Index facts already have final Identities and
reuse their Metadata types at both input stages. Resolution changes only
relationship and inheritance references; it does not validate or compile their
owner-specific semantics.

### Attribute and relationship references

```text
AttributeReference
  entity: EntityReference
  name: nonempty string

RelationshipReference
  entity: EntityReference
  name: nonempty string

UnresolvedRelationshipJoin
  source: AttributeIdentity
  target: AttributeReference

RelationshipJoin
  source: AttributeIdentity
  target: AttributeIdentity

UnresolvedRelationshipOrder
  attribute: nonempty target-local Attribute name
  direction: SortDirection
  nulls: NullPlacement

RelationshipOrder
  attribute: AttributeIdentity
  direction: SortDirection
  nulls: NullPlacement
```

`SortDirection = Ascending | Descending`; omission in an authoring frontend
normalizes to Ascending before the Unresolved boundary.
`NullPlacement = NullsFirst | NullsLast` is independent of direction; omission
normalizes to NullsLast before that same boundary. The source Attribute
Identity belongs to the declaring Entity. A target-local ordering name repeats
no Entity Reference because the relationship target supplies its scope.

Unresolved relationship authoring is the closed union:

```text
UnresolvedRelationshipDeclaration =
    UnresolvedDefiningRelationshipDeclaration(
      identity: RelationshipIdentity,
      cardinality: RelationshipCardinality,
      join: UnresolvedRelationshipJoin,
      dependent: boolean,
      order_by: immutable sequence<UnresolvedRelationshipOrder>)
  | UnresolvedReverseRelationshipDeclaration(
      identity: RelationshipIdentity,
      reverse_of: RelationshipReference,
      order_by: immutable sequence<UnresolvedRelationshipOrder>)

RelationshipDeclaration =
    DefiningRelationshipDeclaration(
      identity: RelationshipIdentity,
      cardinality: RelationshipCardinality,
      join: RelationshipJoin,
      dependent: boolean,
      order_by: immutable sequence<RelationshipOrder>)
  | ReverseRelationshipDeclaration(
      identity: RelationshipIdentity,
      reverse_of: RelationshipIdentity,
      order_by: immutable sequence<RelationshipOrder>)
```

The defining branch's only target is `join.target.entity`. The reverse branch's
only target is `reverse_of.entity`. There is no additional target, reverse name,
foreign-key hint, or repeated join/cardinality/dependency input. Resolution
turns references and target-local order names into canonical Identities but does
not pair directions, swap joins, invert cardinality, or synthesize Relationship
Metadata. A one-way defining declaration is valid input.

```text
Multiplicity = One | Many

RelationshipCardinality =
    OneToOne(source: One, target: One)
  | ManyToOne(source: Many, target: One)
  | OneToMany(source: One, target: Many)
```

Direct Many-to-Many is unconstructible. An association Entity represents that
model shape.

### Reusable Value Object declarations

```text
ValueObjectShapeDeclaration
  attributes: immutable sequence<ValueObjectAttributeDeclaration>
  value_objects: immutable sequence<NestedValueObjectOccurrenceDeclaration>

ValueObjectAttributeDeclaration
  name: nonempty string
  type: NeutralType
  nullable: boolean
  multiplicity: Multiplicity

ValueObjectOccurrenceDeclaration
  name: nonempty string
  storage: StorageLocation
  multiplicity: Multiplicity
  nullable: boolean
  shape: ValueObjectShapeDeclaration

NestedValueObjectOccurrenceDeclaration
  name: nonempty string
  multiplicity: Multiplicity
  nullable: boolean
  shape: ValueObjectShapeDeclaration
```

A reusable Value Object declaration may occur at several positions. Formation
judges reuse and containment cycles over declaration identity rather than
structural equality, and accepted Metadata retains no trace of that identity.

Only a top-level occurrence owns Storage Location. Shapes and nested
occurrences are storage-neutral. Every sequence preserves declaration order
and exposes no lookup. Candidate Metamodel retains the graph unchanged.

## Inheritance declarations

```text
Inheritance<Parent> =
    AbstractRoot(
      strategy: InheritanceStrategy)
  | AbstractSubtype(
      parent: Parent)
  | ConcreteSubtype(
      parent: Parent,
      tag_value: nonempty string | absent)

InheritanceMetadata = Inheritance<EntityIdentity>

InheritanceStrategy =
    TablePerHierarchy(tag_column: nonempty string)
  | TablePerConcreteSubtype
```

`Inheritance<EntityReference>` is the Unresolved specialization. Resolution
changes only a descendant parent to Entity Identity. The variant is the role;
there is no parallel role field. Root strategy, descendant tag, storage, and
family rules belong to `m-inheritance` formation rather than foundational
resolution.

## Entity metadata

`EntityMetadata` is one Entity's declaration and its membership:

```text
EntityMetadata
  identity: EntityIdentity
  declared_container: StorageContainer | absent
  declared_persistence: PersistenceMode | absent
  declared_layout: StorageLayout | absent
  declared_attributes: immutable sequence<AttributeMetadata>
  declared_relationships: immutable sequence<RelationshipDeclaration>
  declared_value_objects: immutable sequence<ValueObjectMetadata>
  declared_as_of_axes: immutable sequence<AsOfAxisMetadata>
  inheritance: InheritanceMetadata | absent
  declared_primary_key_index: IndexMetadata | absent
  authored_indices: immutable sequence<IndexMetadata>
  indices: immutable sequence<IndexMetadata>
  attributes: immutable sequence<AttributeMetadata>
  relationships: immutable sequence<RelationshipDeclaration>
  value_objects: immutable sequence<ValueObjectMetadata>
  primary_key: AttributeMetadata | absent
  version: AttributeMetadata | absent
  persistence: PersistenceMode
  as_of_axes: immutable sequence<AsOfAxisMetadata>
```

Every property whose value may differ through inheritance has a `declared_`
qualifier and holds only the Entity's own declaration. The unqualified
properties are its **membership**, which resolution populates, parents first,
before any semantic rule set runs. `attributes`, `relationships`, and
`value_objects` are every ancestor's declared members of that kind, root
first, followed by the Entity's own; each is the declaring Entity's Metadata
and keeps that Entity's identity, so an inherited member still names the
ancestor that introduced it. `primary_key`, `version`,
`persistence`, the Temporality Profile, and `as_of_axes` are the family root's,
which an Entity outside any family declares itself. Membership looks upward
through parent links and needs no strategy; family meaning belongs to
[Inheritance](m-inheritance.md).

An invalid family still populates, by fixed rules, so a rule set can report
its defects deterministically: an Entity whose parent links meet a cycle has
only its own members, a root-owned fact a descendant redeclares reads as the
root's, and a member named like an inherited one wins the name lookup. Rule
sets read each such defect from the `declared_` properties.

`StorageLayout` is the selection `m-storage-layout` states; this module carries
it and gives it no meaning.

Exact lookup is total, nonthrowing, and expected amortized `O(1)`.
`EntityMetadata.attribute`, `EntityMetadata.relationship`, and
`EntityMetadata.value_object` resolve a name across the Entity's membership,
and `EntityMetadata.as_of_axis` resolves a dimension across its membership
`as_of_axes`; every other lookup is local:

```text
Metamodel.entity(EntityIdentity) -> EntityMetadata | absent
EntityMetadata.attribute(local_name) -> AttributeMetadata | absent
EntityMetadata.relationship(local_name) -> RelationshipDeclaration | absent
EntityMetadata.value_object(local_name) -> ValueObjectMetadata | absent
EntityMetadata.as_of_axis(TemporalDimension) -> AsOfAxisMetadata | absent
EntityMetadata.index(local_name) -> IndexMetadata | absent
ValueObjectMetadata.attribute(local_name)
  -> ValueObjectAttributeMetadata | absent
ValueObjectMetadata.value_object(local_name)
  -> NestedValueObjectMetadata | absent
NestedValueObjectMetadata.attribute(local_name)
  -> ValueObjectAttributeMetadata | absent
NestedValueObjectMetadata.value_object(local_name)
  -> NestedValueObjectMetadata | absent
```

Enumeration and lookup are distinct. A miss returns absence; it does not raise
a developer-facing lookup error.

## Storage and persistence

```text
StorageContainer = Table(name: nonempty string)
StorageLocation = Column(name: nonempty string)
PersistenceMode = ReadWrite | ReadOnly
```

`ReadWrite` is the standalone Entity and inheritance-root default. Persistence
is family-wide and root-owned: a descendant's absent
`declared_persistence` means inherit, while descendant presence is invalid.
Persistence Mode is unrelated to in-memory mutation, security policy,
Transaction Time, or Unit-of-Work demarcation.

`Table` is the only constructible Storage Container and `Column` the only
constructible Storage Location. The reserved future variants
`DocumentCollection` and `ContainerDocument` are not constructible in this
contract.

`DocumentPath` was reserved alongside them and is no longer a reserved Storage
Location. The name now belongs to `m-storage-layout`, where it is one arm of the
compiled `MemberPlacement` union, and it is constructible there. The two are
distinguished by kind rather than by spelling: a Storage Location is a
**declared** fact a member carries, while a Document Path is a **derived** fact
Storage Layout computes from the accepted model. Nothing declares a Document
Path — there is no authoring form for one, and a member's `storage` remains
`Column(name)` under every layout — so no declaration position ever needs the
reserved variant this contract gave up.

## Attributes and primary keys

```text
PrimaryKeyGeneration =
    ApplicationAssigned
  | KeySequence(name: nonempty string,
                batch_size: integer in 1..9223372036854775807,
                initial_value: integer in -9223372036854775808..9223372036854775807,
                increment_size: integer in 1..9223372036854775807)

PrimaryKey =
    NotPrimaryKey
  | PrimaryKey(generation: PrimaryKeyGeneration)

AttributeMetadata
  identity: AttributeIdentity
  type: NeutralType
  storage: StorageLocation
  primary_key: PrimaryKey
  nullable: boolean
  max_length: integer in 1..2147483647 | absent
  read_only: boolean
  optimistic_locking: boolean
  framework_owned: boolean
  multiplicity: Multiplicity
```

Primary-key
generation is available only through the `PrimaryKey` branch; a
non-primary-key attribute cannot carry a meaningless ApplicationAssigned or
KeySequence value. Frontends normalize an omitted generator on
a declared primary key to `PrimaryKey(ApplicationAssigned)`.

A KeySequence key is caller-omittable rather than framework-owned: a caller may
supply it or leave it unset for an insert to allocate (`m-pk-gen`), so it keeps
`framework_owned` false and admits caller insert input as an application-assigned
key does.

`multiplicity` defaults to `One`. A `Many` Attribute is a **scalar
collection**: an ordered, duplicate-preserving sequence of non-null values whose
element type is `type`, which remains a scalar Neutral Type rather than a
collection type. A scalar collection is never nullable, bounds no length, and
holds no primary-key, generation, or optimistic-locking role; each combination
fails the reference-free Attribute construction invariants below. Its remaining
roles are refused by their owners: an As-Of Axis endpoint below, a relationship
join endpoint by `m-relationship`, and an Index component by `m-storage-layout`.
`column` and `read_only` keep their ordinary meaning for it.

`max_length` is at most 2147483647, the largest 32-bit signed integer, so
every binding holds every bound in a native integer. The KeySequence terms lie
within the 64-bit signed range for the same reason, and because the widest key
a sequence allocates is Int64 (`m-pk-gen`).

An application-assigned primary key MUST have exactly one of the declared scalar types Int32, Int64, String, or Uuid. Boolean, Float32, Float64, Numeric, Bytes, Date, Time, and Timestamp remain valid ordinary scalar attributes but cannot be primary keys. Structured values and collections cannot be primary keys. KeySequence requires Int32 or Int64 as specified by [Primary-Key Generation](m-pk-gen.md); Uuid eligibility introduces no framework UUID generator.

These reference-free key invariants hold at normalized Attribute construction, before the Unresolved Metamodel seam. This policy does not add a primary-key nullability restriction or change the single-attribute key model.

`framework_owned` is **derived, never authored**. It answers who supplies the
value — the framework, never the caller — and is true exactly when the
attribute carries `optimistic_locking`, or its `identity` appears as the
`start_attribute` or `end_attribute` of one of the containing Entity's As-Of
Axes (below). Further categories a later contract designates set the same
member, so designating one is the whole cost of adding it: no assigning surface
changes and no rejection joins the vocabulary.
Because the fact is a function of two levels — a flag on the attribute, and
axis membership knowable only from the Entity — a frontend derives it while
normalizing an Entity's declarations, and one derivation serves every frontend.

Derivation carries three consequences worth stating rather than inferring. The
designation has **no authoring form**: no descriptor key, no schema property,
no fixture, and no corpus record changes, and a frontend that accepted one
would be accepting a fact it must compute. It is a member of accepted Metadata
rather than a lookup a consumer performs, so a surface that resolves a member
without the Entity around it — a language frontend judging an assignment
against a class's own declared member — states the same verdict as one that
has the whole model. And it is a **distinct** fact from the two designations
beside it: `optimistic_locking` names a role, `read_only` says the caller
supplies the value once and may not change it, and keeping the three apart is
what lets a rejection say which of the three it is.

`NeutralType` and `NeutralValue` belong to `m-core`; descriptor type and value
spellings do not cross this interface.

## Value Objects and indices

```text
MemberShape
  members: immutable sequence<MemberDefinition>
  position(MemberName) -> integer | absent
  member(MemberName) -> MemberDefinition | absent

MemberDefinition =
    ScalarDefinition(name: MemberName,
                     type: NeutralType,
                     nullable: boolean,
                     multiplicity: Multiplicity)
  | OccurrenceDefinition(name: MemberName,
                         multiplicity: Multiplicity,
                         nullable: boolean,
                         shape: MemberShape)

ValueObjectMetadata
  identity: ValueObjectIdentity                 # path length = 1
  storage: StorageLocation
  multiplicity: Multiplicity
  nullable: boolean
  attributes: immutable sequence<ValueObjectAttributeMetadata>
  value_objects: immutable sequence<NestedValueObjectMetadata>
  document_shape: MemberShape

NestedValueObjectMetadata
  identity: ValueObjectIdentity                 # path length >= 2
  multiplicity: Multiplicity
  nullable: boolean
  attributes: immutable sequence<ValueObjectAttributeMetadata>
  value_objects: immutable sequence<NestedValueObjectMetadata>
  document_shape: MemberShape

ValueObjectAttributeMetadata
  identity: ValueObjectAttributeIdentity
  type: NeutralType
  nullable: boolean
  multiplicity: Multiplicity

IndexMetadata
  identity: IndexIdentity
  attributes: nonempty immutable sequence<AttributeIdentity>
  unique: boolean
```

A `MemberShape` is the ordered document form of accepted Metadata: canonical
member names, declared Neutral Types, multiplicity, and nullability, and nothing
physical. Scalars precede occurrences, and every `OccurrenceDefinition.shape` is
the exact shape owned by the reusable declaration that defines that occurrence.

`position(...)` and `member(...)` return absent on a miss. `MemberName` is the
canonical declared name.

Only a top-level Value Object owns Storage Location. A nested occurrence and a
Value Object Attribute cannot carry Entity-only storage, primary-key,
generation, locking, or default facts. `One + nullable` represents an optional
single composite. `Many` is an ordered, non-null collection that may be empty;
`Many + nullable` is invalid. There is no mapping discriminator or separate
Value Object cardinality algebra.

A `ScalarDefinition` carries the same `Multiplicity` algebra. A `One` scalar
holds one value of its declared Neutral Type, and a `Many` scalar — the
definition of a scalar collection Attribute or Value Object Attribute — holds an
ordered, duplicate-preserving sequence of non-null values of that type and is
itself never null, so a nullable `Many` scalar is unconstructible. A scalar
collection is not a synthetic Value Object and adds no third member variant:
every consumer reads its multiplicity from this one definition.

Every Index component is a distinct local Attribute of the Index's Entity and
preserves declaration order. Indices are not inherited and do not repeat
physical column names; storage consumers resolve those through Attribute
Metadata. An authored Index never names an As-Of Axis endpoint of its Entity:
the storage layout ends every Index of a temporal Table with the derived axis
ends, so an authored end would restate one in an author-chosen position and an
authored start would replace the end-keyed shape. The derived primary-key Index
is not authored; its end components are the derivation's.

`declared_primary_key_index` is the derived Index of the Entity that locally
declares the key, or absent when it declares none. “Declared” means belonging
to this Entity's declaration, not explicitly authored. A tableless root retains
its derived Index; a subtype inheriting its key declares no additional one.
An Entity's effective key is its membership's `primary_key`, and physical
primary-key Indices belong to [Storage Layout](m-storage-layout.md).

`authored_indices` retains the authored sequence. `indices` combines the derived
Index first, when present, followed by that sequence. All three views reuse the
same immutable Index objects through resolution and accepted metadata.
`EntityMetadata.index` looks up both kinds by name. Index Identities are distinct
within one Entity: the derived Index claims its name against authored Indices,
and matching components neither cause nor excuse a collision. Resolution checks
every Index's structure regardless of its provenance. When local key, axis, and
Index structure is valid, it also independently verifies that the retained
primary-key Index has the canonical presence, identity, uniqueness, and ordered
components for the declaration. A mismatch produces
`metamodel-primary-key-index-noncanonical` at the Entity Location; invalid
underlying structure retains its own diagnostics.

## As-Of Axes

```text
TemporalDimension = ValidTime | TransactionTime

AsOfAxisMetadata
  dimension: TemporalDimension
  start_attribute: AttributeIdentity
  end_attribute: AttributeIdentity
```

The dimension identifies the axis. There is no separate axis name, identity,
kind, or query-default member. Both attributes belong to the containing Entity,
are single-valued with Timestamp Neutral Type, are distinct, and form `[start, end)`.
Valid Time requires `validStart`/`validEnd` over `from_z`/`thru_z`; Transaction
Time requires `txStart`/`txEnd` over `in_z`/`out_z`. Each endpoint must have its
dimension and role’s canonical name and Column, with `nullable=False` and `read_only=False`. Open intervals
use infinity rather than null. The framework may update endpoints when closing
a milestone; `read_only=False` does not permit caller assignment. Both endpoint
Attributes carry
the derived `framework_owned` designation, which is where that membership is
observable to a surface holding one Attribute and no axis.

The four conventional endpoint names `validStart`, `validEnd`, `txStart`, and
`txEnd` are reserved for As-Of Axis endpoints in every Entity's top-level member
namespace, whatever Temporal Dimensions the Entity declares, including none. An
Attribute, Relationship, or top-level Value Object occurrence bearing one is
refused as `metamodel-temporal-member-reserved` unless it is the start or end
Attribute of one of the Entity's own As-Of Axes. The exemption is by
`AttributeIdentity`, not by name. The issue relates the `AsOfAxisLocation` of
the reserved name's dimension only when the Entity declares that dimension. Value Object scalar and
nested member names are outside the reservation. Every declaration, inheritance
participants included, is judged over its own local members.

Noncanonical endpoint structure produces one
`metamodel-as-of-attribute-noncanonical` issue per offending endpoint at its
`AsOfAxisLocation`, with the endpoint’s `AttributeLocation` related. Multiple
canonical-shape mismatches on one endpoint produce no duplicate issue. Missing,
foreign-owner, and invalid-type endpoints retain their prerequisite diagnostics
instead.

## Issues and locations

`m-metamodel` owns the dependency-free issue value used by the resolver and
every semantic rule set:

```text
MetamodelIssue
  code: nonempty owner-prefixed kebab-case IssueCode
  location: ModelLocation
  related: immutable sequence<ModelLocation>
  message: string

ModelLocation =
    ModelRoot
  | EntityLocation(EntityIdentity)
  | AttributeLocation(AttributeIdentity)
  | RelationshipLocation(RelationshipIdentity)
  | ValueObjectLocation(ValueObjectIdentity)
  | ValueObjectAttributeLocation(ValueObjectAttributeIdentity)
  | AsOfAxisLocation(EntityIdentity, TemporalDimension)
  | IndexLocation(IndexIdentity)
```

Every issue is fatal. Message text is explanatory and excluded from equality
and ordering. Equality is `(code, location, related)`. Descriptor paths,
language class names, source spans, and arbitrary property strings are outside
the issue contract.

Canonical issue ordering is
`(location.canonical_key, code, related.map(canonical_key))`. `ModelRoot` sorts
first. Other locations group by Entity Identity and then fixed rank Entity,
Attribute, Relationship, Value Object, Value Object Attribute, As-Of Axis,
Index. Within an axis location, Valid Time precedes Transaction Time.

The complete foundational Issue Code set is declared by the formation manifest
in [`m-model-formation`](m-model-formation.md). No other module may emit a
`metamodel-*` code.

| Code | Foundational rule |
|---|---|
| `metamodel-invalid-entity-identity` | Namespace/name violates the canonical Entity Identity grammar. |
| `metamodel-duplicate-entity-identity` | Two Unresolved declarations resolve to the same Entity Identity. |
| `metamodel-unresolved-entity-reference` | An Entity Reference does not resolve under the exact/relative namespace rule. |
| `metamodel-entity-reference-not-expressible` | An Entity Reference that a namespaced Entity declares resolves to an ownerless Entity, which no descriptor spelling names from that Entity. |
| `metamodel-unresolved-attribute-reference` | An Attribute Reference does not resolve to an Attribute declared on or inherited by the referenced Entity. |
| `metamodel-unresolved-relationship-reference` | A Relationship Reference does not resolve to a declared local Relationship. |
| `metamodel-local-member-collision` | Attribute, Relationship, or top-level Value Object names collide in one Entity, or scalar/nested names collide in one Value Object. |
| `metamodel-temporal-member-reserved` | A top-level member other than an As-Of Axis endpoint bears a reserved temporal endpoint name, whatever the Entity's declared dimensions. |
| `metamodel-primary-key-missing` | A standalone Entity has no local primary-key Attribute. |
| `metamodel-primary-key-multiple` | A standalone Entity has more than one local primary-key Attribute. |
| `metamodel-primary-key-index-noncanonical` | The retained primary-key Index has noncanonical presence, identity, uniqueness, or ordered components for the local key and axes. |
| `metamodel-invalid-index-identity` | An authored Index name violates the member identifier constraint. |
| `metamodel-index-identity-duplicate` | Two Indices of one Entity bear the same name. |
| `metamodel-index-empty` | Index Metadata has no Attribute component. |
| `metamodel-index-attribute-missing` | An index component names no declared Attribute. |
| `metamodel-index-attribute-not-local` | An index component is inherited or belongs to another Entity; indices contain local components only. |
| `metamodel-index-attribute-duplicate` | One Attribute occurs more than once in an Index. |
| `metamodel-index-temporal-attribute` | An authored Index component is the start or end Attribute of one of its Entity's As-Of Axes. |
| `metamodel-as-of-dimension-duplicate` | One Entity declares the same Temporal Dimension more than once. |
| `metamodel-as-of-attribute-missing` | An axis start or end Attribute does not exist. |
| `metamodel-as-of-attribute-owner` | An axis start or end Attribute belongs to another Entity. |
| `metamodel-as-of-attribute-type` | An axis start or end Attribute is not a single Timestamp. |
| `metamodel-as-of-attribute-noncanonical` | An axis endpoint has a noncanonical dimension/role name or Column, or has nullable or read-only enabled. |
| `metamodel-as-of-attribute-duplicate` | Axis start and end identify the same Attribute. |

An unresolved relationship or inheritance parent uses the relevant
foundational reference code. Semantic coherence after successful resolution is
reported by the owning module's Rule Set, never by a second `metamodel-*` code.

## Compiled metadata and facets

```text
Metamodel
  entities: canonical immutable sequence<EntityMetadata>
  entity(EntityIdentity) -> EntityMetadata | absent
```

`m-metamodel` imports no semantic owner and knows no contributor implementation,
and the facets compiled over it do not give it formation-composition
responsibility.

The Metadata Compiler may expand an already validated acyclic Value Object
occurrence graph and build immutable local indices. It may not decide semantic
validity, pair relationships, invert cardinalities, derive inheritance,
classify temporal behavior, or emit issues.
