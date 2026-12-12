from __future__ import annotations

from collections.abc import Iterable, Iterator, Sequence
from dataclasses import dataclass, field, replace
from itertools import chain
from typing import Literal, cast

from parallax.core.internal.base import (
    Bytes,
    DocumentReadOrdinals,
    InternalError,
    ManagedValue,
)
from parallax.core.internal.database_binding import ResolvedBinding
from parallax.core.internal.dialect import ArrayBind, Dialect
from parallax.core.internal.document_codec import is_text_compared
from parallax.core.internal.inheritance import InheritanceFacet, inheritance_facet_of
from parallax.core.internal.metamodel import (
    AttributeIdentity,
    AttributeMetadata,
    CompiledEntity,
    EntityIdentity,
    Metamodel,
    TemporalDimension,
)
from parallax.core.internal.navigate import TemporallyResolvedPredicate
from parallax.core.internal.object_query._resolved import (
    OffsetPaging,
    Paging,
    ResolvedAsOfSelection,
    ResolvedObjectQuery,
    ResolvedRangeSelection,
    ResolvedSeek,
    StreamPaging,
)
from parallax.core.internal.predicate._execution_values import predicate_operands
from parallax.core.internal.predicate._resolved import disjunctive
from parallax.core.internal.read_planning import PlannedEntityQuery, ResolvedReadProjection
from parallax.core.internal.sql_gen._context import (
    EXPANDING_PLACEHOLDER,
    PAGE_WINDOW,
    SQL_GENERATION_FAILED,
    ExecutionValuePositions,
    GatheredKeysForm,
    LoweredStatement,
    StatementBuilder,
)
from parallax.core.internal.sql_gen._context import table_layout as _table_layout
from parallax.core.internal.sql_gen._inheritance import EMPTY_READ, EmptyRead
from parallax.core.internal.sql_gen._inheritance import EmptyReadShape as _EmptyReadShape

# The family LANE of this compiler — distinct from `parallax.core.internal.inheritance`
# above, which is the metamodel module. Each name is aliased down to the
# module-private spelling it had while this file owned it, so a use site below
# never confuses the two.
from parallax.core.internal.sql_gen._inheritance import ReadResultContract as _ReadResultContract
from parallax.core.internal.sql_gen._inheritance import SingleTableReadPlan as _SingleTableReadPlan
from parallax.core.internal.sql_gen._inheritance import TagPredicate as _TagPredicate
from parallax.core.internal.sql_gen._inheritance import (
    TpcsUnionBranchPlan as _TpcsUnionBranchPlan,
)
from parallax.core.internal.sql_gen._inheritance import TpcsUnionReadPlan as _TpcsUnionReadPlan
from parallax.core.internal.sql_gen._inheritance import entity_view as _entity_view
from parallax.core.internal.sql_gen._inheritance import plan_read_shape as _plan_read_shape
from parallax.core.internal.sql_gen._inheritance import tag_column as _tag_column
from parallax.core.internal.sql_gen._inheritance import tag_guard as _tph_tag_guard

# The planning lane: one immutable statement plan per read or write filter,
# decided before anything renders and shared by every branch of a read. Same
# aliasing-down convention as above.
from parallax.core.internal.sql_gen._planning import EvaluationContext as _EvaluationContext
from parallax.core.internal.sql_gen._planning import LexicalScopeId as _LexicalScopeId
from parallax.core.internal.sql_gen._planning import StatementPlan as _StatementPlan
from parallax.core.internal.sql_gen._planning import WriteFilterForm as _WriteFilterForm
from parallax.core.internal.sql_gen._planning import plan_statement as _plan_statement

# The predicate lane: a planned lexical scope and an entity row in, one
# `where`-clause fragment out, with this statement's binds pushed on the shared
# context in order.
from parallax.core.internal.sql_gen._predicate import EntityRowScope as _EntityRowScope
from parallax.core.internal.sql_gen._predicate import MemberSubject as _MemberSubject
from parallax.core.internal.sql_gen._predicate import prepared_operand as _prepared_operand
from parallax.core.internal.sql_gen._predicate import render_predicate as _render_predicate
from parallax.core.internal.sql_gen._predicate import (
    render_shared_sources as _render_shared_sources,
)

# The continuation lane: one resolver per read shape, feeding the order clause,
# the hidden capture cell, and the seek alike.
from parallax.core.internal.sql_gen._seek import LoweredTerm as _LoweredTerm
from parallax.core.internal.sql_gen._seek import TermSubject as _TermSubject
from parallax.core.internal.sql_gen._seek import emits_null_tail as _emits_null_tail
from parallax.core.internal.sql_gen._seek import lower_seek as _lower_seek
from parallax.core.internal.sql_gen._seek import lowered_terms as _lowered_terms
from parallax.core.internal.sql_gen._seek import order_clause as _order_clause

# The select-list lane: every read select list is emitted through one owner,
# which also yields what each of its cells carries.
from parallax.core.internal.sql_gen._select_list import SelectListBuilder as _SelectListBuilder
from parallax.core.internal.storage_layout import DirectColumn as _DirectColumn
from parallax.core.internal.storage_layout import DocumentPath as _DocumentPath
from parallax.core.internal.storage_layout import StorageLayoutFacet as _StorageLayoutFacet
from parallax.core.internal.storage_layout import TableLayout as _TableLayout
from parallax.core.internal.storage_layout import storage_layout_facet_of

__all__ = [
    "CompiledRead",
    "CompiledTemplate",
    "compile_read",
    "compile_template",
    "compile_write_predicate",
]

# The read's consumption lane (m-sql *Result form*): a ``row``-form read is a
# write's acquisition, whose rows are consumed as member rows, and an
# ``instance``-form read (the object lane — a find / snapshot / deep-fetch whose
# rows materialize into instances) publishes objects. What either projects is the
# planned query's own resolved demand; the lane decides only the returned shape.
# PRIVATE: `compile_read`'s ``result_form`` keyword and its semantics are part of
# the supported interface, but the alias naming them is not — a caller spells the
# two literals inline (`Literal["row", "instance"]`) rather than importing a name
# whose only job is to abbreviate them.
_ResultForm = Literal["row", "instance"]


@dataclass(frozen=True, slots=True)
class CompiledPredicate:
    """A compiled write predicate and its ordered binds.

    Unless it is a ``selection``, ``sql`` is an UNALIASED `where`-clause
    fragment (`balance < ?`, never `t0.balance < ?`). A ``selection`` is
    instead a `select` of the target's physical primary-key Columns, in key
    order, from the rows the predicate matches through the shared sources a
    read of it joins; the write tests its own key's membership in it.

    Deliberately NOT a :class:`LoweredStatement`: either form is part of a
    statement — the caller splices it into its own `update … where` /
    `delete from … where` template (`m-predicate-write.md` "Predicate-selected
    readless forms").
    """

    sql: str
    binds: tuple[object, ...] = ()
    lowered: LoweredStatement | None = field(default=None, repr=False, compare=False)
    selection: bool = False


@dataclass(frozen=True, slots=True)
class CompiledRead:
    """One compiled read: its :class:`LoweredStatement` and the result contract that
    names and locates what its driver rows carry.

    Self-contained by design: everything a caller needs to turn driver rows into
    observed rows travels WITH the compiled statement. Every materializing
    consumer — the typed and wire snapshot lanes and the write lanes alike — uses
    raw ordinal access and deferred conversion through the Page its lane owns.
    None re-derives what the statement projected.

    ``projection`` is the planned query's own resolved demand, which the
    statement selected; binding judges exactly its occurrences, so an
    unrequested occurrence is never judged merely because the position could
    have carried it.
    """

    statement: LoweredStatement
    target: EntityIdentity
    projection: ResolvedReadProjection
    document_reads: tuple[DocumentReadOrdinals, ...]
    result_contract: _ReadResultContract


