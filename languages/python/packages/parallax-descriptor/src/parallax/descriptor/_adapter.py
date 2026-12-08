from __future__ import annotations

from collections.abc import Mapping
from dataclasses import dataclass
from typing import Final, cast

from parallax.core.internal.base import NeutralType, UsageError
from parallax.core.internal.metamodel import (
    APPLICATION_ASSIGNED,
    NOT_PRIMARY_KEY,
    TABLE_PER_CONCRETE_SUBTYPE,
    AbstractRoot,
    AbstractSubtype,
    AsOfAxisMetadata,
    AttributeIdentity,
    AttributeMetadata,
    AttributePrimaryKey,
    AttributeReference,
    Cardinality,
    Column,
    ConcreteSubtype,
    Document,
    EntityIdentity,
    EntityReference,
    ExactEntityReference,
    IndexIdentity,
    IndexMetadata,
    InheritanceStrategy,
    LocalIndices,
    MisplacedFamilyFact,
    Multiplicity,
    NestedValueObjectOccurrenceDeclaration,
    NullPlacement,
    PersistenceMode,
    PrimaryKey,
    RelationshipIdentity,
    RelationshipReference,
    RelativeEntityReference,
    SortDirection,
    StorageContainer,
    StorageLayout,
    Table,
    TablePerHierarchy,
    TemporalDimension,
    UnresolvedDefiningRelationshipDeclaration,
    UnresolvedEntityDeclaration,
    UnresolvedInheritance,
    UnresolvedMetamodel,
    UnresolvedRelationshipDeclaration,
    UnresolvedRelationshipJoin,
    UnresolvedRelationshipOrder,
    UnresolvedReverseRelationshipDeclaration,
    ValueObjectAttributeDeclaration,
    ValueObjectOccurrenceDeclaration,
    ValueObjectShapeDeclaration,
    ValueObjectShapeKey,
    derive_primary_key_index,
    designate_framework_owned,
)
from parallax.descriptor import _records
from parallax.descriptor._errors import DESCRIPTOR_VALUE_INVALID, DescriptorError
from parallax.descriptor._type_spelling import parse_type_spelling

__all__ = ["unresolved_metamodel"]

_CARDINALITIES: Final[Mapping[_records.RelationshipCardinality, Cardinality]] = {
    "one-to-one": Cardinality.ONE_TO_ONE,
    "many-to-one": Cardinality.MANY_TO_ONE,
    "one-to-many": Cardinality.ONE_TO_MANY,
}

_DIRECTIONS: Final[Mapping[str, SortDirection]] = {
    "asc": SortDirection.ASCENDING,
    "desc": SortDirection.DESCENDING,
}

_PLACEMENTS: Final[Mapping[str, NullPlacement]] = {
    "first": NullPlacement.NULLS_FIRST,
    "last": NullPlacement.NULLS_LAST,
}

_MULTIPLICITIES: Final[Mapping[_records.Multiplicity, Multiplicity]] = {
    "one": Multiplicity.ONE,
    "many": Multiplicity.MANY,
}

_DIMENSIONS: Final[Mapping[_records.TemporalDimension, TemporalDimension]] = {
    "valid-time": TemporalDimension.VALID_TIME,
    "transaction-time": TemporalDimension.TRANSACTION_TIME,
}


@dataclass(frozen=True, slots=True)
class _EntityDeclaration(LocalIndices):
    """One parsed Entity record seen through the Unresolved seam.

    Every member is the descriptor's own local declaration in authoring order.
    The record it was adapted from is not retained: the view is the declaration,
    not a handle back to interchange.
    """

    identity: EntityIdentity
    container: StorageContainer | None
    persistence: PersistenceMode | None
    layout: StorageLayout | None
    attributes: tuple[AttributeMetadata, ...]
    relationships: tuple[UnresolvedRelationshipDeclaration, ...]
    value_objects: tuple[ValueObjectOccurrenceDeclaration, ...]
    as_of_axes: tuple[AsOfAxisMetadata, ...]
    inheritance: UnresolvedInheritance | None
    misplaced_family_facts: tuple[MisplacedFamilyFact, ...]


