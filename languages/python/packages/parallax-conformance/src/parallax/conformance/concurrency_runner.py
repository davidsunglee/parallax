from __future__ import annotations

import contextlib
import threading
import time
from collections.abc import Callable, Mapping, Sequence
from dataclasses import dataclass, field, replace
from typing import Protocol, cast

from parallax.conformance import case_format
from parallax.core.internal.db_error import DatabaseError
from parallax.core.internal.db_port import (
    Bind,
    DocumentReadOrdinals,
    IsolationLevel,
    MappingRow,
    Row,
)
from parallax.core.internal.dialect import Dialect
from parallax.postgres import isolation_spelling

__all__ = [
    "ConcurrencyStep",
    "NodeOutcome",
    "RoundsRun",
    "RoundsSession",
    "lock_waits_on",
    "parse_rounds",
    "run_rounds",
]

# Postgres session-scoped lock-contention tuning (m-case-format "Error cases":
# the provider seam's `open_session` applies "the dialect's lock-contention
# tuning ... so a blocked lock fails fast"). Long enough that a genuinely
# admitted (non-blocking) statement never spuriously times out, short enough
# that a genuinely blocked one (m-concurrency-050's contended writer) fails
# fast rather than hanging the suite.
#
# BOTH values are load-bearing, and `_DEADLOCK_TIMEOUT` MUST stay strictly
# BELOW `_LOCK_TIMEOUT`. The reason is a timer race inside Postgres, not a
# preference: when a backend begins waiting for a lock, `ProcSleep`
# (`src/backend/storage/lmgr/proc.c`, read at 16.4) arms the DEADLOCK_TIMEOUT
# and LOCK_TIMEOUT interval timers TOGETHER, as two independent timers, and
# whichever fires first wins outright -- ABRIDGED below, `...` marks dropped
# lines (the local declaration and each entry's `.type = TMPARAM_AFTER`):
#
#     if (LockTimeout > 0) {
#         ...
#         timeouts[0].id = DEADLOCK_TIMEOUT; ... timeouts[0].delay_ms = DeadlockTimeout;
#         timeouts[1].id = LOCK_TIMEOUT;     ... timeouts[1].delay_ms = LockTimeout;
#         enable_timeouts(timeouts, 2);
#     } else
#         enable_timeout_after(DEADLOCK_TIMEOUT, DeadlockTimeout);
#
# -- so with `lock_timeout` strictly BELOW `deadlock_timeout`, LOCK_TIMEOUT
# fires first, `LockErrorCleanup` pulls the backend out of the wait queue, and
# `CheckDeadLock` never runs at all. (At EQUAL deadlines 16.4 happens to favor
# DEADLOCK_TIMEOUT on timeout-ID priority, so equality works today -- but that
# is timer-ID ordering, not a documented guarantee, so keep a real margin.)
# `deadlock_timeout` is ONLY a delay before the detector runs; by itself it
# aborts nothing. The consequence is that a GENUINE deadlock cycle
# (m-db-error-004 / m-db-error-005) stops producing one `40P01` / `deadlock`
# victim and instead surfaces as TWO `55P03` / `lockWaitTimeout` errors --
# breaking those cases' grading, since exactly one node across the whole
# choreography may raise. Postgres's manual does not state this interaction;
# it follows from the timer arming above.
#
# So lowering the lock-wait budget from the former 2000ms (with
# `deadlock_timeout` left at the server default of 1s, comfortably below it)
# REQUIRES lowering the detector delay in step. 100ms/250ms keeps the same
# order-of-magnitude separation the 1s/2000ms pair had, while letting an
# intentionally-blocked case fail in a quarter second instead of two.
_DEADLOCK_TIMEOUT: str = "100ms"
_LOCK_TIMEOUT: str = "250ms"