@dataclass(frozen=True, slots=True)
class CompiledTemplate:
    """One compiled read whose execution values are supplied when it renders.

    ``compiled`` is the unrendered read; its statement carries a marker at every
    position a rendered read fills.
    """

    compiled: CompiledRead
    _positions: tuple[ExecutionValuePositions, ...] = ()
    _sql_parts: tuple[str, ...] = ()
    # The group of _positions filling each expanding placeholder, in text order.
    _placeholders: tuple[int, ...] = ()

    def render(
        self,
        keys: list[ManagedValue] | None = None,
        *,
        query: ResolvedObjectQuery | PlannedEntityQuery | None = None,
    ) -> CompiledRead:
        """This read with its execution values taken from ``query`` and the
        gathered ``keys``, or :attr:`compiled` itself when it defers none.

        An array key-set bind holds the ``keys`` list itself, so the caller
        hands it over and must not mutate it afterwards.
        """
        positions = self._positions
        if not positions:
            return self.compiled
        statement = self.compiled.statement
        values: Iterable[tuple[ExecutionValuePositions, object]] = _execution_values(
            positions, keys, query
        )
        sql = statement.sql
        if self._sql_parts:
            values = tuple(values)
            sql = _expanded_sql(self._sql_parts, self._placeholders, values)
        rendered = statement.with_execution_values(values, sql=sql)
        return replace(self.compiled, statement=rendered)


def _expanded_sql(
    parts: tuple[str, ...],
    placeholders: tuple[int, ...],
    values: tuple[tuple[ExecutionValuePositions, object], ...],
) -> str:
    """``parts`` joined by one hole per element of the group filling each
    placeholder between them."""
    sql = [parts[0]]
    for group, part in zip(placeholders, parts[1:], strict=True):
        sql.append(", ".join("?" for _ in cast("Sequence[object]", values[group][1])))
        sql.append(part)
    return "".join(sql)


def _execution_values(
    positions: tuple[ExecutionValuePositions, ...],
    keys: list[ManagedValue] | None,
    query: ResolvedObjectQuery | PlannedEntityQuery | None,
) -> Iterator[tuple[ExecutionValuePositions, object]]:
    """Each group with its execution value, in the groups' canonical order.

    Authored operands come first, ordinal by ordinal, so one pass over the
    current predicate reaches each; a source's forms are adjacent and share
    the operand.
    """
    operands: Iterator[object] | None = None
    ordinal = -1
    operand: object = None
    for group in positions:
        match group.source:
            case ("predicate", wanted):
                if operands is None:
                    if query is None:
                        raise InternalError(
                            SQL_GENERATION_FAILED,
                            "a template of authored operands requires its query",
                        )
                    operands = predicate_operands(
                        query.predicate.predicate
                        if isinstance(query, PlannedEntityQuery)
                        else query.predicate
                    )
                while ordinal < wanted:
                    operand = next(operands)
                    ordinal += 1
                yield group, _prepared_operand(group.form, operand)
            case _:
                yield group, _execution_value(group, keys, query)


def _gathered(keys: list[ManagedValue] | None) -> list[ManagedValue]:
    if not keys:
        raise InternalError(
            SQL_GENERATION_FAILED, "a child read template requires at least one gathered key"
        )
    return keys


def _execution_value(
    group: ExecutionValuePositions,
    keys: list[ManagedValue] | None,
    query: ResolvedObjectQuery | PlannedEntityQuery | None,
) -> object:
    match group.source:
        case ("temporal", dimension, bound):
            return _prepared_operand(group.form, _temporal_bound(query, dimension, bound))
        case ("keys",):
            match group.form:
                case GatheredKeysForm(neutral_type=neutral_type, array=True):
                    return ArrayBind(neutral_type, cast("list[object]", _gathered(keys)))
                case _:
                    return _gathered(keys)
        case ("paging", at):
            paging = None if query is None else query.paging
            seek = paging.seek if isinstance(paging, StreamPaging) else None
            if seek is None:
                raise InternalError(
                    SQL_GENERATION_FAILED, "a continuing read template requires its current seek"
                )
            return seek.coordinate.carriers[at]
        case ("limit",):
            if query is None or query.paging is None or query.limit is None:
                raise InternalError(
                    SQL_GENERATION_FAILED, "a paged read template requires its current page cap"
                )
            return query.limit
        case ("offset",):
            paging = None if query is None else query.paging
            if not isinstance(paging, OffsetPaging):
                raise InternalError(
                    SQL_GENERATION_FAILED, "an offset page's template requires its current offset"
                )
            return paging.offset
        case source:  # pragma: no cover - authored operands stream in one traversal
            raise InternalError(
                SQL_GENERATION_FAILED, f"no execution value renders from {source!r}"
            )


def _temporal_bound(
    query: ResolvedObjectQuery | PlannedEntityQuery | None,
    dimension: TemporalDimension,
    bound: Literal["coordinate", "start", "end"],
) -> object:
    """The current finite selection's ``bound`` in ``dimension``."""
    for selection in query.temporal if isinstance(query, ResolvedObjectQuery) else ():
        if selection.axis.dimension is not dimension:
            continue
        match selection:
            case ResolvedAsOfSelection(coordinate=coordinate) if bound == "coordinate":
                return coordinate
            case ResolvedRangeSelection(start=start, end=end) if bound != "coordinate":
                return start if bound == "start" else end
            case _:
                break
    raise InternalError(
        SQL_GENERATION_FAILED, f"a temporal read template requires its current finite {bound}"
    )


def compile_template(
    query: PlannedEntityQuery,
    resolved: ResolvedBinding,
    dialect: Dialect,
    *,
    result_form: _ResultForm = "row",
    shared_lock: bool = False,
) -> CompiledTemplate | EmptyRead:
    """Compile a read once, deferring to rendering its page's cap, offset, and
    seek carriers, its gathered parent keys, and the predicate operands and finite
    temporal bounds its planned query's execution-value sources name."""
    compiled = _compile_read(
        query, resolved, dialect, result_form=result_form, shared_lock=shared_lock, deferred=True
    )
    return compiled if isinstance(compiled, EmptyRead) else _template(compiled)


def _template(compiled: CompiledRead) -> CompiledTemplate:
    """``compiled`` with its execution values' positions, and its SQL split at
    each expanding placeholder.

    Text order is bind order, so the placeholders, in order, are the expanding
    positions in ascending order.
    """
    statement = compiled.statement
    positions = statement.execution_value_positions()
    expanding = sorted(
        (index, number)
        for number, group in enumerate(positions)
        if group.form.expands
        for index in group.indices
    )
    parts = tuple(statement.sql.split(EXPANDING_PLACEHOLDER))
    if len(parts) - 1 != len(expanding):
        raise InternalError(
            SQL_GENERATION_FAILED, "a template's expanding placeholders disagree with its positions"
        )
    if not expanding:
        return CompiledTemplate(compiled, positions)
    return CompiledTemplate(compiled, positions, parts, tuple(number for _, number in expanding))


