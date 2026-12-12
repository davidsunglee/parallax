"""Grading a table-per-concrete-subtype abstract read's `union all` against the layout.

An abstract read of a table-per-concrete-subtype position lowers to one `union all`
branch per concrete Table, and so does a deep-fetch level reaching such a position over
more than one concrete. The golden text is where that lowering is witnessed. The
storage layout settles the physical facts — the branch count and order, the Table each
branch reads, the one logical contributor sequence every branch aligns to, and each
branch's slot-or-absence entry per contributor. What this module asserts is the SQL
layered over them: the collision-safe result aliases, a real column reference where a
branch owns the slot and a `cast(null as <declared type>)` placeholder in that dialect's
type where it does not, each branch's `family_variant` literal, the derived-table
wrap an ordered or limited read applies its tail against, and the bound a capped read
puts on each branch.

Every assertion is read from the golden text rather than from a sample row, so a
zero-row abstract read still witnesses a mis-ordered branch, a dropped superset column,
an untyped placeholder, or a wrong literal. The rows themselves are materialized by
:mod:`.materialize`, which owns the Relational Document Layout placements this module
does not derive and states them as arguments.
"""

from __future__ import annotations

from collections.abc import Sequence
from dataclasses import replace
from typing import Any, NamedTuple

import sqlglot
from sqlglot import exp

from .._declared_contributor import DeclaredContributor
from ..case import Case, Model, object_query_limit
from ..case_assertions import CaseFailure
from ..ddl_builder import declared_contributors, placeholder_cast_type
from ..inheritance import Family
from ..sql_canonical import NonCanonicalError, sqlglot_dialect
from ..sql_locked_union import candidate_relation, join_back_base, join_back_keys
from ..sql_wrapped_union import (
    WrapFacts,
    WrapOrderKey,
    assert_union_unbounded,
    order_key_binds,
    wrapped_union_source,
)
from ..storage_layout import (
    ColumnSlot,
    ColumnTier,
    DocumentPath,
    PositionBranch,
    PositionColumn,
    PositionLayoutView,
)
from ..temporality import temporal_axes
from .execute import (
    assert_lists_every_key,
    assert_union_all_only,
    document_presence_ordinals,
    key_membership,
    projection_expr,
    scans_an_axis,
    string_literal_value,
    union_branch_selects,
)

# The projected output column that carries the table-per-concrete-subtype
# `family_variant` literal per `union all` branch (the settled TPCS asymmetry,
# m-sql): unlike table-per-hierarchy — which projects the RAW tag column and
# derives `_type` at materialization — TPCS has no tag column, so each
# branch projects a subtype-name literal aliased to this column, which the oracle
# resolves to `_type` after asserting the branch shape.
VARIANT_COLUMN = "family_variant"


def result_aliases(columns: list[str]) -> list[str]:
    """The output name each superset column is projected under, in column order.

    A column two concretes spell the same way stands for two different members, so it
    cannot be projected under that spelling by both branches: every occurrence of a
    repeated spelling — and any collision with :data:`VARIANT_COLUMN` — takes a
    generated ``parallax_attr_<n>`` alias instead, allocated so it can collide with no
    physical spelling in the position. A spelling only one column carries keeps it, so
    the ordinary read reads as it was authored.
    """
    counts = {column: columns.count(column) for column in set(columns)}
    allocated = set(columns) | {VARIANT_COLUMN}
    aliases: list[str] = []
    next_internal = 0
    for column in columns:
        if counts[column] == 1 and column != VARIANT_COLUMN:
            aliases.append(column)
            continue
        while f"parallax_attr_{next_internal}" in allocated:
            next_internal += 1
        alias = f"parallax_attr_{next_internal}"
        allocated.add(alias)
        aliases.append(alias)
        next_internal += 1
    return aliases


def _placeholder_types(
    model: Model, columns: tuple[PositionColumn, ...]
) -> list[DeclaredContributor | None]:
    """Each position column's declared neutral type and length bound, in column order.

    The only declaration residue an abstract-read `union all` shape needs: the layout
    settles composition and never a SQL type, yet a branch owning no slot for a
    contributor must still render `cast(null as <declared type>)` in the same neutral
    type the branch that owns it was provisioned with.
    """
    declarations = declared_contributors(model)
    return [declarations.get(column.contributor) for column in columns]


