from __future__ import annotations

import copy
import datetime as dt
from dataclasses import replace
from decimal import Decimal
from typing import Any

import pytest

from parallax.conformance import case_format
from parallax.conformance import view_scenario_runner as runner
from parallax.conformance.class_models import MODELS
from parallax.core.internal.base import INFINITY
from parallax.snapshot import connect
from tests._support.bindings import TEST_BINDING
from tests._support.case_corpus import case as corpus_case
from tests._support.corpus import case_document
from tests._support.db_port import Read, RefusingAdapter, ScriptedAdapter
from tests._support.root_ownership import own_root


@pytest.mark.parametrize(
    ("case_id", "forms"),
    [
        pytest.param("m-snapshot-read-009", ("typed", "wire"), id="an-access"),
        pytest.param("m-temporal-write-032", ("typed", "wire"), id="a-refused-edit"),
        pytest.param("m-temporal-write-031", ("typed",), id="an-accepted-edit"),
        pytest.param("m-temporal-write-039", ("typed",), id="an-accepted-edit-and-a-refused-one"),
    ],
)
def test_wire_performs_every_scenario_but_one_whose_edit_is_accepted(
    case_id: str, forms: tuple[str, ...]
) -> None:
    case = corpus_case(case_id)
    assert runner.runs(case)
    assert runner.forms(case) == forms


def test_a_scenario_the_harness_lane_grades_is_not_run_here() -> None:
    assert not runner.runs(corpus_case("m-snapshot-read-010"))


def _with_steps(case_id: str, steps: list[dict[str, Any]]) -> case_format.Case:
    case = corpus_case(case_id)
    document = copy.deepcopy(case_document(case))
    document["when"]["scenario"] = steps
    return replace(case, document=document)


_DELETION: dict[str, Any] = {"mutation": "delete", "entity": "parallax.compatibility.Order"}


@pytest.mark.parametrize(
    ("step", "message"),
    [
        ({"write": [_DELETION]}, "no step of this runner makes the write"),
        ({"action": "access", "on": 0, "path": "items"}, "left no view to act on"),
    ],
    ids=["another-write", "a-step-naming-itself"],
)
def test_a_step_the_runner_cannot_perform_is_refused(step: dict[str, Any], message: str) -> None:
    db = own_root(
        connect(RefusingAdapter(), MODELS["orders"], binding=TEST_BINDING)
    ).using_database_login()
    with pytest.raises(ValueError, match=message):
        runner.perform(_with_steps("m-snapshot-read-009", [step]), db, "wire", lambda: 0)


_POSITION_VIEW: Any = runner.TYPED_CALLS["m-temporal-write-031"][0]


@pytest.mark.parametrize(
    "calls",
    [(), (_POSITION_VIEW,), (_POSITION_VIEW, None), (None, {"value": 1})],
    ids=["no-call", "one-too-few", "no-assignments", "no-query"],
)
def test_a_typed_run_states_a_typed_call_for_every_step(
    calls: tuple[Any, ...], monkeypatch: pytest.MonkeyPatch
) -> None:
    monkeypatch.setattr(runner, "TYPED_CALLS", {"m-temporal-write-031": calls})
    db = own_root(
        connect(RefusingAdapter(), MODELS["position"], binding=TEST_BINDING)
    ).using_database_login()
    with pytest.raises(ValueError, match="no Typed call stated"):
        runner.perform(corpus_case("m-temporal-write-031"), db, "typed", lambda: 0)


def test_a_typed_run_never_makes_the_wire_write_a_case_states() -> None:
    db = own_root(
        connect(RefusingAdapter(), MODELS["orders"], binding=TEST_BINDING)
    ).using_database_login()
    with pytest.raises(ValueError, match="no Typed call stated"):
        runner.perform(corpus_case("m-snapshot-read-019"), db, "typed", lambda: 0)


def test_a_wire_run_refuses_an_accepted_edit() -> None:
    row = {
        "pos_id": 1,
        "acct_num": "A",
        "val": Decimal("100.00"),
        "from_z": dt.datetime(2024, 1, 1, tzinfo=dt.UTC),
        "thru_z": dt.datetime(2024, 6, 1, tzinfo=dt.UTC),
        "in_z": dt.datetime(2024, 4, 1, tzinfo=dt.UTC),
        "out_z": INFINITY,
    }
    db = own_root(
        connect(ScriptedAdapter(Read(rows=[row])), MODELS["position"], binding=TEST_BINDING)
    ).using_database_login()
    with pytest.raises(ValueError, match="no Wire call derives"):
        runner.perform(corpus_case("m-temporal-write-031"), db, "wire", lambda: 0)