def compile_read(
    query: PlannedEntityQuery,
    resolved: ResolvedBinding,
    dialect: Dialect,
    *,
    result_form: _ResultForm = "row",
    shared_lock: bool = False,
) -> CompiledRead | EmptyRead:
    """Compile one planned Entity Query into a self-contained read.

    ``result_form`` chooses only the materialization contract. Projection membership is
    already present on ``query``; ``shared_lock`` is the read owner's decision
    that the read takes the shared row lock.
    """
    return _compile_read(
        query, resolved, dialect, result_form=result_form, shared_lock=shared_lock, deferred=False
    )


def _compile_read(
    query: PlannedEntityQuery,
    resolved: ResolvedBinding,
    dialect: Dialect,
    *,
    result_form: _ResultForm,
    shared_lock: bool,
    deferred: bool,
) -> CompiledRead | EmptyRead:
    """Lower ``query`` once; a ``deferred`` read binds its page's and its
    predicate's execution values as markers."""
    page_deferred = deferred and query.paging is not None
    captures = isinstance(query.paging, StreamPaging)
    storage = storage_layout_facet_of(resolved.meta)
    facet = inheritance_facet_of(resolved.meta)
    terms = _lowered_terms(query.order_by, _reserved_result_keys(resolved.meta, storage))
    seek = query.paging.seek if isinstance(query.paging, StreamPaging) else None
    two_branches = (
        seek is not None and query.limit is not None and _needs_null_tail(seek, storage, dialect)
    )
    outer_lock = two_branches and shared_lock and dialect.shared_lock_on_outer_seek_read()
    branch_lock = shared_lock and not outer_lock
    read_shape = _plan_read_shape(query, facet, storage, result_form == "instance")
    if isinstance(read_shape, _EmptyReadShape):
        return EMPTY_READ
    statement_plan = _plan_statement(
        query.predicate,
        evaluation_context=_EvaluationContext.SHARING_ALLOWED,
        entity=query.entity,
        meta=resolved.meta,
        facet=facet,
        storage=storage,
        read_shape=read_shape,
        order_terms=query.order_by,
        execution_value_sources=query.execution_value_sources if deferred else None,
    )
    read_shape = statement_plan.read_shape
    assert isinstance(read_shape, (_SingleTableReadPlan, _TpcsUnionReadPlan))
    if shared_lock and isinstance(read_shape, _TpcsUnionReadPlan):
        statement, select_list = _locking_tpcs_union(
            query,
            read_shape,
            statement_plan,
            terms,
            resolved,
            facet,
            storage,
            dialect,
            two_branches=two_branches,
            deferred=page_deferred,
        )
        return CompiledRead(
            statement,
            query.entity.identity,
            query.projection,
            select_list.document_reads,
            select_list.result_contract(
                read_shape, facet, query.projection, terms if captures else ()
            ),
        )
    if shared_lock and isinstance(query.paging, OffsetPaging):
        statement, select_list = _locking_offset_page(
            query,
            read_shape,
            statement_plan,
            terms,
            resolved,
            facet,
            storage,
            dialect,
            deferred=page_deferred,
        )
        return CompiledRead(
            statement,
            query.entity.identity,
            query.projection,
            select_list.document_reads,
            select_list.result_contract(read_shape, facet, query.projection, ()),
        )
    statement, select_list = _render_read_branch(
        query,
        read_shape,
        statement_plan,
        terms,
        resolved,
        facet,
        storage,
        dialect,
        shared_lock=branch_lock,
        null_tail=False,
        deferred=page_deferred,
    )
    if two_branches:
        null_tail, tail_list = _render_read_branch(
            query,
            read_shape,
            statement_plan,
            terms,
            resolved,
            facet,
            storage,
            dialect,
            shared_lock=branch_lock,
            null_tail=True,
            deferred=page_deferred,
        )
        select_list.require_agreement(tail_list)
        statement, select_list = _union_null_tail(
            statement,
            null_tail,
            select_list,
            query,
            read_shape,
            terms,
            resolved,
            facet,
            storage,
            dialect,
            shared_lock=outer_lock,
            deferred=page_deferred,
        )
    return CompiledRead(
        statement,
        query.entity.identity,
        query.projection,
        select_list.document_reads,
        select_list.result_contract(read_shape, facet, query.projection, terms if captures else ()),
    )


def _union_null_tail(
    ordinary: LoweredStatement,
    null_tail: LoweredStatement,
    select_list: _SelectListBuilder,
    query: PlannedEntityQuery,
    read_shape: _SingleTableReadPlan | _TpcsUnionReadPlan,
    terms: tuple[_LoweredTerm, ...],
    resolved: ResolvedBinding,
    facet: InheritanceFacet,
    storage: _StorageLayoutFacet,
    dialect: Dialect,
    *,
    shared_lock: bool,
    deferred: bool,
    identities: Sequence[AttributeIdentity] | None = None,
) -> tuple[LoweredStatement, _SelectListBuilder]:
    """The ordered, capped `union all` of a continuing page's ordinary and
    NULL-tail branches. A ``shared_lock`` union selects payload and coordinates
    from the physical row it locks, which can have changed while it waited. A
    union over concrete Tables projecting only ``identities`` and its
    `family_variant` cells is a locking union's candidate relation."""
    statement_ctx: StatementBuilder[_EntityRowScope] = StatementBuilder(
        resolved, facet, storage, dialect
    )
    outer_alias = "u"
    source = f"(({ordinary.sql}) union all ({null_tail.sql})) {outer_alias}"
    if shared_lock:
        if not isinstance(read_shape, _SingleTableReadPlan):  # pragma: no cover
            raise InternalError(
                SQL_GENERATION_FAILED, "a locking continuation requires a single physical table"
            )
        return _join_back_locking(
            statement_ctx,
            read_shape,
            query,
            terms,
            _DerivedRelation((ordinary, null_tail), source, outer_alias, select_list),
            deferred=deferred,
            outer_cap=True,
        )
    outer_list = (
        select_list.select_through(outer_alias)
        if identities is None
        else select_list.identity_through(outer_alias, identities)
    )
    ordering = ", ".join(
        dialect.null_order(
            dialect.qualified(outer_alias, term.alias), term.term.direction, term.term.nulls
        )
        if term.member.nullable
        else f"{dialect.qualified(outer_alias, term.alias)} {term.term.direction}"
        for term in terms
    )
    statement_ctx.append_fragment(ordinary)
    statement_ctx.append_fragment(null_tail)
    _bind_limit(statement_ctx, query.limit, deferred=deferred)
    statement = statement_ctx.finish(
        f"select {outer_list.sql} from {source} order by {ordering} {dialect.limit_clause()}"
    )
    return _normalize(statement), outer_list


def _needs_null_tail(seek: ResolvedSeek, storage: _StorageLayoutFacet, dialect: Dialect) -> bool:
    """Whether a continuing page needs a NULL-tail branch, with the leading term
    counted as document-resident unless every Table placing it gives it a Column."""
    if not seek.terms:  # pragma: no cover - validated continuations always order by a term
        return False
    placements = tuple(
        placement
        for layout in storage.tables
        if (placement := layout.placement(seek.terms[0].identity)) is not None
    )
    leading_resident = not placements or not all(
        isinstance(placement, _DirectColumn) for placement in placements
    )
    return _emits_null_tail(seek, dialect, leading_resident=leading_resident)


