"""Paged delivery through ``assert_case_read`` and a Scenario's paged read step.

No shipped case pages yet, so each test restates a shipped streamed read as the
page of it a window names: one root statement in the Continuation Order carrying
``limit ? offset ?``, the ``then.page`` observation, and a reference ordering the
whole result. The scripted adapter decides what the page and its reference return,
so a test can hand back a plausible result reached the wrong way and assert the
page is refused anyway.
"""

from __future__ import annotations

from collections.abc import Callable
from decimal import Decimal
from typing import Any

import pytest

from reference_harness.case import Case, PageWindow
from reference_harness.case_assertions import CaseFailure
from reference_harness.object_query_oracle import assert_case_read
from reference_harness.object_query_oracle.page import requested_rows
from reference_harness.sql_normalize import is_canonical
from reference_harness.unit_work_scenario.observations import ScenarioRowObservations

from .conftest import ScriptedReads

CaseLoader = Callable[[str], Case]

_ORDERS_CASE = "m-snapshot-read-029-page-invariance-batch-size-twin-2.yaml"
_DEEP_FETCH = "m-snapshot-read-027-streamed-deep-fetch.yaml"
_HISTORY = "m-snapshot-read-036-stream-history-page-boundary.yaml"
_NO_CONCRETE = "m-inheritance-158-dormant-tpcs-streamed-root-layout-twin-columns.yaml"
_LOCKING_STEP = "m-concurrency-060-locking-stream-two-arm-continuation.yaml"

_ORDER_COLUMNS = "t0.id, t0.name, t0.sku, t0.qty, t0.price, t0.active, t0.ordered_on"
_ORDER_PAGE = {
    "postgres": (
        f"select {_ORDER_COLUMNS} from px.orders t0 where t0.id = any(cast(? as bigint[])) "
        "order by t0.id asc limit ? offset ?"
    ),
    "mariadb": (
        f"select {_ORDER_COLUMNS} from px.orders t0 where t0.id in (?, ?, ?, ?) "
        "order by t0.id asc limit ? offset ?"
    ),
}
_ORDER_REFERENCE = (
    "select id, name, sku, qty, price, active, ordered_on from px.orders "
    "where id in (1, 2, 3, 42) order by id"
)

_ORDERS: dict[int, dict[str, Any]] = {
    1: {
        "id": 1,
        "name": "Ada",
        "sku": "A-100",
        "qty": 5,
        "price": Decimal("10.50"),
        "active": True,
        "ordered_on": "2024-01-05",
    },
    2: {
        "id": 2,
        "name": "Linus",
        "sku": "B-200",
        "qty": 10,
        "price": Decimal("20.00"),
        "active": True,
        "ordered_on": "2024-02-10",
    },
    3: {
        "id": 3,
        "name": "ada",
        "sku": "A-300",
        "qty": 15,
        "price": Decimal("30.25"),
        "active": False,
        "ordered_on": "2024-03-15",
    },
    42: {
        "id": 42,
        "name": "Grace",
        "sku": "A-999",
        "qty": 30,
        "price": Decimal("99.99"),
        "active": True,
        "ordered_on": "2024-06-30",
    },
}

_ORDER_NODES: dict[int, dict[str, Any]] = {
    1: {
        "id": 1,
        "name": "Ada",
        "sku": "A-100",
        "qty": 5,
        "price": "10.50",
        "active": True,
        "orderedOn": "2024-01-05",
    },
    2: {
        "id": 2,
        "name": "Linus",
        "sku": "B-200",
        "qty": 10,
        "price": "20.00",
        "active": True,
        "orderedOn": "2024-02-10",
    },
    3: {
        "id": 3,
        "name": "ada",
        "sku": "A-300",
        "qty": 15,
        "price": "30.25",
        "active": False,
        "orderedOn": "2024-03-15",
    },
    42: {
        "id": 42,
        "name": "Grace",
        "sku": "A-999",
        "qty": 30,
        "price": "99.99",
        "active": True,
        "orderedOn": "2024-06-30",
    },
}

_ACCOUNTS: dict[int, dict[str, Any]] = {
    1: {"id": 1, "owner": "Ada", "balance": Decimal("100.00"), "version": 1},
    2: {"id": 2, "owner": "Linus", "balance": Decimal("250.00"), "version": 1},
    3: {"id": 3, "owner": "Grace", "balance": Decimal("10.00"), "version": 1},
}

_LINES: list[dict[str, Any]] = [
    {
        "id": 1000,
        "invoice_id": 100,
        "amount": Decimal("50.00"),
        "in_z": "2024-01-01T00:00:00+00:00",
        "out_z": "2024-04-01T00:00:00+00:00",
    },
    {
        "id": 1000,
        "invoice_id": 100,
        "amount": Decimal("75.00"),
        "in_z": "2024-04-01T00:00:00+00:00",
        "out_z": "infinity",
    },
    {
        "id": 1001,
        "invoice_id": 100,
        "amount": Decimal("25.00"),
        "in_z": "2024-01-01T00:00:00+00:00",
        "out_z": "infinity",
    },
]


def _orders(*keys: int) -> list[dict[str, Any]]:
    return [dict(_ORDERS[key]) for key in keys]


