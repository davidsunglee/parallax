"""Which assertion layers successful compatibility cases actually reached."""

from __future__ import annotations

from pathlib import Path
from types import SimpleNamespace
from typing import cast

import pytest

from reference_harness.case import Case, discover_cases
from reference_harness.case_assertions import Grading
from reference_harness.case_runner import run_case
from reference_harness.providers import DatabaseProvider

_CASES = discover_cases(Path(__file__).resolve().parents[2] / "core" / "compatibility")


def _case(case_id: str) -> Case:
    return next(case for case in _CASES if case.path.name.startswith(f"{case_id}-"))


@pytest.mark.parametrize(
    "case_id",
    ["m-auto-retry-001", "m-concurrency-044", "m-model-evolution-001"],
)
def test_provider_free_checks_are_structural(case_id: str) -> None:
    assert run_case(_case(case_id), None) is Grading.STRUCTURAL


@pytest.mark.parametrize(
    "case_id",
    ["m-schema-delta-004", "m-model-evolution-004", "m-model-evolution-025"],
)
def test_unsupported_and_manual_cells_stay_structural(case_id: str) -> None:
    dialect_only = cast("DatabaseProvider", SimpleNamespace(dialect="mariadb"))
    assert run_case(_case(case_id), dialect_only) is Grading.STRUCTURAL


@pytest.mark.parametrize(
    "case_id",
    [
        "m-concurrency-045",
        "m-concurrency-002",
        "m-concurrency-001",
        "m-auto-retry-017",
        "m-predicate-write-022",
        "m-concurrency-073",
    ],
)
def test_no_golden_for_this_dialect_is_inapplicable(case_id: str) -> None:
    dialect_only = cast("DatabaseProvider", SimpleNamespace(dialect="mariadb"))
    assert run_case(_case(case_id), dialect_only) is Grading.INAPPLICABLE


@pytest.mark.parametrize(
    "case_id",
    [
        "m-inheritance-154",
        "m-concurrency-030",
        "m-model-evolution-002",
        "m-model-evolution-005",
        "m-model-evolution-084",
    ],
)
def test_database_grading_includes_cases_without_golden_sql(
    case_id: str, provider: DatabaseProvider
) -> None:
    assert run_case(_case(case_id), provider) is Grading.EXECUTED
