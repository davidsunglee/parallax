"""Graph reads returning through a back-reference, in both forms at every Sharing Scope.

A Typed graph closes the cycle a case's document can only unwind, so beside the graph
each row a root reaches twice is held to one node.
"""

from __future__ import annotations

import json
from collections.abc import Callable, Iterator, Mapping, Sequence
from pathlib import Path
from typing import Any, cast

import pytest

from parallax.conformance import case_format, engine, models
from parallax.conformance._actual_wire import ActualWireProjection
from parallax.conformance._lifecycle_observation import LifecycleObservation
from parallax.conformance._mechanism.model_facts import case_entity
from parallax.conformance.class_models import MODELS
from parallax.conformance.forms import Form
from parallax.conformance.graph_stories import GRAPH_STORIES_BY_ID
from parallax.conformance.story_models import OrderItem
from parallax.core import Entity, ObjectQuery
from parallax.core.internal.entity._declaration import declaration_of, wire_names_of
from parallax.core.internal.inheritance import WIRE_TYPE_KEY, inheritance_facet_of
from parallax.core.internal.metamodel import EntityIdentity, Metamodel
from parallax.core.internal.relationship import relationship_facet_of
from parallax.core.internal.wire import decode_wire
from parallax.snapshot import ScopedDatabase, connect
from tests._support.api_trials import trials
from tests._support.bindings import TEST_BINDING
from tests._support.case_corpus import case as corpus_case
from tests._support.corpus import (
    CollectionKinds,
    case_document,
    case_fixtures,
    compare_graph,
    same_wire_value,
)
from tests._support.query_probes import canonical_document
from tests._support.root_ownership import own_root
from tests.api._scenario_trace import SHARING_SCOPES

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
    document its graph publishes at the same position."""
    yield node, document
    if not path:
        return
    related, published = getattr(node, path[0]), document[path[0]]
    many = isinstance(published, list)
    children = cast("tuple[Entity, ...]", related if many else (related,))
    documents = cast("list[Mapping[str, Any]]", published if many else [published])
    for child, child_document in zip(children, documents, strict=True):
        yield from _positions(child, child_document, path[1:])


def _assert_answers(node: Entity, document: Mapping[str, Any], model: Metamodel) -> None:
    """Hold each attribute ``node`` answers natively to the value ``document`` spells."""
    entity = inheritance_facet_of(model).entity(declaration_of(type(node)).identity)
    assert entity is not None
    for py_name, name in wire_names_of(type(node)).py_to_name.items():
        attribute = entity.applicable_attribute(name)
        assert attribute is not None, name
        spelled = document[name]
        expected = None if spelled is None else decode_wire(attribute.type, spelled)
        held = getattr(node, py_name)
        assert (type(held), held) == (type(expected), expected), (type(node), name)


def _assert_native_graph(
    root: Entity, document: Mapping[str, Any], path: Sequence[str], model: Metamodel
) -> None:
    """Hold every node ``path`` reaches from ``root`` to its own document, and each row
    reached twice to one node."""
    nodes: dict[tuple[type, object], Entity] = {}
    positions = list(_positions(root, document, path))
    for node, position in positions:
        _assert_answers(node, position, model)
        assert nodes.setdefault((type(node), cast("Any", node).id), node) is node
    assert len(nodes) < len(positions), "the path returned to no node it came from"


def _assert_canonical(
    document: Mapping[str, Any], identity: EntityIdentity, path: Sequence[str], model: Metamodel
) -> None:
    """Hold each attribute ``document`` publishes, and each of every node ``path``
    reaches from it, to the canonical spelling of its declared type, which comparing
    the graph reconciles with others."""
    entity = inheritance_facet_of(model).entity(identity)
    assert entity is not None
    projection = ActualWireProjection(model)
    for name in document.keys() - {WIRE_TYPE_KEY, *path[:1]}:
        attribute = entity.applicable_attribute(name)
        assert attribute is not None, name
        projection.published_scalar(attribute, document[name])
    if not path:
        return
    (related,) = (r for r in entity.applicable_relationships if r.identity.name == path[0])
    direction = relationship_facet_of(model).relationship(related.identity)
    assert direction is not None
    published = document[path[0]]
    many = isinstance(published, list)
    for child in cast("list[Mapping[str, Any]]", published if many else [published]):
        _assert_canonical(child, direction.join.target.entity, path[1:], model)


def _assert_root_order(query: Mapping[str, Any], roots: Sequence[Mapping[str, Any]]) -> None:
    """Hold ``roots`` to the order ``query`` states, which comparing them as a multiset
    leaves out."""
    for term in query.get("orderBy", []):
        assert term["attr"].endswith(".id"), "these reads order their roots by key alone"
        keys = [root["id"] for root in roots]
        assert keys == sorted(keys, reverse=term["direction"] == "desc")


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
    stated = case_document(case)
    authored, graph = stated["when"]["objectQuery"], stated["then"]["graph"]
    (root_key,) = graph
    # A descriptor-formed model serves Wire, so the two forms also read through the
    # two frontends a model is declared by.
    model = (
        MODELS[Path(case.model).stem]
        if form == "typed"
        else models.load_domain_model(models.default_models_dir() / Path(case.model).name)
    )
    corpus_model = engine.load_case_metamodel(case)
    target = case_entity(corpus_model, authored["target"]).identity
    (include,) = authored["includes"]
    path = [segment["rel"].rsplit(".", 1)[-1] for segment in include["segments"]]
    assert SHARING_SCOPES, "no Sharing Scope to read at"
    for scope in SHARING_SCOPES:
        observed = LifecycleObservation()
        db = own_root(
            connect(
                profile_run.port, model, lifecycle_provider=observed.provider, binding=TEST_BINDING
            )
        ).using_database_login()

        native: list[Entity] = []
        if form == "wire":
            published = db.wire.find(authored, sharing_scope=scope)
        else:
            query = _query(case.case_id)
            assert same_wire_value(canonical_document(query, model), authored)
            snapshot = db.find(query, sharing_scope=scope)
            native, published = snapshot.results(), snapshot.wire()
        # A Wire value serializes as it stands, so a carrier no document holds fails here.
        roots = json.loads(json.dumps(published.checked().results()))
        for root in roots:
            _assert_canonical(root, target, path, corpus_model)
        compare_graph({root_key: roots}, graph, CollectionKinds(corpus_model))
        _assert_root_order(authored, roots)
        if form == "typed":
            for root, document in zip(native, roots, strict=True):
                _assert_native_graph(root, document, path, corpus_model)
        assert observed.database_calls == case_format.database_calls(
            case, profile_run.port.dialect.name
        ), scope
