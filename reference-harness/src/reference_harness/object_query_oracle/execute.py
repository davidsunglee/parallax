"""Running an accepted read's statements, and reading the shape of the SQL it ran.

Three things belong together here because they are all about the golden statement
itself rather than about what its rows mean:

* **Execution.** The golden statement and the independent ``referenceSql`` oracle
  both run through the executor the caller supplied — the same one, so a read
  through a held session compares against state that session can see.
* **Statement shape.** An abstract read's projection and a ``union all``'s
  branches are both read off the golden text, so a zero-row read still witnesses
  a dropped column or a mis-lowered partition.
* **Temporal Selection.** A read's ``temporal`` clause decides which binds its
  statements must carry, so the derivation sits beside the execution it constrains
  rather than in a module of its own.
"""

from __future__ import annotations

from collections.abc import Mapping, Sequence
from dataclasses import dataclass
from typing import Any

import sqlglot
from sqlglot import exp

from .. import portable_literal
from ..case import Case, Entity
from ..case_assertions import CaseFailure, scalars_equal
from ..sql_canonical import sqlglot_dialect
from ..sql_locked_union import enclosed_branch
from ..sql_normalize import is_union_all
from .executor import ReadExecutor

# --- statement shape --------------------------------------------------------


def projection_expr(projection: Any) -> Any:
    """The underlying expression of a (possibly aliased) projection."""
    return projection.this if isinstance(projection, exp.Alias) else projection


def string_literal_value(projection: Any) -> str | None:
    """The string value of a (possibly aliased) string-literal projection, else None."""
    node = projection_expr(projection)
    if isinstance(node, exp.Literal) and node.is_string:
        return node.this
    return None


def union_branch_selects(tree: Any) -> list[Any]:
    """The leaf SELECT branches of a (possibly nested) `union all`, in order.

    A plain SELECT is a single branch; a `SetOperation` yields its arms left to
    right (``A union all B union all C`` nests left, so the walk restores authored
    branch order). A bounded branch is parenthesized, so its select is the one its
    parentheses hold, and a locking union's branch is the select its lock enclosure
    holds (m-sql *Ordered or limited abstract read*, *Locking union read*). Callers
    assert `union all`-only separately (:func:`assert_union_all_only`).
    """
    if isinstance(tree, exp.Subquery) and isinstance(tree.parent, exp.SetOperation):
        return union_branch_selects(tree.this)
    if isinstance(tree, exp.Select):
        return [enclosed_branch(tree) or tree]
    if isinstance(tree, exp.SetOperation):
        return union_branch_selects(tree.this) + union_branch_selects(tree.expression)
    return []


def key_membership(select: Any, key_column: str, form: type[Any]) -> Any | None:
    """A child level's key term, or ``None`` when *select* does not lead with one.

    m-sql places the key membership first in a level's `where`, so the term is the
    leftmost conjunct, and it counts only as a *form* comparison of *key_column*.
    """
    where = select.args.get("where")
    term: Any = where.this if where is not None else None
    while isinstance(term, exp.And):
        term = term.this
    keyed = (
        isinstance(term, form)
        and isinstance(term.this, exp.Column)
        and term.this.name == key_column
    )
    return term if keyed else None


def assert_lists_every_key(subject: str, membership: Any, key_count: int, dialect: str) -> None:
    """Assert an expanded membership list is one placeholder per gathered key (m-sql).

    A bind count cannot show this, since a placeholder outside the list still consumes
    a key's bind, so the list itself is what is graded.
    """
    keys = membership.expressions
    if len(keys) != key_count or not all(isinstance(key, exp.Placeholder) for key in keys):
        raise CaseFailure(
            f"{subject} does not compare its {key_count} gathered key(s) through its "
            f"membership list, which reads {membership.sql(dialect=sqlglot_dialect(dialect))!r}. "
            f"A child level renders one placeholder per key (m-sql)."
        )


