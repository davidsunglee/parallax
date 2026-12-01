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
from collections.abc import Iterator, Mapping, Sequence
from itertools import takewhile
from typing import Any

import sqlglot
from sqlglot import exp
from sqlglot.errors import SqlglotError
from sqlglot.expressions.core import Expr
from sqlglot.optimizer.normalize_identifiers import normalize_identifiers
from sqlglot.optimizer.scope import Scope, build_scope

from .._sql_placeholders import parse_indexed_statement, placeholder_index
from ..case import Case, Entity, PageWindow, object_query_limit
from ..case_assertions import CaseFailure
from ..inheritance import STRATEGY_TPCS, query_position
from ..sql_canonical import NonCanonicalError, page_order, sqlglot_dialect
from ..sql_join_back import join_back_candidate
from ..sql_wrapped_union import WrapOrderKey, assert_page_order, reference_order_values
from . import execute, graph, includes, materialize, row, seek
from .executor import ReadExecutor
from .stream import DeliveredRoots

_CAPTURE_ALIAS = re.compile(rf"{seek.CAPTURE_ALIAS}\d+")
_PAGE_RANK = "parallax_page_rank"
_PAGE_ORDER_PREFIX = "parallax_page_order_"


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
    position = query_position(query, case.model.entity_defs)
    over_union = position is not None and position.strategy == STRATEGY_TPCS
    order_keys = _continuation_keys(case, query, root_entity, dialect, over_union=over_union)
    _assert_window(
        case,
        source,
        dialect,
        root_sql,
        root_binds,
        requested,
        window.offset,
        order_keys,
        over_union=over_union,
    )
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
    has_next = len(returned) > window.size
    _assert_has_next(case, f"{source}'s root statement", has_next=has_next)
    _assert_reference_window(case, reader, reference_sql, returned, root_entity, source, order_keys)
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
    order_keys: tuple[WrapOrderKey, ...],
) -> None:
    window = _window(case)
    dialect = reader.dialect
    where = f"{case.path.name}: {source} ({dialect}) paged referenceSql"
    ranked = reader.query(_ranked_reference_sql(where, dialect, reference_sql, order_keys))
    limit = object_query_limit(case.object_query)
    stop = window.offset + window.size
    bounded_count = len(ranked) if limit is None else min(limit, len(ranked))
    end = min(stop, bounded_count)
    if window.offset < end:
        # Either neighbor can swap with a kept root, even across the declared limit.
        for index in range(max(1, window.offset), min(len(ranked), end + 1)):
            if ranked[index - 1][_PAGE_RANK] == ranked[index][_PAGE_RANK]:
                raise CaseFailure(
                    f"{where} has an indeterminate page window [{window.offset}:{end}]: "
                    f"adjacent roots at offsets {index - 1} and {index} share a "
                    f"Continuation Order coordinate. Author a uniquely determined page window."
                )
    whole = materialize.materialize_read(
        case,
        [
            {key: value for key, value in record.items() if not _is_page_order_cell(key)}
            for record in ranked
        ],
    )
    expected = whole[window.offset : end]
    projected = execute.project_like(returned, whole)
    if not row.rows_equal(
        expected, projected[: window.size], case.model, root_entity, case.tolerance, ordered=True
    ):
        raise CaseFailure(
            f"{case.path.name}: {source} ({dialect}) delivered roots != referenceSql "
            f"slice [{window.offset}:{window.offset + window.size}], compared in order.\n"
            f"  reference slice: {expected!r}\n"
            f"  delivered:       {returned[: window.size]!r}"
        )
    has_next = len(projected) > window.size
    reference_has_next = bounded_count > stop
    if reference_has_next != has_next:
        raise CaseFailure(
            f"{case.path.name}: {source} ({dialect}) root statement derives hasNext "
            f"{has_next}, but referenceSql derives {reference_has_next} from the bounded result."
        )
    if has_next:
        rank = ranked[stop][_PAGE_RANK]
        # Peers wholly beyond the delivered window can trade places as its lookahead.
        peers = takewhile(lambda index: ranked[index][_PAGE_RANK] == rank, range(stop, len(ranked)))
        lookahead = projected[window.size :]
        if not any(
            row.rows_equal([whole[index]], lookahead, case.model, root_entity, case.tolerance)
            for index in peers
        ):
            raise CaseFailure(
                f"{where} disagrees with the root statement's lookahead at offset {stop}.\n"
                f"  first reference lookahead: {whole[stop]!r}\n"
                f"  selected lookahead:        {returned[window.size]!r}"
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
    order_keys: tuple[WrapOrderKey, ...],
    *,
    over_union: bool,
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
            _assert_continuation_order(
                dialect, tree, window_select, positions, binds, order_keys, over_union=over_union
            )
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
    dialect: str,
    outer: exp.Select,
    window: exp.Select,
    positions: Mapping[int, int],
    binds: Sequence[Any],
    order_keys: tuple[WrapOrderKey, ...],
    *,
    over_union: bool,
) -> None:
    order = page_order(window)
    if over_union:
        # The TPCS oracle grades the order over allocated union result aliases.
        return
    source = window.args.get("from_")
    qualifier = source.this.alias_or_name if isinstance(source, exp.From) else "t0"
    expected = assert_page_order(order, order_keys, dialect, qualifier)
    _assert_order_binds(order, positions, binds, expected)
    if outer is not window:
        _assert_order_binds(page_order(outer), positions, binds, expected)