@dataclass(frozen=True, slots=True)
class _UnresolvedMetamodel:
    """A nonempty enumeration of adapted declarations in document order."""

    entities: tuple[UnresolvedEntityDeclaration, ...]

    def misplaced_family_facts(
        self, declaration: UnresolvedEntityDeclaration
    ) -> tuple[MisplacedFamilyFact, ...]:
        # Formation asks only about the declarations this source enumerates.
        return cast("_EntityDeclaration", declaration).misplaced_family_facts


def unresolved_metamodel(metamodel: _records.Metamodel) -> UnresolvedMetamodel:
    """Adapt parsed descriptor records into formation's Unresolved Metamodel.

    Raises :class:`DescriptorError` when a record carries a value the model
    contract cannot represent — an unknown type spelling, an inheritance position
    missing the strategy or parent its role requires, or a value a model type
    refuses such as an empty namespace or a bounded length on a non-text
    Attribute. An empty document is rejected here as well, so formation never
    receives an empty source.
    """
    if not metamodel.entities:
        raise DescriptorError(DESCRIPTOR_VALUE_INVALID, "descriptor declares no entity")
    return _UnresolvedMetamodel(tuple(_adapted(entity) for entity in metamodel.entities))


def _adapted(entity: _records.Entity) -> UnresolvedEntityDeclaration:
    """One Entity record as a declaration, with model-value rejections classified.

    Model values enforce their own invariants by refusing construction, and this
    seam is where a record meets them. Their rejection is a fact about the
    descriptor, so it leaves here as a :class:`DescriptorError` naming the Entity
    rather than as the raw refusal.
    """
    try:
        return _declaration(entity)
    except DescriptorError:
        raise
    except (ValueError, UsageError) as error:
        raise DescriptorError(
            DESCRIPTOR_VALUE_INVALID, f"entity {entity.canonical_name!r}: {error}"
        ) from error


def _declaration(entity: _records.Entity) -> UnresolvedEntityDeclaration:
    identity = EntityIdentity(entity.namespace, entity.name)
    where = f"entity {identity.canonical!r}"
    container = None if entity.table is None else Table(entity.table)
    as_of_axes = tuple(_axis(identity, axis) for axis in entity.as_of_axes)
    # The designation is derived, and both frontends derive it through the one
    # shared rule so a declared member judges the same whichever built it.
    attributes = designate_framework_owned(
        (_attribute(identity, member, where) for member in entity.attributes), as_of_axes
    )
    return _EntityDeclaration(
        identity=identity,
        container=container,
        persistence=_persistence(entity),
        layout=_layout(entity),
        attributes=attributes,
        relationships=tuple(_relationship(identity, member) for member in entity.relationships),
        value_objects=tuple(_value_object(member, where) for member in entity.value_objects),
        as_of_axes=as_of_axes,
        inheritance=None if entity.inheritance is None else _inheritance(entity.inheritance, where),
        misplaced_family_facts=_misplaced_family_facts(entity),
        declared_primary_key_index=derive_primary_key_index(
            entity=identity, container=container, attributes=attributes, as_of_axes=as_of_axes
        ),
        authored_indices=tuple(_index(identity, member) for member in entity.indices),
    )


def _misplaced_family_facts(entity: _records.Entity) -> tuple[MisplacedFamilyFact, ...]:
    """The family facts ``entity`` states where the inheritance algebra has no
    place for them, which formation refuses rather than this adapter dropping.

    The canonical schema refuses a stated strategy or tag; only a document
    formed as written carries one this far.
    """
    inheritance = entity.inheritance
    if inheritance is None:
        return ()
    if inheritance.role == "root":
        tagged = inheritance.strategy == "table-per-concrete-subtype" and (
            inheritance.tag_column is not None
        )
        return (MisplacedFamilyFact.TABLE_PER_CONCRETE_SUBTYPE_TAG,) if tagged else ()
    facts: list[MisplacedFamilyFact] = []
    if inheritance.strategy is not None:
        facts.append(MisplacedFamilyFact.SUBTYPE_STRATEGY)
    if entity.temporality is not None:
        facts.append(MisplacedFamilyFact.SUBTYPE_TEMPORALITY)
    return tuple(facts)


