from __future__ import annotations

import datetime as dt
from collections.abc import Callable, Sequence
from dataclasses import replace
from typing import Any, cast

import pytest

from parallax.core.internal.base import INFINITY, INT64
from parallax.core.internal.db_port import ArrayBind
from parallax.core.internal.dialect import POSTGRES, Dialect
from tests._support import temporal_write_transport as transport
from tests._support.temporal_write_transport import (
    AMENDED_AT,
    AMOUNT,
    CELLS,
    NARROW_BIND_LIMIT,
    REPLACED_LABEL,
    SEEDED_AT,
    Cell,
    CountingConnection,
    HistoryRow,
    PortTally,
    Realization,
    expected_flush_calls,
    expected_history,
    expected_realization,
    milestone_start,
    seeded_history,
)


class _Inner:
    """A connection recording what reached it, with or without ordered transport."""

    def __init__(self, *, ordered: bool) -> None:
        self.dialect: Dialect = POSTGRES
        self.calls: list[object] = []
        self.ordered_write_transport = self._transport if ordered else None

    def _transport(self, statements: Sequence[object]) -> object:
        self.calls.append(("ordered", tuple(statements)))
        return ("result", len(statements))

    def execute(
        self,
        sql: str,
        binds: Sequence[object],
        document_reads: Sequence[object] = (),
        *,
        read_only: bool = False,
    ) -> list[object]:
        self.calls.append(("read", sql))
        return [(1,)]

    def execute_pipeline(
        self, statements: Sequence[object], *, read_only: bool = False
    ) -> list[list[object]]:
        self.calls.append(("pipeline", len(statements)))
        return [[] for _ in statements]

    def execute_write(self, sql: str, binds: Sequence[object]) -> int:
        self.calls.append(("write", sql))
        return 1

    def transaction(
        self,
        body: Callable[[object], object],
        *,
        isolation: object = None,
        access_mode: object = None,
    ) -> object:
        self.calls.append(("transaction", isolation))
        return body(self)


def _counting(inner: _Inner, tally: PortTally) -> CountingConnection:
    return CountingConnection(cast("Any", inner), tally)


def test_the_tally_counts_each_call_and_the_rows_each_insert_carried() -> None:
    inner = _Inner(ordered=True)
    tally = PortTally()
    connection = _counting(inner, tally)
    connection.execute("select 1", [])
    connection.execute(
        "update px.t set a = v.c2 from unnest(cast(? as bigint[]), cast(? as bigint[])) "
        "with ordinality v(c1, c2, ord) where t.id = v.c1 returning v.ord",
        [ArrayBind(INT64, [1, 2]), ArrayBind(INT64, [3, 4])],
    )
    connection.execute_pipeline(cast("Any", ("a", "b")))
    connection.execute_write("update px.t set a = ?", [1])
    connection.execute_write("insert into px.t(a) values (?)", [1])
    connection.execute_write(
        "insert into px.t(a) select * from unnest(cast(? as bigint[]))",
        [ArrayBind(INT64, [1, 2, 3])],
    )
    transport_call = cast(
        "Callable[[Sequence[object]], object]", connection.ordered_write_transport
    )
    assert transport_call(("x", "y")) == ("result", 2)
    transport_call(("z",))
    assert tally.realization() == Realization(1, 2, 3, 2, 2, 4, 3, 1, 2, 2)
    assert tally.reads == 3
    assert tally.logical_writes == 10
    assert [call[0] for call in cast("list[tuple[str, object]]", inner.calls)] == [
        "read",
        "read",
        "pipeline",
        "write",
        "write",
        "write",
        "ordered",
        "ordered",
    ]


def test_ordered_transport_is_forwarded_through_a_stored_callable_of_its_own() -> None:
    inner = _Inner(ordered=True)
    connection = _counting(inner, PortTally())
    forwarded = connection.ordered_write_transport
    assert forwarded is not None
    assert forwarded is connection.ordered_write_transport
    assert forwarded != inner.ordered_write_transport


def test_no_ordered_transport_is_manufactured_over_a_connection_without_one() -> None:
    assert _counting(_Inner(ordered=False), PortTally()).ordered_write_transport is None