def _select_branches(tree: Any) -> list[Any]:
    """Every SELECT a statement projects through: a union's arms, else the one SELECT."""
    branches = union_branch_selects(tree)
    if branches:
        return branches
    select = tree if isinstance(tree, exp.Select) else tree.find(exp.Select)
    return [] if select is None else [select]


def assert_union_all_only(case: Case, tree: Any) -> None:
    """Reject any set operation in *tree* that is not a canonical `union all` (m-sql).

    The abstract-read lowering is `union all` — a plain `union` silently
    de-duplicates rows (changing the read's semantics) and `intersect` / `except` are
    never emitted. sqlglot parses all of these into `exp.SetOperation`, so a branch
    walk would happily accept them; this guard makes the oracle reject a golden that
    used the wrong set operation, mirroring the normalizer's canonicality gate.
    """
    for setop in tree.find_all(exp.SetOperation):
        if not is_union_all(setop):
            raise CaseFailure(
                f"{case.path.name}: table-per-concrete-subtype abstract read uses set "
                f"operation {setop.key!r}, not `union all`; only `union all` is a "
                f"canonical TPCS lowering (a plain `union` de-duplicates rows; m-sql)."
            )


def golden_projection_columns(case: Case) -> set[str]:
    """The OUTPUT column names the case's (single) golden SELECT projects.

    Parses the golden ``select`` with sqlglot and returns each projection's output
    name — a plain ``t0.col`` projects ``col`` (the table alias is dropped), matching
    the DB result-key semantics. This reads the projection SHAPE from the SQL text,
    not a sample row, so the abstract-read projection check that consumes it is
    row-count-INDEPENDENT (a zero-row read still witnesses a dropped column).

    Postgres is parsed when present (the abstract-read goldens author it), else the
    first declared golden dialect. A ``*`` or a function-wrapped / literal projection
    contributes no static column name, so it is skipped: canonical m-sql golden SQL
    always projects explicit, qualified columns, so this only trims degenerate shapes.
    """
    dialects = case.golden_dialects
    dialect = "postgres" if "postgres" in dialects else next(iter(dialects), None)
    if dialect is None:
        return set()
    statements = case.golden_statements(dialect)
    if not statements:
        return set()
    tree = sqlglot.parse_one(statements[0], read=sqlglot_dialect(dialect))
    branches = _select_branches(tree)
    if not branches:
        return set()
    return {
        name
        for projection in branches[0].expressions
        if (name := projection.output_name) and name != "*"
    }


# --- execution --------------------------------------------------------------


def query_rows(
    case: Case, reader: ReadExecutor, sql: str, binds: Sequence[Any]
) -> list[dict[str, Any]]:
    """Run one golden statement and return its rows.

    A `bytes` cell is the dialect's hexadecimal spelling, in either case
    (`m-dialect` *Bytes cell*), and a case states the octets it spells as canonical
    Wire, so a cell the statement spells uppercase is folded to that case here and
    the authored value stays strict.
    """
    tree = sqlglot.parse_one(sql, read=sqlglot_dialect(reader.dialect))
    uppercase_cells = _uppercase_hex_cell_keys(tree)
    rows = reader.query(sql, binds) if binds else reader.query(sql)
    if not uppercase_cells:
        return rows
    return [
        {
            key: value.lower() if key in uppercase_cells and isinstance(value, str) else value
            for key, value in row.items()
        }
        for row in rows
    ]


def _uppercase_hex_cell_keys(tree: Any) -> frozenset[str]:
    """The result keys *tree* projects through MariaDB's `hex`, in any branch.

    A wrapped `union all` publishes its arms' cells under the alias they carry, so a
    nested projection names the result key too. Postgres's `encode` spells the case a
    case states already.
    """
    return frozenset(
        projection.alias
        for projection in tree.find_all(exp.Alias)
        if isinstance(projection.this, exp.Hex)
    )


