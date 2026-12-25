"""Resolve Entity-qualified and relative predicate paths at their active positions."""

from __future__ import annotations

from collections.abc import Iterator
from dataclasses import dataclass
from typing import Any

from .inheritance import (
    ATTRIBUTE_OUTSIDE_ACTIVE_POSITION,
    NARROW_OUTSIDE_POSITION,
    NARROW_OUTSIDE_RELATIONSHIP_TARGET,
    SUBTYPE_ATTRIBUTE_OUTSIDE_NARROW_SCOPE,
    Family,
    reference_entity,
)
from .references import split_reference
from .value_object_resolve import (
    PATH_CROSSES_MANY,
    PATH_TARGET_KIND_MISMATCH,
    PATH_UNKNOWN_MEMBER,
    PREDICATE_SUBJECT_OUTSIDE_SCOPE,
    RejectionError,
)

__all__ = [
    "ElementScope",
    "EntityScope",
    "FieldTerminal",
    "RelationshipTerminal",
    "ScalarScope",
    "Scope",
    "Terminal",
    "ValueObjectTerminal",
    "bound_scope",
    "navigate",
    "related_scope",
    "resolve_member",
    "resolve_path",
    "walk_path",
]


@dataclass(frozen=True, slots=True)
class EntityScope:
    """An Entity position: ``key`` is the declared Entity, ``position`` its
    effective concrete set here, ``bound`` whether paths are relative, and
    ``outside_rule`` the rule a broadening narrow of this position raises."""

    key: str
    position: tuple[str, ...]
    bound: bool
    outside_rule: str = NARROW_OUTSIDE_POSITION


@dataclass(frozen=True, slots=True)
class ElementScope:
    """The element a `many` value-object quantifier binds."""

    value_object: dict[str, Any]


@dataclass(frozen=True, slots=True)
class ScalarScope:
    """The scalar a scalar-collection quantifier binds."""

    attribute: dict[str, Any]


type Scope = EntityScope | ElementScope | ScalarScope


@dataclass(frozen=True, slots=True)
class FieldTerminal:
    """A scalar field — or scalar collection — a path ends on."""

    attribute: dict[str, Any]

    @property
    def many(self) -> bool:
        return _many(self.attribute)

    @property
    def kind(self) -> str:
        return "a scalar collection" if self.many else "a scalar field"


@dataclass(frozen=True, slots=True)
class ValueObjectTerminal:
    value_object: dict[str, Any]

    @property
    def many(self) -> bool:
        return _many(self.value_object)

    @property
    def kind(self) -> str:
        return "a many value object" if self.many else "a single value object"


@dataclass(frozen=True, slots=True)
class RelationshipTerminal:
    """A relationship a path ends on: ``declaring`` is the key of the Entity that
    declares it, and ``target`` the related Entity's."""

    declaring: str
    target: str
    many: bool

    @property
    def kind(self) -> str:
        return "a to-many relationship" if self.many else "a to-one relationship"


type Terminal = FieldTerminal | ValueObjectTerminal | RelationshipTerminal


def _many(member: dict[str, Any]) -> bool:
    return member.get("multiplicity", "one") == "many"


def related_scope(family: Family, terminal: RelationshipTerminal) -> EntityScope:
    """The scope a quantifier or match over ``terminal``'s related Entity binds."""
    return EntityScope(
        terminal.target,
        tuple(family.effective_concrete_set(terminal.target)),
        bound=True,
        outside_rule=NARROW_OUTSIDE_RELATIONSHIP_TARGET,
    )


def bound_scope(family: Family, terminal: Terminal) -> Scope:
    """The scope a ``where`` over ``terminal`` is read in."""
    if isinstance(terminal, FieldTerminal):
        return ScalarScope(terminal.attribute)
    if isinstance(terminal, ValueObjectTerminal):
        return ElementScope(terminal.value_object)
    return related_scope(family, terminal)


def resolve_path(family: Family, scope: Scope, path: str) -> Terminal:
    """What ``path`` names from ``scope``, or the rule its resolution violates."""
    return walk_path(family, scope, path)[-1]


def resolve_member(family: Family, scope: Scope, reference: str) -> Terminal:
    """The one member ``reference`` names from ``scope``, continuing past none."""
    *crossed, terminal = walk_path(family, scope, reference)
    if crossed:
        raise RejectionError(
            PATH_UNKNOWN_MEMBER, f"{reference!r} names a path where one member is read"
        )
    return terminal