# A blocking step's statement waits on its peer by design, so its session's
# budget must outlast the rounds until the peer releases the lock. The runner's
# bound on seeing the wait begin and end outlasts that budget, so a wait no peer
# releases surfaces as the statement's own lock-timeout error.
_BLOCKING_LOCK_TIMEOUT_SECONDS: int = 10
_BLOCKING_STEP_BOUND_SECONDS: float = _BLOCKING_LOCK_TIMEOUT_SECONDS + 2.0
_LOCK_WAIT_POLL_SECONDS: float = 0.01

_LOCK_WAITS: str = (
    "select count(*) from pg_stat_activity "
    "where datname = current_database() and wait_event_type = 'Lock'"
)

_NODES: tuple[str, ...] = ("A", "B")


class RoundsSession(Protocol):
    """The narrow view this runner takes of one node's own scoped session.

    A node's session is a
    :class:`~parallax.conformance._database_control.DriverControl` the caller
    opened, and this states only what the choreography drives: `execute` /
    `execute_write` — never `transaction`, since a non-autocommit session's own
    connection life IS its unit of work here — the dialect its statements are
    spelled in (a caller cannot drive `execute` correctly without knowing the
    SQL spelling of the connection behind it), and `close`, because this runner
    MUST release each session once a case's choreography finishes, successfully
    or not: a leaked open transaction still holds its locks and blocks the NEXT
    case's schema reset.
    """

    @property
    def dialect(self) -> Dialect: ...

    def execute(
        self,
        sql: str,
        binds: Sequence[Bind],
        document_reads: Sequence[DocumentReadOrdinals] = (),
    ) -> list[Row]: ...

    def execute_write(self, sql: str, binds: Sequence[Bind]) -> int: ...

    def close(self) -> None: ...


@dataclass(frozen=True, slots=True)
class ConcurrencyStep:
    """One node's own step within one round (`m-case-format` `concurrencyStep`).

    ``kind`` is ``None`` for an `error`-shape statement step (whose only assertion
    is the classified error the contention round raises); `concurrencySuccess`
    declares it on every present step (`"read"` / `"write"`). ``"commit"`` is the
    one kind that carries no ``statements``: it ends the node's held transaction
    where the choreography says so, and is legal on both shapes. ``raises`` is
    whether an `error`-shape step is marked to raise the case's error on the
    dialect it was parsed for; the marked steps are the contention round.
    """

    statements: tuple[tuple[str, tuple[Bind, ...]], ...]
    kind: str | None
    expect_rows: tuple[Mapping[str, object], ...] | None
    blocks: bool = False
    affected_rows: tuple[int, ...] | None = None
    raises: bool = False


def _statement_entries(raw: object, dialect_name: str) -> tuple[tuple[str, tuple[Bind, ...]], ...]:
    entries = cast("list[Mapping[str, object]]", raw)
    out: list[tuple[str, tuple[Bind, ...]]] = []
    for entry in entries:
        sql = entry["sql"]
        text = cast("Mapping[str, str]", sql)[dialect_name] if isinstance(sql, Mapping) else sql
        raw_binds = entry.get("binds", [])
        selected_binds = (
            cast("Mapping[str, list[Bind]]", raw_binds)[dialect_name]
            if isinstance(raw_binds, Mapping)
            else cast("list[Bind]", raw_binds)
        )
        binds = tuple(selected_binds)
        out.append((cast("str", text), binds))
    return tuple(out)


def _marked_to_raise(raises: object, dialect_name: str) -> bool:
    if isinstance(raises, Mapping):
        return cast("Mapping[str, object]", raises).get(dialect_name) is True
    return raises is True


def _step(raw: Mapping[str, object], dialect_name: str) -> ConcurrencyStep:
    kind = raw.get("kind")
    expect_rows_raw = raw.get("expectRows")
    expect_rows = (
        tuple(cast("list[Mapping[str, object]]", expect_rows_raw))
        if isinstance(expect_rows_raw, list)
        else None
    )
    affected_rows = raw.get("affectedRows")
    return ConcurrencyStep(
        statements=_statement_entries(raw.get("statements", []), dialect_name),
        kind=cast("str | None", kind) if isinstance(kind, str) else None,
        expect_rows=expect_rows,
        blocks=raw.get("blocks") is True,
        affected_rows=(
            tuple(cast("list[int]", affected_rows)) if isinstance(affected_rows, list) else None
        ),
        raises=_marked_to_raise(raw.get("raises"), dialect_name),
    )


