from __future__ import annotations

from collections.abc import Iterator, Mapping
from typing import Any, Final

from parallax.core.internal.metamodel import (
    AbstractSubtype,
    AttributeIdentity,
    Cardinality,
    CompiledEntity,
    CompiledMetadata,
    ConcreteSubtype,
    DefiningRelationshipDeclaration,
    EntityIdentity,
    PrimaryKey,
    RelationshipDeclaration,
    RelationshipIdentity,
    RelationshipJoin,
    ReverseRelationshipDeclaration,
)
from parallax.core.internal.metamodel._accepted import FacetKey
from parallax.core.internal.model_formation import ModuleIdentity
from parallax.core.internal.relationship._facet import (
    FACET_KEY,
    RELATIONSHIP_MODULE,
    EntityReference,
    EntityRelationships,
    RelationshipFacet,
    RelationshipMetadata,
    inverted,
    relationship_facet,
)

__all__ = ["MODEL_COMPILER"]


def compile_facet(metadata: CompiledMetadata) -> RelationshipFacet:
    """Compile every accepted declaration of ``metadata`` into one directional
    value, and every Entity into the references its rows hold."""
    reverse_of: dict[RelationshipIdentity, RelationshipIdentity] = {}
    held: dict[EntityIdentity, list[EntityReference]] = {}
    for entity in metadata.entities:
        for declaration in entity.declared_relationships:
            match declaration:
                case DefiningRelationshipDeclaration():
                    for holder, reference in _references(declaration, metadata):
                        held.setdefault(holder, []).append(reference)
                case ReverseRelationshipDeclaration():
                    reverse_of[declaration.reverse_of] = declaration.identity

    return relationship_facet(
        {
            entity.identity: EntityRelationships(
                tuple(
                    _direction(declaration, metadata, reverse_of)
                    for declaration in entity.declared_relationships
                ),
                tuple(
                    reference
                    for position in _ancestry(entity, metadata)
                    for reference in held.get(position, ())
                ),
            )
            for entity in metadata.entities
        }
    )


def _references(
    declaration: DefiningRelationshipDeclaration, metadata: CompiledMetadata
) -> Iterator[tuple[EntityIdentity, EntityReference]]:
    """The Entity that holds the reference ``declaration`` forms, with that
    reference — both sides where either may (`m-relationship` *Reference
    direction*).

    A defining declaration alone forms the reference, since a reverse one
    denotes the same association. The many side holds it; of a one-to-one, the
    side joined on an Attribute other than its primary key; of a pair joined
    primary key to primary key, the owned side of a ``dependent`` one, and
    either side otherwise.
    """
    source = declaration.identity.source_entity
    target = declaration.join.target.entity
    join = declaration.join
    source_holds = EntityReference(join.source, target)
    target_holds = EntityReference(join.target, source)
    match declaration.cardinality:
        case Cardinality.MANY_TO_ONE:
            yield source, source_holds
        case Cardinality.ONE_TO_MANY:
            yield target, target_holds
        case Cardinality.ONE_TO_ONE:
            source_keyed = _is_primary_key(join.source, metadata)
            target_keyed = _is_primary_key(join.target, metadata)
            if source_keyed and target_keyed:
                yield target, target_holds
                if not declaration.dependent:
                    yield source, source_holds
            elif target_keyed:
                yield source, source_holds
            else:
                yield target, target_holds


def _is_primary_key(attribute: AttributeIdentity, metadata: CompiledMetadata) -> bool:
    owner = metadata.entity(attribute.entity)
    declared = None if owner is None else owner.attribute(attribute.name)
    return declared is not None and isinstance(declared.primary_key, PrimaryKey)


def _ancestry(entity: CompiledEntity, metadata: CompiledMetadata) -> Iterator[EntityIdentity]:
    """``entity`` and each of its ancestors, nearest first."""
    position: CompiledEntity | None = entity
    while position is not None:
        yield position.identity
        match position.inheritance:
            case AbstractSubtype(parent=parent) | ConcreteSubtype(parent=parent):
                position = metadata.entity(parent)
            case _:
                position = None


def _direction(
    declaration: RelationshipDeclaration,
    metadata: CompiledMetadata,
    reverse_of: Mapping[RelationshipIdentity, RelationshipIdentity],
) -> RelationshipMetadata:
    """The direction one accepted declaration names.

    ``reverse_of`` maps each defining declaration to the reverse declaration
    naming it, which only the reverse side records.
    """
    match declaration:
        case DefiningRelationshipDeclaration():
            peer = reverse_of.get(declaration.identity)
            return RelationshipMetadata(
                identity=declaration.identity,
                cardinality=declaration.cardinality,
                join=declaration.join,
                reverse=None if peer is None else peer.name,
                dependent=declaration.dependent,
                order_by=declaration.order_by,
            )
        case ReverseRelationshipDeclaration():
            return _reverse_direction(declaration, metadata)


def _reverse_direction(
    declaration: ReverseRelationshipDeclaration, metadata: CompiledMetadata
) -> RelationshipMetadata:
    """The direction a reverse declaration names, derived from its defining peer.

    The peer owns every mapping fact, so the derivation is mechanical: the join
    sides exchange places, the cardinality inverts, and dependency carries over.
    Only the ordering is the reverse declaration's own, because it orders the
    Entities this direction reaches rather than the ones the peer reaches.
    """
    owner = metadata.entity(declaration.reverse_of.source_entity)
    peer = None if owner is None else owner.relationship(declaration.reverse_of.name)
    if not isinstance(peer, DefiningRelationshipDeclaration):
        raise RuntimeError(
            f"relationship {declaration.identity.source_entity.canonical}."
            f"{declaration.identity.name} reverses "
            f"{declaration.reverse_of.source_entity.canonical}.{declaration.reverse_of.name}, "
            "which validation should have established as a defining declaration"
        )
    return RelationshipMetadata(
        identity=declaration.identity,
        cardinality=inverted(peer.cardinality),
        join=RelationshipJoin(source=peer.join.target, target=peer.join.source),
        reverse=peer.identity.name,
        dependent=peer.dependent,
        order_by=declaration.order_by,
    )


class RelationshipModelCompiler:
    """This module's Model Compiler: one facet, no prerequisite facet, no issues."""

    __slots__ = ()

    @property
    def owner(self) -> ModuleIdentity:
        """The catalog identity that owns this compiler."""
        return RELATIONSHIP_MODULE

    @property
    def facet_key(self) -> FacetKey[RelationshipFacet]:
        """The key the compiled facet is installed under."""
        return FACET_KEY

    @property
    def requires(self) -> frozenset[FacetKey[Any]]:
        """The facets this compiler reads; relationship formation reads none."""
        return frozenset()

    def compile(
        self, metadata: CompiledMetadata, required_facets: Mapping[FacetKey[Any], object]
    ) -> RelationshipFacet:
        """Compile ``metadata``'s relationship directions into the symmetric facet."""
        return compile_facet(metadata)


MODEL_COMPILER: Final[RelationshipModelCompiler] = RelationshipModelCompiler()
"""The single Model Compiler instance a composition root supplies.

It is stateless, so one instance serves every formation; the constant exists so
a profile names the compiler rather than constructing a second one."""