@dataclass(frozen=True, slots=True)
class _DerivedRelation:
    """An unlocked relation a locking read selects its rows through.

    ``fragments`` are its statements in text order, ``source`` its aliased
    ``from`` text, and ``cells`` the select list it projects, which names the
    physical key cells the join back matches on.
    """

    fragments: tuple[LoweredStatement, ...]
    source: str
    alias: str
    cells: _SelectListBuilder


def _join_back_locking(
    ctx: StatementBuilder[_EntityRowScope],
    plan: _SingleTableReadPlan,
    query: PlannedEntityQuery,
    terms: tuple[_LoweredTerm, ...],
    derived: _DerivedRelation,
    *,
    deferred: bool,
    outer_cap: bool,
) -> tuple[LoweredStatement, _SelectListBuilder]:
    """The locking select over ``derived`` (m-sql *Continuation coordinates*,
    *Offset pages*): joined back to the target's base Table as ``t0`` on every
    physical key Column, projecting payload and any coordinates from that locked
    row, ordered over it, and ending with the shared-row lock.

    Its binds follow its text: the projection's, the derived relation's, the
    identity join's encoded keys, then the ordering's. An ``outer_cap`` recaps
    the joined rows, as a two-arm continuation needs; an offset page's window
    already sits inside ``derived`` and must not be applied to the locking
    select, which would lock every row it skips.
    """
    dialect = ctx.dialect
    layout = plan.layout.branches[0].layout
    scope = _EntityRowScope(ctx, query.entity, layout)
    outer_list = _select_list(plan, dialect, scope.alias)
    ctx.bind_structural_all(outer_list.binds)
    _emit_coordinates(outer_list, terms, scope.subject_for, query.paging)
    for fragment in derived.fragments:
        ctx.append_fragment(fragment)
    join_terms: list[str] = []
    for slot in layout.physical_primary_key:
        if not isinstance(slot.contributor, AttributeIdentity):  # pragma: no cover
            raise InternalError(
                SQL_GENERATION_FAILED, "a physical primary-key column must be Attribute-owned"
            )
        alias, neutral_type = derived.cells.selected_scalar(slot.contributor)
        base = dialect.render_scalar(scope.alias, slot.column.name, neutral_type)
        ctx.bind_structural_all(base.binds)
        join_terms.append(f"{dialect.qualified(derived.alias, alias)} = {base.expression_sql}")
    parts = [
        f"select {outer_list.sql}",
        f"from {derived.source} join {ctx.table_sql(layout)} {scope.alias}",
        "on " + " and ".join(join_terms),
        _order_clause(terms, scope.subject_for, dialect),
    ]
    if outer_cap:
        parts.append(dialect.limit_clause())
        _bind_limit(ctx, query.limit, deferred=deferred)
    parts.append(dialect.shared_lock_suffix(scope.alias))
    return _normalize(ctx.finish(" ".join(part for part in parts if part))), outer_list


def _locking_offset_page(
    query: PlannedEntityQuery,
    plan: _SingleTableReadPlan | _TpcsUnionReadPlan,
    statement_plan: _StatementPlan,
    terms: tuple[_LoweredTerm, ...],
    resolved: ResolvedBinding,
    facet: InheritanceFacet,
    storage: _StorageLayoutFacet,
    dialect: Dialect,
    *,
    deferred: bool,
) -> tuple[LoweredStatement, _SelectListBuilder]:
    """A locking offset page (m-sql *Offset pages*): the page's own unlocked
    read, projecting only the physical key, as the candidate relation ``p`` its
    locking select joins back from."""
    if not isinstance(plan, _SingleTableReadPlan):  # pragma: no cover - a union locks apart
        raise InternalError(
            SQL_GENERATION_FAILED, "a locking offset page requires a single physical table"
        )
    candidate, cells = _render_read_branch(
        query,
        plan,
        statement_plan,
        terms,
        resolved,
        facet,
        storage,
        dialect,
        shared_lock=False,
        null_tail=False,
        deferred=deferred,
        identities=True,
    )
    alias = "p"
    return _join_back_locking(
        StatementBuilder(resolved, facet, storage, dialect),
        plan,
        query,
        terms,
        _DerivedRelation((candidate,), f"({candidate.sql}) {alias}", alias, cells),
        deferred=deferred,
        outer_cap=False,
    )


def compile_write_predicate(
    op: TemporallyResolvedPredicate,
    resolved: ResolvedBinding,
    dialect: Dialect,
    target: CompiledEntity,
) -> CompiledPredicate:
    """Render an already-validated write predicate in the form its plan selects:
    unaliased, every occurrence unshared, unless an occurrence reads through a
    shared source; then the selection of the target's physical key from the
    rows it matches, rendered as a read of the target's own Table selects them.
    """
    facet = inheritance_facet_of(resolved.meta)
    storage = storage_layout_facet_of(resolved.meta)
    layout = _table_layout(storage, facet, target.identity)
    statement_plan = _plan_statement(
        op,
        evaluation_context=_EvaluationContext.WRITE_FILTER,
        entity=target,
        meta=resolved.meta,
        facet=facet,
        storage=storage,
    )
    root = statement_plan.root_scopes[None]
    ctx: StatementBuilder[_EntityRowScope] = StatementBuilder(resolved, facet, storage, dialect)
    match statement_plan.write_filter_form:
        case _WriteFilterForm.DIRECT_PREDICATE:
            scope = _EntityRowScope(ctx, target, layout, unaliased=True)
            statement = ctx.finish(
                _render_predicate(
                    statement_plan=statement_plan, scope_id=root, path=(), scope=scope
                )
            )
            return CompiledPredicate(statement.sql, statement.binds, statement)
        case _WriteFilterForm.PRIMARY_KEY_SUBQUERY:
            scope = _EntityRowScope(ctx, target, layout)
            keys = ", ".join(
                scope.own_column(slot.column.name) for slot in layout.physical_primary_key
            )
            parts = [f"select {keys}", f"from {ctx.table_sql(layout)} {scope.alias}"]
            _append_where(parts, _render_selection(statement_plan, root, scope, parts))
            statement = _normalize(ctx.finish(" ".join(parts)))
            return CompiledPredicate(statement.sql, statement.binds, statement, selection=True)
        case None:  # pragma: no cover - a write filter plan always selects its form
            raise InternalError(SQL_GENERATION_FAILED, "a write filter was planned without a form")


def _render_selection(
    statement_plan: _StatementPlan,
    scope_id: _LexicalScopeId,
    scope: _EntityRowScope,
    parts: list[str],
) -> str:
    """Append the joins of lexical plan ``scope_id``'s shared sources to
    ``parts`` and render its predicate beside them, so every alias and bind
    follows the text.

    The read forms selecting from one physical Table or one of its partitions
    share this seam with a readless write's key selection.
    """
    joins = _render_shared_sources(statement_plan, scope_id, scope)
    if joins:
        parts.append(joins)
    return _render_predicate(statement_plan=statement_plan, scope_id=scope_id, path=(), scope=scope)


def _reserved_result_keys(model: Metamodel, storage: _StorageLayoutFacet) -> frozenset[str]:
    """Every result key a read of this model can carry under an authored name.

    The complete reservation set a capture alias is allocated outside of. Two
    authored spellings reach a row: a projected cell named by its own Column
    spelling, and — under Relational Document Layout — the member spelling the
    document fan-out writes each resident member under, which claims no Column
    at all and so is free to spell anything. A cell's `_hex` projection and an
    allocated internal alias are the other two forms, and neither can collide
    with the framework's own prefix.

    Taken over the whole model rather than over one read's projection or one
    member's placement, so a given model allocates the same aliases for every
    read of it; over-reserving costs only the index a capture alias starts from.
    """
    return frozenset(
        chain(
            (slot.column.name for layout in storage.tables for slot in layout.columns),
            (
                member.storage.name
                for entity in model.entities
                for member in (*entity.declared_attributes, *entity.declared_value_objects)
            ),
        )
    )