def parse_rounds(
    case: case_format.Case, dialect_name: str
) -> tuple[dict[str, ConcurrencyStep], ...]:
    """A case's own `when.concurrency.rounds`, in authored order — each round a
    dict keyed by the PRESENT node labels only (`m-case-format`: "a node
    absent from a round is idle")."""
    when = cast("Mapping[str, object]", case.document["when"])
    concurrency = cast("Mapping[str, object]", when["concurrency"])
    raw_rounds = cast("list[Mapping[str, object]]", concurrency["rounds"])
    rounds: list[dict[str, ConcurrencyStep]] = []
    for raw_round in raw_rounds:
        round_steps: dict[str, ConcurrencyStep] = {}
        for node in _NODES:
            raw_step = raw_round.get(node)
            if raw_step is not None:
                round_steps[node] = _step(cast("Mapping[str, object]", raw_step), dialect_name)
        rounds.append(round_steps)
    return tuple(rounds)


@dataclass(frozen=True, slots=True)
class NodeOutcome:
    """One node's own outcome for one round: the rows its statements returned
    (empty for a pure-DML step, or a step that never ran because the case
    declared none this round) and, for a `write` step, each statement's
    affected-row count, XOR the `DatabaseError` its LAST statement raised —
    never both. ``waited`` is whether a blocking step was seen waiting on a
    lock, and ``None`` for every other step. ``presented`` is how many of its
    statements reached the port, one that raised included."""

    rows: tuple[MappingRow, ...] = ()
    error: DatabaseError | None = None
    affected: tuple[int, ...] = ()
    waited: bool | None = None
    presented: int = 0


@dataclass(frozen=True, slots=True)
class RoundsRun:
    """The rounds runner's own raw report: one :class:`NodeOutcome` per
    PRESENT (round, node) pair, keyed exactly as :func:`parse_rounds`'s own
    round dicts are — grading (error classification / `expectRows`) is the
    caller's job."""

    rounds: tuple[dict[str, NodeOutcome], ...]


def _execute_step(session: RoundsSession, step: ConcurrencyStep) -> NodeOutcome:
    """Run one step's statements VERBATIM on ``session`` (`m-case-format`'s
    own case contract for this shape), reporting the LAST statement's rows
    and each `write` statement's affected-row count.

    Each canonical `?`-placeholder golden statement reaches the port unchanged,
    so :func:`parse_rounds`'s own report stays the canonical golden text.
    `kind: "write"` calls `execute_write` (the DML verb, m-db-port); every
    other step (a `kind: "read"` step, or a `kind`-less `error`-shape step —
    a SELECT observing a held lock, or the contention round's own trigger
    DML) calls `execute`: `PostgresAdapter.execute` degrades to an empty
    list when the statement returns no rows (`cursor.description is None`),
    so it is a safe, verb-blind way to run either a read OR the case's
    authored DML without SQL-verb sniffing (`m-case-format`'s own `kind`
    discriminator is what exists to replace that, for the ONE shape —
    `concurrencySuccess` — whose grading needs the distinction at all).

    A `kind: "commit"` step runs the node's own COMMIT — through `execute`
    rather than the raw driver connection, so a commit-time error crosses the
    port translated exactly like any other. It carries no authored statement,
    because ending a transaction is boundary mechanics no golden SQL states.
    """
    rows: tuple[MappingRow, ...] = ()
    affected: list[int] = []
    presented = 0
    try:
        if step.kind == "commit":
            session.execute("commit", [])
        for sql, binds in step.statements:
            presented += 1
            if step.kind == "write":
                affected.append(session.execute_write(sql, binds))
            else:
                raw_rows = session.execute(sql, binds)
                if step.expect_rows is not None:
                    rows = _named_rows(raw_rows, step.expect_rows)
    except DatabaseError as exc:
        return NodeOutcome(error=exc, presented=presented)
    return NodeOutcome(rows=rows, affected=tuple(affected), presented=presented)


