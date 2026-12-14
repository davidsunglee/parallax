"""What a Scenario asks a database for, and on which connection.

The provider double is an adapter at the same seam Postgres and MariaDB satisfy,
so which sessions a run opened, what ran on each, and when each committed are
behaviour *of* the one export rather than internals of it. No test here reaches
inside the package; the chronology is the whole observation.

Real in-transaction correctness — that a grouped find genuinely sees its group's
uncommitted writes, that a rollback genuinely discards them — is
``test_compatibility.py``'s, against real containers on both dialects.
"""

from __future__ import annotations

from collections.abc import Sequence
from decimal import Decimal
from pathlib import Path
from typing import Any

import pytest

from reference_harness.case import Case
from reference_harness.case_assertions import CaseFailure
from reference_harness.database_binding import PhysicalTable
from reference_harness.unit_work_scenario import assert_unit_work_scenario
from scripted_provider import (
    Affected,
    Committed,
    Ddl,
    Executed,
    Fixtures,
    Opened,
    Queried,
    Reset,
    RolledBack,
    Rows,
    ScriptedProvider,
)

from .conftest import COMPATIBILITY_ROOT, assert_judged


def _observed(case: Case) -> list[Rows]:
    """One scripted answer per read the case's own steps declare they observed."""
    return [Rows(tuple(step["expectRows"])) for step in case.scenario if "expectRows" in step]


# --- provisioning, and where it sits relative to the first step -------------


def test_a_scenario_provisions_before_its_first_step(corpus_case) -> None:
    case = corpus_case("m-unit-work-005-ryow-update.yaml")
    with ScriptedProvider(script=[*_observed(case)[:1], Affected(1), *_observed(case)[1:]]) as db:
        assert_unit_work_scenario(case, db)

    # Schema and fixtures first, then the group's session — a step never runs
    # against a database the case's own `given` has not finished describing.
    assert db.chronology[:4] == [
        Reset(),
        Ddl(2),
        Fixtures(PhysicalTable(("px",), "account")),
        Opened(0),
    ]


# --- grouped execution ------------------------------------------------------


def test_a_group_shares_one_session_and_commits_after_its_last_step(corpus_case) -> None:
    # m-unit-work-005: one `uow` group spans all three steps (observe find,
    # versioned write, dependent find). Exactly ONE session opens for the whole
    # group, every step's SQL runs on IT — the dependent find's Flush before its
    # read — and it COMMITS once, after its own last step.
    case = corpus_case("m-unit-work-005-ryow-update.yaml")
    observe, dependent = _observed(case)
    with ScriptedProvider(script=[observe, Affected(1), dependent]) as db:
        assert_unit_work_scenario(case, db)

    assert db.sessions == 1
    assert [call for call in db.chronology if not isinstance(call, (Reset, Ddl, Fixtures))] == [
        Opened(0),
        Queried(0, *_pair(case, 0)),
        Executed(0, *_pair(case, 2, member="flush")),
        Queried(0, *_pair(case, 2)),
        Committed(0),
    ]


def test_a_doomed_group_rolls_back_and_the_post_abort_find_leaves_it(corpus_case) -> None:
    # m-unit-work-002: steps 0-2 share the doomed `doomed-update` group, whose
    # re-issued find runs the forced flush on the held session; step 3, the
    # post-abort find, is UNGROUPED. The group's session ROLLS BACK, never commits,
    # and the re-resolve runs on the provider's own connection instead — exactly
    # the abort contract's promise that the aborted group's connection never
    # serves it.
    case = corpus_case("m-unit-work-002-rollback-discards-writes.yaml")
    observe, flushed, restored = _observed(case)
    with ScriptedProvider(script=[observe, Affected(1), flushed, restored]) as db:
        assert_unit_work_scenario(case, db)

    assert db.sessions == 1
    assert [call for call in db.chronology if not isinstance(call, (Reset, Ddl, Fixtures))] == [
        Opened(0),
        Queried(0, *_pair(case, 0)),
        Executed(0, *_pair(case, 2, member="flush")),
        Queried(0, *_pair(case, 2)),
        RolledBack(0),
        Queried(None, *_pair(case, 3)),
    ]


