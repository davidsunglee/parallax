"""Read Evidence retained from judged, Page-owned Entity State written by hand."""

from __future__ import annotations

from collections.abc import Mapping
from dataclasses import dataclass

from parallax.core._execution._retention import (
    ReadEvidenceByFetchedRow,
    ReadEvidenceContext,
    RecordedFetchedRows,
    defer_read_evidence,
)
from parallax.core.internal.entity._construction_input import ABSENT
from parallax.core.internal.entity._layout import EntityLayout, LayoutCatalog
from parallax.core.internal.metamodel import EntityIdentity, Metamodel
from parallax.core.internal.temporal_read import Pin
from tests.unit._positional_row_support import positional_row


@dataclass(frozen=True, slots=True)
class JudgedRows:
    """One Entity's laid-out, judged positional rows, one per projection."""

    layout: EntityLayout
    member_rows: tuple[tuple[object, ...], ...]


def judged_rows(
    model: Metamodel, entity: EntityIdentity, *rows: Mapping[str, object]
) -> JudgedRows:
    """``rows`` as the judged positional state a Page holds for ``entity``.

    A row is keyed by physical storage name, occurrences already decoded to their
    declared shape.
    """
    layout = LayoutCatalog(model).entity(entity)
    return JudgedRows(layout, tuple(_member_row(layout, row) for row in rows))


def retained_sources(
    model: Metamodel,
    judged: JudgedRows,
    *,
    evidence_context: ReadEvidenceContext,
    document: object | None = None,
) -> ReadEvidenceByFetchedRow:
    """The sources a writable attempt's graph-form read retains for one
    projection per judged row, each admitted with its positional state;
    ``document`` is the raw Structured Column every projection carries."""
    layout, member_rows = judged.layout, judged.member_rows
    entity = layout.concrete
    observations = RecordedFetchedRows()
    for node in range(len(member_rows)):
        observations.observe_fetched_row(node, entity, document)
    return defer_read_evidence(
        model,
        observations,
        lambda node: (layout, member_rows[node], None),
        lambda _node: entity,
        lambda node: member_rows[node][layout.primary_key[0]],
        evidence_context=evidence_context,
        pin=Pin(),
    )


def judged_evidence(
    model: Metamodel,
    entity: EntityIdentity,
    *rows: Mapping[str, object],
    evidence_context: ReadEvidenceContext,
    document: object | None = None,
) -> ReadEvidenceByFetchedRow:
    """The sources a graph-form read retains for one projection per ``rows``
    entry, as :func:`judged_rows` lays them out and :func:`retained_sources`
    admits them."""
    return retained_sources(
        model,
        judged_rows(model, entity, *rows),
        document=document,
        evidence_context=evidence_context,
    )


def _member_row(layout: EntityLayout, columns: Mapping[str, object]) -> tuple[object, ...]:
    by_declared_name: dict[str, object] = {
        member.name: columns[binding.storage.name]
        for member, binding in zip(
            layout.member_selection.shape.members, layout.member_selection.bindings, strict=True
        )
        if binding.storage.name in columns
    }
    return positional_row(layout.member_selection.shape, by_declared_name, absent=ABSENT)