def _accounts(*keys: int) -> list[dict[str, Any]]:
    return [dict(_ACCOUNTS[key]) for key in keys]


def _ranked(rows: list[dict[str, Any]]) -> list[dict[str, Any]]:
    return [dict(record, parallax_page_rank=rank) for rank, record in enumerate(rows, 1)]


def _order_page(
    case: Case,
    *,
    size: int,
    offset: int,
    delivered: tuple[int, ...],
    has_next: bool,
    window: tuple[int, int] | None = None,
    limit: int | None = None,
    statements: list[dict[str, Any]] | None = None,
) -> Case:
    """`m-snapshot-read-029`'s read of orders 1, 2, 3, 42, restated as one page of it."""
    requested, skipped = window or (
        requested_rows(PageWindow(size, offset), limit),
        offset,
    )
    query = dict(case.when["objectQuery"])
    if limit is not None:
        query["limit"] = limit
    case.raw["when"] = {"objectQuery": query, "page": {"size": size, "offset": offset}}
    case.raw["then"] = {
        "statements": (
            [
                {
                    "sql": dict(_ORDER_PAGE),
                    "binds": {
                        "postgres": [[1, 2, 3, 42], requested, skipped],
                        "mariadb": [1, 2, 3, 42, requested, skipped],
                    },
                }
            ]
            if statements is None
            else statements
        ),
        "graph": {"Order": [dict(_ORDER_NODES[key]) for key in delivered]},
        "page": {"hasNext": has_next},
        "databaseCalls": 1 if statements is None else len(statements),
    }
    if statements is None:
        case.raw["then"]["referenceSql"] = _ORDER_REFERENCE
    return case


# --- the arithmetic a page is graded by ---------------------------------------


@pytest.mark.parametrize(
    ("size", "offset", "limit", "requested"),
    [
        pytest.param(2, 0, None, 3, id="unlimited-reads-a-lookahead"),
        pytest.param(2, 4, 10, 3, id="limit-far-away-reads-a-lookahead"),
        pytest.param(2, 1, 4, 3, id="limit-leaving-more-than-a-page-reads-a-lookahead"),
        pytest.param(2, 2, 4, 2, id="limit-leaving-exactly-a-page-reads-the-remainder"),
        pytest.param(2, 3, 4, 1, id="limit-leaving-less-than-a-page-reads-the-remainder"),
    ],
)
def test_a_page_asks_for_its_size_and_a_lookahead_within_its_limit(
    size: int, offset: int, limit: int | None, requested: int
) -> None:
    assert requested_rows(PageWindow(size, offset), limit) == requested


# --- pages graded through the statements they author --------------------------


@pytest.mark.parametrize("dialect", ["postgres", "mariadb"])
def test_a_middle_page_keeps_its_size_and_drops_its_lookahead(
    damaged_case: CaseLoader, dialect: str
) -> None:
    case = _order_page(
        damaged_case(_ORDERS_CASE), size=2, offset=1, delivered=(2, 3), has_next=True
    )
    reads = ScriptedReads(dialect, results=[_orders(2, 3, 42), _ranked(_orders(1, 2, 3, 42))])

    assert_case_read(case, reads)

    assert reads.calls[0][1][-2:] == (3, 1)


def test_an_exactly_filled_final_page_has_no_next_root(damaged_case: CaseLoader) -> None:
    case = _order_page(
        damaged_case(_ORDERS_CASE), size=2, offset=2, delivered=(3, 42), has_next=False
    )

    assert_case_read(case, ScriptedReads(results=[_orders(3, 42), _ranked(_orders(1, 2, 3, 42))]))


def test_a_page_past_the_end_of_an_unlimited_result_issues_its_statement(
    damaged_case: CaseLoader,
) -> None:
    case = _order_page(damaged_case(_ORDERS_CASE), size=2, offset=10, delivered=(), has_next=False)
    reads = ScriptedReads(results=[[], _ranked(_orders(1, 2, 3, 42))])

    assert_case_read(case, reads)

    assert reads.calls[0][1] == ([1, 2, 3, 42], 3, 10)


@pytest.mark.parametrize("limit", [3, 3.0])
def test_a_page_its_limit_caps_reads_only_the_remainder(
    damaged_case: CaseLoader, limit: int | float
) -> None:
    case = _order_page(
        damaged_case(_ORDERS_CASE), size=2, offset=2, limit=3, delivered=(3,), has_next=False
    )
    case.when["objectQuery"]["limit"] = limit
    reads = ScriptedReads(results=[_orders(3), _ranked(_orders(1, 2, 3, 42))])

    assert_case_read(case, reads)

    assert reads.calls[0][1] == ([1, 2, 3, 42], 1, 2)


@pytest.mark.parametrize("limit", [3, 3.0])
def test_a_page_at_its_limit_issues_no_statement(
    damaged_case: CaseLoader, limit: int | float
) -> None:
    case = _order_page(
        damaged_case(_ORDERS_CASE),
        size=2,
        offset=3,
        limit=3,
        delivered=(),
        has_next=False,
        statements=[],
    )
    case.when["objectQuery"]["limit"] = limit
    reads = ScriptedReads()

    assert_case_read(case, reads)

    assert reads.calls == []


