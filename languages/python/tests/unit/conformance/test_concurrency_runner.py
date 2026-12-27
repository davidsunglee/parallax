"""``parallax.conformance.concurrency_runner`` unit tests (m-concurrency
behavioral matrix, Docker-free fake peer sessions).

Pins the pure `when.concurrency.rounds` parsing and the rounds runner's own
choreography (thread/barrier round-boundary protocol, per-node
`DatabaseError` capture, unconditional session teardown) as far as fakes
allow; the real two-session Postgres proof lives in
``tests/compatibility/test_run_sweep.py``.
"""

from __future__ import annotations

import threading
from collections.abc import Sequence
from pathlib import Path
from typing import Any

import pytest

from parallax.conformance import case_format, concurrency_runner
from parallax.conformance.concurrency_runner import ConcurrencyStep, RoundsRun
from parallax.core.internal.db_error import DatabaseError
from parallax.core.internal.db_port import Row
from parallax.core.internal.dialect import POSTGRES, Dialect


def _case(document: dict[str, Any], *, case_id: str = "m-concurrency-944") -> case_format.Case:
    return case_format.Case(
        path=Path(f"{case_id}.yaml"),
        case_id=case_id,
        shape="error",
        tags=("m-concurrency", "slice-snapshot-1"),
        model="models/account.yaml",
        document=document,
    )


# --------------------------------------------------------------------------- #
# parse_rounds: when.concurrency.rounds -> the per-node step plan.            #
# --------------------------------------------------------------------------- #
def test_parse_rounds_reads_node_presence_and_dialect_keyed_sql() -> None:
    case = _case(
        {
            "when": {
                "concurrency": {
                    "rounds": [
                        {
                            "A": {
                                "statements": [
                                    {
                                        "sql": {"postgres": "select 1 for share of t0"},
                                        "binds": {
                                            "postgres": ["detail", 2],
                                            "mariadb": ["$.detail", 2],
                                        },
                                    }
                                ]
                            }
                        },
                        {
                            "B": {
                                "statements": [{"sql": {"postgres": "update px.t set x = 1"}}],
                            }
                        },
                    ]
                }
            }
        }
    )
    rounds = concurrency_runner.parse_rounds(case, "postgres")
    assert len(rounds) == 2
    assert set(rounds[0]) == {"A"}
    assert set(rounds[1]) == {"B"}
    assert rounds[0]["A"].statements == (("select 1 for share of t0", ("detail", 2)),)
    assert rounds[0]["A"].kind is None
    assert rounds[0]["A"].expect_rows is None
    # A statement with no authored `binds` defaults to the empty tuple.
    assert rounds[1]["B"].statements == (("update px.t set x = 1", ()),)


def test_parse_rounds_reads_kind_and_expect_rows_for_concurrency_success() -> None:
    case = _case(
        {
            "when": {
                "concurrency": {
                    "rounds": [
                        {
                            "A": {
                                "statements": [{"sql": {"postgres": "select 1"}}],
                                "kind": "read",
                                "expectRows": [{"id": 2}],
                            },
                            "B": {
                                "statements": [{"sql": {"postgres": "update px.t set x = 1"}}],
                                "kind": "write",
                            },
                        }
                    ]
                }
            }
        }
    )
    (round0,) = concurrency_runner.parse_rounds(case, "postgres")
    assert round0["A"].kind == "read"
    assert round0["A"].expect_rows == ({"id": 2},)
    assert round0["B"].kind == "write"
    assert round0["B"].expect_rows is None


def test_parse_rounds_reads_a_commit_step_that_authors_no_statement() -> None:
    case = _case(
        {
            "when": {
                "uow": {"isolation": "serializable"},
                "concurrency": {
                    "rounds": [
                        {"A": {"statements": [{"sql": {"postgres": "select 1"}}]}},
                        {"A": {"kind": "commit"}},
                    ]
                },
            }
        }
    )
    _, round1 = concurrency_runner.parse_rounds(case, "postgres")
    assert round1["A"].kind == "commit"
    assert round1["A"].statements == ()
    assert round1["A"].expect_rows is None


