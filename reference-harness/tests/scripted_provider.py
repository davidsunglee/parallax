"""Scripted and refusing provider doubles shared by database-free case tests."""

from __future__ import annotations

import contextlib
from collections.abc import Collection, Iterator, Sequence
from dataclasses import dataclass
from typing import Any

import pytest

from reference_harness.case import Case
from reference_harness.case_runner import run_case
from reference_harness.database_binding import PhysicalTable

# --- the script a provider answers from -------------------------------------


@dataclass(frozen=True)
class Rows:
    """The rows the next ``query`` returns."""

    rows: tuple[dict[str, Any], ...] = ()


@dataclass(frozen=True)
class Affected:
    """The row count the next ``execute`` reports."""

    count: int = 1


type ScriptEntry = Rows | Affected | Exception


# --- the ordered record of what a run asked the database for ----------------
#
# A session is named by the order it was opened in, and ``None`` names the
# provider's own autocommit connection — the two boundaries a Scenario step can
# run on, and the whole of what distinguishes them from outside.


@dataclass(frozen=True)
class Reset:
    pass


@dataclass(frozen=True)
class Ddl:
    statements: int


@dataclass(frozen=True)
class Fixtures:
    table: PhysicalTable


@dataclass(frozen=True)
class Opened:
    session: int


@dataclass(frozen=True)
class Queried:
    session: int | None
    sql: str
    binds: tuple[Any, ...] = ()


@dataclass(frozen=True)
class Executed:
    session: int | None
    sql: str
    binds: tuple[Any, ...] = ()


@dataclass(frozen=True)
class Committed:
    session: int


@dataclass(frozen=True)
class RolledBack:
    session: int


type Call = Reset | Ddl | Fixtures | Opened | Queried | Executed | Committed | RolledBack


class SessionEnded(Exception):
    """Raised by a held session used after its transaction ended.

    Deliberately stricter than a driver, which would simply open a fresh
    transaction: refusing instead is the whole of how a run can tell a
    rows-in-hand observation from one still reaching back to the connection that
    produced it.
    """


class _ScriptedSession:
    """One held transaction, answering from the provider's own single script.

    Answers until it commits or rolls back and refuses after, so a step reading
    through a group's session can only be answered while that group is open.
    """

    def __init__(self, provider: ScriptedProvider, ordinal: int) -> None:
        self._provider = provider
        self._ordinal = ordinal
        self._ended = False
        self.dialect = provider.dialect

    def execute(self, sql: str, binds: Sequence[Any] = ()) -> int:
        self._refuse_if_ended(sql)
        return self._provider._execute(self._ordinal, sql, binds)

    def query(self, sql: str, binds: Sequence[Any] = ()) -> list[dict[str, Any]]:
        self._refuse_if_ended(sql)
        return self._provider._query(self._ordinal, sql, binds)

    def commit(self) -> None:
        self._ended = True
        self._provider.chronology.append(Committed(self._ordinal))

    def rollback(self) -> None:
        self._ended = True
        self._provider.chronology.append(RolledBack(self._ordinal))

    def _refuse_if_ended(self, sql: str) -> None:
        if self._ended:
            raise SessionEnded(f"session {self._ordinal} has ended: {sql!r}")