def _emit_coordinates(
    select_list: _SelectListBuilder,
    terms: tuple[_LoweredTerm, ...],
    subject: _TermSubject,
    paging: Paging | None,
) -> None:
    """Emit this read's hidden coordinate cells, none unless it is a stream page.

    Each captures the expression the ``order by`` clause compares, through the
    same ``subject``, so what a row carries back is what the database ordered
    it by.
    """
    if not isinstance(paging, StreamPaging):
        return
    for term in terms:
        select_list.emit_coordinate(term, subject(term.member).compared)


def _render_seek(
    terms: tuple[_LoweredTerm, ...],
    scope: _EntityRowScope,
    subject: _TermSubject,
    paging: Paging | None,
    ctx: StatementBuilder[_EntityRowScope],
    *,
    null_tail: bool = False,
    deferred: bool,
) -> str:
    """This read's seek fragment, or nothing where it starts at the beginning.

    ``scope`` answers the leading term's Member Placement, which decides whether
    the seek hoists its leading range; it is the scope ``subject`` resolves
    against, asked here rather than there because resolving would bind an
    extraction's path segments ahead of text that may not be emitted.
    """
    if not isinstance(paging, StreamPaging) or paging.seek is None:
        return ""
    if null_tail:
        if not terms:  # pragma: no cover - a NULL tail is selected from its leading term
            raise InternalError(
                SQL_GENERATION_FAILED, "a NULL-tail continuation requires an ordering term"
            )
        return f"{subject(terms[0].member).extraction} is null"
    return _lower_seek(
        paging.seek,
        terms,
        subject,
        ctx,
        leading_resident=bool(terms) and scope.document_resident(terms[0].member),
        deferred=deferred,
    )


def _where_as_conjunct(
    temporal: TemporallyResolvedPredicate, where_sql: str, *, conjoined: bool
) -> str:
    """The selection's `where` fragment, ready to join with `and` to a seek or
    a tag guard.

    An `or` binds looser than the enclosing `and`, so a top-level disjunction
    conjoined with either would silently re-associate the caller's own
    predicate into the framework term's first branch.
    """
    if conjoined and where_sql and disjunctive(temporal.predicate):
        return f"({where_sql})"
    return where_sql


def _append_where(parts: list[str], *fragments: str) -> None:
    """Append one `where` clause over whichever fragments survived."""
    surviving = [fragment for fragment in fragments if fragment]
    if surviving:
        parts.append("where " + " and ".join(surviving))


def _append_read_tail(
    parts: list[str],
    scope: _EntityRowScope,
    terms: tuple[_LoweredTerm, ...],
    subject: _TermSubject,
    limit: int | None,
    shared_lock: bool,
    *,
    deferred: bool,
    paging: Paging | None,
) -> None:
    """Append the ``order by`` / ``limit`` / ``offset`` / shared-lock tail (m-sql)
    to the select reading ``scope``'s rows: a single-table read, or the outer
    select over a partitioned or union read. Only an offset page carries
    ``offset``, directly after its ``limit``.

    An ordering key that omitted `direction` or `nulls` already carries the
    schema defaults `asc` and `last` by the time it reaches here.

    An ordering key over a document-resident member lowers through the same
    extraction and typed-cast seams a predicate over it does (`m-sql`), which is
    what keeps one ordering answer the same under either layout: the six
    text-compared spellings order as their values do, and everything else orders
    inside the engine's own type system through the cast.
    """
    ordering = _order_clause(terms, subject, scope.dialect)
    if ordering:
        parts.append(ordering)
    if limit is not None:
        parts.append(scope.dialect.limit_clause())
        _bind_limit(scope.ctx, limit, deferred=deferred)
        if isinstance(paging, OffsetPaging):
            parts.append(scope.dialect.offset_clause())
            if deferred:
                scope.ctx.bind_deferred(("offset",), PAGE_WINDOW)
            else:
                scope.ctx.bind_structural(paging.offset)
    if shared_lock:
        # The shared-row-lock suffix is the last thing in the statement (after any
        # `where` / `order by` / `limit`).
        parts.append(scope.dialect.shared_lock_suffix(scope.alias))


def _bind_limit[RowScope](
    ctx: StatementBuilder[RowScope], limit: int | None, *, deferred: bool
) -> None:
    """Bind a read's ``limit``; a ``deferred`` read leaves its page's cap to rendering."""
    if deferred:
        ctx.bind_deferred(("limit",), PAGE_WINDOW)
    else:
        ctx.bind_structural(limit)


def _render_read_branch(
    query: PlannedEntityQuery,
    plan: _SingleTableReadPlan | _TpcsUnionReadPlan,
    statement_plan: _StatementPlan,
    terms: tuple[_LoweredTerm, ...],
    resolved: ResolvedBinding,
    facet: InheritanceFacet,
    storage: _StorageLayoutFacet,
    dialect: Dialect,
    *,
    shared_lock: bool,
    null_tail: bool,
    deferred: bool,
    identities: bool = False,
) -> tuple[LoweredStatement, _SelectListBuilder]:
    """Render one ordinary or NULL-tail branch of ``query`` from its one physical
    plan and one statement plan, through builders of this branch's own: its
    statement and its outermost select list.

    The finalized physical shape decides the renderer. An ``identities`` read
    projects only its physical key, as a locking offset page's candidate
    relation does.
    """
    entity = query.entity
    paging = query.paging
    limit = query.limit
    match plan:
        case _TpcsUnionReadPlan():
            return _render_tpcs_union_read(
                plan,
                statement_plan,
                entity,
                terms,
                paging,
                limit,
                resolved,
                facet,
                storage,
                dialect,
                null_tail,
                deferred=deferred,
            )
        case _SingleTableReadPlan(variant="tph-partitioned"):
            return _render_tph_partitioned_read(
                plan,
                statement_plan,
                entity,
                terms,
                paging,
                limit,
                resolved,
                facet,
                storage,
                dialect,
                shared_lock,
                null_tail,
                deferred=deferred,
                identities=identities,
            )
        case _SingleTableReadPlan():
            return _render_single_table_read(
                plan,
                statement_plan,
                entity,
                terms,
                paging,
                limit,
                resolved,
                facet,
                storage,
                dialect,
                shared_lock,
                null_tail,
                deferred=deferred,
                identities=identities,
            )


def _agreed(first: _SelectListBuilder | None, branch: _SelectListBuilder) -> _SelectListBuilder:
    """The select list one union's branches share, once ``branch`` agrees with
    the ``first`` branch's."""
    if first is None:
        return branch
    first.require_agreement(branch)
    return first


def _select_list(
    plan: _SingleTableReadPlan, dialect: Dialect, alias: str, *, document_pairs: bool = True
) -> _SelectListBuilder:
    select_list = _SelectListBuilder(dialect, document_pairs=document_pairs)
    for column in plan.columns:
        select_list.emit(column, table_alias=alias)
    return select_list