# --------------------------------------------------------------------------- #
# run_rounds: the thread/barrier choreography over fake node sessions.        #
# --------------------------------------------------------------------------- #
class _FakeSession:
    """A fake `RoundsSession`: records every call, optionally raises a scripted
    `DatabaseError` on a matching statement, never blocks."""

    dialect: Dialect = POSTGRES

    def __init__(self, *, raises_on: str | None = None, error: DatabaseError | None = None) -> None:
        self.calls: list[tuple[str, str, tuple[Any, ...]]] = []
        self.closed = False
        self._raises_on = raises_on
        self._error = error

    def execute(
        self, sql: str, binds: Sequence[Any], document_reads: Sequence[int] = ()
    ) -> list[Row]:
        self.calls.append(("execute", sql, tuple(binds)))
        if self._raises_on is not None and self._raises_on in sql:
            assert self._error is not None
            raise self._error
        return [(2,)] if "select" in sql else []

    def execute_write(self, sql: str, binds: Sequence[Any]) -> int:
        self.calls.append(("execute_write", sql, tuple(binds)))
        if self._raises_on is not None and self._raises_on in sql:
            assert self._error is not None
            raise self._error
        return 1

    def close(self) -> None:
        self.closed = True


def _rounds(*specs: dict[str, ConcurrencyStep]) -> tuple[dict[str, ConcurrencyStep], ...]:
    return tuple(specs)


def _is_session_setup(sql: str) -> bool:
    """True for the per-session setup statements `run_rounds` issues BEFORE the
    authored rounds -- the optional `set transaction isolation level ...`
    override plus both lock-contention GUCs. The hand-rolled fakes below use
    this to let setup through untouched and act only on a genuine authored
    step. Deliberately a `set `-prefix test rather than a `"lock_timeout" in
    sql` substring: `"lock_timeout"` is also a substring of
    `"deadlock_timeout"`, so a substring guard would keep working here for the
    wrong reason and would silently stop matching if either GUC were renamed.
    No authored step in this module's corpus begins with `set ` (a DML
    `update px.t set x = 1` does not).
    """
    return sql.startswith("set ")


def test_run_rounds_applies_both_contention_gucs_to_both_sessions() -> None:
    # With no isolation override the setup is EXACTLY the two lock-contention
    # GUCs, in full. `deadlock_timeout` must be strictly BELOW `lock_timeout`:
    # Postgres arms both interval timers together at wait start, so a
    # `lock_timeout` at or under `deadlock_timeout` preempts the deadlock
    # detector entirely and a genuine cycle surfaces as two `55P03`
    # lock-wait errors instead of one `40P01` victim.
    a, b = _FakeSession(), _FakeSession()
    peers = iter([a, b])
    concurrency_runner.run_rounds(_rounds({}), lambda: next(peers))
    for session in (a, b):
        assert session.calls == [
            ("execute", "set deadlock_timeout = '100ms'", ()),
            ("execute", "set lock_timeout = '250ms'", ()),
        ]


def test_run_rounds_dispatches_read_and_write_kinds_to_the_right_verb() -> None:
    a, b = _FakeSession(), _FakeSession()
    peers = iter([a, b])
    rounds = _rounds(
        {
            "A": ConcurrencyStep(
                statements=(("select 1", ()),), kind="read", expect_rows=({"id": 2},)
            ),
            "B": ConcurrencyStep(
                statements=(("update px.t set x = 1", ()),), kind="write", expect_rows=None
            ),
        }
    )
    run = concurrency_runner.run_rounds(rounds, lambda: next(peers))
    assert len(run.rounds) == 1
    assert run.rounds[0]["A"].rows == ({"id": 2},)
    assert run.rounds[0]["A"].error is None
    assert run.rounds[0]["B"].rows == ()
    assert run.rounds[0]["B"].error is None
    # `A`'s statement dispatched via `execute` (a read); `B`'s via `execute_write`.
    # Both lists open with the two contention-GUC SETs.
    assert [call[0] for call in a.calls] == [
        "execute",
        "execute",
        "execute",
    ]  # deadlock_timeout SET, lock_timeout SET, then the read
    assert [call[0] for call in b.calls] == ["execute", "execute", "execute_write"]


