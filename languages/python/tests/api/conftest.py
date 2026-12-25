from __future__ import annotations

from collections.abc import Generator

import pytest

from tests._support.api_trials import refuse_disconnections


@pytest.hookimpl(wrapper=True)
def pytest_make_collect_report(
    collector: pytest.Collector,
) -> Generator[None, pytest.CollectReport, pytest.CollectReport]:
    report = yield
    refuse_disconnections(collector, report)
    return report