def _union_all_body(case: Case, tree: Any, dialect: str, facts: WrapFacts) -> Any:
    """The `union all` *tree* asserts its branches against.

    A `union all` has no clause tail of its own, so an ordered or limited
    table-per-concrete-subtype read wraps it as a derived table and applies the
    tail against the union's alias (m-sql). The branch facts — count, order, the
    Table each reads, its per-column shape, its `family_variant` literal — are the
    same either way, so unwrapping here keeps one oracle for both forms rather
    than forking it by whether the read declared a result shape.

    The wrap is VERIFIED by the normalizer's own verifier rather than merely
    recognized, so the outer shape this walk does not itself grade — the alias,
    the tail, each result alias projected through, the ordering terms — is graded
    there. A golden wrapping its union in any other shape is refused here instead
    of being unwrapped and graded on its branches alone. *facts* carry what the
    statement alone cannot settle and this caller does know: the layout tier behind
    each result alias, the order, cap, and any offset its tail applies, and this dialect's
    bind list, without which the outer tail is graded only for shape, a presence pair
    over a scalar reads as the Document read pair, and any same-arity tail bind passes.
    """
    if isinstance(tree, exp.Select):
        try:
            wrapped = wrapped_union_source(tree, dialect, facts)
        except NonCanonicalError as error:
            raise CaseFailure(
                f"{case.path.name}: table-per-concrete-subtype abstract read does not wrap "
                f"its `union all` in the canonical derived table: {error}"
            ) from error
        if wrapped is not None:
            return wrapped
    return tree


def _assert_branch_projection_shape(
    case: Case,
    branch: Any,
    position: int,
    name: str,
    superset: list[str],
    slots: tuple[ColumnSlot | None, ...],
    placeholder_types: list[DeclaredContributor | None],
    dialect: str,
) -> None:
    """Assert one `union all` branch's per-column projection SHAPE (m-sql).

    For every superset column (all but the trailing `family_variant` literal): a column
    the branch OWNS A SLOT for MUST be a real column reference (``t0.<col>``); a column
    it owns no slot for MUST be exactly ``cast(null as <type>)`` in the column's
    declared type mapped to *dialect* (`placeholder_cast_type`, m-dialect). This closes
    the gap where a bare `null <col>` (no cast) or a wrong-typed cast shares the owned
    column's output name and would otherwise pass the name-only check.
    """
    engine = sqlglot_dialect(dialect)
    for column_index, (column, slot, placeholder_type) in enumerate(
        zip(superset, slots, placeholder_types, strict=True)
    ):
        node = projection_expr(branch.expressions[column_index])
        if slot is not None:
            if not isinstance(node, exp.Column):
                raise CaseFailure(
                    f"{case.path.name}: `union all` branch {position} ({name!r}) "
                    f"projects column {column!r} as {node.sql(dialect=engine)!r}, but "
                    f"{column!r} is APPLICABLE to {name!r} (its branch owns the slot) "
                    f"and MUST be a real column reference (m-sql)."
                )
            continue
        # Slotless in this branch: exactly `cast(null as <declared type>)` for this dialect.
        if placeholder_type is None:
            raise CaseFailure(
                f"{case.path.name}: framework-owned column {column!r} is absent from "
                f"the concrete branch {name!r}"
            )
        expected = exp.DataType.build(
            placeholder_cast_type(
                placeholder_type.neutral_type,
                placeholder_type.max_length,
                dialect,
            ),
            dialect=engine,
        )
        if not (isinstance(node, exp.Cast) and isinstance(node.this, exp.Null)):
            raise CaseFailure(
                f"{case.path.name}: `union all` branch {position} ({name!r}) projects "
                f"NON-applicable column {column!r} as {node.sql(dialect=engine)!r}, but "
                f"it MUST be a `cast(null as {expected.sql(dialect=engine)})` placeholder "
                f"(a bare `null` gives the union an untyped column; m-sql / m-dialect)."
            )
        if node.to != expected:
            raise CaseFailure(
                f"{case.path.name}: `union all` branch {position} ({name!r}) casts the "
                f"NON-applicable column {column!r} placeholder to "
                f"{node.to.sql(dialect=engine)!r}, expected the declared type "
                f"{expected.sql(dialect=engine)!r} for dialect {dialect!r} "
                f"(m-sql / m-dialect)."
            )