def test_a_page_at_its_limit_listing_a_statement_is_refused(damaged_case: CaseLoader) -> None:
    case = _order_page(
        damaged_case(_ORDERS_CASE), size=2, offset=3, limit=3, delivered=(), has_next=False
    )

    with pytest.raises(CaseFailure, match="issues no statement"):
        assert_case_read(case, ScriptedReads())


def test_a_page_at_its_limit_claiming_a_next_root_is_refused(damaged_case: CaseLoader) -> None:
    case = _order_page(
        damaged_case(_ORDERS_CASE),
        size=2,
        offset=3,
        limit=3,
        delivered=(),
        has_next=True,
        statements=[],
    )

    with pytest.raises(CaseFailure, match="hasNext"):
        assert_case_read(case, ScriptedReads())


def test_a_page_of_a_position_with_no_concrete_issues_no_statement(
    damaged_case: CaseLoader,
) -> None:
    case = damaged_case(_NO_CONCRETE)
    case.raw["when"] = {**case.when, "page": {"size": 2, "offset": 0}}
    del case.raw["when"]["stream"]
    case.raw["then"]["page"] = {"hasNext": False}
    reads = ScriptedReads()

    assert_case_read(case, reads)

    assert reads.calls == []


def test_a_page_of_a_position_with_no_concrete_claiming_a_next_root_is_refused(
    damaged_case: CaseLoader,
) -> None:
    case = damaged_case(_NO_CONCRETE)
    case.raw["when"] = {**case.when, "page": {"size": 2, "offset": 0}}
    del case.raw["when"]["stream"]
    case.raw["then"]["page"] = {"hasNext": True}

    with pytest.raises(CaseFailure, match="no root after any page"):
        assert_case_read(case, ScriptedReads())


# --- a page that reached plausible rows the wrong way -------------------------


@pytest.mark.parametrize(
    ("window", "label"),
    [((2, 1), "cap"), ((3, 0), "offset"), ((1, 3), "swapped")],
    ids=["wrong-cap", "wrong-offset", "swapped"],
)
def test_a_page_binding_the_wrong_window_is_refused(
    damaged_case: CaseLoader, window: tuple[int, int], label: str
) -> None:
    case = _order_page(
        damaged_case(_ORDERS_CASE),
        size=2,
        offset=1,
        delivered=(2, 3),
        has_next=True,
        window=window,
    )

    with pytest.raises(CaseFailure, match="binds its window"):
        assert_case_read(
            case, ScriptedReads(results=[_orders(2, 3, 42), _ranked(_orders(1, 2, 3, 42))])
        )


@pytest.mark.parametrize("dialect", ["postgres", "mariadb"])
def test_a_nested_window_cannot_substitute_for_the_root_window(
    damaged_case: CaseLoader, dialect: str
) -> None:
    case = _order_page(damaged_case(_ORDERS_CASE), size=1, offset=0, delivered=(1,), has_next=False)
    root = case.then["statements"][0]
    root["sql"][dialect] = (
        f"select {_ORDER_COLUMNS} from px.orders t0 where exists "
        "(select 1 from px.orders t1 where t1.id = t0.id limit ? offset ?) "
        "order by t0.id asc limit ? offset 0"
    )
    root["binds"][dialect] = [2, 0, 1]

    with pytest.raises(CaseFailure, match="on its outermost select"):
        assert_case_read(case, ScriptedReads(dialect, results=[_orders(1), _orders(1)]))


@pytest.mark.parametrize("dialect", ["postgres", "mariadb"])
@pytest.mark.parametrize("ordering", ["", "order by t0.name asc, t0.id asc "])
def test_a_page_sql_orders_by_its_queries_continuation_order(
    damaged_case: CaseLoader, dialect: str, ordering: str
) -> None:
    case = _order_page(damaged_case(_ORDERS_CASE), size=1, offset=0, delivered=(1,), has_next=False)
    root = case.then["statements"][0]
    root["sql"][dialect] = root["sql"][dialect].replace("order by t0.id asc ", ordering)

    with pytest.raises(CaseFailure, match="order by"):
        assert_case_read(case, ScriptedReads(dialect, results=[_orders(1), _orders(1)]))


def test_a_page_returning_more_roots_than_it_asked_for_is_refused(
    damaged_case: CaseLoader,
) -> None:
    case = _order_page(
        damaged_case(_ORDERS_CASE), size=2, offset=0, delivered=(1, 2), has_next=True
    )

    with pytest.raises(CaseFailure, match="for a requested 3"):
        assert_case_read(case, ScriptedReads(results=[_orders(1, 2, 3, 42)]))


@pytest.mark.parametrize(("returned", "authored"), [((2, 3, 42), False), ((3, 42), True)])
def test_a_page_stating_the_wrong_next_root_fact_is_refused(
    damaged_case: CaseLoader, returned: tuple[int, ...], authored: bool
) -> None:
    case = _order_page(
        damaged_case(_ORDERS_CASE),
        size=2,
        offset=1 if len(returned) == 3 else 2,
        delivered=returned[:2],
        has_next=authored,
    )

    with pytest.raises(CaseFailure, match="hasNext"):
        assert_case_read(case, ScriptedReads(results=[_orders(*returned), _orders(1, 2, 3, 42)]))


