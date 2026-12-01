"""Retained-state proofs for eager Typed-to-Wire projection (`cost` class)."""

from __future__ import annotations

import gc
import sys
import weakref
from collections import Counter
from collections.abc import Callable
from decimal import Decimal
from typing import Any, Final, cast

from parallax.core import MANY_TO_ONE, Attr, DomainModel, Entity, Rel, ValueObject, attr, rel
from parallax.core.internal.entity import UNLOADED
from parallax.core.internal.metamodel import EntityIdentity
from parallax.core.internal.read_planning._include_tree import build_include_tree
from parallax.core.internal.temporal_read import Pin
from parallax.snapshot import Snapshot, WireEntity
from parallax.snapshot._handle._wire_projection import TypedWireSource
from parallax.snapshot._inspection import NodeProvenance, RootConformance, SnapshotNodeState
from parallax.snapshot._publication import _wire_render
from tests._support.model_capabilities import graph_construction_for, wire_facts_for
from tests.unit._gc_reachability import reachable_objects
from tests.unit._indexed_graph_support import published_nodes
from tests.unit.memory_instruments import (
    in_a_child_interpreter,
    serve_one_measurement,
    survivors,
    warmed,
)

_NAMESPACE: Final = "wire.projection.retention"


class Shallow(Entity, table="retention_shallow", namespace=_NAMESPACE):
    id: Attr[int] = attr(primary_key=True)
    parent_id: Attr[int | None]
    name: Attr[str | None] = attr(max_length=32)
    amount: Attr[Decimal | None] = attr(precision=18, scale=2)
    parent: Rel[Shallow | None] = rel(cardinality=MANY_TO_ONE, join=("parent_id", "id"))


class Geo(ValueObject):
    latitude: Attr[float | None]
    longitude: Attr[float | None]


class Address(ValueObject):
    line1: Attr[str | None]
    city: Attr[str | None]
    geo: Attr[Geo | None]


class Phone(ValueObject):
    kind: Attr[str | None]
    number: Attr[str | None]


class Nested(Entity, table="retention_nested", namespace=_NAMESPACE):
    id: Attr[int] = attr(primary_key=True)
    parent_id: Attr[int | None]
    code: Attr[str | None] = attr(max_length=16)
    address: Attr[Address | None]
    phones: Attr[tuple[Phone, ...]]
    parent: Rel[Nested | None] = rel(cardinality=MANY_TO_ONE, join=("parent_id", "id"))


_SHALLOW: Final = (
    DomainModel(Shallow),
    Shallow.identity,
    (7, None, "shallow-name", Decimal("12.50")),
)
_NESTED: Final = (
    DomainModel(Nested),
    Nested.identity,
    (
        7,
        None,
        "NST",
        ("221B Baker Street", "London", (51.5074, -0.1278)),
        (("mobile", "+44 20 7946 0958"), ("work", "+44 20 7946 1000")),
    ),
)


def _snapshot(
    published: tuple[DomainModel, EntityIdentity, tuple[object, ...]], count: int = 1
) -> Snapshot[Any]:
    model, entity, members = published
    construction = graph_construction_for(model)
    relationships = (UNLOADED,) * len(construction.cataloged.layouts.entity(entity).relationships)
    provenance = NodeProvenance(entity, RootConformance.CONFORMING)
    roots = published_nodes(
        construction,
        *((entity, members, relationships),) * count,
        state=lambda _instance: SnapshotNodeState(provenance=provenance, views={}),
    )
    includes = build_include_tree(queried=entity, root=(entity,), positions=())
    return Snapshot(
        cast("tuple[Any, ...]", roots),
        Pin(),
        "retention",
        TypedWireSource(construction, wire_facts_for(construction.cataloged), includes),
    )


@in_a_child_interpreter
def test_eager_projection_retains_only_the_returned_wire_envelope() -> None:
    source = _snapshot(_NESTED)
    returned: list[Snapshot[WireEntity]] = []

    def projection(sample: Callable[[], None]) -> None:
        returned[:] = [source.wire()]
        sample()

    alive = survivors(warmed(projection))
    assert returned
    expected = {
        id(cast("object", value))
        for value in reachable_objects(returned[0])
        if isinstance(value, (Snapshot, WireEntity, dict, list, tuple))
    }
    assert {id(value) for value in alive} <= expected
    inventory = Counter(
        "snapshot"
        if isinstance(value, Snapshot)
        else "entity"
        if isinstance(value, WireEntity)
        else "mapping"
        if isinstance(value, dict)
        else "sequence"
        if isinstance(value, list)
        else "roots"
        for value in alive
    )
    assert inventory == {
        "snapshot": 1,
        "entity": 1,
        "mapping": 4,
        "sequence": 1,
        "roots": 1,
    }


@in_a_child_interpreter
def test_projected_output_does_not_retain_the_typed_graph() -> None:
    source = _snapshot(_NESTED)
    typed = source.result()
    typed_ref = weakref.ref(typed)
    projected = source.wire()

    del source, typed
    gc.collect()
    gc.collect()

    assert typed_ref() is None
    assert projected.result() is not None


@in_a_child_interpreter
def test_failed_eager_projection_releases_all_projection_scaffolding() -> None:
    source = _snapshot(_SHALLOW, count=2)
    render_at = cast(
        "Callable[[_wire_render.WireRenderer[object], object, int], WireEntity]",
        _wire_render.WireRenderer[object].render_at,
    )

    def fail_after_render(
        renderer: _wire_render.WireRenderer[object], node: object, requested: int
    ) -> WireEntity:
        render_at(renderer, node, requested)
        raise RuntimeError("projection failed after rendering")

    cast("Any", _wire_render.WireRenderer).render_at = fail_after_render
    try:

        def failed(sample: Callable[[], None]) -> None:
            try:
                source.wire()
            except RuntimeError as error:
                assert str(error) == "projection failed after rendering"
            sample()

        alive = survivors(warmed(failed))
    finally:
        cast("Any", _wire_render.WireRenderer).render_at = render_at

    assert alive == []


if __name__ == "__main__":
    serve_one_measurement(sys.argv[1])
