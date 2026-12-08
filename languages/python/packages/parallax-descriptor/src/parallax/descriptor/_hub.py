from __future__ import annotations

import json
from collections.abc import Mapping

import yaml

from parallax.core.internal.entity._model import DomainModel, model_of
from parallax.core.internal.metamodel import (
    EntityIdentity,
    EntityLocation,
    MetamodelIssue,
    UnresolvedMetamodel,
)
from parallax.core.internal.model_formation import MetamodelValidationError
from parallax.descriptor._adapter import unresolved_metamodel
from parallax.descriptor._diagnosis import admitted_family_shape
from parallax.descriptor._errors import DESCRIPTOR_SCHEMA_INVALID, DescriptorError
from parallax.descriptor._export import ExportTarget, export_defect
from parallax.descriptor._export import export_document as _document_of_model
from parallax.descriptor._ingest import ingest_document, parse_json, parse_yaml
from parallax.descriptor._parse import parse_document

__all__ = [
    "diagnose_document",
    "diagnosed_document",
    "domain_model_from_document",
    "domain_model_from_json",
    "domain_model_from_yaml",
    "export_document",
    "export_json",
    "export_yaml",
]


def domain_model_from_document(document: Mapping[str, object]) -> DomainModel:
    """Build a Domain Model from an already-parsed descriptor document.

    Schema validation is the first gate, so this door never raises
    :class:`~parallax.descriptor.DescriptorError` with
    ``descriptor-invalid-syntax``. Otherwise the phase order is the one every
    door shares: ``descriptor-schema-invalid`` for a canonical-schema
    violation, then ``descriptor-value-invalid`` for a schema-valid but
    unconstructible value — both before any hub exists — and
    finally :class:`~parallax.core.internal.model_formation.MetamodelValidationError` for
    every semantic model rule, still inside this call. The document uses the
    schema's two top-level forms: ``entity:`` for one Entity or ``entities:``
    for several.

    Ingestion converts the accepted input into immutable descriptor-owned
    records and retains no caller-owned mutable document, and the returned hub
    is sealed by construction. Repeated calls over one document yield
    structurally equal models.
    """
    return _sealed(unresolved_metamodel(ingest_document(document)))


def domain_model_from_json(text: str | bytes) -> DomainModel:
    """Build a Domain Model from JSON descriptor text.

    ``text`` is JSON source, decoded as UTF-8 when supplied as bytes. Adds phase
    1 to :func:`domain_model_from_document`'s contract: undecodable bytes or
    malformed JSON raise :class:`~parallax.descriptor.DescriptorError` with
    ``descriptor-invalid-syntax`` and ``format="json"`` before any later phase
    runs.
    """
    return _sealed(parse_json(text))


def domain_model_from_yaml(text: str | bytes) -> DomainModel:
    """Build a Domain Model from YAML descriptor text.

    Seal a YAML descriptor document into a hub — the YAML sibling of
    :func:`domain_model_from_json`, reporting ``format="yaml"``.
    """
    return _sealed(parse_yaml(text))


def diagnose_document(document: Mapping[str, object]) -> MetamodelIssue | None:
    """Diagnose the one Metamodel Issue that refuses a descriptor document.

    Returns ``None`` when ``document`` forms. A schema-valid document is ingested and formed as
    :func:`domain_model_from_document` does it. A schema-invalid one is
    diagnosed only when its single violation is a family shape the schema
    refuses for one Entity, which core's case format admits: a
    table-per-hierarchy root without a table, an abstract subtype or a
    table-per-concrete-subtype root with one, a subtype that declares the
    strategy, or a table-per-concrete-subtype root that declares a tag. Its
    declarations are formed as written, and the answer is the one issue
    formation reports at that Entity under a rule the shape admits.

    Raises :class:`~parallax.descriptor.DescriptorError` when an ingestion phase
    refuses the document, including every schema refusal the family shapes do
    not answer, and
    :class:`~parallax.core.internal.model_formation.MetamodelValidationError`
    when formation reports more than one issue. No model is returned.
    """
    diagnosis = diagnosed_document(document)
    return None if isinstance(diagnosis, DomainModel) else diagnosis


