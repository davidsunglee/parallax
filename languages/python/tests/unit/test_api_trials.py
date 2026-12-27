from __future__ import annotations

from typing import Any, cast

import pytest

from parallax.conformance.api_suite import Exercise
from tests._support import api_trials
from tests._support.api_trials import (
    disconnections,
    exercises,
    refuse_disconnections,
    refuse_uncollected,
    refuse_ungraded,
    require_complete,
    trials,
)
from tests._support.database_availability import DatabaseUnavailable

_READ = Exercise("m-predicate-901", "typed", ("test_a.py::test_read", "test_b.py::test_twin"))
_WRITE = Exercise("m-predicate-902", "wire", ("test_a.py::test_write",))


def test_every_registered_pair_and_mark_agree() -> None:
    collected = [
        ("test_read", "m-predicate-901", "typed"),
        ("test_write", "m-predicate-902", "wire"),
    ]
    assert disconnections("test_a.py", collected, [_READ, _WRITE], [_READ, _WRITE]) == []


def test_a_registered_driver_no_test_connects_is_named() -> None:
    assert disconnections(
        "test_a.py", [("test_read", "m-predicate-901", "typed")], [_READ, _WRITE], [_READ, _WRITE]
    ) == [
        "test_a.py::test_write is registered to grade m-predicate-902 wire "
        "and no collected test does"
    ]


def test_a_mark_under_another_test_or_form_is_no_connection() -> None:
    assert disconnections(
        "test_a.py",
        [("test_other", "m-predicate-901", "typed"), ("test_write", "m-predicate-902", "typed")],
        [_READ, _WRITE],
        [],
    ) == [
        "test_a.py::test_other grades m-predicate-901 typed, "
        "a pair registered under no such driver",
        "test_a.py::test_write grades m-predicate-902 typed, "
        "a pair registered under no such driver",
    ]


def test_one_driver_grades_a_pair_in_one_test() -> None:
    mark = ("test_read", "m-predicate-901", "typed")
    assert disconnections("test_a.py", [mark, mark], [_READ], [_READ]) == [
        "test_a.py::test_read grades m-predicate-901 typed in 2 tests"
    ]


def test_a_pair_this_process_cannot_serve_needs_no_test_and_may_keep_one() -> None:
    assert disconnections("test_a.py", [], [_READ], []) == []
    assert (
        disconnections("test_a.py", [("test_read", "m-predicate-901", "typed")], [_READ], []) == []
    )


def test_a_module_missing_a_registered_test_fails_to_collect(
    request: pytest.FixtureRequest, monkeypatch: pytest.MonkeyPatch
) -> None:
    module = cast("pytest.Item", request.node).getparent(pytest.Module)
    assert module is not None
    absent = Exercise("m-predicate-901", "typed", (f"{module.path.name}::test_absent",))
    monkeypatch.setattr(api_trials, "_registered", lambda: (absent,))
    monkeypatch.setattr(api_trials, "_active", lambda: (absent,))
    report = pytest.CollectReport(module.nodeid, "passed", None, [request.node])

    refuse_disconnections(module, report)

    assert report.failed
    assert report.longrepr == (
        f"{module.path.name}::test_absent is registered to grade m-predicate-901 typed "
        "and no collected test does"
    )
    assert report.result == []

    skipped = pytest.CollectReport(module.nodeid, "skipped", None, [])
    refuse_disconnections(module, skipped)
    assert skipped.failed


@exercises("m-predicate-901")
def test_a_module_grading_a_pair_without_the_live_database_fails_to_collect(
    request: pytest.FixtureRequest, monkeypatch: pytest.MonkeyPatch
) -> None:
    item = cast("pytest.Function", request.node)
    module = item.getparent(pytest.Module)
    assert module is not None
    driver = f"{module.path.name}::{item.originalname}"
    pair = Exercise("m-predicate-901", "typed", (driver,))
    monkeypatch.setattr(api_trials, "_registered", lambda: (pair,))
    monkeypatch.setattr(api_trials, "_active", lambda: (pair,))
    scripted = pytest.CollectReport(module.nodeid, "passed", None, [item])

    refuse_disconnections(module, scripted)

    assert scripted.failed
    assert scripted.longrepr == f"{driver} grades a pair without requesting `profile_run`"

    monkeypatch.setattr(item, "fixturenames", [*item.fixturenames, "profile_run"])
    live = pytest.CollectReport(module.nodeid, "passed", None, [item])
    refuse_disconnections(module, live)
    assert live.passed