def test_a_page_capturing_coordinates_is_refused(damaged_case: CaseLoader) -> None:
    case = _order_page(
        damaged_case(_ORDERS_CASE), size=2, offset=1, delivered=(2, 3), has_next=True
    )
    for statement in case.then["statements"]:
        statement["sql"] = {
            dialect: sql.replace("t0.ordered_on from", "t0.ordered_on, t0.id parallax_seek_0 from")
            for dialect, sql in statement["sql"].items()
        }

    with pytest.raises(CaseFailure, match="captures no coordinate"):
        assert_case_read(case, ScriptedReads(results=[_orders(2, 3, 42)]))


@pytest.mark.parametrize("dialect", ["postgres", "mariadb"])
def test_a_page_allows_a_modeled_capture_like_alias_in_a_union(
    damaged_case: CaseLoader, dialect: str
) -> None:
    case = damaged_case("m-inheritance-134-tpcs-union-ordered.yaml")
    memo = next(entity for entity in case.model.entity_defs if entity["name"] == "Memo")
    body = next(attribute for attribute in memo["attributes"] if attribute["name"] == "body")
    body["column"] = "parallax_seek_0"
    case.raw["when"]["page"] = {"size": 1, "offset": 0}
    case.raw["then"]["referenceSql"] = "select id from px.memo order by id"
    statement = case.then["statements"][0]
    sql = statement["sql"][dialect].replace("body", "parallax_seek_0")
    sql += ", u.id asc limit ? offset ?"
    statement.update(sql={dialect: sql}, binds=[2, 0])
    assert is_canonical(sql, dialect)
    reads = ScriptedReads(dialect, results=[RuntimeError("union reached the reader")])

    with pytest.raises(RuntimeError, match="union reached the reader"):
        assert_case_read(case, reads)


def test_a_page_listing_a_statement_its_query_never_runs_is_refused(
    damaged_case: CaseLoader,
) -> None:
    case = _order_page(
        damaged_case(_ORDERS_CASE), size=2, offset=1, delivered=(2, 3), has_next=True
    )
    case.raw["then"]["statements"].append(
        {"sql": dict(_ORDER_PAGE), "binds": case.then["statements"][0]["binds"]}
    )
    case.raw["then"]["databaseCalls"] = 2

    with pytest.raises(CaseFailure, match="no child level runs"):
        assert_case_read(
            case, ScriptedReads(results=[_orders(2, 3, 42), _ranked(_orders(1, 2, 3, 42))])
        )


def test_a_reversed_slice_an_unordered_comparison_would_accept_is_refused(
    damaged_case: CaseLoader,
) -> None:
    # The delivered roots are the right set, so the graph and every unordered row
    # comparison accept them; only the reference's own order catches the swap.
    case = _order_page(
        damaged_case(_ORDERS_CASE), size=2, offset=1, delivered=(2, 3), has_next=True
    )
    reads = ScriptedReads(results=[_orders(3, 2, 42), _ranked(_orders(1, 2, 3, 42))])

    with pytest.raises(CaseFailure, match="compared in order"):
        assert_case_read(case, reads)


def test_a_page_graph_must_state_the_delivered_root_order(damaged_case: CaseLoader) -> None:
    case = _order_page(
        damaged_case(_ORDERS_CASE), size=2, offset=1, delivered=(3, 2), has_next=True
    )
    reads = ScriptedReads(results=[_orders(2, 3, 42), _ranked(_orders(1, 2, 3, 42))])

    with pytest.raises(CaseFailure, match="delivered graph != then.graph"):
        assert_case_read(case, reads)


def test_a_reference_disagreeing_on_the_next_root_is_refused(damaged_case: CaseLoader) -> None:
    case = _order_page(
        damaged_case(_ORDERS_CASE), size=2, offset=2, delivered=(3, 42), has_next=False
    )
    reference = [*_orders(1, 2, 3, 42), dict(_ORDERS[42], id=43)]
    reads = ScriptedReads(results=[_orders(3, 42), _ranked(reference)])

    with pytest.raises(CaseFailure, match="referenceSql derives True"):
        assert_case_read(case, reads)


@pytest.mark.parametrize(
    "reference",
    [
        _ORDER_REFERENCE.removesuffix(" order by id"),
        f"{_ORDER_REFERENCE} limit 4",
        f"{_ORDER_REFERENCE} limit 4 offset 1",
        f"select * from ({_ORDER_REFERENCE} limit 4) picked order by id",
        f"with picked as ({_ORDER_REFERENCE} limit 4) select * from picked order by id",
    ],
    ids=["unordered", "bounded", "skipping", "bounded-source", "bounded-cte"],
)
@pytest.mark.parametrize("dialect", ["postgres", "mariadb"])
def test_a_paged_reference_orders_its_whole_result_itself(
    damaged_case: CaseLoader, reference: str, dialect: str
) -> None:
    case = _order_page(
        damaged_case(_ORDERS_CASE), size=2, offset=1, delivered=(2, 3), has_next=True
    )
    case.raw["then"]["referenceSql"] = reference

    with pytest.raises(CaseFailure, match="its own `order by`"):
        assert_case_read(
            case, ScriptedReads(dialect, results=[_orders(2, 3, 42), _orders(1, 2, 3, 42)])
        )


