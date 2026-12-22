"""What the logging built-in writes, and what it refuses to write
(m-execution-lifecycle, Docker-free).

Two claims carry the whole module. The first is a SAFETY claim: no record
carries SQL or a bind at either detail, which is what lets ``safe`` be the
production default rather than a reduced mode somebody has to select. The
second is a COMPLETENESS claim: the level rule and the field set answer every
transition in the algebra, the four stream ones included, so an operator reading
the records is not silently missing a kind of work.

Every assertion reads the structured payload rather than the rendered line. The
fields travel through ``extra=`` precisely so the application's formatter
decides rendering, and what this module owns is which fields exist and what they
say.
"""

from __future__ import annotations

import logging
from collections.abc import Sequence
from dataclasses import dataclass
from decimal import Decimal
from typing import Any, Final, cast, get_args
from uuid import UUID, uuid4

import pytest

from parallax.conformance.scripted_clock import FixedClock
from parallax.core import ExecutionLifecycleHandlerError, LoggingLifecycleProvider, RootExecution
from parallax.core.execution_lifecycle import (
    AcquisitionFailed,
    AcquisitionFinished,
    AcquisitionStarted,
    AttemptBeginFailed,
    AttemptCommitted,
    AttemptFailure,
    AttemptRollbackFailed,
    AttemptRolledBack,
    CausedFailure,
    ConnectionAcquired,
    DatabaseCallFailed,
    DatabaseCallFinished,
    DatabaseCallNotExecuted,
    DatabaseCallStarted,
    DatabaseCallUnconfirmed,
    DatabaseReadCompleted,
    DatabaseWriteCompleted,
    DatabaseWriteRowsCompleted,
    DirectFailure,
    ExecutionEvent,
    FlushCompleted,
    FlushFailed,
    FlushFinished,
    FlushStarted,
    JoinedInvocation,
    JoinedInvocationRaised,
    JoinedInvocationReturned,
    OuterInvocation,
    OuterInvocationCommitted,
    OuterInvocationFailed,
    ReadCompleted,
    ReadFailed,
    ReadFinished,
    ReadStarted,
    ReleaseFinished,
    ReleaseStarted,
    StreamBatchCompleted,
    StreamBatchFailed,
    StreamBatchFinished,
    StreamBatchStarted,
    StreamClosedEarly,
    StreamExhausted,
    StreamFailed,
    StreamFinished,
    StreamStarted,
    TransactionAttemptFinished,
    TransactionAttemptStarted,
    TransactionInvocationFinished,
    TransactionInvocationStarted,
)
from parallax.core.execution_lifecycle._diagnostics import database_diagnostic_for
from parallax.core.execution_lifecycle._logging import LifecycleLogDetail
from parallax.core.internal.db_error import DatabaseError
from parallax.core.internal.db_port import (
    Bind,
    CleanupIssue,
    DocumentReadOrdinals,
    Invalidated,
    ReleaseUnconfirmed,
    Returned,
    Row,
)
from parallax.core.internal.diagnostics import diagnostic_for
from parallax.core.internal.execution import AdaptiveBackoff, RetryPolicy
from parallax.core.internal.sql_gen import LoweredStatement
from parallax.snapshot import TxnContext, connect
from tests._support.bindings import TEST_BINDING
from tests._support.db_port import (
    Read,
    ScriptedAdapter,
    Transact,
    Write,
)
from tests._support.retry import fast_retry
from tests._support.root_ownership import own_root
from tests.unit._transact_support import FIXED, ORDERS, account_db, deadlock, new_account

EXECUTION = RootExecution(uuid4(), "read")
TRANSACTION = RootExecution(uuid4(), "transaction_invocation")
STREAM = RootExecution(uuid4(), "stream")
STATEMENT = LoweredStatement("select id from px.account where id = ?", (7,))

_STANDARD: Final = frozenset(
    vars(logging.LogRecord("logger", logging.INFO, "path", 0, "message", None, None))
) | {"message", "asctime"}
"""Everything ``logging`` puts on a record itself, so what is left is the payload.

The two added by hand are the ones a FORMATTER interpolates onto a record rather
than the constructor: pytest's capture handler formats what it captures, so
``message`` is present here and absent from a record nothing has rendered.
"""


@dataclass(frozen=True, slots=True)
class _Written:
    """One record, split into what an operator filters on and what a formatter
    renders."""

    level: int
    message: str
    fields: dict[str, object]


def _written(record: logging.LogRecord) -> _Written:
    return _Written(
        record.levelno,
        record.getMessage(),
        {key: value for key, value in vars(record).items() if key not in _STANDARD},
    )


def _logger(level: int = logging.DEBUG) -> logging.Logger:
    logger = logging.getLogger(f"parallax.test.{uuid4().hex}")
    logger.setLevel(level)
    return logger


def _records(
    caplog: pytest.LogCaptureFixture,
    events: list[ExecutionEvent],
    *,
    execution: RootExecution = EXECUTION,
    detail: LifecycleLogDetail = "safe",
) -> list[_Written]:
    """What one root's Handler writes for ``events``, in order."""
    logger = _logger()
    handler = LoggingLifecycleProvider(logger, detail=detail).open(execution)
    assert handler is not None
    with caplog.at_level(logging.DEBUG, logger=logger.name):
        for event in events:
            handler.handle(event)
    return [_written(record) for record in caplog.records]


_DATABASE_FAILURE: Final = database_diagnostic_for(
    DatabaseError(category="deadlock", native_code="40P01", message="deadlock detected")
)


class _Collecting(logging.Handler):
    """A Handler keeping whatever its Logger gave it, at that Logger's own level.

    ``caplog`` captures by SETTING the Logger's level, which is the state a test
    about levels has to vary rather than fix, so capture is a Handler here.
    """

    def __init__(self) -> None:
        super().__init__(logging.NOTSET)
        self.records: list[logging.LogRecord] = []

    def emit(self, record: logging.LogRecord) -> None:
        self.records.append(record)


