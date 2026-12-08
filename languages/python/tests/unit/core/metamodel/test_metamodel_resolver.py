"""m-metamodel: the fixed foundational resolver and its complete issue vocabulary."""

from __future__ import annotations

import random
from dataclasses import replace

import pytest

from parallax.core.internal import base
from parallax.core.internal.metamodel import (
    AbstractRoot,
    AbstractSubtype,
    AsOfAxisLocation,
    AsOfAxisMetadata,
    AttributeIdentity,
    AttributeLocation,
    AttributeMetadata,
    AttributeReference,
    Cardinality,
    Column,
    ConcreteSubtype,
    DefiningRelationshipDeclaration,
    EntityIdentity,
    EntityLocation,
    ExactEntityReference,
    IndexIdentity,
    IndexMetadata,
    MetamodelIssue,
    Multiplicity,
    NestedValueObjectOccurrenceDeclaration,
    RelationshipIdentity,
    RelationshipJoin,
    RelationshipLocation,
    RelationshipOrder,
    RelationshipReference,
    RelativeEntityReference,
    ReverseRelationshipDeclaration,
    SortDirection,
    Table,
    TablePerHierarchy,
    TemporalDimension,
    UnresolvedDefiningRelationshipDeclaration,
    UnresolvedRelationshipJoin,
    UnresolvedRelationshipOrder,
    UnresolvedReverseRelationshipDeclaration,
    ValueObjectAttributeDeclaration,
    ValueObjectIdentity,
    ValueObjectLocation,
    ValueObjectOccurrenceDeclaration,
    ValueObjectShapeDeclaration,
    ValueObjectShapeKey,
    default_column_name,
)
from parallax.core.internal.metamodel._resolve import (
    AS_OF_ATTRIBUTE_DUPLICATE,
    AS_OF_ATTRIBUTE_MISSING,
    AS_OF_ATTRIBUTE_NONCANONICAL,
    AS_OF_ATTRIBUTE_OWNER,
    AS_OF_ATTRIBUTE_TYPE,
    AS_OF_DIMENSION_DUPLICATE,
    DUPLICATE_ENTITY_IDENTITY,
    ENTITY_REFERENCE_NOT_EXPRESSIBLE,
    INDEX_ATTRIBUTE_DUPLICATE,
    INDEX_ATTRIBUTE_MISSING,
    INDEX_ATTRIBUTE_NOT_LOCAL,
    INDEX_EMPTY,
    INDEX_IDENTITY_DUPLICATE,
    INVALID_ENTITY_IDENTITY,
    INVALID_INDEX_IDENTITY,
    LOCAL_MEMBER_COLLISION,
    PRIMARY_KEY_MISSING,
    PRIMARY_KEY_MULTIPLE,
    TEMPORAL_MEMBER_RESERVED,
    UNRESOLVED_ATTRIBUTE_REFERENCE,
    UNRESOLVED_ENTITY_REFERENCE,
    UNRESOLVED_RELATIONSHIP_REFERENCE,
)
from tests.unit._metamodel_support import (
    Declaration,
    accepted,
    attribute,
    codes,
    identity,
    instant,
    key,
    rejection,
    source,
)

_ORDER = identity("Order")
_ITEM = identity("Item")
_ANIMAL = identity("Animal")
_PET = identity("Pet")
_DOG = identity("Dog")


def _shape(*attributes: ValueObjectAttributeDeclaration) -> ValueObjectShapeDeclaration:
    return ValueObjectShapeDeclaration(ValueObjectShapeKey(), attributes=attributes)


def _order() -> Declaration:
    """An Entity owning one defining to-many relationship with ordering."""
    return Declaration(
        identity=_ORDER,
        container=Table("orders"),
        attributes=(key(_ORDER), attribute(_ORDER, "sku", type=base.STRING)),
        relationships=(
            UnresolvedDefiningRelationshipDeclaration(
                identity=RelationshipIdentity(_ORDER, "items"),
                cardinality=Cardinality.ONE_TO_MANY,
                join=UnresolvedRelationshipJoin(
                    source=AttributeIdentity(_ORDER, "id"),
                    target=AttributeReference(RelativeEntityReference("Item"), "orderId"),
                ),
                order_by=(UnresolvedRelationshipOrder("sku", SortDirection.DESCENDING),),
            ),
        ),
    )


def _item() -> Declaration:
    """The peer Entity, naming the defining declaration from the reverse side."""
    return Declaration(
        identity=_ITEM,
        container=Table("item"),
        attributes=(
            key(_ITEM),
            attribute(_ITEM, "orderId", column="order_id"),
            attribute(_ITEM, "sku", type=base.STRING),
        ),
        relationships=(
            UnresolvedReverseRelationshipDeclaration(
                identity=RelationshipIdentity(_ITEM, "order"),
                reverse_of=RelationshipReference(RelativeEntityReference("Order"), "items"),
                order_by=(UnresolvedRelationshipOrder("sku"),),
            ),
        ),
    )


def test_a_well_formed_model_resolves_to_a_canonical_candidate() -> None:
    candidate = accepted(source(_order(), _item()))
    assert [entity.identity for entity in candidate.entities] == [_ITEM, _ORDER]
    assert candidate.entity(_ORDER) is not None
    assert candidate.entity(identity("Absent")) is None


def test_a_defining_declaration_resolves_its_join_target_and_ordering() -> None:
    candidate = accepted(source(_order(), _item()))
    order = candidate.entity(_ORDER)
    assert order is not None
    declared = order.relationships[0]
    assert declared == DefiningRelationshipDeclaration(
        identity=RelationshipIdentity(_ORDER, "items"),
        cardinality=Cardinality.ONE_TO_MANY,
        join=RelationshipJoin(
            source=AttributeIdentity(_ORDER, "id"), target=AttributeIdentity(_ITEM, "orderId")
        ),
        order_by=(RelationshipOrder(AttributeIdentity(_ITEM, "sku"), SortDirection.DESCENDING),),
    )


def test_a_reverse_declaration_resolves_only_to_its_peer_identity() -> None:
    candidate = accepted(source(_order(), _item()))
    item = candidate.entity(_ITEM)
    assert item is not None
    assert item.relationships[0] == ReverseRelationshipDeclaration(
        identity=RelationshipIdentity(_ITEM, "order"),
        reverse_of=RelationshipIdentity(_ORDER, "items"),
        order_by=(RelationshipOrder(AttributeIdentity(_ORDER, "sku"), SortDirection.ASCENDING),),
    )


