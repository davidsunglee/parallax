"""The family shapes the schema also refuses (m-case-format): which schema-invalid
inline ``when.model`` a rejected case may pin, and with which rules."""

from __future__ import annotations

from collections.abc import Mapping
from pathlib import Path
from typing import Any, Final

from .case_assertions import CaseFailure
from .inheritance import (
    INHERITANCE_STRATEGY_REDECLARED,
    INHERITANCE_TAG_ON_CONCRETE_SUBTYPE_STRATEGY,
    INHERITANCE_TPCS_ABSTRACT_TABLE_FORBIDDEN,
    INHERITANCE_TPH_DESCENDANT_TABLE_FORBIDDEN,
    INHERITANCE_TPH_ROOT_TABLE_REQUIRED,
)
from .schemas import registry_for, validator_for

__all__ = ["admitted_rules", "is_schema_valid"]

_SCHEMAS, _REGISTRY = registry_for(Path(__file__))
_METAMODEL: Final = validator_for(
    {"$ref": f"{_SCHEMAS['metamodel.schema.json']['$id']}#"}, _REGISTRY
)

# Keyed by whether the violation is at the Entity's `inheritance`, and its keyword.
_ADMITTED: Final[dict[tuple[bool, str], frozenset[str]]] = {
    (False, "required"): frozenset({INHERITANCE_TPH_ROOT_TABLE_REQUIRED}),
    (False, "not"): frozenset(
        {INHERITANCE_TPH_DESCENDANT_TABLE_FORBIDDEN, INHERITANCE_TPCS_ABSTRACT_TABLE_FORBIDDEN}
    ),
    (True, "not"): frozenset(
        {INHERITANCE_STRATEGY_REDECLARED, INHERITANCE_TAG_ON_CONCRETE_SUBTYPE_STRATEGY}
    ),
}

_FOREIGN_INHERITANCE_KEYS: Final[dict[str, frozenset[str]]] = {
    "root": frozenset({"parent", "tagValue"}),
    "abstract-subtype": frozenset({"tag", "tagValue"}),
    "concrete-subtype": frozenset({"tag"}),
}


def _violations(model: Mapping[str, Any]) -> set[tuple[tuple[Any, ...], str]]:
    """The schema's violations by ``(path, keyword)`` identity."""
    return {
        (tuple(error.absolute_path), str(error.validator))
        for error in _METAMODEL.iter_errors(model)
    }


def is_schema_valid(model: Mapping[str, Any]) -> bool:
    return not _violations(model)


def admitted_rules(case_name: str, model: Mapping[str, Any]) -> frozenset[str] | None:
    """``None`` for a schema-valid model, else the rules that may answer its one
    admitted family-shape violation.

    Raises :class:`CaseFailure` when the schema's refusal stands: several
    violations, a violation no family shape produces, or an Entity that also
    states an ``inheritance`` key its role never takes.
    """
    violations = _violations(model)
    if not violations:
        return None
    refused = CaseFailure(
        f"{case_name}: the inline model's schema violations {sorted(violations)!r} are "
        "not one admitted family shape, so the schema's refusal stands"
    )
    if len(violations) != 1:
        raise refused
    ((path, keyword),) = violations
    match path:
        case ("entity",) | ("entities", int()):
            inheritance = False
        case ("entity", "inheritance") | ("entities", int(), "inheritance"):
            inheritance = True
        case _:
            raise refused
    rules = _ADMITTED.get((inheritance, keyword))
    entity: Any = model
    for segment in path[: 2 if path[0] == "entities" else 1]:
        entity = entity[segment]
    block = entity.get("inheritance")
    foreign = (
        _FOREIGN_INHERITANCE_KEYS.get(str(block.get("role")), frozenset())
        if isinstance(block, dict)
        else frozenset()
    )
    if rules is None or any(key in block for key in foreign):
        raise refused
    return rules
