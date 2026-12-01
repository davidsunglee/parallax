from __future__ import annotations

from collections.abc import Callable
from dataclasses import dataclass
from typing import Any, Protocol

from parallax.core._execution._adoption import AdoptedExecution
from parallax.core._execution._connection_lifecycle import enter_connection, exit_connection
from parallax.core._execution._page_origins import ReadEvidenceCollector
from parallax.core._execution._publication import SelectedReadModel
from parallax.core._execution._read_query import resolve_read_query
from parallax.core._execution._retention import ReadEvidenceContext
from parallax.core._execution._routing import OperationRouting
from parallax.core._execution._unit_work.evidence import ReadEvidence
from parallax.core.execution_lifecycle._activity import (
    ActivityTarget,
    DatabaseCallScope,
    InstalledLifecycle,
    ReadActivity,
    StreamActivity,
    StreamBatchActivity,
    open_read_root,
    open_stream_root,
)
from parallax.core.execution_lifecycle._events import ResultRepresentation
from parallax.core.internal import continuation
from parallax.core.internal.concurrency import ConcurrencyPreference
from parallax.core.internal.db_port import DatabaseConnection
from parallax.core.internal.entity._authored_resolver import typed_query_interpretation
from parallax.core.internal.entity._expressions import AuthoredQuery
from parallax.core.internal.metamodel import Metamodel
from parallax.core.internal.object_query import ObjectQueryNode, QueryInput
from parallax.core.internal.object_query._resolved import ResolvedObjectQuery
from parallax.core.internal.read_delivery._page_reader import (
    EMPTY_PAGE_ORIGIN_COLLECTOR,
    PageOriginCollector,
    PageReadContext,
    PageResult,
    read_page,
)
from parallax.core.internal.read_delivery._paging import PageRequest, StreamPlan, StreamPosition
from parallax.core.internal.read_delivery._publication import Publication
from parallax.core.internal.read_delivery._read_plan import ReadPlan, ReadPlanner
from parallax.core.internal.read_delivery._stream import StreamRead
from parallax.core.internal.temporal_read import TemporalShape

__all__ = [
    "ReadExecution",
    "ReadInputs",
    "ReadQuery",
    "ReadRepresentation",
    "StandaloneRead",
    "interpreted",
    "read_offset_page",
    "read_stream_page",
    "read_whole_result",
    "resolved",
]

type ReadQuery = ObjectQueryNode | AuthoredQuery
"""What a read is handed to resolve once it has adopted its selection: a
canonical Object Query, or a Typed query's authored state."""


class ReadRepresentation[Q, P: Publication[ReadEvidence, Any, Any]](Protocol):
    """The two steps a lifecycle supplies one read in one representation.

    :meth:`convert_query` captures the caller's query spelling before any
    selection is adopted, judging nothing model-dependent. :meth:`publication_for`
    builds the fresh delivery-scoped Publication once the selection is adopted,
    and is where a selection that cannot publish the representation refuses: a
    whole-result read asks it before converting the query, a page after, and a
    stream at entry.
    """

    def convert_query(self, query: Q, /) -> ReadQuery: ...

    def publication_for(self, selected: SelectedReadModel, /) -> P: ...


def interpreted(selected: SelectedReadModel, query: ReadQuery) -> QueryInput:
    """``query`` as the read gate consumes it under ``selected``: canonical input
    as itself, and an authored query beside the Typed adapters that resolve its
    predicate and Include paths against the selection's model and borrowed class
    index."""
    if isinstance(query, ObjectQueryNode):
        return query
    return typed_query_interpretation(query, selected.model.meta, selected.classes)


@dataclass(frozen=True, slots=True)
class ReadInputs:
    """What the executor triad takes that varies by lane, as one value.

    A standalone read carries the connection its own operation acquired, no
    Concurrency Preference, and no evidence context; a read-only transaction's
    read carries its attempt's connection and neither of the other two; a
    writable one carries the attempt's connection, the unit of work's
    preference, and its source registry as the evidence context retained
    evidence indexes into. Only that last read collects Read Evidence. Either way the
    connection is the one the operation currently holds rather than anything a
    scope retains, which is what makes an operation's statements provably run
    on the connection that operation acquired.
    """

    connection: DatabaseConnection
    preference: ConcurrencyPreference | None
    evidence_context: ReadEvidenceContext | None