def _continuation_keys(
    case: Case, query: dict[str, Any], root: Entity, dialect: str, *, over_union: bool
) -> tuple[WrapOrderKey, ...]:
    terms = seek.continuation_order(case, query, root, dialect, over_union=over_union)
    keys: list[WrapOrderKey] = []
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
    return tuple(keys)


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


def _ranked_reference_sql(
    where: str, dialect: str, sql: str, order_keys: tuple[WrapOrderKey, ...]
) -> str:
    engine = sqlglot_dialect(dialect)
    try:
        tree = sqlglot.parse_one(sql, read=engine)
        scope = build_scope(tree)
        bounded = _bounded_sources(scope) if scope is not None else set()
    except SqlglotError as error:
        raise CaseFailure(f"{where} does not parse: {error}") from error
    order = tree.args.get("order")
    if (
        not isinstance(tree, exp.Query)
        or scope is None
        or not isinstance(order, exp.Order)
        or bounded
    ):
        raise CaseFailure(
            f"{where} must state the whole "
            f"result in its own `order by` over the Continuation Order, with no `limit` or "
            f"`offset`, so the page can be graded as its slice"
            f"{'' if not bounded else f' — its row sources carry {sorted(bounded)}'}."
        )
    _assert_reference_order_columns(where, dialect, tree, order, order_keys)
    order_sql = order.sql(dialect=engine)
    tree.set("order", None)
    return (
        f"select page_reference.*, dense_rank() over ({order_sql}) as {_PAGE_RANK} "
        f"from ({tree.sql(dialect=engine)}) as page_reference {order_sql}"
    )


def _assert_reference_order_columns(
    where: str,
    dialect: str,
    tree: exp.Query,
    order: exp.Order,
    order_keys: tuple[WrapOrderKey, ...],
) -> None:
    names = tree.named_selects
    if len(names) != len(tree.selects) or "*" in names or len(set(names)) != len(names):
        raise CaseFailure(f"{where} must explicitly project uniquely named columns.")
    if any(name.lower() == _PAGE_RANK for name in names):
        raise CaseFailure(f"{where} uses the reserved output name `{_PAGE_RANK}`.")
    projections = {
        name: execute.projection_expr(projection)
        for name, projection in zip(names, tree.selects, strict=True)
    }
    terms = iter(order.expressions)
    for key in order_keys:
        term, null_rank = _reference_key_term(next(terms, None), terms, projections, dialect)
        if term is None:
            break
        value = _reference_projection(term.this, projections)
        if value is None:
            raise CaseFailure(
                f"{where} must order by unqualified output names. "
                f"Project additional order expressions as `{_PAGE_ORDER_PREFIX}<name>`."
            )
        projected = _unqualified_value(value, dialect)
        expected = [
            _unqualified_value(value, dialect) for value in reference_order_values(key, dialect)
        ]
        nulls_first = term.args.get("nulls_first") if null_rank is None else null_rank
        if (
            projected not in expected
            or bool(term.args.get("desc")) != key.descending
            or (key.nullable and nulls_first != key.nulls_first)
            or (not key.nullable and null_rank is not None)
        ):
            break
    else:
        if next(terms, None) is None:
            return
    raise CaseFailure(
        f"{where} must order by exactly the query's Continuation Order, "
        f"with no additional tiebreakers."
    )


def _reference_key_term(
    term: Expr | None,
    terms: Iterator[Expr],
    projections: Mapping[str, Expr],
    dialect: str,
) -> tuple[exp.Ordered | None, bool | None]:
    if not isinstance(term, exp.Ordered):
        return None, None
    projected = _reference_projection(term.this, projections)
    test = term.this if projected is None else projected
    negated = isinstance(test, exp.Not)
    if negated:
        test = test.this
    if dialect != "mariadb" or not isinstance(test, exp.Is):
        return term, None
    key = next(terms, None)
    if (
        not isinstance(test.expression, exp.Null)
        or term.args.get("desc")
        or not isinstance(key, exp.Ordered)
    ):
        return None, None
    if projected is None:
        return (key, negated) if key.this == test.this else (None, None)
    value = _reference_projection(key.this, projections)
    if value is None or _unqualified_value(value, dialect) != _unqualified_value(
        test.this, dialect
    ):
        return None, None
    return key, negated


def _reference_projection(value: Expr, projections: Mapping[str, Expr]) -> Expr | None:
    return (
        projections.get(value.name)
        if isinstance(value, exp.Column) and len(value.parts) == 1
        else None
    )


def _unqualified_value(value: Expr, dialect: str) -> Expr:
    normalized = normalize_identifiers(value.copy(), dialect=sqlglot_dialect(dialect))
    return normalized.transform(
        lambda node: exp.column(node.name) if isinstance(node, exp.Column) else node, copy=False
    )


def _is_page_order_cell(name: str) -> bool:
    return name == _PAGE_RANK or name.startswith(_PAGE_ORDER_PREFIX)


def _bounded_sources(root: Scope) -> set[str]:
    """Follow the row sources of the ordered result, including used CTEs and union arms."""
    pending = [root]
    seen: set[Scope] = set()
    bounded: set[str] = set()
    while pending:
        scope = pending.pop()
        if scope in seen:
            continue
        seen.add(scope)
        bounded.update(
            clause for clause in ("limit", "offset") if scope.expression.args.get(clause)
        )
        pending.extend(scope.set_operation_scopes)
        pending.extend(
            source for _, source in scope.selected_sources.values() if isinstance(source, Scope)
        )
    return bounded