def test_a_paged_reference_must_expose_its_order_keys(damaged_case: CaseLoader) -> None:
    case = _order_page(
        damaged_case(_ORDERS_CASE), size=2, offset=1, delivered=(2, 3), has_next=True
    )
    case.raw["then"]["referenceSql"] = "select name from px.orders order by id"

    with pytest.raises(CaseFailure, match="must order by unqualified output names"):
        assert_case_read(case, ScriptedReads(results=[_orders(2, 3, 42)]))


@pytest.mark.parametrize("dialect", ["postgres", "mariadb"])
def test_a_page_can_sort_by_a_quoted_reserved_column(
    damaged_case: CaseLoader, dialect: str
) -> None:
    case = damaged_case("m-descriptor-001-quoted-reserved-identifier.yaml")
    case.object_query["orderBy"] = [{"attr": "parallax.compatibility.Grade.ordinal"}]
    case.raw["when"]["page"] = {"size": 1, "offset": 0}
    quoted = '"order"' if dialect == "postgres" else "`order`"
    statement = case.then["statements"][0]
    sql = f"{statement['sql'][dialect]} order by t0.{quoted} asc, t0.id asc limit ? offset ?"
    statement.update(sql={dialect: sql}, binds=[1, 2, 0])
    whole = case.raw["then"].pop("rows")
    case.raw["then"]["graph"] = {
        "Grade": [{"id": 2, "ordinal": 2, "label": "mid"}],
    }
    case.raw["then"]["page"] = {"hasNext": True}
    case.raw["then"]["referenceSql"] = (
        f"select id, {quoted}, label from px.grade where {quoted} > 1 order by {quoted}, id"
    )

    assert_case_read(case, ScriptedReads(dialect, results=[whole, _ranked(whole)]))


@pytest.mark.parametrize(
    ("rank", "projected", "accepted"),
    [
        ("sku is null", False, True),
        ("sku is null", True, True),
        ("not sku is null", True, False),
        ("name is null", True, False),
    ],
    ids=["inline-rank", "projected-rank", "wrong-placement", "wrong-column"],
)
def test_a_mariadb_page_reference_can_project_its_null_rank(
    damaged_case: CaseLoader, rank: str, projected: bool, accepted: bool
) -> None:
    case = damaged_case("m-object-query-004-order-by-nulls-last-asc.yaml")
    case.raw["when"]["page"] = {"size": 1, "offset": 0}
    statement = case.then["statements"][0]
    golden = statement["sql"]["mariadb"].replace("limit ?", ", t0.id asc limit ? offset ?")
    statement.update(sql={"mariadb": golden}, binds=[2, 0])
    del case.raw["then"]["rows"]
    case.raw["then"]["graph"] = {"Order": [_ORDER_NODES[1]]}
    case.raw["then"]["page"] = {"hasNext": True}
    reference = case.then["referenceSql"].split(" order by ", 1)[0]
    if projected:
        alias = "parallax_page_order_sku_null"
        reference = reference.replace(" from ", f", {rank} as {alias} from ")
        rank = alias
    case.raw["then"]["referenceSql"] = f"{reference} order by {rank}, sku, id"
    whole = [*_orders(1, 2), dict(_ORDERS[3], sku=None)]
    reads = ScriptedReads("mariadb", results=[whole[:2], _ranked(whole)])

    if accepted:
        assert_case_read(case, reads)
    else:
        with pytest.raises(CaseFailure, match="exactly the query's Continuation Order"):
            assert_case_read(case, reads)


@pytest.mark.parametrize(
    "order",
    ["id, name desc", "name", "id desc"],
    ids=["additional-tiebreaker", "different-key", "different-direction"],
)
def test_a_paged_reference_uses_the_query_continuation_order(
    damaged_case: CaseLoader, order: str
) -> None:
    case = _order_page(damaged_case(_ORDERS_CASE), size=1, offset=1, delivered=(1,), has_next=True)
    case.raw["then"]["referenceSql"] = f"{_ORDER_REFERENCE.removesuffix('id')}{order}"
    twin = dict(_ORDERS[1], name="Twin")
    reads = ScriptedReads(results=[[_ORDERS[1], _ORDERS[2]], _ranked([twin, *_orders(1, 2)])])

    with pytest.raises(CaseFailure, match="exactly the query's Continuation Order"):
        assert_case_read(case, reads)


