"""Scenarios over published views, run whole in each form that performs them.

``parallax.conformance.view_scenario_runner`` walks a case's own steps through the
shipped verbs, and this module holds what each step observed to what it states.
"""

from __future__ import annotations

import dataclasses
import datetime as dt
from collections.abc import Mapping
from decimal import Decimal
from pathlib import Path
from typing import Any, Final, cast

import pytest

from parallax.conformance import case_format
from parallax.conformance import view_scenario_runner as runner
from parallax.conformance.class_models import MODELS
from parallax.conformance.forms import FORMS, Form
from parallax.conformance.story_models import Order
from parallax.core import Entity, ObjectQuery, UnloadedRelationshipError
from parallax.core._execution import _keyed_writes
from parallax.core.internal.base import INFINITY, UsageError
from parallax.core.internal.db_port import MappingRow
from parallax.snapshot import WireChanges, WireEntity, WireTransactionView
from tests._support.api_trials import require_complete, trials
from tests._support.case_corpus import case as corpus_case
from tests._support.corpus import (
    case_document,
    compare_rows,
    instance_row,
    same_wire_value,
)
from tests._support.db_port import Read, ScriptedAdapter, Transact
from tests._support.query_probes import canonical_document
from tests.api._scenario_trace import (
    TracedDatabase,
    TracedUnit,
    grade_edited_copy,
    grade_executions,
    grade_requests,
    grade_stored_inserts,
    grade_write_binds,
    reset_for,
    wire_rows,
)

type _Step = Mapping[str, Any]
type _Walked = list[tuple[runner.StepObservation, int]]

_OBSERVATIONS: Mapping[str, type[runner.StepObservation]] = {
    "objectQuery": runner.Found,
    "write": runner.Inserted,
    "mutate": runner.Edited,
    "access": runner.Accessed,
}


def _steps(case: case_format.Case) -> list[_Step]:
    return cast("list[_Step]", case_document(case)["when"]["scenario"])


def _kind(step: _Step) -> str:
    return next((kind for kind in ("objectQuery", "write") if kind in step), step.get("action", ""))


def _included(steps: list[_Step], on: int) -> set[str]:
    """The relationships loaded in the view step ``on`` left, an edited copy's being its
    source's."""
    read = steps[on]
    if "on" in read:
        return _included(steps, read["on"])
    return {
        path["segments"][0]["rel"].rsplit(".", 1)[-1]
        for path in read["objectQuery"].get("includes", [])
    }


def _grade(case: case_format.Case, form: Form, walked: _Walked) -> None:
    """Hold every step ``walked`` observed to what ``case`` states of it."""
    steps = _steps(case)
    require_complete(
        case.case_id,
        [_OBSERVATIONS[_kind(step)] for step in steps],
        [type(observation) for observation, _ in walked],
    )
    for index, (step, (observation, calls)) in enumerate(zip(steps, walked, strict=True)):
        where = (case.case_id, form, index)
        assert calls == step["databaseCalls"], where
        if isinstance(observation, runner.Found):
            _grade_found(case, form, index, observation)
        elif isinstance(observation, runner.Edited):
            _grade_edited(case, form, index, observation)
        elif isinstance(observation, runner.Accessed):
            assert not {"expectRows", "expectGraph"} & step.keys(), where
            assert observation.loaded is (step["path"] in _included(steps, step["on"])), where


def _grade_found(case: case_format.Case, form: Form, index: int, observation: runner.Found) -> None:
    step = _steps(case)[index]
    if form == "typed":
        query = cast("ObjectQuery[Any, Any]", runner.TYPED_CALLS[case.case_id][index])
        served = MODELS[Path(case.model).stem]
        assert same_wire_value(canonical_document(query, served), step["objectQuery"]), case.case_id
        rows = [instance_row(node) for node in observation.snapshot.results()]
    else:
        rows = wire_rows(case, step, observation.snapshot)
    compare_rows(rows, step["expectRows"])


def _grade_edited(
    case: case_format.Case, form: Form, index: int, observation: runner.Edited
) -> None:
    step = _steps(case)[index]
    assert observation.refused == step.get("expectError"), step
    if form == "wire":
        assert observation.copy is None and "expectRows" not in step
        return
    call = cast("Mapping[str, Any]", runner.TYPED_CALLS[case.case_id][index])
    compare_rows([dict(call)], [step.get("set", {})])
    assert isinstance(observation.source, Entity) and observation.copy is not None
    grade_edited_copy(observation.source, observation.copy, step)


