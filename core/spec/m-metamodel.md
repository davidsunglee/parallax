# m-metamodel — Normalized Metamodel

Descriptors and native declarations feed one normalized model. This
module owns canonical identities, reference resolution, membership,
immutable metadata, document shapes and model-relative lookup.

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

Before formation every frontend resolves each Attribute and top-level
Value Object's `storage` to a concrete Column. Apply `m-descriptor`'s
`effectiveColumn` to the canonical member name and any explicit override.
Nested occurrences and fields have no Column.

## Sole accepted metadata ownership

One formation produces one accepted Metamodel. Its Metadata Compiler
builds the immutable canonical Entity sequence and local lookup.
Language wrappers may add binding state but answer all model questions,
including descriptor export, from this Metamodel.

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

These constraints let a reader split a dotted reference without a model.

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

**Parse rule.** Split on dots. The last segment starting with an uppercase
letter is the Entity's local name. Earlier segments form the namespace
and later ones the member path. With no such segment the path is
relative to the subject supplied by its position.

```text
parallax.compatibility.Order.id   ->  Entity parallax.compatibility.Order  member (id)
Order.address.city                ->  Entity Order                        member (address, city)
catalog.SharedVariant             ->  Entity catalog.SharedVariant        member ()
address.city                      ->  no Entity                          member (address, city)
```

Apply this rule to every serialized reference position.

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

Unresolved declarations expose no lookup, effective view or facets.
Frontend order MAY be retained for diagnostics only. Local sequences
preserve authored order.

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

Standalone Entities and roots default to `ReadWrite`. Descendants inherit
the root's Persistence Mode and may not declare their own. Persistence
governs writes, independently of mutability, security or transaction scope.

`Table` and `Column` are the only constructible variants. `DocumentCollection`
and `ContainerDocument` remain reserved. Under either layout the declared
Storage Location remains a Column. A `DocumentPath` is a derived
[`MemberPlacement`](m-storage-layout.md), never a declaration.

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

`multiplicity` defaults to `One`. A `Many` Attribute holds an ordered,
duplicate-preserving sequence of non-null scalar values of its declared
type. Construction excludes nullable collections, length bounds, primary
keys, generation and optimistic locking. Axis endpoints, join endpoints
and index components also exclude collections. `column` and `read_only`
retain their usual meanings.

`max_length` cannot exceed 2147483647. KeySequence terms fit signed
64-bit integers.

An application-assigned primary key MUST be a single Int32, Int64,
String or Uuid Attribute. [KeySequence](m-pk-gen.md) accepts only Int32
or Int64. There is no framework UUID generator. Check eligibility at
Attribute construction before the Unresolved Metamodel. This check
does not constrain declared nullability.

Derive `framework_owned` during Entity normalization, identically across
frontends. It is true exactly for an `optimistic_locking` Attribute
or an endpoint of the containing Entity's As-Of Axes, by Attribute
Identity. Store this on accepted Attribute Metadata so assignment
checks need no Entity lookup. Callers cannot declare the flag or supply
these values. A `read_only` Attribute instead permits an initial value
but no later change.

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

An Index lists distinct local Attribute Identities in declaration order.
Indices are never inherited. Authored indices cannot name As-Of Axis
endpoints. [Storage Layout](m-storage-layout.md#physical-indices)
selects physical Columns and appends temporal ends.

The Entity declaring the key, even a tableless root, owns the derived
`declared_primary_key_index`. Otherwise it is absent. `indices` lists
it first when present, then `authored_indices` in order. All views
reuse the same immutable objects through resolution and acceptance.
`EntityMetadata.index` looks up both kinds by name. Names must be
distinct within the Entity regardless of components.

Resolution checks every Index's structure. When the local key, axes and
Index structure are valid, independently verify the derived Index's
presence, identity, uniqueness and component order. Report
`metamodel-primary-key-index-noncanonical` at the Entity Location on
mismatch. Invalid underlying structure retains its own diagnostics.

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