def test_interleaved_groups_hold_two_independent_sessions(corpus_case) -> None:
    # m-concurrency-012's optimistic-lock race: `ours` owns steps {0, 3} and
    # `concurrent` steps {1, 2}, genuinely interleaved. Two sessions open, in the
    # order their labels are first seen; the concurrent group's session is used and
    # committed entirely BETWEEN the first group's two steps, while that group's own
    # session stays open across the whole span and closes only at ITS last step.
    case = corpus_case("m-concurrency-012-conflict-aborts-uow.yaml")
    ours, concurrent, after = _observed(case)
    script = [ours, concurrent, Affected(1), Affected(1), Affected(0), after]
    with ScriptedProvider(script=script) as db:
        assert_unit_work_scenario(case, db)

    assert db.sessions == 2
    assert [call for call in db.chronology if not isinstance(call, (Reset, Ddl, Fixtures))] == [
        Opened(0),
        Queried(0, *_pair(case, 0)),
        Opened(1),
        Queried(1, *_pair(case, 1)),
        Executed(1, *_pair(case, 2)),
        Committed(1),
        Executed(0, *_pair(case, 3, 0)),
        Executed(0, *_pair(case, 3, 1)),
        RolledBack(0),
        Queried(None, *_pair(case, 4)),
    ]


def test_a_grouped_finds_reference_sql_oracle_runs_on_the_held_session() -> None:
    # A grouped find's independent `referenceSql` oracle must run on the SAME held
    # session as its golden read, not the provider's autocommit connection: after an
    # uncommitted grouped write the two connections would observe DIFFERENT states,
    # silently breaking the "independent-but-equivalent" contract.
    case = _uncommitted_write_then_reference_sql_case()
    rows = Rows(({"id": 2, "owner": "Linus", "balance": Decimal("249.00"), "version": 1},))
    with ScriptedProvider(script=[Affected(1), rows, rows]) as db:
        assert_unit_work_scenario(case, db)

    assert db.sessions == 1
    assert [call.session for call in db.chronology if isinstance(call, (Queried, Executed))] == [
        0,
        0,
        0,
    ], "the referenceSql oracle must not touch the provider's own connection"


# --- ungrouped execution ----------------------------------------------------


def test_an_ungrouped_committed_write_applies_on_the_providers_own_connection(
    corpus_case,
) -> None:
    # A committed write between finds (read-your-own-writes / cache invalidation):
    # no session is opened at all, and a later find observes the committed state.
    case = corpus_case("m-unit-work-001-read-your-own-writes.yaml")
    script: list[Any] = []
    for step in case.scenario:
        script += [Rows(tuple(step["expectRows"]))] if "expectRows" in step else [Affected(1)]
    with ScriptedProvider(script=script) as db:
        assert_unit_work_scenario(case, db)

    assert db.sessions == 0
    assert all(
        call.session is None for call in db.chronology if isinstance(call, (Queried, Executed))
    )


def test_an_ungrouped_rolled_back_write_opens_its_own_single_step_session(corpus_case) -> None:
    # m-unit-work-011: the write is its own unit of work, so it gets a session of
    # its OWN, rolled back at the end of that one step with its insert still
    # buffered and therefore never sent, while the find that follows re-resolves
    # on the provider's connection.
    case = corpus_case("m-unit-work-011-rollback-discards-insert.yaml")
    (observed,) = _observed(case)
    with ScriptedProvider(script=[observed]) as db:
        assert_unit_work_scenario(case, db)

    assert db.sessions == 1
    assert [call for call in db.chronology if not isinstance(call, (Reset, Ddl, Fixtures))] == [
        Opened(0),
        RolledBack(0),
        Queried(None, *_pair(case, 1)),
    ]


# --- the conflict-abort proof a doomed group is closed under ----------------
#
# A rolled-back unit of work must be the CONSEQUENCE of a detected optimistic-lock
# conflict, not a vacuous abort. Each degradation below moves exactly one term of
# that proof on the real m-concurrency-012 case, so `concurrency`, the root entity,
# and the version column all resolve authentically.


def _conflict_abort_script(case: Case, gated_affected: int) -> list[Any]:
    """m-concurrency-012's own chronology, with the doomed group's gated write
    reporting *gated_affected* rows."""
    ours, concurrent, after = _observed(case)
    return [ours, concurrent, Affected(1), Affected(1), Affected(gated_affected), after]