def _grade_handed(case: case_format.Case, db: TracedDatabase, walked: _Walked) -> None:
    """Hold each Typed amend ``db`` ran to the very copy derived from a view read under
    a ``temporal`` pin, which is the only one a write verb judges."""
    steps = _steps(case)
    derived = [
        observation.copy
        for step, (observation, _) in zip(steps, walked, strict=True)
        if isinstance(observation, runner.Edited)
        and "temporal" in cast("_Step", steps[step["on"]]).get("objectQuery", {})
    ]
    handed = [
        call.arguments[0]
        for entry in db.entries
        if isinstance(entry, TracedUnit)
        for call in entry.calls
        if call.verb == "amend"
    ]
    assert len(handed) == len(derived), (case.case_id, handed)
    for amended, copy in zip(handed, derived, strict=True):
        assert amended is copy, case.case_id


def _performed(case: case_format.Case, db: TracedDatabase, form: Form) -> _Walked:
    return runner.perform(case, db, form, lambda: db.observation.database_calls)


@pytest.mark.parametrize(
    ("case", "form"),
    trials(
        "test_view_scenario_run.py::test_a_scenario_over_published_views_runs_whole",
        lambda exercise: corpus_case(exercise.case_id),
        lambda exercise: exercise.form,
    ),
)
def test_a_scenario_over_published_views_runs_whole(
    case: case_format.Case, form: Form, profile_run: Any
) -> None:
    db = TracedDatabase(profile_run.port, reset_for(case, profile_run))

    walked = _performed(case, db, form)

    assert db.observation.database_calls == case_format.database_calls(case, db.dialect_name)
    grade_requests(case, db)
    grade_executions(case, db.observation)
    grade_write_binds(case.case_id, db.observation)
    _grade(case, form, walked)
    if form == "typed":
        _grade_handed(case, db, walked)
    grade_stored_inserts(case, db)


_ORDER_ROW: MappingRow = {
    "id": 1,
    "name": "Ada",
    "sku": "A-100",
    "qty": 5,
    "price": Decimal("10.50"),
    "active": True,
    "ordered_on": dt.date(2024, 1, 5),
}
_BALANCE_ROW: MappingRow = {
    "bal_id": 1,
    "acct_num": "A",
    "val": Decimal("100.00"),
    "in_z": dt.datetime(2024, 1, 1, tzinfo=dt.UTC),
    "out_z": dt.datetime(2024, 6, 1, tzinfo=dt.UTC),
}
_POSITION_ROW: MappingRow = {
    "pos_id": 1,
    "acct_num": "A",
    "val": Decimal("100.00"),
    "from_z": dt.datetime(2024, 1, 1, tzinfo=dt.UTC),
    "thru_z": dt.datetime(2024, 6, 1, tzinfo=dt.UTC),
    "in_z": dt.datetime(2024, 4, 1, tzinfo=dt.UTC),
    "out_z": INFINITY,
}
_SUPERSEDED_ROW: MappingRow = {
    **_POSITION_ROW,
    "val": Decimal("90.00"),
    "thru_z": INFINITY,
    "in_z": dt.datetime(2024, 1, 1, tzinfo=dt.UTC),
    "out_z": dt.datetime(2024, 4, 1, tzinfo=dt.UTC),
}
_ACCESSED: Final = "m-snapshot-read-009"
_EDITED: Final = "m-temporal-write-031"
_REFUSED: Final[Mapping[Form, str]] = {
    "typed": "m-temporal-write-032",
    "wire": "m-temporal-write-092",
}
_ROWS: Final[Mapping[str, MappingRow]] = {
    _ACCESSED: _ORDER_ROW,
    _EDITED: _POSITION_ROW,
    _REFUSED["typed"]: _SUPERSEDED_ROW,
    _REFUSED["wire"]: _BALANCE_ROW,
}


def _scripted(case_id: str, form: Form, **stored: object) -> _Walked:
    """What ``case_id`` observes over a script answering its one read with the row the
    case states, but for ``stored``."""
    case = corpus_case(case_id)
    return _performed(case, _scripted_database(case, **stored), form)


def _scripted_database(case: case_format.Case, **stored: object) -> TracedDatabase:
    read = Read(rows=[{**_ROWS[case.case_id], **stored}])
    return TracedDatabase(
        ScriptedAdapter(read if case.case_id == _ACCESSED else Transact(read)),
        MODELS[Path(case.model).stem],
    )