@pytest.mark.parametrize("dialect", ["postgres", "mariadb"])
def test_a_page_reference_can_project_document_order_values(
    damaged_case: CaseLoader, dialect: str
) -> None:
    case = damaged_case("m-snapshot-read-035-stream-order-document-resident.yaml")
    del case.raw["when"]["stream"]
    case.raw["when"]["page"] = {"size": 1, "offset": 0}
    statement = case.then["statements"][0]
    _, source = statement["sql"][dialect].split(" from ", 1)
    sql = f"select t0.id, t0.traveler_id, not t0.payload is null, t0.payload from {source}"
    case.raw["then"]["statements"] = [
        {"sql": {dialect: f"{sql} offset ?"}, "binds": [*statement["binds"][dialect][2:], 0]}
    ]
    destination, nights = (
        ("payload ->> 'destination'", "cast(payload ->> 'nights' as integer)")
        if dialect == "postgres"
        else (
            "json_value(payload, '$.destination')",
            "cast(json_value(payload, '$.nights') as signed)",
        )
    )
    placement = " nulls last" if dialect == "postgres" else ""
    case.raw["then"]["referenceSql"] = (
        f"select id, traveler_id, payload, {destination} as parallax_page_order_destination, "
        f"{nights} as parallax_page_order_nights from px.trip "
        f"order by parallax_page_order_destination desc{placement}, "
        f"parallax_page_order_nights desc{placement}, id"
    )
    case.raw["then"]["graph"]["Trip"] = case.then["graph"]["Trip"][:1]
    case.raw["then"]["page"] = {"hasNext": True}
    case.raw["then"]["databaseCalls"] = 1
    rows = [
        {"id": 51, "traveler_id": 1, "payload": {"destination": "Oslo", "nights": 3}},
        {"id": 53, "traveler_id": 2, "payload": {"destination": "Bergen", "nights": 7}},
    ]

    assert_case_read(case, ScriptedReads(dialect, results=[rows, _ranked(rows)]))


@pytest.mark.parametrize("dialect", ["postgres", "mariadb"])
def test_a_page_over_concrete_tables_derives_its_shared_document_order(
    damaged_case: CaseLoader, dialect: str
) -> None:
    case = damaged_case("m-inheritance-136-tpcs-union-vo-projection.yaml")
    case.raw["when"]["page"] = {"size": 1, "offset": 0}
    statement = case.then["statements"][0]
    sql = f"{statement['sql'][dialect]}, u.id asc limit ? offset ?"
    binds = [*statement["binds"][dialect], 2, 0]
    statement.update(sql={dialect: sql}, binds=binds)
    case.raw["then"]["page"] = {"hasNext": True}
    whole = case.then["referenceSql"]
    title = (
        "jsonb_extract_path_text(payload, 'title')"
        if dialect == "postgres"
        else "json_value(payload, '$.title')"
    )
    case.raw["then"]["referenceSql"] = (
        f"select id, payload, family_variant, {title} as parallax_page_order_title "
        f"from ({whole}) publications order by parallax_page_order_title desc, id"
    )
    stopped = RuntimeError("root statement reached")
    reads = ScriptedReads(dialect, results=[stopped])

    assert is_canonical(sql, dialect)
    with pytest.raises(RuntimeError, match="root statement reached"):
        assert_case_read(case, reads)
    assert [sent_binds for _, sent_binds in reads.calls] == [tuple(binds)]


# --- a page's Include levels and milestone roots ------------------------------


def _deep_fetch_page(case: Case, *, item_keys: list[int]) -> Case:
    """`m-snapshot-read-027`'s read restated as its middle page: order 2, one root."""
    root = (
        f"select {_ORDER_COLUMNS} from px.orders t0 where t0.id = any(cast(? as bigint[])) "
        "order by t0.id asc limit ? offset ?"
    )
    items, statuses = case.then["statements"][1], case.then["statements"][2]
    graph = case.then["graph"]["Order"][1]
    case.raw["when"] = {**case.when, "page": {"size": 1, "offset": 1}}
    del case.raw["when"]["stream"]
    case.raw["then"] = {
        "statements": [
            {"sql": {"postgres": root}, "binds": [[1, 2, 42], 2, 1]},
            {"sql": {"postgres": items["sql"]["postgres"]}, "binds": [item_keys]},
            {"sql": {"postgres": statuses["sql"]["postgres"]}, "binds": [[21]]},
        ],
        "graph": {"Order": [graph]},
        "referenceSql": f"{case.then['referenceSql']} order by id",
        "page": {"hasNext": True},
        "databaseCalls": 3,
    }
    return case


def _deep_fetch_script() -> list[list[dict[str, Any]]]:
    item = {"id": 21, "order_id": 2, "sku": "A-300", "quantity": 4, "shipped_on": "2024-02-20"}
    return [_orders(2, 42), _ranked(_orders(1, 2, 42)), [item], []]


def test_a_paged_deep_fetch_costs_one_statement_per_level_for_its_kept_roots(
    damaged_case: CaseLoader,
) -> None:
    case = _deep_fetch_page(damaged_case(_DEEP_FETCH), item_keys=[2])
    reads = ScriptedReads(results=_deep_fetch_script())

    assert_case_read(case, reads)

    assert len(reads.calls) == 4


def test_a_simple_page_also_requires_an_independent_reference(damaged_case: CaseLoader) -> None:
    case = _order_page(
        damaged_case(_ORDERS_CASE), size=2, offset=1, delivered=(2, 3), has_next=True
    )
    del case.raw["then"]["referenceSql"]

    with pytest.raises(CaseFailure, match="requires referenceSql"):
        assert_case_read(case, ScriptedReads())


def test_a_paged_deep_fetch_gathering_its_lookahead_roots_children_is_refused(
    damaged_case: CaseLoader,
) -> None:
    case = _deep_fetch_page(damaged_case(_DEEP_FETCH), item_keys=[2, 42])

    with pytest.raises(CaseFailure, match="binds"):
        assert_case_read(case, ScriptedReads(results=_deep_fetch_script()))


