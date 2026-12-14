"""The family shapes the schema also refuses (m-case-format): which schema-invalid
inline ``when.model`` a rejected case may pin, and with which rules.
"""

from __future__ import annotations

from collections.abc import Mapping
from dataclasses import dataclass
from pathlib import Path
from typing import Any, Final

from .case_assertions import CaseFailure
from .inheritance import (
    INHERITANCE_PERSISTENCE_NOT_ROOT_OWNED,
    INHERITANCE_STRATEGY_REDECLARED,
    INHERITANCE_TAG_ON_CONCRETE_SUBTYPE_STRATEGY,
    INHERITANCE_TPCS_ABSTRACT_TABLE_FORBIDDEN,
    INHERITANCE_TPH_DESCENDANT_TABLE_FORBIDDEN,
    INHERITANCE_TPH_ROOT_TABLE_REQUIRED,
)
from .schemas import registry_for, validator_for

__all__ = ["FamilyShape", "family_shape"]

_SCHEMAS, _REGISTRY = registry_for(Path(__file__))
_METAMODEL: Final = validator_for(_SCHEMAS["metamodel.schema.json"], _REGISTRY)

# Entity-level "not" can forbid different members at the very same path.
_ADMITTED: Final[dict[tuple[bool, str, str | None], frozenset[str]]] = {
    (False, "required", None): frozenset({INHERITANCE_TPH_ROOT_TABLE_REQUIRED}),
    (False, "not", "persistence"): frozenset({INHERITANCE_PERSISTENCE_NOT_ROOT_OWNED}),
    (False, "not", "table"): frozenset(
        {INHERITANCE_TPH_DESCENDANT_TABLE_FORBIDDEN, INHERITANCE_TPCS_ABSTRACT_TABLE_FORBIDDEN}
    ),
    (True, "not", None): frozenset(
        {INHERITANCE_STRATEGY_REDECLARED, INHERITANCE_TAG_ON_CONCRETE_SUBTYPE_STRATEGY}
    ),
}

_FOREIGN_INHERITANCE_KEYS: Final[dict[str, frozenset[str]]] = {
    "root": frozenset({"parent", "tagValue"}),
    "abstract-subtype": frozenset({"tag", "tagValue"}),
    "concrete-subtype": frozenset({"tag"}),
}


@dataclass(frozen=True)
class FamilyShape:
    """An inline model's one admitted family-shape violation, which ``rules``
    may answer."""

    rules: frozenset[str]


def family_shape(case_name: str, model: Mapping[str, Any]) -> FamilyShape | None:
    """``None`` for a schema-valid model, else its one admitted family shape.

    Raises :class:`CaseFailure` when the schema's refusal stands: several
    violations, a violation no family shape produces, or an Entity that also
    states an ``inheritance`` key its role never takes.
    """
    violations = list(_METAMODEL.iter_errors(model))
    if not violations:
        return None
    sites = [(tuple(error.absolute_path), str(error.validator)) for error in violations]
    refused = CaseFailure(
        f"{case_name}: the inline model's schema violations {sites!r} are "
        "not one admitted family shape, so the schema's refusal stands"
    )
    if len(violations) != 1:
        raise refused
    ((path, keyword),) = sites
    match path:
        case ("entity",) | ("entities", int()):
            inheritance = False
        case ("entity", "inheritance") | ("entities", int(), "inheritance"):
            inheritance = True
        case _:
            raise refused
    forbidden = None
    if not inheritance and keyword == "not":
        required = violations[0].validator_value.get("required", [])
        if len(required) != 1:
            raise refused
        forbidden = required[0]
    rules = _ADMITTED.get((inheritance, keyword, forbidden))
    entity: Any = model
    for segment in path[: 2 if path[0] == "entities" else 1]:
        entity = entity[segment]
    block = entity.get("inheritance")
    role = str(block.get("role")) if isinstance(block, dict) else ""
    if rules is None or any(key in block for key in _FOREIGN_INHERITANCE_KEYS.get(role, ())):
        raise refused
    return FamilyShape(rules)