def _items_of(entity: EntityIdentity, target: EntityIdentity) -> Declaration:
    """``entity`` keyed and defining ``items`` over an exact ``target``."""
    return Declaration(
        identity=entity,
        attributes=(key(entity),),
        relationships=(
            UnresolvedDefiningRelationshipDeclaration(
                identity=RelationshipIdentity(entity, "items"),
                cardinality=Cardinality.ONE_TO_MANY,
                join=UnresolvedRelationshipJoin(
                    source=AttributeIdentity(entity, "id"),
                    target=AttributeReference(ExactEntityReference(target), "orderId"),
                ),
            ),
        ),
    )


def test_an_exact_unnamespaced_reference_is_not_an_owner_relative_name() -> None:
    ownerless = EntityIdentity(None, "Item")
    namespaced_peer = Declaration(
        identity=_ITEM, attributes=(key(_ITEM), attribute(_ITEM, "orderId"))
    )
    assert codes(source(_items_of(_ORDER, ownerless), namespaced_peer)) == (
        UNRESOLVED_ENTITY_REFERENCE,
    )

    ownerless_order = EntityIdentity(None, "Order")
    ownerless_peer = Declaration(
        identity=ownerless, attributes=(key(ownerless), attribute(ownerless, "orderId"))
    )
    candidate = accepted(source(_items_of(ownerless_order, ownerless), ownerless_peer))
    resolved = candidate.entity(ownerless_order)
    assert resolved is not None
    declared = resolved.relationships[0]
    assert isinstance(declared, DefiningRelationshipDeclaration)
    assert declared.join.target.entity == ownerless


def test_a_namespaced_entitys_reference_to_an_ownerless_entity_is_not_expressible() -> None:
    ownerless = EntityIdentity(None, "Item")
    ownerless_peer = Declaration(
        identity=ownerless,
        attributes=(key(ownerless), attribute(ownerless, "orderId")),
        relationships=(
            UnresolvedDefiningRelationshipDeclaration(
                identity=RelationshipIdentity(ownerless, "order"),
                cardinality=Cardinality.MANY_TO_ONE,
                join=UnresolvedRelationshipJoin(
                    source=AttributeIdentity(ownerless, "orderId"),
                    target=AttributeReference(RelativeEntityReference("Order"), "id"),
                ),
            ),
        ),
        inheritance=AbstractRoot(TablePerHierarchy("kind")),
    )
    reverse = UnresolvedReverseRelationshipDeclaration(
        identity=RelationshipIdentity(_PET, "orders"),
        reverse_of=RelationshipReference(ExactEntityReference(ownerless), "order"),
    )
    subtype = Declaration(
        identity=_PET,
        relationships=(reverse,),
        inheritance=ConcreteSubtype(ExactEntityReference(ownerless), "pet"),
    )
    order = EntityIdentity(None, "Order")
    ownerless_order = Declaration(identity=order, attributes=(key(order),))
    related = (EntityLocation(ownerless),)
    assert rejection(
        source(_items_of(_ORDER, ownerless), ownerless_peer, subtype, ownerless_order)
    ) == (
        MetamodelIssue(
            ENTITY_REFERENCE_NOT_EXPRESSIBLE,
            RelationshipLocation(RelationshipIdentity(_ORDER, "items")),
            related,
        ),
        MetamodelIssue(ENTITY_REFERENCE_NOT_EXPRESSIBLE, EntityLocation(_PET), related),
        MetamodelIssue(
            ENTITY_REFERENCE_NOT_EXPRESSIBLE,
            RelationshipLocation(RelationshipIdentity(_PET, "orders")),
            related,
        ),
    )


def test_an_inexpressible_reference_still_has_its_known_target_s_members_checked() -> None:
    ownerless = EntityIdentity(None, "Item")
    keyed_only = Declaration(identity=ownerless, attributes=(key(ownerless),))
    reverse = UnresolvedReverseRelationshipDeclaration(
        identity=RelationshipIdentity(_PET, "items"),
        reverse_of=RelationshipReference(ExactEntityReference(ownerless), "absent"),
        order_by=(UnresolvedRelationshipOrder("absent"),),
    )
    pet = Declaration(identity=_PET, attributes=(key(_PET),), relationships=(reverse,))
    issues = rejection(source(_items_of(_ORDER, ownerless), keyed_only, pet))
    assert {(issue.code, issue.location) for issue in issues} == {
        (
            ENTITY_REFERENCE_NOT_EXPRESSIBLE,
            RelationshipLocation(RelationshipIdentity(_ORDER, "items")),
        ),
        (
            UNRESOLVED_ATTRIBUTE_REFERENCE,
            RelationshipLocation(RelationshipIdentity(_ORDER, "items")),
        ),
        (
            ENTITY_REFERENCE_NOT_EXPRESSIBLE,
            RelationshipLocation(RelationshipIdentity(_PET, "items")),
        ),
        (
            UNRESOLVED_RELATIONSHIP_REFERENCE,
            RelationshipLocation(RelationshipIdentity(_PET, "items")),
        ),
        (
            UNRESOLVED_ATTRIBUTE_REFERENCE,
            RelationshipLocation(RelationshipIdentity(_PET, "items")),
        ),
    }


def test_a_qualified_reference_reaches_another_namespace() -> None:
    other = EntityIdentity("other", "Item")
    order = Declaration(
        identity=_ORDER,
        attributes=(key(_ORDER),),
        relationships=(
            UnresolvedDefiningRelationshipDeclaration(
                identity=RelationshipIdentity(_ORDER, "items"),
                cardinality=Cardinality.ONE_TO_MANY,
                join=UnresolvedRelationshipJoin(
                    source=AttributeIdentity(_ORDER, "id"),
                    target=AttributeReference(ExactEntityReference(other), "orderId"),
                ),
            ),
        ),
    )
    peer = Declaration(identity=other, attributes=(key(other), attribute(other, "orderId")))
    candidate = accepted(source(order, peer))
    resolved = candidate.entity(_ORDER)
    assert resolved is not None
    declared = resolved.relationships[0]
    assert isinstance(declared, DefiningRelationshipDeclaration)
    assert declared.join.target == AttributeIdentity(other, "orderId")