class ReadExecution(StreamRead[SelectedReadModel], Protocol):
    """The setting an operation's reads run in: the selection they are served
    under, and the bracket each one runs inside.

    Each capability that executes is handed one operation's body and runs it
    inside its own bracket, which is where the force-flush, the activity
    opening, the activity's parentage, and — for a standalone read — the
    edition note an escaping failure takes live. Nothing that calls it needs
    to know which lane it is, and nothing here decides anything about the
    query. Every call of one read execution runs under the one selection it
    began with, by construction rather than by threading a parameter.
    """

    def run_read[T](
        self,
        target: ActivityTarget,
        purpose: ResultRepresentation,
        body: Callable[[ReadActivity, ReadInputs], T],
        /,
    ) -> T:
        """Run one Read activity's ``body`` inside this lane's bracket."""
        ...

    def run_stream_batch[T](
        self, batch: StreamBatchActivity, body: Callable[[DatabaseCallScope, ReadInputs], T], /
    ) -> T:
        """Run one stream page's ``body`` inside this lane's bracket and inside
        ``batch``, which this opens rather than the loop above."""
        ...


def read_whole_result[Eager](
    read: ReadExecution,
    query: ReadQuery,
    publication: Publication[ReadEvidence, Eager, Any],
    planner: ReadPlanner,
) -> Eager:
    """The whole-result tail every representation and both lanes run.

    The gate precedes the bracket, and therefore a participating read's
    force-flush. A milestone-set read retains no evidence at all, so its roots
    stand at coordinates no keyed write may address.
    """
    checked = resolved(read, query)
    return _read_one_page(read, query, checked, None, publication, publication.from_find, planner)


def read_offset_page[Paged](
    read: ReadExecution,
    query: ReadQuery,
    size: int,
    offset: int,
    publication: Publication[ReadEvidence, Any, Paged],
    planner: ReadPlanner,
) -> Paged:
    """One page of ``query``'s Continuation Order, ``offset`` roots in, read in
    the whole-result read's own bracket.

    The gate precedes the bracket exactly as it does for a whole result. A page
    starting at or past the query's limit asks for no root, so it issues no
    statement — but it is read inside the bracket all the same, which still
    leases, flushes, and completes its Read.
    """
    checked = resolved(read, query)
    request = PageRequest.for_page(size, checked.limit, offset)
    page = continuation.plan(checked, read.meta).offset_page(offset, limit=request.size)
    return _read_one_page(read, query, page, request, publication, publication.from_page, planner)


def _read_one_page[T](
    read: ReadExecution,
    query: ReadQuery,
    planned: ResolvedObjectQuery,
    request: PageRequest | None,
    publication: Publication[ReadEvidence, Any, Any],
    publish: Callable[[PageResult[ReadEvidence], TemporalShape | None], T],
    planner: ReadPlanner,
) -> T:
    """Read ``planned`` as one Page inside one Read activity and hand it to
    ``publish``; the Page's origin collector is selected inside the bracket."""
    selected = read.selected

    def published(activity: ReadActivity, inputs: ReadInputs) -> T:
        plan = planner.plan(
            edition=selected.edition,
            model=selected.model,
            dialect=inputs.connection.dialect,
            query=planned,
            preference=inputs.preference,
        )
        context = PageReadContext(
            inputs.connection,
            activity,
            _page_origin_collector(plan, inputs.evidence_context),
        )
        return publish(read_page(plan, context, request), plan.milestones)

    return read.run_read(query.target, publication.representation, published)


def resolved(read: ReadExecution, query: ReadQuery, /) -> ResolvedObjectQuery:
    """``query`` through the shared read gate, under the selection ``read`` adopted."""
    return resolve_read_query(interpreted(read.selected, query), model=read.meta)


def read_stream_page(
    read: ReadExecution,
    stream_plan: StreamPlan,
    position: StreamPosition,
    batch: StreamBatchActivity,
    planner: ReadPlanner,
    /,
) -> PageResult[ReadEvidence]:
    """One page of a delivery, derived at ``position`` and read inside the
    delivery's own read bracket.

    Each page is an ordinary read of a bounded root query, so it is planned on
    the ordinary cached path and threads the same connection, Concurrency
    Preference, and evidence context a whole-result read does — and takes its
    model from the read the delivery was begun as, which holds the one
    selection it was opened under. A standalone page leases its own connection;
    a participating page uses the attempt's. The page's origin collector is
    selected inside that bracket, after any read gate.
    """
    selected = read.selected

    def body(calls: DatabaseCallScope, inputs: ReadInputs) -> PageResult[ReadEvidence]:
        request = stream_plan.request_for(position.delivered)
        query = stream_plan.pages.stream_page(after=position.coordinate, limit=request.size)
        plan = planner.plan(
            edition=selected.edition,
            model=selected.model,
            dialect=inputs.connection.dialect,
            query=query,
            preference=inputs.preference,
        )
        return read_page(
            plan,
            PageReadContext(
                inputs.connection,
                calls,
                _page_origin_collector(plan, inputs.evidence_context),
            ),
            request,
        )

    return read.run_stream_batch(batch, body)


