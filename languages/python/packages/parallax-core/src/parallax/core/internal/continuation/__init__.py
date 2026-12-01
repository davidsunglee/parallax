from __future__ import annotations

from dataclasses import dataclass, replace
from typing import Final

from parallax.core.internal.base import InternalError
from parallax.core.internal.inheritance import InheritanceEntityView, inheritance_facet_of
from parallax.core.internal.metamodel import (
    AttributeIdentity,
    AttributeMetadata,
    CompiledEntity,
    Metamodel,
)
from parallax.core.internal.object_query._resolved import (
    ContinuationCoordinate,
    ContinuationTerm,
    OffsetPaging,
    Paging,
    ResolvedObjectQuery,
    ResolvedOrderTerm,
    ResolvedSeek,
    StreamPaging,
    derive_page,
    resolved_order_term,
)
from parallax.core.internal.temporal_read import (
    TemporalShape,
    ranked_axes,
    scans_resolved_axis,
    temporal_facet_of,
)

__all__ = ["ContinuationPlan", "plan"]


CONTINUATION_PLANNING_FAILED: Final = "continuation-planning-failed"
"""A page node cannot be composed from what the accepted model and the plan's
own coordinates guarantee."""


@dataclass(frozen=True, slots=True)
class _Term:
    """One Continuation Order term, in both spellings one page needs of it.

    ``resolved`` is the ordering clause the page node carries; ``portable`` is
    the same term as the seek reads it. Both are derived here from one
    resolution of the member, so the clause a page orders by and the branch tree
    m-sql expands cannot disagree about a term's direction or Null Placement.
    """

    member: AttributeMetadata
    resolved: ResolvedOrderTerm
    portable: ContinuationTerm

    @property
    def identity(self) -> AttributeIdentity:
        return self.member.identity


class ContinuationPlan:
    """One query's page nodes, in the Continuation Order it advances by.

    Holds none of a stream's state: it answers nodes off the query and terms
    :func:`plan` formed it from, while the cursor, the delivered count, and the
    exhaustion verdict all belong to the loop that consumes it. Nothing mutates
    it, so two pages of one plan are two values and the plan is the same
    afterwards.
    """

    __slots__ = ("_milestones", "_model", "_query", "_terms")

    def __init__(
        self,
        model: Metamodel,
        query: ResolvedObjectQuery,
        terms: tuple[_Term, ...],
        milestones: TemporalShape | None,
    ) -> None:
        self._model = model
        self._query = query
        self._terms = terms
        self._milestones = milestones

    @property
    def milestones(self) -> TemporalShape | None:
        """The Temporal Shape whose As-Of Axis starts the order appends for a
        milestone-set read, and ``None`` for a read at one instant."""
        return self._milestones

    def stream_page(
        self, *, after: ContinuationCoordinate | None = None, limit: int
    ) -> ResolvedObjectQuery:
        """One page of a streamed delivery: the caller's query, ordered, capped
        at ``limit``, and capturing the coordinates a later page advances from.

        Without ``after`` the page starts at the beginning and admits every root
        the caller's own predicate does. With it, the page admits only the roots
        the Continuation Order places after the root that stood at ``after``.
        """
        return self._page(StreamPaging(seek=self._seek_after(after)), limit=limit)

    def offset_page(self, offset: int, *, limit: int) -> ResolvedObjectQuery:
        """One page of a paged delivery: the caller's query, ordered, skipping
        ``offset`` roots, capped at ``limit``, and capturing nothing."""
        return self._page(OffsetPaging(offset), limit=limit)

    def ordered(self) -> ResolvedObjectQuery:
        """The query in Continuation Order, retaining any authored limit."""
        return replace(self._query, order_by=tuple(term.resolved for term in self._terms))

    def _seek_after(self, after: ContinuationCoordinate | None) -> ResolvedSeek | None:
        """The seek past ``after``, or none from the beginning.

        The coordinate is the whole Continuation Order's worth of carriers the
        database evaluated for that root, positionally — never a selection a
        caller assembled, and never anything materialization decoded. It is
        carried into the node opaquely: this plan states which terms the seek
        is measured against and in what precedence, and m-sql expands that into
        the comparisons a page actually admits roots through.
        """
        if after is None:
            return None
        if len(after.carriers) != len(self._terms):
            raise InternalError(
                CONTINUATION_PLANNING_FAILED,
                f"the Continuation Order has {len(self._terms)} term(s) and the coordinate "
                f"carries {len(after.carriers)}",
            )
        return ResolvedSeek(tuple(term.portable for term in self._terms), after)

    def _page(self, paging: Paging, *, limit: int) -> ResolvedObjectQuery:
        return derive_page(
            self._query,
            paging=paging,
            order_by=tuple(term.resolved for term in self._terms),
            limit=limit,
        )


