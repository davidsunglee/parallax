from __future__ import annotations

import copy
from dataclasses import replace
from typing import Any

import pytest

from parallax.conformance import case_format
from parallax.conformance import view_scenario_runner as runner
from parallax.conformance.class_models import MODELS
from parallax.snapshot import connect
from tests._support.bindings import TEST_BINDING
from tests._support.case_corpus import case as corpus_case
from tests._support.corpus import case_document
from tests._support.db_port import RefusingAdapter
from tests._support.root_ownership import own_root


@pytest.mark.parametrize(
    ("case_id", "forms"),
    [
        pytest.param("m-snapshot-read-009", ("typed", "wire"), id="an-access"),
        pytest.param("m-snapshot-read-015", ("typed",), id="an-access-to-an-edited-copy"),
        pytest.param("m-temporal-write-031", ("typed", "wire"), id="a-write-of-a-pinned-view"),
    ],
)
def test_wire_performs_every_scenario_but_one_that_derives_a_copy(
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


def test_a_typed_run_states_a_call_for_every_step() -> None:
    db = own_root(
        connect(RefusingAdapter(), MODELS["orders"], binding=TEST_BINDING)
    ).using_database_login()
    with pytest.raises(ValueError, match="argument"):
        runner.perform(_with_steps("m-snapshot-read-009", []), db, "typed", lambda: 0)