def test_a_doomed_group_accepts_the_authored_conflict(corpus_case) -> None:
    # The genuine conflict: the stale-version gate matched nothing, which is the
    # flush failure `then.units` states. The rejections below therefore bite the
    # corruptions rather than everything.
    case = corpus_case("m-concurrency-012-conflict-aborts-uow.yaml")
    with ScriptedProvider(script=_conflict_abort_script(case, 0)) as db:
        assert_unit_work_scenario(case, db)
    assert RolledBack(0) in db.chronology


def test_a_flush_failure_with_no_statement_falling_short_is_refused(damaged_case) -> None:
    case = damaged_case("m-concurrency-012-conflict-aborts-uow.yaml")
    with pytest.raises(CaseFailure, match="MUST have affected no row; found 0"):
        assert_unit_work_scenario(case, ScriptedProvider(script=_conflict_abort_script(case, 1)))


def test_a_flush_failure_naming_another_object_is_refused(damaged_case) -> None:
    case = damaged_case("m-concurrency-012-conflict-aborts-uow.yaml")
    case.then["units"]["ours"]["flushFailure"]["key"] = {"id": 9}
    with pytest.raises(CaseFailure, match="MUST have affected no row; found 0"):
        assert_unit_work_scenario(case, ScriptedProvider(script=_conflict_abort_script(case, 0)))


def test_an_optimistic_conflict_the_failing_statement_does_not_gate_is_refused(
    damaged_case,
) -> None:
    case = damaged_case("m-concurrency-012-conflict-aborts-uow.yaml")
    gated = case.when["scenario"][3]["statements"][1]
    gated["sql"]["postgres"] = "update px.account set balance = ?, version = ? where id = ?"
    gated["binds"] = ["300.00", 2, 2]
    with pytest.raises(CaseFailure, match="a gate's shortfall, but the statement"):
        assert_unit_work_scenario(case, ScriptedProvider(script=_conflict_abort_script(case, 0)))


def test_a_gate_shortfall_needs_the_optimistic_strategy_the_unit_of_work_declares(
    damaged_case,
) -> None:
    case = damaged_case("m-concurrency-012-conflict-aborts-uow.yaml")
    case.when["uow"]["concurrency"] = "locking"
    with pytest.raises(CaseFailure, match="under `concurrency: locking`"):
        assert_unit_work_scenario(case, ScriptedProvider(script=_conflict_abort_script(case, 0)))


def test_an_ungated_shortfall_the_failing_statement_gates_is_refused(damaged_case) -> None:
    case = damaged_case("m-concurrency-012-conflict-aborts-uow.yaml")
    case.then["units"]["ours"]["flushFailure"]["shortfall"] = "staleWrite"
    with pytest.raises(CaseFailure, match="an ungated shortfall"):
        assert_unit_work_scenario(case, ScriptedProvider(script=_conflict_abort_script(case, 0)))


def test_a_temporal_conflict_whose_flush_executed_a_statement_on_its_object_is_refused(
    damaged_case,
) -> None:
    case = damaged_case("m-concurrency-012-conflict-aborts-uow.yaml")
    failure = case.then["units"]["ours"]["flushFailure"]
    del failure["shortfall"]
    failure["error"] = "temporalConflict"
    with pytest.raises(CaseFailure, match="refused before its close executes"):
        assert_unit_work_scenario(case, ScriptedProvider(script=_conflict_abort_script(case, 0)))


_GATED_UPDATE = "update px.account set balance = ?, version = ? where id = ? and version = ?"


def test_a_flush_failure_is_graded_on_the_flush_that_failed(damaged_case) -> None:
    # The conflicting update now flushes at a re-read the group goes on past, so
    # the commit that `then.units` says failed runs only a later, successful write.
    case = damaged_case("m-concurrency-012-conflict-aborts-uow.yaml")
    steps = case.when["scenario"]
    conflicting = steps[3]
    reread = {
        **steps[0],
        "databaseCalls": steps[0]["databaseCalls"] + conflicting["databaseCalls"],
        "flush": conflicting.pop("statements"),
        "expectRows": [{"id": 2, "owner": "Linus", "balance": "999.00", "version": 2}],
    }
    case.then["databaseCalls"] -= conflicting["databaseCalls"]
    conflicting["databaseCalls"] = 0
    later = {
        "uow": "ours",
        "write": [
            {
                "mutation": "amend",
                "entity": "parallax.compatibility.Account",
                "rows": [{"id": 9, "balance": "6.00"}],
            }
        ],
        "databaseCalls": 1,
        "statements": [{"sql": {"postgres": _GATED_UPDATE}, "binds": ["6.00", 2, 9, 1]}],
    }
    steps[4:4] = [reread, later]
    case.then["databaseCalls"] += reread["databaseCalls"] + later["databaseCalls"]
    ours, concurrent, again, after = _observed(case)
    script = [ours, concurrent, Affected(1), Affected(1), Affected(0), again, Affected(1), after]
    with pytest.raises(CaseFailure, match="of the failing flush addressing it MUST have"):
        assert_unit_work_scenario(case, ScriptedProvider(script=script))


