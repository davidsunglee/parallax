"""Corpus cases the public Typed calls run from one parametrized driver each.

``parallax.conformance.typed_queries`` states the query of every read, and
``tests.api._typed_write_runner`` performs a case's own write steps. This
module holds what each run answered and left stored to its case.
"""

from __future__ import annotations

from collections.abc import Mapping, Sequence
from typing import Any

import pytest

from parallax.conformance import case_format, engine
from parallax.conformance._lanes.reads import stored_data_records
from parallax.conformance.typed_queries import READS
from parallax.core import Entity, ObjectQuery
from parallax.core.internal.base import INFINITY, INFINITY_LITERAL
from parallax.core.internal.entity._declaration import WireNames, wire_names_of
from parallax.core.internal.read_delivery import InvalidData
from tests._support.api_trials import trials
from tests._support.case_corpus import case as corpus_case
from tests._support.corpus import (
    case_document,
    compare_stored_data_issues,
)
from tests._support.query_probes import canonical_document
from tests.api._scenario_trace import (
    TracedDatabase,
    grade_edited_copy,
    grade_scenario,
    grade_table_state,
    grade_write_binds,
    reset_for,
)
from tests.api._typed_write_runner import clock_of, member_value, perform, served_class

type _Members = dict[str, tuple[type, object]]


def _delivered(
    db: TracedDatabase, query: ObjectQuery[Any, Any], stream: Mapping[str, Any] | None
) -> list[Entity | InvalidData]:
    if stream is None:
        return list(db.find(query).checked().results())
    with db.stream(query, page_size=stream["batchSize"]) as roots:
        return list(roots.checked())


def _typed(value: object) -> tuple[type, object]:
    return type(value), value


def _answered(names: WireNames, root: Entity | InvalidData, *, occurrences: bool) -> _Members:
    """Every member ``root`` answers by its Python name, or the Object Key alone of a
    position stored data left without a value."""
    if isinstance(root, InvalidData):
        assert root.object_key is not None
        return {
            names.name_to_py[name]: _typed(value) for name, value in root.object_key.primary_key
        }
    return {
        py_name: _typed(getattr(root, py_name))
        for py_name in names.py_to_name
        if occurrences or py_name not in names.vo_classes
    }


def _stated(cls: Any, py_name: str, literal: object) -> tuple[type, object]:
    names = wire_names_of(cls)
    if literal == INFINITY_LITERAL and py_name in names.framework_owned_py:
        return _typed(INFINITY)
    return _typed(member_value(cls, names.py_to_name[py_name], literal))


def _stated_rows(cls: Any, rows: Sequence[Mapping[str, Any]]) -> list[_Members]:
    names = wire_names_of(cls)
    return [
        {
            (py_name := names.column_to_py[column]): _stated(cls, py_name, stated)
            for column, stated in row.items()
        }
        for row in rows
    ]


def _stated_nodes(cls: Any, nodes: Sequence[Mapping[str, Any]]) -> list[_Members]:
    """The members each node of a graph states, a Value Object it omits being absent."""
    names = wire_names_of(cls)
    return [
        dict.fromkeys(names.vo_classes, _typed(None))
        | {
            (py_name := names.name_to_py[name]): _stated(cls, py_name, stated)
            for name, stated in node.items()
        }
        for node in nodes
    ]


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
    assert canonical_document(query, served) == when["objectQuery"]
    db = TracedDatabase(profile_run.port, served)

    roots = _delivered(db, query, when.get("stream"))

    cls = served_class(served, when["objectQuery"]["target"])
    stated = (
        _stated_rows(cls, then["rows"])
        if "rows" in then
        else _stated_nodes(cls, *then["graph"].values())
    )
    names = wire_names_of(cls)
    answered = [_answered(names, root, occurrences="graph" in then) for root in roots]
    if "orderBy" in when["objectQuery"]:
        assert answered == stated
    else:
        assert len(answered) == len(stated)
        assert all(answered.count(root) == stated.count(root) for root in stated), answered
    compare_stored_data_issues(
        stored_data_records(roots, engine.load_case_metamodel(case)), then.get("storedDataIssues")
    )
    assert db.observation.database_calls == case_format.database_calls(case, db.dialect_name)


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
    db = TracedDatabase(profile_run.port, served, clock_of(case))
    document = case_document(case)
    when = document["when"]

    copies = perform(case, db)

    if "scenario" in when:
        grade_scenario(case.case_id, db)
        for index, (source, copy) in copies.items():
            grade_edited_copy(source, copy, when["scenario"][index])
    else:
        assert db.observation.database_calls == case_format.database_calls(case, db.dialect_name)
    if document.get("grading") != "state":
        grade_write_binds(case.case_id, db.observation)
    grade_table_state(case, served, profile_run)