def _identity_list(
    plan: _SingleTableReadPlan, layout: _TableLayout, dialect: Dialect, alias: str
) -> _SelectListBuilder:
    """The cells of ``layout``'s physical key, in key order, as ``plan`` selects them."""
    columns = {column.contributor: column for column in plan.columns}
    select_list = _SelectListBuilder(dialect)
    for slot in layout.physical_primary_key:
        column = columns.get(slot.contributor)
        if column is None:  # pragma: no cover - a read selects its own physical key
            raise InternalError(
                SQL_GENERATION_FAILED, f"{slot.column.name}: a read selects no such key column"
            )
        select_list.emit(column, table_alias=alias)
    return select_list


def _render_single_table_read(
    plan: _SingleTableReadPlan,
    statement_plan: _StatementPlan,
    entity: CompiledEntity,
    terms: tuple[_LoweredTerm, ...],
    paging: Paging | None,
    limit: int | None,
    resolved: ResolvedBinding,
    facet: InheritanceFacet,
    storage: _StorageLayoutFacet,
    dialect: Dialect,
    shared_lock: bool,
    null_tail: bool,
    *,
    deferred: bool,
    identities: bool,
) -> tuple[LoweredStatement, _SelectListBuilder]:
    """Render one SELECT over the plan's one Table (m-sql "Inheritance —
    table-per-hierarchy lowering" and "… — table-per-concrete-subtype
    lowering"): select list, user predicate, seek, the plan's framework tag
    guard where it has one, then the clause tail, each binding in that order.

    The resolution scope's Entity stays the queried ``entity`` even where the
    Table is one concrete's, so an abstract position narrowed to that concrete
    still resolves Attributes across its family.
    """
    ctx: StatementBuilder[_EntityRowScope] = StatementBuilder(resolved, facet, storage, dialect)
    scope = _EntityRowScope(ctx, entity, _table_layout(storage, facet, plan.concrete_types[0]))
    select_list = (
        _identity_list(plan, scope.layout, dialect, scope.alias)
        if identities
        else _select_list(plan, dialect, scope.alias)
    )
    ctx.bind_structural_all(select_list.binds)
    _emit_coordinates(select_list, terms, scope.subject_for, paging)
    parts = [f"select {select_list.sql}", f"from {ctx.table_sql(plan.root_table)} {scope.alias}"]
    where_sql = _render_selection(statement_plan, statement_plan.root_scopes[None], scope, parts)
    seek_sql = _render_seek(
        terms, scope, scope.subject_for, paging, ctx, null_tail=null_tail, deferred=deferred
    )
    conjoined = bool(seek_sql) or plan.tag_guard is not None
    where_terms = [
        _where_as_conjunct(statement_plan.predicate, where_sql, conjoined=conjoined),
        seek_sql,
    ]
    if plan.tag_guard is not None:
        # Bound after the user predicate and the seek have pushed their own
        # binds (m-sql "Grouped branch predicates": branch predicate first,
        # then tag).
        tag_sql, tag_binds = _tph_tag_guard(scope, facet, plan.tag_guard)
        where_terms.append(tag_sql)
        ctx.bind_framework_all(tag_binds)
    _append_where(parts, *where_terms)
    _append_read_tail(
        parts, scope, terms, scope.subject_for, limit, shared_lock, deferred=deferred, paging=paging
    )
    return _normalize(ctx.finish(" ".join(parts))), select_list


def _render_tph_partitioned_read(
    plan: _SingleTableReadPlan,
    statement_plan: _StatementPlan,
    entity: CompiledEntity,
    terms: tuple[_LoweredTerm, ...],
    paging: Paging | None,
    limit: int | None,
    resolved: ResolvedBinding,
    facet: InheritanceFacet,
    storage: _StorageLayoutFacet,
    dialect: Dialect,
    shared_lock: bool,
    null_tail: bool,
    *,
    deferred: bool,
    identities: bool,
) -> tuple[LoweredStatement, _SelectListBuilder]:
    """Render one tag-disjoint branch per selected TPH document variant."""
    branch_sqls: list[str] = []
    branches: list[LoweredStatement] = []
    branch_list: _SelectListBuilder | None = None
    layout = _table_layout(storage, facet, entity.identity)
    key_columns = tuple(slot.column.name for slot in layout.physical_primary_key)
    for branch_index, concrete in enumerate(plan.concrete_types):
        branch_ctx: StatementBuilder[_EntityRowScope] = StatementBuilder(
            resolved, facet, storage, dialect
        )
        base_scope = _EntityRowScope(
            branch_ctx,
            entity,
            layout,
            alias=f"t{branch_index + 1}" if shared_lock else "t0",
        )
        tag = _TagPredicate(
            _tag_column(layout, _entity_view(facet, entity.identity).root),
            (concrete,),
        )
        tag_sql, tag_binds = _tph_tag_guard(base_scope, facet, tag)
        tagged_alias = f"p{branch_index + 1}"
        fence_sql, fence_binds = dialect.optimizer_fence()
        table = branch_ctx.table_sql(plan.root_table)
        tagged = f"select * from {table} {base_scope.alias} where {tag_sql} {fence_sql}"
        branch_scope = _EntityRowScope(branch_ctx, entity, layout, alias=tagged_alias)
        if shared_lock:
            projection = ", ".join(
                dialect.qualified(branch_scope.alias, column) for column in key_columns
            )
        else:
            selected = _select_list(
                plan, dialect, branch_scope.alias, document_pairs=not terms and limit is None
            )
            branch_list = _agreed(branch_list, selected)
            branch_ctx.bind_structural_all(selected.binds)
            projection = selected.sql
        branch_ctx.bind_framework_all(tag_binds)
        branch_ctx.bind_framework_all(fence_binds)
        parts = [f"select {projection}", f"from ({tagged}) {tagged_alias}"]
        inner = _render_selection(
            statement_plan, statement_plan.root_scopes[concrete], branch_scope, parts
        )
        if inner:
            parts.append(f"where {inner}")
        branch_sql = " ".join(parts)
        branch_sqls.append(branch_sql)
        branches.append(branch_ctx.finish(branch_sql))

    union = " union all ".join(branch_sqls)
    if shared_lock:
        statement_ctx: StatementBuilder[_EntityRowScope] = StatementBuilder(
            resolved, facet, storage, dialect
        )
        outer_scope = _EntityRowScope(statement_ctx, entity, layout)
        select_list = _select_list(plan, dialect, outer_scope.alias)
        statement_ctx.bind_structural_all(select_list.binds)
        _emit_coordinates(select_list, terms, outer_scope.subject_for, paging)
        join_terms = " and ".join(
            f"{dialect.qualified('u', column)} = {dialect.qualified(outer_scope.alias, column)}"
            for column in key_columns
        )
        parts = [
            f"select {select_list.sql}",
            f"from {statement_ctx.table_sql(plan.root_table)} {outer_scope.alias}",
            f"join ({union}) u on {join_terms}",
        ]
        for branch in branches:
            statement_ctx.append_fragment(branch)
        _append_where(
            parts,
            _render_seek(
                terms,
                outer_scope,
                outer_scope.subject_for,
                paging,
                statement_ctx,
                null_tail=null_tail,
                deferred=deferred,
            ),
        )
        _append_read_tail(
            parts,
            outer_scope,
            terms,
            outer_scope.subject_for,
            limit,
            shared_lock,
            deferred=deferred,
            paging=paging,
        )
        return _normalize(statement_ctx.finish(" ".join(parts))), select_list

    if branch_list is None:  # pragma: no cover - a position names at least one concrete
        raise InternalError(SQL_GENERATION_FAILED, "a partitioned read selects no variant")
    if not terms and limit is None:
        statement_ctx = StatementBuilder(resolved, facet, storage, dialect)
        for branch in branches:
            statement_ctx.append_fragment(branch)
        return _normalize(statement_ctx.finish(union)), branch_list

    statement_ctx = StatementBuilder(resolved, facet, storage, dialect)
    outer_scope = _EntityRowScope(
        statement_ctx, entity, layout, alias="u", wrapped=branch_list.scalar_cells()
    )
    key = tuple(slot.contributor for slot in layout.physical_primary_key)
    select_list = branch_list.select_through(outer_scope.alias, only=key if identities else None)
    _emit_coordinates(select_list, terms, outer_scope.subject_for, paging)
    parts = [f"select {select_list.sql}", f"from ({union}) {outer_scope.alias}"]
    for branch in branches:
        statement_ctx.append_fragment(branch)
    _append_where(
        parts,
        _render_seek(
            terms,
            outer_scope,
            outer_scope.subject_for,
            paging,
            statement_ctx,
            null_tail=null_tail,
            deferred=deferred,
        ),
    )
    _append_read_tail(
        parts,
        outer_scope,
        terms,
        outer_scope.subject_for,
        limit,
        False,
        deferred=deferred,
        paging=paging,
    )
    return _normalize(statement_ctx.finish(" ".join(parts))), select_list


