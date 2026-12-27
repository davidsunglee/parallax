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

from parallax.conformance import case_format, engine
from parallax.conformance import view_scenario_runner as runner
from parallax.conformance._lanes import scenario as scenario_lane
from parallax.conformance._lifecycle_observation import LifecycleObservation
from parallax.conformance._mechanism.flat_rows import flat_rows
from parallax.conformance.class_models import MODELS
from parallax.conformance.forms import FORMS, Form
from parallax.core import Entity, ObjectQuery
from parallax.core.execution_lifecycle import OuterInvocation, TransactionInvocationStarted
from parallax.core.internal.db_port import MappingRow
from parallax.snapshot import ScopedDatabase, connect
from tests._support.api_trials import require_complete, trials
from tests._support.bindings import TEST_BINDING
from tests._support.case_corpus import case as corpus_case
from tests._support.corpus import (
    case_document,
    case_fixtures,
    compare_rows,
    instance_document,
    instance_row,
)
from tests._support.db_port import Read, ScriptedAdapter, Transact
from tests._support.query_probes import canonical_document
from tests._support.root_ownership import own_root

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


def _read_of(steps: list[_Step], step: _Step) -> _Step:
    """The read whose view ``step`` acts on, through the edits it is derived by."""
    source = steps[cast("int", step["on"])]
    return source if "objectQuery" in source else _read_of(steps, source)


def _included(read: _Step) -> set[str]:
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
    typed_calls = runner.TYPED_CALLS[case.case_id]
    for index, (step, (observation, calls), call) in enumerate(
        zip(steps, walked, typed_calls, strict=True)
    ):
        where = (case.case_id, form, index)
        assert calls == step["databaseCalls"], where
        if isinstance(observation, runner.Found):
            _grade_found(case, form, step, observation, call)
        elif isinstance(observation, runner.Edited):
            _grade_edited(form, step, observation, call)
        elif isinstance(observation, runner.Accessed):
            assert not {"expectRows", "expectGraph"} & step.keys(), where
            assert observation.loaded is (step["path"] in _included(_read_of(steps, step))), where


def _grade_found(
    case: case_format.Case,
    form: Form,
    step: _Step,
    observation: runner.Found,
    call: runner.TypedCall,
) -> None:
    if form == "typed":
        served = MODELS[Path(case.model).stem]
        query = cast("ObjectQuery[Any, Any]", call)
        assert canonical_document(query, served) == step["objectQuery"], case.case_id
        rows = [instance_row(node) for node in observation.snapshot.results()]
    else:
        model = engine.load_case_metamodel(case)
        rows = [
            dict(row)
            for row in flat_rows(
                model,
                scenario_lane.step_query(step, model),
                observation.snapshot.checked().results(),
                value_objects=True,
            )
        ]
    compare_rows(rows, step["expectRows"])


def _grade_edited(
    form: Form, step: _Step, observation: runner.Edited, call: runner.TypedCall
) -> None:
    assert observation.refused == step.get("expectError"), step
    if form == "wire":
        assert observation.copy is None
        return
    compare_rows([dict(cast("Mapping[str, Any]", call))], [step["set"]])
    assert isinstance(observation.source, Entity) and observation.copy is not None
    assert observation.copy is not observation.source
    compare_rows(
        [instance_document(observation.copy)],
        [{**instance_document(observation.source), **step["set"]}],
    )