def _family() -> tuple[Declaration, Declaration, Declaration]:
    """A three-position hierarchy whose subtypes declare no key of their own."""
    root = Declaration(
        identity=_ANIMAL,
        container=Table("animal"),
        attributes=(key(_ANIMAL), attribute(_ANIMAL, "ownerId", column="owner_id")),
        inheritance=AbstractRoot(TablePerHierarchy("kind")),
    )
    middle = Declaration(
        identity=_PET,
        attributes=(attribute(_PET, "licenseId", type=base.STRING),),
        inheritance=AbstractSubtype(RelativeEntityReference("Animal")),
    )
    leaf = Declaration(
        identity=_DOG,
        attributes=(attribute(_DOG, "barkVolume"),),
        inheritance=ConcreteSubtype(RelativeEntityReference("Pet"), "dog"),
    )
    return root, middle, leaf


def test_inheritance_parents_resolve_to_identities_without_deriving_the_family() -> None:
    candidate = accepted(source(*_family()))
    middle = candidate.entity(_PET)
    leaf = candidate.entity(_DOG)
    root = candidate.entity(_ANIMAL)
    assert middle is not None and leaf is not None and root is not None
    assert middle.inheritance == AbstractSubtype(_ANIMAL)
    assert leaf.inheritance == ConcreteSubtype(_PET, "dog")
    assert root.inheritance == AbstractRoot(TablePerHierarchy("kind"))


def test_a_join_target_may_name_an_ancestors_attribute() -> None:
    owner = Declaration(
        identity=_ORDER,
        attributes=(key(_ORDER),),
        relationships=(
            UnresolvedDefiningRelationshipDeclaration(
                identity=RelationshipIdentity(_ORDER, "pets"),
                cardinality=Cardinality.ONE_TO_MANY,
                join=UnresolvedRelationshipJoin(
                    source=AttributeIdentity(_ORDER, "id"),
                    target=AttributeReference(RelativeEntityReference("Pet"), "ownerId"),
                ),
            ),
        ),
    )
    candidate = accepted(source(*_family(), owner))
    resolved = candidate.entity(_ORDER)
    assert resolved is not None
    declared = resolved.relationships[0]
    assert isinstance(declared, DefiningRelationshipDeclaration)
    assert declared.join.target == AttributeIdentity(_PET, "ownerId")


def test_an_ancestry_cycle_terminates_the_applicable_attribute_walk() -> None:
    left = Declaration(
        identity=_ANIMAL,
        attributes=(key(_ANIMAL),),
        inheritance=AbstractSubtype(RelativeEntityReference("Pet")),
    )
    right = Declaration(
        identity=_PET, inheritance=AbstractSubtype(RelativeEntityReference("Animal"))
    )
    owner = Declaration(
        identity=_ORDER,
        attributes=(key(_ORDER),),
        relationships=(
            UnresolvedDefiningRelationshipDeclaration(
                identity=RelationshipIdentity(_ORDER, "pets"),
                cardinality=Cardinality.ONE_TO_MANY,
                join=UnresolvedRelationshipJoin(
                    source=AttributeIdentity(_ORDER, "id"),
                    target=AttributeReference(RelativeEntityReference("Pet"), "absent"),
                ),
            ),
        ),
    )
    assert codes(source(left, right, owner)) == (UNRESOLVED_ATTRIBUTE_REFERENCE,)


def test_an_unresolvable_parent_ends_the_walk_and_reports_the_entity_reference() -> None:
    orphan = Declaration(
        identity=_PET,
        attributes=(attribute(_PET, "licenseId", type=base.STRING),),
        inheritance=ConcreteSubtype(RelativeEntityReference("Missing"), "pet"),
    )
    owner = Declaration(
        identity=_ORDER,
        attributes=(key(_ORDER),),
        relationships=(
            UnresolvedDefiningRelationshipDeclaration(
                identity=RelationshipIdentity(_ORDER, "pets"),
                cardinality=Cardinality.ONE_TO_MANY,
                join=UnresolvedRelationshipJoin(
                    source=AttributeIdentity(_ORDER, "id"),
                    target=AttributeReference(RelativeEntityReference("Pet"), "ownerId"),
                ),
            ),
        ),
    )
    assert codes(source(orphan, owner)) == (
        UNRESOLVED_ATTRIBUTE_REFERENCE,
        UNRESOLVED_ENTITY_REFERENCE,
    )


def test_an_ill_formed_entity_name_is_rejected_with_its_own_location() -> None:
    dotted = identity("a.b")
    issues = rejection(source(Declaration(identity=dotted, attributes=(key(dotted),))))
    assert [issue.code for issue in issues] == [INVALID_ENTITY_IDENTITY]


def test_duplicate_identities_are_legal_input_and_a_rejected_model() -> None:
    declaration = Declaration(identity=_ORDER, attributes=(key(_ORDER),))
    assert codes(source(declaration, declaration)) == (DUPLICATE_ENTITY_IDENTITY,)


def test_a_reference_into_duplicated_identities_ignores_frontend_order() -> None:
    """Frontend order is diagnostic only, so it cannot decide which duplicate a
    reference resolves against."""
    with_sku = Declaration(identity=_ITEM, attributes=(key(_ITEM), attribute(_ITEM, "sku")))
    without_sku = Declaration(identity=_ITEM, attributes=(key(_ITEM),))
    referrer = Declaration(
        identity=_ORDER,
        attributes=(key(_ORDER),),
        relationships=(
            UnresolvedDefiningRelationshipDeclaration(
                identity=RelationshipIdentity(_ORDER, "items"),
                cardinality=Cardinality.ONE_TO_MANY,
                join=UnresolvedRelationshipJoin(
                    source=AttributeIdentity(_ORDER, "id"),
                    target=AttributeReference(RelativeEntityReference("Item"), "sku"),
                ),
            ),
        ),
    )
    assert codes(source(with_sku, without_sku, referrer)) == (DUPLICATE_ENTITY_IDENTITY,)
    assert codes(source(without_sku, with_sku, referrer)) == (DUPLICATE_ENTITY_IDENTITY,)


