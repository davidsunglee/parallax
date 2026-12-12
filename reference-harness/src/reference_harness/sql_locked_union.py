"""The forms a table-per-concrete-subtype union takes where it must lock (m-sql
*Locking union read*).

Neither dialect locks a union, so each branch selects ``*`` from a lock enclosure
``pN`` holding the branch's own select, which carries the lock. A capped read also
declares an unlocked candidate relation ``with p as (…)`` that selects its window, and
each enclosed branch joins its table back to ``p`` on the key and the branch's variant
spelling. This module recognizes both pieces; what a statement must project, order,
and bind is graded by the callers that hold the read's facts.
"""

from __future__ import annotations

from sqlglot import exp
from sqlglot.expressions.core import Expr

from .sql_canonical import NonCanonicalError

CANDIDATE_ALIAS = "p"
VARIANT_CELL = "family_variant"


def candidate_relation(tree: Expr) -> exp.Select | None:
    """The candidate relation *tree* declares as ``with p as (…)``, else ``None``.

    A statement declaring any other common table expression is refused: the capped
    locking union's candidate relation is the only one m-sql emits.
    """
    declared = tree.args.get("with_")
    if declared is None:
        return None
    ctes = declared.expressions
    if (
        declared.args.get("recursive")
        or len(ctes) != 1
        or ctes[0].alias != CANDIDATE_ALIAS
        or not isinstance(ctes[0].this, exp.Select)
    ):
        raise NonCanonicalError(
            "a statement declares one common table expression, the capped locking union's "
            f"candidate relation `with {CANDIDATE_ALIAS} as (select …)` (m-sql)"
        )
    if not isinstance(tree, (exp.Select, exp.Union)):
        raise NonCanonicalError("only a capped locking union read declares a candidate relation")
    return ctes[0].this


def enclosed_branch(select: exp.Select) -> exp.Select | None:
    """The branch select a lock enclosure ``select * from (<branch>) pN`` holds, else
    ``None``.

    The enclosure exists only to carry a lock, so a derived table without one, or an
    enclosing select carrying anything but ``*``, is not one.
    """
    source = select.args.get("from_")
    relation = source.this if isinstance(source, exp.From) else None
    if (
        select.expressions != [exp.Star()]
        or not isinstance(relation, exp.Subquery)
        or not isinstance(relation.this, exp.Select)
        or not relation.this.args.get("locks")
    ):
        return None
    extra = [
        clause
        for clause, value in select.args.items()
        if value and clause not in ("expressions", "from_")
    ]
    if extra:
        raise NonCanonicalError(
            f"a lock enclosure selects `*` from its branch and nothing else, got {extra} (m-sql)"
        )
    return relation.this


def union_leaves(node: Expr) -> list[exp.Select]:
    """The SELECT inputs of a (possibly nested) ``union all``, in branch order."""
    if isinstance(node, exp.Subquery):
        return union_leaves(node.this)
    if isinstance(node, exp.SetOperation):
        return [*union_leaves(node.this), *union_leaves(node.expression)]
    return [node] if isinstance(node, exp.Select) else []


def enclosures(node: Expr) -> list[tuple[exp.Select, exp.Select]] | None:
    """Each ``union all`` input of *node* with the branch its enclosure holds, or
    ``None`` where no input is a lock enclosure.

    A union locks in every branch or in none, and the enclosures are named ``p1``,
    ``p2``, … in branch order.
    """
    leaves = union_leaves(node)
    held = [enclosed_branch(leaf) for leaf in leaves]
    if all(branch is None for branch in held):
        return None
    pairs: list[tuple[exp.Select, exp.Select]] = []
    for index, (leaf, branch) in enumerate(zip(leaves, held, strict=True), 1):
        if branch is None:
            raise NonCanonicalError(
                "a locking union encloses every branch with its lock, not only some (m-sql)"
            )
        alias = leaf.args["from_"].this.alias
        if alias != f"p{index}":
            raise NonCanonicalError(
                f"lock enclosure {index} is named p{index} in branch order, got {alias!r} (m-sql)"
            )
        pairs.append((leaf, branch))
    return pairs


def branch_selects(node: Expr) -> list[exp.Select]:
    """The branch selects of a ``union all``, each lock enclosure opened."""
    return [enclosed_branch(leaf) or leaf for leaf in union_leaves(node)]


