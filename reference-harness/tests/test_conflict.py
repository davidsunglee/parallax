"""Unit tests for the m-concurrency machinery (no database).

These pin the DB-free invariants of optimistic-lock conflict cases: a conflict
case is discovered and self-describes (an ordered `when.attempts` sequence, each
attempt carrying one golden write and its affected-row count), and every attempt
it replays came up short. The full execute-and-assert
behavior is exercised end to end against real Postgres by the compatibility
suite.
"""

from __future__ import annotations

import copy
import dataclasses
import re
from pathlib import Path

import pytest

from reference_harness.case import discover_cases
from reference_harness.case_assertions import CaseFailure
from reference_harness.case_runner import _assert_conflict_input, _assert_schema
from reference_harness.write_plan import has_version_gate

_REPO_ROOT = Path(__file__).resolve().parents[2]
COMPATIBILITY_ROOT = _REPO_ROOT / "core" / "compatibility"


def _cases():
    return discover_cases(COMPATIBILITY_ROOT)


def _conflict_cases():
    return [c for c in _cases() if c.is_conflict]


def _versioned_conflict_cases():
    """Conflict cases whose model carries an explicit optimistic-lock version."""
    return [
        c
        for c in _conflict_cases()
        if any(a.get("optimisticLocking") for e in c.model.entities for a in e.attributes)
    ]


def test_conflict_cases_are_discovered_and_self_describe() -> None:
    cases = _conflict_cases()
    assert cases, "no conflict (m-concurrency) cases discovered"
    for case in cases:
        # A conflict case carries its golden write + affected count per attempt
        # and no query/scenario.
        assert "objectQuery" not in case.when
        assert not case.is_scenario
        assert not case.is_write_sequence
        assert case.attempts
        for attempt in case.attempts:
            assert attempt["affectedRows"] is not None
            assert attempt["statements"]


def test_every_replayed_conflict_attempt_comes_up_short() -> None:
    cases = _conflict_cases()
    assert cases, "no m-concurrency conflict case discovered"
    for case in cases:
        # Only a shortfall is replayed, so an attempt the case authors after
        # another follows one that affected 0 rows. The final attempt may come up
        # short too, under a bound that leaves it unreplayed.
        assert all(a["affectedRows"] == 0 for a in case.attempts[:-1])


def test_conflict_input_holds_for_authored_versioned_cases() -> None:
    cases = _versioned_conflict_cases()
    assert cases, "no versioned conflict (m-concurrency) case discovered"
    for case in cases:
        # Must not raise: each attempt's authored ① `write` classifies against the
        # model to the golden's SET column list (+ the derived version) and its binds
        # (advance `observedVersion + 1`, pk, gate `observedVersion`) — a genuine
        # ① ↔ ② cross-check, not a golden parse.
        _assert_conflict_input(case, "postgres")


def test_conflict_grades_the_binds_of_the_selected_statement() -> None:
    case = copy.deepcopy(_versioned_conflict_cases()[0])
    case.attempts[0]["statements"].insert(
        0, {"sql": {"mariadb": "update px.account set balance = ?"}, "binds": ["0.00"]}
    )
    _assert_conflict_input(case, "postgres")


def test_conflict_input_observed_version_corruption_is_rejected() -> None:
    case = copy.deepcopy(_versioned_conflict_cases()[0])
    # Corrupt the observed version in ①: the derived advance (`observedVersion + 1`)
    # AND the trailing gate bind no longer agree with the authored golden binds, so
    # the ① ↔ ② consistency gate MUST fail (it no longer rests on a golden parse).
    write = case.attempts[0]["write"]
    write["observedVersion"] = write["observedVersion"] + 5
    with pytest.raises(CaseFailure):
        _assert_conflict_input(case, "postgres")