def _failure(message: str = "the row vanished") -> DirectFailure:
    return DirectFailure(diagnostic_for(RuntimeError(message)))


def _attempt_failure(*, retry_eligible: bool) -> AttemptFailure:
    return AttemptFailure("callback", _failure(), retry_eligible)


def test_a_started_transition_carries_its_correlation_and_its_own_payload(
    caplog: pytest.LogCaptureFixture,
) -> None:
    (record,) = _records(
        caplog, [ReadStarted(EXECUTION.id, 1, 1, None, "Account", "typed", "edition")]
    )
    assert record.level == logging.DEBUG
    assert record.message == "parallax execution lifecycle readStarted"
    assert record.fields == {
        "execution_id": str(EXECUTION.id),
        "execution_kind": "read",
        "sequence": 1,
        "activity": 1,
        "parent_activity": None,
        "transition": "readStarted",
        "target": "Account",
        "purpose": "typed",
        "edition": "edition",
    }


def test_a_participating_read_or_stream_logs_no_edition_of_its_own(
    caplog: pytest.LogCaptureFixture,
) -> None:
    # A read or stream under an attempt inherits the attempt's edition, so its
    # own record carries none: the field's presence says the activity was a
    # root that adopted for itself.
    records = _records(
        caplog,
        [
            ReadStarted(EXECUTION.id, 1, 2, 1, "Account", "typed", None),
            StreamStarted(EXECUTION.id, 2, 3, 1, "Account", "wire", 10, None),
        ],
    )
    assert all("edition" not in record.fields for record in records)


def test_neither_detail_carries_a_statement_or_a_bind(
    caplog: pytest.LogCaptureFixture,
) -> None:
    # The separation the production default rests on: a Database Call borrows
    # the exact statement it ran, and no record projects any of it.
    events: list[ExecutionEvent] = [
        DatabaseCallStarted(EXECUTION.id, 1, 2, 1, "Account", "read", STATEMENT),
        DatabaseCallFinished(EXECUTION.id, 2, 2, 1, STATEMENT, 4_000, DatabaseReadCompleted(3)),
    ]
    for detail in ("safe", "diagnostic"):
        for record in _records(caplog, events, detail=detail):
            rendered = repr(record.fields).lower()
            assert "select" not in rendered
            assert "account where" not in rendered
            assert 7 not in record.fields.values(), "the bind the statement carried"
        caplog.clear()


def test_a_database_call_reports_its_duration_row_count_and_neutral_category(
    caplog: pytest.LogCaptureFixture,
) -> None:
    failed = database_diagnostic_for(
        DatabaseError(category="deadlock", native_code="40P01", message="deadlock detected")
    )
    completed, write, returned, failure = _records(
        caplog,
        [
            DatabaseCallFinished(EXECUTION.id, 1, 2, 1, STATEMENT, 4_000, DatabaseReadCompleted(3)),
            DatabaseCallFinished(
                EXECUTION.id, 2, 3, 1, STATEMENT, 8_000, DatabaseWriteCompleted(2)
            ),
            DatabaseCallFinished(
                EXECUTION.id, 3, 5, 1, STATEMENT, 2_000, DatabaseWriteRowsCompleted(1)
            ),
            DatabaseCallFinished(
                EXECUTION.id, 4, 4, 1, STATEMENT, 1_000, DatabaseCallFailed(failed)
            ),
        ],
    )
    assert completed.fields["outcome"] == "readCompleted"
    assert (completed.fields["returned_rows"], completed.fields["duration_ns"]) == (3, 4_000)
    assert (write.fields["outcome"], write.fields["affected_rows"]) == ("writeCompleted", 2)
    assert (returned.fields["outcome"], returned.fields["returned_rows"]) == (
        "writeRowsCompleted",
        1,
    )
    assert "affected_rows" not in returned.fields
    assert failure.fields["outcome"] == "failed"
    assert failure.fields["database_category"] == "deadlock"
    assert failure.fields["database_native_code"] == "40P01"
    assert failure.level == logging.DEBUG, "an ordinary non-root Finished"


def test_a_call_ordered_transport_never_ran_or_left_unknown_logs_its_own_outcome(
    caplog: pytest.LogCaptureFixture,
) -> None:
    skipped, unknown = _records(
        caplog,
        [
            DatabaseCallFinished(
                EXECUTION.id, 1, 3, 1, STATEMENT, 6_000, DatabaseCallNotExecuted(), 2
            ),
            DatabaseCallFinished(
                EXECUTION.id,
                2,
                4,
                1,
                STATEMENT,
                6_000,
                DatabaseCallUnconfirmed(_DATABASE_FAILURE),
                2,
            ),
        ],
    )
    assert skipped.fields["outcome"] == "notExecuted"
    assert "database_category" not in skipped.fields
    assert "error_type" not in skipped.fields
    assert unknown.fields["outcome"] == "unconfirmed"
    assert unknown.fields["database_category"] == "deadlock"
    assert unknown.fields["database_native_code"] == "40P01"
    assert unknown.level == logging.DEBUG, "an ordinary non-root Finished"
    assert [record.fields["shared_timing_id"] for record in (skipped, unknown)] == [2, 2]
    assert [record.fields["duration_ns"] for record in (skipped, unknown)] == [6_000, 6_000]