def navigate(
    family: Family, position: tuple[str, ...], path: str
) -> tuple[tuple[RelationshipTerminal, ...], tuple[str, ...]]:
    """Every relationship ``path`` follows from the concretes of ``position``, and
    the concretes it reaches.

    Each hop is resolved from every concrete, because a node there may be any one of
    them, and is taken at its target's whole effective set. Past a target with no
    concrete subtype, hops are resolved from the Entity it declares and reach none."""
    followed: list[RelationshipTerminal] = []
    entities = position
    for hop in path.split("."):
        targets: dict[str, bool] = {}
        for entity in entities:
            (terminal,) = _walk_entity(family, path, (hop,), entity, position, named_head=True)
            if not isinstance(terminal, RelationshipTerminal):
                raise RejectionError(
                    PATH_TARGET_KIND_MISMATCH,
                    f"{path!r}: {hop!r} names {terminal.kind}, not a relationship",
                )
            followed.append(terminal)
            targets[terminal.target] = targets.get(terminal.target, False) or entity in position
        declared: dict[str, None] = {}
        reached: dict[str, None] = {}
        for target, reachable in targets.items():
            concretes = family.effective_concrete_set(target)
            declared.update(dict.fromkeys(concretes or [target]))
            if reachable:
                reached.update(dict.fromkeys(concretes))
        entities, position = tuple(declared), tuple(reached)
    return tuple(followed), position


def walk_path(family: Family, scope: Scope, path: str) -> tuple[Terminal, ...]:
    """Each member ``path`` passes through from ``scope``, then the one it ends on,
    or the rule its resolution violates."""
    named, members = split_reference(path)
    if not members:
        raise RejectionError(PATH_UNKNOWN_MEMBER, f"{path!r} names an Entity and no member of it")
    if isinstance(scope, ScalarScope):
        raise RejectionError(
            PREDICATE_SUBJECT_OUTSIDE_SCOPE,
            f"{path!r} names a field, but a scalar-collection quantifier binds a scalar",
        )
    if isinstance(scope, ElementScope):
        if named is not None:
            raise RejectionError(
                PREDICATE_SUBJECT_OUTSIDE_SCOPE,
                f"{path!r} is Entity-qualified inside a value-object quantifier",
            )
        return tuple(_walk_value_object(path, members, scope.value_object))
    if named is None:
        if not scope.bound:
            raise RejectionError(
                PREDICATE_SUBJECT_OUTSIDE_SCOPE,
                f"{path!r} is relative at the queried position",
            )
        key = scope.key
    else:
        if scope.bound:
            raise RejectionError(
                PREDICATE_SUBJECT_OUTSIDE_SCOPE,
                f"{path!r} is Entity-qualified inside a bound scope",
            )
        key = reference_entity(family, named, path)
        _check_position(family, scope.key, scope.position, key, path)
    return tuple(
        _walk_entity(family, path, members, key, scope.position, named_head=named is not None)
    )


def _check_position(
    family: Family, source: str, position: tuple[str, ...], key: str, reference: str
) -> None:
    """Only a reference within the same family can be made applicable by narrowing."""
    possessing = set(family.effective_concrete_set(key))
    if family.root_of(source) == family.root_of(key):
        if set(position) <= possessing:
            return
        raise RejectionError(
            SUBTYPE_ATTRIBUTE_OUTSIDE_NARROW_SCOPE,
            f"{reference!r} reads {key!r}, whose concrete-subtype set is {sorted(possessing)}; "
            f"the position {sorted(position)} is not narrowed within it",
        )
    raise RejectionError(
        ATTRIBUTE_OUTSIDE_ACTIVE_POSITION,
        f"{reference!r} reads {key!r}, which shares no inheritance family with the position "
        f"{sorted(position)}",
    )


def _declared(definition: dict[str, Any], kind: str, name: str) -> dict[str, Any] | None:
    for member in definition.get(kind, []) or []:
        if isinstance(member, dict) and member.get("name") == name:
            return member
    return None


