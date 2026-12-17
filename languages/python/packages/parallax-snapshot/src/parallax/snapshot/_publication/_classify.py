from __future__ import annotations

from dataclasses import dataclass
from typing import Final

from parallax.core.internal import temporal_read
from parallax.core.internal.concurrency import ConcurrencyFacet
from parallax.core.internal.metamodel import Metamodel
from parallax.core.internal.read_delivery._page import (
    InvalidData,
    InvalidRootInput,
    StoredDataIssue,
    diagnosis,
    observed_edge,
    observed_object_key,
    observed_version,
)
from parallax.snapshot._publication._graph_view import GraphView

__all__ = [
    "CONFORMING_ROOT",
    "ConformingRoot",
    "classify_root",
]


@dataclass(frozen=True, slots=True)
class ConformingRoot:
    """A root whose whole requested include tree conforms; it publishes as itself."""

    node: int


CONFORMING_ROOT: Final = ConformingRoot(0)
"""The verdict of every root whose whole publication segment conforms."""


def classify_root(
    root: GraphView,
    model: Metamodel,
    versioning: ConcurrencyFacet,
    *,
    ordinal: int,
) -> ConformingRoot | InvalidData:
    """``root``'s verdict, attributed over its finalized publication segment:
    :data:`CONFORMING_ROOT`, or the record a root some stored state contradicted
    publishes in its place.

    A root publishing no finding answers :data:`CONFORMING_ROOT` without reading
    a node. ``versioning`` is ``model``'s Concurrency Facet, which names the
    explicit version Attribute a record publishes its observed version from,
    and ``ordinal`` is the root's position in the ordered result a Snapshot
    publishes.
    """
    if not root.has_issues:
        return CONFORMING_ROOT
    invalid = root.invalid_root
    if invalid is not None:
        return _keyless_root(invalid, ordinal)
    issues: set[StoredDataIssue] = set()
    for node in range(len(root)):
        carried = root.issues(node)
        if not carried:
            continue
        key = observed_object_key(root.layout(node), root.member_values(node), carried)
        issues.update(diagnosis(issue, key) for issue in carried)
    layout = root.layout(0)
    member_values = root.member_values(0)
    return InvalidData(
        issues=frozenset(issues),
        object_key=observed_object_key(layout, member_values, root.issues(0)),
        version=observed_version(versioning, layout, member_values),
        edge=observed_edge(temporal_read.temporal_facet_of(model), layout, member_values),
        ordinal=ordinal,
    )


def _keyless_root(record: InvalidRootInput, ordinal: int) -> InvalidData:
    """One result root whose own identity never decoded.

    It has no converted node behind it, so it reaches nothing and locates itself
    by result position alone — the ordinal is the only fact about it that
    survived.
    """
    return InvalidData(
        issues=frozenset(diagnosis(issue, None) for issue in record.issues),
        object_key=None,
        version=None,
        edge=None,
        ordinal=ordinal,
    )
