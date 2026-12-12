"""The comparator every runner applies for the m-sql canonical SQL normalization rules.

The rules are normative and this sqlglot-based code is the shared comparator, so
where its behavior and the rules disagree the disagreement is resolved explicitly.
The rules (m-sql, ``core/spec/m-sql.md``):

1. Table-alias scheme ``t0, t1, …`` assigned in **source order** (the left-to-right
   textual order table sources first appear, reading the statement as written —
   including correlated ``EXISTS`` subquery tables, which continue the outer
   numbering and do NOT restart per subquery); columns always alias-qualified. A
   wrapped ``union all``'s branches, a locking offset page's candidate relation,
   and a locking union's lock enclosures and candidate relation are scopes of their
   own, each restarting the sequence.
   ``and`` / ``or`` chains are reassociated to a left-deep spine (they are
   associative) so a grouped predicate has one canonical shape.
2. Lowercase keywords and unquoted identifiers.
3. Whitespace collapsed to single spaces; trimmed.
4. Literal parameters rendered as ``?`` bind placeholders.
5. Deterministic clause order
   (``select … from … where … order by … limit … offset …``); an offset literal
   other than the optimizer fence's ``offset 0`` is a parameter.

The golden SQL stored in a case **must already be a fixed point**:
``normalize(sql) == sql`` for each statement's dialect text. The m-case-format
harness asserts this (layer 3), so a contributor who hand-writes non-canonical
golden SQL fails before any database is touched.

Approach. sqlglot parses the statement and re-renders it, which gives us
deterministic clause order (rule 5), single-space whitespace (rule 3), explicit
column-qualified projection, and ``?`` placeholders preserved (rule 4). We then
walk the token stream to lowercase keyword tokens and drop the alias ``AS``
keyword (rules 1–2 produce the spec's lowercase, ``AS``-free canonical form,
e.g. ``from orders t0`` rather than ``FROM orders AS t0``). Unquoted identifiers
are lowercased on the AST before rendering; quoted identifiers are left intact.
"""

from __future__ import annotations

import re
from collections.abc import Callable
from typing import Any

import sqlglot
from sqlglot import exp
from sqlglot.dialects.dialect import Dialect
from sqlglot.expressions.core import Expr, Expression
from sqlglot.parser import Parser
from sqlglot.tokenizer_core import Token, TokenType

from .sql_canonical import NonCanonicalError, page_order, sqlglot_dialect
from .sql_join_back import join_back_candidate
from .sql_locked_union import (
    candidate_relation,
    enclosed_branch,
    enclosures,
    is_candidate_reference,
    join_back_base,
    variant_match,
)
from .sql_wrapped_union import (
    assert_union_tail_wrapped,
    assert_union_unbounded,
    wrapped_union_source,
)

# Token types that carry a value / identifier and MUST keep their original case
# (identifiers are lowercased separately on the AST when unquoted).
_VALUE_TOKENS = frozenset(
    {
        TokenType.VAR,
        TokenType.IDENTIFIER,
        TokenType.STRING,
        TokenType.NATIONAL_STRING,
        TokenType.RAW_STRING,
        TokenType.NUMBER,
        TokenType.PLACEHOLDER,
        TokenType.PARAMETER,
        TokenType.COLON,
    }
)

# The alias keyword (``AS``) is dropped entirely: the canonical form writes
# ``orders t0`` and ``t0.id`` projections, never ``orders AS t0``. The one
# exception is the ``AS`` inside a ``cast(expr AS type)`` — there it is required
# syntax, not an alias — which :func:`_render_tokens` preserves (see below).
_DROP_TOKENS = frozenset({TokenType.ALIAS})

