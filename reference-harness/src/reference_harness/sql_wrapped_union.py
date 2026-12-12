"""The oracle for the derived table an ordered, limited, or locking continuation
wraps its ``union all`` as (m-sql).

A ``union all`` carries no clause tail of its own, so the table-per-concrete-subtype
lowering of a read that authored Sort Keys or a cap wraps the whole union as the
derived table ``u`` and applies the result-shape tail against that alias. An
unlocked offset page's tail is the same one plus its ``offset ?``, and a capped read
also bounds each parenthesized branch by its own ordering and ``limit ?``. PostgreSQL's
two-arm locking continuation additionally joins ``u`` back to its one physical base
Table and locks that Table alias. This module holds what recognizing and grading both
forms takes: the model and query facts no statement carries (:class:`WrapFacts`,
:class:`WrapOrderKey`), the m-dialect decisions the tail turns on, and the projection,
ordering, cap, branch-bound, physical-identity, and lock verifiers.

:func:`wrapped_union_source` is the entry point. Called with facts it grades the wrap
against the read it lowers; called without them — as ``sql_normalize`` does, holding no
model — it grades every shape a statement alone settles and admits the readings it does
not.
"""

from __future__ import annotations

import itertools
from collections.abc import Mapping
from dataclasses import dataclass, replace

import sqlglot
from sqlglot import exp
from sqlglot.expressions.core import Expr

from .database_binding import PhysicalTable
from .ddl_builder import quote_identifier
from .sql_canonical import NonCanonicalError, page_order, sqlglot_dialect
from .sql_locked_union import result_names
from .sql_tables import physical_table_of

# The alias m-sql gives the derived table a result-shaping or locking read wraps its
# union as, and the ordinary clauses either wrap may carry outward. The locking form's
# one base-table join and lock are validated separately because they are not clauses
# the table-per-concrete-subtype result-shape form admits, and an offset page's
# `offset ?` because it rides only beside the cap of an unlocked wrap.
_WRAP_ALIAS = "u"
_WRAP_TAIL = ("order", "limit")
_WRAP_FORBIDDEN = ("where", "group", "having", "distinct")


@dataclass(frozen=True, slots=True)
class WrapOrderKey:
    """One authored Sort Key as an ``order by`` must render it.

    ``alias`` is the column the key reaches: its contributor's own where the layout
    gave the member a Column, and the Structured Column's where it did not — the union
    result alias in the wrap's ordering, and the branch's physical Column in a bounded
    branch's ordering. ``document_path`` is empty in the first case and the member's
    Document Path in the second, where the key lowers to that dialect's extraction
    under the ``neutral_type`` cast the same member's predicate takes (``m-dialect``
    *Typed cast form*).

    ``nullable`` is the key's DECLARED nullability: the positional rule
    (``m-object-query``) admits a Sort Key only over a member applicable to every
    concrete in the read's position, so the key never meets a branch's typed ``NULL``
    placeholder and no branch's effective nullability widens it.
    """

    alias: str
    descending: bool
    nulls_first: bool
    nullable: bool
    document_path: tuple[str, ...] = ()
    neutral_type: str | None = None


@dataclass(frozen=True, slots=True)
class WrapFacts:
    """The model and query facts the wrap's canonical shape depends on.

    A statement's TEXT carries none of them: which result alias holds a ``Document``,
    which Sort Keys the read authored, and the cap it declared are all facts of the
    model and the Object Query behind the statement, and the values its ``?`` holes
    stand for are authored beside the text rather than in it. A caller holding them
    supplies them so the wrap is graded against the read it lowers, rather than
    against the widest shape SQL alone admits.

    ``limit`` is the cap itself, not merely whether one exists, so the tail's cap bind
    is compared with the row count the read asked for — an offset page's requested
    root count rather than the query's authored one. ``offset`` is an offset page's
    skipped root count, present exactly for one, whose bind follows the cap's.
    ``binds`` is the whole statement's bind list in order. The outer projection binds
    first; the join, ordering, cap, and offset binds follow every branch (m-sql).
    ``None`` where the caller has no bind list to grade against. ``lock_table`` and
    ``physical_identity`` are present together for PostgreSQL's locking continuation:
    each identity pair is the derived result alias and base Column, in the Table
    Layout's physical-key order. ``identity_binds`` carries the structural binds those
    key expressions require in the same order.

    ``branch_order_keys`` is each branch's ordering over its own Table, in branch
    order, for a table-per-concrete-subtype union: a capped read bounds every branch
    by exactly that ordering and ``limit ?`` binding ``limit`` plus any ``offset``,
    and an uncapped one bounds none. ``None`` leaves the branches' tails to the shape
    a statement alone settles.
    """

    document_aliases: frozenset[str]
    order_keys: tuple[WrapOrderKey, ...]
    limit: int | None = None
    offset: int | None = None
    binds: tuple[object, ...] | None = None
    lock_table: str | None = None
    physical_identity: tuple[tuple[str, str], ...] = ()
    identity_binds: tuple[object, ...] = ()
    branch_order_keys: tuple[tuple[WrapOrderKey, ...], ...] | None = None


def _conjuncts(expression: Expr | None) -> list[Expr]:
    if isinstance(expression, exp.And):
        return [*_conjuncts(expression.this), *_conjuncts(expression.expression)]
    return [] if expression is None else [expression]


def _identity_equality(expression: Expr) -> tuple[str, str] | None:
    if not isinstance(expression, exp.EQ):
        return None
    left, right = expression.this, expression.expression
    for derived, base in ((left, right), (right, left)):
        if not isinstance(derived, exp.Column) or derived.table != _WRAP_ALIAS:
            continue
        if isinstance(base, exp.Column) and base.table == "t0" and derived.name == base.name:
            return derived.name, base.name
        if (
            isinstance(base, exp.Encode)
            and isinstance(base.this, exp.Column)
            and base.this.table == "t0"
            and isinstance(base.args.get("charset"), exp.Placeholder)
            and derived.name == f"{base.this.name}_hex"
        ):
            return derived.name, base.this.name
    return None