def _named_rows(
    raw_rows: Sequence[Row], expected: Sequence[Mapping[str, object]]
) -> tuple[MappingRow, ...]:
    """Name each returned row's cells by the expected rows' keys.

    A read expecting no rows names cells by position, so any row it did return
    still fails the comparison rather than vanishing for want of a key.
    """
    keys = tuple(expected[0]) if expected else None
    return tuple(
        dict(zip(keys, row, strict=True))
        if keys is not None
        else {str(position): value for position, value in enumerate(row)}
        for row in raw_rows
    )


def _empty_outcomes() -> dict[int, NodeOutcome]:
    return {}


@dataclass(slots=True)
class _WorkerResult:
    outcomes: dict[int, NodeOutcome] = field(default_factory=_empty_outcomes)
    failure: BaseException | None = None


def _commit_of_an_abandoned_transaction(result: _WorkerResult, step: ConcurrencyStep) -> bool:
    """Whether ``step`` is a commit whose node already recorded a failure.

    The database aborted that node's transaction when it raised, so a COMMIT
    against it answers with the abort rather than with anything the choreography
    is asking about — a second recorded error standing in front of the genuine
    one. The node has nothing left to commit either way.
    """
    return step.kind == "commit" and any(
        outcome.error is not None for outcome in result.outcomes.values()
    )


def _prepare_peer_session(session: RoundsSession, isolation: IsolationLevel | None) -> None:
    # The isolation override (when present) MUST run first: a peer
    # session's whole choreography is ONE continuous transaction
    # (`RoundsSession`'s own docstring), and the SQL-standard `SET
    # TRANSACTION ISOLATION LEVEL` is only legal as a transaction's
    # OWN first statement — never after `deadlock_timeout` /
    # `lock_timeout` (plain session GUCs, safe at any point) have
    # already opened it.
    if isolation is not None:
        spelling = isolation_spelling(isolation)
        session.execute(f"set transaction isolation level {spelling}", [])
    # Then both lock-contention GUCs, `deadlock_timeout` FIRST and
    # strictly BELOW `lock_timeout` -- see the constants' own timer-race
    # derivation. (Their relative order here is immaterial; their
    # relative VALUES are not.)
    session.execute(f"set deadlock_timeout = '{_DEADLOCK_TIMEOUT}'", [])
    session.execute(f"set lock_timeout = '{_LOCK_TIMEOUT}'", [])


def _raise_originating_failure(results: Mapping[str, _WorkerResult]) -> None:
    failures: dict[str, BaseException] = {}
    for node in _NODES:
        failure = results[node].failure
        if failure is not None:
            failures[node] = failure
    if not failures:
        return
    originating_node = next(
        (node for node in failures if not isinstance(failures[node], threading.BrokenBarrierError)),
        next(iter(failures)),
    )
    originating = failures[originating_node]
    # `from None` when no OTHER node also failed (never reachable under
    # this module's own 2-node barrier — any genuine failure always
    # aborts the barrier for the partner too, `threading.Barrier.abort`'s
    # own documented effect — kept for defensive honesty rather than
    # assumed): explicit "no cause", never an implicit, confusing one.
    secondary = next((exc for node, exc in failures.items() if node != originating_node), None)
    raise originating from secondary


def lock_waits_on(control: RoundsSession) -> Callable[[], int]:
    """How many backends of ``control``'s database wait for a lock, read through
    ``control`` — an autocommit session of its own, so each read sees the wait
    as it stands now."""

    def count() -> int:
        (row,) = control.execute(_LOCK_WAITS, [])
        return int(cast("int", row[0]))

    return count


@dataclass(slots=True)
class _Blocked:
    """A blocking step's statement still running on a thread of its own."""

    index: int
    thread: threading.Thread
    waited: bool
    finished: list[NodeOutcome | BaseException]