def test_the_summary_charges_one_transport_invocation_once_however_many_calls_it_carried(
    caplog: pytest.LogCaptureFixture,
) -> None:
    def call(sequence: int, activity: int, duration: int, timing: int | None) -> ExecutionEvent:
        return DatabaseCallFinished(
            EXECUTION.id,
            sequence,
            activity,
            1,
            STATEMENT,
            duration,
            DatabaseWriteCompleted(1),
            timing,
        )

    events: list[ExecutionEvent] = [
        ReadStarted(EXECUTION.id, 1, 1, None, "Account", "typed", "edition"),
        call(2, 2, 1_000, None),
        call(3, 3, 5_000, 3),
        call(4, 4, 5_000, 3),
        call(5, 5, 5_000, 3),
        call(6, 6, 7_000, 6),
        call(7, 7, 7_000, 6),
        call(8, 8, 3_000, None),
        call(9, 9, 3_000, None),
        ReadFinished(EXECUTION.id, 10, 1, None, ReadCompleted()),
    ]
    *calls, summary = _records(caplog, events)
    # Every call is counted and every count summed, while each shared timing is
    # charged at its first call only; calls run alone are each their own.
    assert summary.fields["total_database_calls"] == 8
    assert summary.fields["total_affected_rows"] == 8
    assert summary.fields["total_database_duration_ns"] == 1_000 + 5_000 + 7_000 + 3_000 + 3_000
    alone = [
        record for record in calls if record.fields.get("transition") == "databaseCallFinished"
    ]
    assert ["shared_timing_id" in record.fields for record in alone] == [
        False,
        True,
        True,
        True,
        True,
        True,
        False,
        False,
    ]


def test_only_diagnostic_detail_carries_the_bounded_message_and_stack(
    caplog: pytest.LogCaptureFixture,
) -> None:
    finished = ReadFinished(EXECUTION.id, 1, 1, None, ReadFailed(_failure()))
    (safe,) = _records(caplog, [finished])
    assert str(safe.fields["error_type"]).endswith(".RuntimeError")
    assert safe.fields["error_code"] is None
    assert (safe.fields["message_truncated"], safe.fields["stack_truncated"]) == (False, False)
    assert "error_message" not in safe.fields
    assert "error_stack" not in safe.fields

    caplog.clear()
    (diagnostic,) = _records(caplog, [finished], detail="diagnostic")
    assert diagnostic.fields["error_message"] == "the row vanished"
    assert "RuntimeError" in str(diagnostic.fields["error_stack"])


def test_every_runtime_classification_is_logged_in_its_own_python_spelling(
    caplog: pytest.LogCaptureFixture,
) -> None:
    # A logged value is a Python contract of its own, so the whole vocabulary is
    # read back off records here rather than left to whichever single member the
    # surrounding cases happen to use.
    def _logged(
        key: str, events: list[ExecutionEvent], root: RootExecution = EXECUTION
    ) -> set[object]:
        caplog.clear()
        return {
            record.fields[key]
            for record in _records(caplog, events, execution=root)
            if key in record.fields
        }

    kinds: set[object] = set()
    for root in (EXECUTION, TRANSACTION, STREAM):
        kinds |= _logged(
            "execution_kind", [ReadStarted(root.id, 1, 1, None, "Account", "typed", None)], root
        )
    assert kinds == {"read", "transaction_invocation", "stream"}

    assert _logged(
        "purpose",
        [
            ReadStarted(EXECUTION.id, 1, 1, None, "Account", "typed", None),
            ReadStarted(EXECUTION.id, 2, 2, 1, "Account", "wire", None),
            ReadStarted(EXECUTION.id, 3, 3, 1, "Account", "row-acquisition", None),
        ],
    ) == {"typed", "wire", "row-acquisition"}

    assert _logged(
        "call_kind",
        [
            DatabaseCallStarted(EXECUTION.id, 1, 1, None, "Account", "read", STATEMENT),
            DatabaseCallStarted(EXECUTION.id, 2, 2, None, "Account", "write", STATEMENT),
        ],
    ) == {"read", "write"}

    assert _logged(
        "phase",
        [
            TransactionAttemptFinished(
                EXECUTION.id,
                sequence,
                1,
                None,
                AttemptRolledBack(AttemptFailure(phase, _failure(), retry_eligible=False)),
            )
            for sequence, phase in enumerate(("callback", "pre_commit", "commit"), start=1)
        ],
    ) == {"callback", "pre_commit", "commit"}


def test_a_detail_outside_the_vocabulary_is_refused_at_construction() -> None:
    # `LifecycleLogDetail` is the one family an application configures, so a value
    # outside it has to be a rejection. There is no alias: any other spelling
    # names no disclosure level, and accepting it would either narrow a requested
    # `diagnostic` or widen a requested `safe` without the application ever being
    # told. The accepted half is read off the alias, so a detail added later is
    # graded here too.
    for detail in get_args(LifecycleLogDetail.__value__):
        assert LoggingLifecycleProvider(_logger(), detail=detail).open(EXECUTION) is not None
    for refused in ("SAFE", "DIAGNOSTIC", "", None, 0):
        with pytest.raises(ValueError, match=r"detail must be one of"):
            LoggingLifecycleProvider(_logger(), detail=cast("LifecycleLogDetail", refused))


def test_a_caused_failure_names_the_direct_child_it_is_attributed_to(
    caplog: pytest.LogCaptureFixture,
) -> None:
    caused = CausedFailure(diagnostic_for(RuntimeError("the call failed")), 2)
    (record,) = _records(caplog, [ReadFinished(EXECUTION.id, 1, 1, None, ReadFailed(caused))])
    assert record.fields["cause_activity"] == 2

    caplog.clear()
    (direct,) = _records(caplog, [ReadFinished(EXECUTION.id, 1, 1, None, ReadFailed(_failure()))])
    assert "cause_activity" not in direct.fields, "an unattributed failure names no cause at all"