def test_a_reverse_peer_is_found_through_any_declaration_bearing_its_identity() -> None:
    silent = Declaration(identity=_ORDER, attributes=(key(_ORDER),))
    declaring = Declaration(
        identity=_ORDER,
        attributes=(key(_ORDER),),
        relationships=(
            UnresolvedDefiningRelationshipDeclaration(
                identity=RelationshipIdentity(_ORDER, "items"),
                cardinality=Cardinality.ONE_TO_MANY,
                join=UnresolvedRelationshipJoin(
                    source=AttributeIdentity(_ORDER, "id"),
                    target=AttributeReference(RelativeEntityReference("Item"), "orderId"),
                ),
            ),
        ),
    )
    peer = Declaration(
        identity=_ITEM,
        attributes=(key(_ITEM), attribute(_ITEM, "orderId")),
        relationships=(
            UnresolvedReverseRelationshipDeclaration(
                identity=RelationshipIdentity(_ITEM, "order"),
                reverse_of=RelationshipReference(RelativeEntityReference("Order"), "items"),
            ),
        ),
    )
    assert codes(source(silent, declaring, peer)) == (DUPLICATE_ENTITY_IDENTITY,)
    assert codes(source(declaring, silent, peer)) == (DUPLICATE_ENTITY_IDENTITY,)


def test_one_defect_reached_from_two_declarations_reports_one_issue_identity() -> None:
    """A repeated ``(code, location, related)`` is a formation contract failure, so
    aggregation reports each identity once however many times it was reached."""
    keyless = Declaration(identity=_ORDER, attributes=(attribute(_ORDER, "sku"),))
    issues = rejection(source(keyless, keyless))
    assert [issue.code for issue in issues] == [DUPLICATE_ENTITY_IDENTITY, PRIMARY_KEY_MISSING]
    assert len(set(issues)) == len(issues)


def test_a_component_repeated_three_times_reports_one_duplicate_identity() -> None:
    component = AttributeIdentity(_ORDER, "id")
    declaration = Declaration(
        identity=_ORDER,
        attributes=(key(_ORDER),),
        authored_indices=(
            IndexMetadata(IndexIdentity(_ORDER, "orders_pk"), (component, component, component)),
        ),
    )
    issues = rejection(source(declaration))
    assert [issue.code for issue in issues] == [INDEX_ATTRIBUTE_DUPLICATE]


def test_every_repetition_a_legal_model_allows_still_reports_each_defect_once() -> None:
    """One model repeating every position a defect can be reached from twice.

    The formation seam holds the resolver to distinct issue identities, so a
    repetition that a frontend is allowed to hand over — a duplicated
    declaration, a repeated Index component, a redeclared Temporal Dimension, a
    name declared three times, an ordering term repeating a missing Attribute —
    must not turn a model defect into a contract failure.
    """
    component = AttributeIdentity(_ORDER, "absent")
    axis = AsOfAxisMetadata(
        TemporalDimension.VALID_TIME,
        AttributeIdentity(_ORDER, "gone"),
        AttributeIdentity(_ORDER, "gone"),
    )
    declaration = Declaration(
        identity=_ORDER,
        attributes=(attribute(_ORDER, "sku"), attribute(_ORDER, "sku"), attribute(_ORDER, "sku")),
        relationships=(
            UnresolvedDefiningRelationshipDeclaration(
                identity=RelationshipIdentity(_ORDER, "items"),
                cardinality=Cardinality.ONE_TO_MANY,
                join=UnresolvedRelationshipJoin(
                    source=AttributeIdentity(_ORDER, "id"),
                    target=AttributeReference(RelativeEntityReference("Item"), "nowhere"),
                ),
                order_by=(
                    UnresolvedRelationshipOrder("nowhere"),
                    UnresolvedRelationshipOrder("nowhere"),
                ),
            ),
        ),
        as_of_axes=(axis, axis),
        authored_indices=(
            IndexMetadata(IndexIdentity(_ORDER, "orders_ix"), (component, component)),
        ),
    )
    peer = Declaration(identity=_ITEM, attributes=(key(_ITEM),))
    issues = rejection(source(declaration, declaration, peer))
    assert len(set(issues)) == len(issues)
    assert sorted({issue.code for issue in issues}) == [
        AS_OF_ATTRIBUTE_DUPLICATE,
        AS_OF_ATTRIBUTE_MISSING,
        AS_OF_DIMENSION_DUPLICATE,
        DUPLICATE_ENTITY_IDENTITY,
        INDEX_ATTRIBUTE_DUPLICATE,
        INDEX_ATTRIBUTE_MISSING,
        LOCAL_MEMBER_COLLISION,
        PRIMARY_KEY_MISSING,
        UNRESOLVED_ATTRIBUTE_REFERENCE,
    ]


def test_an_unresolvable_relationship_reference_is_reported_once() -> None:
    item = Declaration(
        identity=_ITEM,
        attributes=(key(_ITEM),),
        relationships=(
            UnresolvedReverseRelationshipDeclaration(
                identity=RelationshipIdentity(_ITEM, "order"),
                reverse_of=RelationshipReference(RelativeEntityReference("Order"), "absent"),
            ),
        ),
    )
    order = Declaration(identity=_ORDER, attributes=(key(_ORDER),))
    issues = rejection(source(order, item))
    assert [issue.code for issue in issues] == [UNRESOLVED_RELATIONSHIP_REFERENCE]
    assert issues[0].related == (RelationshipLocation(RelationshipIdentity(_ORDER, "absent")),)


def test_a_reverse_declaration_reports_an_unresolvable_peer_entity() -> None:
    item = Declaration(
        identity=_ITEM,
        attributes=(key(_ITEM),),
        relationships=(
            UnresolvedReverseRelationshipDeclaration(
                identity=RelationshipIdentity(_ITEM, "order"),
                reverse_of=RelationshipReference(RelativeEntityReference("Missing"), "items"),
            ),
        ),
    )
    assert codes(source(item)) == (UNRESOLVED_ENTITY_REFERENCE,)


def test_a_reverse_declarations_ordering_resolves_against_its_peer_entity() -> None:
    item = Declaration(
        identity=_ITEM,
        attributes=(key(_ITEM), attribute(_ITEM, "orderId"), attribute(_ITEM, "sku")),
        relationships=(
            UnresolvedReverseRelationshipDeclaration(
                identity=RelationshipIdentity(_ITEM, "order"),
                reverse_of=RelationshipReference(RelativeEntityReference("Order"), "items"),
                order_by=(UnresolvedRelationshipOrder("absent"),),
            ),
        ),
    )
    assert codes(source(_order(), item)) == (UNRESOLVED_ATTRIBUTE_REFERENCE,)


