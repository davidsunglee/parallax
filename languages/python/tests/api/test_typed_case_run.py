"""Corpus cases the public Typed calls run from one parametrized driver each.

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
from parallax.conformance._mechanism.model_facts import case_entity
from parallax.conformance.typed_queries import READS
from parallax.core import Entity, ObjectQuery, ValueObject
from parallax.core.internal.entity._declaration import WireNames, wire_names_of
from parallax.core.internal.metamodel import CompiledEntity
from parallax.core.internal.read_delivery import InvalidData
from parallax.snapshot import SharingScope
from tests._support.api_trials import trials
from tests._support.case_corpus import case as corpus_case
from tests._support.corpus import (
    CollectionKinds,
    case_document,
    compare_graph,
    compare_rows,
    compare_rows_in_order,
    compare_stored_data_issues,
    instance_document,
    same_wire_value,
    value_object_members,
)
from tests._support.query_probes import canonical_document
from tests.api._scenario_trace import (
    SHARING_SCOPES,
    TracedDatabase,
    grade_edited_copy,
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


def _document(value: object) -> object:
    """``value`` with each Value Object in it as the mapping of its members."""
    if isinstance(value, tuple):
        return tuple(map(_document, cast("tuple[object, ...]", value)))
    if isinstance(value, ValueObject):
        return {name: _document(held) for name, held in value_object_members(value).items()}
    return value


def _answered(
    root: Entity | InvalidData, entity: CompiledEntity, projection: ActualWireProjection
) -> dict[str, object]:
    """Every member ``root`` answers, or the Object Key alone of a position stored
    data left without a value. The projection refuses any value but the Python
    carrier of its member's declared type."""
    if isinstance(root, InvalidData):
        assert root.object_key is not None
        return projection.entity_values(entity, dict(root.object_key.primary_key))
    members = {name: _document(held) for name, held in instance_document(root).items()}
    return projection.entity_values(entity, members)


def _scalar_columns(names: WireNames) -> dict[str, str]:
    """The column of each scalar member by its canonical name, which are what the rows
    of a case state."""
    return {
        names.py_to_name[py_name]: column
        for column, py_name in names.column_to_py.items()
        if py_name not in names.vo_classes
    }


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
    ordered = "orderBy" in when["objectQuery"]
    for scope in SHARING_SCOPES:
        db = TracedDatabase(profile_run.port, served)

        roots = _delivered(db, query, when.get("stream"), scope)

        answered = [_answered(root, entity, projection) for root in roots]
        if "graph" in then:
            (key,) = then["graph"]
            compare_graph(
                {key: answered}, then["graph"], CollectionKinds(model, ordered_roots=ordered)
            )
        else:
            columns = _scalar_columns(wire_names_of(served_class(served, target)))
            rows = [
                {columns[name]: value for name, value in root.items() if name in columns}
                for root in answered
            ]
            compare = compare_rows_in_order if ordered else compare_rows
            compare(rows, then["rows"])
        compare_stored_data_issues(stored_data_records(roots, model), then.get("storedDataIssues"))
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