def test_the_root_summary_is_info_when_it_succeeded_and_error_when_it_did_not(
    caplog: pytest.LogCaptureFixture,
) -> None:
    events: list[ExecutionEvent] = [
        ReadStarted(EXECUTION.id, 1, 1, None, "Account", "typed", "edition"),
        DatabaseCallStarted(EXECUTION.id, 2, 2, 1, "Account", "read", STATEMENT),
        DatabaseCallFinished(EXECUTION.id, 3, 2, 1, STATEMENT, 4_000, DatabaseReadCompleted(3)),
        ReadFinished(EXECUTION.id, 4, 1, None, ReadCompleted()),
    ]
    *_, summary = _records(caplog, events)
    assert summary.level == logging.INFO
    assert summary.fields["total_events"] == 4
    assert summary.fields["total_reads"] == 1
    assert summary.fields["total_database_calls"] == 1
    assert summary.fields["total_returned_rows"] == 3
    assert summary.fields["total_database_duration_ns"] == 4_000

    caplog.clear()
    failed = [*events[:-1], ReadFinished(EXECUTION.id, 4, 1, None, ReadFailed(_failure()))]
    *_, failing = _records(caplog, failed)
    assert failing.level == logging.ERROR
    assert failing.fields["total_events"] == 4


def test_a_non_root_finished_carries_no_summary_at_all(
    caplog: pytest.LogCaptureFixture,
) -> None:
    # The summary is the ROOT's, so a nested activity closing does not restate
    # the whole operation's totals under a second set of keys.
    (record,) = _records(caplog, [FlushFinished(EXECUTION.id, 1, 3, 2, FlushCompleted())])
    assert "total_events" not in record.fields


def test_only_a_retry_eligible_rollback_is_a_warning(
    caplog: pytest.LogCaptureFixture,
) -> None:
    # A rollback the invocation may still survive is worth an operator's
    # attention on its own; a terminal one is already reported by the failed
    # root above it, which is where the whole story is.
    eligible, terminal, committed = _records(
        caplog,
        [
            TransactionAttemptFinished(
                TRANSACTION.id, 1, 2, 1, AttemptRolledBack(_attempt_failure(retry_eligible=True))
            ),
            TransactionAttemptFinished(
                TRANSACTION.id, 2, 3, 1, AttemptRolledBack(_attempt_failure(retry_eligible=False))
            ),
            TransactionAttemptFinished(TRANSACTION.id, 3, 4, 1, AttemptCommitted()),
        ],
        execution=TRANSACTION,
    )
    assert eligible.level == logging.WARNING
    assert eligible.fields["outcome"] == "rolledBack"
    assert eligible.fields["phase"] == "callback"
    assert eligible.fields["retry_eligible"] is True
    assert terminal.level == logging.DEBUG
    assert (committed.level, committed.fields["outcome"]) == (logging.DEBUG, "committed")


def test_an_attempt_started_names_the_edition_it_adopted(
    caplog: pytest.LogCaptureFixture,
) -> None:
    (record,) = _records(
        caplog,
        [TransactionAttemptStarted(TRANSACTION.id, 1, 2, 1, "2026-09-a")],
        execution=TRANSACTION,
    )
    assert record.level == logging.DEBUG
    assert record.fields["edition"] == "2026-09-a"


def test_a_begin_failure_is_a_debug_record_carrying_the_boundarys_own_diagnostic(
    caplog: pytest.LogCaptureFixture,
) -> None:
    # Terminal, and reported by the failed root above it at ERROR; the attempt's
    # own record states the outcome and the diagnostic of the boundary that
    # never opened, with no phase and no classifier verdict to state.
    outcome = AttemptBeginFailed(DirectFailure(_DATABASE_FAILURE.failure))
    (record,) = _records(
        caplog,
        [TransactionAttemptFinished(TRANSACTION.id, 1, 2, 1, outcome)],
        execution=TRANSACTION,
    )
    assert record.level == logging.DEBUG
    assert record.fields["outcome"] == "beginFailed"
    assert str(record.fields["error_type"]).endswith(".DatabaseError")
    assert "phase" not in record.fields
    assert "retry_eligible" not in record.fields


def test_the_resource_records_state_the_classification_and_never_the_native_text(
    caplog: pytest.LogCaptureFixture,
) -> None:
    # The built-in's disclosure rule reaching the two resource activities: a
    # record states the disposition and one `phase/code` per issue, at either
    # detail. The rich per-issue diagnostic stays on the event for a Handler
    # with an application-controlled export path, because a record's key set
    # here is literal and constant while the issues are a tuple.
    partial = Invalidated(
        (
            CleanupIssue(
                phase="inspect",
                code="not-idle",
                diagnostic=diagnostic_for(RuntimeError("its state was INTRANS")),
            ),
        )
    )
    release_unconfirmed = ReleaseUnconfirmed(
        (
            CleanupIssue(
                phase="return",
                code="handoff-failed",
                diagnostic=diagnostic_for(RuntimeError("the pool refused it")),
            ),
        )
    )
    started, acquired, failed, release_started, released, unheld = _records(
        caplog,
        [
            AcquisitionStarted(EXECUTION.id, 1, 2, 1, "reader_preferred"),
            AcquisitionFinished(
                EXECUTION.id, 2, 2, 1, 11, ConnectionAcquired("writer", "unavailable")
            ),
            AcquisitionFinished(
                EXECUTION.id,
                3,
                3,
                1,
                12,
                AcquisitionFailed(
                    "timeout",
                    DirectFailure(_DATABASE_FAILURE.failure),
                    partial,
                    "reader",
                    None,
                ),
            ),
            ReleaseStarted(EXECUTION.id, 4, 4, 1),
            ReleaseFinished(EXECUTION.id, 5, 4, 1, 13, 14, release_unconfirmed),
            ReleaseFinished(EXECUTION.id, 6, 5, 1, 15, 16, None),
        ],
        detail="diagnostic",
    )
    assert started.fields["transition"] == "acquisitionStarted"
    assert started.fields["route_policy"] == "reader_preferred"
    assert acquired.fields["outcome"] == "acquired"
    assert (acquired.fields["route"], acquired.fields["fallback"]) == ("writer", "unavailable")
    assert acquired.fields["duration_ns"] == 11
    assert failed.fields["outcome"] == "failed"
    assert failed.fields["reason"] == "timeout"
    assert (failed.fields["route"], failed.fields["fallback"]) == ("reader", None)
    assert failed.fields["cleanup"] == "invalidated"
    assert failed.fields["cleanup_issues"] == ("inspect/not-idle",)
    assert release_started.fields["transition"] == "releaseStarted"
    assert released.fields["cleanup"] == "release-unconfirmed"
    assert released.fields["cleanup_issues"] == ("return/handoff-failed",)
    assert (released.fields["duration_ns"], released.fields["hold_duration_ns"]) == (13, 14)
    # A context that established nothing on its way out says so rather than
    # being reported as a clean return; no conforming adapter reaches it.
    assert (unheld.fields["cleanup"], unheld.fields["cleanup_issues"]) == (None, ())
    for record in (failed, released):
        rendered = str(record.fields)
        assert "INTRANS" not in rendered
        assert "the pool refused it" not in rendered


