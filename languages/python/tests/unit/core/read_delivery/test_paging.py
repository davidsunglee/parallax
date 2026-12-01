"""The page policy, called directly: what a page asks for, and what survives it.

`m-read-delivery` *Streamed delivery* settles both — a page reads one root past
its batch, an authored limit caps that lookahead, and two adjacent roots at one
evaluated coordinate end the delivery after the maximal strictly ordered prefix.
The arithmetic behind those rules is computation over counts and coordinates with
no port, no SQL, and no Page, Root View, or publication under it, which lets the lookahead discard,
the tie, and the ordinal of the first undeliverable root be exercised here with
hand-built coordinates instead of only through a scripted database.

This is an internal seam rather than a surface: what a DELIVERY does about a tie
is graded in `tests/unit/snapshot/test_snapshot_stream.py`, against the stream,
and holds through any refactor of the functions below.
"""

from __future__ import annotations

import pytest

from parallax.core.internal import continuation
from parallax.core.internal.metamodel import Metamodel
from parallax.core.internal.object_query import object_query, validate_object_query
from parallax.core.internal.object_query._resolved import ContinuationCoordinate
from parallax.core.internal.predicate import TrueNode
from parallax.core.internal.read_delivery._paging import (
    PageOutcome,
    PageRequest,
    StreamPlan,
    check_offset,
    check_size,
    page_outcome,
    stream_page_outcome,
)
from tests.unit._corpus_model_support import model as accepted_model
from tests.unit._corpus_model_support import target as entity_of

ORDERS: Metamodel = accepted_model("orders")

_TERMS = ()
"""The Continuation Order a tie reports.

Empty here because these readings are about the arithmetic: an outcome carries the
order through to the refusal without reading it, and which Attributes are in it is
`test_continuation.py`'s subject.
"""


def _page_plan(*, batch_size: int, limit: int | None = None) -> StreamPlan:
    entity = entity_of(ORDERS, "Order")
    query = object_query(entity.identity, TrueNode(), limit=limit)
    return StreamPlan(
        continuation.plan(validate_object_query(entity, query, ORDERS), ORDERS),
        batch_size,
        limit,
    )


def _coordinates(*carriers: object) -> tuple[ContinuationCoordinate, ...]:
    return tuple(ContinuationCoordinate((carrier,)) for carrier in carriers)


# --------------------------------------------------------------------------- #
# What a page asks the database for.                                          #
# --------------------------------------------------------------------------- #
@pytest.mark.parametrize("preceding", [0, 1, 40])
def test_an_uncapped_page_asks_for_one_root_more_than_it_delivers(preceding: int) -> None:
    # The lookahead root, at every position of the delivery: it is what proves
    # exhaustion without a terminal statement, and what puts the first root of the
    # next page inside this page's own tie scan.
    assert _page_plan(batch_size=8).request_for(preceding) == PageRequest(
        size=9, lookahead=True, preceding=preceding
    )


def test_a_limit_further_than_a_page_away_still_leaves_room_for_the_lookahead() -> None:
    # The extra root is inside the limit, so reading it crosses no boundary: 40
    # roots are still undelivered and the page delivers 8 of them.
    assert _page_plan(batch_size=8, limit=50).request_for(10) == PageRequest(
        size=9, lookahead=True, preceding=10
    )


@pytest.mark.parametrize("remaining", [1, 7, 8])
def test_the_final_page_a_limit_caps_asks_for_the_remainder_and_no_lookahead(
    remaining: int,
) -> None:
    # An authored limit is a hard database-read boundary rather than a filter, so
    # the page it caps reads no root the limit excludes — not even to inspect one.
    plan = _page_plan(batch_size=8, limit=50)
    assert plan.request_for(50 - remaining) == PageRequest(
        size=remaining, lookahead=False, preceding=50 - remaining
    )