def test_a_defining_declarations_ordering_resolves_against_its_target() -> None:
    order = Declaration(
        identity=_ORDER,
        attributes=(key(_ORDER),),
        relationships=(
            UnresolvedDefiningRelationshipDeclaration(
                identity=RelationshipIdentity(_ORDER, "items"),
                cardinality=Cardinality.ONE_TO_MANY,
                join=UnresolvedRelationshipJoin(
                    source=AttributeIdentity(_ORDER, "id"),
                    target=AttributeReference(RelativeEntityReference("Item"), "orderId"),
                ),
                order_by=(UnresolvedRelationshipOrder("absent"),),
            ),
        ),
    )
    item = Declaration(identity=_ITEM, attributes=(key(_ITEM), attribute(_ITEM, "orderId")))
    assert codes(source(order, item)) == (UNRESOLVED_ATTRIBUTE_REFERENCE,)


def test_attributes_relationships_and_value_objects_share_one_namespace() -> None:
    clashing = Declaration(
        identity=_ORDER,
        attributes=(key(_ORDER), attribute(_ORDER, "items", type=base.STRING)),
        relationships=(
            UnresolvedReverseRelationshipDeclaration(
                identity=RelationshipIdentity(_ORDER, "items"),
                reverse_of=RelationshipReference(RelativeEntityReference("Order"), "items"),
            ),
        ),
        value_objects=(
            ValueObjectOccurrenceDeclaration(
                "items",
                Column("items"),
                _shape(ValueObjectAttributeDeclaration("city", base.STRING)),
            ),
        ),
    )
    assert codes(source(clashing)) == (LOCAL_MEMBER_COLLISION, LOCAL_MEMBER_COLLISION)


def test_scalar_and_nested_names_collide_inside_one_value_object() -> None:
    inner = _shape(ValueObjectAttributeDeclaration("city", base.STRING))
    outer = ValueObjectShapeDeclaration(
        ValueObjectShapeKey(),
        attributes=(ValueObjectAttributeDeclaration("geo", base.STRING),),
        value_objects=(NestedValueObjectOccurrenceDeclaration("geo", inner),),
    )
    declaration = Declaration(
        identity=_ORDER,
        attributes=(key(_ORDER),),
        value_objects=(ValueObjectOccurrenceDeclaration("address", Column("address"), outer),),
    )
    assert codes(source(declaration)) == (LOCAL_MEMBER_COLLISION,)


def test_a_shape_graph_that_re_enters_one_key_stops_the_collision_walk() -> None:
    """A containment cycle belongs to ``m-value-object``, so the walk only stops."""
    shared = ValueObjectShapeKey()
    inner = ValueObjectShapeDeclaration(
        shared, attributes=(ValueObjectAttributeDeclaration("city", base.STRING),)
    )
    outer = ValueObjectShapeDeclaration(
        shared, value_objects=(NestedValueObjectOccurrenceDeclaration("inner", inner),)
    )
    declaration = Declaration(
        identity=_ORDER,
        attributes=(key(_ORDER),),
        value_objects=(ValueObjectOccurrenceDeclaration("address", Column("address"), outer),),
    )
    assert accepted(source(declaration)).entity(_ORDER) is not None


_RESERVED_NAMES = ("validStart", "validEnd", "txStart", "txEnd")
_NAME_DIMENSIONS = {
    "validStart": TemporalDimension.VALID_TIME,
    "validEnd": TemporalDimension.VALID_TIME,
    "txStart": TemporalDimension.TRANSACTION_TIME,
    "txEnd": TemporalDimension.TRANSACTION_TIME,
}
_PROFILE_ENDPOINTS: dict[str, tuple[tuple[TemporalDimension, str, str], ...]] = {
    "non-temporal": (),
    "transaction-time": ((TemporalDimension.TRANSACTION_TIME, "openedAt", "closedAt"),),
    "bitemporal": (
        (TemporalDimension.VALID_TIME, "effectiveFrom", "effectiveTo"),
        (TemporalDimension.TRANSACTION_TIME, "openedAt", "closedAt"),
    ),
}
_LEDGER = identity("Ledger")
_LINE = identity("Line")


def _ledger(
    profile: str,
    *,
    attributes: tuple[AttributeMetadata, ...] = (),
    relationships: tuple[UnresolvedDefiningRelationshipDeclaration, ...] = (),
    value_objects: tuple[ValueObjectOccurrenceDeclaration, ...] = (),
    inheritance: AbstractRoot | None = None,
    noncanonical: bool = False,
) -> Declaration:
    endpoints = _PROFILE_ENDPOINTS[profile]
    if not noncanonical:
        endpoints = tuple(
            (
                dimension,
                "validStart" if dimension is TemporalDimension.VALID_TIME else "txStart",
                "validEnd" if dimension is TemporalDimension.VALID_TIME else "txEnd",
            )
            for dimension, _, _ in endpoints
        )
    return Declaration(
        identity=_LEDGER,
        container=Table("ledger"),
        attributes=(
            key(_LEDGER),
            *(instant(_LEDGER, name) for _, start, end in endpoints for name in (start, end)),
            *attributes,
        ),
        relationships=relationships,
        value_objects=value_objects,
        as_of_axes=tuple(
            AsOfAxisMetadata(
                dimension, AttributeIdentity(_LEDGER, start), AttributeIdentity(_LEDGER, end)
            )
            for dimension, start, end in endpoints
        ),
        inheritance=inheritance,
    )


def _line() -> Declaration:
    """A peer a Ledger relationship can join to."""
    return Declaration(
        identity=_LINE,
        container=Table("line"),
        attributes=(key(_LINE), attribute(_LINE, "ledgerId", column="ledger_id")),
    )


def _to_lines(name: str) -> UnresolvedDefiningRelationshipDeclaration:
    return UnresolvedDefiningRelationshipDeclaration(
        identity=RelationshipIdentity(_LEDGER, name),
        cardinality=Cardinality.ONE_TO_MANY,
        join=UnresolvedRelationshipJoin(
            source=AttributeIdentity(_LEDGER, "id"),
            target=AttributeReference(RelativeEntityReference("Line"), "ledgerId"),
        ),
    )


def _occurrence(
    name: str, *nested: ValueObjectAttributeDeclaration
) -> ValueObjectOccurrenceDeclaration:
    shape = nested or (ValueObjectAttributeDeclaration("city", base.STRING),)
    return ValueObjectOccurrenceDeclaration(name, Column(default_column_name(name)), _shape(*shape))