_SCRIPTED: Final = [
    (_ACCESSED, "wire"),
    *((_EDITED, form) for form in FORMS),
    *((case_id, form) for form, case_id in _REFUSED.items()),
]


@pytest.mark.parametrize(("case_id", "form"), _SCRIPTED)
def test_grading_takes_a_whole_run_and_refuses_a_partial_one(case_id: str, form: Form) -> None:
    walked = _scripted(case_id, form)

    _grade(corpus_case(case_id), form, walked)

    with pytest.raises(AssertionError, match="of the required"):
        _grade(corpus_case(case_id), form, walked[:-1])


@pytest.mark.parametrize(("case_id", "form"), _SCRIPTED)
def test_grading_refuses_a_step_that_cost_another_number_of_calls(case_id: str, form: Form) -> None:
    *before, (last, calls) = _scripted(case_id, form)

    with pytest.raises(AssertionError):
        _grade(corpus_case(case_id), form, [*before, (last, calls + 1)])


@pytest.mark.parametrize(
    ("case_id", "form", "stored"),
    [
        (_ACCESSED, "wire", {"name": "Grace"}),
        (_EDITED, "typed", {"val": Decimal("100.01")}),
        (_REFUSED["wire"], "wire", {"val": Decimal("100.01")}),
    ],
)
def test_grading_refuses_another_row(case_id: str, form: Form, stored: dict[str, object]) -> None:
    with pytest.raises(AssertionError, match="unmatched"):
        _grade(corpus_case(case_id), form, _scripted(case_id, form, **stored))


def test_grading_refuses_an_absent_relationship_that_answered() -> None:
    found, (_, calls) = _scripted(_ACCESSED, "wire")

    with pytest.raises(AssertionError):
        _grade(corpus_case(_ACCESSED), "wire", [found, (runner.Accessed(True), calls)])


@pytest.mark.parametrize("form", FORMS)
def test_grading_refuses_a_writable_view_whose_write_verb_refused_it(
    form: Form, monkeypatch: pytest.MonkeyPatch
) -> None:
    def refuse(*_: object) -> None:
        raise UsageError("transaction-time-pin-read-only", "every pin is refused")

    monkeypatch.setattr(_keyed_writes, "validate_source_pin", refuse)
    walked = _scripted(_EDITED, form)

    with pytest.raises(AssertionError):
        _grade(corpus_case(_EDITED), form, walked)


@pytest.mark.parametrize("form", FORMS)
@pytest.mark.parametrize("refused", [None, "write-value-not-stored"], ids=["accepted", "another"])
def test_grading_refuses_any_refusal_but_the_stated_one(form: Form, refused: str | None) -> None:
    found, (edited, calls) = _scripted(_REFUSED[form], form)
    assert isinstance(edited, runner.Edited)
    otherwise = dataclasses.replace(edited, refused=refused)

    with pytest.raises(AssertionError):
        _grade(corpus_case(_REFUSED[form]), form, [found, (otherwise, calls)])


def test_grading_refuses_a_mutation_that_derived_no_copy_or_another_value() -> None:
    found, (edited, calls) = _scripted(_EDITED, "typed")
    assert isinstance(edited, runner.Edited) and edited.copy is not None

    for copy in (edited.source, edited.copy.edit(value=Decimal("251.00")), None):
        otherwise = dataclasses.replace(edited, copy=cast("Entity | None", copy))
        with pytest.raises(AssertionError):
            _grade(corpus_case(_EDITED), "typed", [found, (otherwise, calls)])


def test_grading_refuses_an_amend_of_any_value_but_the_derived_copy() -> None:
    case = corpus_case(_EDITED)
    db = _scripted_database(case)
    found, (edited, calls) = _performed(case, db, "typed")
    _grade_handed(case, db, [found, (edited, calls)])
    assert isinstance(edited, runner.Edited) and edited.copy is not None

    for copy in (edited.source, edited.copy.edit()):
        otherwise = dataclasses.replace(edited, copy=copy)
        with pytest.raises(AssertionError):
            _grade_handed(case, db, [found, (otherwise, calls)])