def test_a_clean_return_is_the_disposition_it_established(
    caplog: pytest.LogCaptureFixture,
) -> None:
    (record,) = _records(caplog, [ReleaseFinished(EXECUTION.id, 1, 2, 1, 3, 4, Returned())])
    assert record.level == logging.DEBUG
    assert (record.fields["cleanup"], record.fields["cleanup_issues"]) == ("returned", ())


def test_a_failed_rollback_is_an_error_carrying_both_live_failures(
    caplog: pytest.LogCaptureFixture,
) -> None:
    outcome = AttemptRollbackFailed(
        _attempt_failure(retry_eligible=True),
        diagnostic_for(
            DatabaseError(category="connectionDead", native_code="08006", message="gone")
        ),
    )
    (record,) = _records(
        caplog,
        [TransactionAttemptFinished(TRANSACTION.id, 1, 2, 1, outcome)],
        execution=TRANSACTION,
        detail="diagnostic",
    )
    assert record.level == logging.ERROR
    assert record.fields["outcome"] == "rollbackFailed"
    assert record.fields["error_message"] == "the row vanished"
    assert (
        record.fields["rollback_error_message"]
        == "database-statement-failed: connectionDead [08006]: gone"
    )
    assert str(record.fields["rollback_error_type"]).endswith(".DatabaseError")

    caplog.clear()
    (safe,) = _records(
        caplog,
        [TransactionAttemptFinished(TRANSACTION.id, 1, 2, 1, outcome)],
        execution=TRANSACTION,
    )
    # The rollback failure is bounded by the same detail rule its trigger is: a
    # second live failure is no reason for one of them to carry a message the
    # operator did not ask for.
    assert str(safe.fields["rollback_error_type"]).endswith(".DatabaseError")
    assert "rollback_error_message" not in safe.fields
    assert "rollback_error_stack" not in safe.fields


def test_an_outer_invocation_states_the_policy_it_resolved(
    caplog: pytest.LogCaptureFixture,
) -> None:
    outer, joined = _records(
        caplog,
        [
            TransactionInvocationStarted(
                TRANSACTION.id,
                1,
                1,
                None,
                OuterInvocation(
                    "read_write",
                    "locking",
                    RetryPolicy(retry_deadlocks=False, retry_temporal_conflicts=False),
                    "serializable",
                ),
            ),
            TransactionInvocationStarted(TRANSACTION.id, 2, 3, 2, JoinedInvocation()),
        ],
        execution=TRANSACTION,
    )
    assert outer.fields["invocation"] == "outer"
    assert outer.fields["access_mode"] == "read_write"
    assert outer.fields["concurrency"] == "locking"
    assert outer.fields["max_retries"] == 10
    assert outer.fields["backoff_base_delay"] == 0.008
    assert outer.fields["backoff_max_delay"] == 1.0
    assert "retries" not in outer.fields
    assert outer.fields["retry_deadlocks"] is False
    assert outer.fields["retry_optimistic_conflicts"] is True
    assert outer.fields["retry_temporal_conflicts"] is False
    assert outer.fields["retry_exclusion_conflicts"] is True
    assert outer.fields["isolation"] == "serializable"
    assert joined.fields["invocation"] == "joined"
    assert "concurrency" not in joined.fields, "a joined call resolved no policy of its own"
    assert "max_retries" not in joined.fields, "a joined call resolved no policy of its own"
    assert "access_mode" not in joined.fields, "a joined call requests no mode of its own"
    assert "isolation" not in joined.fields, "a joined call may not renegotiate the level"


def test_an_invocation_that_requested_no_level_or_mode_omits_the_keys(
    caplog: pytest.LogCaptureFixture,
) -> None:
    # Omit-the-key, like `cause_activity`: the field's PRESENCE asserts that this
    # invocation named a level or a mode, and a null would read as a boundary
    # that ran at no isolation or in no mode — which no boundary does.
    (outer,) = _records(
        caplog,
        [
            TransactionInvocationStarted(
                TRANSACTION.id,
                1,
                1,
                None,
                OuterInvocation(None, "optimistic", RetryPolicy(max_retries=10), None),
            )
        ],
        execution=TRANSACTION,
    )
    assert outer.fields["concurrency"] == "optimistic"
    assert "isolation" not in outer.fields
    assert "access_mode" not in outer.fields


def test_a_read_only_invocation_states_its_mode_and_no_preference(
    caplog: pytest.LogCaptureFixture,
) -> None:
    (outer,) = _records(
        caplog,
        [
            TransactionInvocationStarted(
                TRANSACTION.id,
                1,
                1,
                None,
                OuterInvocation("read_only", None, RetryPolicy(max_retries=10), "repeatable_read"),
            )
        ],
        execution=TRANSACTION,
    )
    assert outer.fields["access_mode"] == "read_only"
    assert "concurrency" not in outer.fields
    assert outer.fields["isolation"] == "repeatable_read"