def test_a_paged_deep_fetch_listing_an_unused_level_is_refused(damaged_case: CaseLoader) -> None:
    case = _deep_fetch_page(damaged_case(_DEEP_FETCH), item_keys=[2])
    case.raw["then"]["statements"].append(case.then["statements"][2])
    case.raw["then"]["databaseCalls"] = 4

    with pytest.raises(CaseFailure, match="unused deep-fetch child"):
        assert_case_read(case, ScriptedReads(results=_deep_fetch_script()))


def _history_page(case: Case) -> Case:
    root = (
        "select t0.id, t0.invoice_id, t0.amount, t0.in_z, t0.out_z from px.invoice_line t0 "
        "where t0.invoice_id = ? order by t0.id asc, t0.in_z asc limit ? offset ?"
    )
    case.raw["when"] = {**case.when, "page": {"size": 2, "offset": 1}}
    del case.raw["when"]["stream"]
    graphs = case.then["graphs"]
    case.raw["then"] = {
        "statements": [{"sql": {"postgres": root}, "binds": [100, 3, 1]}],
        "referenceSql": (
            "select id, invoice_id, amount, in_z, out_z from px.invoice_line "
            "where invoice_id = 100 order by id, in_z"
        ),
        "graphs": [
            {
                "pin": graphs[0]["pin"],
                "graph": {"InvoiceLine": [graphs[0]["graph"]["InvoiceLine"][1]]},
            },
            graphs[1],
        ],
        "page": {"hasNext": False},
        "databaseCalls": 1,
    }
    return case


def test_a_milestone_page_counts_each_milestone_as_a_root(damaged_case: CaseLoader) -> None:
    case = _history_page(damaged_case(_HISTORY))
    reads = ScriptedReads(results=[[_LINES[1], _LINES[2]], _ranked(_LINES)])

    assert_case_read(case, reads)


def test_a_milestone_page_graphs_follow_milestone_rank(damaged_case: CaseLoader) -> None:
    case = _history_page(damaged_case(_HISTORY))
    case.raw["then"]["graphs"].reverse()
    reads = ScriptedReads(results=[[_LINES[1], _LINES[2]], _ranked(_LINES)])

    with pytest.raises(CaseFailure, match="milestone rank order"):
        assert_case_read(case, reads)


def test_a_milestone_page_requires_an_independent_reference(damaged_case: CaseLoader) -> None:
    case = _history_page(damaged_case(_HISTORY))
    del case.raw["then"]["referenceSql"]

    with pytest.raises(CaseFailure, match="requires referenceSql"):
        assert_case_read(case, ScriptedReads())


def test_a_milestone_page_past_the_end_publishes_no_graphs(damaged_case: CaseLoader) -> None:
    case = _history_page(damaged_case(_HISTORY))
    case.raw["when"]["page"]["offset"] = 3
    case.raw["then"]["statements"][0]["binds"][-1] = 3
    case.raw["then"]["graphs"] = []
    reads = ScriptedReads(results=[[], _ranked(_LINES)])

    assert_case_read(case, reads)


# --- a paged read step in a locking unit of work ------------------------------


_JOIN_BACK_STEP = {
    "postgres": (
        "select t0.id, t0.owner, t0.balance, t0.version from (select t0.id from px.account t0 "
        "order by t0.id asc limit ? offset ?) p join px.account t0 on p.id = t0.id "
        "order by t0.id asc for share of t0"
    ),
    "mariadb": (
        "select t0.id, t0.owner, t0.balance, t0.version from (select t0.id from px.account t0 "
        "order by t0.id asc limit ? offset ?) p join px.account t0 on p.id = t0.id "
        "order by t0.id asc lock in share mode"
    ),
}


def _locking_page_step(case: Case, sql: dict[str, str]) -> Case:
    step = case.when["scenario"][0]
    del step["stream"]
    step["page"] = {"size": 1, "offset": 1}
    step["statements"] = [{"sql": sql, "binds": [2, 1]}]
    step["databaseCalls"] = 1
    step["referenceSql"] = "select id, owner, balance, version from px.account order by id"
    step["expectRows"] = [{"id": 2, "owner": "Linus", "balance": "250.00", "version": 1}]
    case.raw["then"]["databaseCalls"] = 1
    return case


@pytest.mark.parametrize("dialect", ["postgres", "mariadb"])
def test_a_locking_page_step_joins_its_window_back_to_the_rows_it_locks(
    damaged_case: CaseLoader, dialect: str
) -> None:
    case = _locking_page_step(damaged_case(_LOCKING_STEP), _JOIN_BACK_STEP)
    reads = ScriptedReads(dialect, results=[_accounts(2, 3), _ranked(_accounts(1, 2, 3))])

    ScenarioRowObservations(case).assert_step(0, reads)

    assert reads.calls[0] == (_JOIN_BACK_STEP[dialect], (2, 1))


