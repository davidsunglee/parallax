from __future__ import annotations

from collections.abc import Iterable, Iterator, Mapping, Sequence
from dataclasses import dataclass
from types import MappingProxyType
from typing import Any, Final, Never, Protocol, cast

from parallax.core.execution_lifecycle._activity import ActivityTarget, DatabaseCallScope
from parallax.core.internal import read_planning
from parallax.core.internal.base import InternalError
from parallax.core.internal.db_port import DatabaseConnection, PipelineStatement, Row
from parallax.core.internal.metamodel import EntityIdentity
from parallax.core.internal.object_query._resolved import (
    ContinuationCoordinate,
    ResolvedObjectQuery,
    StreamPaging,
)
from parallax.core.internal.read_delivery._fetch import (
    attach_back_reference,
    attach_children,
    attach_empty,
    correlation_member,
    execute_read,
    gather_keys,
    guarded_parents,
    parent_refs,
)
from parallax.core.internal.read_delivery._page import (
    ROOT_LEVEL,
    Page,
    PageBuilder,
    SourceLevel,
)
from parallax.core.internal.read_delivery._paging import (
    PageOutcome,
    PageRequest,
    page_outcome,
    stream_page_outcome,
)
from parallax.core.internal.read_delivery._read_plan import (
    EmptyRead,
    ReadPlan,
)
from parallax.core.internal.read_delivery._row_converter import (
    FetchedRowObserver,
    ReadRowConverter,
)
from parallax.core.internal.read_delivery._row_decoding import row_coordinates
from parallax.core.internal.sql_gen import LoweredStatement
from parallax.core.internal.sql_gen._compile import CompiledRead
from parallax.core.internal.sql_gen._context import SQL_GENERATION_FAILED

__all__ = [
    "EMPTY_PAGE_ORIGIN_COLLECTOR",
    "EmptyPageOriginCollector",
    "FetchedRowObserver",
    "PageOriginCollector",
    "PageReadContext",
    "PageResult",
    "read_page",
]


class PageOriginCollector[Origin](FetchedRowObserver, Protocol):
    """A fetched row observer that also answers the origins of a sealed Page.

    :meth:`origins_for` is asked once, after the Page it observed is sealed, and
    its mapping travels with the Page by reference, keyed by fetched row index.
    """

    def origins_for(self, page: Page, /) -> Mapping[int, Origin]: ...


class EmptyPageOriginCollector:
    """The collector of a read that retains no origin: it records nothing and
    answers every sealed Page with the same empty mapping.

    Stateless, so one shared instance serves every such Page."""

    __slots__ = ()

    def observe_fetched_row(
        self, fetched_row: int, entity: EntityIdentity, document: object | None
    ) -> None:
        del fetched_row, entity, document

    def origins_for(self, page: Page, /) -> Mapping[int, Never]:
        del page
        return _NO_ORIGINS


_NO_ORIGINS: Final[Mapping[int, Never]] = MappingProxyType({})

EMPTY_PAGE_ORIGIN_COLLECTOR: Final = EmptyPageOriginCollector()


@dataclass(frozen=True, slots=True)
class PageReadContext[Origin]:
    port: DatabaseConnection
    calls: DatabaseCallScope
    origin_collector: PageOriginCollector[Origin] = EMPTY_PAGE_ORIGIN_COLLECTOR


@dataclass(frozen=True, slots=True)
class PageResult[Origin]:
    page: Page
    includes: read_planning.IncludeTree
    origins: Mapping[int, Origin] = MappingProxyType({})
    documents: tuple[object | None, ...] | None = None
    outcome: PageOutcome | None = None


@dataclass(slots=True)
class _RootRead:
    plan: ReadPlan
    converter: ReadRowConverter
    rows: list[Row]

    def take_rows(self) -> list[Row]:
        rows = self.rows
        self.rows = []
        return rows


def _drain_rows(rows: list[Row]) -> Iterator[Row]:
    """Yield transferred driver rows while releasing each consumed tuple."""
    for index in range(len(rows)):
        row = rows[index]
        rows[index] = cast("Row", ())
        yield row


@dataclass(frozen=True, slots=True)
class _PendingFetch:
    index: int
    step: read_planning.QueryFetchStep
    parents: tuple[int, ...]
    compiled: CompiledRead
    converter: ReadRowConverter