def _assert_locking_identity_join(
    select: exp.Select, dialect: str, facts: WrapFacts | None
) -> bool:
    """Validate the PostgreSQL continuation wrap's one outer base-row lock join."""
    joins = select.args.get("joins") or []
    locks = select.args.get("locks") or []
    expected = facts is not None and facts.lock_table is not None
    if not joins and not locks:
        if expected:
            raise NonCanonicalError(
                "wrapped `union all`: the locking read omits its outer physical-identity join"
            )
        return False
    if dialect != "postgres" or len(joins) != 1 or len(locks) != 1:
        raise NonCanonicalError(
            "wrapped `union all`: only PostgreSQL's one outer identity join and lock "
            "may accompany the result-shape tail"
        )
    join = joins[0]
    if join.args.get("side") is not None or join.args.get("kind") is not None:
        raise NonCanonicalError(
            "wrapped `union all`: the locking identity relation uses the unqualified "
            "inner `join` form"
        )
    table = join.this
    if not isinstance(table, exp.Table) or table.alias != "t0":
        raise NonCanonicalError(
            "wrapped `union all`: the locking identity join must name its base Table as t0"
        )
    lock = locks[0]
    lock_targets = lock.args.get("expressions") or []
    if (
        bool(lock.args.get("update"))
        or len(lock_targets) != 1
        or not isinstance(lock_targets[0], exp.Table)
        or lock_targets[0].name != "t0"
    ):
        raise NonCanonicalError(
            "wrapped `union all`: PostgreSQL must apply `for share of t0` to the outer base alias"
        )
    equalities = [_identity_equality(term) for term in _conjuncts(join.args.get("on"))]
    if not equalities or any(equality is None for equality in equalities):
        raise NonCanonicalError(
            "wrapped `union all`: the outer join must equate derived and base "
            "physical-identity columns"
        )
    identity = tuple(equality for equality in equalities if equality is not None)
    if (
        facts is not None
        and facts.lock_table is not None
        and (table.name != facts.lock_table or identity != facts.physical_identity)
    ):
        raise NonCanonicalError(
            f"wrapped `union all`: locking join {(table.name, identity)!r} does not "
            f"match physical identity {(facts.lock_table, facts.physical_identity)!r}"
        )
    return True


def _wrap_column(node: Expr | None) -> str | None:
    """The union result alias *node* reads through the wrap alias, else ``None``.

    A wildcard is not one: ``u.*`` names none of the aliases the union allocated, so it
    is refused rather than read as an alias spelled ``*``.
    """
    if (
        isinstance(node, exp.Column)
        and isinstance(node.this, exp.Identifier)
        and node.table == _WRAP_ALIAS
        and not node.args.get("db")
    ):
        return node.name
    return None


def _wrap_presence_cell(node: Expr | None) -> str | None:
    """The alias a ``Document`` presence cell tests, else ``None``.

    The pair's first half is ``not u.<alias> is null`` — the only outer cell m-sql
    admits that is not itself a projected result alias.
    """
    if isinstance(node, exp.Not) and isinstance(node.this, exp.Is):
        return _wrap_column(node.this.this) if isinstance(node.this.expression, exp.Null) else None
    return None


def _assert_wrap_projection(
    select: exp.Select, aliases: list[str], facts: WrapFacts | None
) -> None:
    """Every union result alias projected through the wrap, once, in the union's order.

    m-sql: the outer select projects the union's own result aliases through. The one
    exception is a ``Document`` slot — a presence cell carries no result alias and so
    cannot be addressed from outside the derived table, so each branch projects the
    slot as ONE aliased cell and the outer select expands the read pair
    ``not u.<alias> is null, u.<alias>`` over it. Walking the aliases and the outer
    cells together admits exactly those two spellings, which is what makes a
    duplicated, computed, missing, extra, or foreign-qualified outer cell a refusal
    rather than merely "not a wildcard".

    With *facts*, the pair is REQUIRED over every ``Document`` alias and refused over
    every other, because a projected ``Document`` value that is not preceded by its
    presence half is not readable as one. Without them, which alias holds a ``Document``
    is unsettled, so the pair is merely permitted anywhere — all a statement alone
    supports.
    """
    cells: list[Expr] = list(select.expressions)
    position = 0
    for alias in aliases:
        document = None if facts is None else alias in facts.document_aliases
        cell = cells[position] if position < len(cells) else None
        paired = _wrap_presence_cell(cell) == alias
        if paired and document is not False:
            position += 1
            cell = cells[position] if position < len(cells) else None
        if (document and not paired) or _wrap_column(cell) != alias:
            presence = f"`not {_WRAP_ALIAS}.{alias} is null`"
            requirement = (
                f" — optionally preceded by its {presence} Document presence cell"
                if document is None
                else f", preceded by its {presence} Document presence cell"
                if document
                else f", and {alias!r} holds no Document, so no presence cell precedes it"
            )
            raise NonCanonicalError(
                f"wrapped `union all`: outer cell {position} must project the union result "
                f"alias {alias!r} as `{_WRAP_ALIAS}.{alias}`{requirement} — got "
                f"{cell.sql() if cell is not None else None!r} (m-sql)"
            )
        position += 1
    if position != len(cells):
        raise NonCanonicalError(
            f"wrapped `union all`: the outer select projects {len(cells)} cell(s) over the "
            f"union's {len(aliases)} result alias(es) {aliases}; only a Document read pair "
            f"adds a cell, and every alias is projected through exactly once (m-sql)"
        )


def _first_select(node: Expr) -> exp.Select:
    while isinstance(node, (exp.Subquery, exp.SetOperation)):
        node = node.this
    if not isinstance(node, exp.Select):
        raise NonCanonicalError("a locking continuation arm must select physical rows")
    return node


def _select_branches(node: Expr) -> list[exp.Select]:
    if isinstance(node, exp.Subquery):
        return _select_branches(node.this)
    if isinstance(node, exp.SetOperation):
        return [*_select_branches(node.this), *_select_branches(node.expression)]
    return [_first_select(node)]


def _physical_column(column: exp.Column, relation: exp.Subquery, table: PhysicalTable) -> Expr:
    branches = _select_branches(relation.this)
    first = branches[0]
    for index, cell in enumerate(first.expressions):
        if cell.alias_or_name == column.name:
            values = []
            for branch in branches:
                if index >= len(branch.expressions):
                    raise NonCanonicalError("every branch must project the locked row expression")
                projected = branch.expressions[index]
                value = projected.this if isinstance(projected, exp.Alias) else projected
                values.append(physical_expression(value, branch, table))
            if all(value == values[0] for value in values[1:]):
                return values[0]
            break
        if isinstance(cell, exp.Star) and len(branches) == 1:
            source = first.args.get("from_")
            if isinstance(source, exp.From):
                qualified = exp.column(column.this.copy(), table=source.this.alias_or_name)
                return physical_expression(qualified, first, table)
    raise NonCanonicalError("a locking expression must resolve to its physical base Table")


