"""An offset page's two statement forms (m-sql *Offset pages*), text and binds.

The unlocked page is its query's ordinary read in the Continuation Order with
the window ``limit ? offset ?`` as its outermost tail. The locking page selects
that window in an unlocked candidate relation projecting the physical key and
locks only what it returns by joining back to the base Table, so no offset
skips past a locked row.
"""

from __future__ import annotations

from typing import Final

from parallax.core.internal import continuation, read_planning
from parallax.core.internal.base import INFINITY
from parallax.core.internal.dialect import POSTGRES
from parallax.core.internal.metamodel import Metamodel
from parallax.core.internal.metamodel import TemporalDimension as AxisKind
from parallax.core.internal.object_query import AsOf, OrderKey, object_query, validate_object_query
from parallax.core.internal.object_query._resolved import ResolvedObjectQuery
from parallax.core.internal.predicate import Comparison, FieldSubject, PredicateNode, TrueNode
from parallax.core.internal.sql_gen._context import LoweredStatement
from parallax.descriptor import _records
from tests._support.sql import compile_nonempty_read, compile_nonempty_template
from tests.unit._corpus_model_support import formed
from tests.unit._corpus_model_support import model as accepted_model
from tests.unit._corpus_model_support import target as entity_of

ORDERS = accepted_model("orders")
POSITIONS = accepted_model("position")
TRAVERSAL = accepted_model("predicate-traversal")
_BEACONS: Final = formed(
    _records.Metamodel(
        entities=(
            _records.Entity(
                name="Beacon",
                table="beacon",
                layout=_records.DocumentLayout(column="payload"),
                attributes=(
                    _records.Attribute(name="id", type="int64", column="id", primary_key=True),
                    _records.Attribute(name="rank", type="int64", column="rank"),
                ),
            ),
        )
    )
)
_PROJECTION = read_planning.ReadProjectionRequest("none", False)
_ORDER_COLUMNS = "t0.id, t0.name, t0.sku, t0.qty, t0.price, t0.active, t0.ordered_on"
_RANK = "cast(jsonb_extract_path_text(t0.payload, ?) as bigint)"


def _page(
    model: Metamodel,
    target: str,
    *keys: OrderKey,
    predicate: PredicateNode | None = None,
    offset: int = 4,
    limit: int = 3,
) -> ResolvedObjectQuery:
    entity = entity_of(model, target)
    query = object_query(
        entity.identity,
        predicate or TrueNode(),
        order_by=keys,
        temporal={
            "valid-time" if axis.dimension is AxisKind.VALID_TIME else "transaction-time": AsOf(
                "latest"
            )
            for axis in entity.declared_as_of_axes
        },
    )
    pages = continuation.plan(validate_object_query(entity, query, model), model)
    return pages.offset_page(offset, limit=limit)


def _lowered(model: Metamodel, page: ResolvedObjectQuery, *, shared_lock: bool) -> LoweredStatement:
    planned = read_planning.plan(page, model, projection=_PROJECTION).root
    return compile_nonempty_read(planned, model, POSTGRES, shared_lock=shared_lock).statement


def test_an_unlocked_page_carries_its_window_as_its_outermost_tail() -> None:
    statement = _lowered(ORDERS, _page(ORDERS, "Order"), shared_lock=False)
    assert statement.sql == (
        f"select {_ORDER_COLUMNS} from px.orders t0 order by t0.id asc limit ? offset ?"
    )
    assert statement.binds == (3, 4)


def test_a_first_page_binds_its_offset_too() -> None:
    statement = _lowered(ORDERS, _page(ORDERS, "Order", offset=0), shared_lock=False)
    assert statement.sql.endswith("limit ? offset ?")
    assert statement.binds == (3, 0)


def test_a_locking_page_locks_only_the_rows_its_candidate_relation_selects() -> None:
    statement = _lowered(ORDERS, _page(ORDERS, "Order"), shared_lock=True)
    assert statement.sql == (
        f"select {_ORDER_COLUMNS} from (select t0.id from px.orders t0 "
        "order by t0.id asc limit ? offset ?) p join px.orders t0 on p.id = t0.id "
        "order by t0.id asc for share of t0"
    )
    assert statement.binds == (3, 4)


def test_a_locking_temporal_page_joins_back_on_every_physical_key_column() -> None:
    page = _page(POSITIONS, "Position", OrderKey(attr="parallax.compatibility.Position.validEnd"))
    statement = _lowered(POSITIONS, page, shared_lock=True)
    columns = "t0.pos_id, t0.acct_num, t0.val, t0.from_z, t0.thru_z, t0.in_z, t0.out_z"
    assert statement.sql == (
        f"select {columns} from (select t0.pos_id, t0.out_z, t0.thru_z from px.position t0 "
        "where t0.thru_z = ? and t0.out_z = ? order by t0.thru_z asc, t0.pos_id asc "
        "limit ? offset ?) p join px.position t0 on p.pos_id = t0.pos_id "
        "and p.out_z = t0.out_z and p.thru_z = t0.thru_z "
        "order by t0.thru_z asc, t0.pos_id asc for share of t0"
    )
    assert statement.binds == (INFINITY, INFINITY, 3, 4)


def test_a_locking_page_binds_its_text_order_through_document_ordering_paths() -> None:
    # The candidate's predicate and ordering paths, then its window, then the
    # outer ordering's own path: the locking select repeats the order over the
    # locked row and carries no window of its own.
    page = _page(
        _BEACONS,
        "Beacon",
        OrderKey(attr="Beacon.rank"),
        predicate=Comparison(op="greaterThan", subject=FieldSubject("Beacon.rank"), value=5),
    )
    statement = _lowered(_BEACONS, page, shared_lock=True)
    assert statement.sql == (
        "select t0.id, not t0.payload is null, t0.payload from (select t0.id from px.beacon t0 "
        f"where {_RANK} > ? order by {_RANK} asc, t0.id asc limit ? offset ?) p "
        f"join px.beacon t0 on p.id = t0.id order by {_RANK} asc, t0.id asc for share of t0"
    )
    assert statement.binds == ("rank", 5, "rank", 3, 4, "rank")


def test_an_unlocked_union_page_carries_its_window_on_the_outer_select_alone() -> None:
    statement = _lowered(TRAVERSAL, _page(TRAVERSAL, "Vehicle"), shared_lock=False)
    assert statement.sql == (
        "select u.id, u.maker, u.dealer_id, u.gears, u.seats, u.family_variant from ("
        "select t0.id, t0.maker, t0.dealer_id, t0.gears, cast(null as int) seats, "
        "'Bike' family_variant from px.traversal_bike t0 union all "
        "select t0.id, t0.maker, t0.dealer_id, cast(null as int) gears, t0.seats, "
        "'Car' family_variant from px.traversal_car t0) u order by u.id asc limit ? offset ?"
    )
    assert statement.binds == (3, 4)


def test_a_rendered_page_template_equals_its_direct_compilation() -> None:
    page = _page(ORDERS, "Order", offset=40, limit=6)
    planned = read_planning.plan(page, ORDERS, projection=_PROJECTION).root
    for shared_lock in (False, True):
        template = compile_nonempty_template(planned, ORDERS, POSTGRES, shared_lock=shared_lock)
        direct = compile_nonempty_read(planned, ORDERS, POSTGRES, shared_lock=shared_lock)
        rendered = template.render(query=page).statement
        assert (rendered.sql, rendered.binds) == (direct.statement.sql, direct.statement.binds)