def _related_axis(profile: str, name: str) -> tuple[AsOfAxisLocation, ...]:
    """The As-Of Axis an issue relates: only a dimension the profile declares."""
    dimension = _NAME_DIMENSIONS[name]
    declared = {axis for axis, _, _ in _PROFILE_ENDPOINTS[profile]}
    return (AsOfAxisLocation(_LEDGER, dimension),) if dimension in declared else ()


@pytest.mark.parametrize("profile", list(_PROFILE_ENDPOINTS))
@pytest.mark.parametrize("name", _RESERVED_NAMES)
def test_every_profile_reserves_every_endpoint_name_from_a_business_attribute(
    profile: str, name: str
) -> None:
    declaration = _ledger(profile, attributes=(instant(_LEDGER, name),), noncanonical=True)
    assert tuple(
        issue
        for issue in rejection(source(declaration))
        if issue.code != AS_OF_ATTRIBUTE_NONCANONICAL
    ) == (
        MetamodelIssue(
            TEMPORAL_MEMBER_RESERVED,
            AttributeLocation(AttributeIdentity(_LEDGER, name)),
            _related_axis(profile, name),
        ),
    )


@pytest.mark.parametrize("profile", list(_PROFILE_ENDPOINTS))
@pytest.mark.parametrize("name", _RESERVED_NAMES)
def test_every_profile_reserves_every_endpoint_name_from_a_relationship(
    profile: str, name: str
) -> None:
    declaration = _ledger(profile, relationships=(_to_lines(name),), noncanonical=True)
    assert tuple(
        issue
        for issue in rejection(source(declaration, _line()))
        if issue.code != AS_OF_ATTRIBUTE_NONCANONICAL
    ) == (
        MetamodelIssue(
            TEMPORAL_MEMBER_RESERVED,
            RelationshipLocation(RelationshipIdentity(_LEDGER, name)),
            _related_axis(profile, name),
        ),
    )


@pytest.mark.parametrize("profile", list(_PROFILE_ENDPOINTS))
@pytest.mark.parametrize("name", _RESERVED_NAMES)
def test_every_profile_reserves_every_endpoint_name_from_a_top_level_value_object(
    profile: str, name: str
) -> None:
    declaration = _ledger(profile, value_objects=(_occurrence(name),), noncanonical=True)
    assert tuple(
        issue
        for issue in rejection(source(declaration))
        if issue.code != AS_OF_ATTRIBUTE_NONCANONICAL
    ) == (
        MetamodelIssue(
            TEMPORAL_MEMBER_RESERVED,
            ValueObjectLocation(ValueObjectIdentity(_LEDGER, (name,))),
            _related_axis(profile, name),
        ),
    )


def test_every_member_kind_is_reported_at_its_own_position() -> None:
    declaration = _ledger(
        "transaction-time",
        noncanonical=True,
        attributes=(attribute(_LEDGER, "txStart", type=base.STRING),),
        relationships=(_to_lines("validEnd"),),
        value_objects=(_occurrence("txEnd"),),
    )
    transaction = (AsOfAxisLocation(_LEDGER, TemporalDimension.TRANSACTION_TIME),)
    assert tuple(
        issue
        for issue in rejection(source(declaration, _line()))
        if issue.code != AS_OF_ATTRIBUTE_NONCANONICAL
    ) == (
        MetamodelIssue(
            TEMPORAL_MEMBER_RESERVED,
            AttributeLocation(AttributeIdentity(_LEDGER, "txStart")),
            transaction,
        ),
        MetamodelIssue(
            TEMPORAL_MEMBER_RESERVED,
            RelationshipLocation(RelationshipIdentity(_LEDGER, "validEnd")),
        ),
        MetamodelIssue(
            TEMPORAL_MEMBER_RESERVED,
            ValueObjectLocation(ValueObjectIdentity(_LEDGER, ("txEnd",))),
            transaction,
        ),
    )


def test_a_reserved_name_repeated_across_member_kinds_also_collides() -> None:
    declaration = _ledger(
        "non-temporal",
        attributes=(attribute(_LEDGER, "txStart", type=base.STRING),),
        value_objects=(_occurrence("txStart"),),
    )
    reported = codes(source(declaration))
    assert reported.count(TEMPORAL_MEMBER_RESERVED) == 2
    assert LOCAL_MEMBER_COLLISION in reported


def test_an_inheritance_descendant_declaration_reserves_the_endpoint_names() -> None:
    root, middle, leaf = _family()
    descendant = Declaration(
        identity=_DOG,
        attributes=(*leaf.attributes, instant(_DOG, "validStart")),
        inheritance=leaf.inheritance,
    )
    assert rejection(source(root, middle, descendant)) == (
        MetamodelIssue(
            TEMPORAL_MEMBER_RESERVED, AttributeLocation(AttributeIdentity(_DOG, "validStart"))
        ),
    )


def test_nested_value_object_members_may_bear_an_endpoint_name() -> None:
    nested = _shape(ValueObjectAttributeDeclaration("txStart", base.TIMESTAMP))
    declaration = _ledger(
        "bitemporal",
        value_objects=(
            ValueObjectOccurrenceDeclaration(
                "audit",
                Column("audit"),
                ValueObjectShapeDeclaration(
                    ValueObjectShapeKey(),
                    attributes=(ValueObjectAttributeDeclaration("validStart", base.TIMESTAMP),),
                    value_objects=(NestedValueObjectOccurrenceDeclaration("txEnd", nested),),
                ),
            ),
        ),
    )
    assert accepted(source(declaration)).entity(_LEDGER) is not None


@pytest.mark.parametrize("profile", ["transaction-time", "bitemporal"])
def test_nonconventional_axis_endpoints_are_rejected(profile: str) -> None:
    issues = rejection(source(_ledger(profile, noncanonical=True)))
    assert issues == tuple(
        MetamodelIssue(
            AS_OF_ATTRIBUTE_NONCANONICAL,
            AsOfAxisLocation(_LEDGER, dimension),
            (AttributeLocation(AttributeIdentity(_LEDGER, name)),),
        )
        for dimension, start, end in _PROFILE_ENDPOINTS[profile]
        for name in sorted((start, end))
    )