# Function names whose parenthesised body uses ``AS`` as required syntax rather
# than as an alias introducer. A ``valueObject`` numeric nested predicate lowers
# to a typed cast of the document extraction (``cast(extract as double precision)``
# on Postgres, ``cast(extract as double)`` on MariaDB — the m-dialect *typed cast
# form*), so the cast's ``AS`` MUST survive normalization even though a table /
# column alias ``AS`` is dropped. sqlglot renders both a ``::`` cast and a
# ``convert(expr, type)`` as ``CAST(expr AS type)``, so matching ``CAST`` covers
# every surface; ``CONVERT`` is matched too for defensiveness.
_CAST_FUNCTIONS = frozenset({"CAST", "CONVERT"})

# PostgreSQL's quantified comparison operator and its set-returning `unnest` are
# tokenized as keywords rather than generic function names, but their arguments
# still bind tightly (`any(cast(? as bigint[]))`, `unnest(cast(? as bigint[]), …)`).
_TIGHT_PAREN_KEYWORDS = frozenset({"ANY", "UNNEST"})

# A private spacing sentinel used by the renderer to mark a VAR token that is a
# function name (``lower(…)``). It is never a real sqlglot token type; it only
# drives the "no space before the following ``(``" spacing rule.
_FUNCTION_NAME = "function-name"

# A private spacing sentinel for the empty brackets of an array type
# (``cast(? as bigint[])``, the m-dialect *array parameter cast form*). They bind
# tight to the type name, while an array constructor or subscript keeps its spaced
# brackets (``array [ false ]``, ``) [ 1 ]``).
_ARRAY_TYPE_SUFFIX = "array-type-suffix"

# SQL keywords that sqlglot tokenizes as ``VAR`` rather than a dedicated keyword
# token. The row-locking suffix ``for SHARE OF t0`` is the case in point: sqlglot
# tokenizes ``SHARE`` and ``OF`` as ``VAR`` and its generator emits them
# uppercase, so they would otherwise slip past the keyword-lowercasing pass. m-sql
# rule 2 lowercases keywords, so these are lowercased even though they arrive as
# value tokens. (Unquoted identifiers are already lowercased on the AST and
# quoted ones tokenize as ``IDENTIFIER``, so lowercasing these VARs is safe.)
# ``NULLS`` and ``LAST`` join them for the Null Placement suffix of an ordering key
# (``order by t0.c desc nulls last``, the m-dialect seam): sqlglot tokenizes both as
# ``VAR`` while ``FIRST`` has its own token type, so without this the canonical form
# would read ``NULLS LAST`` beside a lowercase ``nulls first``.
_KEYWORD_VARS = frozenset({"SHARE", "OF", "NULLS", "LAST"})

# String-literal tokens keep their (case-sensitive) text but tokenize with the
# surrounding quotes STRIPPED; the renderer re-wraps them in single quotes so a
# canonical string literal survives normalization unchanged. A string literal
# appears in canonical m-sql only as the table-per-concrete-subtype ``family_variant``
# branch literal (``'Dog'``, ``'Cat'``, …) — every caller-supplied value is a ``?``
# bind (rule 4), so this path is exercised solely by the inheritance ``union all``
# lowering.
_STRING_TOKENS = frozenset({TokenType.STRING, TokenType.NATIONAL_STRING, TokenType.RAW_STRING})

# SQL type-name tokens whose length/precision list binds TIGHT to the type name
# (``decimal(18, 2)``, ``varchar(64)``, ``char(3)``), exactly like a function call's
# paren. They appear in canonical m-sql inside a ``cast(null as <type>)`` NULL
# placeholder in a table-per-concrete-subtype ``union all`` branch; without the
# tight-binding the renderer would insert a space (``decimal (18, 2)``) because a
# type name is neither a value token nor a VAR function name. This is sqlglot's OWN
# full type-token classification (``Parser.TYPE_TOKENS``) rather than a hand-curated
# allowlist, so ANY parametrized type a future cast introduces (for example,
# ``timestamp(6)``, ``datetime(6)``, ``numeric``, ...) renders correctly with
# no edit here. It is only consulted when the token is immediately followed by ``(``
# (a parametrized type); ``TYPE_TOKENS`` excludes clause keywords such as ``in`` /
# ``values``, so ``in (?, …)`` still renders with its space.
_SQL_TYPE_TOKENS = Parser.TYPE_TOKENS

