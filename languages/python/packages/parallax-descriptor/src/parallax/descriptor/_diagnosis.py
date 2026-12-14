from __future__ import annotations

from parallax.core.internal.inheritance._rules import (
    PERSISTENCE_NOT_ROOT_OWNED,
    STRATEGY_REDECLARED,
    TAG_ON_CONCRETE_SUBTYPE_STRATEGY,
    TPCS_ABSTRACT_TABLE_FORBIDDEN,
    TPH_DESCENDANT_TABLE_FORBIDDEN,
    TPH_ROOT_TABLE_REQUIRED,
)
from parallax.core.internal.metamodel import IssueCode
from parallax.descriptor._errors import DescriptorViolation

__all__ = ["admitted_family_shape"]


def admitted_family_shape(
    violation: DescriptorViolation,
) -> tuple[int, frozenset[IssueCode]] | None:
    """The Entity position and formation rules admitted for this schema violation."""
    match violation.path:
        case ("entity",):
            position, inheritance = 0, False
        case ("entities", int(position)):
            inheritance = False
        case ("entity", "inheritance"):
            position, inheritance = 0, True
        case ("entities", int(position), "inheritance"):
            inheritance = True
        case _:
            return None
    match inheritance, violation.rule:
        case False, "required":
            return position, frozenset({TPH_ROOT_TABLE_REQUIRED})
        case False, "not":
            return position, frozenset(
                {
                    TPH_DESCENDANT_TABLE_FORBIDDEN,
                    TPCS_ABSTRACT_TABLE_FORBIDDEN,
                    PERSISTENCE_NOT_ROOT_OWNED,
                }
            )
        case True, "not":
            return position, frozenset({STRATEGY_REDECLARED, TAG_ON_CONCRETE_SUBTYPE_STRATEGY})
        case _:
            return None
