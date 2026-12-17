"""Independent Value Object formation oracle (m-value-object).

A descriptor declares each occurrence's shape inline, so its occurrences form a
tree and no descriptor can close a containment cycle. The one rule left to judge
is the nesting limit.
"""

from __future__ import annotations

from collections.abc import Iterator, Mapping, Sequence
from typing import Any, Final

from .formation_issues import FormationIssues
from .references import entity_identity

VALUE_OBJECT_NESTING_TOO_DEEP = "value-object-nesting-too-deep"
MODEL_REJECTED_RULES: frozenset[str] = frozenset({VALUE_OBJECT_NESTING_TOO_DEEP})

MAX_DEPTH: Final = 32
"""The deepest level an occurrence may sit at; a top-level occurrence is level 1."""


def _too_deep(path: str, occurrence: Mapping[str, Any], level: int) -> Iterator[str]:
    """The path of the first occurrence past the limit on each path below ``occurrence``."""
    if level > MAX_DEPTH:
        yield path
        return
    for nested in occurrence.get("valueObjects") or []:
        yield from _too_deep(f"{path}.{nested['name']}", nested, level + 1)


def validate_value_object_nesting(
    entity_defs: Sequence[Mapping[str, Any]], issues: FormationIssues
) -> None:
    for definition in entity_defs:
        owner = entity_identity(definition)
        for occurrence in definition.get("valueObjects") or []:
            for path in _too_deep(f"{owner}.{occurrence['name']}", occurrence, 1):
                issues.refuse(
                    VALUE_OBJECT_NESTING_TOO_DEEP,
                    f"{path} is nested {MAX_DEPTH + 1} levels deep, and a value object "
                    f"nests at most {MAX_DEPTH}",
                )