def test_the_smallest_page_still_reads_two_roots() -> None:
    assert _page_plan(batch_size=1).request_for(0) == PageRequest(
        size=2, lookahead=True, preceding=0
    )


# --------------------------------------------------------------------------- #
# Which of the roots a page returned it may deliver.                          #
# --------------------------------------------------------------------------- #
def test_a_page_that_read_its_lookahead_root_drops_it_and_continues() -> None:
    request = PageRequest(size=3, lookahead=True, preceding=4)
    outcome = stream_page_outcome(request, _TERMS, _coordinates(1, 2, 3))
    assert (outcome.delivered, outcome.exhausted, outcome.tie) == (2, False, None)
    assert outcome.resume_from == ContinuationCoordinate((2,))


def test_a_page_short_of_what_it_asked_for_keeps_everything_and_exhausts() -> None:
    request = PageRequest(size=3, lookahead=True, preceding=0)
    outcome = stream_page_outcome(request, _TERMS, _coordinates(1, 2))
    assert (outcome.delivered, outcome.exhausted, outcome.tie) == (2, True, None)


def test_an_empty_page_keeps_nothing_and_exhausts() -> None:
    request = PageRequest(size=3, lookahead=True, preceding=6)
    outcome = stream_page_outcome(request, _TERMS, ())
    assert (outcome.delivered, outcome.exhausted, outcome.tie) == (0, True, None)
    assert outcome.resume_from is None


def test_the_final_page_a_limit_caps_exhausts_however_full_it_came_back() -> None:
    # A full result proves nothing about what follows a no-lookahead page, and it
    # needs to prove nothing: the limit is delivered in full.
    request = PageRequest(size=2, lookahead=False, preceding=8)
    outcome = stream_page_outcome(request, _TERMS, _coordinates(9, 10))
    assert (outcome.delivered, outcome.exhausted, outcome.tie) == (2, True, None)


# --------------------------------------------------------------------------- #
# Two roots at one coordinate.                                                #
# --------------------------------------------------------------------------- #
def test_adjacent_equal_coordinates_keep_the_prefix_before_them() -> None:
    # `p, q, q` at a page size of 2: the tie is found at the LOOKAHEAD root, so
    # only `p` may be delivered — resuming from the first `q` would emit a strict
    # comparison stepping straight over its twin.
    request = PageRequest(size=3, lookahead=True, preceding=0)
    outcome = stream_page_outcome(request, _TERMS, _coordinates("p", "q", "q"))
    assert (outcome.delivered, outcome.exhausted) == (1, True)
    assert outcome.resume_from == ContinuationCoordinate(("p",))
    assert outcome.tie is not None
    assert (outcome.tie.ordinal, outcome.tie.coordinate) == (1, ("q",))


def test_a_tie_at_the_head_of_a_page_publishes_nothing_at_all() -> None:
    request = PageRequest(size=3, lookahead=True, preceding=12)
    outcome = stream_page_outcome(request, _TERMS, _coordinates("q", "q", "r"))
    assert (outcome.delivered, outcome.exhausted, outcome.resume_from) == (0, True, None)
    assert outcome.tie is not None
    assert (outcome.tie.ordinal, outcome.tie.coordinate) == (12, ("q",))


def test_a_ties_ordinal_counts_from_the_start_of_the_delivery() -> None:
    # The position the refusal reports is the first UNDELIVERABLE result, which is
    # what the pages before this one already delivered plus the prefix this one
    # keeps — arithmetic that belongs beside the rest of the page's rather than in
    # the raiser.
    request = PageRequest(size=4, lookahead=True, preceding=100)
    outcome = stream_page_outcome(request, _TERMS, _coordinates(1, 2, 3, 3))
    assert outcome.tie is not None
    assert (outcome.delivered, outcome.tie.ordinal) == (2, 102)