def physical_expression(expression: Expr, scope: exp.Select, table: PhysicalTable) -> Expr:
    """Resolve a selected expression through derived aliases to the locked Table."""
    source = scope.args.get("from_")
    relation = source.this if isinstance(source, exp.From) else None

    def resolve(node: Expr) -> Expr:
        if not isinstance(node, exp.Column):
            return node
        if relation is None or node.table != relation.alias_or_name:
            raise NonCanonicalError("a locking projection must read only its physical base row")
        if isinstance(relation, exp.Table) and physical_table_of(relation) == table:
            return exp.column(node.this.copy(), table="t0")
        if isinstance(relation, exp.Subquery):
            return _physical_column(node, relation, table)
        raise NonCanonicalError("a locking expression must resolve to its physical base Table")

    return expression.transform(resolve)


def _assert_locked_projection(
    select: exp.Select, union: exp.SetOperation, facts: WrapFacts | None
) -> exp.Select:
    """Payload and coordinates repeat the arm's projection from the locked row."""
    arm = _first_select(union)
    table = physical_table_of(select.args["joins"][0].this)
    expected: list[Expr] = []
    for cell in arm.expressions:
        physical = physical_expression(cell, arm, table)
        if cell.alias_or_name and physical.alias_or_name != cell.alias_or_name:
            physical = exp.alias_(physical, cell.alias_or_name)
        expected.append(physical)
    if list(select.expressions) != expected:
        raise NonCanonicalError(
            "wrapped `union all`: a locking projection must select its payload and "
            "continuation coordinates from the protected physical row"
        )
    aliases: list[Expr] = []
    for cell in select.expressions:
        if isinstance(cell, exp.Not) and isinstance(cell.this, exp.Is):
            aliases.append(
                cell.transform(
                    lambda node: (
                        exp.column(node.name, table="u") if isinstance(node, exp.Column) else node
                    )
                )
            )
        else:
            aliases.append(exp.column(cell.alias_or_name, table="u"))
    _assert_wrap_projection(
        exp.Select(expressions=aliases), [alias for alias in union.named_selects if alias], facts
    )
    return arm


@dataclass(frozen=True, slots=True)
class _DialectSeam:
    """The m-dialect decisions the wrap's tail turns on, for one dialect.

    ``null_is_largest`` fixes where the dialect's own ``order by`` puts ``NULL``s with
    no placement syntax at all, and ``placement_suffix`` how it compensates a differing
    request: Postgres with a ``nulls first`` / ``nulls last`` suffix, MariaDB — which
    has no such syntax — with a leading boolean rank term. ``extraction`` is its
    document extraction function and ``path_binds_per_segment`` whether that function
    takes one ``?`` per path segment or one for the whole JSON path. ``casts`` maps a
    declared neutral type to the target the extraction is compared under; a type absent
    from it compares as the extracted text with no cast on either dialect.
    """

    null_is_largest: bool
    placement_suffix: bool
    extraction: str
    path_binds_per_segment: bool
    casts: Mapping[str, str]


_DIALECT_SEAM = {
    "postgres": _DialectSeam(
        null_is_largest=True,
        placement_suffix=True,
        extraction="jsonb_extract_path_text",
        path_binds_per_segment=True,
        casts={
            "int32": "bigint",
            "int64": "bigint",
            "float32": "real",
            "float64": "double precision",
            "boolean": "boolean",
        },
    ),
    "mariadb": _DialectSeam(
        null_is_largest=False,
        placement_suffix=False,
        extraction="json_value",
        path_binds_per_segment=False,
        casts={
            "int32": "signed",
            "int64": "signed",
            "float32": "float",
            "float64": "double",
            "boolean": "signed",
        },
    ),
}


def _extracted_wrap_column(node: Expr | None, dialect: str) -> str | None:
    """The union result alias *dialect*'s document extraction reads, else ``None``.

    The extraction takes the Structured Column as its first argument and the path as
    ``?`` binds (one per segment on Postgres, one whole JSON path on MariaDB), so a
    call carrying anything else — a second column, a literal path, a folded
    expression — is not the extraction m-sql orders by. sqlglot parses MariaDB's
    ``json_value`` into a node of its own and leaves the Postgres spelling an anonymous
    call, so a key is matched by the shape its OWN dialect emits.
    """
    seam = _DIALECT_SEAM.get(dialect)
    if seam is None:
        return None
    extraction = seam.extraction
    if isinstance(node, exp.JSONValue):
        if extraction != "json_value":
            return None
        column, path = node.this, [node.args.get("path")]
    elif isinstance(node, exp.Anonymous) and node.name.lower() == extraction:
        column, *path = node.expressions or [None]
    else:
        return None
    if not path or not all(isinstance(segment, exp.Placeholder) for segment in path):
        return None
    return _wrap_column(column)


def _wrap_order_key(node: Expr | None, dialect: str) -> str | None:
    """The union result alias an ``order by`` key sorts on, else ``None``.

    m-sql admits two spellings and no others: the result alias itself, and — for a
    member the layout placed inside a Structured Column — the document extraction over
    that alias under the declared type's cast. Which of the two a member takes is a
    declaration fact the statement does not carry, so both are admitted for every
    alias, while a constant, a bind, an arbitrary function, and an expression over two
    aliases are keys the wrap never emits.
    """
    if (alias := _wrap_column(node)) is not None:
        return alias
    return _extracted_wrap_column(node.this if isinstance(node, exp.Cast) else node, dialect)


def _wrap_rank_term(node: Expr | None, dialect: str) -> tuple[Expr, str, bool] | None:
    """What a Null Placement rank term ranks, the alias it reaches, and its placement.

    MariaDB has no ``NULLS FIRST/LAST`` syntax and compensates with a leading boolean
    term instead (``m-dialect`` *NULL ordering*): ``<key> is null`` sorts ``NULL``s
    last and ``not <key> is null`` sorts them first. The ranked ``<key>`` is the WHOLE
    key term the rank precedes — a result alias, or the document extraction over one
    under its declared cast — so a rank over a ``Document``-resident key is recognized
    exactly as the key it ranks is. ``None`` for anything else.
    """
    nulls_first = isinstance(node, exp.Not)
    inner = node.this if nulls_first else node
    if not isinstance(inner, exp.Is) or not isinstance(inner.expression, exp.Null):
        return None
    ranked = inner.this
    alias = _wrap_order_key(ranked, dialect)
    return None if alias is None or ranked is None else (ranked, alias, nulls_first)


