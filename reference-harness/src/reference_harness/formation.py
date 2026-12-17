"""The same formation rules govern corpus models and inline negative inputs."""

from __future__ import annotations

from typing import Any

from .formation_issues import FormationIssues
from .inheritance import validate_family_defs
from .metamodel import validate_foundations
from .pk_gen import validate_shared_allocators
from .relationship import validate_relationship_declarations, validate_relationship_types
from .storage_layout import validate_storage_layout
from .value_object_formation import validate_value_object_nesting


def validate_formation(entity_defs: list[dict[str, Any]]) -> None:
    validate_foundations(entity_defs)
    issues = FormationIssues()
    validate_shared_allocators(entity_defs, issues)
    validate_family_defs(entity_defs, issues)
    issues.check(validate_storage_layout, entity_defs)
    validate_value_object_nesting(entity_defs, issues)
    issues.check(validate_relationship_types, entity_defs)
    validate_relationship_declarations(entity_defs, issues)
    issues.reject()
