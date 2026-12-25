"""Resolve Object Query positions and classify invalid query clauses before SQL."""

from __future__ import annotations

from collections.abc import Iterator, Sequence
from dataclasses import replace
from typing import Any

from .case import Entity
from .inheritance import (
    Family,
    reference_entity,
    resolve_clamped_narrow,
    resolve_query_result,
    resolve_root_source_set,
)
from .predicate_paths import (
    EntityScope,
    RelationshipTerminal,
    ValueObjectTerminal,
    related_scope,
    resolve_member,
)
from .predicate_validate import validate_predicate
from .value_object_resolve import (
    DEEP_FETCH_VALUE_OBJECT_SEGMENT,
    FIND_ROOT_VALUE_OBJECT,
    PATH_TARGET_KIND_MISMATCH,
    PATH_UNKNOWN_MEMBER,
    SCALAR_COLLECTION_UNQUANTIFIED,
    SORT_KEY_DUPLICATE_ATTRIBUTE,
    RejectionError,
    find_top_value_object,
)


def validate_query_positions(family: Family, query: dict[str, Any]) -> tuple[str, ...]:
    """The concretes *query*'s result holds, once each clause is checked where it applies,
    before a predicate can narrow its own scope."""
    target = query["target"]
    key = reference_entity(family, target, target)
    result = resolve_query_result(family, query)
    scope = EntityScope(key, tuple(result), bound=False)
    for sort in query.get("orderBy", []):
        resolve_member(family, scope, sort["attr"])
    for path in query.get("includes", []):
        for _hop in include_hops(family, key, result, path):
            pass
    validate_predicate(family, scope, query.get("predicate"))
    return scope.position


def include_hops(
    family: Family, key: str, result: list[str], path: dict[str, Any]
) -> Iterator[tuple[RelationshipTerminal, Sequence[str]]]:
    """The relationship each segment of an Include *path* follows and the concretes it
    leaves, from the *result* of a query of *key*, or the rule the path violates."""
    source = resolve_root_source_set(family, result, path) or ()
    scope = EntityScope(key, source, bound=False)
    for segment in path["segments"]:
        terminal = resolve_member(family, scope, segment["rel"])
        if not isinstance(terminal, RelationshipTerminal):
            raise RejectionError(
                DEEP_FETCH_VALUE_OBJECT_SEGMENT
                if isinstance(terminal, ValueObjectTerminal)
                else PATH_TARGET_KIND_MISMATCH,
                f"include segment {segment['rel']!r} names {terminal.kind}, not a relationship",
            )
        if family.defs.canonical_key(segment["rel"].rpartition(".")[0]) != terminal.declaring:
            raise RejectionError(
                PATH_UNKNOWN_MEMBER,
                f"include segment {segment['rel']!r} names an inherited relationship, which "
                "is spelled by the Entity that declares it",
            )
        scope = replace(related_scope(family, terminal), bound=False)
        if "narrowTo" in segment:
            narrowed = resolve_clamped_narrow(
                family, list(scope.position), segment["narrowTo"], scope.outside_rule
            )
            scope = replace(scope, position=tuple(narrowed))
        yield terminal, scope.position


def validate_object_query(entity_defs: list[dict[str, Any]], entity: Entity, query: Any) -> None:
    """Reject *query*'s non-predicate clauses pre-SQL if they misuse a value
    object; else return. Used ONLY for ``rejected`` cases, so it rejects the
    specific negative inputs the corpus pins rather than validating every query.
    """
    if not isinstance(query, dict):
        return
    _check_source_guard(entity, query.get("narrowTo"))
    family = Family(entity_defs)
    ordered: set[str] = set()
    for key in query.get("orderBy", []) or []:
        if isinstance(key, dict):
            _check_find_root(entity, key.get("attr"))
            _check_order_key_scalar(entity, key.get("attr"))
            _check_order_key_once(family, key.get("attr"), ordered)
    _check_includes(entity, query.get("includes", []) or [])


def _check_order_key_once(family: Family, subject: Any, ordered: set[str]) -> None:
    """One attribute occurs once in ``orderBy``, identified by the Entity that
    declares it, so any spelling of its owner or a descendant reads as one."""
    if not isinstance(subject, str):
        return
    cls, _, member = subject.rpartition(".")
    declaring = next(
        (
            name
            for name in family.ancestry(cls)
            if any(
                isinstance(attribute, dict) and attribute.get("name") == member
                for attribute in family.defs[name].get("attributes", []) or []
            )
        ),
        cls,
    )
    resolved = f"{declaring}.{member}"
    if resolved in ordered:
        raise RejectionError(
            SORT_KEY_DUPLICATE_ATTRIBUTE,
            f"{subject!r} repeats an attribute an earlier Sort Key already orders by",
        )
    ordered.add(resolved)


def _check_single_scalar(attribute: dict[str, Any], subject: str) -> None:
    """Refuse a scalar collection where one scalar value is required: nothing
    reaches its elements implicitly (m-predicate)."""
    if attribute.get("multiplicity", "one") == "many":
        raise RejectionError(
            SCALAR_COLLECTION_UNQUANTIFIED,
            f"{subject!r} names a scalar collection, which is not one scalar value",
        )


def _check_order_key_scalar(entity: Entity, subject: Any) -> None:
    """A Sort Key orders by one scalar value, which a scalar collection is not."""
    if not isinstance(subject, str):
        return
    try:
        attribute = entity.attribute_by_name(subject.rpartition(".")[2])
    except KeyError:
        return
    _check_single_scalar(attribute, subject)


def _check_includes(entity: Entity, paths: Any) -> None:
    for path in paths:
        if not isinstance(path, dict):
            continue
        _check_source_guard(entity, path.get("appliesTo"))
        for segment in path.get("segments", []):
            # An Include Segment is a closed object ``{rel, narrowTo?}``; the
            # value-object misuse rule is about the traversed relationship ref.
            rel = segment["rel"] if isinstance(segment, dict) else segment
            cls, _, member = rel.rpartition(".")
            if _names(entity, cls) and find_top_value_object(entity, member) is not None:
                raise RejectionError(
                    DEEP_FETCH_VALUE_OBJECT_SEGMENT,
                    f"include segment {rel!r} names value object {member!r} — "
                    f"a value-object segment is invalid in an Include Path",
                )


def _check_source_guard(entity: Entity, selection: Any) -> None:
    """Reject value objects in result or guard selections. Inheritance checks scope."""
    if not isinstance(selection, list):
        return
    for name in selection:
        if isinstance(name, str) and find_top_value_object(entity, name) is not None:
            raise RejectionError(
                FIND_ROOT_VALUE_OBJECT,
                f"Subtype Selection names value object {name!r} on "
                f"{entity.name} — a value object is not a queryable root position and "
                f"has no concrete subtypes to select",
            )


def _names(entity: Entity, spelling: str) -> bool:
    """Whether ``spelling`` — bare or canonical — names ``entity`` itself."""
    return spelling in (entity.name, entity.canonical_name)


def _check_find_root(entity: Entity, attr: Any) -> None:
    # An `attr` is `<Entity>.<member>`, so its root is everything before the LAST
    # dot: a value-object occurrence name reaching the root position (`address.city`)
    # lands there whole, and a canonical Entity spelling does too.
    if not isinstance(attr, str):
        return
    cls = attr.rpartition(".")[0]
    if find_top_value_object(entity, cls) is not None:
        raise RejectionError(
            FIND_ROOT_VALUE_OBJECT,
            f"attribute reference {attr!r} roots the query at value object {cls!r} — "
            f"a value object is not a queryable root entity; query it through its owner",
        )