@dataclass(frozen=True, slots=True)
class _OrderTerm:
    """One comma-separated ``order by`` term the wrap must render.

    ``expression`` is what the term sorts on, compared as a parsed expression so a
    dialect's rendering conventions cannot make an equal term unequal; ``spelling`` is
    the whole term as it reads, and ``binds`` the values its ``?`` holes carry.
    ``direction`` is the direction KEYWORD the term must spell, and ``None`` for the
    rank term, which spells none: m-sql fixes ``<key> asc`` and ``<key> desc`` as the
    canonical key terms, so an omitted ``asc`` is a second spelling of the first and a
    direction on a rank term is a third. ``nulls_first`` is ``None`` where the parse
    settles nothing worth asserting — sqlglot resolves an omitted placement to the
    dialect's native one, so a redundant explicit suffix reads the same as none, and a
    rank term is a boolean that is never itself ``NULL``.
    """

    expression: str
    spelling: str
    direction: str | None
    nulls_first: bool | None
    binds: tuple[str, ...] = ()


def _extraction_cast(neutral_type: str | None, seam: _DialectSeam) -> str | None:
    """The target a document extraction of *neutral_type* is read under, else ``None``.

    ``numeric(p,s)`` casts to the dialect decimal type on both dialects; the rest
    of the numeric family and ``boolean`` take the dialect's own target. The
    text-compared types are read as the extracted text with no cast at all
    (``m-dialect`` *Typed cast form*).
    """
    if neutral_type is None:
        return None
    if neutral_type.startswith("numeric("):
        return "decimal(" + neutral_type.removeprefix("numeric(")
    return seam.casts.get(neutral_type)


def _path_binds(path: tuple[str, ...], seam: _DialectSeam) -> tuple[str, ...]:
    """The values a document extraction of *path* binds, in bind order (``m-dialect``).

    Postgres carries the path segments as separate key binds; MariaDB carries the
    whole ``$.a.b`` JSON-path string as one. Spelled here rather than read off any
    emitter: the verifier is an independent oracle, so it derives the binds it expects.
    """
    if not path:
        return ()
    return path if seam.path_binds_per_segment else ("$." + ".".join(path),)


def _key_spelling(key: WrapOrderKey, dialect: str, qualifier: str) -> str:
    """How *key* names its value: the union result alias, or the extraction over it.

    A member the layout placed inside a Structured Column has no result alias of its
    own, so the key lowers to the same extraction and typed cast a predicate over that
    member takes, against the union alias (m-sql).
    """
    seam = _DIALECT_SEAM[dialect]
    column = f"{quote_identifier(qualifier, dialect)}.{quote_identifier(key.alias, dialect)}"
    if not key.document_path:
        return column
    holes = ", ".join(["?"] * len(_path_binds(key.document_path, seam)))
    extraction = f"{seam.extraction}({column}, {holes})"
    target = _extraction_cast(key.neutral_type, seam)
    return extraction if target is None else f"cast({extraction} as {target})"


def _expected_order_terms(
    key: WrapOrderKey, dialect: str, qualifier: str = _WRAP_ALIAS
) -> list[_OrderTerm]:
    """The terms *key* lowers to under *seam* (``m-dialect`` *NULL ordering*).

    A non-nullable key holds no ``NULL`` under conforming storage, so it lowers to the
    plain directed term in both dialects under either placement, leaving the dialect's
    own convention to rank a ``NULL`` non-conforming storage left behind. A nullable
    one lowers to the plain term
    where the dialect's native placement already answers the request, and otherwise to
    the dialect's own compensation — a suffix on the term, or a boolean rank term
    before it.
    """
    seam = _DIALECT_SEAM[dialect]
    spelling = _key_spelling(key, dialect, qualifier)
    binds = _path_binds(key.document_path, seam)
    native = key.descending == seam.null_is_largest
    requested = key.nulls_first if key.nullable else native
    compensates = requested != native
    terms: list[_OrderTerm] = []
    if compensates and not seam.placement_suffix:
        rank = f"{'not ' if requested else ''}{spelling} is null"
        terms.append(
            _OrderTerm(
                expression=rank, spelling=rank, direction=None, nulls_first=None, binds=binds
            )
        )
    suffix = f" nulls {'first' if requested else 'last'}" if compensates else ""
    direction = "desc" if key.descending else "asc"
    terms.append(
        _OrderTerm(
            expression=spelling,
            spelling=f"{spelling} {direction}{suffix}",
            direction=direction,
            nulls_first=requested if seam.placement_suffix else native,
            binds=binds,
        )
    )
    return terms


def _ordered_term(node: Expr | None) -> Expr | None:
    """What one ``order by`` term sorts on, unwrapped from its direction."""
    return node.this if isinstance(node, exp.Ordered) else node


# How the parse reports a term's direction keyword: absent, `asc`, `desc`. The rank
# term spells none, so `None` maps to `None` rather than to the ascending default.
_DIRECTION_IS_DESC: Mapping[str | None, bool | None] = {None: None, "asc": False, "desc": True}


def _assert_authored_wrap_order(
    terms: list[Expr],
    dialect: str,
    expected: list[_OrderTerm],
    subject: str = "the outer `order by`",
) -> None:
    """The wrap orders by exactly the authored Sort Keys, as *dialect* renders them.

    Each expected term is parsed under the same dialect as the statement and compared
    as an expression, so what is asserted is the term the read lowers to rather than a
    spelling of it. The direction keyword is compared as the tri-state the parse
    reports — absent, ``asc``, ``desc`` — so an omitted ``asc`` is refused for the
    second spelling of the canonical term it is.
    """
    engine = sqlglot_dialect(dialect)
    if len(terms) != len(expected):
        raise NonCanonicalError(
            f"wrapped `union all`: {subject} has {len(terms)} term(s), but the "
            f"read's Sort Keys lower to {[term.spelling for term in expected]} in "
            f"{dialect} (m-sql / m-dialect)"
        )
    for position, term in enumerate(expected):
        found = terms[position]
        if (
            not isinstance(found, exp.Ordered)
            or found.this != sqlglot.parse_one(term.expression, read=engine)
            or found.args.get("desc") is not _DIRECTION_IS_DESC[term.direction]
            or (
                term.nulls_first is not None
                and bool(found.args.get("nulls_first")) != term.nulls_first
            )
        ):
            raise NonCanonicalError(
                f"wrapped `union all`: {subject} term {position} must be "
                f"{term.spelling!r} in {dialect} — got {found.sql()!r} (m-sql / m-dialect)"
            )


