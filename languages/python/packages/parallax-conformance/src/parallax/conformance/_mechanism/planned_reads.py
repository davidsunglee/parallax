from __future__ import annotations

from collections.abc import Callable, Sequence

from parallax.conformance._lifecycle_observation import LifecycleObservation
from parallax.conformance._mechanism.case_document import ByFind, ByPage, ByStream, CaseDelivery
from parallax.conformance._mechanism.sole_connection import ConnectsAsItself, body_outcome
from parallax.conformance._mechanism.transaction_control import read_only, transact
from parallax.conformance.case_format import TransactionKeywords, read_only_keywords
from parallax.core.internal.db_port import (
    AccessMode,
    DatabaseConnection,
    DocumentReadOrdinals,
    IsolationLevel,
    Row,
    TransactionOutcome,
)
from parallax.core.internal.dialect import Dialect
from parallax.core.internal.execution import ServingModel, TxnOptions
from parallax.core.internal.object_query import ObjectQueryNode
from parallax.core.internal.sql_gen import LoweredStatement
from parallax.snapshot import ReadOnlyTxnContext, ScopedDatabase, TxnContext

__all__ = ["planned_read"]


class _EmptyDatabase(ConnectsAsItself):
    """A database holding no rows, which answers every read with none.

    A read over it runs every step production takes before its first result
    arrives, so the statements it issues are the ones production plans for the
    query; what an empty root result prevents is only the child levels, whose
    binds are the parent keys a result would have supplied.
    """

    def __init__(self, dialect: Dialect) -> None:
        self.dialect = dialect

    def execute(
        self,
        sql: str,
        binds: Sequence[object],
        document_reads: Sequence[DocumentReadOrdinals] = (),
        *,
        read_only: bool = False,
    ) -> list[Row]:
        del sql, binds, document_reads, read_only
        return []

    def execute_write(self, sql: str, binds: Sequence[object]) -> int:  # pragma: no cover
        raise AssertionError(f"a planned read must not write: {sql!r}")

    def transaction[T](
        self,
        body: Callable[[DatabaseConnection], T],
        *,
        isolation: IsolationLevel | None = None,
        access_mode: AccessMode | None = None,
    ) -> TransactionOutcome[T]:
        del isolation, access_mode
        return body_outcome(self, body)


def planned_read(
    serving: ServingModel,
    options: TxnOptions,
    dialect: Dialect,
    query: ObjectQueryNode,
    *,
    delivery: CaseDelivery,
    transaction: TransactionKeywords | None = None,
    access_mode: AccessMode = "read_write",
) -> tuple[LoweredStatement, ...]:
    """The read statements production issues for ``query`` before any row arrives.

    The read is the public ``wire.find``, ``wire.stream``, or ``wire.page``
    ``delivery`` names, inside a transaction with ``transaction``'s keywords
    when given, opened through the entrypoint ``access_mode`` selects, so the
    lock suffix is the one that transaction's resolved preference and the
    target's Concurrency Facet produce, or none at all in a read-only one.
    """
    observation = LifecycleObservation()
    with observation.connect(_EmptyDatabase(dialect), serving, options=options) as root:
        db = root.using_database_login()

        def read(source: ScopedDatabase | TxnContext | ReadOnlyTxnContext) -> object:
            match delivery:
                case ByFind():
                    return source.wire.find(query)
                case ByStream(batch_size=batch_size):
                    with source.wire.stream(query, batch_size=batch_size) as stream:
                        return list(stream)
                case ByPage(size=size, offset=offset):
                    return source.wire.page(query, size=size, offset=offset)

        if transaction is None:
            read(db)
        elif access_mode == "read_only":
            read_only(db, read, **read_only_keywords(transaction, where="a read-only read"))
        else:
            transact(db, read, **transaction)
    return observation.since(0, "read")
