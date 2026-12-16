from __future__ import annotations

from collections.abc import Mapping
from typing import Final, Literal

from parallax.core.internal.base import UnsupportedError, UsageError
from parallax.core.internal.inheritance._compile import MODEL_COMPILER, root_metadata
from parallax.core.internal.inheritance._facet import (
    FACET_KEY,
    INHERITANCE_MODULE,
    WIRE_TYPE_KEY,
    EntityMemberSelection,
    InheritanceEntityView,
    InheritanceFacet,
    InheritanceFamilyView,
    InheritancePositionView,
    inheritance_facet_of,
)
from parallax.core.internal.inheritance._rules import ISSUE_CODES, RULE_SET
from parallax.core.internal.inheritance._table_groups import (
    AttributeTableContributor,
    InheritanceTableGroup,
    TableGroupContributor,
    TopLevelValueObjectTableContributor,
    project_table_groups,
)
from parallax.core.internal.metamodel import (
    AbstractRoot,
    AbstractSubtype,
    CompiledEntity,
    ConcreteSubtype,
    EntityIdentity,
    IndexMetadata,
)
from parallax.core.internal.metamodel import Metamodel as AcceptedMetamodel

__all__ = [
    "ABSTRACT_WRITE_TARGET",
    "FACET_KEY",
    "INHERITANCE_MODULE",
    "ISSUE_CODES",
    "MODEL_COMPILER",
    "RULE_SET",
    "SUBTYPE_WRITE_METADATA_FIELD",
    "SUBTYPE_WRITE_SET_BASED_UNSUPPORTED",
    "SUBTYPE_WRITE_SIBLING_ATTRIBUTE",
    "WIRE_TYPE_KEY",
    "AttributeTableContributor",
    "EntityMemberSelection",
    "InheritanceEntityView",
    "InheritanceFacet",
    "InheritanceFamilyView",
    "InheritancePositionView",
    "InheritanceTableGroup",
    "SubtypeWriteCode",
    "TableGroupContributor",
    "TopLevelValueObjectTableContributor",
    "family_variant_name",
    "inheritance_facet_of",
    "project_table_groups",
    "reject_predicate_write",
    "root_metadata",
    "secondary_unique_keys",
    "validate_subtype_write",
]


type SubtypeWriteCode = Literal[
    "subtype-write-set-based-unsupported",
    "subtype-write-metadata-field",
    "subtype-write-sibling-attribute",
    "abstract-write-target",
]
"""The concrete-subtype write-payload rules an inheritance-family write breaks,
raised under their core ``rejectedRule`` spellings: a set-based write as an
:class:`~parallax.core.internal.base.UnsupportedError`, since such writes are out of
scope rather than meaningless, and every other rule as a
:class:`~parallax.core.internal.base.UsageError`."""

SUBTYPE_WRITE_SET_BASED_UNSUPPORTED: Final = "subtype-write-set-based-unsupported"
SUBTYPE_WRITE_METADATA_FIELD: Final = "subtype-write-metadata-field"
SUBTYPE_WRITE_SIBLING_ATTRIBUTE: Final = "subtype-write-sibling-attribute"
ABSTRACT_WRITE_TARGET: Final = "abstract-write-target"


def family_variant_name(facet: InheritanceFacet, concrete: EntityIdentity) -> str:
    """Return ``concrete``'s variant spelling: its narrowed-view key segment and
    its table-per-concrete-subtype branch literal.

    A family-unique local Entity name stays bare. When two concrete subtypes in
    the same family share that local name across namespaces, the canonical
    qualified Entity spelling is required so the value resolves to exactly one
    accepted Identity.
    """
    concrete_view = _entity_view(facet, concrete)
    root_view = _entity_view(facet, concrete_view.root)
    matches = sum(1 for candidate in root_view.concrete_subtypes if candidate.name == concrete.name)
    return concrete.canonical if matches > 1 else concrete.name


_FORBIDDEN_METADATA_KEYS: frozenset[str] = frozenset({"tag", "tagValue", WIRE_TYPE_KEY})