def _assert_wrap_binds(facts: WrapFacts, expected: list[_OrderTerm], dialect: str) -> None:
    """The outer join, ordering, and cap bind the read's trailing values.

    PostgreSQL's encoded physical-identity expressions bind first, in physical-key
    order, followed by the Document paths its ``order by`` extracts under, in term
    order, then the cap. These binds follow every branch's (m-sql), so those are the
    bind list's trailing entries. Comparing the VALUES is what refuses an encoded key,
    path, or cap whose shape is canonical but whose value belongs to another fragment.
    """
    if facts.binds is None:
        return
    values: list[object] = [
        *facts.identity_binds,
        *(bind for term in expected for bind in term.binds),
    ]
    if facts.limit is not None:
        values.append(facts.limit)
    if facts.offset is not None:
        values.append(facts.offset)
    if not values:
        return
    found = list(facts.binds)[len(facts.binds) - len(values) :]
    if len(facts.binds) < len(values) or found != values:
        raise NonCanonicalError(
            f"wrapped `union all`: the outer wrap binds {values!r} in {dialect} — the "
            f"locking identity projection(s), the Document path(s) its `order by` "
            f"extracts under, then the read's cap and any offset, after every branch "
            f"bind — got "
            f"{found!r} (m-sql / m-dialect / m-object-query)"
        )


def order_key_binds(keys: tuple[WrapOrderKey, ...], dialect: str) -> tuple[str, ...]:
    """The Document paths *keys* bind after every branch bind, in term order."""
    return tuple(
        bind for key in keys for term in _expected_order_terms(key, dialect) for bind in term.binds
    )


def assert_page_order(
    order: exp.Order, keys: tuple[WrapOrderKey, ...], dialect: str, qualifier: str
) -> tuple[str, ...]:
    """Grade the page's Continuation Order and return its expected path binds."""
    expected = [term for key in keys for term in _expected_order_terms(key, dialect, qualifier)]
    _assert_authored_wrap_order(order.expressions, dialect, expected)
    return tuple(bind for term in expected for bind in term.binds)


def _assert_directed_key(term: Expr | None) -> None:
    """One ``order by`` key term spells its direction.

    m-sql fixes the canonical key terms as ``<key> asc`` and ``<key> desc``; a term
    leaving the direction to the dialect's default is a second spelling of the first.
    """
    if not isinstance(term, exp.Ordered) or term.args.get("desc") is None:
        raise NonCanonicalError(
            f"wrapped `union all`: `order by` key "
            f"{term.sql() if term is not None else None!r} spells no direction, but the "
            f"canonical term is `<key> asc` / `<key> desc` (m-sql)"
        )


def _assert_wrap_order_shape(terms: list[Expr], union: exp.SetOperation, dialect: str) -> None:
    """Every ordering key names a union result alias, through the wrap alias.

    m-sql: an ``order by`` key names the result alias its contributor was allocated
    above, never a branch's physical spelling, and a key over a Structured Column
    member lowers to the same extraction taken against the union alias. A dialect that
    compensates a Null Placement with a rank term rather than a suffix prefixes that
    term to its key's own (``m-dialect``), so a rank term is admitted there — and only
    there — and only immediately before the key it ranks.

    Which placement a key REQUESTS is a query fact, but which one a rank term reaches
    is not: a rank term exists only where the dialect's native placement differs from
    the request, and MariaDB's native placement is fixed by the direction, so
    ``<key> is null`` compensates an ascending key and ``not <key> is null`` a
    descending one and neither compensates the other. That pairing, the identity of the
    ranked key with the key ranked, and the rank term's own lack of a direction are all
    gradeable from the statement alone.
    """
    seam = _DIALECT_SEAM.get(dialect)
    ranked = seam is not None and not seam.placement_suffix
    aliases = set(result_names(union))
    position = 0
    while position < len(terms):
        rank = _wrap_rank_term(_ordered_term(terms[position]), dialect) if ranked else None
        if rank is not None and rank[1] in aliases:
            key, _, nulls_first = rank
            if isinstance(terms[position], exp.Ordered) and (
                terms[position].args.get("desc") is not None
            ):
                raise NonCanonicalError(
                    f"wrapped `union all`: the Null Placement rank term "
                    f"{terms[position].sql()!r} carries its own direction; the compensating "
                    f"form ranks ascending and the direction rides the key it precedes "
                    f"(m-dialect)"
                )
            following = terms[position + 1] if position + 1 < len(terms) else None
            direction = "desc" if nulls_first else "asc"
            if (
                not isinstance(following, exp.Ordered)
                or following.this != key
                or following.args.get("desc") is not nulls_first
            ):
                raise NonCanonicalError(
                    f"wrapped `union all`: the Null Placement rank term "
                    f"{terms[position].sql()!r} compensates only a {direction} key, so it must "
                    f"be followed by `{key.sql()} {direction}` — got "
                    f"{following.sql() if following is not None else None!r} (m-dialect)"
                )
            position += 2
            continue
        key_expression = _ordered_term(terms[position])
        if _wrap_order_key(key_expression, dialect) not in aliases:
            raise NonCanonicalError(
                f"wrapped `union all`: `order by` key "
                f"{key_expression.sql() if key_expression is not None else None!r} must name "
                f"one of the union's result aliases {sorted(aliases)} through "
                f"`{_WRAP_ALIAS}` — as `{_WRAP_ALIAS}.<alias>`, or as the {dialect} document "
                f"extraction over it under its declared cast (m-sql)"
            )
        _assert_directed_key(terms[position])
        position += 1