def reference_rows(reader: ReadExecutor, sql: str) -> list[dict[str, Any]]:
    """Run the independent ``then.referenceSql`` oracle verbatim.

    On the SAME executor as the golden read it grades, never a fresh connection:
    a read taken through a held session must compare against the state that
    session sees, or an uncommitted write in the group would leave the two
    observations answering different questions. Nothing is aliased — the naive
    oracle is executed exactly as authored.
    """
    return reader.query(sql)


def project_like(
    rows: Sequence[dict[str, Any]], template_rows: Sequence[dict[str, Any]]
) -> list[dict[str, Any]]:
    """Keep only the columns that appear in the comparison's template rows.

    A heterogeneous document read carries each variant's own members, so every
    template row contributes its columns. An empty template leaves the rows
    intact.
    """
    if not rows or not template_rows:
        return list(rows)
    keep = {key for template in template_rows for key in template}
    return [{key: value for key, value in row.items() if key in keep} for row in rows]


# --- Temporal Selection -----------------------------------------------------

# Canonical as-of dimension order: Valid Time precedes Transaction Time in both the
# golden SQL clause order and the bind order (m-temporal-write bitemporal table;
# case m-temporal-read-015).
_CANONICAL_AXIS_ORDER: tuple[str, ...] = ("valid-time", "transaction-time")


@dataclass(frozen=True, slots=True)
class _AsOfSelection:
    coordinate: str


@dataclass(frozen=True, slots=True)
class _AsOfRangeSelection:
    start: str
    end: str


@dataclass(frozen=True, slots=True)
class _HistorySelection:
    pass


_TemporalSelection = _AsOfSelection | _AsOfRangeSelection | _HistorySelection


def query_temporal_selections(query: Any) -> dict[str, _TemporalSelection]:
    """One Object Query's Temporal Selection clause, keyed by dimension."""
    temporal = query.get("temporal") if isinstance(query, dict) else None
    if not isinstance(temporal, dict):
        return {}
    selections: dict[str, _TemporalSelection] = {}
    for dimension, selection in temporal.items():
        if not isinstance(selection, dict) or len(selection) != 1:
            continue
        tag = next(iter(selection))
        body = selection[tag]
        if tag == "asOf" and isinstance(body, str):
            selections[dimension] = _AsOfSelection(body)
        elif tag == "asOfRange" and isinstance(body, dict):
            start = body.get("start")
            end = body.get("end")
            if isinstance(start, str) and isinstance(end, str):
                selections[dimension] = _AsOfRangeSelection(start, end)
        elif tag == "history":
            selections[dimension] = _HistorySelection()
    return selections


def scans_an_axis(query: dict[str, Any]) -> bool:
    """Whether *query* is a milestone-set read — one root per milestone."""
    return any(
        isinstance(selection, _HistorySelection | _AsOfRangeSelection)
        for selection in query_temporal_selections(query).values()
    )


def root_asof_pins(query: dict[str, Any]) -> dict[str, str]:
    """Map ``{dimension: coordinate}`` from the read's own ``asOf`` selections.

    A dimension absent here defaults to the child's own ``latest`` value at
    propagation time, and a SCANNED dimension (``history`` / ``asOfRange``) pins
    nothing: it selects a milestone set rather than a coordinate. Empty when the
    root is unpinned.
    """
    return {
        dimension: selection.coordinate
        for dimension, selection in query_temporal_selections(query).items()
        if isinstance(selection, _AsOfSelection)
    }


def expected_pin_suffix(child_entity: Entity, pins: Mapping[str, str]) -> list[Any]:
    """The as-of binds a temporal child level MUST carry, after its IN-list.

    Per dimension, in canonical order (Valid Time, then Transaction Time): the
    propagated value is the root pin for that dimension, or the child's own
    ``default`` (``latest``) when the root did not pin it. ``latest`` lowers to the
    single equality bind (the axis's ``infinity``); a finite instant lowers to the
    half-open range's two binds ``[D, D]``. A non-temporal child yields ``[]``.
    """
    by_axis = {axis["dimension"]: axis for axis in child_entity.temporal_runtime_axes}
    suffix: list[Any] = []
    for dimension in _CANONICAL_AXIS_ORDER:
        axis = by_axis.get(dimension)
        if axis is None:
            continue
        coordinate = pins.get(dimension, axis.get("default", "latest"))
        if coordinate == "latest":
            suffix.append(axis["infinity"])
        else:
            suffix.extend([coordinate, coordinate])
    return suffix