def branch_variants(
    case: Case, family: Family, ordered: list[str], view: PositionLayoutView
) -> list[tuple[PositionBranch, str]]:
    """The position's branches paired with the subtype name each one's literal spells.

    A table-per-concrete-subtype position owns exactly one branch per concrete Table,
    so the layout's branch sequence IS the `union all` branch order; each branch is
    paired with the family's rendered spelling of its single row owner, which is what
    the golden's `family_variant` literal carries.
    """
    rendered = {family.defs.canonical_key(name): name for name in ordered}
    pairs = [
        (branch, rendered[branch.concrete_entities[0]])
        for branch in view.branches
        if len(branch.concrete_entities) == 1 and branch.concrete_entities[0] in rendered
    ]
    if len(pairs) != len(ordered):
        raise CaseFailure(
            f"{case.path.name}: the storage layout maps the effective concrete set "
            f"{ordered} onto {len(view.branches)} branch table(s); a table-per-concrete-"
            f"subtype abstract read requires exactly one branch per concrete Table."
        )
    return pairs


def _order_keys(
    case: Case,
    view: PositionLayoutView,
    branch_variants: list[tuple[PositionBranch, str]],
    aliases: list[str],
    sort_keys: Sequence[dict[str, Any]],
) -> tuple[tuple[WrapOrderKey, ...], tuple[tuple[WrapOrderKey, ...], ...]]:
    """*sort_keys* as the wrap's `order by` and each branch's must render them.

    An ordered abstract read applies its tail against the union alias, so each outer
    key names the result alias its member reaches rather than any branch's own
    spelling, while a bounded branch takes the same key against its own Table, naming
    that branch's physical Column (m-sql). The positional rule (m-object-query) admits
    a Sort Key only over a member applicable to every concrete in the position, so
    every branch places it and the branches agree on how: in a Column of its own, or at
    one path inside the Structured Column, which is what decides whether the key is the
    column or the extraction over it. The nullability that selects its Null Placement
    term (m-dialect) is the DECLARED one, which is why the key never meets a branch's
    typed `NULL` placeholder.
    """
    keys: list[WrapOrderKey] = []
    branch_keys: list[list[WrapOrderKey]] = [[] for _ in branch_variants]
    for sort_key in sort_keys:
        attr = sort_key.get("attr")
        member = str(attr).rpartition(".")[2]
        indices = [index for index, address in enumerate(view.members) if address.path == (member,)]
        if len(indices) != 1:
            raise CaseFailure(
                f"{case.path.name}: `orderBy` key {attr!r} resolves to {len(indices)} member(s) "
                f"of the read's position, so the `union all` wrap's `order by` cannot be "
                f"graded against it (m-object-query)."
            )
        address = view.members[indices[0]]
        placements = [branch.placements[indices[0]] for branch, _ in branch_variants]
        placed = {
            (
                placement.slot.contributor,
                placement.path if isinstance(placement, DocumentPath) else (),
            )
            for placement in placements
            if placement is not None
        }
        if any(placement is None for placement in placements) or len(placed) != 1:
            raise CaseFailure(
                f"{case.path.name}: `orderBy` key {attr!r} is placed differently across the "
                f"`union all` branches, so the wrap's `order by` has no one spelling against "
                f"the union alias (m-sql / m-object-query)."
            )
        contributor, document_path = placed.pop()
        alias = next(
            (
                alias
                for alias, column in zip(aliases, view.columns, strict=True)
                if column.contributor == contributor
            ),
            None,
        )
        if alias is None:
            raise CaseFailure(
                f"{case.path.name}: `orderBy` key {attr!r} reaches a Column the read does not "
                f"project, so the wrap's `order by` names no result alias for it (m-sql)."
            )
        declared = next(
            item for item in case.model.entity(address.owner).attributes if item["name"] == member
        )
        key = WrapOrderKey(
            alias=alias,
            descending=sort_key.get("direction", "asc") == "desc",
            nulls_first=sort_key.get("nulls", "last") == "first",
            nullable=bool(declared.get("nullable", False)),
            document_path=document_path,
            neutral_type=declared["type"],
        )
        keys.append(key)
        for ordering, placement in zip(branch_keys, placements, strict=True):
            if placement is not None:
                ordering.append(replace(key, alias=placement.slot.column))
    return tuple(keys), tuple(tuple(ordering) for ordering in branch_keys)


