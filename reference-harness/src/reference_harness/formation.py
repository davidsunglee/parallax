"""The same formation rules govern corpus models and inline negative inputs."""

from __future__ import annotations

from typing import Any

from .case_assertions import CaseFailure
from .formation_issues import FormationIssue, reject_issues
from .inheritance import validate_family_defs
from .metamodel import validate_foundations
from .pk_gen import validate_shared_allocators
from .relationship import validate_relationship_declarations, validate_relationship_types
from .storage_layout import validate_storage_layout
from .value_object_resolve import RejectionError


def validate_formation(entity_defs: list[dict[str, Any]]) -> None:
    validate_foundations(entity_defs)
    issues: list[FormationIssue] = []
    try:
        validate_shared_allocators(entity_defs, issues)
        validate_family_defs(entity_defs, issues)
        validate_storage_layout(entity_defs)
        validate_relationship_types(entity_defs)
        validate_relationship_declarations(entity_defs, issues)
    except RejectionError as exc:
        if issues:
            raise CaseFailure(
                f"formation found {issues!r} and an additional unlocated refusal: {exc}"
            ) from exc
        raise
    reject_issues(issues)