def _assert_wrap_cap_shape(select: exp.Select) -> None:
    """A cap is exactly ``limit ?``, and an offset exactly ``offset ?`` after one (m-sql).

    The row counts cross as binds, so a literal, an arithmetic fold, a function call,
    and a column are all caps or offsets the emitter never writes — and a column or a
    non-deterministic function makes the selected row set depend on the data it
    selects. Only an offset page skips roots, and it always caps them too.
    """
    limit = select.args.get("limit")
    if limit is not None and not isinstance(limit.expression, exp.Placeholder):
        raise NonCanonicalError(
            f"wrapped `union all`: the cap is `limit ?` — the row count crosses as a bind, "
            f"never as a literal, an expression, or a column — got {limit.sql()!r} (m-sql)"
        )
    offset = select.args.get("offset")
    if offset is None:
        return
    if not isinstance(offset.expression, exp.Placeholder):
        raise NonCanonicalError(
            f"wrapped `union all`: an offset page skips `offset ?` — the root count crosses "
            f"as a bind — got {offset.sql()!r} (m-sql)"
        )
    if limit is None:
        raise NonCanonicalError(
            "wrapped `union all`: only an offset page skips roots, and it always caps them "
            "with `limit ?` first (m-sql)"
        )
    page_order(select)


def _union_inputs(node: Expr) -> list[Expr]:
    """The inputs of a (possibly nested) ``union all``, in branch order, unopened."""
    if isinstance(node, exp.SetOperation):
        return [*_union_inputs(node.this), *_union_inputs(node.expression)]
    return [node]


def _bounded_branch(node: Expr, position: int) -> exp.Select | None:
    """The select a parenthesized union input bounds, else ``None`` for a bare one.

    A branch carries a tail only to bound itself, and a tail on an unparenthesized
    input would bind to the union instead, so the parentheses and the bound come
    together: one select ending ``limit ?``, never ``offset``, which applies only
    outside (m-sql *Ordered or limited abstract read*).
    """
    if not isinstance(node, exp.Subquery):
        return None
    branch = node.this
    if node.alias or not isinstance(branch, exp.Select):
        raise NonCanonicalError(
            f"wrapped `union all`: parenthesized input {position} must hold one unaliased "
            f"branch select (m-sql)"
        )
    limit = branch.args.get("limit")
    if limit is None or not isinstance(limit.expression, exp.Placeholder):
        raise NonCanonicalError(
            f"wrapped `union all`: branch {position} is parenthesized only to bound itself, "
            f"so it ends with `limit ?` — got {limit.sql() if limit is not None else None!r} "
            f"(m-sql)"
        )
    if branch.args.get("offset"):
        raise NonCanonicalError(
            f"wrapped `union all`: branch {position} carries an `offset`; a branch bound "
            f"already counts the skipped rows, and the offset applies only outside (m-sql)"
        )
    return branch


def _branch_values(branch: exp.Select) -> dict[str, list[Expr]]:
    """What each result alias *branch* projects can be ordered by inside the branch.

    The projected expression itself, and for a hex-encoded projection also the
    Column it encodes, whose octets order as the hex text does (m-dialect).
    """
    values: dict[str, list[Expr]] = {}
    for cell in branch.expressions:
        value = cell.this if isinstance(cell, exp.Alias) else cell
        candidates = [value]
        if isinstance(value, (exp.Encode, exp.Hex)) and isinstance(value.this, exp.Column):
            candidates.append(value.this)
        values.setdefault(cell.alias_or_name, candidates)
    return values


def _substituted(term: Expr, chosen: Mapping[str, Expr]) -> Expr:
    def substitute(node: Expr) -> Expr:
        alias = _wrap_column(node)
        return chosen[alias].copy() if alias is not None and alias in chosen else node

    return term.transform(substitute)


def _resolved_against_branch(term: Expr | None, values: dict[str, list[Expr]]) -> list[Expr]:
    """*term* with every wrap-alias reference replaced by what the branch projects."""
    if term is None:
        return []
    names = sorted(
        {alias for column in term.find_all(exp.Column) if (alias := _wrap_column(column))}
    )
    return [
        _substituted(term, dict(zip(names, choice, strict=True)))
        for choice in itertools.product(*(values.get(name, []) for name in names))
    ]


def _assert_branch_mirrors_outer(
    outer_terms: list[Expr], branch: exp.Select, position: int
) -> None:
    """A bounded branch orders as the outer select does, against its own Table.

    m-sql takes the branch's ordering against the branch's own Table, so each term is
    the outer term with every union result alias read as the value the branch projects
    under it — the same direction and Null Placement, the same rank term, the same
    extraction — which is all a statement alone settles about it.
    """
    order = branch.args.get("order")
    terms: list[Expr] = list(order.expressions) if order is not None else []
    values = _branch_values(branch)
    if len(terms) != len(outer_terms):
        raise NonCanonicalError(
            f"wrapped `union all`: branch {position} orders by {len(terms)} term(s), but a "
            f"bounded branch takes the outer select's {len(outer_terms)} against its own "
            f"Table (m-sql)"
        )
    for index, (outer, found) in enumerate(zip(outer_terms, terms, strict=True)):
        if (
            type(found) is not type(outer)
            or _ordered_term(found) not in _resolved_against_branch(_ordered_term(outer), values)
            or found.args.get("desc") != outer.args.get("desc")
            or bool(found.args.get("nulls_first")) != bool(outer.args.get("nulls_first"))
        ):
            raise NonCanonicalError(
                f"wrapped `union all`: branch {position}'s `order by` term {index} must be "
                f"the outer {outer.sql()!r} taken against the branch's own Table — got "
                f"{found.sql()!r} (m-sql)"
            )


def _assert_branch_bounds_shape(
    select: exp.Select, union: exp.SetOperation, *, mirrored: bool
) -> list[exp.Select | None]:
    """What the statement alone settles about its branches' bounds.

    A capped read bounds every branch or none of them — a table-per-concrete-subtype
    union every one, a variant-partitioned union none — and an uncapped read none
    (m-sql). Where the outer ordering reads the union's result aliases, each bounded
    branch mirrors it against its own Table.
    """
    bounded = [
        _bounded_branch(node, position) for position, node in enumerate(_union_inputs(union))
    ]
    if not any(bounded):
        return bounded
    if not all(bounded):
        raise NonCanonicalError(
            "wrapped `union all`: a capped read bounds every branch or none of them (m-sql)"
        )
    if select.args.get("limit") is None:
        raise NonCanonicalError(
            "wrapped `union all`: an uncapped read bounds no branch, but its branches end "
            "with `limit ?` (m-sql)"
        )
    if mirrored:
        order = select.args.get("order")
        outer_terms: list[Expr] = list(order.expressions) if order is not None else []
        for position, branch in enumerate(bounded):
            if branch is not None:
                _assert_branch_mirrors_outer(outer_terms, branch, position)
    return bounded