# The identifier-quoting character per dialect (m-sql rule 2 leaves quoted
# identifiers intact). A quoted identifier — a reserved word or otherwise
# non-simple column/table name — tokenizes as a single ``IDENTIFIER`` token whose
# text has the quotes stripped; the renderer re-wraps it in the dialect's quote
# character so the canonical form keeps the quotes (``t0."order"`` on Postgres,
# ``t0.`order``` on MariaDB).
_QUOTE_CHAR = {"postgres": '"', "mariadb": "`"}

_RenderTokenType = TokenType | str


def _lowercase_unquoted_identifiers(tree: Expr) -> None:
    for node in tree.walk():
        if isinstance(node, exp.Identifier) and not node.args.get("quoted"):
            node.set("this", node.this.lower())


# The associative binary connectors m-sql reassociates to a canonical left-deep
# spine. ``and`` and ``or`` are fully associative, so a grouped predicate can be
# written right-nested (``a or (b or c)``) or left-deep (``(a or b) or c``); both
# denote the same predicate. Canonical m-sql pins the **left-deep** spine, which
# renders WITHOUT interior parentheses (``a or b or c``).
_ASSOCIATIVE_CONNECTORS = (exp.And, exp.Or)


def _flatten_connector(node: exp.Connector, kind: type[exp.Connector]) -> list[Expr]:
    """The operands of a maximal same-*kind* connector chain, in source order.

    Recursively descends through operands that are themselves *kind* connectors —
    including a *kind* connector wrapped in a redundant same-*kind* parenthesis
    (``a or (b or c)``, whose right operand is ``(...)`` over an ``or``) — and
    reassociates every non-chain operand's own subtree. A parenthesis over a
    DIFFERENT connector (``a or (b and c)``) is precedence-significant and kept.
    """
    operands: list[Expr] = []
    for child in (node.this, node.expression):
        inner = child
        while isinstance(inner, exp.Paren) and isinstance(inner.this, kind):
            inner = inner.this
        if isinstance(inner, kind):
            operands.extend(_flatten_connector(inner, kind))
        else:
            operands.append(_reassociate_connectors(child))
    return operands


def _reassociate_connectors(node: Expr) -> Expr:
    """Return *node* with every ``and`` / ``or`` chain reassociated left-deep.

    m-sql rule 1's canonical form is the left-deep spine so a grouped predicate —
    notably the table-per-concrete-subtype polymorphic semi-join's grouped ``OR``
    of one correlated ``EXISTS`` per concrete branch — has ONE canonical shape:
    ``(a or b) or c`` rendered ``a or b or c``, with branches in source order.
    Without this a contributor would have to hand-fold the chain right-nested
    (``a or (b or c)``) purely to make the tables number ``t1, t2, t3`` in source
    order — a normalizer artifact, not a semantic requirement. Reassociation is a
    no-op on an already left-deep chain and preserves precedence-significant
    parentheses over a different connector.
    """
    if isinstance(node, _ASSOCIATIVE_CONNECTORS):
        kind = type(node)
        operands = _flatten_connector(node, kind)
        result = operands[0]
        for operand in operands[1:]:
            result = kind(this=result, expression=operand)
        return result
    rebuilt = node.copy()
    for key, value in list(rebuilt.args.items()):
        if isinstance(value, Expression):
            rebuilt.set(key, _reassociate_connectors(value))
        elif isinstance(value, list):
            rebuilt.set(
                key,
                [
                    _reassociate_connectors(item) if isinstance(item, Expression) else item
                    for item in value
                ],
            )
    return rebuilt


