"""The join-back form a locking offset page takes (m-sql *Offset pages*).

A database locks what its locking select scans, so a locking page selects its
window — order, requested count, and offset — in an UNLOCKED candidate relation
``p`` and joins it back to its physical base Table as ``t0``, which alone carries
the lock, the projection, and the ordering. The candidate relation is a scope of
its own, restarting its ``t0, t1, …`` sequence as a wrapped union's branches do.

:func:`join_back_candidate` recognizes the form from a statement alone and grades
every shape a statement settles; the physical identity it joins on is a model fact
the graders holding the model check.
"""

from __future__ import annotations

from sqlglot import exp
from sqlglot.expressions.core import Expr

from .sql_canonical import NonCanonicalError

_CANDIDATE_ALIAS = "p"
_OUTER_FORBIDDEN = ("where", "group", "having", "distinct", "limit", "offset")


def join_back_candidate(select: exp.Select) -> exp.Select | None:
    """The unlocked candidate relation *select* joins back to ``t0``, else ``None``.

    ``None`` means *select* is not the join-back form at all: it does not take a
    derived SELECT as its ``from`` source beside exactly one join. Anything that does
    is judged as the form and raises :class:`NonCanonicalError` unless it is the form
    in full: the candidate aliased ``p`` carries the window ``limit ? offset ?`` and no
    lock; the one unqualified inner join names the base Table as ``t0`` and equates
    candidate and base columns only; the outer select reads every cell and ordering
    term from ``t0``, carries no filter, cap, or offset of its own, and ends with the
    lock the form exists for.
    """
    source = select.args.get("from_")
    relation = source.this if isinstance(source, exp.From) else None
    joins = select.args.get("joins") or []
    if not (
        isinstance(relation, exp.Subquery)
        and isinstance(relation.this, exp.Select)
        and len(joins) == 1
    ):
        return None
    candidate = relation.this
    if relation.alias != _CANDIDATE_ALIAS:
        raise NonCanonicalError(
            f"join-back page: the candidate relation is aliased {_CANDIDATE_ALIAS!r}, got "
            f"{relation.alias or None!r} (m-sql)"
        )
    join = joins[0]
    base = join.this
    if (
        join.args.get("side") is not None
        or join.args.get("kind") is not None
        or not isinstance(base, exp.Table)
        or base.alias != "t0"
    ):
        raise NonCanonicalError(
            "join-back page: the candidate joins back to its base Table as `t0` through "
            "one unqualified inner `join` (m-sql)"
        )
    if not all(_candidate_identity(term) for term in _conjuncts(join.args.get("on"))):
        raise NonCanonicalError(
            "join-back page: the join equates candidate identity columns with the base "
            "row's and nothing else (m-sql)"
        )
    if not select.args.get("locks"):
        raise NonCanonicalError(
            "join-back page: the form exists for the lock its outer select ends with; an "
            "unlocked page reads its window directly (m-sql)"
        )
    forbidden = [clause for clause in _OUTER_FORBIDDEN if select.args.get(clause)]
    if forbidden:
        raise NonCanonicalError(
            f"join-back page: the locking select carries {forbidden}; the window and the "
            f"predicate belong to the candidate relation, and a cap or offset on the locking "
            f"select would lock rows the page does not deliver (m-sql)"
        )
    if candidate.args.get("locks"):
        raise NonCanonicalError("join-back page: the candidate relation is selected unlocked")
    if not all(
        isinstance(clause, (exp.Limit, exp.Offset))
        and isinstance(clause.expression, exp.Placeholder)
        for clause in (candidate.args.get("limit"), candidate.args.get("offset"))
    ):
        raise NonCanonicalError(
            "join-back page: the candidate relation carries the window `limit ? offset ?` (m-sql)"
        )
    order = select.args.get("order")
    outer_cells = [*select.expressions, *([] if order is None else order.expressions)]
    foreign = sorted(
        {
            column.table
            for cell in outer_cells
            for column in cell.find_all(exp.Column)
            if column.table != "t0"
        }
    )
    if foreign:
        raise NonCanonicalError(
            f"join-back page: the locking select reads its cells and ordering from the "
            f"locked base row `t0` alone, never from {foreign} (m-sql)"
        )
    return candidate


def _conjuncts(expression: Expr | None) -> list[Expr]:
    if isinstance(expression, exp.And):
        return [*_conjuncts(expression.this), *_conjuncts(expression.expression)]
    return [] if expression is None else [expression]


def _candidate_identity(term: Expr) -> bool:
    """Whether *term* equates one candidate column with an expression over ``t0``."""
    if not isinstance(term, exp.EQ):
        return False
    for candidate, base in ((term.this, term.expression), (term.expression, term.this)):
        if (
            isinstance(candidate, exp.Column)
            and candidate.table == _CANDIDATE_ALIAS
            and {column.table for column in base.find_all(exp.Column)} == {"t0"}
        ):
            return True
    return False