class ScriptedProvider:
    """A ``DatabaseProvider`` answering from one immutable positional script.

    Every call that returns a value — a ``query`` on the provider or on any held
    session, an ``execute`` on either — takes the next script entry, whichever
    connection issued it, so the script IS the run's expected chronology of
    answers. An entry of the wrong kind for the call that reached it, or a call
    the script does not carry, is a bug in the test rather than a case failure and
    raises a plain ``AssertionError`` no ``CaseFailure`` expectation can absorb.
    An ``Exception`` entry is raised instead of answered, which is how a driver
    failure is scripted without a driver.

    Used as a context manager it also refuses a script the run did not exhaust, so
    a test cannot silently stop describing what it claims to describe.
    """

    def __init__(self, script: Sequence[ScriptEntry] = (), dialect: str = "postgres") -> None:
        self.dialect = dialect
        self.chronology: list[Call] = []
        self._script = list(script)
        self._consumed = 0
        self._sessions = 0

    # --- provisioning ------------------------------------------------------

    def reset(self, qualifiers: Collection[tuple[str, ...]]) -> None:
        del qualifiers
        self.chronology.append(Reset())

    def apply_ddl(self, statements: Sequence[str]) -> None:
        self.chronology.append(Ddl(len(list(statements))))

    def load(
        self, table: PhysicalTable, columns: Sequence[str], rows: Sequence[Sequence[Any]]
    ) -> None:
        self.chronology.append(Fixtures(table))

    # --- the autocommit connection -----------------------------------------

    def query(self, sql: str, binds: Sequence[Any] = ()) -> list[dict[str, Any]]:
        return self._query(None, sql, binds)

    def execute(self, sql: str, binds: Sequence[Any] = ()) -> int:
        return self._execute(None, sql, binds)

    @contextlib.contextmanager
    def open_session(self, isolation: str | None = None) -> Iterator[_ScriptedSession]:
        ordinal = self._sessions
        self._sessions += 1
        self.chronology.append(Opened(ordinal))
        yield _ScriptedSession(self, ordinal)

    # --- what a test reads back --------------------------------------------

    @property
    def sessions(self) -> int:
        """How many sessions the run opened."""
        return self._sessions

    def __enter__(self) -> ScriptedProvider:
        return self

    def __exit__(self, exc_type: Any, exc: Any, tb: Any) -> None:
        if exc_type is None and self._consumed != len(self._script):
            raise AssertionError(
                f"the script carries {len(self._script)} entr(ies); the run consumed "
                f"{self._consumed}"
            )

    # --- the script ---------------------------------------------------------

    def _next(self, what: str, sql: str) -> ScriptEntry:
        if self._consumed >= len(self._script):
            raise AssertionError(
                f"the script carries {len(self._script)} entr(ies); {what} "
                f"{self._consumed} asked for one more: {sql!r}"
            )
        entry = self._script[self._consumed]
        self._consumed += 1
        if isinstance(entry, Exception):
            raise entry
        return entry

    def _query(self, session: int | None, sql: str, binds: Sequence[Any]) -> list[dict[str, Any]]:
        self.chronology.append(Queried(session, sql, tuple(binds)))
        entry = self._next("query", sql)
        assert isinstance(entry, Rows), f"query {sql!r} reached a scripted {entry!r}"
        return [dict(row) for row in entry.rows]

    def _execute(self, session: int | None, sql: str, binds: Sequence[Any]) -> int:
        self.chronology.append(Executed(session, sql, tuple(binds)))
        entry = self._next("execute", sql)
        assert isinstance(entry, Affected), f"execute {sql!r} reached a scripted {entry!r}"
        return entry.count


class DatabaseRefused(Exception):
    """Raised by :class:`RefusingProvider` on any database access at all.

    Not a ``CaseFailure``: it stands in for the native driver exception a caller
    is promised arrives unchanged, so a test that sees it knows the package got
    through every judgement without an authored failure and then asked for a
    database.
    """


class RefusingProvider:
    """A ``DatabaseProvider`` that refuses every call it is given."""

    def __init__(self, dialect: str = "postgres") -> None:
        self.dialect = dialect

    def reset(self, qualifiers: Collection[tuple[str, ...]]) -> None:
        raise DatabaseRefused("reset")

    def apply_ddl(self, statements: Sequence[str]) -> None:
        raise DatabaseRefused("apply_ddl")

    def load(
        self, table: PhysicalTable, columns: Sequence[str], rows: Sequence[Sequence[Any]]
    ) -> None:
        raise DatabaseRefused("load")

    def query(self, sql: str, binds: Sequence[Any] = ()) -> list[dict[str, Any]]:
        raise DatabaseRefused("query")

    def execute(self, sql: str, binds: Sequence[Any] = ()) -> int:
        raise DatabaseRefused("execute")

    def open_session(self, isolation: str | None = None) -> Any:
        raise DatabaseRefused("open_session")


def assert_write_judged(case: Case, dialect: str) -> None:
    """A valid write reaches reset. A failure in grading must precede every provider call."""
    with pytest.raises(DatabaseRefused, match="reset"):
        run_case(case, RefusingProvider(dialect))