def result_names(union: Expr) -> list[str]:
    """The result names a ``union all`` returns: its first branch's, read through a
    lock enclosure where the branch has one."""
    first = branch_selects(union)[0]
    return list(first.named_selects)


def is_candidate_reference(table: exp.Table, tree: Expr) -> bool:
    """Whether *table* reads the candidate relation *tree* declares rather than a Table."""
    return (
        table.name == CANDIDATE_ALIAS
        and not table.args.get("db")
        and not table.alias
        and candidate_relation(tree.root()) is not None
    )


def join_back_base(select: exp.Select) -> exp.Table | None:
    """The Table a join-back branch reads as ``t0`` after the candidate relation, or
    ``None`` where *select* does not read ``p`` first.

    The branch reads ``p``, then joins its Table through one unqualified inner join
    whose ``on`` equates candidate cells with ``t0`` key columns and ends by matching
    the candidate's variant cell to the branch's own literal (m-sql).
    """
    source = select.args.get("from_")
    relation = source.this if isinstance(source, exp.From) else None
    if not (
        isinstance(relation, exp.Table)
        and relation.name == CANDIDATE_ALIAS
        and not relation.args.get("db")
    ):
        return None
    joins = select.args.get("joins") or []
    if relation.alias or len(joins) != 1:
        raise NonCanonicalError(
            "a join-back branch reads `p` unaliased and joins its one Table (m-sql)"
        )
    join = joins[0]
    base = join.this
    if (
        any(join.args.get(part) for part in ("side", "kind", "method", "using"))
        or not isinstance(base, exp.Table)
        or base.alias != "t0"
    ):
        raise NonCanonicalError(
            "a join-back branch joins its Table as `t0` through one unqualified inner "
            "`join` with `on` (m-sql)"
        )
    terms = _conjuncts(join.args.get("on"))
    if not terms or variant_match(terms[-1]) is None:
        raise NonCanonicalError(
            "a join-back branch's `on` ends by matching `p.family_variant` to the branch's "
            "variant literal (m-sql)"
        )
    if not terms[:-1] or any(key_match(term) is None for term in terms[:-1]):
        raise NonCanonicalError(
            "a join-back branch's `on` equates each candidate key cell with its `t0` column "
            "before the variant (m-sql)"
        )
    literal = variant_match(terms[-1])
    projected = [
        cell.this.this
        for cell in select.expressions
        if isinstance(cell, exp.Alias)
        and cell.alias == VARIANT_CELL
        and isinstance(cell.this, exp.Literal)
        and cell.this.is_string
    ]
    if projected != [literal]:
        raise NonCanonicalError(
            f"a join-back branch matches the variant {literal!r} it projects, got {projected} "
            "(m-sql)"
        )
    if any(select.args.get(clause) for clause in ("where", "group", "having", "order", "limit")):
        raise NonCanonicalError(
            "a join-back branch carries no predicate, seek, ordering or cap: its candidate "
            "relation applied them (m-sql)"
        )
    return base


def join_back_keys(select: exp.Select) -> list[tuple[str, str]]:
    """The (candidate cell, ``t0`` column) pairs a join-back branch matches, in order."""
    join = select.args["joins"][0]
    return [
        pair for term in _conjuncts(join.args.get("on")) if (pair := key_match(term)) is not None
    ]


def key_match(term: Expr) -> tuple[str, str] | None:
    """The (candidate cell, ``t0`` column) an ``on`` term equates, else ``None``."""
    if not isinstance(term, exp.EQ):
        return None
    left, right = term.this, term.expression
    if (
        isinstance(left, exp.Column)
        and left.table == CANDIDATE_ALIAS
        and left.name != VARIANT_CELL
        and isinstance(right, exp.Column)
        and right.table == "t0"
    ):
        return left.name, right.name
    return None


def variant_match(term: Expr) -> str | None:
    """The variant literal an ``on`` term matches ``p.family_variant`` to, else ``None``."""
    if not isinstance(term, exp.EQ):
        return None
    left, right = term.this, term.expression
    if (
        isinstance(left, exp.Column)
        and left.table == CANDIDATE_ALIAS
        and left.name == VARIANT_CELL
        and isinstance(right, exp.Literal)
        and right.is_string
    ):
        return right.this
    return None


def _conjuncts(expression: Expr | None) -> list[Expr]:
    if isinstance(expression, exp.And):
        return [*_conjuncts(expression.this), *_conjuncts(expression.expression)]
    return [] if expression is None else [expression]