def test_a_registered_module_its_directory_does_not_yield_fails_to_collect(
    request: pytest.FixtureRequest, monkeypatch: pytest.MonkeyPatch
) -> None:
    module = cast("pytest.Item", request.node).getparent(pytest.Module)
    assert module is not None
    directory = module.getparent(pytest.Directory)
    assert directory is not None
    present = Exercise("m-predicate-901", "typed", (f"{module.path.name}::test_read",))
    monkeypatch.setattr(api_trials, "_registered", lambda: (present, _WRITE))
    report = pytest.CollectReport(directory.nodeid, "passed", None, [module])

    refuse_uncollected(directory, report)

    assert report.failed
    assert report.longrepr == "test_a.py is registered to grade cases and is not collected"

    monkeypatch.setattr(api_trials, "_registered", lambda: (present,))
    whole = pytest.CollectReport(directory.nodeid, "passed", None, [module])
    refuse_uncollected(directory, whole)
    assert whole.passed


def _skipped(
    item: pytest.Item, error: BaseException, wasxfail: str | None = None
) -> pytest.TestReport:
    """What ``item``'s report becomes once ``error`` has skipped it."""

    def stop() -> None:
        raise error

    report = pytest.TestReport(item.nodeid, item.location, {}, "skipped", "the reason", "call")
    if wasxfail is not None:
        report.wasxfail = wasxfail
    refuse_ungraded(item, cast("Any", pytest.CallInfo).from_call(stop, "call"), report)
    return report


@exercises("m-predicate-901")
@pytest.mark.parametrize(
    ("error", "wasxfail"),
    [
        pytest.param(pytest.skip.Exception("by hand"), None, id="skipped"),
        pytest.param(AssertionError(), "known", id="expected-to-fail"),
    ],
)
def test_an_active_pair_a_driver_does_not_grade_fails_it(
    request: pytest.FixtureRequest,
    monkeypatch: pytest.MonkeyPatch,
    error: BaseException,
    wasxfail: str | None,
) -> None:
    item = cast("pytest.Item", request.node)
    monkeypatch.setattr(api_trials, "_active", lambda: (_READ,))

    report = _skipped(item, error, wasxfail)

    assert report.failed
    assert report.longrepr == (f"{item.nodeid} did not grade m-predicate-901 typed: the reason")
    assert not hasattr(report, "wasxfail")


@exercises("m-predicate-901")
def test_an_absent_optional_database_or_an_inactive_pair_may_be_skipped(
    request: pytest.FixtureRequest, monkeypatch: pytest.MonkeyPatch
) -> None:
    item = cast("pytest.Item", request.node)
    monkeypatch.setattr(api_trials, "_active", lambda: (_READ,))
    assert _skipped(item, DatabaseUnavailable("no server")).skipped
    monkeypatch.setattr(api_trials, "_active", lambda: (_WRITE,))
    assert _skipped(item, pytest.skip.Exception("by hand")).skipped


def test_a_driver_no_pair_names_parametrizes_nothing_silently() -> None:
    with pytest.raises(ValueError, match="no registered pair names the driver"):
        trials("test_edit_run.py::test_renamed", lambda exercise: exercise.case_id)


def test_trials_mark_each_pair_a_driver_grades() -> None:
    (constructed, *_) = trials(
        "test_edit_run.py::test_constructed_edit_case", lambda exercise: exercise.case_id
    )
    (case_id,) = constructed.values
    assert constructed.id == case_id
    assert [mark.args for mark in constructed.marks] == [
        exercises(cast("str", case_id)).mark.args,
    ]


@pytest.mark.parametrize("graded", [[], ["read"], ["read", "amend", "amend"]])
def test_an_incomplete_run_is_refused(graded: list[str]) -> None:
    with pytest.raises(AssertionError, match="m-predicate-901: graded"):
        require_complete("m-predicate-901", ["read", "amend"], graded)


def test_a_case_requiring_nothing_is_refused() -> None:
    with pytest.raises(AssertionError, match="requires nothing"):
        require_complete("m-predicate-901", [], [])


def test_a_complete_run_is_accepted() -> None:
    require_complete("m-predicate-901", ["read", "amend"], ("read", "amend"))
