"""The Database Calls a case states, held to the statements it authors
(`m-case-format` *Database Call count consistency*), with no database."""

from __future__ import annotations

import copy
import re
from pathlib import Path

import pytest

from reference_harness.case import Case, declared_database_calls, discover_cases, load_case
from reference_harness.case_assertions import CaseFailure, Grading
from reference_harness.case_runner import run_case
from reference_harness.providers.postgres import PostgresProvider
from scripted_provider import Affected, DatabaseRefused, RefusingProvider, ScriptedProvider

_COMPATIBILITY = Path(__file__).resolve().parents[2] / "core" / "compatibility"

_BOTH = ("postgres", "mariadb")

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
    path = next((_COMPATIBILITY / "cases").glob(f"{case_id}-*"))
    return copy.deepcopy(load_case(_COMPATIBILITY, path))


def _cases_never_performed(shape: str) -> list[Case]:
    return [
        case
        for case in discover_cases(_COMPATIBILITY)
        if case.lane == "api-conformance" and case.shape == shape
    ]


@pytest.mark.parametrize(("case_id", "dialects", "calls"), _COUNTED)
def test_a_count_of_the_authored_statements_reaches_the_database(
    case_id: str, dialects: tuple[str, ...], calls: int
) -> None:
    case = _case(case_id)
    assert declared_database_calls(case.raw) == calls
    for dialect in dialects:
        with pytest.raises(DatabaseRefused):
            run_case(case, RefusingProvider(dialect))


def _refusal(dialects: tuple[str, ...], calls: int, stated: int) -> str:
    authored = " and ".join(f"{calls} golden statement(s) for {dialect}" for dialect in dialects)
    return re.escape(f"the case authors {authored} but databaseCalls is {stated}.")


def _assert_refused_wherever_it_runs(case: Case, refusal: str) -> None:
    case.raw["lane"] = "harness"
    for dialect in _BOTH:
        with pytest.raises(CaseFailure, match=refusal):
            run_case(case, RefusingProvider(dialect))
    case.raw["lane"] = "api-conformance"
    with pytest.raises(CaseFailure, match=refusal):
        run_case(case, None)


@pytest.mark.parametrize(("case_id", "dialects", "calls"), _COUNTED)
def test_another_count_is_refused_wherever_the_case_runs(
    case_id: str, dialects: tuple[str, ...], calls: int
) -> None:
    for wrong in (calls - 1, calls + 1):
        case = _case(case_id)
        case.then["databaseCalls"] = wrong
        _assert_refused_wherever_it_runs(case, _refusal(dialects, calls, wrong))


@pytest.mark.parametrize(
    ("case_id", "dialects", "calls"), [case for case in _COUNTED if case.values[2] != 1]
)
def test_an_omitted_count_the_default_gets_wrong_is_refused(
    case_id: str, dialects: tuple[str, ...], calls: int
) -> None:
    case = _case(case_id)
    del case.then["databaseCalls"]
    _assert_refused_wherever_it_runs(case, _refusal(dialects, calls, 1))


@pytest.mark.parametrize(("case_id", "dialects", "calls"), _COUNTED)
def test_a_count_of_the_authored_statements_holds_on_the_lane_the_harness_never_performs(
    case_id: str, dialects: tuple[str, ...], calls: int
) -> None:
    case = _case(case_id)
    case.raw["lane"] = "api-conformance"
    assert run_case(case, None) is Grading.STRUCTURAL


def test_a_count_that_holds_on_one_dialect_alone_is_refused_on_that_one_too() -> None:
    case = _case("m-concurrency-034")
    assert case.concurrency is not None
    del case.concurrency["rounds"][0]["A"]["statements"][0]["sql"]["mariadb"]
    with pytest.raises(CaseFailure, match=_refusal(("mariadb",), 3, 4)):
        run_case(case, RefusingProvider("postgres"))


def test_a_read_the_harness_never_performs_is_held_to_its_count() -> None:
    reads = _cases_never_performed("read")
    assert reads
    for read in reads:
        assert run_case(read, None) is Grading.STRUCTURAL
        case = copy.deepcopy(read)
        wrong = read.database_calls + 1
        case.then["databaseCalls"] = wrong
        with pytest.raises(CaseFailure, match=rf"but databaseCalls is {wrong}\."):
            run_case(case, None)


def test_an_edit_of_a_constructed_source_states_that_it_costs_nothing() -> None:
    edits = [
        case
        for case in _cases_never_performed("edit")
        if case.edit_source["origin"] == "constructed"
    ]
    assert edits
    for edit in edits:
        assert run_case(edit, None) is Grading.STRUCTURAL
        for wrong in (None, 1, 2):
            case = copy.deepcopy(edit)
            del case.then["databaseCalls"]
            if wrong is not None:
                case.then["databaseCalls"] = wrong
            stated = _refusal(("any dialect",), 0, wrong or 1)
            with pytest.raises(CaseFailure, match=stated):
                run_case(case, None)