def test_a_flush_failure_reported_before_the_groups_last_flush_is_refused(damaged_case) -> None:
    case = damaged_case("m-concurrency-012-conflict-aborts-uow.yaml")
    case.then["units"]["ours"]["flushFailure"]["at"] = 3
    with pytest.raises(CaseFailure, match="last flush runs at 'commit'"):
        assert_judged(case)


# --- a grouped effect's shortfall, graded on the source row it struck ---------

_STALE_TERMINATIONS = (
    "m-unit-work-086-a-stale-or-missing-start-fails-its-terminations-group-layout-twin-columns.yaml"
)


def _grouped_script(case: Case, stale: tuple[int, ...], missing: tuple[int, ...]) -> list[Any]:
    """m-unit-work-086's chronology: each group's grouped close returning the
    ordinals of ``stale`` and ``missing``, then the table read back."""
    final = case.then["tableState"]["px"]["kept_log"]
    return [
        Rows(tuple({"ord": ordinal} for ordinal in stale)),
        Rows(tuple({"ord": ordinal} for ordinal in missing)),
        Rows(tuple(final)),
    ]


def test_a_grouped_effect_falls_short_on_the_source_row_its_ordinal_is_missing_for(
    corpus_case,
) -> None:
    case = corpus_case(_STALE_TERMINATIONS)
    with ScriptedProvider(script=_grouped_script(case, (1,), (1,))) as db:
        assert_unit_work_scenario(case, db)
    statements = [call for call in db.chronology if isinstance(call, Queried)][:2]
    assert [(call.session, call.sql) for call in statements] == [
        (0, _pair(case, 0)[0]),
        (1, _pair(case, 1)[0]),
    ]
    assert [call for call in db.chronology if isinstance(call, RolledBack)] == [
        RolledBack(0),
        RolledBack(1),
    ]


@pytest.mark.parametrize(
    ("stale", "missing"),
    [((2,), (1,)), ((1, 2), (1,)), ((1,), (1, 2))],
    ids=["another-row-struck", "no-row-struck", "the-other-group-matched-every-row"],
)
def test_a_grouped_flush_failure_whose_named_row_matched_is_refused(
    corpus_case, stale: tuple[int, ...], missing: tuple[int, ...]
) -> None:
    case = corpus_case(_STALE_TERMINATIONS)
    with pytest.raises(CaseFailure, match="MUST have affected no row; found 0"):
        assert_unit_work_scenario(
            case, ScriptedProvider(script=_grouped_script(case, stale, missing))
        )


# --- what a failed step leaves behind ---------------------------------------


def test_a_step_that_fails_an_observable_stops_the_scenario_where_it_stands(
    damaged_case,
) -> None:
    """Publication is the LAST thing a step does, so a step that failed an
    observable published nothing.

    From outside, that is visible as where the run stops: the failure names the
    failing step, and the steps after it — including the one that would have read
    what it published — issue nothing at all. A later step can therefore never be
    answered with rows nobody graded.
    """
    case = damaged_case("m-unit-work-005-ryow-update.yaml")
    case.when["scenario"][0]["expectRows"] = [{"id": 1, "owner": "Ada", "balance": "1.00"}]
    observed = Rows(({"id": 1, "owner": "Ada", "balance": Decimal("100.00"), "version": 1},))
    db = ScriptedProvider(script=[observed])

    with pytest.raises(CaseFailure, match=r"scenario\[0\]"):
        assert_unit_work_scenario(case, db)

    assert [call for call in db.chronology if isinstance(call, (Queried, Executed))] == [
        Queried(0, *_pair(case, 0))
    ]
    assert Committed(0) not in db.chronology


# --- helpers ----------------------------------------------------------------