def _render_tpcs_union_read(
    plan: _TpcsUnionReadPlan,
    statement_plan: _StatementPlan,
    entity: CompiledEntity,
    terms: tuple[_LoweredTerm, ...],
    paging: Paging | None,
    limit: int | None,
    resolved: ResolvedBinding,
    facet: InheritanceFacet,
    storage: _StorageLayoutFacet,
    dialect: Dialect,
    null_tail: bool,
    *,
    deferred: bool,
    lock: bool = False,
    candidates: str | None = None,
    identities: bool = False,
) -> tuple[LoweredStatement, _SelectListBuilder]:
    """Render a table-per-concrete-subtype `union all` read (m-sql "Inheritance —
    table-per-concrete-subtype lowering").

    Each branch gets a FRESH ``StatementBuilder``: that is the whole mechanism behind a branch
    restarting its own alias scheme at `t0`, and behind the per-branch binds being
    separable so they concatenate in the plan's canonical branch order.

    A `union all` has no clause tail of its own, so an ordered or limited read
    wraps it as the derived table ``u`` and applies the tail against the union's
    own result aliases — the shape a table-per-hierarchy partitioned read already
    uses. The caller's predicate still lowers INSIDE each branch, where the branch
    layout is what resolves a member's column; the result-shape tail, the hidden
    capture cells, and the seek all move outward together, because a coordinate
    is measured against the very expression the union is ORDERED by. An
    unordered, uncapped read emits the bare union, unchanged.

    A ``lock`` encloses each branch in a derived table ``p1``, ``p2``, … whose
    select ends with the shared-row lock, since no dialect locks a union (m-sql
    *Locking union read*). A read over the ``candidates`` relation is the
    join-back of a capped locking union: each branch matches its Table's rows to
    the candidate identities instead of lowering the predicate, and the union is
    ordered but neither seeks nor caps, which the candidates did. An
    ``identities`` read projects only the key and `family_variant` cells, as
    such a candidate relation does.
    """
    capped = limit is not None and candidates is None
    wrapped = bool(terms) or capped
    branch_sqls: list[str] = []
    branch_statements: list[LoweredStatement] = []
    union_list: _SelectListBuilder | None = None
    for index, branch in enumerate(plan.branches, 1):
        branch_ctx: StatementBuilder[_EntityRowScope] = StatementBuilder(
            resolved, facet, storage, dialect
        )
        branch_scope = _EntityRowScope(
            branch_ctx, entity, _table_layout(storage, facet, branch.identity)
        )
        branch_list = _SelectListBuilder(dialect, document_pairs=not wrapped)
        for column in branch.columns:
            branch_list.emit_branch(column, table_alias=branch_scope.alias)
        branch_list.emit_variant(branch.variant)
        union_list = _agreed(union_list, branch_list)
        branch_ctx.bind_structural_all(branch_list.binds)
        parts = [f"select {branch_list.sql}"]
        _append_branch_rows(plan, statement_plan, branch, branch_scope, candidates, parts)
        branch_sql = " ".join(parts)
        if lock:
            lock_sql = dialect.shared_lock_suffix(branch_scope.alias)
            branch_sql = f"select * from ({branch_sql} {lock_sql}) p{index}"
        branch_sqls.append(branch_sql)
        branch_statements.append(branch_ctx.finish(branch_sql))
    if union_list is None:  # pragma: no cover - a union position has several concretes
        raise InternalError(
            SQL_GENERATION_FAILED, "a table-per-concrete-subtype union selects no branch"
        )

    union = " union all ".join(branch_sqls)
    if not wrapped:
        statement_ctx = StatementBuilder(resolved, facet, storage, dialect)
        for branch in branch_statements:
            statement_ctx.append_fragment(branch)
        return _normalize(statement_ctx.finish(union)), union_list

    # The outer select brackets the union in the emitted text — its capture
    # cells precede every branch and its tail follows them all — so its binds
    # are accumulated as two fragments and spliced on either side of the
    # branches. One context for the whole outer select would push both halves
    # after the branches and send branch data to a capture-cell placeholder.
    outer_layout = _table_layout(storage, facet, plan.branches[0].identity)
    capture_ctx: StatementBuilder[_EntityRowScope] = StatementBuilder(
        resolved, facet, storage, dialect
    )
    capture_scope = _EntityRowScope(capture_ctx, entity, outer_layout, alias="u")
    tail_ctx: StatementBuilder[_EntityRowScope] = StatementBuilder(
        resolved, facet, storage, dialect
    )
    outer_scope = _EntityRowScope(tail_ctx, entity, outer_layout, alias="u")
    tail_subject = _tpcs_subject(plan, outer_scope)
    if identities:
        select_list = union_list.identity_through(outer_scope.alias, _union_key(plan))
    else:
        select_list = union_list.select_through(outer_scope.alias)
        _emit_coordinates(select_list, terms, _tpcs_subject(plan, capture_scope), paging)
    outer_parts = [f"select {select_list.sql}", f"from ({union}) {outer_scope.alias}"]
    if candidates is None:
        _append_where(
            outer_parts,
            _render_seek(
                terms,
                outer_scope,
                tail_subject,
                paging,
                tail_ctx,
                null_tail=null_tail,
                deferred=deferred,
            ),
        )
    _append_read_tail(
        outer_parts,
        outer_scope,
        terms,
        tail_subject,
        limit if capped else None,
        False,
        deferred=deferred,
        paging=paging,
    )
    statement_ctx = StatementBuilder(resolved, facet, storage, dialect)
    statement_ctx.append_fragment(capture_ctx.finish(""))
    for branch in branch_statements:
        statement_ctx.append_fragment(branch)
    statement_ctx.append_fragment(tail_ctx.finish(""))
    statement = _normalize(statement_ctx.finish(" ".join(outer_parts)))
    return statement, select_list