def _wrap_facts(
    case: Case,
    view: PositionLayoutView,
    branch_variants: list[tuple[PositionBranch, str]],
    sort_keys: Sequence[dict[str, Any]],
    limit: int | None = None,
) -> WrapFacts:
    """What a statement over the position cannot say about its own wrap."""
    aliases = result_aliases(list(view.column_spellings))
    order_keys, branch_order_keys = _order_keys(case, view, branch_variants, aliases, sort_keys)
    return WrapFacts(
        document_aliases=frozenset(
            alias
            for alias, column in zip(aliases, view.columns, strict=True)
            if column.tier is ColumnTier.DOCUMENT
        ),
        order_keys=order_keys,
        limit=limit,
        branch_order_keys=branch_order_keys,
    )


def _read_tail(case: Case) -> tuple[list[dict[str, Any]], int | None, int | None]:
    """The Sort Keys, cap, and offset an abstract read's wrap applies.

    An eager read applies what its query authored. A page applies its Continuation
    Order (m-read-delivery), capped at the rows it requests and skipping its offset.
    """
    query = case.object_query
    sort_keys = list(query.get("orderBy") or [])
    window = case.page
    if window is None:
        return sort_keys, query.get("limit"), None
    target = query["target"]
    entity = case.model.entity(target)
    appended = [
        next(attribute["name"] for attribute in entity.attributes if attribute.get("primaryKey"))
    ]
    if scans_an_axis(query):
        appended.extend(axis.start.name for axis in temporal_axes(entity.runtime_facts))
    named = {sort_key["attr"].rpartition(".")[2] for sort_key in sort_keys}
    sort_keys.extend({"attr": f"{target}.{member}"} for member in appended if member not in named)
    return sort_keys, window.requested_rows(object_query_limit(query)), window.offset


def assert_union_shape(
    case: Case,
    view: PositionLayoutView,
    branch_variants: list[tuple[PositionBranch, str]],
) -> None:
    """Assert the table-per-concrete-subtype abstract-read `union all` shape (m-sql).

    The read-side inheritance oracle for TPCS (the counterpart of the TPH
    projection-shape check). The layout position settles the physical facts — the
    branch count and order, the Table each branch reads, the one logical contributor
    sequence every branch aligns to, and each branch's slot-or-absence entry per
    contributor. This asserts the SQL renderings layered over them, which are never
    layout concerns: the collision-safe result aliases, each branch's per-column shape
    (an owned slot is a real reference; a slotless position is a
    `cast(null as <declared type>)` placeholder in that dialect's type), and each
    branch's `family_variant` literal (the concrete subtype NAME). EVERY declared golden
    dialect is checked (so a MariaDB `char` cast is asserted with the MariaDB type
    mapping, not the Postgres one). Parsed from the golden text, so it is
    row-count-independent — a zero-row abstract read still witnesses a mis-ordered
    branch, a dropped superset column, a bare/mis-typed placeholder, or a wrong literal.

    The superset is the position's whole contributor sequence: every read a case
    states is instance-form (`m-sql` *Read projection*), whichever result member
    asserts it, so a position holding a Value Object slot is graded on carrying it.

    An ordered, limited, or paged read additionally wraps its union, and the wrap's own
    shape is graded against the same facts: which result alias holds a `Document`, the
    tail :func:`_read_tail` derives, and — for a capped read — each branch's bound over
    its own Table, each rendered as the dialect under test spells it.
    """
    sort_keys, limit, offset = _read_tail(case)
    facts = replace(_wrap_facts(case, view, branch_variants, sort_keys, limit), offset=offset)
    for dialect in sorted(case.golden_dialects):
        statements = case.golden_statements(dialect)
        if not statements:
            continue
        tree = sqlglot.parse_one(statements[0], read=sqlglot_dialect(dialect))
        assert_union_all_only(case, tree)
        binds = tuple(case.statement_binds(0, dialect))
        dialect_facts = replace(facts, binds=binds)
        candidates = _candidate_relation(case, tree)
        if candidates is not None:
            _assert_capped_locking_union(
                case, tree, candidates, view, branch_variants, dialect, dialect_facts
            )
            continue
        _assert_union_branches(
            case,
            union_branch_selects(_union_all_body(case, tree, dialect, dialect_facts)),
            view,
            branch_variants,
            dialect,
        )


