from __future__ import annotations

from collections.abc import Mapping
from typing import Final, NewType

from parallax.core._execution._unit_work.instructions import (
    KeyedWriteInstruction,
    WriteInstruction,
)
from parallax.core._execution._unit_work.preparation import (
    PreparedInstruction,
    PreparedKeyedInstruction,
)
from parallax.core.internal import inheritance
from parallax.core.internal.metamodel import (
    AttributeIdentity,
    CompiledEntity,
    Metamodel,
    entity_by_name,
)
from parallax.core.internal.planned_step.keys import ObjectKey

__all__ = [
    "FamilyKey",
    "family_key",
    "object_key",
    "resolve_object_key",
]

FamilyKey = NewType("FamilyKey", ObjectKey)
"""One object as its Inheritance Family's root names it, so two Entities of one
family sharing a key value name one object and two unrelated Entities never do."""


def object_key(
    instruction: WriteInstruction | PreparedInstruction, model: Metamodel
) -> ObjectKey | None:
    """The identity of the single object a keyed write targets, or ``None``.

    Prepared input consumes its retained target Metadata; the raw authored-input utility
    resolves an entity spelling against ``model``. ``None`` results when the instruction
    is not a single-row keyed write, that raw spelling is unresolved, or the row omits
    its primary-key attribute, as a keyless draft does before its insert allocates
    one, or states a document there, which preparation refuses.
    """
    if isinstance(instruction, PreparedKeyedInstruction):
        return resolve_object_key(instruction, inheritance.inheritance_facet_of(model))
    if not isinstance(instruction, KeyedWriteInstruction):
        return None
    entity = entity_by_name(model, instruction.entity)
    if entity is None:
        return None
    name = _key_attribute(entity, inheritance.inheritance_facet_of(model)).name
    return _identity(entity, name, instruction.row.get(name, _UNSTATED))


def resolve_object_key(
    instruction: PreparedInstruction, families: inheritance.InheritanceFacet
) -> ObjectKey | None:
    """:func:`object_key` for a caller that already holds the Inheritance Facet.

    The key is the family's: an inheritance participant's key is declared on the
    root alone (m-inheritance "Inherited members"), so the Entity's own
    declarations are wrongly empty for a concrete subtype, and the compiled view
    names the root's key Attribute at every position.
    """
    if not isinstance(instruction, PreparedKeyedInstruction) or len(instruction.rows) != 1:
        return None
    entity = instruction.target
    attribute = _key_attribute(entity, families)
    (row,) = instruction.rows
    value = row.cell(attribute)
    return _identity(entity, attribute.name, _UNSTATED if value is row.selection.absent else value)


def family_key(key: ObjectKey, families: inheritance.InheritanceFacet) -> FamilyKey:
    """The object ``key`` names, by its Inheritance Family's key, whichever
    concrete Entity of that family ``key`` names: ``key`` itself where that
    Entity is the family's root."""
    position = families.entity(key.entity)
    if position is None:  # pragma: no cover - the facet covers every accepted Entity
        raise ValueError(f"{key.entity.canonical}: the model declares no such entity")
    if position.root == key.entity:
        return FamilyKey(key)
    return FamilyKey(ObjectKey(position.root, key.primary_key))


_UNSTATED: Final = object()


def _key_attribute(
    entity: CompiledEntity, families: inheritance.InheritanceFacet
) -> AttributeIdentity:
    """``entity``'s family primary-key Attribute — the one key derivation both
    entry points share, so the family primary key stays one decision."""
    position = families.entity(entity.identity)
    if position is None:  # pragma: no cover - the facet covers every accepted Entity
        raise ValueError(f"{entity.identity.canonical}: the model declares no such entity")
    return position.primary_key.identity


def _identity(entity: CompiledEntity, name: str, value: object) -> ObjectKey | None:
    if value is _UNSTATED or isinstance(value, Mapping):
        return None
    return ObjectKey(entity.identity, ((name, value),))