def test_every_invocation_and_batch_outcome_has_its_own_spelling(
    caplog: pytest.LogCaptureFixture,
) -> None:
    records = _records(
        caplog,
        [
            TransactionInvocationFinished(TRANSACTION.id, 1, 1, None, OuterInvocationCommitted()),
            TransactionInvocationFinished(
                TRANSACTION.id, 2, 1, None, OuterInvocationFailed(_failure())
            ),
            TransactionInvocationFinished(TRANSACTION.id, 3, 3, 2, JoinedInvocationReturned()),
            TransactionInvocationFinished(
                TRANSACTION.id, 4, 3, 2, JoinedInvocationRaised(_failure())
            ),
            FlushStarted(TRANSACTION.id, 5, 4, 2, "pre_commit"),
            FlushFinished(TRANSACTION.id, 6, 4, 2, FlushCompleted()),
            FlushFinished(TRANSACTION.id, 7, 5, 2, FlushFailed(_failure())),
            TransactionAttemptStarted(TRANSACTION.id, 8, 6, 1, "account"),
        ],
        execution=TRANSACTION,
    )
    assert [record.fields.get("outcome") for record in records] == [
        "committed",
        "failed",
        "returned",
        "raised",
        None,
        "completed",
        "failed",
        None,
    ]
    assert records[4].fields["trigger"] == "pre_commit"
    assert [record.level for record in records] == [
        logging.INFO,
        logging.ERROR,
        logging.DEBUG,
        logging.DEBUG,
        logging.DEBUG,
        logging.DEBUG,
        logging.DEBUG,
        logging.DEBUG,
    ]


def test_the_stream_vocabulary_logs_like_every_other_transition(
    caplog: pytest.LogCaptureFixture,
) -> None:
    records = _records(
        caplog,
        [
            StreamStarted(STREAM.id, 1, 1, None, "Account", "wire", 500, "edition"),
            StreamBatchStarted(STREAM.id, 2, 2, 1),
            StreamBatchFinished(STREAM.id, 3, 2, 1, StreamBatchCompleted()),
            StreamBatchFinished(STREAM.id, 4, 3, 1, StreamBatchFailed(_failure())),
            StreamFinished(STREAM.id, 5, 1, None, StreamExhausted()),
            StreamFinished(STREAM.id, 6, 1, None, StreamClosedEarly()),
            StreamFinished(STREAM.id, 7, 1, None, StreamFailed(_failure())),
        ],
        execution=STREAM,
    )
    assert records[0].fields["target"] == "Account"
    assert records[0].fields["purpose"] == "wire"
    assert records[0].fields["batch_size"] == 500
    assert records[0].fields["edition"] == "edition"
    assert [record.fields.get("outcome") for record in records[2:]] == [
        "completed",
        "failed",
        "exhausted",
        "closedEarly",
        "failed",
    ]
    # Closing early is how a caller stops reading rather than a failure of the
    # stream, so it summarizes at the level exhaustion does.
    assert [record.level for record in records[4:]] == [
        logging.INFO,
        logging.INFO,
        logging.ERROR,
    ]
    # Page batches are counted for the root summary exactly as reads and
    # flushes are, so a stream's own work is not invisible to it.
    assert records[4].fields["total_stream_batches"] == 1


def _concrete_transitions(alias: Any) -> set[type]:
    """Every concrete transition ``alias`` admits, through the union aliases.

    Derived from the algebra rather than restated, so a transition added to it
    joins the expectation below without anyone remembering to say so.
    """
    value = getattr(alias, "__value__", alias)
    found: set[type] = set()
    for member in get_args(value):
        if isinstance(member, type):
            found.add(member)
        else:
            found |= _concrete_transitions(member)
    return found


def test_the_logger_answers_every_transition_the_algebra_admits(
    caplog: pytest.LogCaptureFixture,
) -> None:
    # The closure claim, at runtime and in one place: the event union is what a
    # consumer has to be exhaustive over, and this is the consumer that is, so the
    # closure is stated here rather than being a byproduct of some suite that
    # happens to drive every kind of work.
    every: list[ExecutionEvent] = [
        ReadStarted(EXECUTION.id, 1, 1, None, "Account", "typed", "edition"),
        ReadFinished(EXECUTION.id, 2, 1, None, ReadCompleted()),
        FlushStarted(EXECUTION.id, 3, 2, 1, "read_dependency"),
        FlushFinished(EXECUTION.id, 4, 2, 1, FlushCompleted()),
        DatabaseCallStarted(EXECUTION.id, 5, 3, 2, "Account", "write", STATEMENT),
        DatabaseCallFinished(EXECUTION.id, 6, 3, 2, STATEMENT, 9, DatabaseWriteCompleted(1)),
        TransactionInvocationStarted(EXECUTION.id, 7, 4, 1, JoinedInvocation()),
        TransactionInvocationFinished(EXECUTION.id, 8, 4, 1, JoinedInvocationReturned()),
        TransactionAttemptStarted(EXECUTION.id, 9, 5, 1, "account"),
        TransactionAttemptFinished(EXECUTION.id, 10, 5, 1, AttemptCommitted()),
        StreamStarted(EXECUTION.id, 11, 6, 1, "Account", "wire", 100, None),
        StreamFinished(EXECUTION.id, 12, 6, 1, StreamExhausted()),
        StreamBatchStarted(EXECUTION.id, 13, 7, 6),
        StreamBatchFinished(EXECUTION.id, 14, 7, 6, StreamBatchCompleted()),
        AcquisitionStarted(EXECUTION.id, 15, 8, 1, "writer_only"),
        AcquisitionFinished(EXECUTION.id, 16, 8, 1, 11, ConnectionAcquired("writer", None)),
        ReleaseStarted(EXECUTION.id, 17, 9, 1),
        ReleaseFinished(EXECUTION.id, 18, 9, 1, 12, 13, Returned()),
    ]
    assert {type(event) for event in every} == _concrete_transitions(ExecutionEvent)

    records = _records(caplog, every)
    assert len({record.fields["transition"] for record in records}) == len(every)