def _candidate_relation(case: Case, tree: Any) -> exp.Select | None:
    try:
        return candidate_relation(tree)
    except NonCanonicalError as error:
        raise CaseFailure(f"{case.path.name}: {error}") from error


def _assert_capped_locking_union(
    case: Case,
    tree: Any,
    candidates: exp.Select,
    view: PositionLayoutView,
    branch_variants: list[tuple[PositionBranch, str]],
    dialect: str,
    facts: WrapFacts,
) -> None:
    """Assert a capped locking union read (m-sql *Locking union read*).

    Its candidate relation is the unlocked read of the same query, projecting only the
    identity cells through its wrap and carrying the window, so its bounded branches
    and tail are graded as an unlocked read's, against the binds that precede the
    statement's body. The body then reads one join-back branch per Table: each joins its Table to
    the candidates on the complete physical key and its own variant, and the union is
    wrapped only to order, never to cap or bound.
    """
    width = sum(1 for _ in candidates.find_all(exp.Placeholder))
    window = replace(facts, binds=None if facts.binds is None else facts.binds[:width])
    try:
        union = wrapped_union_source(candidates, dialect, window, identity_only=True)
    except NonCanonicalError as error:
        raise CaseFailure(
            f"{case.path.name}: the candidate relation of a capped locking union does not "
            f"wrap its `union all` as the unlocked read does: {error}"
        ) from error
    if union is None:
        raise CaseFailure(
            f"{case.path.name}: the candidate relation of a capped locking union is the "
            f"unlocked read's wrapped `union all` (m-sql)."
        )
    aliases = result_aliases(list(view.column_spellings))
    keys = _key_aliases(view, branch_variants, aliases)
    identity = [cell.alias_or_name for cell in candidates.expressions]
    if identity != [alias for alias, _ in keys] + [VARIANT_COLUMN]:
        raise CaseFailure(
            f"{case.path.name}: the candidate relation projects {identity}, not the key cells "
            f"{[alias for alias, _ in keys]} then {VARIANT_COLUMN!r} (m-sql)."
        )
    _assert_union_branches(case, union_branch_selects(union), view, branch_variants, dialect)
    body = tree.copy()
    body.set("with_", None)
    unlimited = replace(facts, limit=None, offset=None)
    branches = union_branch_selects(_union_all_body(case, body, dialect, unlimited))
    _assert_union_branches(case, branches, view, branch_variants, dialect)
    for position, (branch, (position_branch, name)) in enumerate(
        zip(branches, branch_variants, strict=True)
    ):
        expected = [
            (alias, slot.column)
            for slot in position_branch.layout.physical_primary_key
            for alias, contributor in keys
            if contributor == slot.contributor
        ]
        if join_back_base(branch) is None or join_back_keys(branch) != expected:
            raise CaseFailure(
                f"{case.path.name}: `union all` branch {position} ({name!r}) of a capped "
                f"locking union joins its Table back to the candidates on {expected} and its "
                f"variant (m-sql)."
            )


def _key_aliases(
    view: PositionLayoutView,
    branch_variants: list[tuple[PositionBranch, str]],
    aliases: list[str],
) -> list[tuple[str, Any]]:
    """The result alias and contributor of each primary-key cell, in key order."""
    layout = branch_variants[0][0].layout
    by_contributor = {
        column.contributor: alias for alias, column in zip(aliases, view.columns, strict=True)
    }
    return [
        (by_contributor[slot.contributor], slot.contributor) for slot in layout.physical_primary_key
    ]


