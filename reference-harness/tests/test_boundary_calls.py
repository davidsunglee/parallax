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
_OUTCOMES = {"postgres": "committed", "mariadb": "connection-refused"}


def _problems(outcome: Any, **calls: Any) -> list[str]:
    then = {"outcome": outcome, **calls}
    return list(boundary_call_problems({**read_corpus_yaml(_KEYED), "then": then}))


@pytest.mark.parametrize(
    ("outcome", "calls"),
    [
        ("committed", {"databaseCalls": 2}),
        ("committed", {}),
        ("boundary-failed", {"databaseCalls": 0}),
        ("connection-refused", {"databaseCalls": 0}),
        (_OUTCOMES, {"databaseCalls": {"mariadb": 0, "postgres": 2}}),
        ({"postgres": "committed", "mariadb": "aborted"}, {"databaseCalls": 2}),
        ({"postgres": "committed", "mariadb": "aborted"}, {}),
        ({"postgres": "boundary-failed"}, {"databaseCalls": 0}),
    ],
)
def test_a_count_that_keeps_to_its_outcome_is_no_problem(
    outcome: Any, calls: dict[str, Any]
) -> None:
    assert _problems(outcome, **calls) == []


@pytest.mark.parametrize(
    ("outcome", "counts", "named"),
    [
        (_OUTCOMES, {"postgres": 2}, "['mariadb', 'postgres']"),
        (_OUTCOMES, {"mariadb": 0}, "['mariadb', 'postgres']"),
        ({"postgres": "committed"}, {"postgres": 2, "mariadb": 0}, "['postgres']"),
        ("committed", {"postgres": 2, "mariadb": 2}, "[]"),
    ],
    ids=["omits-the-unopened", "omits-the-opened", "names-another", "outcome-names-none"],
)
def test_a_keyed_count_names_exactly_the_dialects_its_outcome_names(
    outcome: Any, counts: dict[str, int], named: str
) -> None:
    (problem,) = _problems(outcome, databaseCalls=counts)
    assert problem.startswith(
        f"then.databaseCalls names the dialects {sorted(counts)}, but then.outcome names {named};"
    )


@pytest.mark.parametrize("unopened", ["boundary-failed", "connection-refused"])
def test_a_dialect_that_fails_to_open_costs_nothing(unopened: str) -> None:
    outcomes = {"postgres": "committed", "mariadb": unopened}
    (problem,) = _problems(outcomes, databaseCalls={"postgres": 2, "mariadb": 1})
    assert "is 1 on mariadb" in problem
    for everywhere in ({"databaseCalls": 2}, {}):
        (problem,) = _problems(outcomes, **everywhere)
        assert "on mariadb" in problem
        (problem,) = _problems(unopened, **everywhere)
        assert problem.endswith("costs 0")


def test_a_dialect_that_opens_costs_at_least_one_call() -> None:
    (problem,) = _problems(_OUTCOMES, databaseCalls={"postgres": 0, "mariadb": 0})
    assert "is 0 on postgres" in problem
    (problem,) = _problems("aborted", databaseCalls=0)
    assert problem.endswith("costs at least 1")


def test_another_shape_is_not_held_to_an_outcome() -> None:
    rejected = next((_COMPATIBILITY / "cases").glob("m-database-binding-001-*"))
    assert list(boundary_call_problems(read_corpus_yaml(rejected))) == []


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
    case = read_corpus_yaml(next((_COMPATIBILITY / "cases").glob("m-auto-retry-015-*")))
    assert case["then"]["databaseCalls"] == 2
    case["then"]["outcome"] = {"postgres": "committed", "mariadb": "committed"}
    case["then"]["databaseCalls"] = {"postgres": 2, "mariadb": 2}
    assert list(boundary_call_problems(case)) == []
    assert validate_execution(case) == []
    case["then"]["databaseCalls"] = {"postgres": 2, "mariadb": 3}
    (problem,) = validate_execution(case)
    assert "declares databaseCalls 3 on mariadb" in problem
