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

from ..case import Case, Entity, PageWindow
from ..case_assertions import CaseFailure
from ..sql_canonical import NonCanonicalError, sqlglot_dialect
from ..sql_join_back import join_back_candidate
from . import execute, graph, includes, materialize, row
from .executor import ReadExecutor
from .stream import DeliveredRoots

# The one window clause a page statement carries: the requested root count, then
# the roots it skips, both as binds (`m-sql` *Offset pages*).
_WINDOW = " limit ? offset ?"
_CAPTURE_ALIAS = re.compile(r"parallax_seek_\d+")


def requested_rows(window: PageWindow, limit: int | None) -> int:
    """The root rows a page below its *limit* asks for.

    The page's ``size`` plus the one lookahead root that decides whether another root
    follows — or, where the declared limit leaves no more than a page after the
    offset, exactly that remainder, reading nothing the limit excludes.
    """
    lookahead = window.size + 1
    return lookahead if limit is None else min(lookahead, limit - window.offset)


def deliver_page(case: Case, reader: ReadExecutor, source: str) -> DeliveredRoots:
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

    Where the read authors ``then.page``, its ``hasNext`` is graded against the fact
    derived here. A scenario step states none; its ordered rows grade it instead.
    """
    window = _window(case)
    dialect = reader.dialect
    query = case.object_query
    limit = query.get("limit")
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
    _assert_window(case, source, dialect, root_sql, root_binds, requested, window.offset)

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
    root_entity = case.model.entity(query["target"])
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
    _assert_has_next(case, f"{source}'s root statement", has_next=len(returned) > window.size)
    return DeliveredRoots(root_rows=kept, nodes=nodes, issues=issues)


def assert_reference_slice(
    case: Case,
    reader: ReadExecutor,
    reference_sql: str,
    delivered: DeliveredRoots,
    root_entity: Entity,
    source: str,
) -> None:
    """Grade the page against the independently ordered whole it is a slice of.

    The naive reference states the whole result in its own ``order by`` over the
    Continuation Order, with no ``limit`` or ``offset``, so the database orders it and
    no decoded value is re-sorted here. Bounded by any declared ``limit``, its
    ``[offset, offset + size)`` slice must equal the delivered roots POSITION BY
    POSITION — a page's claim is which ordered slice arrived — and where the read
    authors ``then.page`` a root follows the page exactly where the bounded whole holds
    more than ``offset + size`` roots, a second derivation of ``hasNext``.
    """
    window = _window(case)
    dialect = reader.dialect
    _refuse_an_unordered_reference(case, source, dialect, reference_sql)
    whole = materialize.materialize_read(case, execute.reference_rows(reader, reference_sql))
    limit = case.object_query.get("limit")
    bounded = whole if limit is None else whole[:limit]
    expected = bounded[window.offset : window.offset + window.size]
    projected = [execute.project_like(published, whole) for published in delivered.root_rows]
    if not row.rows_equal(
        expected, projected, case.model, root_entity, case.tolerance, ordered=True
    ):
        raise CaseFailure(
            f"{case.path.name}: {source} ({dialect}) delivered roots != referenceSql "
            f"slice [{window.offset}:{window.offset + window.size}], compared in order.\n"
            f"  reference slice: {expected!r}\n"
            f"  delivered:       {delivered.root_rows!r}"
        )
    _assert_has_next(
        case, f"{source}'s referenceSql", has_next=len(bounded) > window.offset + window.size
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
    """The root statement's one window binds the requested count, then the offset.

    An unlocked page carries ``limit ? offset ?`` as its outermost tail. A locking
    page carries it inside the unlocked candidate relation it joins back from, and
    no cap or offset on the locking select, which would lock the skipped rows. The
    window's binds sit where its holes do in the text. A page captures no
    coordinate: no projected cell is a ``parallax_seek_N`` capture.
    """
    where = f"{case.path.name}: {source} ({dialect}) root statement"
    if sql.count(_WINDOW) != 1:
        raise CaseFailure(
            f"{where} must carry exactly one `limit ? offset ?` window — the requested root "
            f"count and the roots it skips, both bound (m-sql)."
        )
    try:
        tree = sqlglot.parse_one(sql, read=sqlglot_dialect(dialect))
    except SqlglotError as error:
        raise CaseFailure(f"{where} does not parse: {error}") from error
    if not isinstance(tree, exp.Select):
        raise CaseFailure(f"{where} is no select; a page reads in its Continuation Order.")
    locked = bool(tree.args.get("locks"))
    try:
        window_select = join_back_candidate(tree) if locked else tree
    except NonCanonicalError as error:
        raise CaseFailure(f"{where} is a malformed join-back page: {error}") from error
    if window_select is None or not (
        window_select.args.get("limit") and window_select.args.get("offset")
    ):
        placement = (
            "locks, so its window belongs inside the unlocked candidate relation it joins back from"
            if locked
            else "does not lock, so its window belongs on its outermost select"
        )
        raise CaseFailure(f"{where} {placement} (m-sql).")
    captured = [
        cell.alias
        for cell in tree.expressions
        if isinstance(cell, exp.Alias) and _CAPTURE_ALIAS.fullmatch(cell.alias)
    ]
    if captured:
        raise CaseFailure(
            f"{where} projects capture cell(s) {captured}; a page is no page of a streamed "
            f"delivery and captures no coordinate (m-object-query *Paging*)."
        )
    at = sql[: sql.index(_WINDOW)].count("?")
    found = list(binds[at : at + 2])
    if found != [requested, offset]:
        raise CaseFailure(
            f"{where} binds its window as {found!r}, not [{requested}, {offset}] — the "
            f"page's size plus its lookahead root, or the declared limit's remainder after "
            f"the offset, then the offset itself."
        )


def _refuse_an_unordered_reference(case: Case, source: str, dialect: str, sql: str) -> None:
    """A page's reference orders its whole result itself, and bounds none of it."""
    try:
        tree = sqlglot.parse_one(sql, read=sqlglot_dialect(dialect))
    except SqlglotError as error:
        raise CaseFailure(f"{case.path.name}: referenceSql does not parse: {error}") from error
    bounded = [clause for clause in ("limit", "offset") if tree.args.get(clause)]
    if not tree.args.get("order") or bounded:
        raise CaseFailure(
            f"{case.path.name}: {source} ({dialect}) paged referenceSql must state the whole "
            f"result in its own `order by` over the Continuation Order, with no `limit` or "
            f"`offset`, so the page can be graded as its slice"
            f"{'' if not bounded else f' — it carries {bounded}'}."
        )