def _append_branch_rows(
    plan: _TpcsUnionReadPlan,
    statement_plan: _StatementPlan,
    branch: _TpcsUnionBranchPlan,
    scope: _EntityRowScope,
    candidates: str | None,
    parts: list[str],
) -> None:
    """Append what selects one union branch's rows: its Table under the
    caller's predicate, or its Table joined to the ``candidates`` relation."""
    table = f"{scope.table_sql(branch.table)} {scope.alias}"
    if candidates is not None:
        parts.append(f"from {candidates} join {table}")
        parts.append("on " + _candidate_match(plan, scope, candidates, branch.variant))
        return
    parts.append(f"from {table}")
    where_sql = _render_selection(
        statement_plan, statement_plan.root_scopes[branch.identity], scope, parts
    )
    if where_sql:
        parts.append(f"where {where_sql}")


def _union_key(plan: _TpcsUnionReadPlan) -> tuple[AttributeIdentity, ...]:
    """The contributors of the physical key every branch's Table shares."""
    key: list[AttributeIdentity] = []
    for slot in plan.layout.branches[0].layout.physical_primary_key:
        if not isinstance(slot.contributor, AttributeIdentity):  # pragma: no cover
            raise InternalError(
                SQL_GENERATION_FAILED, "a physical primary-key column must be Attribute-owned"
            )
        key.append(slot.contributor)
    return tuple(key)


def _candidate_match(
    plan: _TpcsUnionReadPlan, scope: _EntityRowScope, candidates: str, variant: str
) -> str:
    """The join of ``scope``'s Table to the candidate identities: every physical
    key Column, compared through the encoding the union's result alias carries
    it in, then the candidate's `family_variant` against this branch's own
    variant literal, so a key another concrete's Table stores is never matched."""
    dialect = scope.dialect
    terms: list[str] = []
    types = {column.contributor: column.type for column in plan.branches[0].columns}
    for slot, contributor in zip(scope.layout.physical_primary_key, _union_key(plan), strict=True):
        neutral_type = types[contributor]
        if neutral_type is None:  # pragma: no cover - formation types every key Attribute
            raise InternalError(SQL_GENERATION_FAILED, "a physical key Column has no type")
        base = dialect.render_scalar(scope.alias, slot.column.name, neutral_type)
        scope.ctx.bind_structural_all(base.binds)
        alias = plan.column_of(contributor).result_alias
        terms.append(f"{dialect.qualified(candidates, alias)} = {base.expression_sql}")
    terms.append(f"{dialect.qualified(candidates, 'family_variant')} = '{variant}'")
    return " and ".join(terms)


def _locking_tpcs_union(
    query: PlannedEntityQuery,
    plan: _TpcsUnionReadPlan,
    statement_plan: _StatementPlan,
    terms: tuple[_LoweredTerm, ...],
    resolved: ResolvedBinding,
    facet: InheritanceFacet,
    storage: _StorageLayoutFacet,
    dialect: Dialect,
    *,
    two_branches: bool,
    deferred: bool,
) -> tuple[LoweredStatement, _SelectListBuilder]:
    """A table-per-concrete-subtype union read under the shared row lock (m-sql
    *Locking union read*).

    An uncapped read locks inside each branch's enclosure. A capped read cannot,
    since each branch would lock every row it selects rather than those the cap
    keeps: it selects its window in the unlocked candidate relation ``p``, the
    read's own unlocked statement projecting only identities, and each branch
    joins its Table back to it and locks what it matches. The candidates bind
    first, because ``with p as (…)`` opens the statement.
    """

    def render(
        *,
        null_tail: bool = False,
        lock: bool = False,
        candidates: str | None = None,
        identities: bool = False,
    ) -> tuple[LoweredStatement, _SelectListBuilder]:
        return _render_tpcs_union_read(
            plan,
            statement_plan,
            query.entity,
            terms,
            query.paging,
            query.limit,
            resolved,
            facet,
            storage,
            dialect,
            null_tail,
            deferred=deferred,
            lock=lock,
            candidates=candidates,
            identities=identities,
        )

    if query.limit is None:
        return render(lock=True)
    if two_branches:
        ordinary, ordinary_list = render()
        null_tail, tail_list = render(null_tail=True)
        ordinary_list.require_agreement(tail_list)
        candidate, _ = _union_null_tail(
            ordinary,
            null_tail,
            ordinary_list,
            query,
            plan,
            terms,
            resolved,
            facet,
            storage,
            dialect,
            shared_lock=False,
            deferred=deferred,
            identities=_union_key(plan),
        )
    else:
        candidate, _ = render(identities=True)
    alias = "p"
    body, select_list = render(lock=True, candidates=alias)
    ctx: StatementBuilder[_EntityRowScope] = StatementBuilder(resolved, facet, storage, dialect)
    ctx.append_fragment(candidate)
    ctx.append_fragment(body)
    return _normalize(ctx.finish(f"with {alias} as ({candidate.sql}) {body.sql}")), select_list


def _tpcs_subject(plan: _TpcsUnionReadPlan, scope: _EntityRowScope) -> _TermSubject:
    """How a wrapped union resolves one Continuation Order term.

    One thing differs from the generic scope resolver: a member is named by the
    result alias every branch projects it under rather than by any one branch's
    physical spelling, because the union is the ordered relation and a colliding
    spelling reaches it only through its allocated alias. That alias also
    carries what the branch already rendered into it, so a `bytes` member is a
    hex-encoded TEXT expression under the union and compares — and rebinds — as
    the codec's own text rather than as octets.

    The positional rule (`m-object-query`) admits a Sort Key only over a member
    applicable to every concrete in the active position, so a legal key is owned
    by every branch and never meets that branch's typed `NULL` placeholder.
    """
    return lambda attribute: _tpcs_order_subject(plan, scope, attribute)


def _tpcs_order_subject(
    plan: _TpcsUnionReadPlan, scope: _EntityRowScope, attribute: AttributeMetadata
) -> _MemberSubject:
    """The expression a wrapped union's ordering key compares, against the union alias.

    Member Placement decides which contributor the union column belongs to, exactly
    as it does inside a branch: a `DirectColumn` member claims its own, while a
    `DocumentPath` member claims none and rides the slot the placement names. A
    Relational Document Layout is declared by the family root, so every branch
    places such a member at the same path inside the one Structured Column the union
    projects, and the extraction is built once here rather than per branch.
    """
    placement = scope.layout.placement(attribute.identity)
    document = placement if isinstance(placement, _DocumentPath) else None
    column = plan.column_of(attribute.identity if document is None else document.slot.contributor)
    reference = scope.dialect.qualified(scope.alias, column.result_alias)
    if document is None:
        return _MemberSubject(
            reference,
            reference,
            attribute.type,
            document_resident=False,
            text_compared=isinstance(attribute.type, Bytes),
        )
    extraction, path_binds = scope.dialect.nested_extract(reference, document.path)
    scope.ctx.bind_structural_all(path_binds)
    return _MemberSubject(
        extraction,
        scope.dialect.nested_cast(extraction, attribute.type),
        attribute.type,
        document_resident=True,
        text_compared=is_text_compared(attribute.type),
    )


def _normalize(statement: LoweredStatement) -> LoweredStatement:
    """Assert the emitted SQL is already the m-sql canonical fixed point.

    The compiler emits canonical form directly (single-space separation,
    lowercase keywords, alias-qualified columns), so normalization is the
    idempotence check the m-sql contract fixes rather than a rewrite. A stray
    double space would mean a lowering bug, so it is collapsed and asserted.
    """
    collapsed = " ".join(statement.sql.split())
    if collapsed != statement.sql:  # pragma: no cover - defends against a lowering bug
        raise InternalError(
            SQL_GENERATION_FAILED, f"emitted SQL is not canonical: {statement.sql!r}"
        )
    return statement