def test_run_rounds_an_undeclared_kind_step_executes_verbatim() -> None:
    # The `error` shape's own steps carry no `kind` (m-case-format); both a
    # SELECT and an UPDATE reach `execute` uniformly (no SQL-verb sniffing).
    a, b = _FakeSession(), _FakeSession()
    peers = iter([a, b])
    rounds = _rounds(
        {
            "A": ConcurrencyStep(
                statements=(("select 1 for share of t0", (2,)),), kind=None, expect_rows=None
            )
        },
        {
            "B": ConcurrencyStep(
                statements=(("update px.account set balance = ?", (999,)),),
                kind=None,
                expect_rows=None,
            )
        },
    )
    run = concurrency_runner.run_rounds(rounds, lambda: next(peers))
    assert run.rounds[0]["A"].rows == ()
    # Two contention-GUC SETs, then B's own UPDATE -- via `execute`, not
    # `execute_write`, since the step declares no `kind`.
    assert [call[0] for call in b.calls] == ["execute", "execute", "execute"]


def test_run_rounds_captures_a_database_error_on_its_own_node_and_round() -> None:
    err = DatabaseError(
        category="lockWaitTimeout", native_code="55P03", message="lock wait timeout"
    )
    a = _FakeSession()
    b = _FakeSession(raises_on="update", error=err)
    peers = iter([a, b])
    rounds = _rounds(
        {"A": ConcurrencyStep(statements=(("select 1", ()),), kind=None, expect_rows=None)},
        {
            "B": ConcurrencyStep(
                statements=(("update px.t set x = 1", ()),), kind=None, expect_rows=None
            )
        },
    )
    run = concurrency_runner.run_rounds(rounds, lambda: next(peers))
    assert run.rounds[0]["A"].error is None
    assert "B" not in run.rounds[0]
    assert run.rounds[1]["B"].error is err
    assert "A" not in run.rounds[1]


def test_run_rounds_counts_each_statement_presented_the_raising_one_included() -> None:
    err = DatabaseError(category="deadlock", native_code="40P01", message="deadlock")
    peers = iter([_FakeSession(raises_on="px.b", error=err), _FakeSession()])
    writes = tuple((f"update px.{table} set x = 1", ()) for table in "abc")
    rounds = _rounds(
        {
            node: ConcurrencyStep(statements=writes, kind="write", expect_rows=None)
            for node in ("A", "B")
        },
        {"A": _commit(), "B": _commit()},
    )
    run = concurrency_runner.run_rounds(rounds, lambda: next(peers))
    assert run.rounds[0]["A"].error is err
    assert run.rounds[0]["A"].presented == 2
    assert run.rounds[0]["B"].presented == 3
    assert run.rounds[1]["B"].presented == 0


def test_run_rounds_closes_both_sessions_even_when_one_raises() -> None:
    err = DatabaseError(category="deadlock", native_code="40P01", message="deadlock")
    a = _FakeSession(raises_on="select", error=err)
    b = _FakeSession()
    peers = iter([a, b])
    rounds = _rounds(
        {"A": ConcurrencyStep(statements=(("select 1", ()),), kind=None, expect_rows=None)}
    )
    concurrency_runner.run_rounds(rounds, lambda: next(peers))
    assert a.closed
    assert b.closed


def test_run_rounds_setup_failure_closes_the_already_open_first_session() -> None:
    # A second-session CONSTRUCTION failure must
    # not leak the already-open first session — incremental `ExitStack`
    # protection registers each session for close the moment it opens.
    a = _FakeSession()
    calls = {"n": 0}

    def control_factory() -> Any:
        calls["n"] += 1
        if calls["n"] == 1:
            return a
        raise RuntimeError("the second session never opens")

    with pytest.raises(RuntimeError, match="the second session never opens"):
        concurrency_runner.run_rounds(_rounds({}), control_factory)
    assert a.closed