def plan(
    query: ResolvedObjectQuery, model: Metamodel, *, milestones: TemporalShape | None = None
) -> ContinuationPlan:
    """``query``'s page plan against ``model``, in its Continuation Order.

    The Continuation Order is the query's authored Sort Keys in the precedence it
    declares, followed by ``entity``'s family-declared primary key ascending and
    then — for a milestone-set (``history`` / ``asOfRange``) read — the milestone
    edge ascending, each appended only where no Sort Key already named it.

    The primary key alone is total for a single-instant read, where one key
    stands behind one result root. A milestone-set read returns one root per
    milestone, so several roots share one key and the key is no longer total by
    itself; what separates them is the milestone each stands at, which is the
    family's own As-Of Axis starts in canonical axis rank — Valid Time before
    Transaction Time. Every one of those is an ordinary Attribute, so the edge
    lowers and seeks exactly as an authored Sort Key does.

    A caller that already resolved a milestone-set read's Temporal Shape can
    supply it as ``milestones``.
    """
    entity = query.root
    key = _family_view(entity, model).primary_key.identity
    if milestones is None:
        milestones = _milestones(query, model)
    edge = () if milestones is None else (axis.start_attribute for axis in ranked_axes(milestones))
    terms = [_term_from_resolved(term) for term in query.order_by]
    for identity in (key, *edge):
        if all(term.identity != identity for term in terms):
            terms.append(
                _term_from_resolved(
                    resolved_order_term(_attribute(identity, model), direction="asc", nulls="last")
                )
            )
    return ContinuationPlan(model, query, tuple(terms), milestones)


def _milestones(query: ResolvedObjectQuery, model: Metamodel) -> TemporalShape | None:
    """The Temporal Shape of a read scanning an As-Of Axis; ``None`` at one instant."""
    if not scans_resolved_axis(query.temporal):
        return None
    shape = temporal_facet_of(model).shape(query.root.identity)
    if shape is None:  # pragma: no cover - the Temporal Facet covers every accepted Entity
        raise InternalError(
            CONTINUATION_PLANNING_FAILED,
            f"{query.root.identity.canonical}: the model declares no Temporal Shape",
        )
    return shape


def _term_from_resolved(term: ResolvedOrderTerm) -> _Term:
    member = term.member
    return _Term(
        member=member,
        resolved=term,
        portable=ContinuationTerm(
            identity=member.identity,
            direction=term.direction,
            nulls=term.nulls,
            nullable=member.nullable,
        ),
    )


def _attribute(identity: AttributeIdentity, model: Metamodel) -> AttributeMetadata:
    """The Attribute an appended term orders by, resolved at its declaring
    Entity's own position."""
    entity = model.entity(identity.entity)
    attribute = None if entity is None else _applicable(entity, identity.name, model)
    if attribute is None:  # pragma: no cover - the term's identity names an accepted member
        raise InternalError(
            CONTINUATION_PLANNING_FAILED, f"{identity}: the model declares no such Attribute"
        )
    return attribute


def _applicable(entity: CompiledEntity, name: str, model: Metamodel) -> AttributeMetadata | None:
    position = inheritance_facet_of(model).entity(entity.identity)
    inherited = None if position is None else position.applicable_attribute(name)
    return inherited or entity.attribute(name)


def _family_view(entity: CompiledEntity, model: Metamodel) -> InheritanceEntityView:
    position = inheritance_facet_of(model).entity(entity.identity)
    if position is None:  # pragma: no cover - the Inheritance Facet covers every accepted Entity
        raise InternalError(
            CONTINUATION_PLANNING_FAILED,
            f"{entity.identity.canonical}: the model declares no such Entity",
        )
    return position
