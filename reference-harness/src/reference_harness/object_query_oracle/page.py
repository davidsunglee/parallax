"""Delivering one paged read, and proving it is the slice its window names.

Placement-neutral, as :mod:`.stream` is: a paged read case and a Unit Work
Scenario's paged read step reach :func:`deliver_page` with the read they belong to
and the name of the list the page's statements were authored in.

A page is one ordinary read of a bounded root query positioned by a count
(`m-read-delivery` *Paged delivery*). What it asks for, what it keeps, and whether
a root follows it are derived here from the window, the declared ``limit``, and the
rows the golden statement returned — never read off the ``then.page`` they grade.
"""

from __future__ import annotations

import re
from collections.abc import Mapping, Sequence
from typing import Any

import sqlglot
from sqlglot import exp
from sqlglot.errors import SqlglotError

from .._sql_placeholders import parse_indexed_statement, placeholder_index
from ..case import Case, Entity, PageWindow, object_query_limit
from ..case_assertions import CaseFailure
from ..inheritance import STRATEGY_TPCS, query_position
from ..sql_canonical import NonCanonicalError, page_order, sqlglot_dialect
from ..sql_join_back import join_back_candidate
from ..sql_wrapped_union import WrapOrderKey, assert_page_order
from . import execute, graph, includes, materialize, row, seek
from .executor import ReadExecutor
from .stream import DeliveredRoots

_CAPTURE_ALIAS = re.compile(rf"{seek.CAPTURE_ALIAS}\d+")


def requested_rows(window: PageWindow, limit: int | None) -> int:
    """The root rows a page below its *limit* asks for.

    The page's ``size`` plus the one lookahead root that decides whether another root
    follows — or, where the declared limit leaves no more than a page after the
    offset, exactly that remainder, reading nothing the limit excludes.
    """
    lookahead = window.size + 1
    return lookahead if limit is None else min(lookahead, limit - window.offset)


def deliver_page(
    case: Case, reader: ReadExecutor, source: str, *, reference_sql: str | None
) -> DeliveredRoots:
    """Execute a paged read's statements and publish the roots its window keeps.

    ``case`` is the READ the page belongs to — in its second placement a scenario
    step presented as one — and ``source`` names the list its statements were
    authored in, so one oracle grades both placements.

    A page starting at or past its declared ``limit`` authors no statement and
    delivers nothing. Any other page's root statement binds the requested root count
    and then the offset, in the one window its form allows: the outermost select of an
    unlocked read, and the candidate relation a locking read joins back from. The
    statement may return no more rows than it asked for; the page keeps the first
    ``size`` of them and a root follows it exactly where more came back. The
    lookahead root is dropped before any child level gathers keys from the kept roots,
    so a level fetching its children fails the authored binds, and every child level
    the case lists must run. A page captures no coordinate.

    An independent reference proves the window is uniquely determined and grades
    its slice and lookahead whenever a page executes a root statement. A read that
    authors ``then.page`` also states the derived ``hasNext`` fact.
    """
    window = _window(case)
    dialect = reader.dialect
    query = case.object_query
    limit = object_query_limit(query)
    entries = [
        (sql, case.statement_binds(index, dialect))
        for index, sql in enumerate(case.golden_statements(dialect))
    ]
    if window.spends(limit):
        if entries:
            raise CaseFailure(
                f"{case.path.name}: {source} ({dialect}) lists {len(entries)} statement(s), "
                f"but a page at offset {window.offset} starts at or past its declared limit "
                f"{limit} and so issues no statement."
            )
        _assert_has_next(case, f"{source}, issuing no statement,", has_next=False)
        return DeliveredRoots(root_rows=[], nodes=[], issues=[])
    if not entries:
        raise CaseFailure(
            f"{case.path.name}: {source} ({dialect}) lists no statement, but a page below "
            f"its limit issues its root statement even when no stored row matches."
        )

    requested = requested_rows(window, limit)
    (root_sql, root_binds), levels = entries[0], entries[1:]
    root_entity = case.model.entity(query["target"])
    _assert_window(case, source, dialect, root_sql, root_binds, requested, window.offset)
    if reference_sql is None:
        raise CaseFailure(
            f"{case.path.name}: {source} requires referenceSql to prove the page window "
            f"is uniquely determined."
        )

    returned = materialize.materialize_read(
        case, execute.query_rows(case, reader, root_sql, root_binds)
    )
    if len(returned) > requested:
        raise CaseFailure(
            f"{case.path.name}: {source} ({dialect}) root statement returned "
            f"{len(returned)} root(s) for a requested {requested}. A page's own `limit` "
            f"bounds what its statement may answer."
        )
    kept = returned[: window.size]
    _assert_has_next(case, f"{source}'s root statement", has_next=len(returned) > window.size)
    _assert_reference_window(case, reader, reference_sql, returned, root_entity, source)
    if includes.query_has_includes(query):
        steps = includes.fetch_steps(case.model, query)
        executed = includes.execute_fetch_levels(case, reader, source, query, steps, kept, levels)
        includes.refuse_unused_levels(case, source, dialect, executed, len(levels))
        classified = graph.assemble_classified_graph(
            case, query, steps, kept, executed.children_by_hop
        )
        nodes: list[dict[str, Any] | None] = list(classified.graph.get(root_entity.name, []))
        issues = classified.issues
    else:
        if levels:
            raise CaseFailure(
                f"{case.path.name}: {source} ({dialect}) lists {len(levels)} statement(s) "
                f"after the page's root statement, but its objectQuery declares no "
                f"`includes`, so no child level runs."
            )
        nodes = [graph.graph_node(case, root_entity, published) for published in kept]
        issues = graph.root_issues(kept)
    return DeliveredRoots(root_rows=kept, nodes=nodes, issues=issues)