def test_run_rounds_setup_failure_closes_both_sessions_when_tuning_the_second_fails() -> None:
    # A session that opened successfully but fails its OWN lock-contention
    # TUNING is still "successfully opened" — it and its already-tuned
    # partner both close (the same incremental protection, one step later).
    err = DatabaseError(category="connectionDead", native_code="XX000", message="tuning failed")
    a = _FakeSession()
    b = _FakeSession(raises_on="lock_timeout", error=err)
    peers = iter([a, b])
    with pytest.raises(DatabaseError):
        concurrency_runner.run_rounds(_rounds({}), lambda: next(peers))
    assert a.closed
    assert b.closed


def test_run_rounds_raises_the_originating_failure_not_a_partners_barrier_break() -> None:
    # When the SECOND-checked node (`B`) is the
    # one with the genuine, unexpected defect and the FIRST-checked node
    # (`A`) merely trips over the resulting `barrier.abort()` (a SECONDARY
    # `BrokenBarrierError`, never a defect of its own — `A` has no round-0
    # step, so it is already blocked at the round's own boundary when `B`
    # aborts), the raised exception must be `B`'s genuine one — never `A`'s
    # masking barrier break (the join/inspect-order bug this remediation
    # fixes) — with the secondary chained as its own `__cause__`.
    class _Broken:
        dialect: Dialect = POSTGRES

        def execute(
            self, sql: str, binds: Sequence[Any], document_reads: Sequence[int] = ()
        ) -> list[Row]:
            if _is_session_setup(sql):
                return []
            raise RuntimeError("B's own genuine defect")

        def execute_write(self, sql: str, binds: Sequence[Any]) -> int:
            return 0

        def close(self) -> None:
            pass

    a = _FakeSession()
    b = _Broken()
    peers = iter([a, b])
    rounds = _rounds(
        {"B": ConcurrencyStep(statements=(("select 1", ()),), kind=None, expect_rows=None)}
    )
    with pytest.raises(RuntimeError, match="B's own genuine defect") as excinfo:
        concurrency_runner.run_rounds(rounds, lambda: next(peers))
    assert isinstance(excinfo.value.__cause__, threading.BrokenBarrierError)
    assert a.closed


def test_run_rounds_reraises_an_unexpected_non_database_error() -> None:
    # An UNEXPECTED (never a witnessed path) non-`DatabaseError` failure —
    # never caught/recorded as a per-node outcome — aborts the barrier (so
    # the OTHER thread's own `barrier.wait()` never hangs) and re-raises on
    # the caller's thread once both workers join.
    class _Broken:
        dialect: Dialect = POSTGRES

        def execute(
            self, sql: str, binds: Sequence[Any], document_reads: Sequence[int] = ()
        ) -> list[Row]:
            if _is_session_setup(sql):
                return []
            raise RuntimeError("a worker thread's own unexpected defect")

        def execute_write(self, sql: str, binds: Sequence[Any]) -> int:
            return 0

        def close(self) -> None:
            pass

    a = _Broken()
    b = _FakeSession()
    peers = iter([a, b])
    rounds = _rounds(
        {"A": ConcurrencyStep(statements=(("select 1", ()),), kind=None, expect_rows=None)}
    )
    with pytest.raises(RuntimeError, match="unexpected defect"):
        concurrency_runner.run_rounds(rounds, lambda: next(peers))
    assert b.closed


