"""Which assertion layers successful compatibility cases actually reached."""

from __future__ import annotations

import copy
from contextlib import nullcontext
from pathlib import Path
from types import SimpleNamespace
from typing import cast

import pytest

from reference_harness import matrix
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


def test_matrix_partitions_successes_and_preserves_failures(
    provider: DatabaseProvider, monkeypatch: pytest.MonkeyPatch
) -> None:
    broken = copy.deepcopy(_case("m-core-004"))
    broken.then["statements"][0]["binds"] = {"postgres": []}
    cases = [
        _case("m-auto-retry-001"),
        _case("m-concurrency-044"),
        _case("m-model-evolution-004"),
        _case("m-inheritance-154"),
        _case("m-core-004"),
        _case("m-concurrency-045"),
        broken,
    ]
    monkeypatch.setattr(matrix, "discover_cases", lambda root: cases)
    monkeypatch.setattr(matrix, "available_dialects", lambda: [provider.dialect])
    monkeypatch.setattr(matrix, "provider_for", lambda dialect: nullcontext(provider))
    report = matrix.build_matrix(Path.cwd())
    cell = report["results"]["reference"][provider.dialect]
    assert report["cases"] == cell["total"] == 7
    assert cell["structural"] == 3
    assert cell["executed"] == 2
    assert cell["inapplicable"] == 1
    assert cell["passed"] == 6
    assert cell["failed"] == 1
    assert cell["green"] is False
    (failure,) = cell["failures"]
    assert broken.path.name in failure and "binds map keys" in failure