def validate_subtype_write(
    model: AcceptedMetamodel, entity: CompiledEntity, row: Mapping[str, object]
) -> None:
    """Check payload errors before target validity. The caller handles unknown names."""
    if entity.inheritance is None:
        return
    facet = inheritance_facet_of(model)
    position = _entity_view(facet, entity.identity)
    key = position.primary_key.identity.name
    name = entity.identity.name
    if key not in row:
        raise UnsupportedError(
            SUBTYPE_WRITE_SET_BASED_UNSUPPORTED,
            f"{name}: write carries none of the family's primary-key attribute(s) "
            f"{[key]} -- a keyless payload denotes an unsupported set-based "
            "inheritance write",
        )
    forbidden = _FORBIDDEN_METADATA_KEYS
    if position.tag_column is not None:
        forbidden = forbidden | {position.tag_column}
    carried_metadata = sorted(forbidden & row.keys())
    if carried_metadata:
        raise UsageError(
            SUBTYPE_WRITE_METADATA_FIELD,
            f"{name}: write carries framework-owned metadata field(s) "
            f"{carried_metadata} -- the tag / tagValue / _type are derived, never "
            "authored",
        )
    family = facet.family(position.root)
    if family is None:  # pragma: no cover - every accepted root has a family
        raise ValueError(f"{position.root.canonical}: the model declares no such family")
    declared = {attribute.identity.name for attribute in family.attributes}
    declared.update(value.identity.path[0] for value in family.value_objects)
    candidate_fields = declared.intersection(row)
    if not any(
        candidate_fields <= _entity_view(facet, concrete).member_selection.shape.by_name.keys()
        for concrete in position.concrete_subtypes
    ):
        effective = tuple(concrete.name for concrete in position.concrete_subtypes)
        raise UsageError(
            SUBTYPE_WRITE_SIBLING_ATTRIBUTE,
            f"{name}: no single concrete subtype in the effective set {sorted(effective)} "
            f"accepts every field {sorted(candidate_fields)} -- the accepted fields are exactly "
            "the target's own ancestry chain",
        )
    if not isinstance(entity.inheritance, ConcreteSubtype):
        raise UsageError(
            ABSTRACT_WRITE_TARGET,
            f"{name}: a create/update/delete/terminate handle MUST name a concrete "
            f"subtype, not the abstract {_ABSTRACT_ROLES[type(entity.inheritance)]}",
        )


# The role spellings an abstract position reports. The variant is the role, so
# the algebra carries no role field of its own; a concrete position never
# reaches this table.
_ABSTRACT_ROLES: Mapping[type, str] = {
    AbstractRoot: "root",
    AbstractSubtype: "abstract-subtype",
}


def _entity_view(facet: InheritanceFacet, identity: EntityIdentity) -> InheritanceEntityView:
    """``identity``'s family-effective view; the facet covers every accepted Entity."""
    position = facet.entity(identity)
    if position is None:  # pragma: no cover - the facet covers every accepted Entity
        raise ValueError(f"{identity.canonical}: the model declares no such entity")
    return position


def reject_predicate_write(entity: CompiledEntity) -> None:
    """Reject a predicate-selected (set-based) write on ANY inheritance-family
    ``entity`` — root, abstract-subtype, or concrete-subtype alike — with the
    SAME ``subtype-write-set-based-unsupported`` classification
    :func:`validate_subtype_write`'s keyless-row branch raises (`m-inheritance`
    "Per-object writes are keyed; set-based inheritance writes are out of
    scope").

    A deliberate, TARGET-ENTITY-ONLY call shape:
    a predicate-selected write is set-based BY CONSTRUCTION (there is no row at
    all, keyed or otherwise), so this needs no row inspection and never
    synthesizes a fake keyless row just to trigger
    :func:`validate_subtype_write`'s own branch. Its caller is the one
    predicate-write preparation every ingress reaches,
    :func:`~parallax.core._execution._unit_work.preparation.prepare_predicate_write`, so no
    ingress can classify an inheritance-family predicate write differently and
    no prepared product names one. A
    no-op for a non-participant ``entity`` (every entity outside an
    inheritance family accepts a predicate-selected write, subject to every
    OTHER m-predicate-write / m-concurrency rule).
    """
    if entity.inheritance is None:
        return
    name = entity.identity.name
    raise UnsupportedError(
        SUBTYPE_WRITE_SET_BASED_UNSUPPORTED,
        f"{name}: a predicate-selected (set-based) write on an inheritance-family "
        "entity is unsupported (subtype-write-set-based-unsupported) — per-object writes "
        "are keyed (m-inheritance 'Per-object writes are keyed; set-based inheritance "
        "writes are out of scope')",
    )


def secondary_unique_keys(
    model: AcceptedMetamodel, entity: EntityIdentity
) -> tuple[IndexMetadata, ...]:
    """Every unique Index ``entity`` or one of its ancestors declares other
    than its primary key, with its authored components alone: storage adds a
    temporal Table's As-Of Axis ends to each, and they belong to no declared
    key."""
    position = inheritance_facet_of(model).entity(entity)
    if position is None:  # pragma: no cover - the facet covers every accepted Entity
        raise ValueError(f"{entity.canonical}: the model declares no such entity")
    keys: list[IndexMetadata] = []
    for identity in position.ancestry:
        declared = model.entity(identity)
        assert declared is not None  # an ancestry names accepted Entities
        keys.extend(index for index in declared.authored_indices if index.unique)
    return tuple(keys)