def test_a_connection_kind_withholds_transport_narrows_its_bind_limit_or_its_arrays() -> None:
    inner = _Inner(ordered=True)
    tally = PortTally()
    unordered = CountingConnection(cast("Any", inner), tally, "unordered")
    narrow = CountingConnection(cast("Any", inner), tally, "narrow")
    expanding = CountingConnection(cast("Any", inner), tally, "expanding")
    assert unordered.ordered_write_transport is None
    assert unordered.dialect is POSTGRES
    assert narrow.ordered_write_transport is not None
    assert narrow.dialect.max_bind_parameters == NARROW_BIND_LIMIT
    assert narrow.dialect.name == POSTGRES.name
    assert expanding.dialect == replace(POSTGRES, binds_arrays=False)

    def body(handed: Any) -> None:
        assert handed.ordered_write_transport is None

    unordered.transaction(body)


def test_a_transaction_hands_its_body_a_connection_counting_into_the_same_tally() -> None:
    inner = _Inner(ordered=True)
    tally = PortTally()

    def body(handed: Any) -> int:
        assert isinstance(handed, CountingConnection)
        handed.execute_write("update px.t set a = 1", [])
        forwarded = handed.ordered_write_transport
        assert forwarded is not None
        forwarded(("x",))
        return 7

    assert _counting(inner, tally).transaction(body, isolation=cast("Any", "serializable")) == 7
    assert inner.calls[0] == ("transaction", "serializable")
    assert (tally.standalone_non_insert_statements, tally.ordered) == (1, 1)


@pytest.mark.parametrize(
    ("cell", "ordered", "realized"),
    [
        (Cell("keyed-amend", 1), True, Realization(1, 0, 0, 0, 1, 3, 3)),
        (Cell("keyed-amend", 64), True, Realization(0, 1, 64, 64, 1, 66, 66)),
        (Cell("keyed-amend", 64), False, Realization(64, 0, 0, 0, 1, 66, 66)),
        (Cell("keyed-amend", 65), True, Realization(1, 1, 64, 64, 1, 67, 67)),
        (Cell("keyed-amend", 66), True, Realization(0, 2, 66, 64, 1, 68, 68)),
        (Cell("keyed-amend", 128), True, Realization(0, 2, 128, 64, 1, 130, 130)),
        (Cell("target-replace", 1), True, Realization(1, 0, 0, 0, 1, 3, 3)),
        (Cell("target-replace", 64), True, Realization(0, 1, 64, 64, 1, 3, 3)),
        (Cell("collection-amend", 64), True, Realization(0, 1, 64, 64, 1, 66, 66)),
        # A full span's 96 closes in one grouped effect, then its 160 openings;
        # the 33rd object alone, its group of one presenting its own closes.
        (
            Cell("keyed-amend", 3, 33),
            True,
            Realization(0, 1, 3, 3, 2, 165, 160, 1, 96, 96),
        ),
        (Cell("keyed-amend", 3, 33), False, Realization(3, 0, 0, 0, 2, 165, 160, 1, 96, 96)),
        (
            Cell("keyed-amend", 3, 33, "unordered"),
            True,
            Realization(3, 0, 0, 0, 2, 165, 160, 1, 96, 96),
        ),
        # Seven column arrays fit the narrow limit, and so do the closes' few
        # source arrays, so neither statement splits.
        (
            Cell("keyed-amend", 3, 33, "narrow"),
            True,
            Realization(0, 1, 3, 3, 2, 165, 160, 1, 96, 96),
        ),
        (Cell("keyed-amend", 70, 3), True, Realization(0, 0, 0, 0, 1, 216, 216, 1, 210, 210)),
        (Cell("target-replace", 4, 32), True, Realization(0, 0, 0, 0, 1, 96, 96, 1, 128, 128)),
        (Cell("collection-amend", 4, 8), True, Realization(0, 0, 0, 0, 1, 48, 48, 1, 32, 32)),
        # Each Entity's two objects together: six closes in one grouped
        # effect, ten openings in one insert.
        (Cell("interleaved-amend", 3, 4), True, Realization(0, 0, 0, 0, 2, 20, 10, 2, 12, 6)),
    ],
    ids=lambda value: value.id if isinstance(value, Cell) else str(value),
)
def test_a_cells_realization_follows_from_its_closes_and_openings(
    cell: Cell, ordered: bool, realized: Realization
) -> None:
    # A group of several objects closes in one grouped effect; in a group of
    # one, a lone close runs alone, as does one a capped invocation leaves
    # behind; every Write Group's openings ride one insert.
    assert expected_realization(cell, ordered=ordered) == realized