def test_what_the_read_of_an_edited_source_costs_is_left_to_a_run() -> None:
    case = _case("m-edit-005")
    for calls in (1, 2):
        case.then["databaseCalls"] = calls
        assert run_case(case, None) is Grading.STRUCTURAL


def _steps_refusal(steps: int, stated: int) -> str:
    return rf"authors {steps} Database Call\(s\) across its steps but databaseCalls is {stated}\."


def test_a_scenario_the_harness_never_performs_is_held_to_the_sum_of_its_steps() -> None:
    scenarios = [
        scenario for scenario in _cases_never_performed("scenario") if not scenario.state_graded
    ]
    assert scenarios
    for scenario in scenarios:
        calls = scenario.database_calls
        assert run_case(scenario, None) is Grading.STRUCTURAL
        case = copy.deepcopy(scenario)
        case.raw.setdefault("then", {})["databaseCalls"] = calls + 1
        with pytest.raises(CaseFailure, match=_steps_refusal(calls, calls + 1)):
            run_case(case, None)
        case.scenario[-1]["databaseCalls"] += 1
        assert run_case(case, None) is Grading.STRUCTURAL


@pytest.mark.parametrize("omitted", [False, True], ids=["stated", "omitted"])
def test_another_total_than_a_scenarios_steps_is_refused_wherever_it_runs(omitted: bool) -> None:
    case = _case("m-unit-work-005")
    calls = case.database_calls
    if omitted:
        del case.then["databaseCalls"]
    else:
        case.then["databaseCalls"] = calls + 1
    _assert_refused_wherever_it_runs(case, _steps_refusal(calls, 1 if omitted else calls + 1))


def test_an_omitted_total_is_refused_of_a_scenario_whose_steps_cost_nothing() -> None:
    case = _case("m-unit-work-019")
    del case.then["databaseCalls"]
    with pytest.raises(CaseFailure, match=_steps_refusal(0, 1)):
        run_case(case, None)


def test_a_state_graded_scenario_grades_no_count_on_either_lane() -> None:
    case = _case("m-concurrency-030")
    assert case.state_graded
    case.then["databaseCalls"] = 7
    case.raw["lane"] = "harness"
    for dialect in _BOTH:
        with pytest.raises(DatabaseRefused):
            run_case(case, RefusingProvider(dialect))
    case.raw["lane"] = "api-conformance"
    assert run_case(case, None) is Grading.STRUCTURAL


def test_an_omitted_count_the_default_gets_wrong_is_refused_of_a_read_never_performed() -> None:
    case = _case("m-relationship-001")
    assert case.then.pop("databaseCalls") == 2
    with pytest.raises(CaseFailure, match=r"authors 2 .* but databaseCalls is 1\."):
        run_case(case, None)


def test_an_omitted_count_is_one_for_a_shape_that_reaches_a_database() -> None:
    omitted = {"read": 1, "error": 1, "boundary": 1, "edit": 1, "rejected": 0, "evolution": 0}
    for shape, calls in omitted.items():
        assert declared_database_calls({"shape": shape, "then": {}}) == calls
        assert declared_database_calls({"shape": shape}) == calls
        assert declared_database_calls({"shape": shape, "then": {"databaseCalls": 7}}) == 7


class _NativeError(Exception):
    def __init__(self, sqlstate: str) -> None:
        super().__init__(sqlstate)
        self.sqlstate = sqlstate


class _ClassifyingProvider(ScriptedProvider):
    _postgres = PostgresProvider.__new__(PostgresProvider)

    def classify_error(self, exc: Exception) -> str:
        return self._postgres.classify_error(exc)

    def native_error_code(self, exc: Exception) -> str | int | None:
        return self._postgres.native_error_code(exc)


def _with_a_longer_trigger(case_id: str) -> Case:
    case = _case(case_id)
    owner = case.then if case.concurrency is None else case.concurrency["rounds"][-1]["B"]
    owner["statements"].append(copy.deepcopy(owner["statements"][-1]))
    case.then["databaseCalls"] = 3
    return case


@pytest.mark.parametrize(
    ("case_id", "sqlstate", "refusal"),
    [
        ("m-db-error-001", "23505", r"statement\[1\] raised before the trigger"),
        (
            "m-db-error-006",
            "55P03",
            r"/concurrency/rounds/1/B raised .* before its last statement, "
            r"leaving 1 that databaseCalls counts unpresented",
        ),
    ],
    ids=["one-session", "two-session"],
)
def test_an_error_that_leaves_a_counted_statement_unpresented_fails_the_case(
    case_id: str, sqlstate: str, refusal: str
) -> None:
    case = _with_a_longer_trigger(case_id)
    error = _NativeError(sqlstate)
    with _ClassifyingProvider([Affected(), Affected(), error]) as provider:
        assert run_case(case, provider) is Grading.EXECUTED
    with (
        _ClassifyingProvider([Affected(), error]) as provider,
        pytest.raises(CaseFailure, match=refusal),
    ):
        run_case(case, provider)
