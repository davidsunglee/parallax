"""Testcontainers-backed Postgres provider (dialect = "postgres").

Boots a real Postgres in a container (clean / migrated / isolated) and satisfies
the ``DatabaseProvider`` seam. Per m-case-format/DQ15 the image is pinned at the latest
stable Postgres major; bump the tag as new majors ship.
"""

from __future__ import annotations

import json
from collections.abc import Collection, Iterator, Sequence
from contextlib import contextmanager
from datetime import datetime
from types import TracebackType
from typing import Any, cast

import psycopg
from psycopg.abc import QueryNoTemplate
from psycopg.adapt import Loader
from psycopg.types.json import Jsonb, JsonbBinaryLoader, JsonbLoader
from testcontainers.community.postgres import PostgresContainer

from .. import errors
from .._declared_contributor import TEMPORAL_INFINITY
from .._sql_placeholders import array_bind_indices, bound_driver_sql
from ..database_binding import PhysicalTable
from ..ddl_builder import qualified_table, quote_identifier
from ..document_codec import ParsedJsonString, is_document
from ..portable_literal import AuthoredNumber
from . import (
    Catalog,
    SequenceDefinition,
    build_catalog,
    register,
    sequence_definitions,
    with_sequences,
)

# The provisioning seam pins a stable Postgres major (m-case-format/DQ15).
POSTGRES_IMAGE = "postgres:18"

# Postgres keys on the SQLSTATE string; a code absent here is `errors.UNKNOWN`, so
# an unclassified error fails an assertion loudly rather than passing silently.
_CODES: dict[str, str] = {
    "23505": errors.UNIQUE_VIOLATION,
    "23514": errors.CONSTRAINT_VIOLATION,  # check_violation
    "23P01": errors.CONSTRAINT_VIOLATION,  # exclusion_violation
    "40P01": errors.DEADLOCK,
    "40001": errors.DEADLOCK,  # serialization_failure -- retriable, folded into deadlock
    "55P03": errors.LOCK_WAIT_TIMEOUT,  # lock_not_available (SET lock_timeout exceeded)
}

# `pg_catalog` rather than `information_schema`: the standard views report an
# index only through the constraint that owns one, and a bare `create index` owns
# no constraint, so a named non-unique index would be invisible there.
_CATALOG_COLUMNS = """
select n.nspname as table_schema,
       c.relname as table_name,
       a.attname as column_name,
       format_type(a.atttypid, a.atttypmod) as column_type,
       not a.attnotnull as is_nullable
from pg_catalog.pg_class c
join pg_catalog.pg_namespace n on n.oid = c.relnamespace
join pg_catalog.pg_attribute a on a.attrelid = c.oid
where n.nspname = any(%s) and a.attnum > 0 and not a.attisdropped
  and c.relname = any(%s)
"""

_CATALOG_SEQUENCES = """
select n.nspname as sequence_schema,
       c.relname as sequence_name,
       format_type(s.seqtypid, null) as data_type,
       s.seqincrement as increment,
       s.seqmin as minimum,
       s.seqmax as maximum,
       s.seqcycle as cycles
from pg_catalog.pg_sequence s
join pg_catalog.pg_class c on c.oid = s.seqrelid
join pg_catalog.pg_namespace n on n.oid = c.relnamespace
where n.nspname = any(%s) and c.relname = any(%s)
"""

# `indkey` is the ordered component vector, so `with ordinality` recovers the
# component ORDER a physical access path depends on.
_CATALOG_INDICES = """
select n.nspname as table_schema,
       c.relname as table_name,
       i.relname as index_name,
       x.indisunique as is_unique,
       a.attname as column_name,
       k.ordinality as position
from pg_catalog.pg_index x
join pg_catalog.pg_class c on c.oid = x.indrelid
join pg_catalog.pg_class i on i.oid = x.indexrelid
join pg_catalog.pg_namespace n on n.oid = c.relnamespace
join unnest(x.indkey) with ordinality as k(attnum, ordinality) on true
join pg_catalog.pg_attribute a on a.attrelid = c.oid and a.attnum = k.attnum
where n.nspname = any(%s) and c.relname = any(%s)
order by i.relname, k.ordinality
"""

