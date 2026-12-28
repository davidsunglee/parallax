"""Corpus cases the public Typed calls run, from one parametrized driver for each shape.

``parallax.conformance.typed_queries`` states the query of every read, and
``tests.api._typed_write_runner`` performs a case's own write steps. This
module holds what each run answered and left stored to its case.
"""

from __future__ import annotations

from collections.abc import Mapping
from typing import Any, cast

import pytest

from parallax.conformance import case_format, engine
from parallax.conformance._actual_wire import ActualWireProjection
from parallax.conformance._lanes.reads import stored_data_records
from parallax.conformance._mechanism import envelope
from parallax.conformance._mechanism.model_facts import case_entity
from parallax.conformance._mechanism.transaction_control import transact
from parallax.conformance.typed_queries import GRAPH_READS, PAGES, READS
from parallax.core import Entity, ObjectQuery, ValueObject
from parallax.core.internal.entity._declaration import WireNames, shape_of, wire_names_of
from parallax.core.internal.metamodel import CompiledEntity
from parallax.core.internal.read_delivery import InvalidData
from parallax.snapshot import ScopedDatabase, SharingScope, SnapshotPage, TxnContext, pin_of
from tests._support.api_trials import trials
from tests._support.case_corpus import case as corpus_case
from tests._support.corpus import (
    CollectionKinds,
    case_document,
    compare_graph,
    compare_rows,
    compare_rows_in_order,
    compare_stored_data_issues,
    same_wire_value,
    value_object_members,
)
from tests._support.query_probes import canonical_document
from tests.api._scenario_trace import (
    SHARING_SCOPES,
    TracedDatabase,
    TracedUnit,
    grade_edited_copy,
    grade_requests,
    grade_scenario,
    grade_table_state,
    grade_write_binds,
    reset_for,
)
from tests.api._typed_write_runner import clock_of, perform, served_class, units_of


def _delivered(
    db: TracedDatabase,
    query: ObjectQuery[Any, Any],
    stream: Mapping[str, Any] | None,
    scope: SharingScope,
) -> list[Entity | InvalidData]:
    if stream is None:
        return list(db.find(query, sharing_scope=scope).checked().results())
    with db.stream(query, page_size=stream["batchSize"], sharing_scope=scope) as roots:
        return list(roots.checked())


def _document(value: object, declared: type | None) -> object:
    """``value`` as its document: each ``tuple`` as a list, and each instance of the Value
    Object Class ``declared`` as the mapping of its members. A read publishes no list, and
    nothing else for a Value Object, so either fails."""
    assert not isinstance(value, list), value
    if isinstance(value, tuple):
        return [_document(item, declared) for item in cast("tuple[object, ...]", value)]
    if declared is None or value is None:
        return value
    assert type(value) is declared, value
    shape = shape_of(declared)
    return {
        name: _document(held, shape.nested_classes.get(shape.name_to_py[name]))
        for name, held in value_object_members(cast("ValueObject", value)).items()
    }


def _graded(names: WireNames, then: Mapping[str, Any]) -> dict[str, str]:
    """The canonical name of each member a case grades, with the key it states it under: a
    graph states every member by that name, and a row each scalar by its column."""
    if "graph" in then:
        return {name: name for name in names.name_to_py}
    return {
        names.py_to_name[py_name]: column
        for column, py_name in names.column_to_py.items()
        if py_name not in names.vo_classes
    }


def _answered(
    root: Entity | InvalidData,
    names: WireNames,
    graded: Mapping[str, str],
    entity: CompiledEntity,
    projection: ActualWireProjection,
) -> dict[str, object]:
    """What ``root`` answers for each member of ``graded``, or for the Object Key alone where
    stored data left the position without a value. :func:`_document` holds the carrier of a
    collection and of a Value Object, and the projection holds that of a scalar."""
    if isinstance(root, InvalidData):
        assert root.object_key is not None
        held = dict(root.object_key.primary_key)
    else:
        held = {
            name: _document(getattr(root, py_name), names.vo_classes.get(py_name))
            for py_name, name in names.py_to_name.items()
            if name in graded
        }
    projected = projection.entity_values(entity, held)
    return {graded[name]: value for name, value in projected.items()}


@pytest.mark.parametrize(
    "case",
    trials(
        "test_typed_case_run.py::test_a_typed_query_answers_its_cases_read",
        lambda exercise: corpus_case(exercise.case_id),
    ),
)
def test_a_typed_query_answers_its_cases_read(case: case_format.Case, profile_run: Any) -> None:
    served = reset_for(case, profile_run)
    document = case_document(case)
    when, then = document["when"], document["then"]
    query = READS[case.case_id]
    assert same_wire_value(canonical_document(query, served), when["objectQuery"])
    model = engine.load_case_metamodel(case)
    target = when["objectQuery"]["target"]
    entity, projection = case_entity(model, target), ActualWireProjection(model)
    names = wire_names_of(served_class(served, target))
    graded = _graded(names, then)
    ordered = "orderBy" in when["objectQuery"]
    for scope in SHARING_SCOPES:
        db = TracedDatabase(profile_run.port, served)

        roots = _delivered(db, query, when.get("stream"), scope)

        answered = [_answered(root, names, graded, entity, projection) for root in roots]
        if "graph" in then:
            (key,) = then["graph"]
            compare_graph(
                {key: answered}, then["graph"], CollectionKinds(model, ordered_roots=ordered)
            )
        else:
            compare = compare_rows_in_order if ordered else compare_rows
            compare(answered, then["rows"])
        compare_stored_data_issues(stored_data_records(roots, model), then.get("storedDataIssues"))
        assert db.observation.database_calls == case_format.database_calls(case, db.dialect_name), (
            scope
        )


