from __future__ import annotations

from collections.abc import Callable, Mapping
from typing import Any

from parallax.core._execution._adoption import AdoptedExecution
from parallax.core._execution._options import OMITTED, Omitted, TxnOptions, patch_options
from parallax.core._execution._publication import (
    ServingModel,
    read_projection,
)
from parallax.core._execution._read_pipeline import (
    ReadQuery,
    ReadRepresentation,
    StandaloneRead,
    read_offset_page,
    read_stream_page,
    read_whole_result,
    resolved,
)
from parallax.core._execution._routing import OperationRouting, resolved_read_policy
from parallax.core._execution._transaction._attempt import ReadOnlyTxnAttempt, TxnAttempt
from parallax.core._execution._transaction._runner import TransactionRunner
from parallax.core._execution._unit_work.evidence import ReadEvidence
from parallax.core.execution_lifecycle._activity import (
    InstalledLifecycle,
    StreamBatchActivity,
    refuse_reentry,
)
from parallax.core.internal.auto_retry import RetryPolicy
from parallax.core.internal.concurrency import ConcurrencyPreference
from parallax.core.internal.db_port import IsolationLevel, Route, RouteCapabilities, RoutePolicy
from parallax.core.internal.execution_authority._authority import ExecutionAuthority
from parallax.core.internal.object_query._resolved import ResolvedObjectQuery
from parallax.core.internal.read_delivery._page_reader import PageResult
from parallax.core.internal.read_delivery._paging import (
    StreamPlan,
    StreamPosition,
    check_offset,
    check_size,
)
from parallax.core.internal.read_delivery._publication import Publication
from parallax.core.internal.read_delivery._read_plan import ReadPlanner
from parallax.core.internal.read_delivery._stream import StreamDelivery, check_batch_size

__all__ = ["ExecutionScope"]