# --------------------------------------------------------------------------- #
# The barrier protocol: a round with only one active node still waits for    #
# its idle partner to reach the SAME round boundary before the next round    #
# starts (m-case-format "the harness ... synchronizes rounds with a          #
# barrier").                                                                  #
# --------------------------------------------------------------------------- #
def test_run_rounds_barrier_blocks_the_next_round_until_both_sides_finish() -> None:
    order: list[str] = []
    order_lock = threading.Lock()
    release = threading.Event()
    started = threading.Event()

    class _NoOpA:
        dialect: Dialect = POSTGRES

        def execute(
            self, sql: str, binds: Sequence[Any], document_reads: Sequence[int] = ()
        ) -> list[Row]:
            if not _is_session_setup(sql):
                with order_lock:
                    order.append("A")
            return []

        def execute_write(self, sql: str, binds: Sequence[Any]) -> int:
            return 0

        def close(self) -> None:
            pass

    class _SlowB:
        dialect: Dialect = POSTGRES

        def execute(
            self, sql: str, binds: Sequence[Any], document_reads: Sequence[int] = ()
        ) -> list[Row]:
            if _is_session_setup(sql):
                return []
            with order_lock:
                order.append("B-start")
            started.set()
            assert release.wait(timeout=5), "the test never released B"
            with order_lock:
                order.append("B-end")
            return []

        def execute_write(self, sql: str, binds: Sequence[Any]) -> int:
            return 0

        def close(self) -> None:
            pass

    sessions = iter([_NoOpA(), _SlowB()])
    rounds = _rounds(
        {"B": ConcurrencyStep(statements=(("select 1", ()),), kind=None, expect_rows=None)},
        {"A": ConcurrencyStep(statements=(("select 2", ()),), kind=None, expect_rows=None)},
    )
    outcome: list[RoundsRun] = []

    def go() -> None:
        outcome.append(concurrency_runner.run_rounds(rounds, lambda: next(sessions)))

    runner = threading.Thread(target=go)
    runner.start()
    assert started.wait(timeout=5), "B never reached its round-0 step"
    with order_lock:
        # A has nothing to do in round 0, but the round-0 END barrier still
        # withholds round 1 (A's own step) until B finishes its held step.
        assert order == ["B-start"]
    release.set()
    runner.join(timeout=5)
    assert order == ["B-start", "B-end", "A"]
    assert outcome[0].rounds[1]["A"].rows == ()


def _commit() -> ConcurrencyStep:
    """An authored `kind: commit` step: no statements, no rows to grade."""
    return ConcurrencyStep(statements=(), kind="commit", expect_rows=None)


def test_run_rounds_issues_the_declared_level_first_in_the_engines_own_spelling() -> None:
    # The declared level is each transaction's OWN first statement -- BEFORE
    # either lock-contention GUC, since `set transaction isolation level` is
    # legal only there -- and reaches the session in Postgres' spelling of the
    # portable value, never in the portable value's own underscored form.
    a, b = _FakeSession(), _FakeSession()
    peers = iter([a, b])
    rounds = _rounds(
        {"A": ConcurrencyStep(statements=(("select 1", ()),), kind=None, expect_rows=None)}
    )
    concurrency_runner.run_rounds(rounds, lambda: next(peers), isolation="repeatable_read")
    assert a.calls == [
        ("execute", "set transaction isolation level repeatable read", ()),
        ("execute", "set deadlock_timeout = '100ms'", ()),
        ("execute", "set lock_timeout = '250ms'", ()),
        ("execute", "select 1", ()),
    ]
    assert b.calls == [
        ("execute", "set transaction isolation level repeatable read", ()),
        ("execute", "set deadlock_timeout = '100ms'", ()),
        ("execute", "set lock_timeout = '250ms'", ()),
    ]


def test_run_rounds_commits_where_the_choreography_authors_a_commit_step() -> None:
    # The commit is a round of the case's own, so it is issued exactly where
    # the case put it and nowhere else -- and a clean commit is recorded on that
    # round like any other step, as an outcome carrying no error.
    a, b = _FakeSession(), _FakeSession()
    peers = iter([a, b])
    rounds = _rounds(
        {"A": ConcurrencyStep(statements=(("select 1", ()),), kind=None, expect_rows=None)},
        {"A": _commit(), "B": _commit()},
    )
    run = concurrency_runner.run_rounds(rounds, lambda: next(peers), isolation="serializable")
    assert a.calls[-1] == ("execute", "commit", ())
    assert b.calls[-1] == ("execute", "commit", ())
    assert len(run.rounds) == 2
    assert run.rounds[1]["A"].error is None
    assert run.rounds[1]["B"].error is None