# Each portable Isolation Level (m-db-port), keyed by the core serialized value a
# case declares, as the statements that open a session at it. Postgres reaches all
# three by name and needs nothing else: Read Committed takes a fresh snapshot per
# statement, Repeatable Read a transaction-stable one, and Serializable is SSI.
_ISOLATION: dict[str, tuple[str, ...]] = {
    "read-committed": (
        "set session characteristics as transaction isolation level read committed",
    ),
    "repeatable-read": (
        "set session characteristics as transaction isolation level repeatable read",
    ),
    "serializable": ("set session characteristics as transaction isolation level serializable",),
}


# Each portable Access Mode (m-db-port), keyed by its core serialized value, as the
# statement that opens a session in it.
_ACCESS_MODE: dict[str, str] = {
    "read-only": "set session characteristics as transaction read only",
    "read-write": "set session characteristics as transaction read write",
}


def _schema(qualifier: tuple[str, ...]) -> str:
    (schema,) = qualifier
    return schema


def _adapt(value: Any) -> Any:
    """Adapt a fixture / bind value for binding.

    A portable document (``document_codec.is_document``) is destined for a JSONB
    column — a fixture row's stored document, a golden write-sequence bind carrying
    the whole document atomically, or a containment candidate — and psycopg does not
    auto-adapt a plain mapping, so it is wrapped in ``Jsonb`` here. Serialization sits
    below the bind, which is why a golden authors the document and never its rendered
    text (m-case-format). ``None`` (a null nullable value object) and every scalar pass
    through unchanged (binding SQL ``NULL`` / the literal).
    """
    if value is TEMPORAL_INFINITY:
        return "infinity"
    if is_document(value):
        return Jsonb(value)
    return value


def _adapt_array(values: Any) -> Any:
    """Adapt each element of an array bind as it would bind alone, so a ``None``
    element is SQL ``NULL`` exactly as a lone ``None`` bind is.

    A document element is wrapped whole, so a nested JSON array or a JSON null
    inside it stays part of that one ``jsonb`` element rather than becoming an
    array dimension or an array ``NULL``. psycopg dumps an array of one Python
    type only, so a timestamp array holding the open bound spells every finite
    instant as ISO-8601 text beside ``infinity`` for the statement's cast to read.
    """
    if not isinstance(values, list):
        return values
    elements = [_adapt(value) for value in values]
    if any(value is TEMPORAL_INFINITY for value in values):
        return [
            element.isoformat() if isinstance(element, datetime) else element
            for element in elements
        ]
    return elements


def _statement_binds(sql: str, binds: Sequence[Any]) -> tuple[Any, ...]:
    array_binds = array_bind_indices(sql)
    return tuple(
        _adapt_array(value) if index in array_binds else _adapt(value)
        for index, value in enumerate(binds)
    )


_LOCK_WAITS = (
    "select count(*) from pg_stat_activity "
    "where datname = current_database() and wait_event_type = 'Lock'"
)
_EXTENDED_LOCK_TIMEOUT = "set lock_timeout = '10s'"


def _trusted_query(sql: str) -> QueryNoTemplate:
    """Mark harness-controlled SQL as trusted for psycopg's LiteralString stubs."""
    return cast(QueryNoTemplate, sql)


def _load_authored_json(data: str | bytes) -> Any:
    parsed = json.loads(data, parse_float=AuthoredNumber)
    return ParsedJsonString(parsed) if isinstance(parsed, str) else parsed


class _IsoTimestamptzLoader(Loader):
    """Read ``timestamptz`` columns as stable ISO-8601 UTC text.

    Two reasons the default datetime loader is unusable for the temporal suite:

    1. **Native infinity.** Postgres' ``'infinity'::timestamptz`` (the m-core open
       upper bound) has no Python ``datetime`` representation — the default
       loader raises ``DataError`` on read. We pass it through as the literal
       string ``"infinity"`` (and ``"-infinity"``).
    2. **Stable comparison.** Finite instants are re-rendered to canonical
       ISO-8601 with an explicit ``+00:00`` offset, so a milestone column
       compares to an ISO-string ``then.tableState`` value deterministically
       regardless of Postgres' own text rendering, and never routes through a
       ``datetime`` object whose equality semantics differ from the fixture.
    """

    def load(self, data: Any) -> str:
        if isinstance(data, (bytes, bytearray, memoryview)):
            data = bytes(data).decode()
        text = str(data)
        if text in ("infinity", "-infinity"):
            return text
        return datetime.fromisoformat(text).isoformat()