class _PipelineInvocation:
    """The pending fetches one read pipeline presents, which observation reads
    as their Lowered Statements and the port as its own statements."""

    __slots__ = ("_pending", "_port", "_statements")

    def __init__(self, pending: Sequence[_PendingFetch], port: DatabaseConnection) -> None:
        self._pending = pending
        self._port = port
        self._statements = tuple(
            PipelineStatement(
                fetch.compiled.statement.sql,
                fetch.compiled.statement.binds,
                fetch.compiled.document_reads,
            )
            for fetch in pending
        )

    def __len__(self) -> int:
        return len(self._pending)

    def __getitem__(self, index: int, /) -> LoweredStatement:
        return self._pending[index].compiled.statement

    def target(self, index: int, /) -> ActivityTarget:
        return self._pending[index].compiled.target

    def answered(self) -> list[list[Row]]:
        return self._port.execute_pipeline(self._statements, read_only=True)


def _pipelined_rows(
    pending: Sequence[_PendingFetch], port: DatabaseConnection, calls: DatabaseCallScope
) -> list[list[Row]]:
    """Run the pending fetches as one pipeline, observed as one Database Call
    each, and answer their rows in pending order."""
    if not pending:
        return []
    invocation = _PipelineInvocation(pending, port)
    with calls.pipelined_calls(invocation) as observation:
        batches = observation.invoke(_PipelineInvocation.answered, invocation)
        if len(batches) != len(pending):
            raise ValueError(
                f"a read pipeline answered {len(batches)} row batches for {len(pending)} statements"
            )
        observation.finish_reads(batches)
    return batches


def _recorded_rows(
    builder: PageBuilder,
    source: SourceLevel,
    converter: ReadRowConverter,
    rows: Iterable[Row],
    origin_collector: PageOriginCollector[Any],
) -> tuple[int, ...]:
    """Record ``rows`` into ``builder`` at ``source`` under ``converter``, the
    read those provider rows were bound under, reporting each fetched row to
    ``origin_collector`` unless it records nothing.

    The report pairs the SAME row's raw document with the fetched row
    recording produced. Once that fetched row's Page-owned Entity State is
    judged, a consumer reads it by fetched row index; no second member row is
    decoded or reconstructed.
    """
    return converter.record_rows(
        rows,
        builder,
        source,
        None if origin_collector is EMPTY_PAGE_ORIGIN_COLLECTOR else origin_collector,
    )


def read_page[Origin](
    plan: ReadPlan,
    context: PageReadContext[Origin],
    request: PageRequest | None = None,
) -> PageResult[Origin]:
    """Execute, record, and seal one plan-driven Page.

    A ``request`` reads a page of a delivery: its outcome is decided from the
    root rows alone, and only the roots it delivers are recorded, fetched,
    converted, or observed. A request for no roots — a page starting at or past
    its limit — issues no statement, as a position with no concrete subtype
    does; either way the caller's bracket has already leased or flushed.
    """
    collector = context.origin_collector if plan.collects_evidence else EMPTY_PAGE_ORIGIN_COLLECTOR
    root = plan.root_read()
    if isinstance(root, EmptyRead) or (request is not None and request.size == 0):
        page = plan.page_builder().finish((), plan.pin)
        return PageResult(
            page,
            plan.include_tree(),
            collector.origins_for(page),
            None,
            PageOutcome(0, None, exhausted=True, tie=None) if request is not None else None,
        )
    root_read = _read_root(plan, root, context)
    outcome = None
    if request is not None:
        outcome = _page_outcome(plan, root[0], root_read.rows, request)
        root_read.rows = root_read.rows[: outcome.delivered]
    return _build_page(root_read, context, collector, outcome)


def _page_outcome(
    plan: ReadPlan, compiled: CompiledRead, rows: list[Row], request: PageRequest
) -> PageOutcome:
    """What a page's root rows decide: by count alone for an offset page, which
    captures nothing, and from the coordinates the database evaluated for a
    stream page."""
    query = plan.query
    assert isinstance(query, ResolvedObjectQuery)
    if not isinstance(query.paging, StreamPaging):
        return page_outcome(request, len(rows))
    captured = row_coordinates(compiled.result_contract, rows)
    if any(coordinate is None for coordinate in captured):
        raise InternalError(
            SQL_GENERATION_FAILED,
            "a paging read returned a root carrying no evaluated coordinate",
        )
    coordinates = cast("tuple[ContinuationCoordinate, ...]", captured)
    terms = tuple(term.member.identity for term in query.order_by)
    return stream_page_outcome(request, terms, coordinates)


