"""The join-back form a locking offset page takes (m-sql *Offset pages*)."""

from __future__ import annotations

from typing import TYPE_CHECKING

from sqlglot import exp
from sqlglot.expressions.core import Expr

from .sql_canonical import NonCanonicalError, page_order
from .sql_tables import physical_table_of, referenced_layout
from .sql_wrapped_union import physical_expression
from .storage_layout import AttributeContributor

if TYPE_CHECKING:
    from .case import Case

_CANDIDATE_ALIAS = "p"
_OUTER_FORBIDDEN = ("where", "group", "having", "distinct", "limit", "offset")


def join_back_candidate(
    select: exp.Select, dialect: str, case: Case | None = None
) -> exp.Select | None:
    """The unlocked candidate relation *select* joins back to ``t0``, else ``None``.

    A derived SELECT beside one join is judged as the page's join-back form.
    Where the caller holds the case, the model fixes which physical columns the
    statement must join on and in which order.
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
        raise NonCanonicalError("join-back page: the candidate relation must be aliased p (m-sql)")
    join = joins[0]
    base = _join_base(join)
    _assert_candidate_identity(candidate, base, join.args.get("on"), dialect, case)
    _assert_locking_window(select, candidate, base)
    return candidate


def _join_base(join: exp.Join) -> exp.Table:
    base = join.this
    if (
        join.args.get("side") is not None
        or join.args.get("kind") is not None
        or join.args.get("method") is not None
        or join.args.get("using")
        or not isinstance(base, exp.Table)
        or base.alias != "t0"
    ):
        raise NonCanonicalError(
            "join-back page: the candidate joins back to its base Table as `t0` through "
            "one unqualified inner `join` with `on` (m-sql)"
        )
    return base


def _assert_locking_window(select: exp.Select, candidate: exp.Select, base: exp.Table) -> None:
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
    outer_order = page_order(select)
    foreign = sorted(
        {
            column.table
            for cell in [*select.expressions, *outer_order.expressions]
            for column in cell.find_all(exp.Column)
            if column.table != "t0"
        }
    )
    if foreign:
        raise NonCanonicalError(
            f"join-back page: the locking select reads its cells and ordering from the "
            f"locked base row `t0` alone, never from {foreign} (m-sql)"
        )
    candidate_order = physical_expression(page_order(candidate), candidate, physical_table_of(base))
    if outer_order != candidate_order:
        raise NonCanonicalError(
            "join-back page: the locking select must repeat the candidate's Continuation Order"
        )


def _assert_candidate_identity(
    candidate: exp.Select, base: exp.Table, on: Expr | None, dialect: str, case: Case | None
) -> None:
    keys = [_identity_equality(term, dialect) for term in _conjuncts(on)]
    if not keys or any(key is None for key in keys):
        raise NonCanonicalError(
            "join-back page: `on` must equate candidate and base physical-key columns (m-sql)"
        )
    identities = [key for key in keys if key is not None]
    aliases = [alias for alias, _, _ in identities]
    if len(set(aliases)) != len(aliases) or aliases != candidate.named_selects:
        raise NonCanonicalError(
            "join-back page: the candidate must project exactly the joined identity cells "
            "in physical-key order (m-sql)"
        )
    table = physical_table_of(base)
    for cell, (_, _, base_expression) in zip(candidate.expressions, identities, strict=True):
        value = cell.this if isinstance(cell, exp.Alias) else cell
        if physical_expression(value, candidate, table) != base_expression:
            raise NonCanonicalError(
                "join-back page: candidate and base must use the same physical-key expressions"
            )
    if case is not None:
        expected = _model_keys(case, base, dialect)
        found = [(column, alias != column) for alias, column, _ in identities]
        if found != expected:
            raise NonCanonicalError(
                f"join-back page: physical key {found!r} must match the Table Layout's "
                f"complete physical key in order {expected!r} (m-sql)"
            )


def _model_keys(case: Case, base: exp.Table, dialect: str) -> list[tuple[str, bool]]:
    layout = referenced_layout(case, base, dialect)
    if layout is None:
        raise NonCanonicalError("join-back page: the base Table is outside the case's layout")
    keys = []
    for slot in layout.physical_primary_key:
        contributor = slot.contributor
        attribute = (
            case.model.entity(contributor.owner).attribute_by_name(contributor.name)
            if isinstance(contributor, AttributeContributor)
            else {}
        )
        keys.append((slot.column, attribute.get("type") == "bytes"))
    return keys


def _conjuncts(expression: Expr | None) -> list[Expr]:
    if isinstance(expression, exp.And):
        return [*_conjuncts(expression.this), *_conjuncts(expression.expression)]
    return [] if expression is None else [expression]


def _base_key(expression: Expr, dialect: str) -> tuple[str, str] | None:
    if isinstance(expression, exp.Column) and expression.table == "t0":
        return expression.name, expression.name
    if dialect == "postgres":
        encoded = isinstance(expression, exp.Encode) and isinstance(
            expression.args.get("charset"), exp.Placeholder
        )
    else:
        encoded = isinstance(expression, exp.Hex)
    column = expression.this
    if encoded and isinstance(column, exp.Column) and column.table == "t0":
        return f"{column.name}_hex", column.name
    return None


def _identity_equality(term: Expr, dialect: str) -> tuple[str, str, Expr] | None:
    if not isinstance(term, exp.EQ):
        return None
    for candidate, base in ((term.this, term.expression), (term.expression, term.this)):
        if not isinstance(candidate, exp.Column) or candidate.table != _CANDIDATE_ALIAS:
            continue
        key = _base_key(base, dialect)
        if key is not None and candidate.name == key[0]:
            return *key, base
    return None