class _StableTextLoader(Loader):
    """Read scalar values as stable text when driver-native types vary.

    The scalar compatibility fixture projects ``time`` and ``uuid`` columns
    directly. Reading them as text keeps expected rows plain YAML strings rather
    than psycopg-specific Python objects.
    """

    def load(self, data: Any) -> str:
        if isinstance(data, (bytes, bytearray, memoryview)):
            return bytes(data).decode()
        return str(data)


class _AuthoredJsonbLoader(JsonbLoader):
    """Read a ``jsonb`` document keeping the digits each number was stored with.

    psycopg's default loader parses a number into a binary float, which makes
    ``0.1`` and ``0.10000000000000001`` one value — and a float leaf's canonical
    spelling is a property of exactly those digits, so the stored-data refusal
    ``document_codec.decode_leaf`` owes a noncanonical number would have nothing
    left to refuse it by.
    """

    _loads = staticmethod(_load_authored_json)


class _AuthoredJsonbBinaryLoader(JsonbBinaryLoader):
    _loads = staticmethod(_load_authored_json)


def _register_stable_loaders(conn: psycopg.Connection[Any]) -> None:
    """Read instant, driver-native scalar, and document columns as stable values
    on *conn*.

    Every connection the harness reads a case row through registers the same
    loaders: the autocommit one a provider owns and the manual-commit one a held
    session runs on. A grouped scenario read runs on the session, so a connection
    left with psycopg's defaults would raise on the open Transaction-Time bound
    the autocommit connection reads as ``"infinity"`` — the two lanes would then
    disagree about what a milestone row IS.
    """
    conn.adapters.register_loader("timestamptz", _IsoTimestamptzLoader)
    conn.adapters.register_loader("timestamp", _IsoTimestamptzLoader)
    conn.adapters.register_loader("time", _StableTextLoader)
    conn.adapters.register_loader("uuid", _StableTextLoader)
    conn.adapters.register_loader("jsonb", _AuthoredJsonbLoader)
    conn.adapters.register_loader("jsonb", _AuthoredJsonbBinaryLoader)