def _grade_stored(case: case_format.Case, db: ScopedDatabase) -> None:
    """Read back every row the case's writes insert: what they state, and no other
    value."""
    for step in _steps(case):
        for mutation in step.get("write", []):
            row = mutation["row"]
            key = {"path": f"{mutation['entity']}.id", "value": row["id"]}
            stored = db.wire.find({"target": mutation["entity"], "predicate": {"eq": key}}).result()
            compare_rows(
                [{name: stored[name] for name in stored if stored[name] is not None}], [row]
            )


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
    profile_run.reset(engine.load_case_setup_metamodel(case), case_fixtures(case), TEST_BINDING)
    observed = LifecycleObservation()
    db = own_root(
        connect(
            profile_run.port,
            MODELS[Path(case.model).stem],
            lifecycle_provider=observed.provider,
            binding=TEST_BINDING,
        )
    ).using_database_login()

    walked = runner.perform(case, db, form, lambda: observed.database_calls)

    assert observed.database_calls == case_format.database_calls(
        case, profile_run.port.dialect.name
    )
    concurrency = {
        event.invocation.concurrency
        for execution in observed.roots
        for event in execution.events
        if isinstance(event, TransactionInvocationStarted)
        and isinstance(event.invocation, OuterInvocation)
    }
    writes = any(
        "write" in step or "temporal" in step.get("objectQuery", {}) for step in _steps(case)
    )
    assert concurrency == ({case_format.effective_options(case).concurrency} if writes else set())
    _grade(case, form, walked)
    _grade_stored(case, db)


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
_ACCESSED: Final = "m-snapshot-read-009"
_COPIED: Final = "m-snapshot-read-015"
_REFUSED: Final = "m-temporal-write-092"


def _scripted(case_id: str, form: Form, **stored: object) -> _Walked:
    """What ``case_id`` observes over a script answering its one read with the row the
    case states, but for ``stored``."""
    case = corpus_case(case_id)
    read = (
        Transact(Read(rows=[{**_BALANCE_ROW, **stored}]))
        if case_id == _REFUSED
        else Read(rows=[{**_ORDER_ROW, **stored}])
    )
    observed = LifecycleObservation()
    db = own_root(
        connect(
            ScriptedAdapter(read),
            MODELS[Path(case.model).stem],
            lifecycle_provider=observed.provider,
            binding=TEST_BINDING,
        )
    ).using_database_login()
    return runner.perform(case, db, form, lambda: observed.database_calls)


_SCRIPTED: Final = [
    (_ACCESSED, "typed"),
    (_ACCESSED, "wire"),
    (_COPIED, "typed"),
    (_REFUSED, "typed"),
    (_REFUSED, "wire"),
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
        (_ACCESSED, "typed", {"name": "Grace"}),
        (_ACCESSED, "wire", {"name": "Grace"}),
        (_REFUSED, "wire", {"val": Decimal("100.01")}),
    ],
)
def test_grading_refuses_another_row(case_id: str, form: Form, stored: dict[str, object]) -> None:
    with pytest.raises(AssertionError, match="unmatched"):
        _grade(corpus_case(case_id), form, _scripted(case_id, form, **stored))


@pytest.mark.parametrize("form", FORMS)
def test_grading_refuses_an_absent_relationship_that_answered(form: Form) -> None:
    found, (_, calls) = _scripted(_ACCESSED, form)

    with pytest.raises(AssertionError):
        _grade(corpus_case(_ACCESSED), form, [found, (runner.Accessed(True), calls)])


@pytest.mark.parametrize("form", FORMS)
@pytest.mark.parametrize("refused", [None, "write-value-not-stored"], ids=["accepted", "another"])
def test_grading_refuses_any_refusal_but_the_stated_one(form: Form, refused: str | None) -> None:
    found, (edited, calls) = _scripted(_REFUSED, form)
    assert isinstance(edited, runner.Edited)
    otherwise = dataclasses.replace(edited, refused=refused)

    with pytest.raises(AssertionError):
        _grade(corpus_case(_REFUSED), form, [found, (otherwise, calls)])


def test_grading_refuses_a_mutation_that_derived_no_copy_or_another_value() -> None:
    found, (edited, calls), accessed = _scripted(_COPIED, "typed")
    assert isinstance(edited, runner.Edited) and edited.copy is not None

    for copy in (edited.source, edited.copy.edit(name="Another")):
        otherwise = dataclasses.replace(edited, copy=cast("Entity", copy))
        with pytest.raises(AssertionError):
            _grade(corpus_case(_COPIED), "typed", [found, (otherwise, calls), accessed])