def _applicable(family: Family, key: str, name: str) -> tuple[str, str, dict[str, Any]] | None:
    """The member ``name`` that ``key`` or an ancestor declares."""
    for ancestor in reversed(family.ancestry(key)):
        definition = family.defs[ancestor]
        for kind in ("attributes", "valueObjects", "relationships"):
            member = _declared(definition, kind, name)
            if member is not None:
                return ancestor, kind, member
    return None


def _family_member(
    family: Family, key: str, position: tuple[str, ...], name: str, path: str
) -> tuple[str, str, dict[str, Any]] | None:
    """The member ``name`` declared by the Entity of ``key``'s family whose
    concrete set contains ``position``; disjoint siblings may each declare it,
    so another declaration is refused only when none is within ``position``."""
    root = family.root_of(key) or key
    refusal: RejectionError | None = None
    for candidate in family.order:
        if (family.root_of(candidate) or candidate) != root:
            continue
        definition = family.defs[candidate]
        for kind in ("attributes", "valueObjects", "relationships"):
            member = _declared(definition, kind, name)
            if member is None:
                continue
            try:
                _check_position(family, key, position, candidate, path)
            except RejectionError as outside:
                refusal = refusal or outside
                break
            return candidate, kind, member
    if refusal is not None:
        raise refusal
    return None


def _walk_entity(
    family: Family,
    path: str,
    members: tuple[str, ...],
    key: str,
    position: tuple[str, ...],
    *,
    named_head: bool,
) -> Iterator[Terminal]:
    for index, name in enumerate(members):
        last = index == len(members) - 1
        found = (
            _applicable(family, key, name)
            if named_head and index == 0
            else _family_member(family, key, position, name, path)
        )
        if found is None:
            raise RejectionError(
                PATH_UNKNOWN_MEMBER, f"{path!r}: {name!r} names no declared member of {key!r}"
            )
        declaring, kind, member = found
        if kind == "attributes":
            if not last:
                raise RejectionError(
                    PATH_UNKNOWN_MEMBER, f"{path!r}: {name!r} is a scalar but the path continues"
                )
            yield FieldTerminal(member)
            return
        if kind == "valueObjects":
            yield ValueObjectTerminal(member)
            if last:
                return
            if _many(member):
                raise _crosses(path, name)
            yield from _walk_value_object(path, members[index + 1 :], member)
            return
        target, many = _relationship(family, declaring, member)
        yield RelationshipTerminal(declaring, target, many)
        if last:
            return
        if many:
            raise _crosses(path, name)
        key = target
        position = tuple(family.effective_concrete_set(target))


def _walk_value_object(
    path: str, members: tuple[str, ...], container: dict[str, Any]
) -> Iterator[Terminal]:
    for index, name in enumerate(members):
        last = index == len(members) - 1
        attribute = _declared(container, "attributes", name)
        if attribute is not None:
            if not last:
                raise RejectionError(
                    PATH_UNKNOWN_MEMBER, f"{path!r}: {name!r} is a scalar but the path continues"
                )
            yield FieldTerminal(attribute)
            return
        nested = _declared(container, "valueObjects", name)
        if nested is None:
            raise RejectionError(
                PATH_UNKNOWN_MEMBER, f"{path!r}: {name!r} names no declared member"
            )
        yield ValueObjectTerminal(nested)
        if _many(nested) and not last:
            raise _crosses(path, name)
        container = nested


def _crosses(path: str, name: str) -> RejectionError:
    return RejectionError(
        PATH_CROSSES_MANY,
        f"{path!r}: {name!r} holds many objects, so the path cannot continue past it",
    )


_TARGET_MANY = {"one-to-many": True, "many-to-one": False, "one-to-one": False}
_REVERSE_MANY = {"one-to-many": False, "many-to-one": True, "one-to-one": False}


def _relationship(family: Family, declaring: str, member: dict[str, Any]) -> tuple[str, bool]:
    """The related Entity's key, and whether the direction reaches many of them."""
    join = member.get("join")
    if isinstance(join, dict):
        target = family.defs.canonical_key(join["target"]["entity"])
        return target, _TARGET_MANY[member["cardinality"]]
    owner, _, peer_name = str(member["reverseOf"]).rpartition(".")
    owner_key = family.defs.canonical_key(owner)
    peer = _declared(family.defs[owner_key], "relationships", peer_name) or {}
    return owner_key, _REVERSE_MANY[peer.get("cardinality", "one-to-one")]