class PostgresProvider:
    """A clean, migrated, isolated Postgres database for one suite run."""

    dialect = "postgres"

    def __init__(self, connection_url: str) -> None:
        self._url = connection_url
        # One long-lived connection serves every case, and `reset` drops and
        # recreates the schema underneath it, so a server-side prepared plan can
        # outlive the table it was planned against: two models declaring a
        # same-named table with different columns (`models/person.yaml` and
        # `models/animal.yaml` each declare `person`) make the identical golden
        # SQL text change result type between cases, which Postgres refuses with
        # `cached plan must not change result type`. Automatic preparation is a
        # throughput optimization the harness never depends on — it grades SQL
        # text and returned rows — so it is disabled rather than invalidated
        # per reset.
        self._conn = psycopg.connect(connection_url, autocommit=True, prepare_threshold=None)
        self._owned: set[str] = set()
        # Read instant columns as stable ISO-8601 / "infinity" text (see the
        # loader docstring): infinity-safe and deterministic for row comparison.
        _register_stable_loaders(self._conn)

    # --- DatabaseProvider seam ---------------------------------------------

    def reset(self, qualifiers: Collection[tuple[str, ...]]) -> None:
        """Drop every schema this provider created, and recreate each of
        *qualifiers* (one schema each) empty."""
        wanted = {_schema(qualifier) for qualifier in qualifiers}
        with self._conn.cursor() as cur:
            for schema in sorted(self._owned | wanted):
                cur.execute(
                    _trusted_query(
                        f"drop schema if exists {quote_identifier(schema, self.dialect)} cascade"
                    )
                )
            self._owned = set()
            for schema in sorted(wanted):
                cur.execute(
                    _trusted_query(f"create schema {quote_identifier(schema, self.dialect)}")
                )
                self._owned.add(schema)

    def apply_ddl(self, statements: Sequence[str]) -> None:
        with self._conn.cursor() as cur:
            for statement in statements:
                cur.execute(_trusted_query(statement))

    def catalog(
        self, tables: Sequence[PhysicalTable], sequences: Sequence[PhysicalTable] = ()
    ) -> Catalog:
        """The physical shape Postgres itself reports for the physical *tables*
        and *sequences*."""
        return with_sequences(self._tables(tables), sequences, self._sequences(sequences))

    def _sequences(self, sequences: Sequence[PhysicalTable]) -> list[SequenceDefinition]:
        if not sequences:
            return []
        with self._conn.cursor() as cur:
            cur.execute(
                _trusted_query(_CATALOG_SEQUENCES),
                (
                    sorted({_schema(sequence.qualifier) for sequence in sequences}),
                    sorted({sequence.name for sequence in sequences}),
                ),
            )
            return sequence_definitions(cur.fetchall())

    def _tables(self, tables: Sequence[PhysicalTable]) -> Catalog:
        if not tables:
            return Catalog(tables=())
        binds = (
            sorted({_schema(table.qualifier) for table in tables}),
            sorted({table.name for table in tables}),
        )
        with self._conn.cursor() as cur:
            cur.execute(_trusted_query(_CATALOG_COLUMNS), binds)
            columns = [
                (str(row[0]), str(row[1]), str(row[2]), str(row[3]), bool(row[4]))
                for row in cur.fetchall()
            ]
            cur.execute(_trusted_query(_CATALOG_INDICES), binds)
            components = [
                (str(row[0]), str(row[1]), str(row[2]), bool(row[3]), str(row[4]))
                for row in cur.fetchall()
            ]
        return build_catalog(tables, columns, components)

    def load(
        self,
        table: PhysicalTable,
        columns: Sequence[str],
        rows: Sequence[Sequence[Any]],
    ) -> None:
        if not rows:
            return
        col_list = ", ".join(quote_identifier(column, self.dialect) for column in columns)
        placeholders = ", ".join(["?"] * len(columns))
        target = qualified_table(table, self.dialect)
        sql = f"insert into {target} ({col_list}) values ({placeholders})"
        with self._conn.cursor() as cur:
            cur.executemany(
                _trusted_query(bound_driver_sql(sql, self.dialect)),
                [tuple(_adapt(value) for value in row) for row in rows],
            )

    def query(self, sql: str, binds: Sequence[Any] = ()) -> list[dict[str, Any]]:
        with self._conn.cursor() as cur:
            if binds:
                cur.execute(
                    _trusted_query(bound_driver_sql(sql, self.dialect)),
                    _statement_binds(sql, binds),
                )
            else:
                # No binds: execute the SQL verbatim with NO params, so psycopg
                # does not treat literal `%` (e.g. a `like '%a%'` pattern in a
                # naive referenceSql) as a parameter placeholder.
                cur.execute(_trusted_query(sql))
            description = cur.description
            if description is None:
                raise RuntimeError("query produced no result columns")
            column_names = [desc.name for desc in description]
            return [dict(zip(column_names, row, strict=True)) for row in cur.fetchall()]

    def execute(self, sql: str, binds: Sequence[Any] = ()) -> int:
        # Golden DML stores `?` placeholders (m-sql); psycopg uses `%s`. Translate
        # positional placeholders for execution, mirroring `query`. A value-object
        # document bind (dict/list) is wrapped in `Jsonb` via `_adapt` so a
        # whole-document write binds correctly (m-value-object).
        with self._conn.cursor() as cur:
            if binds:
                cur.execute(
                    _trusted_query(bound_driver_sql(sql, self.dialect)),
                    _statement_binds(sql, binds),
                )
            else:
                cur.execute(_trusted_query(sql))
            return cur.rowcount

    def native_error_code(self, exc: Exception) -> str | None:
        """The SQLSTATE psycopg attaches to a database error (else None)."""
        return getattr(exc, "sqlstate", None)

    def classify_error(self, exc: Exception) -> str:
        """Map a raised psycopg error to a neutral m-db-error category (see errors.py)."""
        code = self.native_error_code(exc)
        return errors.UNKNOWN if code is None else _CODES.get(code, errors.UNKNOWN)

    def lock_waits(self) -> int:
        """How many backends of this database are waiting for a lock now."""
        with self._conn.cursor() as cur:
            cur.execute(_trusted_query(_LOCK_WAITS))
            row = cur.fetchone()
        return 0 if row is None else int(row[0])

    @contextmanager
    def open_session(
        self, isolation: str | None = None, access_mode: str | None = None
    ) -> Iterator[_PgTxSession]:
        """A second connection in MANUAL-commit mode, for lock contention.

        Deadlock / lock-wait-timeout cases need two connections each holding a row
        lock across a barrier, so this session does NOT autocommit (unlike the
        provider's own connection). Lock-contention tuning is
        applied + committed on open so a blocked lock fails fast instead of
        hanging the suite: ``deadlock_timeout`` shortens PG's cycle-detector delay
        and ``lock_timeout`` bounds a plain lock wait.

        A declared ``isolation`` and ``access_mode`` are applied first, as the
        session's own defaults, because a case's whole choreography is one
        transaction on this connection and Postgres accepts either only before
        that transaction's first query.
        Session scope is right here and wrong for a real adapter: this provider
        creates and closes the connection itself, so the setting outlives no
        caller's transaction and there is nothing to restore.
        """
        conn = psycopg.connect(self._url, autocommit=False)
        _register_stable_loaders(conn)
        try:
            with conn.cursor() as cur:
                for statement in _ISOLATION[isolation] if isolation is not None else ():
                    cur.execute(_trusted_query(statement))
                if access_mode is not None:
                    cur.execute(_trusted_query(_ACCESS_MODE[access_mode]))
                cur.execute(_trusted_query("set deadlock_timeout = '100ms'"))
                cur.execute(_trusted_query("set lock_timeout = '250ms'"))
            conn.commit()  # persist the SETs beyond this implicit transaction
        except BaseException:
            conn.close()
            raise
        session = _PgTxSession(conn)
        try:
            yield session
        finally:
            session.close()

    def close(self) -> None:
        if self._conn is not None and not self._conn.closed:
            self._conn.close()


