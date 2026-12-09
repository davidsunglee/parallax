from __future__ import annotations

import contextlib
from collections.abc import Callable, Generator
from typing import Unpack

from parallax.conformance.case_format import ReadOnlyKeywords, TransactionKeywords
from parallax.core.internal.db_port import (
    BeginFailed,
    CallbackRaised,
    CommitFailed,
    Committed,
    RollbackFailed,
    RolledBack,
    TransactionOutcome,
)
from parallax.snapshot import ReadOnlyTxnContext, ScopedDatabase, TxnContext

__all__ = [
    "abandoning",
    "absorbing_rollback",
    "committed",
    "read_only",
    "transact",
]


class _RollbackStep(Exception):
    """Sentinel raised inside a transaction body to abort a ``rollback: true`` step
    or an abandoned `uow` group."""


def transact[T](
    database: ScopedDatabase,
    body: Callable[[TxnContext], T],
    **keywords: Unpack[TransactionKeywords],
) -> T:
    """``db.transact`` as every lane drives it.

    ``keywords`` is the sparse projection of what the case authored: a field
    the case omitted is absent here and therefore omitted at the production
    call, so the root's defaults — never a value restated by a lane — resolve
    it.
    """
    return database.transact(body, **keywords)


def read_only[T](
    database: ScopedDatabase,
    body: Callable[[ReadOnlyTxnContext], T],
    **keywords: Unpack[ReadOnlyKeywords],
) -> T:
    """``db.read_only`` as every lane drives it, on the terms :func:`transact`
    drives ``db.transact``."""
    return database.read_only(body, **keywords)


def abandoning[C, T](body: Callable[[C], T], *, rollback: bool) -> Callable[[C], T]:
    """``body`` itself, or ``body`` followed by the abort a `rollback: true` step
    or an abandoned `uow` group asks for (`m-case-format`).

    The abort is raised inside the callback once ``body`` returns, so the unit
    of work discards what it still has buffered unsent, as `m-unit-work`
    "Abort" requires: only what ``body``'s own calls presented reaches the
    database. :func:`absorbing_rollback` absorbs it.
    """
    if not rollback:
        return body

    def abandoned(context: C) -> T:
        body(context)
        raise _RollbackStep

    return abandoned


def committed[T](outcome: TransactionOutcome[T]) -> T:
    """The value a boundary a lane drove itself committed, or the failure that
    ended it.

    A lane drives a few write choreographies straight against the port instead
    of through ``db.transact``, so it answers the outcome the same way the
    composition root does: a committed value is the result, and any other
    outcome raises what the case is grading — the deliberate rollback sentinel,
    or a genuine failure. A rollback that itself failed chains the two, since no
    case authors that outcome and a run reaching it has an unusable connection.
    """
    match outcome:
        case Committed(value):
            return value
        case BeginFailed(error) | RolledBack(CallbackRaised(error) | CommitFailed(error)):
            raise error
        case RollbackFailed(  # pragma: no cover - no case can break a connection mid-rollback
            CallbackRaised(error) | CommitFailed(error), rollback_error
        ):
            raise error from rollback_error


@contextlib.contextmanager
def absorbing_rollback() -> Generator[None]:
    """The scope a `rollback: true` step or an abandoned `uow` group ends in.

    Its callback aborts by raising the sentinel (:func:`abandoning`), through
    :func:`transact` or :func:`committed`, and this is the one place that
    sentinel is absorbed: the abort is the outcome the case asked for rather
    than a failure. Everything else propagates. A context manager rather than a parameter,
    because a lane enters this around whatever else the step entered, such as a
    boundary it drove itself, and the absorption has to close after all of it.
    """
    with contextlib.suppress(_RollbackStep):
        yield
