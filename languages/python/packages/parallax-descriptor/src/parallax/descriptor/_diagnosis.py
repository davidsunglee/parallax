from __future__ import annotations

from parallax.core.internal.inheritance._rules import (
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
    """The document position of the Entity ``violation`` is about, and the rules
    that may answer it, when it is a family shape the schema refuses for one
    Entity.

    Core's case format admits exactly these: a table-per-hierarchy root without
    a table, an abstract subtype or table-per-concrete-subtype root with one, a
    subtype that declares the strategy, and a table-per-concrete-subtype root
    that declares a tag.
    """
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
                {TPH_DESCENDANT_TABLE_FORBIDDEN, TPCS_ABSTRACT_TABLE_FORBIDDEN}
            )
        case True, "not":
            return position, frozenset({STRATEGY_REDECLARED, TAG_ON_CONCRETE_SUBTYPE_STRATEGY})
        case _:
            return None