def test_run_rounds_a_commit_time_error_lands_on_the_round_that_authored_it() -> None:
    err = DatabaseError(category="deadlock", native_code="40001", message="ssi write-skew")
    a = _FakeSession()
    b = _FakeSession(raises_on="commit", error=err)
    peers = iter([a, b])
    rounds = _rounds(
        {"A": ConcurrencyStep(statements=(("select 1", ()),), kind=None, expect_rows=None)},
        {"A": _commit(), "B": _commit()},
    )
    run = concurrency_runner.run_rounds(rounds, lambda: next(peers), isolation="serializable")
    assert run.rounds[1]["B"].error is err
    assert run.rounds[1]["A"].error is None


def test_run_rounds_an_already_errored_node_skips_its_own_authored_commit() -> None:
    # A node whose transaction already aborted during an earlier round must NOT
    # attempt its commit (the database would answer with the abort, never with
    # the genuine contention error already recorded) -- while it still meets its
    # partner at both of that round's barriers, and the healthy partner commits.
    err = DatabaseError(category="deadlock", native_code="40P01", message="deadlock")
    a = _FakeSession(raises_on="update", error=err)
    b = _FakeSession()
    peers = iter([a, b])
    rounds = _rounds(
        {
            "A": ConcurrencyStep(
                statements=(("update px.t set x = 1", ()),), kind=None, expect_rows=None
            )
        },
        {"A": _commit(), "B": _commit()},
    )
    run = concurrency_runner.run_rounds(rounds, lambda: next(peers), isolation="serializable")
    assert run.rounds[0]["A"].error is err
    assert all(call[1] != "commit" for call in a.calls)
    assert b.calls[-1][1] == "commit"
    assert "A" not in run.rounds[1]


def test_parse_rounds_reads_a_blocking_step_and_affected_row_counts() -> None:
    case = _case(
        {
            "when": {
                "concurrency": {
                    "rounds": [
                        {
                            "B": {
                                "kind": "write",
                                "blocks": True,
                                "statements": [{"sql": {"postgres": "delete from px.t"}}],
                                "affectedRows": [2],
                            }
                        },
                        {"A": {"kind": "write", "statements": [{"sql": {"postgres": "x"}}]}},
                    ]
                }
            }
        }
    )
    round0, round1 = concurrency_runner.parse_rounds(case, "postgres")
    assert round0["B"].blocks
    assert round0["B"].affected_rows == (2,)
    assert not round1["A"].blocks
    assert round1["A"].affected_rows is None


def test_parse_rounds_reads_the_steps_marked_to_raise() -> None:
    case = _case(
        {
            "when": {
                "concurrency": {
                    "rounds": [
                        {
                            "A": {"statements": [{"sql": {"postgres": "x"}}]},
                            "B": {
                                "raises": {"postgres": False, "mariadb": True},
                                "statements": [{"sql": {"postgres": "x"}}],
                            },
                        },
                        {
                            "A": {"raises": True, "statements": [{"sql": {"postgres": "y"}}]},
                            "B": {"kind": "commit", "raises": True},
                        },
                        {"A": {"kind": "commit", "raises": {"postgres": True, "mariadb": False}}},
                    ]
                }
            }
        }
    )
    round0, round1, round2 = concurrency_runner.parse_rounds(case, "postgres")
    assert not round0["A"].raises
    assert not round0["B"].raises
    assert round1["A"].raises
    assert round1["B"].raises
    assert round2["A"].raises


def test_run_rounds_reports_each_write_statements_affected_rows() -> None:
    a, b = _FakeSession(), _FakeSession()
    peers = iter([a, b])
    rounds = _rounds(
        {
            "A": ConcurrencyStep(
                statements=(("update px.t set x = 1", ()), ("update px.t set y = 2", ())),
                kind="write",
                expect_rows=None,
            )
        }
    )
    run = concurrency_runner.run_rounds(rounds, lambda: next(peers))
    assert run.rounds[0]["A"].affected == (1, 1)
    assert run.rounds[0]["A"].waited is None


def test_run_rounds_names_the_cells_of_a_row_a_read_expecting_none_returned() -> None:
    a, b = _FakeSession(), _FakeSession()
    peers = iter([a, b])
    rounds = _rounds(
        {"A": ConcurrencyStep(statements=(("select 1", ()),), kind="read", expect_rows=())}
    )
    run = concurrency_runner.run_rounds(rounds, lambda: next(peers))
    assert run.rounds[0]["A"].rows == ({"0": 2},)


