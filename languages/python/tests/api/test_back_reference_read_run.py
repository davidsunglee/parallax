"""Graph reads returning through a back-reference, in both forms at every Sharing Scope.

A Typed graph closes the cycle a case's document can only unwind, so beside the graph
each row a root reaches twice is held to one node.
"""

from __future__ import annotations

from collections.abc import Callable, Iterator, Mapping, Sequence
from pathlib import Path
from typing import Any, cast, get_args
from uuid import UUID

import pytest

from parallax.conformance import case_format, engine, models
from parallax.conformance._lifecycle_observation import LifecycleObservation
from parallax.conformance._mechanism import envelope
from parallax.conformance.class_models import MODELS
from parallax.conformance.forms import Form
from parallax.conformance.graph_stories import GRAPH_STORIES_BY_ID
from parallax.conformance.story_models import OrderItem
from parallax.core import Entity, ObjectQuery
from parallax.snapshot import ScopedDatabase, SharingScope, connect
from tests._support.api_trials import trials
from tests._support.bindings import TEST_BINDING
from tests._support.case_corpus import case as corpus_case
from tests._support.corpus import CollectionKinds, case_document, case_fixtures, compare_graph
from tests._support.query_probes import canonical_document
from tests._support.root_ownership import own_root

_SHARING_SCOPES: tuple[SharingScope, ...] = get_args(SharingScope.__value__)

_QUERIES: Mapping[str, Callable[[], ObjectQuery[Any, Any]]] = {
    "m-snapshot-read-056": lambda: (
        OrderItem.where(OrderItem.id.in_([11, 12]))
        .order_by(OrderItem.id.asc())
        .include(OrderItem.order.items.order)
    )
}


class _QueryOf:
    """Answers a story's one ``find`` with the query it was given."""

    def find(self, query: ObjectQuery[Any, Any]) -> ObjectQuery[Any, Any]:
        return query


def _query(case_id: str) -> ObjectQuery[Any, Any]:
    if case_id in _QUERIES:
        return _QUERIES[case_id]()
    captured = GRAPH_STORIES_BY_ID[case_id].run(cast("ScopedDatabase", _QueryOf()))
    return cast("ObjectQuery[Any, Any]", captured)


def _positions(
    node: Entity, document: Mapping[str, Any], path: Sequence[str]
) -> Iterator[tuple[Entity, Mapping[str, Any]]]:
    """Each node ``path`` reaches from ``node``, itself among them, beside the
    document the case states at its position."""
    yield node, document
    if not path:
        return
    related, stated = getattr(node, path[0]), document[path[0]]
    many = isinstance(stated, list)
    children = cast("tuple[Entity, ...]", related if many else (related,))
    documents = cast("list[Mapping[str, Any]]", stated if many else [stated])
    for child, child_document in zip(children, documents, strict=True):
        yield from _positions(child, child_document, path[1:])


def _assert_one_node_per_row(
    root: Entity, document: Mapping[str, Any], path: Sequence[str]
) -> None:
    nodes: dict[tuple[type, object], Entity] = {}
    positions = list(_positions(root, document, path))
    for node, stated in positions:
        key = cast("Any", node).id
        uuid_keyed = type(node).__name__.startswith("Uuid")
        assert key == (UUID(stated["id"]) if uuid_keyed else stated["id"])
        assert nodes.setdefault((type(node), key), node) is node
    assert len(nodes) < len(positions), "the path returned to no node it came from"


@pytest.mark.parametrize(
    ("case", "form"),
    trials(
        "test_back_reference_read_run.py::test_a_back_reference_reads_alike_at_every_sharing_scope",
        lambda exercise: corpus_case(exercise.case_id),
        lambda exercise: exercise.form,
    ),
)
def test_a_back_reference_reads_alike_at_every_sharing_scope(
    case: case_format.Case, form: Form, profile_run: Any
) -> None:
    profile_run.reset(engine.load_case_setup_metamodel(case), case_fixtures(case), TEST_BINDING)
    document = case_document(case)
    authored, graph = document["when"]["objectQuery"], document["then"]["graph"]
    ((root_key, stated_roots),) = graph.items()
    # A descriptor-formed model serves Wire, so the two forms also read through the
    # two frontends a model is declared by.
    model = (
        MODELS[Path(case.model).stem]
        if form == "typed"
        else models.load_domain_model(models.default_models_dir() / Path(case.model).name)
    )
    assert _SHARING_SCOPES, "no Sharing Scope to read at"
    for scope in _SHARING_SCOPES:
        observed = LifecycleObservation()
        db = own_root(
            connect(
                profile_run.port, model, lifecycle_provider=observed.provider, binding=TEST_BINDING
            )
        ).using_database_login()

        if form == "wire":
            roots = db.wire.find(authored, sharing_scope=scope).results()
            assert roots == stated_roots, scope
        else:
            query = _query(case.case_id)
            assert canonical_document(query, model) == authored
            snapshot = db.find(query, sharing_scope=scope)
            compare_graph(
                {root_key: [envelope.graph_root(root) for root in snapshot.wire().results()]},
                graph,
                CollectionKinds(engine.load_case_metamodel(case)),
            )
            (include,) = authored["includes"]
            path = [segment["rel"].rsplit(".", 1)[-1] for segment in include["segments"]]
            for root, stated in zip(snapshot.results(), stated_roots, strict=True):
                _assert_one_node_per_row(root, stated, path)
        assert observed.database_calls == case_format.database_calls(
            case, profile_run.port.dialect.name
        ), scope