def test_a_handler_error_is_logged_correlation_only(
    caplog: pytest.LogCaptureFixture,
) -> None:
    logger = _logger()
    provider = LoggingLifecycleProvider(logger, detail="diagnostic")
    error = ExecutionLifecycleHandlerError(
        execution_id=EXECUTION.id,
        sequence=3,
        activity_id=2,
        handler_type="app.metrics.Exporter",
        fanout_path=(1, 0),
        diagnostic=diagnostic_for(RuntimeError("the exporter queue is full")),
    )
    with caplog.at_level(logging.DEBUG, logger=logger.name):
        provider.report_handler_error(error)
    (record,) = [_written(captured) for captured in caplog.records]
    assert record.level == logging.ERROR
    assert record.message == "parallax execution lifecycle handler error"
    assert record.fields["handler_type"] == "app.metrics.Exporter"
    assert record.fields["fanout_path"] == (1, 0)
    assert record.fields["error_message"] == "the exporter queue is full"
    assert "transition" not in record.fields, "a report is not a transition of the stream"


def test_a_transition_the_logger_would_drop_is_never_described() -> None:
    # The saving, graded through the interface the test itself supplied rather
    # than through a byte count: `max_retries` is read only while a record is
    # being described, and the counters never touch it, so a Logger that would
    # drop the record leaves the policy unread entirely.
    class _CountingPolicy:
        backoff = AdaptiveBackoff()
        retry_deadlocks = retry_optimistic_conflicts = True
        retry_temporal_conflicts = retry_exclusion_conflicts = True

        def __init__(self) -> None:
            self.read = 0

        @property
        def max_retries(self) -> int:
            self.read += 1
            return 3

    def described(level: int) -> tuple[int, int]:
        logger = _logger(level)
        collected = _Collecting()
        logger.addHandler(collected)
        policy = _CountingPolicy()
        invocation = OuterInvocation("read_write", "locking", RetryPolicy(max_retries=3), None)
        object.__setattr__(invocation, "retry", policy)
        handler = LoggingLifecycleProvider(logger).open(TRANSACTION)
        assert handler is not None
        handler.handle(TransactionInvocationStarted(TRANSACTION.id, 1, 1, None, invocation))
        return policy.read, len(collected.records)

    assert described(logging.CRITICAL) == (0, 0)
    assert described(logging.INFO) == (0, 0)
    assert described(logging.DEBUG) == (1, 1)


def test_only_a_root_activity_or_an_attempt_finishing_is_worth_more_than_debug(
    caplog: pytest.LogCaptureFixture,
) -> None:
    # The level rule graded over every shape that can be worth more than DEBUG,
    # rather than asserted in a docstring: `execution.md` reserves INFO and ERROR
    # for a ROOT activity's own Finished and WARNING and ERROR for a Transaction
    # Attempt's, and gives DEBUG to every Started and every other Finished. An
    # operator filtering above DEBUG sees exactly those two shapes and no others.
    root = _failure("the root failed")
    for record in _records(
        caplog,
        [
            ReadStarted(EXECUTION.id, 1, 1, None, "Account", "typed", "edition"),
            ReadFinished(EXECUTION.id, 2, 1, None, ReadFailed(root)),
            ReadFinished(EXECUTION.id, 3, 2, 1, ReadFailed(root)),
            FlushFinished(EXECUTION.id, 4, 3, 1, FlushFailed(root)),
            DatabaseCallFinished(
                EXECUTION.id, 5, 4, 3, STATEMENT, 9, DatabaseCallFailed(_DATABASE_FAILURE)
            ),
            TransactionInvocationFinished(EXECUTION.id, 6, 1, None, OuterInvocationFailed(root)),
            TransactionInvocationFinished(EXECUTION.id, 7, 5, 1, JoinedInvocationRaised(root)),
            TransactionAttemptStarted(EXECUTION.id, 8, 6, 1, "account"),
            TransactionAttemptFinished(
                EXECUTION.id, 9, 6, 1, AttemptRolledBack(_attempt_failure(retry_eligible=True))
            ),
            TransactionAttemptFinished(
                EXECUTION.id, 10, 7, 1, AttemptRolledBack(_attempt_failure(retry_eligible=False))
            ),
            TransactionAttemptFinished(
                EXECUTION.id,
                11,
                8,
                1,
                AttemptRollbackFailed(
                    _attempt_failure(retry_eligible=True), diagnostic_for(RuntimeError("stuck"))
                ),
            ),
            StreamFinished(EXECUTION.id, 12, 9, 1, StreamFailed(root)),
            StreamBatchFinished(EXECUTION.id, 13, 10, 9, StreamBatchFailed(root)),
        ],
    ):
        above_debug = record.level > logging.DEBUG
        root_activity = record.fields["parent_activity"] is None
        attempt = record.fields["transition"] == "transactionAttemptFinished"
        assert not above_debug or root_activity or attempt, record.fields["transition"]