def test_run_rounds_refuses_a_blocking_step_it_cannot_observe() -> None:
    rounds = _rounds(
        {
            "A": ConcurrencyStep(
                statements=(("update px.t set x = 1", ()),),
                kind=None,
                expect_rows=None,
                blocks=True,
            )
        }
    )
    with pytest.raises(ValueError, match="lock_waits"):
        concurrency_runner.run_rounds(rounds, lambda: _FakeSession())


class _LockingPair:
    """Two fake sessions sharing one row lock: A's update takes it, B's update
    waits for it until A commits, and the wait is what ``lock_waits`` counts."""

    def __init__(self) -> None:
        self.held = threading.Event()
        self.released = threading.Event()
        self.waiting = 0
        self._guard = threading.Lock()

    def lock_waits(self) -> int:
        with self._guard:
            return self.waiting

    def session(self, node: str) -> Any:
        pair = self

        class _Session:
            dialect: Dialect = POSTGRES

            def __init__(self) -> None:
                self.calls: list[str] = []

            def execute(
                self, sql: str, binds: Sequence[Any], document_reads: Sequence[int] = ()
            ) -> list[Row]:
                self.calls.append(sql)
                if sql == "commit" and node == "A":
                    pair.released.set()
                elif sql.startswith("update") and node == "A":
                    pair.held.set()
                elif sql.startswith("update") and pair.held.is_set():
                    with pair._guard:
                        pair.waiting += 1
                    assert pair.released.wait(timeout=5), "A never committed"
                    with pair._guard:
                        pair.waiting -= 1
                return []

            def execute_write(self, sql: str, binds: Sequence[Any]) -> int:
                self.execute(sql, binds)
                return 1

            def close(self) -> None:
                pass

        return _Session()


def test_run_rounds_ends_a_blocking_round_once_the_wait_is_seen() -> None:
    # B's update waits on A's lock; its round ends on the observed wait, A's
    # commit in the next round releases it, and B's commit after that runs only
    # once the update finished. The outcome lands on the round that authored it.
    pair = _LockingPair()
    sessions = {"A": pair.session("A"), "B": pair.session("B")}
    peers = iter([sessions["A"], sessions["B"]])
    rounds = _rounds(
        {
            "A": ConcurrencyStep(
                statements=(("update px.t set x = 1", ()),), kind="write", expect_rows=None
            )
        },
        {
            "B": ConcurrencyStep(
                statements=(("update px.t set x = 2", ()),),
                kind="write",
                expect_rows=None,
                blocks=True,
            )
        },
        {"A": _commit()},
        {"B": _commit()},
    )
    run = concurrency_runner.run_rounds(rounds, lambda: next(peers), lock_waits=pair.lock_waits)
    assert run.rounds[1]["B"].waited is True
    assert run.rounds[1]["B"].affected == (1,)
    b_calls = sessions["B"].calls
    assert b_calls[-3:] == ["set lock_timeout = '10s'", "update px.t set x = 2", "commit"]


def test_run_rounds_reports_a_blocking_step_that_never_waited() -> None:
    a, b = _FakeSession(), _FakeSession()
    peers = iter([a, b])
    rounds = _rounds(
        {
            "A": ConcurrencyStep(
                statements=(("update px.t set x = 1", ()),),
                kind="write",
                expect_rows=None,
                blocks=True,
            )
        },
        {"B": _commit()},
    )
    run = concurrency_runner.run_rounds(rounds, lambda: next(peers), lock_waits=lambda: 0)
    assert run.rounds[0]["A"].waited is False
    assert run.rounds[0]["A"].affected == (1,)


def test_lock_waits_on_counts_through_the_observer_session() -> None:
    class _Observer(_FakeSession):
        def execute(
            self, sql: str, binds: Sequence[Any], document_reads: Sequence[int] = ()
        ) -> list[Row]:
            self.calls.append(("execute", sql, tuple(binds)))
            return [(3,)]

    observer = _Observer()
    assert concurrency_runner.lock_waits_on(observer)() == 3
    (call,) = observer.calls
    assert "pg_stat_activity" in call[1]
    assert "wait_event_type = 'Lock'" in call[1]