def _pair(
    case: Case, index: int, statement: int = 0, *, member: str = "statements"
) -> tuple[str, tuple[Any, ...]]:
    """The (sql, provider binds) a step's own golden — its ``statements``, or a
    find's ``flush`` — produces for postgres."""
    from reference_harness._case_execution import CaseExecution
    from reference_harness.case import entry_pairs

    class Capture:
        dialect = "postgres"

        def __init__(self) -> None:
            self.call: tuple[str, tuple[Any, ...]] | None = None

        def query(self, sql: str, binds: Sequence[Any] = ()) -> list[dict[str, Any]]:
            return []

        def execute(self, sql: str, binds: Sequence[Any] = ()) -> int:
            self.call = (sql, tuple(binds))
            return 1

    sql, binds = entry_pairs(case.scenario[index].get(member), "postgres")[statement]
    capture = Capture()
    CaseExecution(case, capture).execute(sql, binds)
    assert capture.call is not None
    return capture.call


def _uncommitted_write_then_reference_sql_case() -> Case:
    """One `uow` group that applies an UNCOMMITTED write then a mid-group find
    carrying ``referenceSql``.

    The read-your-own-writes oracle shape, which the corpus authors only inside a
    streamed delivery: both the golden read and the independent oracle MUST observe
    the same in-transaction state, so both MUST run on the group's own session.
    """
    from reference_harness.case import load_model

    find = "select t0.id, t0.owner, t0.balance, t0.version from px.account t0 where t0.id = ?"
    raw: dict[str, Any] = {
        "model": "models/account.yaml",
        "tags": ["m-unit-work"],
        "shape": "scenario",
        "when": {
            "scenario": [
                {
                    "uow": "g",
                    "write": [
                        {
                            "mutation": "amend",
                            "entity": "Account",
                            "rows": [{"id": 2, "balance": "249.00"}],
                        }
                    ],
                    "databaseCalls": 0,
                },
                {
                    "uow": "g",
                    "objectQuery": {
                        "target": "Account",
                        "predicate": {"eq": {"path": "Account.id", "value": 2}},
                    },
                    "databaseCalls": 2,
                    "flush": [
                        {
                            "sql": {"postgres": "update px.account set balance = ? where id = ?"},
                            "binds": ["249.00", 2],
                        }
                    ],
                    "statements": [{"sql": {"postgres": find}, "binds": [2]}],
                    "referenceSql": "select * from px.account where id = 2",
                },
            ]
        },
        "then": {"databaseCalls": 2},
    }
    return Case(
        path=Path("m-unit-work-998-synthetic.yaml"),
        raw=raw,
        model=load_model(COMPATIBILITY_ROOT, "models/account.yaml"),
    )


# --- a direct predicate write's stated count --------------------------------


def test_a_predicate_writes_stated_count_is_what_its_statement_reports(corpus_case) -> None:
    case = corpus_case("m-predicate-write-005-predicate-delete-readless.yaml")
    (observed,) = _observed(case)
    # The step's reference oracle reads the same rows its find observed.
    with ScriptedProvider(script=[Affected(2), observed, observed]) as db:
        assert_unit_work_scenario(case, db)


def test_a_predicate_write_whose_statement_reports_another_count_is_refused(corpus_case) -> None:
    case = corpus_case("m-predicate-write-005-predicate-delete-readless.yaml")
    with (
        pytest.raises(CaseFailure, match="returns 2, and its statement reported 1"),
        ScriptedProvider(script=[Affected(1)]) as db,
    ):
        assert_unit_work_scenario(case, db)


def test_an_empty_predicate_write_states_the_zero_it_runs_no_statement_for(corpus_case) -> None:
    case = corpus_case("m-predicate-write-050-predicate-amend-assigning-nothing-is-dropped.yaml")
    (observed,) = _observed(case)
    with ScriptedProvider(script=[observed, observed]) as db:
        assert_unit_work_scenario(case, db)


def test_a_grouped_predicate_writes_count_is_its_own_statements(corpus_case) -> None:
    # The group's earlier insert reports its own row; the predicate update after
    # it reports every row it matched, the one it left unchanged included.
    case = corpus_case(
        "m-execution-lifecycle-011-a-predicate-write-flushes-what-its-unit-buffered.yaml"
    )
    with (
        pytest.raises(CaseFailure, match="returns 3, and its statement reported 2"),
        ScriptedProvider(script=[Affected(1), Affected(2)]) as db,
    ):
        assert_unit_work_scenario(case, db)
