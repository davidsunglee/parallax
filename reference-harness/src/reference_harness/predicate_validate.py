"""Validate predicates in their active scope before SQL execution."""

from __future__ import annotations

from dataclasses import replace
from typing import Any

from .inheritance import (
    Family,
    resolve_clamped_narrow,
)
from .predicate_paths import (
    EntityScope,
    FieldTerminal,
    RelationshipTerminal,
    ScalarScope,
    Scope,
    Terminal,
    ValueObjectTerminal,
    bound_scope,
    related_scope,
    resolve_path,
)
from .value_object_resolve import (
    BETWEEN_BOUNDS_INVERTED,
    NULL_CHECK_NON_NULLABLE_MEMBER,
    PATH_TARGET_KIND_MISMATCH,
    PREDICATE_SUBJECT_OUTSIDE_SCOPE,
    SCALAR_COLLECTION_UNQUANTIFIED,
    STRING_PREDICATE_NON_STRING_MEMBER,
    RejectionError,
    bounds_inverted,
    decode_typed_literal,
    is_string_member,
)

__all__ = ["SCALAR_OPERATION_TAGS", "narrowed_scope", "narrowed_target", "validate_predicate"]

_COMPARISON_TAGS = frozenset(
    {"eq", "notEq", "greaterThan", "greaterThanEquals", "lessThan", "lessThanEquals"}
)
_STRING_TAGS = frozenset({"like", "notLike", "startsWith", "endsWith", "contains"})
_NULL_TAGS = frozenset({"isNull", "isNotNull"})
SCALAR_OPERATION_TAGS = (
    _COMPARISON_TAGS | _STRING_TAGS | _NULL_TAGS | frozenset({"between", "in", "notIn"})
)


def validate_predicate(family: Family, scope: Scope, node: Any) -> None:
    """Reject ``node`` pre-SQL at ``scope`` if it violates a predicate rule."""
    if not isinstance(node, dict) or len(node) != 1:
        return
    tag, body = next(iter(node.items()))
    if not isinstance(body, dict):
        return
    if tag in SCALAR_OPERATION_TAGS:
        _operation(family, scope, tag, body)
    elif tag in ("and", "or"):
        for operand in body.get("operands", []) or []:
            validate_predicate(family, scope, operand)
    elif tag in ("not", "group"):
        validate_predicate(family, scope, body.get("operand"))
    elif tag in ("any", "all", "none"):
        _quantifier(family, scope, body)
    elif tag in ("exists", "notExists"):
        _presence(family, scope, body)
    elif tag == "narrow":
        _narrow(family, scope, body)


def _presence(family: Family, scope: Scope, body: dict[str, Any]) -> None:
    path = body["path"]
    terminal = resolve_path(family, scope, path)
    if isinstance(terminal, RelationshipTerminal) and not terminal.many:
        if "where" in body:
            validate_predicate(family, related_scope(family, terminal), body["where"])
        return
    if not isinstance(terminal, ValueObjectTerminal) or terminal.many:
        raise RejectionError(
            PATH_TARGET_KIND_MISMATCH,
            f"{path!r} names {terminal.kind}, which has no presence of its own",
        )
    if "where" in body:
        raise RejectionError(
            PATH_TARGET_KIND_MISMATCH,
            f"{path!r} names {terminal.kind}; only a to-one relationship's target is matched "
            "against a predicate",
        )


def _subject(
    family: Family, scope: Scope, tag: str, path: str | None
) -> tuple[dict[str, Any], str]:
    """The declared member an operation reads and how a diagnostic names it."""
    if path is None:
        if not isinstance(scope, ScalarScope):
            raise RejectionError(
                PREDICATE_SUBJECT_OUTSIDE_SCOPE,
                f"{tag} reads the element a scalar-collection quantifier binds, and none "
                "encloses it",
            )
        return scope.attribute, f"{scope.attribute.get('name')} element"
    terminal = resolve_path(family, scope, path)
    if not isinstance(terminal, FieldTerminal):
        raise RejectionError(
            PATH_TARGET_KIND_MISMATCH, f"{path!r} ends on {terminal.kind}, not a field"
        )
    return terminal.attribute, path