def _start_blocking(
    session: RoundsSession, step: ConcurrencyStep, index: int, lock_waits: Callable[[], int]
) -> _Blocked:
    """Issue a blocking step's statement and return once the engine reports a
    lock wait, the statement finished without one, or the bound passed."""
    session.execute(f"set lock_timeout = '{_BLOCKING_LOCK_TIMEOUT_SECONDS}s'", [])
    finished: list[NodeOutcome | BaseException] = []

    def run() -> None:
        try:
            finished.append(_execute_step(session, step))
        except BaseException as exc:  # handed to the node's own thread by _finish
            finished.append(exc)

    thread = threading.Thread(target=run, name="concurrency-blocked", daemon=True)
    thread.start()
    deadline = time.monotonic() + _BLOCKING_STEP_BOUND_SECONDS
    while thread.is_alive() and time.monotonic() < deadline:
        if lock_waits() > 0:
            return _Blocked(index, thread, True, finished)
        time.sleep(_LOCK_WAIT_POLL_SECONDS)
    return _Blocked(index, thread, False, finished)


def _finish(blocked: _Blocked, result: _WorkerResult) -> None:
    blocked.thread.join(timeout=_BLOCKING_STEP_BOUND_SECONDS)
    if blocked.thread.is_alive():
        raise RuntimeError(
            f"round {blocked.index}: a blocking step's statement never finished — "
            "no peer step released the lock it waits on"
        )
    (outcome,) = blocked.finished
    if isinstance(outcome, BaseException):
        raise outcome
    result.outcomes[blocked.index] = replace(outcome, waited=blocked.waited)


def _walk_rounds(
    node: str,
    rounds: Sequence[Mapping[str, ConcurrencyStep]],
    session: RoundsSession,
    result: _WorkerResult,
    barrier: threading.Barrier,
    lock_waits: Callable[[], int],
) -> None:
    """One node's walk through every round, meeting its partner at the barrier
    before and after each."""
    blocked: _Blocked | None = None
    for index, round_steps in enumerate(rounds):
        barrier.wait()
        step = round_steps.get(node)
        if step is not None and blocked is not None:
            _finish(blocked, result)
            blocked = None
        if step is not None and not _commit_of_an_abandoned_transaction(result, step):
            if step.blocks:
                blocked = _start_blocking(session, step, index, lock_waits)
            else:
                result.outcomes[index] = _execute_step(session, step)
        barrier.wait()
    if blocked is not None:
        _finish(blocked, result)


def _crowded_blocking_round(rounds: Sequence[Mapping[str, ConcurrencyStep]]) -> int | None:
    """The first round whose blocking step a peer statement could wait beside."""
    outstanding: set[str] = set()
    for index, round_steps in enumerate(rounds):
        outstanding.difference_update(round_steps)
        for node, step in round_steps.items():
            if step.blocks and (len(round_steps) > 1 or outstanding):
                return index
            if step.blocks:
                outstanding.add(node)
    return None