def _read_root[Origin](
    plan: ReadPlan,
    root: tuple[CompiledRead, ReadRowConverter],
    context: PageReadContext[Origin],
) -> _RootRead:
    compiled, converter = root
    driver_rows = execute_read(context.port, compiled, context.calls)
    return _RootRead(plan, converter, list(driver_rows))


def _record_roots[Origin](
    root_read: _RootRead,
    builder: PageBuilder,
    rows: list[Row],
    origin_collector: PageOriginCollector[Origin],
) -> tuple[tuple[int, ...], tuple[object | None, ...] | None]:
    plan = root_read.plan
    if plan.purpose != "write_support":
        return _recorded_rows(
            builder, ROOT_LEVEL, root_read.converter, _drain_rows(rows), origin_collector
        ), None
    root = plan.root_read()
    assert not isinstance(root, EmptyRead)
    if root[0].result_contract.shared_document is None:
        return root_read.converter.record_rows(_drain_rows(rows), builder, ROOT_LEVEL, None), None
    references: list[int] = []
    documents: list[object | None] = []
    for row in _drain_rows(rows):
        reference, _, document = root_read.converter.record_row(row, builder, source=ROOT_LEVEL)
        references.append(reference)
        documents.append(document)
    return tuple(references), tuple(documents)


def _build_page[Origin](
    root_read: _RootRead,
    context: PageReadContext[Origin],
    origin_collector: PageOriginCollector[Origin],
    outcome: PageOutcome | None,
) -> PageResult[Origin]:
    plan = root_read.plan
    meta = plan.model.meta
    port, calls = context.port, context.calls
    includes = plan.include_tree()
    builder = plan.page_builder(
        keeps_undeclared=origin_collector is not EMPTY_PAGE_ORIGIN_COLLECTOR
    )
    root_rows = root_read.take_rows()
    root_refs, documents = _record_roots(root_read, builder, root_rows, origin_collector)
    del root_rows

    fetch_refs: list[tuple[int, ...]] = [()] * plan.fetch_count
    completed: set[int] = set()
    while len(completed) < plan.fetch_count:
        ready = plan.ready_fetches(completed)
        pending: list[_PendingFetch] = []
        for index in ready:
            step = plan.fetch_step(index)
            parents = guarded_parents(
                builder,
                includes,
                step,
                parent_refs(step.parent, root_refs, fetch_refs),
            )
            completed.add(index)
            if not parents:
                continue
            prepared = plan.prepared_fetch(index)
            if isinstance(prepared, EmptyRead):
                attach_empty(builder, includes, step, parents)
                continue
            if prepared is None:
                assert isinstance(step, read_planning.BackReferenceFetchStep)
                attach_back_reference(builder, meta, includes, step, parents)
                continue
            assert isinstance(step, read_planning.QueryFetchStep)
            keys = gather_keys(
                builder,
                parents,
                correlation_member(meta, step.owner.identity),
            )
            if not keys:
                attach_empty(builder, includes, step, parents)
                continue
            template, converter = prepared
            pending.append(
                _PendingFetch(
                    index,
                    step,
                    parents,
                    template.render(keys, query=plan.query),
                    converter,
                )
            )

        if len(pending) == 1:
            batches = [execute_read(port, pending[0].compiled, calls)]
        else:
            batches = _pipelined_rows(pending, port, calls)
        for fetch, rows in zip(pending, batches, strict=True):
            child_refs = _recorded_rows(
                builder, fetch.index + 1, fetch.converter, rows, origin_collector
            )
            attach_children(builder, meta, includes, fetch.step, fetch.parents, child_refs)
            fetch_refs[fetch.index] = child_refs

    page = builder.finish(root_refs, plan.pin)
    return PageResult(page, includes, origin_collector.origins_for(page), documents, outcome)