def _persistence(entity: _records.Entity) -> PersistenceMode | None:
    """The Persistence Mode this Entity itself declares, if any.

    Absence is a declaration fact, not the Read Write default: on a standalone
    Entity or a family root it means the default, and on a descendant it means
    inherit. An explicitly declared Read Write is therefore reported as declared,
    so a family rule can still see a descendant that spelled a mode at all.
    """
    match entity.persistence:
        case None:
            return None
        case "read-write":
            return PersistenceMode.READ_WRITE
        case "read-only":
            return PersistenceMode.READ_ONLY


def _layout(entity: _records.Entity) -> StorageLayout | None:
    """The Storage Layout this Entity itself declares, if any.

    Absence is a declaration fact rather than the Columns default: on a
    standalone Entity or a family root it selects Columns, and on a descendant it
    means inherit, so a family rule can still see a descendant that declared a
    layout at all.
    """
    if entity.layout is None:
        return None
    return Document(entity.layout.column)


def _attribute(
    entity: EntityIdentity, attribute: _records.Attribute, where: str
) -> AttributeMetadata:
    return AttributeMetadata(
        identity=AttributeIdentity(entity, attribute.name),
        type=_neutral_type(attribute.type, f"{where} attribute {attribute.name!r}"),
        storage=Column(attribute.column),
        primary_key=_primary_key(attribute),
        nullable=attribute.nullable,
        max_length=attribute.max_length,
        read_only=attribute.read_only,
        optimistic_locking=attribute.optimistic_locking,
        multiplicity=_MULTIPLICITIES[attribute.multiplicity],
    )


def _primary_key(attribute: _records.Attribute) -> AttributePrimaryKey:
    """The Attribute's primary-key state, generation included on the key branch.

    An omitted generator on a declared key normalizes to Application Assigned,
    which is also how the descriptor's own canonical form spells it.
    """
    if not attribute.primary_key:
        return NOT_PRIMARY_KEY
    generation = attribute.pk_generation
    return PrimaryKey(APPLICATION_ASSIGNED if generation is None else generation)


def _neutral_type(spelling: str, where: str) -> NeutralType:
    resolved = parse_type_spelling(spelling)
    if resolved is None:
        raise DescriptorError(
            DESCRIPTOR_VALUE_INVALID, f"{where}: {spelling!r} is not a neutral type spelling"
        )
    return resolved


def _axis(entity: EntityIdentity, axis: _records.AsOfAxisMetadata) -> AsOfAxisMetadata:
    return AsOfAxisMetadata(
        dimension=_DIMENSIONS[axis.dimension],
        start_attribute=AttributeIdentity(entity, axis.start_attribute),
        end_attribute=AttributeIdentity(entity, axis.end_attribute),
    )


def _index(entity: EntityIdentity, index: _records.Index) -> IndexMetadata:
    return IndexMetadata(
        identity=IndexIdentity(entity, index.name),
        attributes=tuple(AttributeIdentity(entity, name) for name in index.attributes),
        unique=index.unique,
    )


def _relationship(
    entity: EntityIdentity, declaration: _records.RelationshipDeclaration
) -> UnresolvedRelationshipDeclaration:
    identity = RelationshipIdentity(entity, declaration.name)
    match declaration:
        case _records.DefiningRelationship():
            return UnresolvedDefiningRelationshipDeclaration(
                identity=identity,
                cardinality=_CARDINALITIES[declaration.cardinality],
                join=UnresolvedRelationshipJoin(
                    source=AttributeIdentity(entity, declaration.join.source),
                    target=AttributeReference(
                        entity=_entity_reference(declaration.join.target.entity),
                        name=declaration.join.target.attribute,
                    ),
                ),
                dependent=declaration.dependent,
                order_by=_order_by(declaration.order_by),
            )
        case _records.ReverseRelationship():
            owner, _, peer = declaration.reverse_of.rpartition(".")
            return UnresolvedReverseRelationshipDeclaration(
                identity=identity,
                reverse_of=RelationshipReference(entity=_entity_reference(owner), name=peer),
                order_by=_order_by(declaration.order_by),
            )