def _render_tokens(tokens: list[Token], dialect: str) -> str:
    """Reassemble a token stream into canonical single-space-separated SQL."""
    quote_char = _QUOTE_CHAR.get(dialect, '"')
    parts: list[tuple[_RenderTokenType, str]] = []
    # Whether each currently-open paren was opened by a cast function. The `AS`
    # directly inside a `cast(… as type)` is required syntax and preserved; every
    # other alias `AS` (table / column) is dropped.
    cast_paren_stack: list[bool] = []
    for index, token in enumerate(tokens):
        if token.token_type is TokenType.L_PAREN:
            previous = tokens[index - 1] if index > 0 else None
            cast_paren_stack.append(
                previous is not None
                and previous.token_type is TokenType.VAR
                and previous.text.upper() in _CAST_FUNCTIONS
            )
        elif token.token_type is TokenType.R_PAREN and cast_paren_stack:
            cast_paren_stack.pop()
        if token.token_type in _DROP_TOKENS:
            # Keep the `AS` when the innermost open paren is a cast's, and the one a
            # `with p as (…)` declaration requires; drop it (an alias introducer)
            # everywhere else.
            declares = (
                index >= 2
                and tokens[index - 2].token_type is TokenType.WITH
                and index + 1 < len(tokens)
                and tokens[index + 1].token_type is TokenType.L_PAREN
            )
            if not (cast_paren_stack and cast_paren_stack[-1]) and not declares:
                continue
        text = token.text
        # A quoted identifier (reserved word / non-simple name) tokenizes to an
        # IDENTIFIER whose text has the quotes stripped and any doubled quote
        # character undoubled; re-wrap it in the dialect's quote character,
        # doubling an embedded one again, so the canonical form preserves the
        # quoting. IDENTIFIER is a value token, so its case is left intact below.
        if token.token_type is TokenType.IDENTIFIER:
            text = quote_char + text.replace(quote_char, quote_char * 2) + quote_char
        # A string literal tokenizes with its surrounding quotes stripped; re-wrap
        # it in single quotes (doubling any embedded quote) so the canonical form
        # keeps the literal. STRING is a value token, so its case is left intact.
        elif token.token_type in _STRING_TOKENS:
            text = "'" + text.replace("'", "''") + "'"
        following_is_paren = (
            index + 1 < len(tokens) and tokens[index + 1].token_type is TokenType.L_PAREN
        )
        # A VAR immediately followed by ``(`` is a function name (``lower(…)``),
        # not a table/column identifier. sqlglot renders function names in
        # uppercase (``LOWER``); m-sql rule 2 lowercases unquoted identifiers, so we
        # lowercase the function name and render it tight against its paren.
        is_function_name = following_is_paren and (
            token.token_type is TokenType.VAR or text.upper() in _TIGHT_PAREN_KEYWORDS
        )
        # A quoted table name before its insert column list binds tight to it,
        # exactly as an unquoted one does (m-sql: no space before the column list).
        is_quoted_before_paren = following_is_paren and token.token_type is TokenType.IDENTIFIER
        # A parametrized type name (``decimal(18, 2)``) inside a NULL-placeholder
        # cast binds its length list tight to the type, exactly like a function
        # name; it is not a value token, so it is already lowercased below.
        is_paren_type = token.token_type in _SQL_TYPE_TOKENS and following_is_paren
        # A lock-clause keyword sqlglot tokenized as VAR (``SHARE``/``OF``) must
        # be lowercased like any other keyword (m-sql rule 2), not preserved.
        is_keyword_var = token.token_type is TokenType.VAR and text.upper() in _KEYWORD_VARS
        if token.token_type not in _VALUE_TOKENS or is_function_name or is_keyword_var:
            text = text.lower()
        token_type: _RenderTokenType = (
            _FUNCTION_NAME
            if (is_function_name or is_paren_type or is_quoted_before_paren)
            else token.token_type
        )
        if _array_type_suffix(tokens, index):
            token_type = _ARRAY_TYPE_SUFFIX
        parts.append((token_type, text))
    return _join_rendered(parts)


