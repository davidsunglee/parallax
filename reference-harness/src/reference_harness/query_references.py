"""Predicate path tags and the queried Entity references of a predicate write."""

from __future__ import annotations

from typing import Any

from .references import entity_spelling

SCALAR_OPERATION_TAGS = frozenset(
    {
        "eq",
        "notEq",
        "greaterThan",
        "greaterThanEquals",
        "lessThan",
        "lessThanEquals",
        "between",
        "isNull",
        "isNotNull",
        "like",
        "notLike",
        "startsWith",
        "endsWith",
        "contains",
        "in",
        "notIn",
    }
)

# Every tag whose body may carry a predicate `path`: the scalar operations, the
# quantifiers, the presence tests, and a path-targeted narrowing. An
# Entity-qualified path names the queried class as its entity spelling; a
# relative path, read from a bound object, names none.
PATH_TAGS = SCALAR_OPERATION_TAGS | frozenset(
    {"any", "all", "none", "exists", "notExists", "narrow"}
)


def _add_path_reference_class(reference: Any, classes: set[str]) -> None:
    """Add the class an Entity-qualified ``path`` names (everything up to its
    LAST capitalized segment, :func:`~reference_harness.references.split_reference`);
    a relative path names no class and contributes nothing."""
    named = entity_spelling(reference)
    if named is not None:
        classes.add(named)


def collect_reference_classes(node: Any, classes: set[str]) -> None:
    """Collect the class every queried-position path in *node* names.

    Descends the boolean combinators and a narrowing of the current position. A
    quantifier's ``where`` and a path-targeted narrowing's operand are read from
    a bound object, whose relative paths name no queried class, so they are not
    descended: the path a quantifier or narrowing itself carries is the evidence.
    """
    if not isinstance(node, dict) or len(node) != 1:
        return
    tag, body = next(iter(node.items()))
    if not isinstance(body, dict):
        return
    if tag in PATH_TAGS:
        _add_path_reference_class(body.get("path"), classes)
    if tag in ("and", "or"):
        for operand in body.get("operands", []) or []:
            collect_reference_classes(operand, classes)
    elif tag in ("not", "group") or (tag == "narrow" and "path" not in body):
        # A narrowing of the current position evaluates its operand there, so
        # the operand's paths are still cross-checked against the target; the
        # narrowing's own subset validity is asserted separately (m-inheritance).
        collect_reference_classes(body.get("operand"), classes)
    # the constants name no class.