def _placeholder_count(nodes: list[Expr]) -> int:
    return sum(1 for node in nodes for _ in node.find_all(exp.Placeholder))


def _assert_branch_bounds(
    select: exp.Select,
    union: exp.SetOperation,
    dialect: str,
    facts: WrapFacts,
    bounded: list[exp.Select | None],
) -> None:
    """Each branch's bound is the one the read behind it takes (m-sql).

    A capped table-per-concrete-subtype read bounds every branch by the read's
    ordering over that branch's own Table — its physical Column, or the extraction
    over its own Structured Column, never the union result alias — then ``limit ?``
    binding the cap plus an offset page's offset; an uncapped read bounds none. A
    branch binds in its own text order, so its ordering's path binds and then its
    bound are the last binds of its own run, which follows the outer projection's.
    """
    branch_keys = facts.branch_order_keys
    if branch_keys is None:
        return
    if len(branch_keys) != len(bounded):
        raise NonCanonicalError(
            f"wrapped `union all`: the read lowers to {len(branch_keys)} branch(es), but "
            f"the union has {len(bounded)} (m-sql)"
        )
    if facts.limit is None:
        if any(bounded):
            raise NonCanonicalError(
                "wrapped `union all`: the read declares no cap, so it bounds no branch (m-sql)"
            )
        return
    bound = facts.limit + (facts.offset or 0)
    cursor = _placeholder_count(list(select.expressions))
    for position, (node, branch, keys) in enumerate(
        zip(_union_inputs(union), bounded, branch_keys, strict=True)
    ):
        if branch is None:
            raise NonCanonicalError(
                f"wrapped `union all`: a capped read bounds each branch, but branch "
                f"{position} is not parenthesized with its own ordering and `limit ?` (m-sql)"
            )
        order = branch.args.get("order")
        expected = [term for key in keys for term in _expected_order_terms(key, dialect, "t0")]
        _assert_authored_wrap_order(
            list(order.expressions) if order is not None else [],
            dialect,
            expected,
            subject=f"branch {position}'s `order by`",
        )
        width = _placeholder_count([node])
        if facts.binds is not None:
            values = [*(bind for term in expected for bind in term.binds), bound]
            run = list(facts.binds[cursor : cursor + width])
            if width < len(values) or run[len(run) - len(values) :] != values:
                raise NonCanonicalError(
                    f"wrapped `union all`: branch {position} ends its binds with {values!r} "
                    f"in {dialect} — the Document path(s) its `order by` extracts under, "
                    f"then its bound, the read's cap plus any offset — got {run!r} "
                    f"(m-sql / m-dialect)"
                )
        cursor += width


def _assert_wrap_tail(
    select: exp.Select, union: exp.SetOperation, dialect: str, facts: WrapFacts | None
) -> None:
    """The result-shape tail the wrap exists to carry, as m-sql and m-dialect fix it.

    With *facts* the tail is graded against the read it lowers: the ordering terms are
    the ones the authored Sort Keys render to in *dialect*, and the cap is present
    exactly when the query authored one and binds the row count it asked for. Without
    them only the ordering keys' shape can be judged, since no statement carries the
    query behind it — but the cap's own shape is fixed by m-sql either way.
    """
    order = select.args.get("order")
    terms: list[Expr] = list(order.expressions) if order is not None else []
    _assert_wrap_cap_shape(select)
    if facts is None:
        _assert_wrap_order_shape(terms, union, dialect)
        return
    if dialect not in _DIALECT_SEAM:
        raise NonCanonicalError(
            f"wrapped `union all`: m-dialect fixes no `order by` seam for {dialect!r}, so "
            f"the authored Sort Keys cannot be graded against it"
        )
    capped = facts.limit is not None
    if bool(select.args.get("limit")) is not capped:
        raise NonCanonicalError(
            f"wrapped `union all`: the read {'declares' if capped else 'declares no'} "
            f"`limit`, but the outer select carries {'none' if capped else 'one'} (m-sql)"
        )
    skips = facts.offset is not None
    if bool(select.args.get("offset")) is not skips:
        raise NonCanonicalError(
            f"wrapped `union all`: the read {'is' if skips else 'is not'} an offset page, but "
            f"the outer select carries {'no' if skips else 'an'} `offset ?` (m-sql)"
        )
    expected = [term for key in facts.order_keys for term in _expected_order_terms(key, dialect)]
    _assert_authored_wrap_order(terms, dialect, expected)
    _assert_wrap_binds(facts, expected, dialect)


def _assert_locked_tail(
    select: exp.Select, arm: exp.Select, dialect: str, facts: WrapFacts | None
) -> None:
    table = physical_table_of(select.args["joins"][0].this)
    order = select.args.get("order")
    arm_order = arm.args.get("order")
    expected_order = None if arm_order is None else physical_expression(arm_order, arm, table)
    if order != expected_order:
        raise NonCanonicalError(
            "wrapped `union all`: a locking continuation orders by its physical-row expressions"
        )
    _assert_wrap_cap_shape(select)
    if facts is None:
        return
    # Grade the authored order against the arm's capture aliases, then substitute
    # the physical expressions whose equality the projection check established.
    cells = {cell.alias_or_name: cell for cell in select.expressions}
    seam = _DIALECT_SEAM[dialect]
    expected: list[_OrderTerm] = []
    for key in facts.order_keys:
        cell = cells.get(key.alias)
        if cell is None:
            raise NonCanonicalError("a locking continuation omits an ordering coordinate")
        value = cell.this if isinstance(cell, exp.Alias) else cell
        for term in _expected_order_terms(key, dialect):
            expected.append(replace(term, expression=value.sql(dialect=sqlglot_dialect(dialect))))
    terms = [] if order is None else list(order.expressions)
    _assert_authored_wrap_order(terms, dialect, expected)
    if bool(select.args.get("limit")) is not (facts.limit is not None):
        raise NonCanonicalError("a locking continuation must retain its authored cap")
    _assert_wrap_binds(facts, expected, dialect)
    if facts.binds is not None:
        coordinates = {key.alias: key for key in facts.order_keys}
        projection_binds = tuple(
            bind
            for cell in select.expressions
            for bind in (
                _path_binds(coordinates[cell.alias].document_path, seam)
                if cell.alias in coordinates
                else ("hex",)
                if cell.find(exp.Encode) is not None
                else ()
            )
        )
        width = sum(len(list(cell.find_all(exp.Placeholder))) for cell in select.expressions)
        if width != len(projection_binds) or tuple(facts.binds[:width]) != projection_binds:
            raise NonCanonicalError(
                "wrapped `union all`: the outer locking projection binds must match "
                "its physical expressions"
            )