def _assert_reference_window(
    case: Case,
    reader: ReadExecutor,
    reference_sql: str,
    returned: list[materialize.PublishedRow],
    root_entity: Entity,
    source: str,
) -> None:
    """Grade every root the page read against the ordered whole it is a slice of.

    Bounded by any declared ``limit``, the whole's rows from the offset that the
    page requested must equal what the root statement returned POSITION BY
    POSITION, so the kept slice, the lookahead's presence, and the lookahead itself
    are one comparison.
    """
    window = _window(case)
    dialect = reader.dialect
    where = f"{case.path.name}: {source} ({dialect}) paged referenceSql"
    _refuse_an_unordered_reference(where, dialect, reference_sql)
    whole = materialize.materialize_read(case, execute.reference_rows(reader, reference_sql))
    limit = object_query_limit(case.object_query)
    stop = window.offset + requested_rows(window, limit)
    _refuse_tied_neighbors(case, where, root_entity, whole, max(window.offset - 1, 0), stop + 1)
    bounded = whole if limit is None else whole[:limit]
    expected = bounded[window.offset : stop]
    if not row.rows_equal(
        expected,
        execute.project_like(returned, whole),
        case.model,
        root_entity,
        case.tolerance,
        ordered=True,
    ):
        raise CaseFailure(
            f"{case.path.name}: {source} ({dialect}) root statement's roots != referenceSql "
            f"rows [{window.offset}:{stop}], the page and its lookahead, compared in order.\n"
            f"  reference rows: {expected!r}\n"
            f"  returned:       {returned!r}"
        )


def _refuse_tied_neighbors(
    case: Case,
    where: str,
    root_entity: Entity,
    whole: Sequence[materialize.PublishedRow],
    first: int,
    stop: int,
) -> None:
    """Refuse two adjacent roots of ``whole[first:stop]`` sharing an identity.

    The Continuation Order ends in the identity, plus the milestone edge for a
    milestone-set read, so only roots sharing it can tie.
    """
    edge = seek.milestone_edge_columns(case.object_query, root_entity)
    identities = []
    for published in whole[first:stop]:
        entity = materialize.variant_entity(case.model, root_entity, published)
        columns = (entity.identity_column, *edge)
        missing = [column for column in columns if column not in published]
        if missing:
            raise CaseFailure(f"{where} must project each root's identity; it omits {missing}.")
        identities.append(tuple(published[column] for column in columns))
    for index, (before, after) in enumerate(zip(identities, identities[1:], strict=False), first):
        if before == after:
            raise CaseFailure(
                f"{where} places roots sharing the identity {before!r} at adjacent offsets "
                f"{index} and {index + 1}; a portable page's neighbouring roots must differ "
                "in identity, or in milestone edge for a milestone-set read."
            )


def _window(case: Case) -> PageWindow:
    window = case.page
    if window is None:  # pragma: no cover - callers dispatch on the page member
        raise AssertionError(f"{case.path.name}: a paged read carries no page window")
    return window


def _assert_has_next(case: Case, evidence: str, *, has_next: bool) -> None:
    authored = case.then.get("page")
    if not isinstance(authored, Mapping) or authored.get("hasNext") is has_next:
        return
    raise CaseFailure(
        f"{case.path.name}: then.page.hasNext is {authored.get('hasNext')!r}, but "
        f"{evidence} derives {has_next}. A root follows a page exactly where more than "
        f"`size` roots remain after its offset within the declared limit, so a page the "
        f"limit capped, or one issuing no statement, has none after it."
    )