def test_an_access_refused_at_another_relationship_is_not_the_one_its_step_names(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    def access(order: Order) -> object:
        return order.items

    find = runner.TYPED_CALLS[_ACCESSED][0]
    monkeypatch.setattr(runner, "TYPED_CALLS", {_ACCESSED: (find, access)})

    with pytest.raises(UnloadedRelationshipError):
        _scripted(_ACCESSED, "typed")


def _with_edits(case_id: str, *edits: dict[str, Any]) -> case_format.Case:
    """``case_id`` with ``edits`` in place of the steps after its read."""
    case = corpus_case(case_id)
    document = case_document(case)
    read = document["when"]["scenario"][0]
    scenario = {**document["when"], "scenario": [read, *edits]}
    return dataclasses.replace(case, document={**document, "when": scenario})


def _call(case_id: str, monkeypatch: pytest.MonkeyPatch, *assigned: dict[str, object]) -> None:
    """Have the Typed edits of ``case_id`` assign ``assigned``, one for each."""
    view = runner.TYPED_CALLS[case_id][0]
    monkeypatch.setattr(runner, "TYPED_CALLS", {case_id: (view, *assigned)})


def test_grading_holds_an_edited_copy_to_the_rows_its_step_states() -> None:
    read, edit = _steps(corpus_case(_EDITED))
    (stored,) = read["expectRows"]

    def stating(value: str) -> case_format.Case:
        return _with_edits(_EDITED, {**edit, "expectRows": [{**stored, "val": value}]})

    walked = _scripted(_EDITED, "typed")
    _grade(stating("250.00"), "typed", walked)
    with pytest.raises(AssertionError, match="unmatched"):
        _grade(stating("777.00"), "typed", walked)
    with pytest.raises(AssertionError):
        _grade(stating("250.00"), "wire", _scripted(_EDITED, "wire"))


def _without_set(case_id: str) -> case_format.Case:
    edit = dict(_steps(corpus_case(case_id))[1])
    del edit["set"]
    return _with_edits(case_id, edit)


@pytest.mark.parametrize("case_id", [_EDITED, _REFUSED["typed"]], ids=["accepted", "refused"])
def test_a_typed_edit_that_states_no_set_assigns_nothing(
    case_id: str, monkeypatch: pytest.MonkeyPatch
) -> None:
    case = _without_set(case_id)
    _call(case_id, monkeypatch, {"value": Decimal("250.00")})
    with pytest.raises(AssertionError):
        _grade(case, "typed", _performed(case, _scripted_database(case), "typed"))
    _call(case_id, monkeypatch, {})

    _grade(case, "typed", _performed(case, _scripted_database(case), "typed"))


@pytest.mark.parametrize("case_id", [_EDITED, _REFUSED["wire"]], ids=["accepted", "refused"])
def test_a_wire_edit_hands_its_verb_what_its_step_sets_or_nothing(
    case_id: str, monkeypatch: pytest.MonkeyPatch
) -> None:
    handed: list[WireChanges] = []
    amend = WireTransactionView.amend

    def record(tx: WireTransactionView, source: WireEntity, changes: WireChanges) -> None:
        handed.append(dict(changes))
        amend(tx, source, changes)

    monkeypatch.setattr(WireTransactionView, "amend", record)
    stated = corpus_case(case_id)
    assigned = dict(_steps(stated)[1]["set"])

    for case in (stated, _without_set(case_id)):
        _grade(case, "wire", _performed(case, _scripted_database(case), "wire"))

    assert handed == [assigned, {}]


def test_grading_refuses_a_run_of_a_case_that_labels_a_step() -> None:
    case = corpus_case(_EDITED)
    db = _scripted_database(case)
    _performed(case, db, "typed")
    grade_executions(case, db.observation)
    document = case_document(case)
    read, edit = document["when"]["scenario"]
    labelled = {**document["when"], "scenario": [{**read, "uow": "a"}, edit]}

    with pytest.raises(AssertionError, match="a step carries a uow"):
        grade_executions(
            dataclasses.replace(case, document={**document, "when": labelled}), db.observation
        )


def test_grading_takes_an_edit_of_a_refused_copy_that_stayed_in_memory(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    case_id = _REFUSED["typed"]
    edit = dict(_steps(corpus_case(case_id))[1])
    further = {"action": "mutate", "on": 1, "set": {"value": "251.00"}, "databaseCalls": 0}
    case = _with_edits(case_id, edit, further)
    _call(case_id, monkeypatch, {"value": Decimal("999.00")}, {"value": Decimal("251.00")})
    db = _scripted_database(case)

    walked = _performed(case, db, "typed")

    _grade(case, "typed", walked)
    grade_executions(case, db.observation)
    refusing = _with_edits(case_id, edit, {**further, "expectError": edit["expectError"]})
    with pytest.raises(AssertionError):
        _grade(refusing, "typed", walked)