def _array_type_suffix(tokens: list[Token], index: int) -> bool:
    """Whether ``tokens[index]`` is a bracket of an empty ``[]`` after a type name."""
    token_type = tokens[index].token_type
    if token_type is TokenType.L_BRACKET:
        return (
            0 < index < len(tokens) - 1
            and tokens[index - 1].token_type in _SQL_TYPE_TOKENS
            and tokens[index + 1].token_type is TokenType.R_BRACKET
        )
    return token_type is TokenType.R_BRACKET and index > 0 and _array_type_suffix(tokens, index - 1)


def _join_rendered(parts: list[tuple[_RenderTokenType, str]]) -> str:
    """Join rendered tokens with spaces, but keep punctuation tight (no space
    before ``,`` ``.`` ``)`` and no space after ``(`` ``.`` and a function name)."""
    out: list[str] = []
    no_space_before: set[_RenderTokenType] = {
        TokenType.COMMA,
        TokenType.DOT,
        TokenType.R_PAREN,
        _ARRAY_TYPE_SUFFIX,
    }
    no_space_after: set[_RenderTokenType] = {TokenType.L_PAREN, TokenType.DOT, _FUNCTION_NAME}
    prev_type: _RenderTokenType | None = None
    for token_type, text in parts:
        if out and token_type not in no_space_before and prev_type not in no_space_after:
            out.append(" ")
        out.append(text)
        prev_type = token_type
    return "".join(out).strip()


def _inline_parameter_literal(tree: Expr) -> Expr | None:
    """The first literal used as a *parameter* (which must therefore be a ``?``
    bind), or ``None``. A literal compared against a column, listed in an
    ``in`` / ``between`` against a column, used as a row ``limit``, or placed in
    an ``INSERT ... VALUES`` tuple or among the column arrays an
    ``INSERT ... SELECT * FROM unnest(…)`` reads apart is a parameter. Structural
    constants — the ``1 = 0`` none-identity and the ``select 1`` EXISTS probe —
    are not parameters and are left alone."""

    for kind, is_parameter in _PARAMETER_LITERAL_RULES:
        found = next((node for node in tree.find_all(kind) if is_parameter(node)), None)
        if found is not None:
            return found
    if isinstance(tree, exp.Insert):
        values = tree.args.get("expression")
        if isinstance(values, exp.Values):
            return next(values.find_all(exp.Literal), None)
        if isinstance(values, exp.Select):
            return next(
                (
                    literal
                    for unnest in values.find_all(exp.Unnest)
                    for literal in unnest.find_all(exp.Literal)
                    if literal.find_ancestor(exp.DataType) is None
                ),
                None,
            )
    return None


def _column_against_literal(a: Expr, b: Expr) -> bool:
    return isinstance(a, exp.Column) and isinstance(b, exp.Literal)


def _compared_parameter(node: exp.Binary) -> bool:
    if variant_match(node) is not None and node.find_ancestor(exp.Join) is not None:
        # A join-back branch matches its candidates to the variant spelling it projects
        # (m-sql *Locking union read*), a constant of the branch rather than a parameter.
        return False
    return _column_against_literal(node.left, node.right) or _column_against_literal(
        node.right, node.left
    )


def _listed_parameter(node: exp.In) -> bool:
    return isinstance(node.this, exp.Column) and any(
        isinstance(value, exp.Literal) for value in node.expressions
    )


def _bound_parameter(node: exp.Between) -> bool:
    return isinstance(node.this, exp.Column) and any(
        isinstance(node.args.get(bound), exp.Literal) for bound in ("low", "high")
    )


def _limit_parameter(node: exp.Limit) -> bool:
    return isinstance(node.expression, exp.Literal)


def _offset_parameter(node: exp.Offset) -> bool:
    literal = node.expression
    return isinstance(literal, exp.Literal) and not _optimizer_fence(node)


def _optimizer_fence(offset: exp.Offset) -> bool:
    """PostgreSQL's tag-filtered, derived Table barrier has the sole literal offset."""
    select = offset.parent
    return (
        offset.expression == exp.Literal.number(0)
        and isinstance(select, exp.Select)
        and isinstance(select.parent, exp.Subquery)
        and select.expressions == [exp.Star()]
        and isinstance(select.args.get("from_"), exp.From)
        and isinstance(select.args["from_"].this, exp.Table)
        and not any(select.args.get(clause) for clause in ("order", "limit", "locks"))
    )


