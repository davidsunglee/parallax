from __future__ import annotations

import copy
import datetime as dt
from dataclasses import replace
from decimal import Decimal
from typing import Any, cast

import pytest

from parallax.conformance import case_format
from parallax.conformance import view_scenario_runner as runner
from parallax.conformance.class_models import MODELS
from parallax.conformance.forms import FORMS, Form
from parallax.core.internal.base import INFINITY
from parallax.snapshot import connect
from tests._support.bindings import TEST_BINDING
from tests._support.case_corpus import case as corpus_case
from tests._support.corpus import case_document
from tests._support.db_port import Read, RefusingAdapter, ScriptedAdapter, Transact
from tests._support.root_ownership import own_root


@pytest.mark.parametrize(
    ("case_id", "forms"),
    [
        pytest.param("m-snapshot-read-009", ("typed", "wire"), id="an-access"),
        pytest.param("m-temporal-write-031", ("typed", "wire"), id="an-edit-of-a-writable-view"),
        pytest.param("m-temporal-write-032", ("typed", "wire"), id="an-edit-of-a-read-only-view"),
        pytest.param("m-temporal-write-039", ("typed", "wire"), id="an-edit-of-each"),
        pytest.param("m-snapshot-read-015", ("typed",), id="an-edit-of-an-unpinned-view"),
    ],
)
def test_wire_performs_every_scenario_but_one_that_edits_an_unpinned_view(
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


_FIRST_EDIT: dict[str, Any] = {"action": "mutate", "on": 0, "set": {"value": "250.00"}}
_SECOND_EDIT: dict[str, Any] = {"action": "mutate", "on": 1, "set": {"value": "251.00"}}


_WRITABLE = "m-temporal-write-031"


def _pinned(*steps: dict[str, Any], **pins: str) -> list[str | None]:
    """The refusal each of ``steps`` met in Wire over the read of a writable view, answered
    with one row, at the ``pins`` stated."""
    read = copy.deepcopy(case_document(corpus_case(_WRITABLE))["when"]["scenario"][0])
    for axis, at in pins.items():
        read["objectQuery"]["temporal"][axis.replace("_", "-")] = {"asOf": at}
    row = {
        "pos_id": 1,
        "acct_num": "A",
        "val": Decimal("100.00"),
        "from_z": dt.datetime(2024, 1, 1, tzinfo=dt.UTC),
        "thru_z": INFINITY,
        "in_z": dt.datetime(2024, 1, 1, tzinfo=dt.UTC),
        "out_z": INFINITY,
    }
    db = own_root(
        connect(
            ScriptedAdapter(Transact(Read(rows=[row]))), MODELS["position"], binding=TEST_BINDING
        )
    ).using_database_login()
    walked = runner.perform(_with_steps(_WRITABLE, [read, *steps]), db, "wire", lambda: 0)
    edits = [observation for observation, _ in walked[1:]]
    assert all(isinstance(edit, runner.Edited) for edit in edits)
    return [cast("runner.Edited", edit).refused for edit in edits]


@pytest.mark.parametrize(
    "steps",
    [
        [_FIRST_EDIT | {"expectRows": [{"pos_id": 1}]}],
        [_FIRST_EDIT, {"action": "access", "on": 1, "path": "lines"}],
        [{"action": "access", "on": 0, "path": "lines"}, _SECOND_EDIT],
    ],
    ids=["its-rows-are-stated", "an-access-names-it", "of-an-accessed-object"],
)
def test_wire_performs_no_edit_that_owes_its_copy(steps: list[dict[str, Any]]) -> None:
    read = case_document(corpus_case(_WRITABLE))["when"]["scenario"][0]
    assert runner.forms(_with_steps(_WRITABLE, [read, *steps])) == ("typed",)
    with pytest.raises(ValueError, match="no Wire call derives"):
        _pinned(*steps)


@pytest.mark.parametrize("form", FORMS)
def test_a_labelled_group_is_refused(form: Form) -> None:
    read, edit = case_document(corpus_case(_WRITABLE))["when"]["scenario"]
    labelled = _with_steps(_WRITABLE, [read | {"uow": "a"}, edit])
    db = own_root(
        connect(RefusingAdapter(), MODELS["position"], binding=TEST_BINDING)
    ).using_database_login()
    with pytest.raises(ValueError, match="m-temporal-write-031: a step carries a uow"):
        runner.perform(labelled, db, form, lambda: 0)


@pytest.mark.parametrize(
    ("pins", "refused"),
    [
        ({}, None),
        ({"valid_time": "latest"}, "write-instruction-invalid"),
        (
            {"transaction_time": "2024-04-01T00:00:00.000000Z"},
            "transaction-time-pin-read-only",
        ),
    ],
    ids=["finite-valid-time", "latest-on-every-axis", "finite-on-every-axis"],
)
def test_the_verb_judges_every_pin_whatever_the_step_states(
    pins: dict[str, str], refused: str | None
) -> None:
    assert _pinned(_FIRST_EDIT, **pins) == [refused]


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


def test_a_wire_run_refuses_to_edit_an_unpinned_view() -> None:
    db = own_root(
        connect(RefusingAdapter(), MODELS["orders"], binding=TEST_BINDING)
    ).using_database_login()
    with pytest.raises(ValueError, match="no Wire call derives"):
        runner.perform(corpus_case("m-snapshot-read-015"), db, "wire", lambda: 0)