@pytest.mark.parametrize(
    ("cell", "calls"),
    [
        (Cell("keyed-amend", 1), [("write", 2)]),
        (Cell("keyed-amend", 64), [("read", 63), ("write", 65)]),
        (
            Cell("keyed-amend", 3, 33),
            [("read", 64), ("write", 1 + 1), ("read", 2), ("write", 3 + 1)],
        ),
        (
            Cell("keyed-amend", 3, 33, "narrow"),
            [("read", 64), ("write", 1 + 1), ("read", 2), ("write", 3 + 1)],
        ),
        (
            Cell("keyed-amend", 3, 33, "expanding"),
            [("read", 64), ("write", 96 + 1), ("read", 2), ("write", 3 + 1)],
        ),
        (Cell("target-replace", 4, 32), [("read", 96), ("write", 1 + 1)]),
        (Cell("interleaved-amend", 3, 4), [("read", 4), ("write", 1 + 1)] * 2),
    ],
    ids=lambda value: value.id if isinstance(value, Cell) else "",
)
def test_a_cells_flush_reads_each_groups_coverage_before_its_statements(
    cell: Cell, calls: list[tuple[str, int]]
) -> None:
    assert expected_flush_calls(cell) == calls


def test_every_cell_is_a_workload_the_live_module_drives() -> None:
    assert len(set(CELLS)) == len(CELLS)
    assert len({cell.id for cell in CELLS}) == len(CELLS)
    assert {cell.workload for cell in CELLS} == {
        "keyed-amend",
        "target-replace",
        "collection-amend",
        "interleaved-amend",
    }
    assert transport.STATEMENT_CAP == 64
    assert transport.SPAN_WRITES == 32


def _day(days: int) -> dt.datetime:
    return transport.EPOCH + dt.timedelta(days=days)


def test_a_one_milestone_amendment_closes_it_and_opens_head_middle_and_tail() -> None:
    (seed,) = seeded_history("keyed-amend", 1, 0)
    assert seed == HistoryRow(1, _day(0), INFINITY, SEEDED_AT, INFINITY, "k1-0", 0)
    assert expected_history("keyed-amend", 1, 0) == [
        seed._replace(tx_to=AMENDED_AT),
        HistoryRow(1, _day(0), _day(10), AMENDED_AT, INFINITY, "k1-0", 0),
        HistoryRow(1, _day(10), _day(20), AMENDED_AT, INFINITY, "k1-0", AMOUNT),
        HistoryRow(1, _day(20), INFINITY, AMENDED_AT, INFINITY, "k1-0", 0),
    ]


def test_a_wide_amendment_keeps_every_milestone_apart_and_a_replacement_merges_them() -> None:
    amended = [row for row in expected_history("keyed-amend", 64, 2) if row.tx_from == AMENDED_AT]
    assert len(amended) == 66
    assert [row.label for row in amended] == [
        "k3-0",
        *(f"k3-{index}" for index in range(64)),
        "k3-63",
    ]
    assert amended[1].valid_from == _day(10)
    assert amended[-2] == HistoryRow(
        3, milestone_start(63), _day(63 * 30 + 20), AMENDED_AT, INFINITY, "k3-63", AMOUNT
    )
    closed = [row for row in expected_history("keyed-amend", 64, 2) if row.tx_to == AMENDED_AT]
    assert len(closed) == 64
    replaced = [
        row for row in expected_history("target-replace", 64, 0) if row.tx_from == AMENDED_AT
    ]
    assert [(row.label, row.amount) for row in replaced] == [
        ("t1-0", 0),
        (REPLACED_LABEL, AMOUNT),
        ("t1-63", 63),
    ]
    assert replaced[1].valid_from == _day(10)
    assert replaced[1].valid_to == _day(63 * 30 + 20)
