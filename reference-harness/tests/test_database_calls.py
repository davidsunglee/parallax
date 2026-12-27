"""The Database Calls a case states, held to the statements it authors
(`m-case-format` *Database Call count consistency*), with no database."""

from __future__ import annotations

import copy
from pathlib import Path

import pytest

from reference_harness.case import Case, declared_database_calls, load_case
from reference_harness.case_assertions import CaseFailure
from reference_harness.case_runner import run_case
from scripted_provider import DatabaseRefused, RefusingProvider

_COMPATIBILITY = Path(__file__).resolve().parents[2] / "core" / "compatibility"

_BOTH = ("postgres", "mariadb")

# Each shape the rule covers, with the dialects the case authors SQL for and the
# statements a correct run presents on each.
_COUNTED = [
    pytest.param("m-value-object-081", _BOTH, 1, id="read"),
    pytest.param("m-db-error-008", _BOTH, 3, id="one-session-error"),
    pytest.param("m-db-error-004", _BOTH, 4, id="two-session-error"),
    pytest.param("m-temporal-write-066", ("postgres",), 4, id="two-session-error-of-one-dialect"),
    pytest.param("m-concurrency-034", _BOTH, 4, id="two-session-success"),
    pytest.param("m-db-error-013", _BOTH, 5, id="two-session-success-of-a-longer-step"),
    pytest.param("m-predicate-write-021", ("mariadb",), 2, id="two-session-success-of-one-dialect"),
]


def _case(case_id: str) -> Case:
    """The corpus case in a copy a test may edit."""
    path = next((_COMPATIBILITY / "cases").glob(f"{case_id}-*"))
    return copy.deepcopy(load_case(_COMPATIBILITY, path))


@pytest.mark.parametrize(("case_id", "dialects", "calls"), _COUNTED)
def test_a_count_of_the_authored_statements_reaches_the_database(
    case_id: str, dialects: tuple[str, ...], calls: int
) -> None:
    case = _case(case_id)
    assert declared_database_calls(case.raw) == calls
    for dialect in dialects:
        with pytest.raises(DatabaseRefused):
            run_case(case, RefusingProvider(dialect))


@pytest.mark.parametrize(("case_id", "dialects", "calls"), _COUNTED)
def test_another_count_is_refused_on_each_dialect_before_the_database(
    case_id: str, dialects: tuple[str, ...], calls: int
) -> None:
    case = _case(case_id)
    for wrong in (calls - 1, calls + 1):
        case.then["databaseCalls"] = wrong
        for dialect in dialects:
            with pytest.raises(
                CaseFailure,
                match=rf"authors {calls} golden statement\(s\) for {dialect} "
                rf"but databaseCalls is {wrong}\.",
            ):
                run_case(case, RefusingProvider(dialect))


@pytest.mark.parametrize(
    ("case_id", "dialects", "calls"), [case for case in _COUNTED if case.values[2] != 1]
)
def test_an_omitted_count_the_default_gets_wrong_is_refused(
    case_id: str, dialects: tuple[str, ...], calls: int
) -> None:
    case = _case(case_id)
    del case.then["databaseCalls"]
    for dialect in dialects:
        with pytest.raises(
            CaseFailure, match=rf"authors {calls} .* {dialect} but databaseCalls is 1\."
        ):
            run_case(case, RefusingProvider(dialect))


def test_an_omitted_count_is_one_for_a_shape_that_reaches_a_database() -> None:
    omitted = {"read": 1, "error": 1, "boundary": 1, "rejected": 0, "evolution": 0}
    for shape, calls in omitted.items():
        assert declared_database_calls({"shape": shape, "then": {}}) == calls
        assert declared_database_calls({"shape": shape}) == calls
        assert declared_database_calls({"shape": shape, "then": {"databaseCalls": 7}}) == 7