class ExecutionScope:
    """One authority-selected, connectionless execution scope over a root's
    shared resources: its captured authority, its option defaults, its read
    policy, and the standalone reads and transactions run under them.

    Every operation refuses re-entry on its own first line. A lifecycle supplies
    one :class:`ReadRepresentation` per read — which captures its query
    spelling as the unresolved input the read resolves once it has adopted its
    selection, and builds the Publication its result is stated through — and a
    factory per transaction that turns each fully constructed
    :class:`TxnAttempt` or :class:`ReadOnlyTxnAttempt` into the context its
    callback is handed.

    Each standalone operation adopts whatever selection is current when it
    begins, through an adoption of its own, and is served under that selection
    for its whole execution. The scope holds the bound context SOURCE rather than
    a connection, because a connection belongs to one operation. A stream
    retains this scope for its whole delivery, and each of its pages is read
    inside the one read the delivery was begun as.

    The read policy applies only where an operation starts new execution — a
    standalone read or stream, or a new read-only transaction.
    Writable transactions always request the writer, and work that joins an
    active transaction inherits its connection without consulting this scope's
    routing at all. ``routes`` is the runtime's own immutable declaration,
    borrowed so a derivation can validate a policy without I/O.
    """

    __slots__ = (
        "_authority",
        "_lifecycle",
        "_options",
        "_planner",
        "_read_policy",
        "_routes",
        "_runner",
        "_serving",
    )

    def __init__(
        self,
        runner: TransactionRunner,
        authority: ExecutionAuthority,
        options: TxnOptions,
        read_policy: RoutePolicy,
        *,
        routes: Mapping[Route, RouteCapabilities],
        lifecycle: InstalledLifecycle | None,
        serving: ServingModel,
        planner: ReadPlanner,
    ) -> None:
        self._runner = runner
        self._authority = authority
        self._options = options
        self._read_policy: RoutePolicy = read_policy
        self._routes = routes
        self._lifecycle = lifecycle
        self._serving = serving
        self._planner = planner

    def _derived(self, options: TxnOptions, read_policy: RoutePolicy) -> ExecutionScope:
        return ExecutionScope(
            self._runner,
            self._authority,
            options,
            read_policy,
            routes=self._routes,
            lifecycle=self._lifecycle,
            serving=self._serving,
            planner=self._planner,
        )

    def with_options(
        self,
        *,
        retry: RetryPolicy | Omitted = OMITTED,
        concurrency: ConcurrencyPreference | Omitted = OMITTED,
        isolation: IsolationLevel | Omitted = OMITTED,
    ) -> ExecutionScope:
        """This scope's authority, routing, and resources under patched option
        defaults."""
        return self._derived(
            patch_options(
                self._options,
                retry=retry,
                concurrency=concurrency,
                isolation=isolation,
            ),
            self._read_policy,
        )

    def with_routing(self, *, read_policy: RoutePolicy) -> ExecutionScope:
        """This scope's authority, options, and resources under ``read_policy``,
        refused without I/O where the runtime declares no route to honor it."""
        return self._derived(self._options, resolved_read_policy(read_policy, self._routes))

    def find[Q, Eager](
        self,
        query: Q,
        /,
        *,
        representation: ReadRepresentation[Q, Publication[ReadEvidence, Eager, Any]],
    ) -> Eager:
        """One standalone whole-result read, published in ``representation``.

        Re-entry is refused first of all: a call that arrived from inside one of
        this root's own lifecycle contexts is refused before the model it would
        be served under, this query's shape, or anything downstream of them is
        even consulted (`m-execution-lifecycle`). The read is then begun and its
        publication built, which is where a selection that cannot publish the
        requested representation refuses — before the query is captured, and
        before the gate resolves it under that selection.
        """
        refuse_reentry(self._lifecycle)
        read = self.begin()
        publication = representation.publication_for(read.selected)
        return read_whole_result(
            read, representation.convert_query(query), publication, self._planner
        )

    def page[Q, Paged](
        self,
        query: Q,
        size: int,
        offset: int,
        /,
        *,
        representation: ReadRepresentation[Q, Publication[ReadEvidence, Any, Paged]],
    ) -> Paged:
        """One standalone page of ``query``, ``offset`` roots into its
        Continuation Order, published in ``representation``.

        Re-entry is refused first, then this call's own arguments are judged —
        the size, the offset, then the query captured — before the read is
        begun and its publication built, so a refused argument adopts nothing
        and reaches no executor.
        """
        refuse_reentry(self._lifecycle)
        check_size(size)
        check_offset(offset)
        read_query = representation.convert_query(query)
        read = self.begin()
        publication = representation.publication_for(read.selected)
        return read_offset_page(read, read_query, size, offset, publication, self._planner)

    def stream[Q, P: Publication[ReadEvidence, Any, Any]](
        self,
        query: Q,
        batch_size: int,
        /,
        *,
        representation: ReadRepresentation[Q, P],
    ) -> StreamDelivery[StandaloneRead, ReadQuery, P]:
        """One standalone streamed delivery, constructed and not yet entered.

        Re-entry is refused, then this call's own arguments are judged — the
        query captured, then the page size it was named with — and nothing
        model-dependent is: the delivery begins its read at entry, which is
        where its publication is built and its query resolved, once. Constructing
        a delivery begins no read, opens no activity, and reaches no executor.
        """
        refuse_reentry(self._lifecycle)
        read_query = representation.convert_query(query)
        check_batch_size(batch_size)
        return StreamDelivery(
            read_query, self, representation.publication_for, batch_size=batch_size
        )

    def begin(self) -> StandaloneRead:
        """One operation's read, adopting the selection current now."""
        adopted = AdoptedExecution(self._serving)
        selected = read_projection(adopted.adopt())
        return StandaloneRead(
            self._lifecycle,
            adopted,
            selected,
            OperationRouting(self._authority.source, self._read_policy),
        )

    def resolved(self, read: StandaloneRead, query: ReadQuery, /) -> ResolvedObjectQuery:
        return resolved(read, query)

    def page_at(
        self,
        read: StandaloneRead,
        plan: StreamPlan,
        position: StreamPosition,
        batch: StreamBatchActivity,
        /,
    ) -> PageResult[ReadEvidence]:
        return read_stream_page(read, plan, position, batch, self._planner)

    def transact[Tx, T](
        self,
        fn: Callable[[Tx], T],
        context_for: Callable[[TxnAttempt], Tx],
        /,
        *,
        retry: RetryPolicy | Omitted = OMITTED,
        concurrency: ConcurrencyPreference | Omitted = OMITTED,
        isolation: IsolationLevel | Omitted = OMITTED,
    ) -> T:
        """Run ``fn`` in a transaction under this scope's authority, joining the
        active one where this root opened it.

        Each explicit option overrides this scope's default for an outer
        invocation and must equal the active transaction's for a join; an
        omitted one inherits.
        """
        return self._runner.transact(
            fn,
            context_for,
            authority=self._authority,
            defaults=self._options,
            retry=retry,
            concurrency=concurrency,
            isolation=isolation,
        )

    def read_only[Tx, T](
        self,
        fn: Callable[[Tx], T],
        context_for: Callable[[ReadOnlyTxnAttempt], Tx],
        /,
        *,
        retry: RetryPolicy | Omitted = OMITTED,
        isolation: IsolationLevel | Omitted = OMITTED,
    ) -> T:
        """Run ``fn`` in a read-only transaction under this scope's authority,
        joining the active one where this root opened it read-only.

        The Retry Policy and isolation resolve exactly as :meth:`transact`'s do;
        this scope's Concurrency Preference has nothing to apply to.
        """
        return self._runner.read_only(
            fn,
            context_for,
            authority=self._authority,
            defaults=self._options,
            read_policy=self._read_policy,
            routes=self._routes,
            retry=retry,
            isolation=isolation,
        )
