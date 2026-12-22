"""The Read Root Execution end to end (m-execution-lifecycle, Docker-free).

A standalone read is the smallest live root there is — one Read over its own
Database Calls — so this is where the activity tree, the Database Call payload,
and the failure attribution are graded, against the events a Provider installed
through ``connect`` actually receives and never against a projection of them.

The default path is here too, because "no Provider installed" is a behavior
rather than an absence: the same code runs, and what it must not do is allocate,
read a clock, or construct anything at all.
"""

from __future__ import annotations

import sys
from collections.abc import Callable, Iterator, Sequence
from contextlib import nullcontext
from decimal import Decimal
from types import MethodType
from typing import Any, Final

import pytest

from parallax.conformance._lifecycle_recording import RecordingLifecycleProvider
from parallax.conformance.scripted_clock import FixedClock
from parallax.core.execution_lifecycle import (
    CausedFailure,
    DatabaseCallFailed,
    DatabaseCallFinished,
    DatabaseCallStarted,
    DatabaseReadCompleted,
    DirectFailure,
    ExecutionEvent,
    ReadFailed,
    ReadFinished,
    ReadStarted,
)
from parallax.core.execution_lifecycle._activity import (
    DeliveryState,
    InstalledLifecycle,
    open_read_root,
)
from parallax.core.internal.base import UsageError
from parallax.core.internal.db_error import DatabaseError
from parallax.core.internal.db_port import (
    Bind,
    DatabaseAdapter,
    DocumentReadOrdinals,
    MappingRow,
    PipelineStatement,
    Row,
)
from parallax.core.internal.dialect import POSTGRES
from parallax.core.internal.sql_gen import LoweredStatement
from parallax.snapshot import ScopedDatabase, connect
from tests._support import mirrored_models as mm
from tests._support.bindings import TEST_BINDING
from tests._support.db_port import (
    ConnectsAsItself,
    Read,
    ReadCall,
    ScriptedAdapter,
)
from tests._support.errors import raises_code
from tests._support.root_ownership import own_root
from tests.unit._transact_support import ACCOUNT, FIXED, NEW_ROW, ORDERS
from tests.unit.core.execution_lifecycle._lifecycle_cost_support import PRESENTED
from tests.unit.memory_instruments import (
    in_a_child_interpreter,
    serve_one_measurement,
    tracked_objects,
)

_ORDER_ROW: MappingRow = {
    "id": 1,
    "name": "Ada",
    "sku": "A-100",
    "qty": 5,
    "price": Decimal("10.50"),
    "active": True,
    "ordered_on": None,
}
_ITEM_ROW: MappingRow = {"id": 11, "order_id": 1, "sku": "x", "quantity": 1, "shipped_on": None}
_TAG_ROW: MappingRow = {"id": 21, "order_id": 1, "label": "urgent", "priority": 2}


class _StaticTarget:
    """An activity target whose spelling costs nothing to read."""

    @property
    def canonical(self) -> str:
        return "ledger.Account"


ACCOUNT_TARGET: Final = _StaticTarget()


def _db(adapter: DatabaseAdapter, provider: Any, model: Any = ACCOUNT) -> ScopedDatabase:
    return own_root(
        connect(
            adapter,
            model,
            clock=FixedClock(FIXED),
            lifecycle_provider=provider,
            binding=TEST_BINDING,
        )
    ).using_database_login()


def _transitions(events: tuple[ExecutionEvent, ...]) -> list[str]:
    return [type(event).__name__ for event in events]


def test_a_call_reports_the_statement_the_port_ran() -> None:
    recorder = RecordingLifecycleProvider()
    port = ScriptedAdapter(Read(rows=[NEW_ROW]))
    _db(port, recorder).find(mm.Account.where(mm.Account.id == 7)).result()
    (root,) = recorder.roots
    read, started, finished = root.events[0], root.events[3], root.events[4]
    assert isinstance(read, ReadStarted)
    assert read.purpose == "typed"
    assert isinstance(started, DatabaseCallStarted)
    assert isinstance(finished, DatabaseCallFinished)
    # Started and Finished report one statement, the canonical one the port
    # received.
    assert finished.statement == started.statement
    (executed,) = (call for call in port.calls if isinstance(call, ReadCall))
    assert started.statement.sql == executed.sql
    assert started.statement.binds == (7,)