def _page_origin_collector(
    plan: ReadPlan, evidence_context: ReadEvidenceContext | None
) -> PageOriginCollector[ReadEvidence]:
    """The origin collector one whole-result, offset, or stream Page reads through.

    A read with no evidence context collects no Read Evidence, and neither does
    a read scanning an As-Of Axis, whose roots stand at no single observed
    state: both record nothing and build nothing. A writable attempt's other
    reads take a fresh collector filing into that attempt's source registry.
    """
    if evidence_context is None or not plan.collects_evidence:
        return EMPTY_PAGE_ORIGIN_COLLECTOR
    return ReadEvidenceCollector(plan.model.meta, evidence_context=evidence_context)


class StandaloneRead:
    """One standalone operation's read: its own Root Execution, its own
    connection, no flush, and the edition it adopted named on whatever ordinary
    failure escapes it.

    Non-transactional in the three ways that reach the executor: no read lock,
    no Concurrency Preference, and no evidence context — which is what leaves a
    standalone read collecting no Read Evidence at all. Built per
    operation by its Execution Scope, over the selection that operation
    adopted, so everything done through it runs under that one selection
    however long a delivery through it takes.

    It is also where a standalone operation's connection policy lives. A
    whole-result read or a page brackets one around its whole execution; each
    stream page brackets a lease inside its own Stream Batch. Every lease asks ``routing``, which a
    stream holds across all of its pages.
    """

    __slots__ = ("adopted", "lifecycle", "routing", "selected")

    def __init__(
        self,
        lifecycle: InstalledLifecycle | None,
        adopted: AdoptedExecution,
        selected: SelectedReadModel,
        routing: OperationRouting,
    ) -> None:
        self.lifecycle = lifecycle
        self.adopted = adopted
        self.selected = selected
        self.routing = routing

    def run_read[T](
        self,
        target: ActivityTarget,
        purpose: ResultRepresentation,
        body: Callable[[ReadActivity, ReadInputs], T],
        /,
    ) -> T:
        # The Root Execution opens AFTER the gate and spans through publication:
        # the gate is deterministic and reaches no connection, so a refused read
        # creates no root and calls no Provider, while acquisition, planning,
        # lowering, every Database Call, conversion, and materialization are all
        # inside it. It is opened OUTSIDE the failure bracket and entered inside
        # it: a Provider that fails to open carries no edition note, and the
        # root's own Finished event sees the failure before it is noted with
        # this read's edition.
        root = open_read_root(
            self.lifecycle, target=target, purpose=purpose, edition=self.selected.edition
        )

        def inside() -> T:
            with root as read:
                # One connection for the whole read: every root and relationship
                # statement, the conversion, and the publication it is
                # materialized into. Held until the result exists, because a
                # graph half-built from rows is not a result anything may return.
                resource = self.routing.new_context()
                connection, held_since_ns = enter_connection(resource, read, self.routing)
                try:
                    published = body(read, ReadInputs(connection, None, None))
                except BaseException as failure:
                    exit_connection(resource, read, held_since_ns, failure)
                    raise
                exit_connection(resource, read, held_since_ns, None)
                return published

        return self.adopted.noting_edition("read", inside)

    @property
    def meta(self) -> Metamodel:
        return self.selected.model.meta

    @property
    def edition(self) -> str:
        return self.selected.edition

    def open_stream(
        self, target: ActivityTarget, purpose: ResultRepresentation, batch_size: int, /
    ) -> StreamActivity:
        return open_stream_root(
            self.lifecycle,
            target=target,
            purpose=purpose,
            batch_size=batch_size,
            edition=self.selected.edition,
        )

    def release(self, failure: BaseException | None, /) -> None:
        del failure

    def run_stream_batch[T](
        self, batch: StreamBatchActivity, body: Callable[[DatabaseCallScope, ReadInputs], T], /
    ) -> T:
        with batch as calls:
            resource = self.routing.new_context()
            connection, held_since_ns = enter_connection(resource, batch, self.routing)
            try:
                result = body(calls, ReadInputs(connection, None, None))
            except BaseException as failure:
                exit_connection(resource, batch, held_since_ns, failure)
                raise
            exit_connection(resource, batch, held_since_ns, None)
            return result

    def advance[T](self, body: Callable[[], T], /) -> T:
        return self.adopted.noting_edition("stream", body)