def _assert_union_branches(
    case: Case,
    branches: list[Any],
    view: PositionLayoutView,
    branch_variants: list[tuple[PositionBranch, str]],
    dialect: str,
) -> None:
    """Assert one statement's `union all` branches against the position they read.

    What a whole read and a deep-fetch level share: the branch count and order, the
    Table each branch reads, its aligned projection, and its `family_variant` literal.
    """
    superset = list(view.column_spellings)
    placeholder_types = _placeholder_types(case.model, view.columns)
    expected_columns = [*result_aliases(superset), VARIANT_COLUMN]
    if len(branches) != len(branch_variants):
        raise CaseFailure(
            f"{case.path.name}: table-per-concrete-subtype abstract read lowers to "
            f"{len(branch_variants)} `union all` branch(es) (the effective concrete "
            f"set {[name for _, name in branch_variants]}), but the {dialect} golden "
            f"has {len(branches)}."
        )
    for position, (branch, (position_branch, name)) in enumerate(
        zip(branches, branch_variants, strict=True)
    ):
        table = position_branch.layout.table
        base = join_back_base(branch)
        branch_tables = (
            [base.name]
            if base is not None
            else [source.name for source in branch.find_all(exp.Table)]
        )
        if not branch_tables or branch_tables[0] != table:
            raise CaseFailure(
                f"{case.path.name}: `union all` branch {position} must read from "
                f"{table!r} (the alphabetical-order concrete subtype {name!r}), got "
                f"{branch_tables[0] if branch_tables else None!r}."
            )
        presence_ordinals = set(document_presence_ordinals(branches, case.model, dialect))
        logical_projections = [
            projection
            for ordinal, projection in enumerate(branch.expressions)
            if ordinal not in presence_ordinals
        ]
        out_columns = [projection.output_name for projection in logical_projections]
        if out_columns != expected_columns:
            raise CaseFailure(
                f"{case.path.name}: `union all` branch {position} ({name!r}) projects "
                f"{out_columns}, not the stable superset + family_variant literal "
                f"{expected_columns} (the position's one contributor sequence, then "
                f"family_variant; m-sql)."
            )
        logical_branch = branch.copy()
        logical_branch.set("expressions", logical_projections)
        _assert_branch_projection_shape(
            case,
            logical_branch,
            position,
            name,
            superset,
            position_branch.slots,
            placeholder_types,
            dialect,
        )
        literal = string_literal_value(logical_projections[-1])
        if literal != name:
            raise CaseFailure(
                f"{case.path.name}: `union all` branch {position} projects family_variant "
                f"literal {literal!r}, expected the concrete subtype name {name!r} "
                f"(TPCS projects family_variant as a per-branch literal; m-sql)."
            )


class LevelUnion(NamedTuple):
    """The one statement a multi-concrete deep-fetch level reads, and what keys it.

    ``concretes`` is the hop's effective concrete set. ``key_column`` is the physical
    Column every branch compares the gathered keys to. ``key_count`` is how many keys
    were gathered. ``key_array`` is the cast array those keys travel in, absent on a
    dialect expanding them to one placeholder each. ``branch_binds`` is how many binds
    each branch must consume, derived from the gathered keys and the propagated as-of
    coordinates rather than read off the statement. ``order_by`` is the relationship's
    declared ordering, empty when it declares none. ``binds`` is the statement's whole
    bind list, the outer order's Document paths following every branch's.
    """

    concretes: list[str]
    statement: str
    dialect: str
    key_column: str
    key_count: int
    key_array: str | None
    branch_binds: int
    order_by: Sequence[dict[str, Any]]
    binds: tuple[Any, ...]


def _level_wrap_facts(
    case: Case,
    view: PositionLayoutView,
    branch_variants: list[tuple[PositionBranch, str]],
    order_by: Sequence[dict[str, Any]],
) -> WrapFacts:
    """The wrap facts of a level ordered by its relationship's *order_by*."""
    return _wrap_facts(
        case,
        view,
        branch_variants,
        [{**key, "attr": key["attribute"]} for key in order_by],
    )


def level_order_binds(
    case: Case,
    view: PositionLayoutView,
    branch_variants: list[tuple[PositionBranch, str]],
    order_by: Sequence[dict[str, Any]],
    dialect: str,
) -> tuple[str, ...]:
    """What an ordered level binds after every branch (m-sql)."""
    facts = _level_wrap_facts(case, view, branch_variants, order_by)
    return order_key_binds(facts.order_keys, dialect)