def test_conflict_input_gate_presence_follows_the_declared_mode() -> None:
    cases = _versioned_conflict_cases()
    # Every versioned conflict the corpus still authors runs in `optimistic`: a
    # conflict attempt settles against a value a read published, and a Locking
    # target's write is licensed only by a read of its own transaction, which no
    # concurrent writer can be interposed after. The Locking arm of gate presence
    # is graded by the writeSequence cases that render it (`m-concurrency-002`) and
    # by the Python interface's own planner suites.
    assert {c.concurrency_mode for c in cases} == {"optimistic"}
    for case in cases:
        flipped = copy.deepcopy(case)
        flipped.when["uow"] = {**flipped.uow, "concurrency": "locking"}
        # Gate presence is decided by the declared concurrency mode ALONE, so
        # flipping the mode desyncs ① from ② for EVERY authored versioned
        # conflict: the golden now renders a gate the mode forbids.
        with pytest.raises(CaseFailure):
            _assert_conflict_input(flipped, "postgres")


# --- gate detection (m-sql "the version gate binds last") ---------------------------
#
# Whether a statement gates is a decision about its OUTER predicate alone. Three
# other places name the version column and are not a gate — an `UPDATE`'s own SET
# clause, a nested subquery's `WHERE`, and (under a quoting dialect) the same
# column under a different surface — so the decision is made on the parsed tree.
# These drive `has_version_gate` directly with the shapes a text scan gets wrong.


@pytest.mark.parametrize(
    ("dialect", "statement"),
    [
        ("postgres", 'update account set balance = ? where id = ? and "version" = ?'),
        ("mariadb", "update account set balance = ? where id = ? and `version` = ?"),
    ],
    ids=["postgres-double-quoted", "mariadb-backticked"],
)
def test_a_quoted_version_column_is_still_the_gate(dialect: str, statement: str) -> None:
    assert has_version_gate(statement, "version", dialect)


def test_a_subquery_predicate_is_not_the_outer_gate() -> None:
    # The last ` where ` in the text belongs to the SELECT, and its `version = ?` is a
    # conjunct of that inner predicate — the outer UPDATE renders no gate at all.
    statement = (
        "update account set balance = ? where id in (select id from staging where version = ?)"
    )
    assert not has_version_gate(statement, "version", "postgres")


def test_an_outer_gate_followed_by_a_subquery_is_still_detected() -> None:
    # The gate is a top-level conjunct even when a subquery sits beside it, so gate
    # detection cannot depend on the gate being the statement's trailing text.
    statement = (
        "update account set balance = ? "
        "where id in (select id from staging where owner = ?) and version = ?"
    )
    assert has_version_gate(statement, "version", "postgres")


def test_a_set_clause_version_advance_is_not_a_gate() -> None:
    # The framework-derived advance is written in BOTH modes, so reading it as a gate
    # would report every versioned update gated and silently defeat the mode check.
    statement = "update account set balance = ?, version = ? where id = ?"
    assert not has_version_gate(statement, "version", "postgres")


def test_a_column_merely_ending_in_the_version_name_is_not_the_gate() -> None:
    statement = "update account set balance = ? where id = ? and prior_version = ?"
    assert not has_version_gate(statement, "version", "postgres")


def test_an_unparsable_statement_carries_no_gate() -> None:
    assert not has_version_gate("update account set where and", "version", "postgres")


def test_every_authored_conflict_case_targets_a_non_temporal_entity() -> None:
    cases = _conflict_cases()
    assert cases, "no conflict (m-concurrency) case discovered"
    for case in cases:
        # Must not raise: the conflict shape is non-temporal, so every authored
        # case's write targets an entity with no as-of axis.
        _assert_schema(case)


def test_a_conflict_case_targeting_a_temporal_entity_is_refused() -> None:
    case = dataclasses.replace(
        _versioned_conflict_cases()[0],
        model=next(c for c in _cases() if c.raw["model"] == "models/balance.yaml").model,
    )
    # A temporal write's race is an interleaved scenario, graded on what each
    # unit of work's own reads observed; the conflict shape has no form for it.
    with pytest.raises(CaseFailure, match=re.escape("targets a non-temporal Entity")):
        _assert_schema(case)