# Each node kind whose literal operand is a parameter, searched kind by kind in
# this order.
_PARAMETER_LITERAL_RULES: tuple[tuple[type[Expr], Callable[[Any], bool]], ...] = (
    (exp.Binary, _compared_parameter),
    (exp.In, _listed_parameter),
    (exp.Between, _bound_parameter),
    (exp.Limit, _limit_parameter),
    (exp.Offset, _offset_parameter),
)


def is_union_all(node: exp.SetOperation) -> bool:
    """True iff *node* is a canonical ``union all`` set operation (m-sql).

    In sqlglot ``union all`` parses to ``exp.Union(distinct=False)``; a plain
    ``union`` is ``exp.Union(distinct=True)`` — which silently **de-duplicates** rows
    and so changes the read's semantics — and ``intersect`` / ``except`` are their own
    ``SetOperation`` subclasses (``exp.Intersect`` / ``exp.Except``, both
    ``distinct=True``). The ONLY canonical m-sql set operation is ``union all`` (the
    table-per-concrete-subtype abstract-read lowering); every other set operation is
    non-canonical. Used by the normalizer (below) and re-exported for the TPCS read
    oracle's branch walk so both surfaces enforce the same rule.
    """
    return isinstance(node, exp.Union) and not node.args.get("distinct")


def _canonical_select_scopes(
    tree: Expr, dialect: str, *, page_candidate: bool = False, declaring: bool = True
) -> list[tuple[exp.Select, tuple[Expr, ...]]]:
    """The independent SELECT scopes rule 1 applies to, in first-appearance order.

    A plain read is one scope (itself). A ``union all`` is lowered by the
    table-per-concrete-subtype inheritance strategy as N independent branches, so
    rule 1's alias scheme (``t0, t1, …``) restarts PER BRANCH — each branch is scored
    on its own tables/columns, and branch order is preserved by the left-to-right leaf
    walk. An ordered or limited such read wraps the union in a derived table, which
    adds the outer select as a table-less scope of its own and leaves every branch
    scope unchanged. A set operation that is NOT ``union all`` (a plain de-duplicating
    ``union``, or ``intersect`` / ``except``) is non-canonical and rejected — it never
    appears in canonical m-sql. DML (Insert / Update / Delete) is not a SELECT and
    keeps its own canonical shape, so it contributes no scope.

    A locking union's lock enclosure holds its branch as a scope of its own, and a
    capped locking union declares its candidate relation ``p`` as one more, which the
    statement's other scopes own nothing of.
    """
    declared = candidate_relation(tree) if declaring else None
    if declared is not None:
        return [
            *_canonical_select_scopes(declared, dialect, page_candidate=True),
            *(
                (select, (*nested, declared))
                for select, nested in _canonical_select_scopes(tree, dialect, declaring=False)
            ),
        ]
    if isinstance(tree, exp.Select):
        branch = enclosed_branch(tree)
        if branch is not None:
            join_back_base(branch)
            return [(tree, (branch,)), *_canonical_select_scopes(branch, dialect)]
        wrapped = wrapped_union_source(tree, dialect, identity_only=page_candidate)
        if wrapped is not None:
            return [(tree, (wrapped,)), *_union_scopes(wrapped, dialect, wrapped=True)]
        candidate = join_back_candidate(tree, dialect)
        if candidate is not None:
            return [
                (tree, (candidate,)),
                *_canonical_select_scopes(candidate, dialect, page_candidate=True),
            ]
        offset = tree.args.get("offset")
        if isinstance(offset, exp.Offset) and isinstance(offset.expression, exp.Placeholder):
            page_order(tree)
        return [(tree, ())]
    if isinstance(tree, exp.SetOperation):
        return _union_scopes(tree, dialect)
    return []


