"""The vocabulary every m-sql canonicality check shares.

Which sqlglot dialect parses a parallax dialect, how a Postgres document
extraction reads once parsed, and the refusal a statement that is not in m-sql
canonical form raises. Held apart from the checks themselves so the
normalizer (``sql_normalize``) and the wrapped-union verifier (``sql_wrapped_union``)
speak the same refusal without either depending on the other.
"""

from __future__ import annotations

from dataclasses import dataclass

from sqlglot import exp
from sqlglot.expressions.core import Expr

# Map a parallax dialect identifier to the sqlglot dialect that parses/renders it.
# ``mariadb`` has no dedicated sqlglot dialect; MariaDB is MySQL-protocol-compatible
# and sqlglot's ``mysql`` dialect parses + renders the SQL we need, so the MariaDB
# normalization pass runs through ``mysql``. Any dialect not listed here is passed to
# sqlglot verbatim (``postgres`` is its own sqlglot dialect).
_SQLGLOT_DIALECT = {"mariadb": "mysql"}


def sqlglot_dialect(dialect: str) -> str:
    """The sqlglot dialect that parses/renders the parallax *dialect*.

    ``mariadb`` maps to sqlglot's ``mysql`` (MariaDB is MySQL-protocol-compatible
    and sqlglot has no dedicated MariaDB dialect); every other dialect is its own
    sqlglot dialect and passes through. Used by both the normalizer and the static
    SQL lint so a statement entry's ``sql.mariadb`` text is parsed under the right dialect.
    """
    return _SQLGLOT_DIALECT.get(dialect, dialect)


class NonCanonicalError(ValueError):
    """*sql* violates an m-sql canonical rule enforced structurally rather than by
    re-rendering: the read alias scheme + column qualification (rule 1), ``?`` bind
    placeholders for parameters (rule 4), and the shape of the derived table an
    ordered or limited abstract read wraps its ``union all`` as.

    Lowercasing and re-spacing alone do not catch these, so without this check
    ``normalize`` would return a lowercase-but-non-canonical statement unchanged
    and ``is_canonical`` / ``sql_lint`` would wrongly accept it as a fixture.
    """


def page_order(select: exp.Select) -> exp.Order:
    order = select.args.get("order")
    if not isinstance(order, exp.Order) or not order.expressions:
        raise NonCanonicalError("an offset page must order by its Continuation Order (m-sql)")
    return order


@dataclass(frozen=True, slots=True)
class DocumentExtraction:
    """One Postgres document extraction: the expression it reads, its literal path,
    and whether it reads the last segment as text (``->>``) or as a document (``->``).
    """

    source: Expr
    path: tuple[str, ...]
    text: bool


def postgres_document_extraction(node: Expr | None) -> DocumentExtraction | None:
    """*node* as m-dialect's Postgres nested extraction form, else ``None``.

    The form reaches every segment but the last with ``->`` and the last with ``->>``
    for text or ``->`` for a document, each segment one string literal. sqlglot parses
    each operator into a node over a one-key JSON path, so a chain carrying ``->>``
    before its last segment, a bound or non-key path, or anything but one key per
    operator is not the form.
    """
    if not isinstance(node, (exp.JSONExtract, exp.JSONExtractScalar)):
        return None
    text = isinstance(node, exp.JSONExtractScalar)
    segments: list[str] = []
    current: Expr = node
    while isinstance(current, (exp.JSONExtract, exp.JSONExtractScalar)):
        if segments and isinstance(current, exp.JSONExtractScalar):
            return None
        path = current.expression
        keys = path.expressions if isinstance(path, exp.JSONPath) else []
        if (
            len(keys) != 2
            or not isinstance(keys[0], exp.JSONPathRoot)
            or not isinstance(keys[1], exp.JSONPathKey)
            or not isinstance(keys[1].this, str)
        ):
            return None
        segments.append(keys[1].this)
        current = current.this
    return DocumentExtraction(current, tuple(reversed(segments)), text)
