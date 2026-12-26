"""The rules a boundary's Database Call count keeps with its outcome, which no
schema can state (`m-case-format` *Boundary cases*)."""

from __future__ import annotations

import copy
from pathlib import Path
from typing import Any

import pytest

from reference_harness.boundary_calls_validate import boundary_call_problems
from reference_harness.case import Case, load_case
from reference_harness.case_assertions import CaseFailure
from reference_harness.case_runner import run_case
from reference_harness.corpus_yaml import read_corpus_yaml
from reference_harness.execution_validate import validate_execution
from reference_harness.schema_validate import validate_tree

_CORE = Path(__file__).resolve().parents[2] / "core"
_COMPATIBILITY = _CORE / "compatibility"
_KEYED = next((_COMPATIBILITY / "cases").glob("m-unit-work-036-*"))


def _authored(case_id: str) -> dict[str, Any]:
    return read_corpus_yaml(next((_COMPATIBILITY / "cases").glob(f"{case_id}-*")))


def _problems(case_id: str, *, counted: bool = True, **then: Any) -> list[str]:
    """The problems of the corpus case with *then* over the members it states,
    less its count unless *counted*."""
    case = _authored(case_id)
    if not counted:
        del case["then"]["databaseCalls"]
    case["then"].update(then)
    return list(boundary_call_problems(case))


def _on_both(outcome: str) -> dict[str, str]:
    return {"postgres": outcome, "mariadb": outcome}


@pytest.mark.parametrize("case_id", ["m-auto-retry-001", "m-execution-005", "m-unit-work-036"])
def test_a_count_that_keeps_to_its_outcome_is_no_problem(case_id: str) -> None:
    assert _problems(case_id) == []


def test_one_count_answers_for_every_dialect_an_outcome_names() -> None:
    assert _problems("m-auto-retry-001", outcome=_on_both("committed")) == []
    assert _problems("m-execution-005", outcome=_on_both("boundary-failed")) == []


def test_an_omitted_count_is_the_one_call_an_opened_boundary_may_cost() -> None:
    assert _problems("m-execution-authority-001", counted=False) == []
    keyed = _on_both("committed")
    assert _problems("m-execution-authority-001", counted=False, outcome=keyed) == []


@pytest.mark.parametrize(
    ("case_id", "then", "counted", "named"),
    [
        (
            "m-unit-work-036",
            {"databaseCalls": {"postgres": 2}},
            ["postgres"],
            ["mariadb", "postgres"],
        ),
        (
            "m-unit-work-036",
            {"databaseCalls": {"mariadb": 0}},
            ["mariadb"],
            ["mariadb", "postgres"],
        ),
        (
            "m-unit-work-036",
            {"outcome": {"postgres": "committed"}},
            ["mariadb", "postgres"],
            ["postgres"],
        ),
        (
            "m-auto-retry-001",
            {"databaseCalls": {"postgres": 4, "mariadb": 4}},
            ["mariadb", "postgres"],
            [],
        ),
    ],
    ids=["omits-the-unopened", "omits-the-opened", "names-another", "outcome-names-none"],
)
def test_a_keyed_count_names_exactly_the_dialects_its_outcome_names(
    case_id: str, then: dict[str, Any], counted: list[str], named: list[str]
) -> None:
    (problem,) = _problems(case_id, **then)
    assert problem.startswith(
        f"then.databaseCalls names the dialects {counted}, but then.outcome names {named};"
    )


def test_a_dialect_that_fails_to_open_costs_nothing() -> None:
    (problem,) = _problems("m-unit-work-036", databaseCalls={"postgres": 2, "mariadb": 1})
    assert "is 1 on mariadb" in problem
    for (problem,) in (
        _problems("m-unit-work-036", databaseCalls=2),
        _problems("m-unit-work-036", counted=False),
    ):
        assert "on mariadb" in problem
    for (problem,) in (
        _problems("m-execution-005", databaseCalls=2),
        _problems("m-execution-005", counted=False),
    ):
        assert problem.endswith("costs 0")


def test_a_dialect_that_opens_costs_at_least_one_call() -> None:
    (problem,) = _problems("m-unit-work-036", databaseCalls={"postgres": 0, "mariadb": 0})
    assert "is 0 on postgres" in problem
    (problem,) = _problems("m-unit-work-004", databaseCalls=0)
    assert problem.endswith("costs at least 1")


def test_another_shape_is_not_held_to_an_outcome() -> None:
    assert _problems("m-database-binding-001") == []


def _miscounted() -> Case:
    case = copy.deepcopy(load_case(_COMPATIBILITY, _KEYED))
    case.then["databaseCalls"]["mariadb"] = 1
    return case


def test_the_runner_refuses_a_miscounted_boundary() -> None:
    run_case(load_case(_COMPATIBILITY, _KEYED), None)
    with pytest.raises(CaseFailure, match="is 1 on mariadb"):
        run_case(_miscounted(), None)


def test_the_validation_stage_reports_a_miscounted_boundary(tmp_path: Path) -> None:
    compatibility = tmp_path / "core" / "compatibility"
    (compatibility / "cases").mkdir(parents=True)
    (compatibility / "models").symlink_to(_COMPATIBILITY / "models")
    (compatibility / "fixtures").symlink_to(_COMPATIBILITY / "fixtures")
    (tmp_path / "core" / "schemas").symlink_to(_CORE / "schemas")
    authored = _KEYED.read_text(encoding="utf-8")
    assert authored.count("mariadb: 0") == 1
    (compatibility / "cases" / _KEYED.name).write_text(
        authored.replace("mariadb: 0", "mariadb: 1"), encoding="utf-8"
    )
    reported = [problem for problem in validate_tree(compatibility) if "databaseCalls" in problem]
    assert len(reported) == 1
    assert reported[0].startswith(f"case {_KEYED.name}: then.databaseCalls is 1 on mariadb")


def test_a_count_keyed_by_dialect_is_no_one_number() -> None:
    with pytest.raises(ValueError, match="keyed by dialect"):
        _ = load_case(_COMPATIBILITY, _KEYED).database_calls


def test_a_lifecycle_agrees_with_the_count_of_every_dialect() -> None:
    case = _authored("m-auto-retry-015")
    assert case["then"]["databaseCalls"] == 2
    case["then"]["outcome"] = _on_both("committed")
    case["then"]["databaseCalls"] = {"postgres": 2, "mariadb": 2}
    assert list(boundary_call_problems(case)) == []
    assert validate_execution(case) == []
    case["then"]["databaseCalls"] = {"postgres": 2, "mariadb": 3}
    (problem,) = validate_execution(case)
    assert "declares databaseCalls 3 on mariadb" in problem
