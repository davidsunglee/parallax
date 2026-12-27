"""What the API suite registers, held against what pytest collects.

`parallax.conformance.api_suite.exercises` names the tests that grade each
exercised pair. :func:`trials` parametrizes a driver from those records, and a
hand-written test names its pair with the ``exercises`` marker, so collection can
compare the two (:func:`disconnections`).
"""

from __future__ import annotations

import functools
from collections import Counter
from collections.abc import Callable, Iterable, Sequence
from typing import cast

import pytest
from _pytest.mark import ParameterSet

from parallax.conformance import api_suite
from parallax.conformance.api_suite import Exercise
from parallax.conformance.forms import Form
from tests._support.case_corpus import cases
from tests._support.database_availability import DatabaseUnavailable

__all__ = [
    "disconnections",
    "exercises",
    "pairs_driven_by",
    "refuse_disconnections",
    "refuse_uncollected",
    "refuse_ungraded",
    "require_complete",
    "trials",
]


@functools.cache
def _registered() -> tuple[Exercise, ...]:
    return api_suite.exercises(api_suite.authored_slice(cases=cases()))


@functools.cache
def _active() -> tuple[Exercise, ...]:
    """The registered pairs whose case this process's run connections can serve."""
    active = {case.case_id for case in api_suite.active_slice(cases=cases())}
    return tuple(exercise for exercise in _registered() if exercise.case_id in active)


def exercises(case_id: str, form: Form = "typed") -> pytest.MarkDecorator:
    """Mark the test that grades ``case_id`` in ``form``."""
    return pytest.mark.exercises(case_id, form)


def trials(driver: str, *values: Callable[[Exercise], object]) -> list[ParameterSet]:
    """One marked parameter set per active pair ``driver`` grades, holding what
    each of ``values`` reads from the pair."""
    if not pairs_driven_by(driver):
        raise ValueError(f"no registered pair names the driver {driver!r}")
    return [
        pytest.param(
            *(value(exercise) for value in values),
            id=exercise.case_id if exercise.form == "typed" else f"{exercise.case_id}-wire",
            marks=exercises(exercise.case_id, exercise.form),
        )
        for exercise in _active()
        if driver in exercise.drivers
    ]


def pairs_driven_by(driver: str) -> set[tuple[str, Form]]:
    """The pairs registered under ``driver``, whatever this process can serve."""
    return {
        (exercise.case_id, exercise.form)
        for exercise in _registered()
        if driver in exercise.drivers
    }


def disconnections(
    module: str,
    collected: Iterable[tuple[str, str, str]],
    registered: Sequence[Exercise],
    active: Sequence[Exercise],
) -> list[str]:
    """Where the ``(function, case ID, form)`` marks ``module`` collected and the
    pairs registered under its tests disagree."""
    marks = Counter(
        (f"{module}::{function}", case_id, form) for function, case_id, form in collected
    )

    def named(exercises: Sequence[Exercise]) -> set[tuple[str, str, str]]:
        return {
            (driver, exercise.case_id, exercise.form)
            for exercise in exercises
            for driver in exercise.drivers
            if driver.startswith(f"{module}::")
        }

    return [
        *(
            f"{driver} is registered to grade {case_id} {form} and no collected test does"
            for driver, case_id, form in sorted(named(active) - marks.keys())
        ),
        *(
            f"{driver} grades {case_id} {form}, a pair registered under no such driver"
            for driver, case_id, form in sorted(marks.keys() - named(registered))
        ),
        *(
            f"{driver} grades {case_id} {form} in {count} tests"
            for (driver, case_id, form), count in sorted(marks.items())
            if count > 1
        ),
    ]


def refuse_disconnections(collector: pytest.Collector, report: pytest.CollectReport) -> None:
    """Fail the collection of a module whose tests are not the registered drivers, or
    that grades a pair without the live database every exercised pair runs against.

    A module's report holds every test it defines, whatever the command line
    selects from it, so a focused run and a whole one answer alike. A module
    skipped as a whole collects no test at all.
    """
    if not isinstance(collector, pytest.Module) or report.failed:
        return
    marks: list[tuple[str, str, str]] = []
    unbacked: set[str] = set()
    for item in report.result:
        if not isinstance(item, pytest.Function):
            continue
        for mark in item.iter_markers("exercises"):
            marks.append((item.originalname, *cast("tuple[str, str]", mark.args)))
            if "profile_run" not in item.fixturenames:
                unbacked.add(item.originalname)
    module = collector.path.name
    _refuse_collection(
        report,
        [
            *disconnections(module, marks, _registered(), _active()),
            *(
                f"{module}::{function} grades a pair without requesting `profile_run`"
                for function in sorted(unbacked)
            ),
        ],
    )


def refuse_uncollected(collector: pytest.Collector, report: pytest.CollectReport) -> None:
    """Fail the collection of a suite directory that yields no module of a name a
    registered driver states.

    A directory's report holds every module it would collect, whatever the command
    line selects from it.
    """
    if not isinstance(collector, pytest.Directory) or not report.passed:
        return
    collected = {node.path.name for node in report.result if isinstance(node, pytest.Module)}
    registered = {
        driver.partition("::")[0] for exercise in _registered() for driver in exercise.drivers
    }
    _refuse_collection(
        report,
        [
            f"{module} is registered to grade cases and is not collected"
            for module in sorted(registered - collected)
        ],
    )


def _refuse_collection(report: pytest.CollectReport, problems: Sequence[str]) -> None:
    if problems:
        report.outcome = "failed"
        report.longrepr = "\n".join(problems)
        report.result = []


def refuse_ungraded(
    item: pytest.Item, call: pytest.CallInfo[None], report: pytest.TestReport
) -> None:
    """Fail a driver of an active pair that was skipped or expected to fail: either
    would leave the pair ``exercised`` and ungraded.

    Only the optional database being absent excuses one, where the run does not
    require it.
    """
    if not report.skipped or (
        call.excinfo is not None and isinstance(call.excinfo.value, DatabaseUnavailable)
    ):
        return
    active = {(exercise.case_id, exercise.form) for exercise in _active()}
    ungraded = [
        " ".join(cast("tuple[str, str]", mark.args))
        for mark in item.iter_markers("exercises")
        if mark.args in active
    ]
    if ungraded:
        report.outcome = "failed"
        report.longrepr = f"{item.nodeid} did not grade {', '.join(ungraded)}: {report.longrepr}"
        report.__dict__.pop("wasxfail", None)


def require_complete(case_id: str, required: Sequence[object], graded: Sequence[object]) -> None:
    """Refuse a trial that would return having graded less than its case requires."""
    assert required, f"{case_id}: the case requires nothing this trial could grade"
    assert list(graded) == list(required), (
        f"{case_id}: graded {list(graded)} of the required {list(required)}"
    )