def _level_union_body(case: Case, tree: Any, level: LevelUnion, facts: WrapFacts) -> Any:
    """The `union all` of a level's parsed statement, once its outer form is graded.

    Only a declared `orderBy` wraps a level, so an unordered level is one bare union
    and an ordered one is the wrap its keys render to (m-sql). A level is never
    capped, so neither form bounds a branch.
    """
    if not level.order_by:
        if not isinstance(tree, exp.Union):
            raise CaseFailure(
                f"{case.path.name}: a deep-fetch level over {level.concretes} reads one bare "
                f"`union all`, one branch per concrete (m-sql / m-read-planning)."
            )
        try:
            assert_union_unbounded(tree)
        except NonCanonicalError as error:
            raise CaseFailure(
                f"{case.path.name}: a deep-fetch level is never capped, so its bare "
                f"`union all` bounds no branch: {error}"
            ) from error
        return tree
    body = _union_all_body(case, tree, level.dialect, facts)
    if body is tree:
        raise CaseFailure(
            f"{case.path.name}: a deep-fetch level over {level.concretes} declares `orderBy`, "
            f"so it wraps its `union all` as the derived table `u` (m-sql / m-read-planning)."
        )
    return body


def assert_level_union_shape(
    case: Case,
    view: PositionLayoutView,
    branch_variants: list[tuple[PositionBranch, str]],
    level: LevelUnion,
) -> None:
    """Assert one deep-fetch level's `union all` shape (m-sql, m-read-planning).

    A level over two or more concretes is the abstract-read lowering keyed by the
    gathered parent keys, so its branches are graded exactly as a whole read's are,
    and it is instance-form by classification. A relationship's declared `orderBy`
    wraps the union as an ordered read's Sort Keys do, graded by the same verifier
    against the relationship's keys. What a read does not have is the shared
    key set: every branch must compare the SAME keys, so each is graded for its own
    membership term and its own bind count. The count is what the level's flat bind
    list cannot show, since an uneven split of those binds across the branches would
    still add up to the same list.
    """
    engine = sqlglot_dialect(level.dialect)
    tree = sqlglot.parse_one(level.statement, read=engine)
    assert_union_all_only(case, tree)
    facts = _level_wrap_facts(case, view, branch_variants, level.order_by)
    body = _level_union_body(case, tree, level, replace(facts, binds=level.binds))
    branches = union_branch_selects(body)
    _assert_union_branches(
        case,
        branches,
        view,
        branch_variants,
        level.dialect,
    )
    for position, (branch, (_, name)) in enumerate(zip(branches, branch_variants, strict=True)):
        _assert_branch_keyed(case, branch, position, name, level)


def _assert_branch_keyed(
    case: Case, branch: Any, position: int, name: str, level: LevelUnion
) -> None:
    """Assert one level branch compares the gathered keys and consumes its own binds."""
    subject = f"{case.path.name}: `union all` branch {position} ({name!r})"
    form = exp.EQ if level.key_array is not None else exp.In
    membership = key_membership(branch, level.key_column, form)
    if membership is None:
        raise CaseFailure(
            f"{subject} of a deep-fetch level is not keyed by {level.key_column!r}. Every "
            f"branch shares the level's gathered key set (m-sql / m-read-planning)."
        )
    if level.key_array is not None:
        engine = sqlglot_dialect(level.dialect)
        expected = sqlglot.parse_one(f"t0.key = any({level.key_array})", read=engine)
        if membership.expression != expected.expression:
            raise CaseFailure(
                f"{subject} does not compare its gathered keys through {level.key_array!r}. "
                f"A PostgreSQL child level casts its one key array to the array of the key's "
                f"own type (m-sql / m-dialect)."
            )
    placeholders = sum(1 for _ in branch.find_all(exp.Placeholder))
    if placeholders != level.branch_binds:
        raise CaseFailure(
            f"{subject} of a deep-fetch level consumes {placeholders} bind(s), expected "
            f"{level.branch_binds}. Every branch shares the level's one gathered key set "
            f"(m-sql / m-read-planning)."
        )
    if level.key_array is None:
        assert_lists_every_key(subject, membership, level.key_count, level.dialect)