@pytest.mark.parametrize(
    "case",
    trials(
        "test_typed_case_run.py::test_a_typed_graph_read_publishes_its_cases_graph",
        lambda exercise: corpus_case(exercise.case_id),
    ),
)
def test_a_typed_graph_read_publishes_its_cases_graph(
    case: case_format.Case, profile_run: Any
) -> None:
    served = reset_for(case, profile_run)
    document = case_document(case)
    authored, then = document["when"]["objectQuery"], document["then"]
    query = GRAPH_READS[case.case_id]
    assert same_wire_value(canonical_document(query, served), authored)
    model = engine.load_case_metamodel(case)
    (key,) = then["graph"]
    for scope in SHARING_SCOPES:
        db = TracedDatabase(profile_run.port, served)

        published = db.find(query, sharing_scope=scope).wire()

        assert db.observation.database_calls == case_format.database_calls(case, db.dialect_name), (
            scope
        )
        roots = published.checked().results()
        compare_graph(
            {key: [envelope.graph_root(root) for root in roots]},
            then["graph"],
            CollectionKinds(model, ordered_roots="orderBy" in authored),
        )
        compare_stored_data_issues(stored_data_records(roots, model), then.get("storedDataIssues"))
        direct = db.wire.find(query)
        assert (roots, published.pin) == (direct.checked().results(), direct.pin), scope


@pytest.mark.parametrize(
    "case",
    trials(
        "test_typed_case_run.py::test_a_typed_page_answers_its_cases_window",
        lambda exercise: corpus_case(exercise.case_id),
    ),
)
def test_a_typed_page_answers_its_cases_window(case: case_format.Case, profile_run: Any) -> None:
    served = reset_for(case, profile_run)
    document = case_document(case)
    when, then = document["when"], document["then"]
    query = PAGES[case.case_id]
    assert same_wire_value(canonical_document(query, served), when["objectQuery"])
    model = engine.load_case_metamodel(case)
    # A milestone page states a graph for each milestone, in the order its roots arrive.
    stated = then["graphs"] if "graphs" in then else [{"graph": then["graph"]}]
    (key,) = stated[0]["graph"]
    nodes = [node for group in stated for node in group["graph"][key]]
    for scope in SHARING_SCOPES:
        db = TracedDatabase(profile_run.port, served)

        def read(
            reader: ScopedDatabase | TxnContext, scope: SharingScope = scope
        ) -> SnapshotPage[Any]:
            return reader.page(query, **when["page"], sharing_scope=scope)

        page = (
            transact(db, read, **case_format.transaction_keywords(case))
            if "uow" in when
            else read(db)
        )

        assert len(db.entries) == ("uow" in when), scope
        for unit in db.entries:
            assert isinstance(unit, TracedUnit)
            (paged,) = unit.calls
            assert paged.result is page, scope
        grade_requests(case, db)
        assert page.has_next is then["page"]["hasNext"]
        compare_graph(
            {key: [envelope.graph_root(root) for root in page.wire().checked().results()]},
            {key: nodes},
            CollectionKinds(model, ordered_roots=True),
        )
        if "graphs" in then:
            assert [ActualWireProjection(model).pin(pin_of(root)) for root in page.results()] == [
                group["pin"] for group in stated for _ in group["graph"][key]
            ]
        assert db.observation.database_calls == case_format.database_calls(case, db.dialect_name), (
            scope
        )


@pytest.mark.parametrize(
    "case",
    trials(
        "test_typed_case_run.py::test_typed_writes_leave_what_their_case_states",
        lambda exercise: corpus_case(exercise.case_id),
    ),
)
def test_typed_writes_leave_what_their_case_states(
    case: case_format.Case, profile_run: Any
) -> None:
    served = reset_for(case, profile_run)
    units = units_of(case)
    db = TracedDatabase(profile_run.port, served, clock_of(units))
    document = case_document(case)
    when = document["when"]

    performed = perform(case, units, db)

    grade_requests(case, db)
    steps = when["scenario"] if "scenario" in when else when["writeSequence"]
    for step, edited in zip(steps, performed, strict=True):
        if step.get("action") == "mutate":
            assert edited is not None, step
            grade_edited_copy(*edited, step)
    if "scenario" in when:
        grade_scenario(case.case_id, db)
    else:
        assert db.observation.database_calls == case_format.database_calls(case, db.dialect_name)
    if document.get("grading") != "state":
        grade_write_binds(case.case_id, db.observation)
    grade_table_state(case, served, profile_run)
