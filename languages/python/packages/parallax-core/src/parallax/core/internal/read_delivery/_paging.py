from __future__ import annotations

from dataclasses import dataclass, replace

from parallax.core.internal.continuation import ContinuationPlan
from parallax.core.internal.metamodel import AttributeIdentity
from parallax.core.internal.object_query._resolved import ContinuationCoordinate

__all__ = [
    "ContinuationTie",
    "PageOutcome",
    "PageRequest",
    "StreamPlan",
    "StreamPosition",
    "check_offset",
    "check_size",
    "page_outcome",
    "stream_page_outcome",
]


def check_size(size: object) -> None:
    """Refuse anything but a positive built-in ``int`` page size.

    ``type(x) is not int`` is an IDENTITY check, so nothing is coerced and
    ``True`` is not the size 1.
    """
    if type(size) is not int or size < 1:
        raise ValueError(f"size requires a positive built-in int (got {size!r})")


def check_offset(offset: object) -> None:
    """Refuse anything but a nonnegative built-in ``int`` offset, as
    :func:`check_size` refuses a size."""
    if type(offset) is not int or offset < 0:
        raise ValueError(f"offset requires a nonnegative built-in int (got {offset!r})")


@dataclass(frozen=True, slots=True)
class PageRequest:
    """How many roots one page asks for, and how its answer is to be read.

    ``lookahead`` is the whole difference between the two kinds of page. With
    one, ``size`` is a root MORE than the page may deliver, so a full result
    means "one more root exists" and a short one proves exhaustion outright. On
    a final page there is no such root to ask for, and a full result proves
    nothing about what follows — the authored limit settles it instead.

    ``preceding`` counts the roots before this page — delivered by a stream, or
    skipped by an offset — because the limit's remainder and a tie's ordinal
    both count from the start of the result rather than from the start of this
    page. A page starting at or past the limit asks for nothing.
    """

    size: int
    lookahead: bool
    preceding: int

    @classmethod
    def for_page(cls, size: int, limit: int | None, preceding: int) -> PageRequest:
        if limit is None or limit - preceding > size:
            return cls(size=size + 1, lookahead=True, preceding=preceding)
        return cls(size=max(limit - preceding, 0), lookahead=False, preceding=preceding)


@dataclass(frozen=True, slots=True)
class ContinuationTie:
    """Two adjacent roots one page's statement evaluated to ONE coordinate.

    The Continuation Order is total over storage the model describes, so this is
    storage that has lost a constraint the order rests on. Everything the
    refusal reports is settled here, where it was discovered: ``terms`` is the
    order that turned out not to be total, ``ordinal`` counts the first
    undeliverable root from the start of the delivery, and ``coordinate`` is the
    inert diagnostic copy of where it stood — never a coordinate, which is
    pagination authority.
    """

    terms: tuple[AttributeIdentity, ...]
    ordinal: int
    coordinate: tuple[object, ...]


@dataclass(frozen=True, slots=True)
class PageOutcome:
    """Which of a page's roots survive, and what follows them.

    ``delivered`` is the count taken from the FRONT of what the statement
    returned: the discarded lookahead root and every root from a tie onwards are
    the same kind of thing to everything downstream — read, never converted.
    ``resume_from`` is the coordinate the database evaluated for the last
    delivered root of a stream page, and ``None`` where none was delivered.
    """

    delivered: int
    resume_from: ContinuationCoordinate | None
    exhausted: bool
    tie: ContinuationTie | None


@dataclass(frozen=True, slots=True)
class StreamPlan:
    """How one delivery pages: its Continuation Order and the two counts
    bounding it.

    Fixed for a delivery's whole life: ``pages`` derives each page's query,
    ``page_size`` is how many roots a page may DELIVER — what its statement
    asks for is :meth:`request_for`'s answer — and ``limit`` is the authored cap
    the delivery may never read past. Carrying them as one value leaves the
    stream holding a position and nothing else.
    """

    pages: ContinuationPlan
    page_size: int
    limit: int | None

    def request_for(self, preceding: int) -> PageRequest:
        """What the page after ``preceding`` delivered roots asks the database for.

        A page reads one root PAST its page size, which is what proves exhaustion
        without a terminal statement that returns nothing and what puts the
        first root of the next page inside this page's own tie scan — a tie
        with it would otherwise be stepped straight over by a strict seek.

        An authored limit is a hard database-read and locking boundary rather
        than a filter applied afterwards, so the final page it caps asks for
        exactly what is left of it and reads no excluded root merely to inspect
        a boundary tie. The tie there goes undetected, and no later seek exists
        that could skip it.
        """
        return PageRequest.for_page(self.page_size, self.limit, preceding)


@dataclass(frozen=True, slots=True)
class StreamPosition:
    """Where a delivery stands: what it last delivered, and how much.

    ``coordinate`` is absent on the first page alone. It is the coordinate the
    DATABASE evaluated for the last root the previous page kept, which is what
    lets a delivery resume past a root whose stored data contradicted the model.
    """

    coordinate: ContinuationCoordinate | None
    delivered: int


def page_outcome(request: PageRequest, returned: int) -> PageOutcome:
    """What a page of ``returned`` roots delivers, by count alone.

    A full lookahead page keeps all but its last root and is followed by
    another; a short page, or one the authored limit capped, is the last.
    """
    if request.lookahead and returned == request.size:
        return PageOutcome(request.size - 1, None, exhausted=False, tie=None)
    return PageOutcome(returned, None, exhausted=True, tie=None)


def stream_page_outcome(
    request: PageRequest,
    terms: tuple[AttributeIdentity, ...],
    coordinates: tuple[ContinuationCoordinate, ...],
) -> PageOutcome:
    """Which of the roots a stream page returned it may deliver, and where the
    next page resumes.

    A scan over the coordinates and nothing else. Sameness is the coordinate's
    own rule — comparing carriers here would put a provider judgment where no
    provider knowledge is — and the scan covers the lookahead root, which is
    what makes a tie that spans a page boundary reachable at all: resuming from
    a kept root that ties with the root after it emits a strict comparison
    stepping over its twin.

    A tie at ``index`` means the tied group starts at ``index - 1``, so the kept
    prefix is the maximal strictly ordered one and the coordinate after it is
    the first undeliverable root. Keeping nothing is ordinary: the page
    publishes no root and the delivery refuses immediately.

    ``terms`` is the Continuation Order those coordinates were evaluated
    against, positionally, and is reported by a tie alone.
    """
    for index in range(1, len(coordinates)):
        if coordinates[index] == coordinates[index - 1]:
            kept = index - 1
            return PageOutcome(
                kept,
                coordinates[kept - 1] if kept else None,
                exhausted=True,
                tie=ContinuationTie(
                    terms=terms,
                    ordinal=request.preceding + kept,
                    coordinate=coordinates[kept].snapshot(),
                ),
            )
    outcome = page_outcome(request, len(coordinates))
    delivered = outcome.delivered
    return replace(outcome, resume_from=coordinates[delivered - 1] if delivered else None)