def _operation(family: Family, scope: Scope, tag: str, body: dict[str, Any]) -> None:
    path = body.get("path")
    attribute, subject = _subject(family, scope, tag, path)
    if path is not None:
        if tag in _NULL_TAGS:
            if not attribute.get("nullable", False):
                raise RejectionError(
                    NULL_CHECK_NON_NULLABLE_MEMBER,
                    f"{path!r}: isNull/isNotNull is invalid for a non-nullable member",
                )
            return
        if attribute.get("multiplicity", "one") == "many":
            raise RejectionError(
                SCALAR_COLLECTION_UNQUANTIFIED,
                f"{path!r} names a scalar collection, which is not one scalar value",
            )
    _literals(tag, body, attribute.get("type"), subject)


def _literals(tag: str, body: dict[str, Any], declared: Any, subject: str) -> None:
    if tag in _STRING_TAGS:
        if not is_string_member(declared):
            raise RejectionError(
                STRING_PREDICATE_NON_STRING_MEMBER,
                f"{subject!r}: a string predicate reads text, but the declared type is "
                f"{declared!r}",
            )
        decode_typed_literal(body.get("value"), declared, repr(subject))
    elif tag == "between":
        lower = decode_typed_literal(body.get("lower"), declared, f"{subject!r} lower bound")
        upper = decode_typed_literal(body.get("upper"), declared, f"{subject!r} upper bound")
        if bounds_inverted(lower, upper):
            raise RejectionError(
                BETWEEN_BOUNDS_INVERTED,
                f"{subject!r}: lower bound {lower!r} is greater than upper bound {upper!r}",
            )
    elif tag in ("in", "notIn"):
        for value in body.get("values", []) or []:
            decode_typed_literal(value, declared, repr(subject))
    else:
        decode_typed_literal(body.get("value"), declared, repr(subject))


def _quantifier(family: Family, scope: Scope, body: dict[str, Any]) -> None:
    path = body["path"]
    terminal = resolve_path(family, scope, path)
    if not terminal.many:
        raise RejectionError(
            PATH_TARGET_KIND_MISMATCH,
            f"{path!r} names {terminal.kind}, which a quantifier does not range over",
        )
    if "where" in body:
        validate_predicate(family, bound_scope(family, terminal), body["where"])


def _narrow(family: Family, scope: Scope, body: dict[str, Any]) -> None:
    validate_predicate(family, narrowed_scope(family, scope, body), body.get("operand"))


def narrowed_scope(family: Family, scope: Scope, body: dict[str, Any]) -> EntityScope:
    """The scope a ``narrow`` node's operand is read in, or the rule the node violates."""
    path = body.get("path")
    if path is not None:
        return narrowed_target(family, resolve_path(family, scope, path), body)
    if not isinstance(scope, EntityScope):
        raise RejectionError(
            PREDICATE_SUBJECT_OUTSIDE_SCOPE,
            "narrow addresses an Entity position, not a bound element",
        )
    return _narrowed(family, scope, body)


def narrowed_target(family: Family, terminal: Terminal, body: dict[str, Any]) -> EntityScope:
    """The scope a ``narrow`` of the ``terminal`` its path ends on is read in, or the
    rule the node violates."""
    if not isinstance(terminal, RelationshipTerminal) or terminal.many:
        raise RejectionError(
            PATH_TARGET_KIND_MISMATCH,
            f"{body['path']!r} names {terminal.kind}; a path-targeted narrow reaches a single "
            "related Entity",
        )
    return _narrowed(family, related_scope(family, terminal), body)


def _narrowed(family: Family, scope: EntityScope, body: dict[str, Any]) -> EntityScope:
    to = body.get("to", []) or []
    narrowed = resolve_clamped_narrow(family, list(scope.position), to, scope.outside_rule)
    return replace(scope, position=tuple(narrowed))