def expected_temporal_suffix(
    case: Case, entity: Entity, selections: Mapping[str, _TemporalSelection]
) -> list[Any]:
    """The binds *entity*'s selected temporal predicates contribute, in axis order.

    Per As-Of Axis in canonical order (Valid Time, then Transaction Time): an
    ``asOf latest`` lowers to the single equality bind (the axis's ``infinity``), a
    finite instant to the half-open range's two binds ``[D, D]``, and an
    ``asOfRange`` to ``[end, start]``. ``history`` contributes none.
    """
    by_axis = {axis["dimension"]: axis for axis in entity.temporal_runtime_axes}
    suffix: list[Any] = []
    for dimension in _CANONICAL_AXIS_ORDER:
        axis = by_axis.get(dimension)
        if axis is None:
            continue
        selection = selections.get(dimension)
        if selection is None:
            raise CaseFailure(
                f"{case.path.name}: temporal selection oracle is missing {dimension!r} "
                f"for {entity.canonical_name}"
            )
        if isinstance(selection, _AsOfSelection):
            if selection.coordinate == "latest":
                suffix.append(axis["infinity"])
            else:
                suffix.extend([selection.coordinate, selection.coordinate])
        elif isinstance(selection, _AsOfRangeSelection):
            suffix.extend([selection.end, selection.start])
    return suffix


# --- bind comparison --------------------------------------------------------


def _canonical_declared_bind(
    value: Any,
    neutral_type: str,
    *,
    allow_temporal_infinity: bool,
) -> Any:
    if allow_temporal_infinity and neutral_type == "timestamp" and value == "infinity":
        return "infinity"
    try:
        return portable_literal.encode(value, neutral_type)
    except portable_literal.PortableLiteralError:
        if not isinstance(value, (str, int, float, bool)):
            raise
        managed = portable_literal.decode_canonical(value, neutral_type)
        return portable_literal.encode(managed, neutral_type)


def bind_value_equal(
    left: Any,
    right: Any,
    neutral_type: str,
    *,
    allow_temporal_infinity: bool = False,
) -> bool:
    """Compare two binds after independent canonical projection under one declaration."""
    try:
        left_wire = _canonical_declared_bind(
            left,
            neutral_type,
            allow_temporal_infinity=allow_temporal_infinity,
        )
        right_wire = _canonical_declared_bind(
            right,
            neutral_type,
            allow_temporal_infinity=allow_temporal_infinity,
        )
    except portable_literal.PortableLiteralError:
        return False
    return scalars_equal(left_wire, right_wire, None)


def coordinate_bind_equal(authored: Any, derived: Any, neutral_type: str) -> bool:
    """Compare one Continuation Order coordinate bind under its term's declaration.

    A coordinate is the only bind whose carrier the declared type may not admit: a
    delivery continuing past storage the model contradicts rebinds what its own
    ordering expression evaluated, and reports it in the form it bound it in
    (`m-sql` *Continuation coordinates*). Where the type admits neither side there
    is no canonical projection to compare, so the two are compared as the text
    they are — never one projected against one unprojected, which would report a
    difference the two spellings do not have. Every other bind is a value some
    declaration admits, and :func:`bind_value_equal` refuses a noncanonical one.
    """
    if bind_value_equal(authored, derived, neutral_type):
        return True
    return not any(
        _declarable(carrier, neutral_type) for carrier in (authored, derived)
    ) and scalars_equal(authored, derived, None)


def _declarable(value: Any, neutral_type: str) -> bool:
    try:
        _canonical_declared_bind(value, neutral_type, allow_temporal_infinity=True)
    except portable_literal.PortableLiteralError:
        return False
    return True