class _PgTxSession:
    """A manual-commit Postgres connection for two-node lock-contention cases."""

    dialect = "postgres"

    def __init__(self, conn: psycopg.Connection[Any]) -> None:
        self._conn = conn

    def execute(self, sql: str, binds: Sequence[Any] = ()) -> int:
        with self._conn.cursor() as cur:
            if binds:
                cur.execute(
                    _trusted_query(bound_driver_sql(sql, self.dialect)),
                    _statement_binds(sql, binds),
                )
            else:
                cur.execute(_trusted_query(sql))
            return cur.rowcount

    def query(self, sql: str, binds: Sequence[Any] = ()) -> list[dict[str, Any]]:
        with self._conn.cursor() as cur:
            if binds:
                cur.execute(
                    _trusted_query(bound_driver_sql(sql, self.dialect)),
                    _statement_binds(sql, binds),
                )
            else:
                cur.execute(_trusted_query(sql))
            description = cur.description
            if description is None:
                raise RuntimeError("query produced no result columns")
            column_names = [desc.name for desc in description]
            return [dict(zip(column_names, row, strict=True)) for row in cur.fetchall()]

    def commit(self) -> None:
        self._conn.commit()

    def rollback(self) -> None:
        self._conn.rollback()

    def extend_lock_wait(self) -> None:
        # A plain SET takes no snapshot, so it leaves a Repeatable Read
        # transaction's snapshot to the statement the choreography authored.
        with self._conn.cursor() as cur:
            cur.execute(_trusted_query(_EXTENDED_LOCK_TIMEOUT))

    def close(self) -> None:
        if self._conn is not None and not self._conn.closed:
            self._conn.close()


@contextmanager
def postgres_provider() -> Iterator[PostgresProvider]:
    """Boot a pinned Postgres container and yield a provider bound to it."""
    container = PostgresContainer(POSTGRES_IMAGE)
    container.start()
    provider: PostgresProvider | None = None
    try:
        # driver=None yields a plain postgresql:// URL that psycopg 3 accepts.
        url = container.get_connection_url(driver=None)
        provider = PostgresProvider(url)
        yield provider
    finally:
        if provider is not None:
            provider.close()
        container.stop()


class _PostgresFactory:
    """Callable + context-manager adapter so the registry can ``with factory()``."""

    def __call__(self) -> _PostgresFactory:
        self._cm = postgres_provider()
        return self

    def __enter__(self) -> PostgresProvider:
        return self._cm.__enter__()

    def __exit__(
        self,
        exc_type: type[BaseException] | None,
        exc: BaseException | None,
        tb: TracebackType | None,
    ) -> bool | None:
        return self._cm.__exit__(exc_type, exc, tb)


register("postgres", _PostgresFactory())