def _blocking_write(sql: str) -> ConcurrencyStep:
    return ConcurrencyStep(statements=((sql, ()),), kind="write", expect_rows=None, blocks=True)


@pytest.mark.parametrize(
    ("rounds", "crowded"),
    [
        (
            (
                {"A": _blocking_write("update px.t set x = 1")},
                {"B": _blocking_write("update px.t set y = 1")},
                {"A": _commit(), "B": _commit()},
            ),
            1,
        ),
        (
            (
                {
                    "A": ConcurrencyStep(
                        statements=(("update px.t set y = 1", ()),), kind="write", expect_rows=None
                    ),
                    "B": _blocking_write("update px.t set x = 1"),
                },
                {"A": _commit()},
                {"B": _commit()},
            ),
            0,
        ),
    ],
    ids=["peer-still-blocked", "peer-in-the-same-round"],
)
def test_run_rounds_refuses_a_blocking_step_that_does_not_wait_alone(
    rounds: tuple[dict[str, ConcurrencyStep], ...], crowded: int
) -> None:
    peers = iter([_FakeSession(), _FakeSession()])
    with pytest.raises(ValueError, match=f"round {crowded}: a blocking step must wait alone"):
        concurrency_runner.run_rounds(rounds, lambda: next(peers), lock_waits=lambda: 1)


def test_run_rounds_reraises_a_blocking_statements_unexpected_failure() -> None:
    class _Broken(_FakeSession):
        def execute_write(self, sql: str, binds: Sequence[Any]) -> int:
            raise RuntimeError("the blocked statement's own defect")

    a, b = _FakeSession(), _Broken()
    peers = iter([a, b])
    rounds = _rounds({"B": _blocking_write("delete from px.t")}, {"A": _commit()})
    with pytest.raises(RuntimeError, match="the blocked statement's own defect"):
        concurrency_runner.run_rounds(rounds, lambda: next(peers), lock_waits=lambda: 0)
    assert a.closed
    assert b.closed


def test_run_rounds_refuses_a_blocking_statement_nothing_releases(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    monkeypatch.setattr(concurrency_runner, "_BLOCKING_STEP_BOUND_SECONDS", 0.05)
    release = threading.Event()

    class _Stuck(_FakeSession):
        def execute_write(self, sql: str, binds: Sequence[Any]) -> int:
            release.wait(timeout=5)
            return 1

    a, b = _FakeSession(), _Stuck()
    peers = iter([a, b])
    rounds = _rounds({"B": _blocking_write("delete from px.t")}, {"A": _commit()})
    try:
        with pytest.raises(
            RuntimeError, match="round 0: a blocking step's statement never finished"
        ):
            concurrency_runner.run_rounds(rounds, lambda: next(peers), lock_waits=lambda: 1)
    finally:
        release.set()


def test_run_rounds_keeps_polling_until_the_wait_is_reported() -> None:
    # The engine reports the wait only on the second look; the round must not end
    # before it, and the statement still finishes once the peer releases it.
    released = threading.Event()
    looks = {"count": 0}

    def lock_waits() -> int:
        looks["count"] += 1
        return 0 if looks["count"] == 1 else 1

    class _Holder(_FakeSession):
        def execute(
            self, sql: str, binds: Sequence[Any], document_reads: Sequence[int] = ()
        ) -> list[Row]:
            if sql == "commit":
                released.set()
            return super().execute(sql, binds, document_reads)

    class _Waiter(_FakeSession):
        def execute_write(self, sql: str, binds: Sequence[Any]) -> int:
            assert released.wait(timeout=5), "the holder never committed"
            return 1

    peers = iter([_Holder(), _Waiter()])
    rounds = _rounds({"B": _blocking_write("delete from px.t")}, {"A": _commit()})
    run = concurrency_runner.run_rounds(rounds, lambda: next(peers), lock_waits=lock_waits)
    assert run.rounds[0]["B"].waited is True
    assert looks["count"] == 2