class _ScriptedClock:
    """A lifecycle clock that advances only when a test says so."""

    def __init__(self) -> None:
        self.now_ns = 0

    def perf_counter_ns(self) -> int:
        return self.now_ns


_CALL_NS: Final = 3_000_000
_HANDLER_NS: Final = 5_000_000


def test_a_duration_is_the_call_and_excludes_the_handler_time_around_it(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    # The clock starts only after Started has been delivered and stops before
    # Finished is, so a slow Handler cannot inflate the call it observes.
    clock = _ScriptedClock()
    monkeypatch.setattr("parallax.core.execution_lifecycle._activity.time", clock)

    class _TimedPort(ScriptedAdapter):
        def execute(
            self,
            sql: str,
            binds: Sequence[Bind],
            document_reads: Sequence[DocumentReadOrdinals] = (),
            *,
            read_only: bool = False,
        ) -> list[Row]:
            clock.now_ns += _CALL_NS
            return super().execute(sql, binds, document_reads, read_only=read_only)

    class _SlowHandler:
        def __init__(self) -> None:
            self.events: list[ExecutionEvent] = []

        def handle(self, event: ExecutionEvent, /) -> None:
            self.events.append(event)
            clock.now_ns += _HANDLER_NS

    class _Provider:
        def __init__(self, handler: _SlowHandler) -> None:
            self.handler = handler

        def open(self, execution: Any, /) -> _SlowHandler:
            del execution
            return self.handler

        def report_handler_error(self, error: Any, /) -> None:
            raise AssertionError("no handler failed")

    handler = _SlowHandler()
    port = _TimedPort(Read(rows=[NEW_ROW]))
    _db(port, _Provider(handler)).find(mm.Account.where(mm.Account.id == 7)).result()
    finished = handler.events[4]
    assert isinstance(finished, DatabaseCallFinished)
    assert finished.duration_ns == _CALL_NS


def test_a_deep_fetch_level_is_a_second_call_under_the_same_read() -> None:
    recorder = RecordingLifecycleProvider()
    port = ScriptedAdapter(Read(rows=[_ORDER_ROW]), Read(rows=[_ITEM_ROW]))
    _db(port, recorder, ORDERS).wire.find(
        {
            "target": "Order",
            "predicate": {"eq": {"path": "Order.id", "value": 1}},
            "includes": [{"segments": [{"rel": "Order.items"}]}],
        }
    )

    (root,) = recorder.roots
    assert _transitions(root.events) == [
        "ReadStarted",
        "AcquisitionStarted",
        "AcquisitionFinished",
        "DatabaseCallStarted",
        "DatabaseCallFinished",
        "DatabaseCallStarted",
        "DatabaseCallFinished",
        "ReleaseStarted",
        "ReleaseFinished",
        "ReadFinished",
    ]
    # Every level is a child of the ONE Read the operation opened: a deep fetch
    # is one Read with many calls, never one Read per level — and both levels
    # run on the ONE connection the read acquired before either of them and
    # released after both, which is what "a read holds its connection through
    # publication" looks like read off the stream.
    assert [event.activity_id for event in root.events] == [1, 2, 2, 3, 3, 4, 4, 5, 5, 1]
    assert [event.parent_activity_id for event in root.events] == [None] + [1] * 8 + [None]
    # The port ran each call alone, so neither shares its timing.
    assert [call.shared_timing_id for call in _finished_calls(root.events)] == [None, None]


def _finished_calls(events: Sequence[ExecutionEvent]) -> list[DatabaseCallFinished]:
    return [event for event in events if isinstance(event, DatabaseCallFinished)]


def _find_two_levels(port: DatabaseAdapter, provider: Any) -> None:
    """Read one Order with two sibling levels, which the port runs as one
    pipeline after the root statement."""
    _db(port, provider, ORDERS).wire.find(
        {
            "target": "Order",
            "predicate": {"eq": {"path": "Order.id", "value": 1}},
            "includes": [
                {"segments": [{"rel": "Order.items"}]},
                {"segments": [{"rel": "Order.tags"}]},
            ],
        }
    )


_TWO_LEVELS: Final = (
    "ReadStarted",
    "AcquisitionStarted",
    "AcquisitionFinished",
    "DatabaseCallStarted",
    "DatabaseCallFinished",
    "DatabaseCallStarted",
    "DatabaseCallStarted",
    "DatabaseCallFinished",
    "DatabaseCallFinished",
    "ReleaseStarted",
    "ReleaseFinished",
    "ReadFinished",
)


def test_pipelined_sibling_levels_keep_one_ordered_call_per_statement() -> None:
    recorder = RecordingLifecycleProvider()
    port = ScriptedAdapter(
        Read(rows=[_ORDER_ROW]), Read(rows=[_ITEM_ROW]), Read(rows=[_TAG_ROW, _TAG_ROW])
    )
    _find_two_levels(port, recorder)

    (root,) = recorder.roots
    assert tuple(_transitions(root.events)) == _TWO_LEVELS
    calls = [
        event
        for event in root.events
        if isinstance(event, DatabaseCallStarted | DatabaseCallFinished)
    ]
    # Each set of the pipeline's transitions runs in presentation order.
    assert [event.activity_id for event in calls] == [3, 3, 4, 5, 4, 5]
    assert all(event.parent_activity_id == 1 for event in calls)
    assert [event.kind for event in calls if isinstance(event, DatabaseCallStarted)] == ["read"] * 3
    root_call, items, tags = _finished_calls(root.events)
    assert [call.outcome for call in (root_call, items, tags)] == [
        DatabaseReadCompleted(1),
        DatabaseReadCompleted(1),
        DatabaseReadCompleted(2),
    ]
    # The pipeline's calls share its first call's identity; the root ran alone.
    assert [call.shared_timing_id for call in (root_call, items, tags)] == [None, 4, 4]
    # Every call reports the statement the port ran at its own position.
    ran = [call.sql for call in port.calls if isinstance(call, ReadCall)]
    assert [call.statement.sql for call in (root_call, items, tags)] == ran
    started = [event for event in calls if isinstance(event, DatabaseCallStarted)]
    assert [event.statement.sql for event in started] == ran


class _AnsweringPipeline(ScriptedAdapter):
    """A port whose pipeline does what a test says, after the root's own read."""

    def __init__(self, answer: Callable[[int], list[list[Row]]]) -> None:
        super().__init__(Read(rows=[_ORDER_ROW]))
        self._answer = answer
        self.pipelines = 0

    def execute_pipeline(
        self, statements: Sequence[PipelineStatement], *, read_only: bool = False
    ) -> list[list[Row]]:
        assert read_only
        self.pipelines += 1
        return self._answer(len(statements))


class _Tripping:
    """A Provider whose one Handler hands each event to ``receive``."""

    def __init__(self, receive: Callable[[ExecutionEvent], None]) -> None:
        self._receive = receive
        self.seen: list[ExecutionEvent] = []
        self.reported: list[object] = []

    def open(self, execution: object, /) -> _Tripping:
        del execution
        return self

    def handle(self, event: ExecutionEvent, /) -> None:
        self.seen.append(event)
        self._receive(event)

    def report_handler_error(self, error: object, /) -> None:
        self.reported.append(error)


def _raising(failure: BaseException, kind: type[ExecutionEvent], activity_id: int) -> _Tripping:
    """A Provider whose Handler raises ``failure`` at one call's transition."""

    def receive(event: ExecutionEvent) -> None:
        if isinstance(event, kind) and event.activity_id == activity_id:
            raise failure

    return _Tripping(receive)


@pytest.mark.parametrize("failing", [False, True], ids=["completed", "failed"])
def test_a_pipelines_calls_report_the_one_duration_of_its_invocation(
    monkeypatch: pytest.MonkeyPatch, failing: bool
) -> None:
    clock = _ScriptedClock()
    monkeypatch.setattr("parallax.core.execution_lifecycle._activity.time", clock)

    def answer(count: int) -> list[list[Row]]:
        clock.now_ns += _CALL_NS
        if failing:
            raise DatabaseError(category="deadlock", native_code="40P01", message="deadlock")
        return [[] for _ in range(count)]

    def receive(event: ExecutionEvent) -> None:
        del event
        clock.now_ns += _HANDLER_NS

    provider = _Tripping(receive)
    with pytest.raises(DatabaseError) if failing else nullcontext():
        _find_two_levels(_AnsweringPipeline(answer), provider)

    # Handler time surrounds every transition and reaches neither duration.
    _, items, tags = _finished_calls(provider.seen)
    assert [items.duration_ns, tags.duration_ns] == [_CALL_NS, _CALL_NS]
    assert [items.shared_timing_id, tags.shared_timing_id] == [4, 4]


def test_a_failed_pipeline_fails_every_call_in_order_with_its_one_failure() -> None:
    recorder = RecordingLifecycleProvider()
    failure = DatabaseError(category="deadlock", native_code="40P01", message="deadlock detected")
    port = ScriptedAdapter(Read(rows=[_ORDER_ROW]), Read(rows=[_ITEM_ROW]), Read(raises=failure))

    with pytest.raises(DatabaseError) as raised:
        _find_two_levels(port, recorder)

    assert raised.value is failure
    (root,) = recorder.roots
    assert tuple(_transitions(root.events)) == _TWO_LEVELS
    _, items, tags = _finished_calls(root.events)
    assert [items.activity_id, tags.activity_id] == [4, 5]
    assert isinstance(items.outcome, DatabaseCallFailed)
    assert isinstance(tags.outcome, DatabaseCallFailed)
    assert items.outcome.diagnostic.category == "deadlock"
    assert tags.outcome.diagnostic is items.outcome.diagnostic
    # Both calls report one failure value, and the Read keeps the later of them.
    read_finished = root.events[-1]
    assert isinstance(read_finished, ReadFinished)
    assert isinstance(read_finished.outcome, ReadFailed)
    caused = read_finished.outcome.failure
    assert isinstance(caused, CausedFailure)
    assert caused.cause_activity_id == 5
    assert caused.diagnostic is items.outcome.diagnostic.failure


@pytest.mark.parametrize("answered", [1, 3], ids=["too-few", "too-many"])
def test_a_pipeline_answer_not_holding_one_batch_per_statement_fails_every_call(
    answered: int,
) -> None:
    def answer(count: int) -> list[list[Row]]:
        del count
        return [[] for _ in range(answered)]

    recorder = RecordingLifecycleProvider()
    refusal = f"answered {answered} row batches for 2 statements"
    with pytest.raises(ValueError, match=refusal):
        _find_two_levels(_AnsweringPipeline(answer), recorder)
    (root,) = recorder.roots
    _, *pipelined = _finished_calls(root.events)
    assert [type(call.outcome) for call in pipelined] == [DatabaseCallFailed] * 2
    # What refuses the answer is the reader, so an unobserved read refuses it too.
    with pytest.raises(ValueError, match=refusal):
        _find_two_levels(_AnsweringPipeline(answer), None)


def test_a_control_flow_exception_escaping_a_pipeline_stays_primary() -> None:
    interrupted = KeyboardInterrupt()

    def answer(count: int) -> list[list[Row]]:
        del count
        raise interrupted

    recorder = RecordingLifecycleProvider()
    with pytest.raises(KeyboardInterrupt) as raised:
        _find_two_levels(_AnsweringPipeline(answer), recorder)
    assert raised.value is interrupted
    (root,) = recorder.roots
    _, *pipelined = _finished_calls(root.events)
    assert [type(call.outcome) for call in pipelined] == [DatabaseCallFailed] * 2

    # A delivery that aborts the root while reporting it does not replace it.
    aborting = _raising(SystemExit(), DatabaseCallFinished, 4)
    with pytest.raises(KeyboardInterrupt) as raised:
        _find_two_levels(_AnsweringPipeline(answer), aborting)
    assert raised.value is interrupted
    assert aborting.seen[-1].activity_id == 4


def _empty_batches(count: int) -> list[list[Row]]:
    return [[] for _ in range(count)]


def test_a_started_delivery_aborting_the_root_runs_no_pipeline() -> None:
    port = _AnsweringPipeline(_empty_batches)
    provider = _raising(KeyboardInterrupt(), DatabaseCallStarted, 5)
    with pytest.raises(KeyboardInterrupt):
        _find_two_levels(port, provider)
    assert port.pipelines == 0
    assert len(_finished_calls(provider.seen)) == 1, "the root's own call alone"


def test_a_finished_delivery_aborting_the_root_finishes_no_later_call() -> None:
    provider = _raising(KeyboardInterrupt(), DatabaseCallFinished, 4)
    with pytest.raises(KeyboardInterrupt):
        _find_two_levels(_AnsweringPipeline(_empty_batches), provider)
    assert [call.activity_id for call in _finished_calls(provider.seen)] == [3, 4]


@pytest.mark.parametrize(
    ("kind", "activity_id"),
    [
        (DatabaseCallFinished, 3),
        (DatabaseCallStarted, 4),
        (DatabaseCallStarted, 5),
        (DatabaseCallFinished, 4),
    ],
    ids=["before-the-pipeline", "first-started", "second-started", "first-finished"],
)
def test_a_handler_quarantined_around_a_pipeline_sees_no_more_and_changes_no_read(
    kind: type[ExecutionEvent], activity_id: int
) -> None:
    port = _AnsweringPipeline(_empty_batches)
    provider = _raising(RuntimeError("the exporter is full"), kind, activity_id)
    _find_two_levels(port, provider)
    assert port.pipelines == 1
    assert isinstance(provider.seen[-1], kind)
    assert provider.seen[-1].activity_id == activity_id
    assert len(provider.reported) == 1


def test_a_quarantined_root_hands_a_pipeline_on_without_reading_its_statements() -> None:
    provider = _raising(RuntimeError("the exporter is full"), ReadStarted, 1)
    installed = InstalledLifecycle(provider, DeliveryState())
    with (
        open_read_root(
            installed, target=ACCOUNT_TARGET, purpose="typed", edition="edition"
        ) as read,
        read.pipelined_calls(PRESENTED) as calls,
    ):
        assert calls.invoke(lambda statements: statements is PRESENTED, PRESENTED)
    assert len(provider.seen) == 1


class _OneStatement:
    """One statement a port invocation presents."""

    def __len__(self) -> int:
        return 1

    def __getitem__(self, index: int, /) -> LoweredStatement:
        return (LoweredStatement("select 1", ()),)[index]

    def target(self, index: int, /) -> _StaticTarget:
        del index
        return ACCOUNT_TARGET


def test_a_pipeline_presenting_one_statement_still_carries_its_timing_identity() -> None:
    provider = _Tripping(lambda event: None)
    installed = InstalledLifecycle(provider, DeliveryState())
    presented = _OneStatement()
    with (
        open_read_root(
            installed, target=ACCOUNT_TARGET, purpose="typed", edition="edition"
        ) as read,
        read.pipelined_calls(presented) as calls,
    ):
        calls.finish_reads(calls.invoke(_empty_batches, len(presented)))
    (call,) = _finished_calls(provider.seen)
    assert call.shared_timing_id == call.activity_id == 2


def test_a_failed_call_finishes_both_activities_and_names_its_cause() -> None:
    recorder = RecordingLifecycleProvider()
    failure = DatabaseError(category="deadlock", native_code="40P01", message="deadlock detected")
    port = ScriptedAdapter(Read(raises=failure))
    with pytest.raises(DatabaseError):
        _db(port, recorder).find(mm.Account.where(mm.Account.id == 7)).result()

    (root,) = recorder.roots
    assert _transitions(root.events) == [
        "ReadStarted",
        "AcquisitionStarted",
        "AcquisitionFinished",
        "DatabaseCallStarted",
        "DatabaseCallFinished",
        "ReleaseStarted",
        "ReleaseFinished",
        "ReadFinished",
    ]
    call_finished, read_finished = root.events[4], root.events[7]
    assert isinstance(call_finished, DatabaseCallFinished)
    outcome = call_finished.outcome
    assert isinstance(outcome, DatabaseCallFailed)
    assert (outcome.diagnostic.category, outcome.diagnostic.native_code) == ("deadlock", "40P01")

    assert isinstance(read_finished, ReadFinished)
    read_outcome = read_finished.outcome
    assert isinstance(read_outcome, ReadFailed)
    # The Read names the call it failed because of, and reuses that call's own
    # diagnostic object rather than rendering the same exception twice.
    caused = read_outcome.failure
    assert isinstance(caused, CausedFailure)
    assert caused.cause_activity_id == call_finished.activity_id
    assert caused.diagnostic is outcome.diagnostic.failure


class _UnwalkableRows(list[Row]):
    """An answer a call can count and nothing can walk."""

    def __iter__(self) -> Iterator[Row]:
        raise ValueError("these rows cannot be walked")


class _UnwalkablePort(ScriptedAdapter):
    def execute(
        self,
        sql: str,
        binds: Sequence[Bind],
        document_reads: Sequence[DocumentReadOrdinals] = (),
        *,
        read_only: bool = False,
    ) -> list[Row]:
        return _UnwalkableRows(super().execute(sql, binds, document_reads, read_only=read_only))


def test_a_failure_past_a_completed_call_is_the_reads_own() -> None:
    # The call came back and counted its rows, and what failed came after it, so
    # the Read failed DIRECTLY: proximity to a completed call attributes nothing.
    recorder = RecordingLifecycleProvider()
    port = _UnwalkablePort(Read(rows=[NEW_ROW]))
    with pytest.raises(ValueError, match="cannot be walked"):
        _db(port, recorder).find(mm.Account.where(mm.Account.id == 7)).result()

    (root,) = recorder.roots
    call_finished, read_finished = root.events[4], root.events[7]
    assert isinstance(call_finished, DatabaseCallFinished)
    assert call_finished.outcome == DatabaseReadCompleted(1)
    assert isinstance(read_finished, ReadFinished)
    outcome = read_finished.outcome
    assert isinstance(outcome, ReadFailed)
    assert isinstance(outcome.failure, DirectFailure)


def test_a_control_flow_exception_still_finishes_every_open_activity() -> None:
    # No call site writes the `BaseException` path by hand; the scope shape is
    # what keeps the transitions balanced through one.
    class _Interrupting(ConnectsAsItself):
        dialect = POSTGRES

        def execute(
            self, sql: str, binds: Any, document_reads: Any = (), *, read_only: bool = False
        ) -> list[Any]:
            del sql, binds, document_reads
            raise KeyboardInterrupt

        def execute_write(self, sql: str, binds: Any) -> int:  # pragma: no cover - unused
            raise NotImplementedError

        def transaction(self, body: Any) -> Any:  # pragma: no cover - unused
            raise NotImplementedError

    recorder = RecordingLifecycleProvider()
    with pytest.raises(KeyboardInterrupt):
        _db(_Interrupting(), recorder).find(mm.Account.where(mm.Account.id == 7)).result()

    (root,) = recorder.roots
    # The release is in the list for the same reason the call's Finished is: a
    # scope emits its end however its body leaves, so the connection an
    # interrupt escaped through is still given back and still observed.
    assert _transitions(root.events) == [
        "ReadStarted",
        "AcquisitionStarted",
        "AcquisitionFinished",
        "DatabaseCallStarted",
        "DatabaseCallFinished",
        "ReleaseStarted",
        "ReleaseFinished",
        "ReadFinished",
    ]


def test_a_read_refused_by_preflight_creates_no_root() -> None:
    # Deterministic public preflight precedes the root: an invalid target
    # creates no descriptor, calls no Provider, and reaches no port.
    recorder = RecordingLifecycleProvider()
    port = ScriptedAdapter()
    with raises_code(UsageError, "query-target-not-in-model"):
        _db(port, recorder).wire.find({"target": "NoSuchEntity", "predicate": {"true": {}}})
    assert recorder.roots == ()
    assert port.calls == []


def test_a_typed_read_refused_by_preflight_creates_no_root() -> None:
    # The same claim at the Typed door, asserted rather than inferred from the
    # shared gate: `Person` is a perfectly declared Entity of another model, so
    # the connected model is what makes the query unanswerable — and it is
    # answered before a root exists and before the port is reached.
    recorder = RecordingLifecycleProvider()
    port = ScriptedAdapter()
    with raises_code(UsageError, "query-target-not-in-model"):
        _db(port, recorder).find(mm.Person.where(mm.Person.id == 1))
    assert recorder.roots == ()
    assert port.calls == []


@in_a_child_interpreter
def test_the_default_path_binds_no_method_to_enter_or_leave_a_scope() -> None:
    # `with` reaches `__enter__`/`__exit__` through the descriptor protocol, so
    # an ordinary method pair would have the interpreter build a method object
    # per entry. Static special methods answer the function itself, so no scope
    # entry binds anything.
    statement = LoweredStatement("select 1", ())
    with (
        open_read_root(None, target=ACCOUNT_TARGET, purpose="typed", edition="edition") as read,
        read.database_call(statement, "read", ACCOUNT_TARGET) as call,
    ):
        bound = [
            obj
            for obj in tracked_objects()
            if isinstance(obj, MethodType) and (obj.__self__ is read or obj.__self__ is call)
        ]
    assert bound == []


if __name__ == "__main__":
    serve_one_measurement(sys.argv[1])