@pytest.mark.parametrize("dialect", ["postgres", "mariadb"])
def test_a_locking_page_step_cannot_omit_its_lookahead(
    damaged_case: CaseLoader, dialect: str
) -> None:
    sql = _JOIN_BACK_STEP[dialect].replace(
        "px.account t0 order", "px.account t0 where t0.id < 3 order"
    )
    case = _locking_page_step(damaged_case(_LOCKING_STEP), {dialect: sql})
    reads = ScriptedReads(dialect, results=[_accounts(2), _ranked(_accounts(1, 2, 3))])

    with pytest.raises(CaseFailure, match=r"scenario\[0\].*referenceSql derives True"):
        ScenarioRowObservations(case).assert_step(0, reads)


@pytest.mark.parametrize("dialect", ["postgres", "mariadb"])
def test_a_locking_page_step_cannot_replace_its_lookahead(
    damaged_case: CaseLoader, dialect: str
) -> None:
    sql = _JOIN_BACK_STEP[dialect].replace(
        "px.account t0 order", "px.account t0 where t0.id <> ? order"
    )
    case = _locking_page_step(damaged_case(_LOCKING_STEP), {dialect: sql})
    case.when["scenario"][0]["statements"][0]["binds"] = [3, 2, 1]
    later = dict(_ACCOUNTS[3], id=4)
    reads = ScriptedReads(
        dialect, results=[[*_accounts(2), later], _ranked([*_accounts(1, 2, 3), later])]
    )

    assert is_canonical(sql, dialect)
    with pytest.raises(CaseFailure, match=r"scenario\[0\].*disagrees.*lookahead at offset 2"):
        ScenarioRowObservations(case).assert_step(0, reads)


@pytest.mark.parametrize("dialect", ["postgres", "mariadb"])
@pytest.mark.parametrize(
    ("candidate", "identity", "diagnostic"),
    [
        ("t0.id, t0.owner parallax_seek_0", "p.id = t0.id", "captures no coordinate"),
        ("t0.owner", "p.owner = t0.owner", "complete physical key"),
    ],
)
def test_a_locking_page_step_grades_the_candidates_identity(
    damaged_case: CaseLoader, dialect: str, candidate: str, identity: str, diagnostic: str
) -> None:
    sql = _JOIN_BACK_STEP[dialect].replace("select t0.id from", f"select {candidate} from")
    sql = sql.replace("p.id = t0.id", identity)
    case = _locking_page_step(damaged_case(_LOCKING_STEP), {dialect: sql})
    reads = ScriptedReads(dialect, results=[_accounts(2, 3), _accounts(1, 2, 3)])

    with pytest.raises(CaseFailure, match=diagnostic):
        ScenarioRowObservations(case).assert_step(0, reads)


def test_a_page_step_refuses_a_reference_tie_at_its_offset(damaged_case: CaseLoader) -> None:
    case = _locking_page_step(damaged_case(_LOCKING_STEP), _JOIN_BACK_STEP)
    whole = _ranked([dict(_ACCOUNTS[2], owner="Twin"), *_accounts(2, 3)])
    whole[1]["parallax_page_rank"] = whole[0]["parallax_page_rank"]
    reads = ScriptedReads(results=[_accounts(2, 3), whole])

    with pytest.raises(CaseFailure, match=r"scenario\[0\].*indeterminate page window"):
        ScenarioRowObservations(case).assert_step(0, reads)


@pytest.mark.parametrize("dialect", ["postgres", "mariadb"])
def test_a_locking_page_step_skipping_on_its_locking_select_is_refused(
    damaged_case: CaseLoader, dialect: str
) -> None:
    suffix = {"postgres": "for share of t0", "mariadb": "lock in share mode"}[dialect]
    plain = (
        "select t0.id, t0.owner, t0.balance, t0.version from px.account t0 "
        f"order by t0.id asc limit ? offset ? {suffix}"
    )
    case = _locking_page_step(damaged_case(_LOCKING_STEP), {"postgres": plain, "mariadb": plain})

    with pytest.raises(CaseFailure, match="inside the unlocked candidate relation"):
        ScenarioRowObservations(case).assert_step(0, ScriptedReads(dialect, results=[]))


def test_a_page_step_publishing_its_roots_out_of_order_is_refused(
    damaged_case: CaseLoader,
) -> None:
    case = _locking_page_step(damaged_case(_LOCKING_STEP), _JOIN_BACK_STEP)
    step = case.when["scenario"][0]
    step["page"] = {"size": 2, "offset": 0}
    step["statements"][0]["binds"] = [3, 0]
    step["expectRows"] = [
        {"id": 2, "owner": "Linus", "balance": "250.00", "version": 1},
        {"id": 1, "owner": "Ada", "balance": "100.00", "version": 1},
    ]
    reads = ScriptedReads(results=[_accounts(1, 2, 3), _ranked(_accounts(1, 2, 3))])

    with pytest.raises(CaseFailure, match="expectRows"):
        ScenarioRowObservations(case).assert_step(0, reads)


def test_a_page_step_requires_an_authored_row_observation(damaged_case: CaseLoader) -> None:
    case = _locking_page_step(damaged_case(_LOCKING_STEP), _JOIN_BACK_STEP)
    step = case.when["scenario"][0]
    del step["expectRows"]
    del step["referenceSql"]
    reads = ScriptedReads(results=[_accounts(1, 2)])

    with pytest.raises(CaseFailure, match="requires expectRows"):
        ScenarioRowObservations(case).assert_step(0, reads)