def test_a_tie_is_found_on_a_no_lookahead_page_too() -> None:
    # The limit bounds what a page READS, never what it inspects: two tied roots
    # inside it end the delivery exactly as they do anywhere else.
    request = PageRequest(size=3, lookahead=False, preceding=0)
    outcome = stream_page_outcome(request, _TERMS, _coordinates(1, 2, 2))
    assert outcome.tie is not None
    assert (outcome.delivered, outcome.tie.ordinal) == (1, 1)


def test_the_tie_reports_an_inert_copy_rather_than_a_coordinate() -> None:
    # What crosses to a caller is readable and comparable and is no cursor: a
    # provider may still own the buffer behind a carrier, so byte-likes are copied
    # and nothing turns the result back into pagination authority.
    carrier = bytearray(b"\x0a\x1b")
    coordinates = (ContinuationCoordinate((carrier,)), ContinuationCoordinate((carrier,)))
    request = PageRequest(size=2, lookahead=True, preceding=0)
    outcome = stream_page_outcome(request, _TERMS, coordinates)
    assert outcome.tie is not None
    carrier.clear()
    assert outcome.tie.coordinate == (b"\x0a\x1b",)
    assert not isinstance(outcome.tie.coordinate, ContinuationCoordinate)


def test_sameness_is_the_coordinates_own_rule_over_every_term() -> None:
    # Two roots agreeing on the leading term and parting on another are not tied,
    # which is the whole reason the Continuation Order carries more than one term.
    wide = (
        ContinuationCoordinate((1, "a")),
        ContinuationCoordinate((1, "b")),
        ContinuationCoordinate((1, "b")),
    )
    request = PageRequest(size=3, lookahead=True, preceding=0)
    outcome = stream_page_outcome(request, _TERMS, wide)
    assert outcome.tie is not None
    assert (outcome.delivered, outcome.tie.coordinate) == (1, (1, "b"))


# --------------------------------------------------------------------------- #
# An offset page: the same request, positioned by count, decided by count.    #
# --------------------------------------------------------------------------- #
@pytest.mark.parametrize(("limit", "offset"), [(5, 5), (5, 9)], ids=["at-limit", "past-limit"])
def test_a_page_starting_at_or_past_its_limit_asks_for_nothing(limit: int, offset: int) -> None:
    assert PageRequest.for_page(2, limit, offset) == PageRequest(
        size=0, lookahead=False, preceding=offset
    )


@pytest.mark.parametrize(
    ("returned", "outcome"),
    [
        (3, PageOutcome(2, None, exhausted=False, tie=None)),
        (2, PageOutcome(2, None, exhausted=True, tie=None)),
        (0, PageOutcome(0, None, exhausted=True, tie=None)),
    ],
    ids=["lookahead-returned", "exact-final", "past-the-end"],
)
def test_an_offset_page_is_decided_by_count(returned: int, outcome: PageOutcome) -> None:
    assert page_outcome(PageRequest.for_page(2, None, 300), returned) == outcome


def test_a_page_the_limit_caps_is_exhausted_even_when_full() -> None:
    request = PageRequest.for_page(2, 4, 3)
    assert page_outcome(request, 1) == PageOutcome(1, None, exhausted=True, tie=None)


class _Count(int):
    pass


_NOT_COUNTS = [True, False, _Count(2), 1.0, "2", None]


@pytest.mark.parametrize("size", [0, -1, *_NOT_COUNTS])
def test_a_size_is_a_positive_built_in_int(size: object) -> None:
    with pytest.raises(ValueError, match=r"^size requires a positive built-in int \(got "):
        check_size(size)


@pytest.mark.parametrize("offset", [-1, *_NOT_COUNTS])
def test_an_offset_is_a_nonnegative_built_in_int(offset: object) -> None:
    with pytest.raises(ValueError, match=r"^offset requires a nonnegative built-in int \(got "):
        check_offset(offset)


def test_the_smallest_window_and_any_depth_are_accepted() -> None:
    check_size(1)
    check_offset(0)
    check_offset(10**12)