def _assert_window(
    case: Case,
    source: str,
    dialect: str,
    sql: str,
    binds: Sequence[Any],
    requested: int,
    offset: int,
) -> None:
    where = f"{case.path.name}: {source} ({dialect}) root statement"
    tree = parse_indexed_statement(sql, dialect)
    if not isinstance(tree, exp.Select):
        raise CaseFailure(f"{where} is no select; a page reads in its Continuation Order.")
    positions = _bind_positions(tree, dialect)
    _refuse_capture_cells(case, tree, where)
    locked = bool(tree.args.get("locks"))
    try:
        window_select = join_back_candidate(tree, dialect, case) if locked else tree
        if window_select is not None:
            _assert_continuation_order(case, dialect, tree, window_select, positions, binds)
    except NonCanonicalError as error:
        raise CaseFailure(f"{where}: {error}") from error
    cap, skip = _bound_window(window_select)
    if window_select is None or cap is None or skip is None:
        placement = (
            "inside the unlocked candidate relation it joins back from"
            if locked
            else "on its outermost select"
        )
        raise CaseFailure(f"{where} must carry `limit ? offset ?` {placement} (m-sql).")
    if any(
        other.expression is not skip and isinstance(other.expression, exp.Placeholder)
        for other in tree.find_all(exp.Offset)
    ):
        raise CaseFailure(f"{where} must carry exactly one `limit ? offset ?` window (m-sql).")
    found = _indexed_binds(binds, positions, (cap, skip))
    if found != (requested, offset):
        raise CaseFailure(
            f"{where} binds its window as {found!r}, not [{requested}, {offset}] — the "
            f"page's size plus its lookahead root, or the declared limit's remainder after "
            f"the offset, then the offset itself."
        )


def _assert_continuation_order(
    case: Case,
    dialect: str,
    outer: exp.Select,
    window: exp.Select,
    positions: Mapping[int, int],
    binds: Sequence[Any],
) -> None:
    order = page_order(window)
    query = case.object_query
    position = query_position(query, case.model.entity_defs)
    if position is not None and position.strategy == STRATEGY_TPCS:
        # The TPCS oracle owns the alignment between physical columns and union result aliases.
        return
    terms = seek.continuation_order(case, query, case.model.entity(query["target"]), dialect)
    keys = []
    for term in terms:
        column, path = term.document_source or (term.column, ())
        keys.append(
            WrapOrderKey(
                alias=column,
                descending=term.direction == "desc",
                nulls_first=term.nulls == "first",
                nullable=term.nullable,
                document_path=path,
                neutral_type=term.neutral_type,
            )
        )
    source = window.args.get("from_")
    qualifier = source.this.alias_or_name if isinstance(source, exp.From) else "t0"
    expected = assert_page_order(order, tuple(keys), dialect, qualifier)
    _assert_order_binds(order, positions, binds, expected)
    if outer is not window:
        _assert_order_binds(page_order(outer), positions, binds, expected)


def _assert_order_binds(
    order: exp.Order,
    positions: Mapping[int, int],
    binds: Sequence[Any],
    expected: tuple[str, ...],
) -> None:
    holes = sorted(order.find_all(exp.Placeholder), key=lambda node: positions.get(id(node), -1))
    found = _indexed_binds(binds, positions, holes)
    if found != expected:
        raise NonCanonicalError(
            f"the page's Continuation Order must bind the declared paths {expected!r}, "
            f"got {found!r} (m-sql)"
        )


def _indexed_binds(
    binds: Sequence[Any], positions: Mapping[int, int], holes: Sequence[exp.Placeholder]
) -> tuple[Any, ...]:
    return tuple(
        binds[index]
        for node in holes
        if (index := positions.get(id(node), -1)) in range(len(binds))
    )


def _bind_positions(tree: exp.Select, dialect: str) -> dict[int, int]:
    positions = {}
    for node in tree.find_all(exp.Placeholder):
        index = placeholder_index(node)
        if index is not None:
            positions[id(node)] = index
            node.set("this", None)
            node.set("jdbc", True if dialect == "postgres" else None)
    return positions


def _bound_window(
    select: exp.Select | None,
) -> tuple[exp.Placeholder | None, exp.Placeholder | None]:
    if select is None:
        return None, None
    limit = select.args.get("limit")
    offset = select.args.get("offset")
    cap = limit.expression if isinstance(limit, exp.Limit) else None
    skip = offset.expression if isinstance(offset, exp.Offset) else None
    return (
        cap if isinstance(cap, exp.Placeholder) else None,
        skip if isinstance(skip, exp.Placeholder) else None,
    )


def _refuse_capture_cells(case: Case, tree: exp.Select, where: str) -> None:
    reserved = seek.authored_result_names(case)
    captured = [
        cell.alias
        for select in tree.find_all(exp.Select)
        for cell in select.expressions
        if isinstance(cell, exp.Alias)
        and _CAPTURE_ALIAS.fullmatch(cell.alias)
        and cell.alias not in reserved
    ]
    if captured:
        raise CaseFailure(
            f"{where} projects capture cell(s) {captured}; a page captures no coordinate "
            f"(m-object-query *Paging*)."
        )


def _refuse_an_unordered_reference(where: str, dialect: str, sql: str) -> None:
    """A page's reference orders its whole result itself, and bounds none of it."""
    try:
        tree = sqlglot.parse_one(sql, read=sqlglot_dialect(dialect))
    except SqlglotError as error:
        raise CaseFailure(f"{where} does not parse: {error}") from error
    if (
        not isinstance(tree, exp.Query)
        or not isinstance(tree.args.get("order"), exp.Order)
        or tree.find(exp.Limit, exp.Offset, exp.Fetch) is not None
    ):
        raise CaseFailure(
            f"{where} must state the whole result in its own `order by` over the "
            f"Continuation Order, with no `limit`, `offset`, or `fetch`, so the page can be "
            f"graded as its slice."
        )