def run_rounds(
    rounds: Sequence[Mapping[str, ConcurrencyStep]],
    control_factory: Callable[[], RoundsSession],
    *,
    isolation: IsolationLevel | None = None,
    lock_waits: Callable[[], int] | None = None,
) -> RoundsRun:
    """Drive ``rounds`` over two independently-held peer sessions (the
    m-concurrency behavioral matrix and `m-db-error`'s own five two-session
    error cases; `m-case-format` "Error cases" / "concurrencySuccess").

    ``isolation`` is the portable Isolation Level the case resolves — its
    `when.uow.isolation`, else its root's `given.databaseOptions.isolation`,
    else Read Committed, the value
    :func:`~parallax.conformance.case_format.effective_options` calculates —
    spelled for this engine and applied to BOTH sessions as the SQL-standard
    `SET TRANSACTION ISOLATION LEVEL` — deliberately the very FIRST statement
    either session issues (before even the lock-contention GUCs), since a peer
    session's whole choreography is ONE continuous transaction and that verb is
    only legal as a transaction's own first statement. ``None`` issues no
    statement at all and keeps the driver's own default, for a caller that
    stands in for no transaction.

    Opens exactly two sessions via ``control_factory`` (never constructs a
    connection itself) with INCREMENTAL protection (`contextlib.ExitStack`):
    a session is registered for close the
    MOMENT it opens, so a second-peer construction failure — or a
    lock-contention-tuning failure on either session — closes every session
    successfully opened so far rather than leaking the first. Once both are
    open and tuned, runs one persistent worker thread per node: each thread
    walks every round in order, executing its own node's step (when present)
    and synchronizing with its partner at a `threading.Barrier(2)` BEFORE and
    AFTER each round — so a round with only one active node still waits for
    its idle partner to reach the SAME boundary (no round starts before the
    previous one is fully finished on BOTH sides), while a round where BOTH
    nodes act races them genuinely (the classic two-session contention
    shape). A raised `DatabaseError` is CAUGHT and recorded as that node's
    own outcome for the round (never re-raised across the thread boundary,
    and never aborting the choreography — the whole point of the error
    shape is to observe exactly which node's statement raised, then finish
    the round cleanly); any OTHER exception aborts the barrier for the
    partner thread — whose own `wait()` then raises a SECONDARY
    `BrokenBarrierError`, never the genuine defect — and is recorded exactly
    like the genuine one. Both sessions are closed unconditionally before
    returning (releasing every lock so the caller's NEXT case can reset the
    schema).

    Once both workers join, the ORIGINATING failure — never a partner's
    barrier-break echo — is what raises: if a node's own recorded failure is
    itself a `BrokenBarrierError`, it is presumed secondary to the OTHER
    node's own (whichever failure is not itself a `BrokenBarrierError` wins;
    if both are, or neither is, `_NODES` order breaks the tie, matching the
    prior behavior), with the secondary chained as its `__cause__` so it stays
    visible in the traceback.

    A blocking step (`m-case-format` *Error cases*) lifts its session's
    lock-wait budget, issues its statement on a thread of its own, and ends
    its round once ``lock_waits`` — the count of this database's backends
    waiting for a lock, which a choreography with a blocking step requires —
    reports the wait. Because that count is the database's, a blocking step
    must wait alone: a choreography with a peer step in its round, or a peer
    blocking step still outstanding, raises ``ValueError``. The node's next
    step, and the end of the choreography, wait for the statement to finish;
    its outcome lands on the round that authored it, carrying whether the wait
    was seen.
    """
    if lock_waits is None and any(step.blocks for steps in rounds for step in steps.values()):
        raise ValueError("a choreography with a blocking step needs lock_waits to observe it")
    crowded = _crowded_blocking_round(rounds)
    if crowded is not None:
        raise ValueError(
            f"round {crowded}: a blocking step must wait alone — lock_waits counts every "
            "waiting backend, so no peer step may share its round or still be blocked"
        )
    with contextlib.ExitStack() as stack:
        sessions: dict[str, RoundsSession] = {}
        for node in _NODES:
            session = control_factory()
            stack.callback(session.close)
            sessions[node] = session
        for session in sessions.values():
            _prepare_peer_session(session, isolation)

        barrier = threading.Barrier(len(_NODES))
        results: dict[str, _WorkerResult] = {node: _WorkerResult() for node in _NODES}
        polling = threading.Lock()

        def waiting_backends() -> int:
            assert lock_waits is not None
            with polling:
                return lock_waits()

        def worker(node: str) -> None:
            result = results[node]
            try:
                _walk_rounds(node, rounds, sessions[node], result, barrier, waiting_backends)
            except BaseException as exc:
                result.failure = exc
                barrier.abort()

        threads = [
            threading.Thread(target=worker, args=(node,), name=f"concurrency-{node}")
            for node in _NODES
        ]
        for thread in threads:
            thread.start()
        for thread in threads:
            thread.join()

    _raise_originating_failure(results)
    return RoundsRun(
        rounds=tuple(
            {
                node: results[node].outcomes[index]
                for node in _NODES
                if index in results[node].outcomes
            }
            for index in range(len(rounds))
        )
    )