def _union_scopes(
    tree: exp.SetOperation, dialect: str, *, wrapped: bool = False
) -> list[tuple[exp.Select, tuple[Expr, ...]]]:
    """Each branch of a ``union all`` as a scope of its own, in branch order.

    A *wrapped* union's bounded branch is parenthesized, and its select is the scope;
    any other union bounds no branch.
    """
    if not is_union_all(tree):
        raise NonCanonicalError(
            f"set operation {tree.key!r} is not `union all`; the only canonical "
            f"m-sql set operation is `union all` (the table-per-concrete-subtype "
            f"abstract-read lowering) — a plain `union` de-duplicates rows and "
            f"`intersect` / `except` are not emitted"
        )
    assert_union_tail_wrapped(tree)
    if not isinstance(tree.parent, exp.SetOperation):
        enclosures(tree)
        if not wrapped:
            assert_union_unbounded(tree)
    scopes: list[tuple[exp.Select, tuple[Expr, ...]]] = []
    for side in (tree.this, tree.expression):
        if isinstance(side, exp.SetOperation):
            scopes.extend(_union_scopes(side, dialect, wrapped=wrapped))
        elif isinstance(side, exp.Subquery):
            scopes.extend(_canonical_select_scopes(side.this, dialect))
        else:
            scopes.extend(_canonical_select_scopes(side, dialect))
    return scopes


def _assert_select_canonical(select: exp.Select, scope: tuple[Expr, ...]) -> None:
    """Enforce m-sql rule 1 over one SELECT scope (a read or one union branch).

    Aliases must be ``t0, t1, …`` in **source order** — the left-to-right textual
    order the table sources first appear reading the statement as written. This is
    a single global sequence over the whole SELECT scope: a correlated ``EXISTS``
    subquery's tables continue the outer numbering rather than restarting, and
    sibling subqueries do NOT reset (``t0`` outer, ``t1`` first subquery table,
    ``t2`` the next — whether nested inside ``t1`` or a following sibling). Source
    order is the DFS pre-order (``bfs=False``) walk, which visits table sources in
    the order they are written; the default ``find_all`` walk is breadth-first and
    would mis-order the branches of a flat grouped ``OR`` (``a or b or c`` parses
    left-deep, so its shallowest branch sits at the top of the tree), which is
    exactly the false negative that used to force such a chain to be hand-folded
    right-nested.
    """
    # A wrapped `union all`, a join-back candidate relation, a lock enclosure's branch,
    # and a locking union's candidate relation are scored as scopes of their own, so the
    # outer select owns nothing inside them.
    nested = {
        id(node)
        for inner in scope
        for node in (*inner.find_all(exp.Table), *inner.find_all(exp.Column))
    }
    # A row-lock suffix (`for share of t0`) references an existing alias and
    # sqlglot models that reference as its own Table node; it is not a FROM
    # source, so exclude it from the alias sequence.
    aliases = [
        table.alias
        for table in select.find_all(exp.Table, bfs=False)
        if table.find_ancestor(exp.Lock) is None
        and id(table) not in nested
        and not is_candidate_reference(table, select)
    ]
    expected = [f"t{index}" for index in range(len(aliases))]
    if aliases != expected:
        raise NonCanonicalError(
            f"read table aliases must be {expected} in source order (m-sql rule 1), got {aliases}"
        )
    for column in select.find_all(exp.Column):
        if id(column) in nested:
            continue
        if not column.table:
            raise NonCanonicalError(f"column {column.name!r} is not alias-qualified (m-sql rule 1)")


def _assert_canonical(tree: Expr, dialect: str) -> None:
    """Enforce the m-sql canonical rules that re-rendering cannot. Parameters must
    be ``?`` binds (rule 4) in every statement; and for *read* (``SELECT``)
    statements — including each branch of a ``union all`` — the alias scheme is
    ``t0, t1, …`` in first-appearance order with every column alias-qualified
    (rule 1). DML keeps its own canonical shape (an unaliased target table and bare
    columns), so rule 1 is not applied to it."""
    literal = _inline_parameter_literal(tree)
    if literal is not None:
        raise NonCanonicalError(
            f"inline literal where a ? bind is required (m-sql rule 4): {literal.sql()!r}"
        )
    for select, scope in _canonical_select_scopes(tree, dialect):
        _assert_select_canonical(select, scope)


