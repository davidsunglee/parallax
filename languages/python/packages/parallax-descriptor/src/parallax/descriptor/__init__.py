"""Build Domain Models from JSON or YAML descriptors, and export them."""

from __future__ import annotations

from parallax.descriptor._errors import (
    DescriptorError,
    DescriptorViolation,
)
from parallax.descriptor._hub import (
    diagnose_document,
    domain_model_from_document,
    domain_model_from_json,
    domain_model_from_yaml,
    export_document,
    export_json,
    export_yaml,
)

__all__ = [
    "DescriptorError",
    "DescriptorViolation",
    "diagnose_document",
    "domain_model_from_document",
    "domain_model_from_json",
    "domain_model_from_yaml",
    "export_document",
    "export_json",
    "export_yaml",
]
