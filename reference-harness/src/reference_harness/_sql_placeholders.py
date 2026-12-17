"""Parse positional-bind SQL with stable indexed placeholder identities."""

from __future__ import annotations

import re
from collections.abc import Iterator

import sqlglot
from sqlglot import exp
from sqlglot.expressions.core import Expr
from sqlglot.tokenizer_core import TokenType

from .sql_canonical import sqlglot_dialect

_PLACEHOLDER_PREFIX = "__parallax_bind_"

_ARRAY_CALL = re.compile(r"\b(?:any|unnest)\s*\(|\[\]\s*\)", flags=re.IGNORECASE)


def array_bind_indices(statement: str) -> frozenset[int]:
    """The PostgreSQL binds compared through ANY, read apart by UNNEST, or cast
    to an array type, as the keys a document mutation removes are."""
    if not _ARRAY_CALL.search(statement):
        return frozenset()
    tree = parse_indexed_statement(statement, "postgres")
    if tree is None:
        return frozenset()
    arguments = [call.this for call in tree.find_all(exp.Any)]
    arguments.extend(arg for call in tree.find_all(exp.Unnest) for arg in call.expressions)
    arguments.extend(
        cast for cast in tree.find_all(exp.Cast) if cast.to.is_type(exp.DataType.Type.ARRAY)
    )
    return frozenset(
        index for argument in arguments if (index := bound_placeholder_index(argument)) is not None
    )


def bound_placeholder_index(expression: Expr) -> int | None:
    """The index of the one placeholder *expression* binds, seen through casts
    and parentheses alone."""
    placeholders = tuple(expression.find_all(exp.Placeholder))
    if isinstance(expression, exp.Placeholder):
        placeholders = (expression,)
    if len(placeholders) != 1 or not transparent_placeholder(expression, placeholders[0]):
        return None
    return placeholder_index(placeholders[0])


def transparent_placeholder(expression: Expr, placeholder: exp.Placeholder) -> bool:
    """Whether *expression* is *placeholder* wrapped in casts and parentheses alone."""
    current: Expr = placeholder
    while current is not expression:
        parent = current.parent
        if parent is None or not isinstance(parent, (exp.Cast, exp.Paren)):
            return False
        current = parent
    return True


def parse_indexed_statement(statement: str, dialect: str) -> Expr | None:
    try:
        return sqlglot.parse_one(
            _indexed_placeholders(statement, dialect),
            read=sqlglot_dialect(dialect),
        )
    except sqlglot.ParseError, sqlglot.TokenError:
        return None


def placeholder_index(placeholder: exp.Placeholder) -> int | None:
    name = placeholder.this
    if not isinstance(name, str) or not name.startswith(_PLACEHOLDER_PREFIX):
        return None
    try:
        return int(name.removeprefix(_PLACEHOLDER_PREFIX))
    except ValueError:
        return None


def _sql_parts(statement: str, dialect: str) -> Iterator[str]:
    """Verbatim SQL spans separated by positional bind tokens."""
    start = 0
    for token in sqlglot.tokenize(statement, read=sqlglot_dialect(dialect)):
        if token.token_type == TokenType.PLACEHOLDER and token.text == "?":
            yield statement[start : token.start]
            start = token.end + 1
    yield statement[start:]


def placeholder_count(statement: str, dialect: str) -> int:
    return sum(1 for _ in _sql_parts(statement, dialect)) - 1


def bound_driver_sql(statement: str, dialect: str) -> str:
    """Only a driver call with parameters interprets percent formatting."""
    return "%s".join(part.replace("%", "%%") for part in _sql_parts(statement, dialect))


def _indexed_placeholders(statement: str, dialect: str) -> str:
    parts = _sql_parts(statement, dialect)
    result = [next(parts)]
    for index, part in enumerate(parts):
        result.extend((f":{_PLACEHOLDER_PREFIX}{index}", part))
    return "".join(result)