def wrapped_union_source(
    select: exp.Select,
    dialect: str,
    facts: WrapFacts | None = None,
    *,
    identity_only: bool = False,
) -> exp.SetOperation | None:
    """The set operation *select* wraps as m-sql's derived table ``u``, else ``None``.

    A ``union all`` has no clause tail of its own, so an ordered or limited
    table-per-concrete-subtype read wraps the whole union as the derived table ``u``
    and applies the result-shape tail against that alias (m-sql). That tableless form
    is a SCOPE boundary rather than a source of its own: the outer select names no
    table, and each branch keeps restarting its own ``t0, t1, …`` sequence.

    PostgreSQL's two-arm locking continuation uses the same derived alias and tail but
    adds one unqualified inner join from ``u`` to its one physical base Table as ``t0``
    over the complete physical identity, then ``for share of t0``. Its branches remain
    unlocked; the outer projection and ordering read the protected base row.

    ``None`` means *select* does not take a set operation as its sole ``from`` source
    at all — the locking table-per-hierarchy partitioned read JOINS its derived
    identity relation, so that union is a source among others and its branches share
    the outer scope's alias sequence. Anything that DOES take one is judged as the
    wrap and raises :class:`NonCanonicalError` unless it is one recognized wrap in
    full: aliased ``u``, carrying the tail that is the only reason to wrap and no
    unrelated clause, projecting each union result alias through exactly once,
    carrying a tail *dialect* renders that way, and bounding its branches as its cap
    requires. The TPCS form is joined to nothing;
    only the PostgreSQL locking-continuation form carries the exact join and lock above.
    Refusing here is what keeps a malformed wrapper from falling through to be scored
    as an ordinary select whose branch aliases happen to run ``t0, t1, …`` globally.

    *facts* are the model and query facts no statement carries; supplying them turns
    the permissive readings a statement alone supports into the single shape the read
    behind it lowers to (:class:`WrapFacts`).
    A locking offset page's unlocked candidate selects only identity cells through
    its wrap. Other union result aliases remain available to its ordering clause.
    """
    source = select.args.get("from_")
    inner = source.this if isinstance(source, exp.From) else None
    if not isinstance(inner, exp.Subquery) or not isinstance(inner.this, exp.SetOperation):
        return None
    union = inner.this
    if inner.alias != _WRAP_ALIAS:
        raise NonCanonicalError(
            f"a derived `union all` is the wrap m-sql names {_WRAP_ALIAS!r}, got "
            f"{inner.alias or None!r}"
        )
    locked = _assert_locking_identity_join(select, dialect, facts)
    forbidden = [clause for clause in _WRAP_FORBIDDEN if select.args.get(clause)]
    if forbidden:
        raise NonCanonicalError(
            f"wrapped `union all`: the wrap moves only the result-shape tail outward, but "
            f"the outer select carries {forbidden} (m-sql)"
        )
    if not any(select.args.get(clause) for clause in _WRAP_TAIL):
        raise NonCanonicalError(
            "wrapped `union all`: the result-shape tail is the only reason to wrap, so a "
            "wrap carrying no `order by` / `limit` is a second spelling of the bare union "
            "(m-sql)"
        )
    if not locked and (select.args.get("joins") or select.args.get("locks")):
        raise NonCanonicalError(
            "wrapped `union all`: joins and locks belong only to the PostgreSQL "
            "physical-identity locking form"
        )
    if locked and select.args.get("offset"):
        raise NonCanonicalError(
            "wrapped `union all`: a locking select skips no roots, because its lock would "
            "cover the rows it skips; an offset page selects its window unlocked (m-sql)"
        )
    _assert_wrap_output(select, union, dialect, facts, locked=locked, identity_only=identity_only)
    return union


def _assert_wrap_output(
    select: exp.Select,
    union: exp.SetOperation,
    dialect: str,
    facts: WrapFacts | None,
    *,
    locked: bool,
    identity_only: bool,
) -> None:
    bounded = _assert_branch_bounds_shape(select, union, mirrored=not locked)
    if locked:
        arm = _assert_locked_projection(select, union, facts)
        _assert_locked_tail(select, arm, dialect, facts)
        return
    if facts is not None:
        _assert_branch_bounds(select, union, dialect, facts, bounded)
    if not identity_only:
        _assert_wrap_projection(select, result_names(union), facts)
    elif any(_wrap_column(cell) not in result_names(union) for cell in select.expressions):
        raise NonCanonicalError(
            "wrapped `union all`: a locking page candidate selects its identity through `u`"
        )
    _assert_wrap_tail(select, union, dialect, facts)


def assert_union_tail_wrapped(union: exp.SetOperation) -> None:
    """A ``union all`` reached outside a wrap carries no result-shape tail.

    The set operation itself has no clause tail: an ordered or limited abstract read
    wraps the whole union as the derived table ``u`` and applies the tail against that
    alias (m-sql), so a tail hung on the union is a second spelling of the wrap.
    """
    tail = [clause for clause in (*_WRAP_TAIL, "offset") if union.args.get(clause)]
    if tail:
        raise NonCanonicalError(
            f"a `union all` carrying {tail} must wrap the whole union as the derived "
            f"table `{_WRAP_ALIAS}` and apply the result-shape tail against that alias "
            f"(m-sql); the set operation itself carries no tail"
        )


def assert_union_unbounded(union: exp.SetOperation) -> None:
    """A ``union all`` that is not a wrap's source bounds none of its branches.

    Only a capped read bounds its branches, and a capped read wraps its union (m-sql),
    so a parenthesized input of any other union is a bound no read asks for or a
    second spelling of a bare branch.
    """
    if any(isinstance(node, exp.Subquery) for node in _union_inputs(union)):
        raise NonCanonicalError(
            "a `union all` no wrap caps bounds no branch, so none of its inputs is "
            "parenthesized (m-sql)"
        )