def _order_by(
    terms: tuple[_records.OrderByTerm, ...],
) -> tuple[UnresolvedRelationshipOrder, ...]:
    return tuple(
        UnresolvedRelationshipOrder(term.attr, _DIRECTIONS[term.direction], _PLACEMENTS[term.nulls])
        for term in terms
    )


def _entity_reference(spelling: str) -> EntityReference:
    """The reference an authored Entity spelling denotes.

    A bare name is relative to whichever Entity declares it, and a qualified
    name is already exact — its namespace is everything before the final dot,
    so a dotted namespace qualifies exactly as a simple one does. The reference
    keeps no owner, no raw spelling, and no fallback state.
    """
    namespace, dot, name = spelling.rpartition(".")
    if not dot:
        return RelativeEntityReference(spelling)
    return ExactEntityReference(EntityIdentity(namespace, name))


def _inheritance(inheritance: _records.Inheritance, where: str) -> UnresolvedInheritance:
    match inheritance.role:
        case "root":
            return AbstractRoot(_strategy(inheritance, where))
        case "abstract-subtype":
            return AbstractSubtype(_parent(inheritance, where))
        case "concrete-subtype":
            return ConcreteSubtype(_parent(inheritance, where), inheritance.tag_value)


def _strategy(inheritance: _records.Inheritance, where: str) -> InheritanceStrategy:
    match inheritance.strategy:
        case "table-per-hierarchy":
            tag_column = inheritance.tag_column
            if tag_column is None:
                raise DescriptorError(
                    DESCRIPTOR_VALUE_INVALID,
                    f"{where}: a table-per-hierarchy root declares a tag column",
                )
            return TablePerHierarchy(tag_column)
        case "table-per-concrete-subtype":
            return TABLE_PER_CONCRETE_SUBTYPE
        case None:
            raise DescriptorError(
                DESCRIPTOR_VALUE_INVALID, f"{where}: an inheritance root declares a strategy"
            )


def _parent(inheritance: _records.Inheritance, where: str) -> EntityReference:
    parent = inheritance.parent
    if parent is None:
        raise DescriptorError(
            DESCRIPTOR_VALUE_INVALID, f"{where}: an inheritance descendant names its parent"
        )
    return _entity_reference(parent)


def _value_object(occurrence: _records.ValueObject, where: str) -> ValueObjectOccurrenceDeclaration:
    return ValueObjectOccurrenceDeclaration(
        name=occurrence.name,
        storage=Column(occurrence.storage_column),
        shape=_shape(occurrence.attributes, occurrence.value_objects, f"{where}.{occurrence.name}"),
        multiplicity=_MULTIPLICITIES[occurrence.multiplicity],
        nullable=occurrence.nullable,
    )


def _nested_value_object(
    occurrence: _records.NestedValueObject, where: str
) -> NestedValueObjectOccurrenceDeclaration:
    return NestedValueObjectOccurrenceDeclaration(
        name=occurrence.name,
        shape=_shape(occurrence.attributes, occurrence.value_objects, f"{where}.{occurrence.name}"),
        multiplicity=_MULTIPLICITIES[occurrence.multiplicity],
        nullable=occurrence.nullable,
    )


def _shape(
    attributes: tuple[_records.ValueObjectAttribute, ...],
    value_objects: tuple[_records.NestedValueObject, ...],
    where: str,
) -> ValueObjectShapeDeclaration:
    """One occurrence's shape, with a Shape Key minted for this declaration.

    A descriptor spells every occurrence out in full and never names a reusable
    type, so no two occurrences share a declaration node and each therefore
    carries its own key — structurally equal shapes stay distinct declarations.
    """
    return ValueObjectShapeDeclaration(
        key=ValueObjectShapeKey(),
        attributes=tuple(
            ValueObjectAttributeDeclaration(
                name=member.name,
                type=_neutral_type(member.type, f"{where}.{member.name}"),
                nullable=member.nullable,
                multiplicity=_MULTIPLICITIES[member.multiplicity],
            )
            for member in attributes
        ),
        value_objects=tuple(_nested_value_object(member, where) for member in value_objects),
    )
