"""Grade every reachable compile response against its case (m-conformance-adapter)."""

from __future__ import annotations

import math
from collections.abc import Callable, Sequence
from typing import Any

import pytest

from parallax.conformance import adapter, case_format, engine
from parallax.conformance.profile import profile_for
from parallax.core.internal.db_port import DatabaseConnection, Row, TransactionOutcome
from parallax.core.internal.dialect import POSTGRES, Dialect
from tests._support.case_corpus import reachable_cases
from tests._support.corpus import case_document
from tests._support.db_port import ConnectsAsItself
from tests._support.repo import REPO_ROOT, validate_adapter_envelope
from tests._support.sweep_goldens import (
    assert_wire_binds,
    assert_write_emissions_equal_goldens,
    is_adapter_write,
    read_golden_statements,
    write_golden_statements,
)
from tests.compatibility._float_zero_support import spell_float_zero_negative

pytestmark = pytest.mark.compile_sweep

_REACHABLE = reachable_cases()
_PROFILE = profile_for("pg-full")


class _RefusingPort(ConnectsAsItself):
    """An `m-db-port` that fails loudly if a lane-dispatched `run` ever touches it."""

    dialect: Dialect = POSTGRES

    def execute(
        self,
        sql: str,
        binds: Sequence[object],
        document_reads: Sequence[tuple[int, int]] = (),
        *,
        read_only: bool = False,
    ) -> list[Row]:
        raise AssertionError(f"a lane-dispatched run must not execute SQL: {sql!r}")

    def execute_write(self, sql: str, binds: Sequence[object]) -> int:
        raise AssertionError(f"a lane-dispatched run must not execute SQL: {sql!r}")

    def transaction[T](
        self,
        body: Callable[[DatabaseConnection], T],
        *,
        isolation: str | None = None,
        access_mode: str | None = None,
    ) -> TransactionOutcome[T]:
        raise AssertionError("a lane-dispatched run must not open a transaction")


def _assert_write_emissions(case: case_format.Case, envelope: dict[str, Any]) -> None:
    """Compile counts emissions. Only run counts the resolving reads a write owes."""
    assert envelope["status"] == "ok", envelope
    model = engine.load_case_metamodel(case)
    golden_statements = write_golden_statements(case)
    assert envelope["databaseCalls"] == len(golden_statements), case.case_id
    assert_write_emissions_equal_goldens(case, model, golden_statements, envelope["emissions"])


@pytest.mark.parametrize("case", _REACHABLE, ids=[c.case_id for c in _REACHABLE])
def test_compile_sweep(case: case_format.Case) -> None:
    envelope = adapter.compile_case(case.path, "postgres")
    validate_adapter_envelope(envelope)
    if envelope["status"] in ("ok", "run-only"):
        assert envelope["caseShape"] == case.shape, envelope
        assert envelope["dialect"] == "postgres", envelope
        assert envelope["case"] == case.path.relative_to(REPO_ROOT).as_posix()

    if case.shape in ("rejected", "evolution") or "compileEligibility" in case.document:
        assert envelope["status"] == "run-only", envelope
        assert envelope["diagnostics"][0]["code"] == "compile-run-only", envelope
        return

    if case.shape == "error":
        assert envelope["status"] == "error", envelope
        assert "authored, not compiled" in envelope["diagnostics"][0]["message"], envelope
        return
    if is_adapter_write(case):
        _assert_write_emissions(case, envelope)
        return
    if case.shape in ("edit", "scenario"):
        assert case.document.get("lane") == "api-conformance"
        assert envelope["status"] == "error", envelope
        assert envelope["diagnostics"][0]["code"] == "compile-failed", envelope
        if case.shape == "scenario":
            assert "api-conformance" in envelope["diagnostics"][0]["message"], envelope
        return

    assert case.shape == "read", case.case_id
    assert envelope["status"] == "ok", envelope
    goldens = read_golden_statements(case)
    emissions = envelope["emissions"]
    assert envelope["databaseCalls"] == len(goldens)
    assert [emission["sql"] for emission in emissions] == [sql for sql, _binds in goldens]
    model = engine.load_case_metamodel(case)
    for emission, (golden_sql, golden_binds) in zip(emissions, goldens, strict=True):
        assert emission["casePointer"] == "/objectQuery"
        assert_wire_binds(model, golden_sql, golden_binds, emission["binds"])


def test_error_and_boundary_lane_partition() -> None:
    errors = [c for c in _REACHABLE if c.shape == "error"]
    assert errors, "the reachable intersection lost its m-db-error cases"
    for case in errors:
        doc = case_document(case)
        has_choreography = "concurrency" in (doc.get("when") or {})
        declared_run_only = engine.eligibility(case) is not None
        assert has_choreography == declared_run_only, case.case_id
        if not has_choreography:
            assert doc["then"]["statements"], case.case_id
    boundaries = [c for c in _REACHABLE if c.shape == "boundary"]
    assert boundaries, "the reachable intersection lost its boundary case"
    for case in boundaries:
        assert case_document(case).get("lane") == "api-conformance", case.case_id
        assert engine.eligibility(case) is not None, case.case_id
        run_envelope = adapter.run_case(case.path, _PROFILE.on_stand_in(_RefusingPort()))
        assert run_envelope["status"] == "error", (case.case_id, run_envelope)
        assert "api-conformance" in run_envelope["diagnostics"][0]["message"], run_envelope


def test_scenario_lane_dispatch_is_honest() -> None:
    scenarios = [
        c
        for c in _REACHABLE
        if c.shape == "scenario" and c.document.get("lane") == "api-conformance"
    ]
    refused = [c for c in scenarios if not is_adapter_write(c)]
    assert 0 < len(refused) < len(scenarios)
    for case in refused:
        assert engine.eligibility(case) is None, case.case_id
        envelope = adapter.run_case(case.path, _PROFILE.on_stand_in(_RefusingPort()))
        assert envelope["status"] == "error", (case.case_id, envelope)
        assert "api-conformance" in envelope["diagnostics"][0]["message"], envelope


def test_m_concurrency_001_is_query_result_dependent_run_only() -> None:
    (case,) = [c for c in _REACHABLE if c.case_id == "m-concurrency-001"]
    assert engine.eligibility(case) == engine.RunOnly("query-result-dependent")


@pytest.mark.parametrize("case_id", ["m-document-codec-015", "m-document-codec-016"])
def test_write_grading_rejects_a_document_leaf_spelled_negative_zero(
    case_id: str, monkeypatch: pytest.MonkeyPatch
) -> None:
    """A float leaf the codec spells ``-0.0`` fails the golden's positive zero,
    which equals it as a number; restored, the same case passes."""
    (case,) = [c for c in _REACHABLE if c.case_id == case_id]
    spell_float_zero_negative(monkeypatch)
    faulty = adapter.compile_case(case.path, "postgres")
    monkeypatch.undo()

    document = faulty["emissions"][0]["binds"][2]
    assert math.copysign(1.0, document["ratio"]) == math.copysign(1.0, document["measure"]) == -1.0
    with pytest.raises(AssertionError, match=r"^bind 2: .* carries a zero sign"):
        _assert_write_emissions(case, faulty)
    _assert_write_emissions(case, adapter.compile_case(case.path, "postgres"))