# MariaDB's shared-row-lock suffix (m-dialect). sqlglot's ``mysql`` dialect parses both
# ``lock in share mode`` and ``for share`` into the same ``exp.Lock(update=False)``
# node and *renders* it as ``for share`` — losing MariaDB's spelling (MariaDB has
# no ``for share``; MDEV-17514). So for MariaDB we strip sqlglot's lock from the
# AST and append the canonical MariaDB suffix ourselves. The form is unaliased
# (``lock in share mode``, never ``of t0``), unlike Postgres' ``for share of t0``
# — exactly the read-lock divergence exercised through the seam.
_MARIADB_READ_LOCK = "lock in share mode"
_ENCLOSED_SHARE_LOCK = re.compile(r" FOR SHARE(?=\))")


def detach_read_lock(tree: Expr, dialect: str) -> str:
    """Pop a non-update ``exp.Lock`` for MariaDB, returning the canonical suffix.

    Returns ``""`` (and leaves the tree untouched) for any other dialect or when
    there is no shared lock. For MariaDB a shared lock is removed from the AST so
    sqlglot does not re-render it as ``for share``; the caller appends the
    returned ``lock in share mode`` suffix after normalizing the rest.
    """
    if dialect != "mariadb":
        return ""
    locks = tree.args.get("locks")
    if not locks:
        return ""
    if any(lock.args.get("update") for lock in locks):
        # An exclusive lock (``for update``) is a different decision point not
        # exercised here; leave it for sqlglot to render rather than guess.
        return ""
    tree.set("locks", None)
    return f" {_MARIADB_READ_LOCK}"


def normalize(sql: str, dialect: str = "postgres") -> str:
    """Normalize *sql* into the m-sql canonical form for *dialect*.

    Raises :class:`NonCanonicalError` for the structural rules re-rendering
    cannot express (rule 1 read aliases / column qualification; rule 4 bind
    placeholders); the textual rules (2, 3, 5) are produced by re-rendering.

    A *dialect* the m-dialect seam knows but sqlglot does not (``mariadb`` → sqlglot
    ``mysql``) is mapped through :func:`sqlglot_dialect`; the MariaDB shared-row
    lock suffix is rendered by the seam rather than sqlglot (see
    :func:`detach_read_lock`).
    """
    engine = sqlglot_dialect(dialect)
    tree = sqlglot.parse_one(sql, read=engine)
    tree = _reassociate_connectors(tree)
    _assert_canonical(tree, dialect)
    lock_suffix = detach_read_lock(tree, dialect)
    _lowercase_unquoted_identifiers(tree)
    rendered = tree.sql(dialect=engine, normalize=True, pretty=False)
    if dialect == "mariadb":
        # A lock enclosure's branch keeps its lock inside the statement, where sqlglot
        # renders MariaDB's spelling as `for share` too (see `detach_read_lock`).
        rendered = _ENCLOSED_SHARE_LOCK.sub(" " + _MARIADB_READ_LOCK, rendered)
    # Tokenize through the dialect (not the base Tokenizer) so a quoted identifier
    # — double-quoted on Postgres, backtick-quoted on MariaDB/MySQL — tokenizes as
    # a single IDENTIFIER token the renderer can re-quote, rather than being
    # stripped (Postgres) or split around the backticks (MySQL).
    tokens = Dialect.get_or_raise(engine).tokenize(rendered)
    return _render_tokens(tokens, dialect) + lock_suffix


def is_canonical(sql: str, dialect: str = "postgres") -> bool:
    """True iff *sql* is already a fixed point of normalization for *dialect*."""
    try:
        return normalize(sql, dialect) == sql
    except NonCanonicalError:
        return False