def test_conventional_axis_attributes_are_exempt_by_identity() -> None:
    entity = identity("Balance")
    declaration = Declaration(
        identity=entity,
        attributes=(
            key(entity),
            instant(entity, "validStart"),
            instant(entity, "validEnd"),
            instant(entity, "txStart"),
            instant(entity, "txEnd"),
        ),
        as_of_axes=(
            AsOfAxisMetadata(
                TemporalDimension.VALID_TIME,
                AttributeIdentity(entity, "validStart"),
                AttributeIdentity(entity, "validEnd"),
            ),
            AsOfAxisMetadata(
                TemporalDimension.TRANSACTION_TIME,
                AttributeIdentity(entity, "txStart"),
                AttributeIdentity(entity, "txEnd"),
            ),
        ),
    )
    assert accepted(source(declaration)).entity(entity) is not None


def test_an_endpoint_name_on_another_dimensions_axis_is_noncanonical() -> None:
    entity = identity("Balance")
    declaration = Declaration(
        identity=entity,
        attributes=(key(entity), instant(entity, "validStart"), instant(entity, "validEnd")),
        as_of_axes=(
            AsOfAxisMetadata(
                TemporalDimension.TRANSACTION_TIME,
                AttributeIdentity(entity, "validStart"),
                AttributeIdentity(entity, "validEnd"),
            ),
        ),
    )
    assert rejection(source(declaration)) == tuple(
        MetamodelIssue(
            AS_OF_ATTRIBUTE_NONCANONICAL,
            AsOfAxisLocation(entity, TemporalDimension.TRANSACTION_TIME),
            (AttributeLocation(AttributeIdentity(entity, name)),),
        )
        for name in ("validEnd", "validStart")
    )


def test_a_standalone_entity_declares_exactly_one_primary_key() -> None:
    keyless = Declaration(identity=_ORDER, attributes=(attribute(_ORDER, "sku"),))
    assert codes(source(keyless)) == (PRIMARY_KEY_MISSING,)

    composite = Declaration(identity=_ORDER, attributes=(key(_ORDER), key(_ORDER, "sku")))
    issues = rejection(source(composite))
    assert [issue.code for issue in issues] == [PRIMARY_KEY_MULTIPLE]
    assert len(issues[0].related) == 2


@pytest.mark.parametrize(
    ("components", "expected"),
    [
        pytest.param((), INDEX_EMPTY, id="empty"),
        pytest.param((AttributeIdentity(_ORDER, "absent"),), INDEX_ATTRIBUTE_MISSING, id="missing"),
        pytest.param(
            (AttributeIdentity(_ITEM, "id"),), INDEX_ATTRIBUTE_NOT_LOCAL, id="other-entity"
        ),
        pytest.param(
            (AttributeIdentity(_ORDER, "id"), AttributeIdentity(_ORDER, "id")),
            INDEX_ATTRIBUTE_DUPLICATE,
            id="duplicate",
        ),
    ],
)
def test_index_components_are_local_distinct_and_nonempty(
    components: tuple[AttributeIdentity, ...], expected: str
) -> None:
    declaration = Declaration(
        identity=_ORDER,
        attributes=(key(_ORDER),),
        authored_indices=(IndexMetadata(IndexIdentity(_ORDER, "orders_pk"), components),),
    )
    assert expected in codes(source(declaration))


def test_two_indices_of_one_entity_may_not_bear_one_name() -> None:
    """Identity alone decides, so equal components neither cause nor excuse it.

    The frontends hand the derived primary-key Index over as an ordinary Index,
    so this is also what refuses an authored Index that claims the derived name.
    """
    component = AttributeIdentity(_ORDER, "id")
    declaration = Declaration(
        identity=_ORDER,
        attributes=(key(_ORDER), attribute(_ORDER, "sku")),
        authored_indices=(
            IndexMetadata(IndexIdentity(_ORDER, "orders_pk"), (component,), unique=True),
            IndexMetadata(IndexIdentity(_ORDER, "orders_pk"), (AttributeIdentity(_ORDER, "sku"),)),
        ),
    )
    assert codes(source(declaration)) == (INDEX_IDENTITY_DUPLICATE,)

    twinned = Declaration(
        identity=_ORDER,
        attributes=(key(_ORDER),),
        authored_indices=(
            IndexMetadata(IndexIdentity(_ORDER, "orders_pk"), (component,), unique=True),
            IndexMetadata(IndexIdentity(_ORDER, "orders_pk"), (component,), unique=True),
        ),
    )
    assert codes(source(twinned)) == (INDEX_IDENTITY_DUPLICATE,)


def test_an_authored_index_name_is_a_member_identifier_judged_once() -> None:
    component = AttributeIdentity(_ORDER, "id")
    declaration = Declaration(
        identity=_ORDER,
        attributes=(key(_ORDER),),
        authored_indices=(
            IndexMetadata(IndexIdentity(_ORDER, "By SKU"), (component,)),
            IndexMetadata(IndexIdentity(_ORDER, "By SKU"), (component,)),
            IndexMetadata(IndexIdentity(_ORDER, "by_sku_2"), (component,)),
        ),
    )
    assert codes(source(declaration)) == (INDEX_IDENTITY_DUPLICATE, INVALID_INDEX_IDENTITY)


def test_an_authored_index_name_is_judged_whole_and_apart_from_the_derived_name() -> None:
    component = AttributeIdentity(_ORDER, "id")
    trailing_newline = Declaration(
        identity=_ORDER,
        attributes=(key(_ORDER),),
        authored_indices=(IndexMetadata(IndexIdentity(_ORDER, "by_id\n"), (component,)),),
    )
    assert codes(source(trailing_newline)) == (INVALID_INDEX_IDENTITY,)
    derived_name = Declaration(
        identity=_ORDER,
        container=Table("order-items"),
        attributes=(key(_ORDER),),
        authored_indices=(IndexMetadata(IndexIdentity(_ORDER, "order-items_pk"), (component,)),),
    )
    assert codes(source(derived_name)) == (INDEX_IDENTITY_DUPLICATE, INVALID_INDEX_IDENTITY)


def test_an_entity_name_is_judged_whole() -> None:
    misnamed = identity("Order\n")
    declaration = Declaration(identity=misnamed, attributes=(key(misnamed),))
    assert INVALID_ENTITY_IDENTITY in codes(source(declaration))