def diagnosed_document(document: Mapping[str, object]) -> DomainModel | MetamodelIssue:
    """:func:`diagnose_document`'s answer, with the model formed in place of ``None``.

    For a first-party caller that goes on to use an accepted model, so the
    document is formed once.
    """
    try:
        records = ingest_document(document)
    except DescriptorError as refusal:
        issue = _family_shape(document, refusal)
        if issue is None:
            raise
        return issue
    try:
        return _sealed(unresolved_metamodel(records))
    except MetamodelValidationError as refusal:
        match refusal.issues:
            case (issue,):
                return issue
            case _:
                raise


def _formation_issues(source: UnresolvedMetamodel) -> tuple[MetamodelIssue, ...]:
    """Every issue formation refuses ``source`` with, none when it forms."""
    try:
        _sealed(source)
    except MetamodelValidationError as refusal:
        return refusal.issues
    return ()


def _family_shape(
    document: Mapping[str, object], refusal: DescriptorError
) -> MetamodelIssue | None:
    """The issue that answers ``refusal``'s one schema violation, when it is an
    admitted family shape and formation of the declarations as written reports
    exactly one issue, at that Entity, under a rule the shape admits."""
    if refusal.code != DESCRIPTOR_SCHEMA_INVALID or len(refusal.violations) != 1:
        return None
    admitted = admitted_family_shape(refusal.violations[0])
    if admitted is None:
        return None
    position, rules = admitted
    try:
        records = parse_document(document)
        source = unresolved_metamodel(records)
    except DescriptorError:
        return None
    entity = records.entities[position]
    location = EntityLocation(EntityIdentity(entity.namespace, entity.name))
    match _formation_issues(source):
        case (issue,) if issue.code in rules and issue.location == location:
            return issue
        case _:
            return None


def export_document(model: DomainModel) -> dict[str, object]:
    """Export a Domain Model as a canonical descriptor document.

    A fresh tree of ordinary mappings, lists, and JSON-compatible scalar values
    each call. Every hub is sealed by construction, so export performs no
    hub-state check and has no state failure to propagate; it renews no
    validation, performs no state change, and retains no descriptor cache.
    Repeated results are structurally equal. A conversion defect raises
    :class:`~parallax.core.internal.base.InternalError` with ``descriptor-export-failed``,
    naming target ``document`` and raised from the original defect; it returns
    no partial output and leaves ``model`` unchanged.
    """
    return _document_of_model(model_of(model))


def export_json(model: DomainModel) -> str:
    """Export a Domain Model as canonical JSON descriptor text.

    Deterministic: repeated results are byte-identical, and key order is the
    canonical document's own authoring order rather than a sorted rewrite. Adds
    the serialization step to :func:`export_document`'s contract; a defect in
    that step raises ``descriptor-export-failed`` naming target ``json``, while a
    conversion defect keeps the target :func:`export_document` reported.
    """
    return _text(model, "json")


def export_yaml(model: DomainModel) -> str:
    """Export a Domain Model as canonical YAML descriptor text.

    ``model``'s canonical descriptor document as YAML text — the YAML
    sibling of :func:`export_json`, reporting target ``yaml``.
    """
    return _text(model, "yaml")


class _DescriptorDumper(yaml.SafeDumper):
    pass


def _represent_text(dumper: yaml.SafeDumper, text: str) -> yaml.ScalarNode:
    # PyYAML folds a NEL into a space in every scalar style except double-quoted,
    # where it escapes it.
    if "\x85" in text:
        return yaml.ScalarNode("tag:yaml.org,2002:str", text, style='"')
    return dumper.represent_str(text)


_DescriptorDumper.add_representer(str, _represent_text)


def _sealed(source: UnresolvedMetamodel) -> DomainModel:
    return DomainModel._from_unresolved(source)  # pyright: ignore[reportPrivateUsage] - first-party seam calls the hub's own private constructor


def _text(model: DomainModel, target: ExportTarget) -> str:
    """One canonical document rendered in ``target``'s concrete syntax.

    :func:`export_document` already reports a conversion defect as
    ``target="document"``; re-wrapping here would mislabel it, so only the
    serialization step is guarded and it reports the text target the caller
    asked for.
    """
    document = export_document(model)
    try:
        if target == "json":
            return json.dumps(document, indent=2, ensure_ascii=False) + "\n"
        return yaml.dump(document, Dumper=_DescriptorDumper, sort_keys=False, allow_unicode=True)
    except Exception as error:
        raise export_defect(target, error) from error
