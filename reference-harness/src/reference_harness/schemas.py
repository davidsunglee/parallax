"""Shared core-schema loading and the cross-file ``$ref`` registry.

``compatibility-case.schema.json`` references the canonical write-instruction
``$defs`` (``write-instruction.schema.json``) across files rather than redefining
them (m-unit-work / m-case-format), reaches every read site's Object Query
through one ``object-query.schema.json`` reference, and that query in turn
references the Predicate and Subtype Selection grammars; all of them reference
the Entity-identity grammars (``identity.schema.json``) rather than each keeping
a literal copy. ``conformance-adapter.schema.json`` references the
definitions it shares with the case oracle in the case schema. Every validator built from a
schema that carries such a cross-file ``$ref`` MUST resolve it through a
:class:`referencing.Registry` keyed by each schema's ``$id`` — a bare
``Draft202012Validator(schema)`` cannot reach another file. This module is the one
place that loads the core schemas and wires that registry, so the main
``schema_validate`` entrypoint and the DB-free schema fidelity tests resolve
cross-file references identically. Every harness validator is a
:data:`CoreSchemaValidator`, which judges ``pattern`` with ECMA-262 semantics
within the schema it was built for. A ``$ref`` to a whole schema that declares
its own ``$schema`` is judged by jsonschema's stock validator for that dialect,
so a pattern reached that way keeps Python's ``$``; validating such a schema
directly applies the ECMA-262 rule.
"""

from __future__ import annotations

import json
import re
from collections.abc import Iterator
from functools import cache
from pathlib import Path
from typing import Any

from jsonschema import Draft202012Validator, ValidationError, validators
from referencing import Registry, Resource

from .paths import schemas_dir

SCHEMA_FILES = (
    "identity.schema.json",
    "subtype-selection.schema.json",
    "metamodel.schema.json",
    "predicate.schema.json",
    "object-query.schema.json",
    "compatibility-case.schema.json",
    "conformance-adapter.schema.json",
    "write-instruction.schema.json",
    "database-binding.schema.json",
    "api-conformance-partition.schema.json",
)


@cache
def _ecma_regex(pattern: str) -> re.Pattern[str]:
    """*pattern* with ECMA-262's ``$``, which asserts the end of input.

    Python's ``$`` also matches before a final newline, so ``^[a-z]+$`` would
    accept ``"name\\n"``.
    """
    translated: list[str] = []
    escaped = in_class = False
    for char in pattern:
        if escaped:
            escaped = False
        elif char == "\\":
            escaped = True
        elif in_class:
            in_class = char != "]"
        elif char == "[":
            in_class = True
        elif char == "$":
            char = r"\Z"
        translated.append(char)
    return re.compile("".join(translated))


def _ecma_pattern(
    validator: Any, pattern: str, instance: Any, schema: Any
) -> Iterator[ValidationError]:
    if isinstance(instance, str) and not _ecma_regex(pattern).search(instance):
        yield ValidationError(f"{instance!r} does not match {pattern!r}")


CoreSchemaValidator = validators.extend(Draft202012Validator, {"pattern": _ecma_pattern})


def load_json(path: Path) -> Any:
    with path.open("r", encoding="utf-8") as handle:
        return json.load(handle)


def load_schemas(start: Path) -> dict[str, dict[str, Any]]:
    """Load every core schema, keyed by filename, from the ``core/schemas`` dir.

    *start* is any path under ``core/`` (e.g. ``core/compatibility``); the schemas
    directory is resolved relative to it, exactly as the command-line entrypoints
    already locate it.
    """
    schemas = schemas_dir(start)
    return {name: load_json(schemas / name) for name in SCHEMA_FILES}


def build_registry(schemas_by_name: dict[str, dict[str, Any]]) -> Registry:
    """Build a ``$id``-keyed registry so cross-file ``$ref``s resolve.

    A relative ``$ref`` (e.g. ``write-instruction.schema.json#/$defs/writeTarget``)
    resolves against the referring schema's ``$id`` base URI, so every schema is
    registered under its own ``$id``.
    """
    resources = [
        (schema["$id"], Resource.from_contents(schema))
        for schema in schemas_by_name.values()
        if isinstance(schema, dict) and "$id" in schema
    ]
    return Registry().with_resources(resources)


def registry_for(start: Path) -> tuple[dict[str, dict[str, Any]], Registry]:
    """Return ``(schemas_by_name, registry)`` for the core schemas under *start*."""
    schemas = load_schemas(start)
    return schemas, build_registry(schemas)


def retrieving_registry(directory: Path) -> Registry:
    """A registry that loads a cross-file ``$ref`` target from *directory* only
    when validation first reaches it, so validating against one schema requires
    no file its validated instance never refers to."""

    def retrieve(uri: str) -> Resource:
        return Resource.from_contents(load_json(directory / uri.rsplit("/", 1)[-1]))

    return Registry(retrieve=retrieve)


def validator_for(schema: dict[str, Any], registry: Registry) -> Draft202012Validator:
    """A core-schema validator whose cross-file ``$ref``s resolve via *registry*."""
    return CoreSchemaValidator(schema, registry=registry)