def test_a_defect_two_indices_of_one_name_share_is_reported_once() -> None:
    absent = AttributeIdentity(_ORDER, "absent")
    declaration = Declaration(
        identity=_ORDER,
        attributes=(key(_ORDER),),
        authored_indices=(
            IndexMetadata(IndexIdentity(_ORDER, "orders_ix"), (absent,)),
            IndexMetadata(IndexIdentity(_ORDER, "orders_ix"), (absent,)),
        ),
    )
    issues = rejection(source(declaration))
    assert [issue.code for issue in issues] == [INDEX_ATTRIBUTE_MISSING, INDEX_IDENTITY_DUPLICATE]
    assert len(set(issues)) == len(issues)


def test_an_inherited_index_component_is_reported_as_not_local() -> None:
    root, middle, leaf = _family()
    indexed = Declaration(
        identity=leaf.identity,
        attributes=leaf.attributes,
        inheritance=leaf.inheritance,
        authored_indices=(
            IndexMetadata(IndexIdentity(_DOG, "dog_pk"), (AttributeIdentity(_DOG, "id"),)),
        ),
    )
    assert codes(source(root, middle, indexed)) == (INDEX_ATTRIBUTE_NOT_LOCAL,)


def test_as_of_axes_are_distinct_typed_and_locally_owned() -> None:
    entity = identity("Policy")
    declaration = Declaration(
        identity=entity,
        derive_primary_index=False,
        attributes=(
            key(entity),
            instant(entity, "validStart"),
            attribute(entity, "validEnd", type=base.INT64),
            instant(entity, "txStart"),
        ),
        as_of_axes=(
            AsOfAxisMetadata(
                TemporalDimension.VALID_TIME,
                AttributeIdentity(entity, "validStart"),
                AttributeIdentity(entity, "validEnd"),
            ),
            AsOfAxisMetadata(
                TemporalDimension.TRANSACTION_TIME,
                AttributeIdentity(entity, "txStart"),
                AttributeIdentity(entity, "txStart"),
            ),
            AsOfAxisMetadata(
                TemporalDimension.TRANSACTION_TIME,
                AttributeIdentity(_ORDER, "id"),
                AttributeIdentity(entity, "absent"),
            ),
        ),
    )
    reported = codes(source(declaration))
    assert set(reported) == {
        AS_OF_ATTRIBUTE_TYPE,
        AS_OF_ATTRIBUTE_DUPLICATE,
        AS_OF_ATTRIBUTE_NONCANONICAL,
        AS_OF_DIMENSION_DUPLICATE,
        AS_OF_ATTRIBUTE_OWNER,
        AS_OF_ATTRIBUTE_MISSING,
    }


def test_the_issue_sequence_is_stable_under_frontend_permutation() -> None:
    names = ("Delta", "Alpha", "Charlie", "Bravo")
    declarations = [Declaration(identity=identity(name), attributes=()) for name in names]
    expected = rejection(source(*declarations))
    assert [issue.location for issue in expected] == [
        EntityLocation(identity(name)) for name in sorted(names)
    ]
    shuffler = random.Random(20260722)
    for _ in range(10):
        permuted = list(declarations)
        shuffler.shuffle(permuted)
        assert rejection(source(*permuted)) == expected


def test_value_object_occurrences_reach_the_candidate_unchanged() -> None:
    shape = _shape(ValueObjectAttributeDeclaration("city", base.STRING))
    occurrence = ValueObjectOccurrenceDeclaration(
        "address", Column("address"), shape, multiplicity=Multiplicity.MANY
    )
    declaration = Declaration(
        identity=_ORDER, attributes=(key(_ORDER),), value_objects=(occurrence,)
    )
    candidate = accepted(source(declaration))
    resolved = candidate.entity(_ORDER)
    assert resolved is not None
    assert resolved.value_objects == (occurrence,)


@pytest.mark.parametrize(
    "field,value",
    [
        ("storage", Column("tx_start")),
        ("nullable", True),
        ("read_only", True),
    ],
)
@pytest.mark.parametrize("name", ["txStart", "txEnd"])
def test_axis_canonical_flags_and_columns(field: str, value: object, name: str) -> None:
    declaration = _ledger("transaction-time")
    declaration = replace(
        declaration,
        attributes=tuple(
            replace(attribute, **{field: value}) if attribute.identity.name == name else attribute
            for attribute in declaration.attributes
        ),
    )
    assert rejection(source(declaration)) == (
        MetamodelIssue(
            AS_OF_ATTRIBUTE_NONCANONICAL,
            AsOfAxisLocation(_LEDGER, TemporalDimension.TRANSACTION_TIME),
            (AttributeLocation(AttributeIdentity(_LEDGER, name)),),
        ),
    )


def test_multiple_endpoint_mismatches_and_duplicate_axes_report_once() -> None:
    declaration = _ledger("transaction-time")
    declaration = replace(
        declaration,
        attributes=tuple(
            replace(attribute, storage=Column("wrong"), nullable=True, read_only=True)
            if attribute.identity.name == "txStart"
            else attribute
            for attribute in declaration.attributes
        ),
        as_of_axes=declaration.as_of_axes * 2,
    )
    issues = rejection(source(declaration))
    assert tuple(issue for issue in issues if issue.code == AS_OF_ATTRIBUTE_NONCANONICAL) == (
        MetamodelIssue(
            AS_OF_ATTRIBUTE_NONCANONICAL,
            AsOfAxisLocation(_LEDGER, TemporalDimension.TRANSACTION_TIME),
            (AttributeLocation(AttributeIdentity(_LEDGER, "txStart")),),
        ),
    )
    assert codes(source(declaration)).count(AS_OF_DIMENSION_DUPLICATE) == 1


def test_swapped_endpoint_roles_are_noncanonical() -> None:
    declaration = _ledger("transaction-time")
    axis = declaration.as_of_axes[0]
    declaration = replace(
        declaration,
        as_of_axes=(
            replace(axis, start_attribute=axis.end_attribute, end_attribute=axis.start_attribute),
        ),
    )
    assert rejection(source(declaration)) == tuple(
        MetamodelIssue(
            AS_OF_ATTRIBUTE_NONCANONICAL,
            AsOfAxisLocation(_LEDGER, TemporalDimension.TRANSACTION_TIME),
            (AttributeLocation(AttributeIdentity(_LEDGER, name)),),
        )
        for name in ("txEnd", "txStart")
    )
