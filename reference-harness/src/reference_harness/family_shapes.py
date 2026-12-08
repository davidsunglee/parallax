"""The family shapes the schema also refuses (m-case-format): which schema-invalid
inline ``when.model`` a rejected case may pin, with which rules, and the model
whose formation shows the answer is that shape's one issue."""

from __future__ import annotations

import copy
from collections.abc import Mapping
from dataclasses import dataclass
from itertools import count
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

__all__ = ["FamilyShape", "family_shape"]

_SCHEMAS, _REGISTRY = registry_for(Path(__file__))
_METAMODEL: Final = validator_for(_SCHEMAS["metamodel.schema.json"], _REGISTRY)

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


@dataclass(frozen=True)
class FamilyShape:
    """An inline model's one admitted family-shape violation.

    ``rules`` may answer it. ``repaired`` is the model with the violating fact
    undone: once the model as written passes the formation stages ahead of family
    formation, ``repaired`` passes the stages from family formation on exactly
    when formation's answer to the model is one issue at the violating Entity.
    Its invented or removed table renames table-derived facts, so it is never
    graded by the earlier stages or by binding resolution.
    """

    rules: frozenset[str]
    repaired: dict[str, Any]


def family_shape(case_name: str, model: Mapping[str, Any]) -> FamilyShape | None:
    """``None`` for a schema-valid model, else its one admitted family shape.

    Raises :class:`CaseFailure` when the schema's refusal stands: several
    violations, a violation no family shape produces, or an Entity that also
    states an ``inheritance`` key its role never takes.
    """
    violations = {
        (tuple(error.absolute_path), str(error.validator))
        for error in _METAMODEL.iter_errors(model)
    }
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
    repaired = copy.deepcopy(dict(model))
    entity: Any = repaired
    for segment in path[: 2 if path[0] == "entities" else 1]:
        entity = entity[segment]
    block = entity.get("inheritance")
    role = str(block.get("role")) if isinstance(block, dict) else ""
    if rules is None or any(key in block for key in _FOREIGN_INHERITANCE_KEYS.get(role, ())):
        raise refused
    if keyword == "required":
        entity["table"] = _unused_table(repaired, str(entity["name"]).lower())
        return FamilyShape(rules, repaired)
    holder, fact = (
        (block, "tag" if role == "root" else "strategy") if inheritance else (entity, "table")
    )
    if holder.pop(fact, None) is None:
        raise refused
    return FamilyShape(rules, repaired)


def _unused_table(model: Mapping[str, Any], base: str) -> str:
    entities = model.get("entities", [model.get("entity")])
    taken = {entity.get("table") for entity in entities if isinstance(entity, dict)}
    return next(name for i in count() if (name := f"{base}{i or ''}") not in taken)
