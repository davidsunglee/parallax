from __future__ import annotations

from collections.abc import Generator

import pytest

from tests._support.api_trials import (
    refuse_disconnections,
    refuse_uncollected,
    refuse_ungraded,
)


@pytest.hookimpl(wrapper=True)
def pytest_make_collect_report(
    collector: pytest.Collector,
) -> Generator[None, pytest.CollectReport, pytest.CollectReport]:
    report = yield
    refuse_disconnections(collector, report)
    refuse_uncollected(collector, report)
    return report


@pytest.hookimpl(wrapper=True)
def pytest_runtest_makereport(
    item: pytest.Item, call: pytest.CallInfo[None]
) -> Generator[None, pytest.TestReport, pytest.TestReport]:
    report = yield
    refuse_ungraded(item, call, report)
    return report