def test_a_level_between_the_rules_keeps_exactly_the_records_worth_it() -> None:
    # The level rule graded by ABSENCE as well as by presence. A Logger set
    # between DEBUG and ERROR keeps the one transition the rule promotes — the
    # rollback the invocation may still survive — and nothing around it, so a
    # rollback the rule got wrong is a record an operator never sees rather than
    # a record carrying the wrong name for its level.
    logger = _logger(logging.WARNING)
    collected = _Collecting()
    logger.addHandler(collected)
    handler = LoggingLifecycleProvider(logger).open(TRANSACTION)
    assert handler is not None
    for event in [
        TransactionAttemptStarted(TRANSACTION.id, 1, 2, 1, "account"),
        TransactionAttemptFinished(
            TRANSACTION.id, 2, 2, 1, AttemptRolledBack(_attempt_failure(retry_eligible=True))
        ),
        TransactionAttemptFinished(
            TRANSACTION.id, 3, 3, 1, AttemptRolledBack(_attempt_failure(retry_eligible=False))
        ),
        TransactionAttemptFinished(TRANSACTION.id, 4, 4, 1, AttemptCommitted()),
    ]:
        handler.handle(event)

    written = [_written(record) for record in collected.records]
    assert [(record.level, record.fields["transition"]) for record in written] == [
        (logging.WARNING, "transactionAttemptFinished")
    ]
    assert written[0].fields["retry_eligible"] is True


def test_the_root_summary_totals_survive_a_level_that_dropped_every_debug_record() -> None:
    # Why the counters run for every event rather than for the described ones:
    # the summary reports the work the whole operation did, so a total that
    # counted only the transitions a Logger kept would be wrong at every
    # production level — and an ERROR Logger keeps one of these fourteen.
    def totals(level: int) -> tuple[dict[str, object], int]:
        logger = _logger(level)
        collected = _Collecting()
        logger.addHandler(collected)
        port = ScriptedAdapter(
            Transact(Write(), commit=deadlock()), Transact(Write(), commit=deadlock())
        )
        db = account_db(port, LoggingLifecycleProvider(logger))
        try:
            with pytest.raises(DatabaseError):
                db.transact(lambda tx: tx.insert(new_account()), retry=fast_retry(1))
        finally:
            logger.removeHandler(collected)
        written = [_written(record) for record in collected.records]
        summary = written[-1]
        assert summary.level == logging.ERROR
        assert summary.fields["transition"] == "transactionInvocationFinished"
        totalled = {key: value for key, value in summary.fields.items() if key.startswith("total_")}
        assert isinstance(totalled.pop("total_database_duration_ns"), int), (
            "a measured duration accumulates from the same events but is not a count of them"
        )
        return totalled, len(written)

    described, every_record = totals(logging.DEBUG)
    # Two attempts, each bracketing its own connection: 14 execution events plus
    # the four resource transitions each attempt owes.
    assert described["total_events"] == 22
    assert every_record == 22

    quiet, one_record = totals(logging.ERROR)
    assert one_record == 1, "the failed root is the only record an ERROR Logger keeps"
    assert quiet == described


def test_a_whole_transaction_through_connect_reads_as_one_operation(
    caplog: pytest.LogCaptureFixture,
) -> None:
    # End to end through the seam an application installs: the levels an
    # operator would filter on, over a retry that succeeded, from a real
    # ``db.transact``.
    logger = _logger()
    port = ScriptedAdapter(Transact(Write(), commit=deadlock()), Transact(Write()))
    db = account_db(port, LoggingLifecycleProvider(logger))

    def body(tx: TxnContext) -> None:
        tx.insert(new_account())

    with caplog.at_level(logging.DEBUG, logger=logger.name):
        db.transact(body)

    written = [_written(record) for record in caplog.records]
    filtered = [(record.level, record.fields["transition"]) for record in written]
    assert (logging.WARNING, "transactionAttemptFinished") in filtered
    assert filtered[-1] == (logging.INFO, "transactionInvocationFinished")
    summary = written[-1].fields
    assert summary["total_attempts"] == 2
    assert summary["total_flushes"] == 2
    assert summary["total_affected_rows"] == 2
    assert UUID(str(summary["execution_id"])).version == 4


def test_a_read_through_connect_charges_its_pipeline_to_the_database_total_once(
    caplog: pytest.LogCaptureFixture, monkeypatch: pytest.MonkeyPatch
) -> None:
    now_ns = 0

    class _Clock:
        @staticmethod
        def perf_counter_ns() -> int:
            return now_ns

    class _TimedPort(ScriptedAdapter):
        def execute(
            self,
            sql: str,
            binds: Sequence[Bind],
            document_reads: Sequence[DocumentReadOrdinals] = (),
            *,
            read_only: bool = False,
        ) -> list[Row]:
            nonlocal now_ns
            now_ns += 1_000
            return super().execute(sql, binds, document_reads, read_only=read_only)

    monkeypatch.setattr("parallax.core.execution_lifecycle._activity.time", _Clock)
    logger = _logger()
    order = {
        "id": 1,
        "name": "Ada",
        "sku": "A-100",
        "qty": 5,
        "price": Decimal("10.50"),
        "active": True,
        "ordered_on": None,
    }
    port = _TimedPort(Read(rows=[order]), Read(times=2))
    db = own_root(
        connect(
            port,
            ORDERS,
            clock=FixedClock(FIXED),
            lifecycle_provider=LoggingLifecycleProvider(logger),
            binding=TEST_BINDING,
        )
    ).using_database_login()
    with caplog.at_level(logging.DEBUG, logger=logger.name):
        db.wire.find(
            {
                "target": "Order",
                "predicate": {"eq": {"path": "Order.id", "value": 1}},
                "includes": [
                    {"segments": [{"rel": "Order.items"}]},
                    {"segments": [{"rel": "Order.tags"}]},
                ],
            }
        )

    written = [_written(record).fields for record in caplog.records]
    calls = [fields for fields in written if fields["transition"] == "databaseCallFinished"]
    # The scripted port spends 1,000 ns on each statement, so the pipeline's one
    # invocation took 2,000 and both its calls report that.
    assert [fields["duration_ns"] for fields in calls] == [1_000, 2_000, 2_000]
    summary = written[-1]
    assert summary["total_database_calls"] == 3
    assert summary["total_database_duration_ns"] == 1_000 + 2_000
