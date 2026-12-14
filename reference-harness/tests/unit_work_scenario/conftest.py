"""Corpus inputs for Unit Work Scenario tests."""

from __future__ import annotations

import copy
from collections.abc import Callable
from pathlib import Path

import pytest

from reference_harness.case import Case, discover_cases, load_case
from reference_harness.unit_work_scenario import assert_unit_work_scenario
from scripted_provider import DatabaseRefused, RefusingProvider

COMPATIBILITY_ROOT = Path(__file__).resolve().parents[3] / "core" / "compatibility"


def assert_judged(case: Case, dialect: str = "postgres") -> None:
    """Drive every judgement the package makes before it asks for a database.

    A case whose document is clean reaches provisioning, which the refusing
    provider declines; an authored defect raises ``CaseFailure`` first, so a
    ``pytest.raises(CaseFailure)`` around this call proves both the refusal AND
    that it cost zero database calls.
    """
    with pytest.raises(DatabaseRefused):
        assert_unit_work_scenario(case, RefusingProvider(dialect))


# --- cases ------------------------------------------------------------------


@pytest.fixture(scope="session")
def scenario_cases() -> list[Case]:
    """Every shipped Unit Work Scenario case, deeply frozen and shared."""
    return [case for case in discover_cases(COMPATIBILITY_ROOT) if case.is_scenario]


@pytest.fixture(scope="session")
def corpus_case() -> Callable[[str], Case]:
    """Load one shipped case by file name, deeply frozen and shared."""

    def load(name: str) -> Case:
        return load_case(COMPATIBILITY_ROOT, COMPATIBILITY_ROOT / "cases" / name)

    return load


@pytest.fixture
def damaged_case(corpus_case: Callable[[str], Case]) -> Callable[[str], Case]:
    """A private, fully mutable copy of one shipped case, for a test to rewrite.

    A shipped case is the starting point rather than the invariant: a test breaks
    it to witness a refusal, or varies it into a legal shape the corpus does not
    carry, and either way may rewrite any part of the copy.
    """

    def load(name: str) -> Case:
        return copy.deepcopy(corpus_case(name))

    return load
