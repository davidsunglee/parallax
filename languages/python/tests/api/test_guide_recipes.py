"""The README's and the Python Guide's teaching recipes against real Postgres.

Each recipe's source is a published snippet, so these tests grade the outcome a
reader is told to expect. The database-free run-through at the end drives the
recipe bodies it lists through the shipped surface over a scripted port.
"""

from __future__ import annotations

import contextlib
import datetime as dt
import io
import json
from collections.abc import Callable, Mapping, Sequence
from decimal import Decimal
from typing import Any, assert_type, cast

import pytest

from parallax.conformance import guide_recipes
from parallax.conformance._lifecycle_observation import LifecycleObservation
from parallax.conformance.guide_models import (
    SHOP_MODEL,
    Address,
    BankTransfer,
    CardPayment,
    CreditLimit,
    Customer,
    Order,
    Payment,
    Price,
    Product,
    Shipment,
    Subscription,
    Supplier,
    Ticket,
    TicketNote,
)
from parallax.conformance.guide_recipes import (
    CarrierDelivery,
    Cart,
    CartLine,
    CourierDelivery,
    Delivery,
    PostalDelivery,
    StorePickup,
    a_page_of_orders_as_json,
    a_scope_for_reports,
    a_scope_for_slow_conflicts,
    a_screen_of_orders,
    a_wire_price_and_its_pin,
    add_a_customer_from_json,
    add_a_surcharge_to_every_order,
    add_and_find_a_customer,
    add_to_an_order,
    add_to_an_order_once,
    add_to_an_order_under_a_lock,
    amend_a_value_read_earlier,
    amend_after_reading_it_again,
    arrange_a_pickup,
    cancel_an_order,
    cancel_reviewed_orders,
    cancel_unless_changed,
    card_payments_ending_in,
    card_payments_over,
    change_a_credit_limit,
    change_a_limit_shown_earlier,
    change_a_price_from,
    change_a_reviewed_limit,
    change_a_reviewed_total,
    change_a_reviewed_total_within_the_limit,
    change_an_email,
    configure_the_database,
    connect_with_transaction_defaults,
    correct_a_past_price,
    correct_a_price_as_recorded_then,
    credit_limit_history,
    credit_limit_on_record,
    current_credit_limit,
    customer_as_json,
    customer_for_page_and_api,
    customer_with_email,
    customer_with_their_orders,
    customers_and_orders_from_one_snapshot,
    customers_and_orders_one_read_at_a_time,
    customers_named,
    customers_with_a_large_recent_order,
    customers_with_a_recent_order_and_a_large_one,
    customers_with_an_order_over,
    customers_with_an_order_over_as_wire,
    delete_the_shipments_of,
    deliveries_for,
    discontinue_a_tea,
    discount_a_screen_of_orders,
    draft_a_ticket,
    every_stored_price,
    export_customers,
    file_one_draft_twice,
    forget_an_email_address,
    grant_a_credit_limit,
    largest_orders_since,
    list_a_seasonal_tea,
    list_a_tea,
    look_up_a_customer,
    open_a_ticket,
    open_a_ticket_with_a_note,
    open_an_account,
    open_an_account_even_if_the_order_fails,
    orders_of,
    orders_placed_on,
    orders_sharing_their_customers,
    orders_with_their_customer,
    payments_for,
    place_an_order,
    place_an_order_within_the_limit,
    place_two_orders,
    place_two_orders_together,
    place_two_orders_together_serializably,
    price_holds_until,
    price_on,
    price_on_as_recorded_at,
    prices_during,
    products_and_unreadable_rows,
    products_named,
    record_an_order,
    register_a_customer,
    remove_carts_in_passes,
    remove_carts_one_at_a_time,
    rename_a_customer_through_wire,
    rename_a_supplier,
    replace_contact_details,
    reprice_a_tea_for,
    reprice_from_a_review,
    resubscribe,
    run_a_summer_sale,
    shipments_to,
    subscribe,
    table_statements,
    the_shops_binding,
    the_shops_binding_as_configured,
    total_of_every_order,
    tracked_deliveries_for,
    what_each_orders_customer_spent,
    who_placed,
    withdraw_a_credit_limit,
)
from parallax.conformance.scripted_clock import ScriptedClock
from parallax.core import (
    LATEST,
    TX_TIME,
    VALID_TIME,
    ConflictError,
    DomainModel,
    Edge,
    ExecutionLifecycleHandler,
    ExecutionLifecycleHandlerError,
    NoResultFound,
    Pin,
    RootExecution,
    TemporalBound,
    TooManyResultsFound,
    UsageError,
)
from parallax.core.execution_lifecycle import (
    AttemptCommitted,
    AttemptRolledBack,
    ExecutionEvent,
    ReadFinished,
    TransactionAttemptFinished,
    TransactionAttemptStarted,
)
from parallax.core.execution_lifecycle._events import TransactionAttemptOutcome
from parallax.core.internal.db_error import DatabaseError
from parallax.core.internal.db_port import (
    Bind,
    Committed,
    DatabaseConnection,
    Row,
    TransactionOutcome,
)
from parallax.core.internal.dialect import POSTGRES, Dialect
from parallax.core.internal.entity import model_of
from parallax.core.internal.execution import (
    AdaptiveBackoff,
    RetryPolicy,
    TxnOptions,
)
from parallax.core.internal.read_delivery import InvalidDataError
from parallax.core.internal.unit_work import (
    OPTIMISTIC_LOCK_CONFLICT,
    TRANSACTION_ROLLBACK_ONLY,
    WRITE_INSTRUCTION_INVALID,
    WritePreconditionError,
)
from parallax.postgres import PostgresAdapter, PostgresBinding, PostgresLocation
from parallax.snapshot import (
    Database,
    ReadOnlyTxnContext,
    ScopedDatabase,
    TxnContext,
    WireEntity,
    connect,
    edge_of,
    pin_of,
)
from tests._support.bindings import TEST_BINDING
from tests._support.db_port import ConnectsAsItself, projected_row
from tests._support.errors import raises_code, retry_notes
from tests._support.retry import TINY_BACKOFF
from tests._support.root_ownership import own_root
from tests.api._peer_commit import commit_as_a_peer

_OPEN = TemporalBound.INFINITY
_JAN = dt.datetime(2024, 1, 1, tzinfo=dt.UTC)
_FEB = dt.datetime(2024, 2, 1, tzinfo=dt.UTC)
_MAR = dt.datetime(2024, 3, 1, tzinfo=dt.UTC)
_MAY = dt.datetime(2024, 5, 1, tzinfo=dt.UTC)
_JUN = dt.datetime(2024, 6, 1, tzinfo=dt.UTC)
_JUL = dt.datetime(2024, 7, 1, tzinfo=dt.UTC)
_SEP = dt.datetime(2024, 9, 1, tzinfo=dt.UTC)
_OCT = dt.datetime(2024, 10, 1, tzinfo=dt.UTC)


def _shop(profile_run: Any, **connect_options: Any) -> ScopedDatabase:
    profile_run.reset(model_of(SHOP_MODEL), {}, TEST_BINDING)
    return own_root(
        connect(profile_run.port, SHOP_MODEL, **connect_options, binding=TEST_BINDING)
    ).using_database_login()


def _seed_customers(db: ScopedDatabase) -> None:
    db.transact(
        lambda tx: (
            tx.insert(Customer(id=1, name="Ada", email="ada@example.com")),
            tx.insert(Customer(id=2, name="Grace", email=None)),
            tx.insert(
                Order(id=10, customer_id=1, placed_on=dt.date(2024, 4, 1), total=Decimal("150.00"))
            ),
            tx.insert(
                Order(id=11, customer_id=1, placed_on=dt.date(2024, 4, 9), total=Decimal("20.00"))
            ),
            tx.insert(
                Order(id=12, customer_id=2, placed_on=dt.date(2024, 4, 3), total=Decimal("40.00"))
            ),
        )
    )


def test_the_generated_statements_create_tables_the_first_program_runs_against(
    profile_run: Any,
) -> None:
    # The provisioned schema grants the test login's role its table privileges;
    # replacing the tables with the recipe's own statements, as a migration
    # would, leaves that grant to restate.
    model = DomainModel(Customer, Order)
    profile_run.reset(model_of(model), {}, TEST_BINDING)
    with contextlib.closing(profile_run.control()) as control:
        control.execute_write("drop table px.customer, px.orders", ())
        for statement in table_statements(model, TEST_BINDING):
            control.execute_write(statement, ())
        control.execute_write(
            "grant select, insert, update, delete on all tables in schema px "
            f'to "{profile_run.default_role.name}"',
            (),
        )

    adapter = configure_the_database(profile_run.connection_info, profile_run.credentials.secret)
    customer = add_and_find_a_customer(adapter, TEST_BINDING)

    assert type(customer) is Customer
    assert (customer.id, customer.name, customer.email) == (1, "Ada Lovelace", "ada@example.com")


def test_a_generated_key_s_sequence_is_created_before_the_tables_that_draw_from_it() -> None:
    statements = table_statements(
        DomainModel(Ticket, TicketNote), PostgresBinding(default=PostgresLocation(schema="shop"))
    )

    assert statements[0] == (
        "create sequence shop.support_ids as bigint increment by 100"
        " minvalue -9223372036854775808 maxvalue 9223372036854775807 start with 1 no cycle"
    )
    assert [statement.split(" (")[0] for statement in statements[1:]] == [
        "create table shop.ticket",
        "create table shop.ticket_note",
    ]


def test_a_keyless_draft_reads_its_key_as_unset() -> None:
    draft = draft_a_ticket(1, "Broken kettle")

    assert draft.id is None
    assert "id" not in draft.model_fields_set


def _support_ids_reserved(profile_run: Any) -> int:
    with contextlib.closing(profile_run.control()) as control:
        ((last_value,),) = control.execute("select last_value from px.support_ids", ())
    return int(last_value)


def test_a_keyless_insert_returns_a_keyed_ticket_without_its_stored_version(
    profile_run: Any,
) -> None:
    db = _shop(profile_run)

    ticket = open_a_ticket(db, 1, "Broken kettle")

    assert type(ticket) is Ticket
    assert (ticket.id, ticket.customer_id, ticket.subject) == (1, 1, "Broken kettle")
    assert ticket.version is None
    assert "version" not in ticket.model_fields_set
    stored = db.find(Ticket.where(Ticket.id == 1)).result()
    assert (stored.subject, stored.version) == ("Broken kettle", 1)


def test_a_child_is_keyed_by_its_parent_s_returned_key_and_the_returned_value_stays_as_inserted(
    profile_run: Any,
) -> None:
    db = _shop(profile_run)

    ticket, stored = open_a_ticket_with_a_note(db, 1, "Broken kettle", "Asked for a photo")

    assert (ticket.id, ticket.subject, ticket.version) == (1, "Broken kettle", None)
    assert (stored.id, stored.subject, stored.version) == (1, "Broken kettle (noted)", 1)
    (note,) = db.find(TicketNote.where(TicketNote.ticket_id == ticket.id)).results()
    # One allocator keys both entities, so the note's key follows the ticket's.
    assert (note.id, note.body) == (2, "Asked for a photo")
    assert _support_ids_reserved(profile_run) == 1


def test_one_draft_inserted_twice_opens_two_tickets(profile_run: Any) -> None:
    db = _shop(profile_run)
    draft = draft_a_ticket(1, "Broken kettle")

    first, second = file_one_draft_twice(db, draft)

    assert (first, second) == (1, 2)
    assert draft.id is None
    stored = db.find(Ticket.where(Ticket.customer_id == 1)).results()
    assert sorted(ticket.id for ticket in stored) == [1, 2]


def test_a_gap_insert_stating_a_generated_key_resumes_the_same_subscription(
    profile_run: Any,
) -> None:
    db = _shop(profile_run)

    subscription_id = subscribe(db, 1, "monthly", _JAN, _MAR)
    resubscribe(db, subscription_id, 1, "yearly", _JUL)

    assert subscription_id == 1
    windows = db.find(
        Subscription.where(Subscription.id == subscription_id).history(VALID_TIME)
    ).results()
    assert sorted((w.valid_start, w.valid_end, w.plan) for w in windows) == [
        (_JAN, _MAR, "monthly"),
        (_JUL, _OPEN, "yearly"),
    ]
    with contextlib.closing(profile_run.control()) as control:
        ((last_value,),) = control.execute("select last_value from px.subscription_ids", ())
    assert last_value == 1


def test_the_shops_binding_reads_alike_from_yaml_and_keeps_customers_in_their_own_schema(
    profile_run: Any,
) -> None:
    binding = the_shops_binding()
    assert the_shops_binding_as_configured() == binding
    assert PostgresBinding.from_yaml(binding.to_yaml()) == binding
    assert table_statements(DomainModel(Customer, Order), binding)[0].startswith(
        "create table crm.customer_master ("
    )
    profile_run.reset(model_of(DomainModel(Customer, Order)), {}, binding)

    adapter = configure_the_database(profile_run.connection_info, profile_run.credentials.secret)
    add_and_find_a_customer(adapter, binding)

    with contextlib.closing(profile_run.control()) as control:
        assert control.execute("select id, name from crm.customer_master", ()) == [
            (1, "Ada Lovelace")
        ]
        assert control.execute("select count(*) from shop.orders", ()) == [(0,)]


def test_a_relationship_filter_returns_matching_customers_with_every_order(
    profile_run: Any,
) -> None:
    db = _shop(profile_run)
    _seed_customers(db)

    customers = customers_with_an_order_over(db, Decimal("100.00"))

    assert [customer.name for customer in customers] == ["Ada"]
    # The filter selects customers; the include still loads each one's whole
    # relationship, the small order beside the qualifying one included.
    assert sorted(order.id for order in customers[0].orders) == [10, 11]


def test_the_wire_read_answers_the_typed_reads_values_as_mappings(profile_run: Any) -> None:
    db = _shop(profile_run)
    _seed_customers(db)

    (customer,) = customers_with_an_order_over_as_wire(db, Decimal("100.00"))

    assert {key: customer[key] for key in ("id", "name", "email")} == {
        "id": 1,
        "name": "Ada",
        "email": "ada@example.com",
    }
    orders = cast("Sequence[WireEntity]", customer["orders"])
    assert sorted((order["id"], order["total"]) for order in orders) == [
        (10, "150.00"),
        (11, "20.00"),
    ]


def test_an_order_and_its_customers_change_commit_together(profile_run: Any) -> None:
    db = _shop(profile_run)
    _seed_customers(db)

    place_an_order(db)

    customer = db.find(Customer.where(Customer.id == 1).include(Customer.orders)).result()
    assert customer.email == "ada@example.org"
    assert sorted(order.id for order in customer.orders) == [7, 10, 11]
    placed = next(order for order in customer.orders if order.id == 7)
    assert (placed.total, placed.version) == (Decimal("80.00"), 1)


def test_an_as_of_read_answers_the_limit_recorded_then(profile_run: Any) -> None:
    db = _shop(profile_run, clock=ScriptedClock([_JAN, _MAR]))
    db.transact(lambda tx: tx.insert(CreditLimit(customer_id=1, amount=Decimal("1000.00"))))

    def raise_the_limit(tx: Any) -> None:
        limit = tx.find(CreditLimit.where(CreditLimit.customer_id == 1)).result()
        tx.amend(limit.edit(amount=Decimal("2500.00")))

    db.transact(raise_the_limit)

    assert credit_limit_on_record(db, 1, dt.datetime(2024, 2, 1, tzinfo=dt.UTC)) == Decimal(
        "1000.00"
    )
    assert credit_limit_on_record(db, 1, dt.datetime(2024, 4, 1, tzinfo=dt.UTC)) == Decimal(
        "2500.00"
    )


def test_a_bounded_amendment_changes_only_its_window(profile_run: Any) -> None:
    db = _shop(profile_run)
    db.transact(lambda tx: tx.insert(Price(sku="TEA-1", amount=Decimal("10.00")), valid_from=_JAN))

    run_a_summer_sale(db)

    def price_on(day: dt.datetime) -> Decimal:
        query = Price.where(Price.sku == "TEA-1").as_of(valid_time=day)
        return db.find(query).result().amount

    assert price_on(_MAR) == Decimal("10.00")
    assert price_on(_JUN) == Decimal("8.00")
    assert price_on(_JUL) == Decimal("8.00")
    assert price_on(_SEP) == Decimal("10.00")
    assert price_on(_OCT) == Decimal("10.00")


def test_a_value_object_field_filters_like_a_column(profile_run: Any) -> None:
    db = _shop(profile_run)
    db.transact(
        lambda tx: (
            tx.insert(
                Shipment(
                    id=1,
                    order_id=10,
                    ship_to=Address(street="1 Fjord Vei", city="Bergen", postcode="5003"),
                    tracking_number=None,
                )
            ),
            tx.insert(
                Shipment(
                    id=2,
                    order_id=11,
                    ship_to=Address(street="2 Karl Johans gate", city="Oslo", postcode="0154"),
                    tracking_number="TRK-2",
                )
            ),
        )
    )

    (shipment,) = shipments_to(db, "Oslo")

    assert shipment.id == 2
    assert shipment.ship_to == Address(street="2 Karl Johans gate", city="Oslo", postcode="0154")


def test_a_family_read_materializes_each_concrete_class(profile_run: Any) -> None:
    db = _shop(profile_run)
    db.transact(
        lambda tx: (
            tx.insert(
                CardPayment(id=1, order_id=10, amount=Decimal("100.00"), card_last_four="4242")
            ),
            tx.insert(BankTransfer(id=2, order_id=10, amount=Decimal("50.00"), reference="INV-10")),
            tx.insert(
                CardPayment(id=3, order_id=11, amount=Decimal("20.00"), card_last_four="1111")
            ),
        )
    )

    by_id = {payment.id: payment for payment in payments_for(db, 10)}

    assert sorted(by_id) == [1, 2]
    assert type(by_id[1]) is CardPayment
    assert type(by_id[2]) is BankTransfer
    assert by_id[1].card_last_four == "4242"
    assert by_id[2].reference == "INV-10"


_DELIVERIES = DomainModel(Delivery, CarrierDelivery, CourierDelivery, PostalDelivery, StorePickup)


def test_each_concrete_subtype_is_stored_and_read_through_a_table_of_its_own(
    profile_run: Any,
) -> None:
    assert [
        statement.split(" (")[0] for statement in table_statements(_DELIVERIES, TEST_BINDING)
    ] == [
        "create table px.courier_delivery",
        "create table px.postal_delivery",
        "create table px.store_pickup",
    ]
    profile_run.reset(model_of(_DELIVERIES), {}, TEST_BINDING)
    db = own_root(
        connect(profile_run.port, _DELIVERIES, binding=TEST_BINDING)
    ).using_database_login()
    db.transact(
        lambda tx: (
            tx.insert(CourierDelivery(id=1, order_id=10, tracking_number="C-1", courier="Bud")),
            tx.insert(PostalDelivery(id=2, order_id=10, tracking_number="P-2", service="first")),
            tx.insert(CourierDelivery(id=4, order_id=11, tracking_number="C-4", courier="Ann")),
        )
    )

    arrange_a_pickup(db, 3, 10, "Bergen")

    with contextlib.closing(profile_run.control()) as control:
        pickups = control.execute("select id, order_id, store from px.store_pickup", ())
    assert [tuple(row) for row in pickups] == [(3, 10, "Bergen")]
    by_id = {delivery.id: delivery for delivery in deliveries_for(db, 10)}
    assert {key: type(value) for key, value in by_id.items()} == {
        1: CourierDelivery,
        2: PostalDelivery,
        3: StorePickup,
    }
    tracked = sorted(tracked_deliveries_for(db, 10), key=lambda delivery: delivery.id)
    assert [(type(delivery), delivery.tracking_number) for delivery in tracked] == [
        (CourierDelivery, "C-1"),
        (PostalDelivery, "P-2"),
    ]


_CARTS = DomainModel(Cart, CartLine)


def _carts(
    profile_run: Any, observation: LifecycleObservation, current_lines: Mapping[int, int]
) -> ScopedDatabase:
    """Carts 1 to 3, each holding line ``10 * id``; ``current_lines`` names the
    carts whose current line is set."""
    profile_run.reset(model_of(_CARTS), {}, TEST_BINDING)
    db = own_root(
        connect(
            profile_run.port, _CARTS, binding=TEST_BINDING, lifecycle_provider=observation.provider
        )
    ).using_database_login()

    def seed(tx: TxnContext) -> None:
        for cart_id in (1, 2, 3):
            tx.insert(Cart(id=cart_id, current_line_id=None))
            tx.insert(CartLine(id=cart_id * 10, cart_id=cart_id, sku="TEA-1"))

    def point(tx: TxnContext) -> None:
        for cart in tx.find(Cart.where(Cart.id.in_(list(current_lines)))).results():
            tx.amend(cart.edit(current_line_id=current_lines[cart.id]))

    db.transact(seed)
    if current_lines:
        db.transact(point)
    return db


def _stored_carts(profile_run: Any) -> tuple[list[tuple[object, ...]], list[tuple[object, ...]]]:
    with contextlib.closing(profile_run.control()) as control:
        carts = control.execute("select id, current_line_id from px.cart order by id", ())
        lines = control.execute("select id, cart_id from px.cart_line order by id", ())
    return [tuple(row) for row in carts], [tuple(row) for row in lines]


def test_removing_mutual_references_cart_by_cart_sends_a_statement_per_write(
    profile_run: Any,
) -> None:
    observation = LifecycleObservation()
    db = _carts(profile_run, observation, {})
    mark = observation.database_calls

    remove_carts_one_at_a_time(db, [1, 2])

    assert len(observation.since(mark, "write")) == 4
    assert _stored_carts(profile_run) == ([(3, None)], [(30, 3)])


def test_removing_mutual_references_in_passes_sends_a_statement_per_pass(
    profile_run: Any,
) -> None:
    observation = LifecycleObservation()
    db = _carts(profile_run, observation, {1: 10, 2: 20, 3: 30})
    mark = observation.database_calls

    remove_carts_in_passes(db, [1, 2])

    written = observation.since(mark, "write")
    assert [statement.sql.split(" px.")[0] for statement in written] == [
        "update",
        "delete from",
        "delete from",
    ]
    assert _stored_carts(profile_run) == ([(3, 30)], [(30, 3)])


def test_a_document_layout_entity_reads_like_a_column_one(profile_run: Any) -> None:
    db = _shop(profile_run)
    db.transact(
        lambda tx: (
            tx.insert(Product(sku="TEA-1", name="Green tea", description="Sencha, 100 g")),
            tx.insert(Product(sku="TEA-2", name="Black tea", description=None)),
        )
    )

    (product,) = products_named(db, "Green tea")

    assert (product.sku, product.description) == ("TEA-1", "Sencha, 100 g")
    # Every declared member lives in one JSON document column beside the key.
    with contextlib.closing(profile_run.control()) as control:
        columns = control.execute(
            "select column_name from information_schema.columns "
            "where table_name = 'product' order by column_name",
            (),
        )
    assert [row[0] for row in columns] == ["payload", "sku"]


def test_a_one_off_lookup_answers_the_one_customer(profile_run: Any) -> None:
    db = _shop(profile_run)
    _seed_customers(db)

    customer = look_up_a_customer(db, 2)

    assert (customer.id, customer.name) == (2, "Grace")


class _PeerCommitsAfterTheFirstRead:
    """A lifecycle provider that lets another session commit ``work`` once, right
    after the first read any root it observes finishes."""

    def __init__(self, work: Callable[[], object]) -> None:
        self._work: Callable[[], object] | None = work

    def open(self, execution: RootExecution, /) -> ExecutionLifecycleHandler:
        return self

    def handle(self, event: ExecutionEvent, /) -> None:
        if isinstance(event, ReadFinished) and self._work is not None:
            work, self._work = self._work, None
            commit_as_a_peer(work)

    def report_handler_error(self, error: ExecutionLifecycleHandlerError, /) -> None:
        raise AssertionError(error)


def _seed_customers_and_a_peer_order(profile_run: Any) -> _PeerCommitsAfterTheFirstRead:
    db = _shop(profile_run)
    _seed_customers(db)
    peer = own_root(
        connect(profile_run.port, SHOP_MODEL, binding=TEST_BINDING)
    ).using_database_login()
    return _PeerCommitsAfterTheFirstRead(
        lambda: peer.transact(
            lambda tx: (
                tx.insert(Customer(id=3, name="Edsger", email=None)),
                tx.insert(
                    Order(
                        id=13, customer_id=3, placed_on=dt.date(2024, 4, 5), total=Decimal("9.00")
                    )
                ),
            )
        )
    )


def test_standalone_reads_each_see_the_database_as_it_is_when_they_run(
    profile_run: Any,
) -> None:
    peer = _seed_customers_and_a_peer_order(profile_run)
    db = own_root(
        connect(profile_run.port, SHOP_MODEL, lifecycle_provider=peer, binding=TEST_BINDING)
    ).using_database_login()

    customers, orders = customers_and_orders_one_read_at_a_time(db)

    # The peer committed between the two reads: the second sees its order, the
    # first never saw its customer.
    assert sorted(customer.id for customer in customers) == [1, 2]
    assert sorted(order.id for order in orders) == [10, 11, 12, 13]


def test_reads_in_one_read_only_transaction_agree(profile_run: Any) -> None:
    peer = _seed_customers_and_a_peer_order(profile_run)
    db = own_root(
        connect(profile_run.port, SHOP_MODEL, lifecycle_provider=peer, binding=TEST_BINDING)
    ).using_database_login()

    customers, orders = customers_and_orders_from_one_snapshot(db)

    assert sorted(customer.id for customer in customers) == [1, 2]
    assert sorted(order.id for order in orders) == [10, 11, 12]
    # The peer did commit; a later read sees both of its rows.
    later_customers, later_orders = customers_and_orders_from_one_snapshot(db)
    assert sorted(customer.id for customer in later_customers) == [1, 2, 3]
    assert sorted(order.id for order in later_orders) == [10, 11, 12, 13]


def test_only_a_read_in_the_writing_transaction_licenses_an_amendment(profile_run: Any) -> None:
    db = _shop(profile_run)
    _seed_customers(db)
    shown = db.find(Customer.where(Customer.id == 1)).result()

    with raises_code(UsageError, "write-evidence-unavailable"):
        amend_a_value_read_earlier(db, shown, "ada@example.net")

    assert look_up_a_customer(db, 1).email == "ada@example.com"

    amend_after_reading_it_again(db, 1, "ada@example.net")

    assert look_up_a_customer(db, 1).email == "ada@example.net"


def test_identity_is_shared_within_one_result_root_and_never_across_roots(
    profile_run: Any,
) -> None:
    db = _shop(profile_run)
    _seed_customers(db)

    orders = {order.id: order for order in orders_with_their_customer(db, dt.date(2024, 4, 2))}

    assert sorted(orders) == [11, 12]
    # Order 11 reaches itself again through its customer: one object, not a copy.
    eleven = orders[11]
    assert eleven.customer is not None
    assert sorted(order.id for order in eleven.customer.orders) == [10, 11]
    assert any(order is eleven for order in eleven.customer.orders)


def test_two_result_roots_reaching_one_customer_hold_distinct_objects(profile_run: Any) -> None:
    db = _shop(profile_run)
    _seed_customers(db)

    ten, eleven = (
        order
        for order in orders_with_their_customer(db, dt.date(2024, 4, 1))
        if order.customer_id == 1
    )

    assert ten.customer is not None and eleven.customer is not None
    assert ten.customer is not eleven.customer
    assert ten.customer == eleven.customer


def test_orders_of_one_customer_share_a_customer_at_page_scope(profile_run: Any) -> None:
    db = _shop(profile_run)
    _seed_customers(db)

    orders = orders_sharing_their_customers(db, dt.date(2024, 4, 1))

    assert sorted(order.id for order in orders) == [10, 11, 12]
    assert len({id(order.customer) for order in orders}) == 2


def test_a_stream_totals_each_orders_customer_at_page_scope(profile_run: Any) -> None:
    db = _shop(profile_run)
    _seed_customers(db)

    assert what_each_orders_customer_spent(db, 2) == {
        10: Decimal("170.00"),
        11: Decimal("170.00"),
        12: Decimal("40.00"),
    }


def test_each_result_shape_answers_its_arity(profile_run: Any) -> None:
    db = _shop(profile_run)
    _seed_customers(db)

    found = customer_with_email(db, "ada@example.com")
    assert found is not None and found.id == 1
    assert customer_with_email(db, "nobody@example.com") is None
    assert [order.id for order in orders_placed_on(db, dt.date(2024, 4, 9))] == [11]
    assert orders_placed_on(db, dt.date(2024, 4, 2)) == []

    with pytest.raises(NoResultFound):
        look_up_a_customer(db, 99)

    db.transact(lambda tx: tx.insert(Customer(id=3, name="Ada", email="ada@example.com")))
    with pytest.raises(TooManyResultsFound):
        customer_with_email(db, "ada@example.com")


def test_a_checked_read_hands_back_rows_that_break_the_model(profile_run: Any) -> None:
    db = _shop(profile_run)
    db.transact(lambda tx: tx.insert(Product(sku="TEA-1", name="Green tea", description=None)))
    with contextlib.closing(profile_run.control()) as control:
        control.execute_write(
            "insert into px.product (sku, payload) values ('TEA-2', '{\"description\": "
            '"Oolong"}\')',
            (),
        )

    readable, unreadable = products_and_unreadable_rows(db)

    assert [product.sku for product in readable] == ["TEA-1"]
    (damaged,) = unreadable
    assert (damaged.ordinal, damaged.data) == (1, None)
    assert {issue.code for issue in damaged.issues} == {"stored-data-attribute-null"}
    with pytest.raises(InvalidDataError):
        db.find(Product.where(Product.all)).results()


@pytest.mark.parametrize("page", [1, 2, 100])
def test_a_stream_inside_a_transaction_amends_every_order_exactly_once(
    profile_run: Any, page: int
) -> None:
    db = _shop(profile_run)
    _seed_customers(db)

    amended = add_a_surcharge_to_every_order(db, Decimal("5.00"), page)

    assert amended == 3
    orders = db.find(Order.where(Order.all)).results()
    assert sorted((order.id, order.total, order.version) for order in orders) == [
        (10, Decimal("155.00"), 2),
        (11, Decimal("25.00"), 2),
        (12, Decimal("45.00"), 2),
    ]


def test_a_stream_ordered_by_what_its_loop_writes_delivers_an_order_twice(
    profile_run: Any,
) -> None:
    db = _shop(profile_run)
    _seed_customers(db)

    def raise_totals_in_total_order(tx: TxnContext) -> list[int]:
        delivered: list[int] = []
        query = Order.where(Order.all).order_by(Order.total.asc())
        with tx.stream(query, page_size=1) as orders:
            for order in orders:
                delivered.append(order.id)
                if delivered.count(order.id) > 1:
                    break
                tx.amend(order.edit(total=order.total + Decimal("200.00")))
        return delivered

    # 11 (20.00) moves to 220.00, ahead of the position, so it comes round again.
    assert db.transact(raise_totals_in_total_order) == [11, 12, 10, 11]


def test_a_transaction_time_history_lists_every_limit_held(profile_run: Any) -> None:
    db = _shop(profile_run, clock=ScriptedClock([_JAN, _MAR]))
    db.transact(lambda tx: tx.insert(CreditLimit(customer_id=1, amount=Decimal("1000.00"))))

    def raise_the_limit(tx: TxnContext) -> None:
        limit = tx.find(CreditLimit.where(CreditLimit.customer_id == 1)).result()
        tx.amend(limit.edit(amount=Decimal("2500.00")))

    db.transact(raise_the_limit)

    assert current_credit_limit(db, 1) == Decimal("2500.00")
    assert credit_limit_history(db, 1) == [(_JAN, Decimal("1000.00")), (_MAR, Decimal("2500.00"))]


def _seed_the_first_three_price_transactions(profile_run: Any) -> ScopedDatabase:
    # The worked example's first three transactions: the listing, the April rise
    # and the summer sale, recorded on the dates Reading's timeline names.
    db = _shop(profile_run, clock=ScriptedClock([_T1, _T3, _T4]))
    list_a_tea(db, "TEA-1", Decimal("10.00"), _JAN)
    change_a_price_from(db, "TEA-1", Decimal("12.00"), _APR)
    run_a_summer_sale(db)
    return db


def test_a_bitemporal_read_answers_on_either_axis(profile_run: Any) -> None:
    db = _seed_the_first_three_price_transactions(profile_run)

    assert price_on(db, "TEA-1", _JUL) == Decimal("8.00")
    assert price_on(db, "TEA-1", _OCT) == Decimal("12.00")
    # In March the database knew of the rise but not yet of the sale.
    assert price_on_as_recorded_at(db, "TEA-1", _JUL, _MAR) == Decimal("12.00")
    assert price_on_as_recorded_at(db, "TEA-1", _JUL, _JAN) == Decimal("10.00")
    assert price_on_as_recorded_at(db, "TEA-1", _JUL, _JUN) == Decimal("8.00")


def test_a_price_ends_where_the_next_begins_or_has_no_end(profile_run: Any) -> None:
    db = _seed_the_first_three_price_transactions(profile_run)

    assert price_holds_until(db, "TEA-1", _JUL) == _SEP
    assert price_holds_until(db, "TEA-1", _OCT) is None
    assert price_holds_until(db, "TEA-1", _FEB) == _APR


def test_a_valid_time_range_returns_each_price_in_effect(profile_run: Any) -> None:
    db = _seed_the_first_three_price_transactions(profile_run)

    assert prices_during(db, "TEA-1", _MAY, _JUL) == [
        (_APR, Decimal("12.00")),
        (_JUN, Decimal("8.00")),
    ]
    # The range is half-open: one ending where September starts leaves it out.
    assert prices_during(db, "TEA-1", _JUL, _SEP) == [(_JUN, Decimal("8.00"))]
    assert prices_during(db, "TEA-1", _MAY, _OCT) == [
        (_APR, Decimal("12.00")),
        (_JUN, Decimal("8.00")),
        (_SEP, Decimal("12.00")),
    ]


def test_a_wire_price_answers_where_its_read_stood_rather_than_where_it_begins(
    profile_run: Any,
) -> None:
    db = _seed_the_first_three_price_transactions(profile_run)

    price, pin = a_wire_price_and_its_pin(db, "TEA-1", _JUL)

    assert price["amount"] == "8.00"
    assert pin == Pin(valid_time=_JUL, tx_time=LATEST)
    assert edge_of(price) == Edge(valid_time=_JUN, tx_time=_T4)


def test_pin_of_is_statically_one_pin_for_both_representations(profile_run: Any) -> None:
    db = _seed_the_first_three_price_transactions(profile_run)
    snapshot = db.find(Price.where(Price.sku == "TEA-1").as_of(valid_time=_JUL))
    typed = snapshot.result()
    wire = snapshot.wire().result()

    assert assert_type(pin_of(typed), Pin) == assert_type(pin_of(wire), Pin)


def test_a_wire_document_reads_a_customer_ready_to_serialize(profile_run: Any) -> None:
    db = _shop(profile_run)
    _seed_customers(db)

    customer = json.loads(customer_as_json(db, 1))

    orders = sorted(customer.pop("orders"), key=lambda order: order["id"])
    assert customer == {"id": 1, "name": "Ada", "email": "ada@example.com"}
    assert orders == [
        {"id": 10, "customerId": 1, "placedOn": "2024-04-01", "total": "150.00", "version": 1},
        {"id": 11, "customerId": 1, "placedOn": "2024-04-09", "total": "20.00", "version": 1},
    ]


def test_a_read_in_the_inserting_transaction_sees_the_pending_insert(profile_run: Any) -> None:
    db = _shop(profile_run)

    registered = register_a_customer(db, 5, "Barbara")

    assert (registered.id, registered.name, registered.email) == (5, "Barbara", None)
    assert look_up_a_customer(db, 5) == registered


def test_registering_a_taken_id_fails_as_a_unique_violation(profile_run: Any) -> None:
    db = _shop(profile_run)
    register_a_customer(db, 5, "Barbara")

    with pytest.raises(DatabaseError) as failed:
        register_a_customer(db, 5, "Grace")

    cause = failed.value
    assert cause.category == "uniqueViolation"
    assert look_up_a_customer(db, 5).name == "Barbara"


def test_an_amendment_writes_the_edited_member_and_a_replacement_writes_them_all(
    profile_run: Any,
) -> None:
    db = _shop(profile_run)
    _seed_customers(db)

    change_an_email(db, 1, "ada@example.org")

    assert (look_up_a_customer(db, 1).name, look_up_a_customer(db, 1).email) == (
        "Ada",
        "ada@example.org",
    )

    replace_contact_details(db, 1, "Ada King")

    assert (look_up_a_customer(db, 1).name, look_up_a_customer(db, 1).email) == (
        "Ada King",
        "ada@example.org",
    )


def test_an_assignment_amends_an_order_and_advances_its_version(profile_run: Any) -> None:
    db = _shop(profile_run)
    _seed_customers(db)

    add_to_an_order(db, 10, Decimal("7.50"))

    order = db.find(Order.where(Order.id == 10)).result()
    assert (order.total, order.version) == (Decimal("157.50"), 2)


def test_a_delete_removes_the_order_its_transaction_read(profile_run: Any) -> None:
    db = _shop(profile_run)
    _seed_customers(db)

    cancel_an_order(db, 11)

    assert sorted(order.id for order in db.find(Order.where(Order.all)).results()) == [10, 12]


_T1 = dt.datetime(2023, 12, 15, tzinfo=dt.UTC)
_T2 = dt.datetime(2024, 1, 10, tzinfo=dt.UTC)
_T3 = dt.datetime(2024, 2, 15, tzinfo=dt.UTC)
_T4 = dt.datetime(2024, 5, 1, tzinfo=dt.UTC)
_T5 = dt.datetime(2024, 6, 20, tzinfo=dt.UTC)
_T6 = dt.datetime(2024, 11, 1, tzinfo=dt.UTC)
_T7 = dt.datetime(2024, 11, 15, tzinfo=dt.UTC)
_APR = dt.datetime(2024, 4, 1, tzinfo=dt.UTC)
_DEC = dt.datetime(2024, 12, 1, tzinfo=dt.UTC)


def test_transaction_time_only_writes_append_milestones(profile_run: Any) -> None:
    db = _shop(profile_run, clock=ScriptedClock([_T1, _T2, _T3, _T4]))

    grant_a_credit_limit(db, 1, Decimal("1000.00"))
    change_a_credit_limit(db, 1, Decimal("2500.00"))

    query = CreditLimit.where(CreditLimit.customer_id == 1)
    assert [
        (limit.amount, limit.tx_start, limit.tx_end)
        for limit in db.find(query.history(TX_TIME)).results()
    ] == [(Decimal("1000.00"), _T1, _T2), (Decimal("2500.00"), _T2, _OPEN)]

    def delete_the_limit(tx: TxnContext) -> None:
        tx.delete(tx.find(CreditLimit.where(CreditLimit.customer_id == 1)).result())

    with raises_code(UsageError, WRITE_INSTRUCTION_INVALID) as refused:
        db.transact(delete_the_limit)
    assert "terminate" in str(refused.value)

    withdraw_a_credit_limit(db, 1)

    assert db.find(query).result_or_none() is None
    assert credit_limit_on_record(db, 1, dt.datetime(2024, 2, 1, tzinfo=dt.UTC)) == Decimal(
        "2500.00"
    )
    assert [
        (limit.amount, limit.tx_start, limit.tx_end)
        for limit in db.find(query.history(TX_TIME)).results()
    ] == [(Decimal("1000.00"), _T1, _T2), (Decimal("2500.00"), _T2, _T3)]

    # The same customer can be granted a limit again; it opens after the old ones.
    grant_a_credit_limit(db, 1, Decimal("500.00"))
    assert [
        (limit.amount, limit.tx_start, limit.tx_end)
        for limit in db.find(query.history(TX_TIME)).results()
    ] == [
        (Decimal("1000.00"), _T1, _T2),
        (Decimal("2500.00"), _T2, _T3),
        (Decimal("500.00"), _T4, _OPEN),
    ]


type _End = dt.datetime | TemporalBound
type _Milestone = tuple[Decimal, dt.datetime, _End, dt.datetime, _End]


def _price_milestones(db: ScopedDatabase, sku: str) -> set[_Milestone]:
    """Every stored row of ``sku``: its amount, Valid-Time extent and Transaction-Time extent."""
    return {
        (price.amount, price.valid_start, price.valid_end, price.tx_start, price.tx_end)
        for price in every_stored_price(db, sku)
    }


def test_the_bitemporal_worked_example_stores_the_rows_its_timelines_draw(
    profile_run: Any,
) -> None:
    db = _shop(profile_run, clock=ScriptedClock([_T1, _T2, _T3, _T4, _T5, _T6, _T7]))
    ten, twelve = Decimal("10.00"), Decimal("12.00")

    list_a_tea(db, "TEA-1", ten, _JAN)
    assert _price_milestones(db, "TEA-1") == {(ten, _JAN, _OPEN, _T1, _OPEN)}

    list_a_seasonal_tea(db, "TEA-2", Decimal("6.00"), _JUN, _SEP)
    assert _price_milestones(db, "TEA-2") == {(Decimal("6.00"), _JUN, _SEP, _T2, _OPEN)}
    # No window of the summer blend stays open, so the latest Valid Time finds nothing.
    latest = Price.where(Price.sku == "TEA-2").as_of(valid_time=LATEST)
    assert db.find(latest).result_or_none() is None
    # A Bitemporal insert must say where it starts.
    with raises_code(UsageError, WRITE_INSTRUCTION_INVALID):
        db.transact(lambda tx: tx.insert(Price(sku="TEA-3", amount=Decimal("5.00"))))

    change_a_price_from(db, "TEA-1", twelve, _APR)
    first_year = {
        (ten, _JAN, _OPEN, _T1, _T3),
        (ten, _JAN, _APR, _T3, _OPEN),
    }
    assert _price_milestones(db, "TEA-1") == first_year | {(twelve, _APR, _OPEN, _T3, _OPEN)}
    assert (
        price_on_as_recorded_at(db, "TEA-1", _MAY, dt.datetime(2024, 1, 20, tzinfo=dt.UTC)) == ten
    )

    run_a_summer_sale(db)
    summer = {
        (twelve, _APR, _OPEN, _T3, _T4),
        (twelve, _APR, _JUN, _T4, _OPEN),
        (Decimal("8.00"), _JUN, _SEP, _T4, _OPEN),
    }
    assert _price_milestones(db, "TEA-1") == first_year | summer | {
        (twelve, _SEP, _OPEN, _T4, _OPEN)
    }

    reprice_a_tea_for(db, "TEA-2", Decimal("7.00"), _JUL, _OCT)
    # The replacement's window reaches past September, where nothing was stored,
    # and its state there merges with the repriced piece into one row.
    assert _price_milestones(db, "TEA-2") == {
        (Decimal("6.00"), _JUN, _SEP, _T2, _T5),
        (Decimal("6.00"), _JUN, _JUL, _T5, _OPEN),
        (Decimal("7.00"), _JUL, _OCT, _T5, _OPEN),
    }

    discontinue_a_tea(db, "TEA-1", _DEC)
    autumn = {
        (twelve, _SEP, _OPEN, _T4, _T6),
        (twelve, _SEP, _DEC, _T6, _OPEN),
    }
    assert _price_milestones(db, "TEA-1") == first_year | summer | autumn
    assert (
        db.find(Price.where(Price.sku == "TEA-1").as_of(valid_time=_DEC)).result_or_none() is None
    )

    correct_a_past_price(db, "TEA-1", Decimal("9.50"), _JAN, _APR)
    assert (
        _price_milestones(db, "TEA-1")
        == {
            (ten, _JAN, _OPEN, _T1, _T3),
            (ten, _JAN, _APR, _T3, _T7),
            (Decimal("9.50"), _JAN, _APR, _T7, _OPEN),
        }
        | summer
        | autumn
    )

    february = dt.datetime(2024, 2, 1, tzinfo=dt.UTC)
    assert price_on(db, "TEA-1", february) == Decimal("9.50")
    assert price_on_as_recorded_at(db, "TEA-1", february, _T6) == ten


def test_a_value_read_at_a_past_transaction_time_cannot_be_corrected(profile_run: Any) -> None:
    db = _shop(profile_run, clock=ScriptedClock([_T1, _T3]))
    list_a_tea(db, "TEA-1", Decimal("10.00"), _JAN)
    change_a_price_from(db, "TEA-1", Decimal("12.00"), _APR)
    stored = _price_milestones(db, "TEA-1")

    with raises_code(UsageError, "transaction-time-pin-read-only"):
        correct_a_price_as_recorded_then(db, "TEA-1", Decimal("9.50"), _JAN, _APR, _T2)

    assert _price_milestones(db, "TEA-1") == stored


def test_an_amendment_over_a_window_leaves_uncovered_valid_time_uncovered(
    profile_run: Any,
) -> None:
    db = _shop(profile_run, clock=ScriptedClock([_T2, _T5]))
    list_a_seasonal_tea(db, "TEA-2", Decimal("6.00"), _JUN, _SEP)

    correct_a_past_price(db, "TEA-2", Decimal("7.00"), _JUL, _OCT)

    assert _price_milestones(db, "TEA-2") == {
        (Decimal("6.00"), _JUN, _SEP, _T2, _T5),
        (Decimal("6.00"), _JUN, _JUL, _T5, _OPEN),
        (Decimal("7.00"), _JUL, _SEP, _T5, _OPEN),
    }


def test_a_target_write_applies_only_at_the_revision_its_caller_states(profile_run: Any) -> None:
    db = _shop(profile_run)
    _seed_customers(db)
    reviewed = db.find(Order.where(Order.id == 10)).result()

    change_a_reviewed_total(db, reviewed, Decimal("140.00"))

    order = db.find(Order.where(Order.id == 10)).result()
    assert (order.total, order.version) == (Decimal("140.00"), 2)
    # The same review, stated again, no longer matches the stored version.
    with pytest.raises(WritePreconditionError) as refused:
        change_a_reviewed_total(db, reviewed, Decimal("130.00"))
    assert refused.value.expected == 1
    assert db.find(Order.where(Order.id == 10)).result().total == Decimal("140.00")


def test_a_temporal_target_write_states_the_milestone_start_it_saw(profile_run: Any) -> None:
    db = _shop(profile_run, clock=ScriptedClock([_T1, _T2, _T3]))
    grant_a_credit_limit(db, 1, Decimal("1000.00"))
    reviewed = db.find(CreditLimit.where(CreditLimit.customer_id == 1)).result()

    change_a_reviewed_limit(db, reviewed, Decimal("1500.00"))

    assert current_credit_limit(db, 1) == Decimal("1500.00")
    with pytest.raises(WritePreconditionError) as refused:
        change_a_reviewed_limit(db, reviewed, Decimal("2000.00"))
    assert refused.value.expected == _T1
    assert current_credit_limit(db, 1) == Decimal("1500.00")


def test_reviewed_orders_are_cancelled_unless_they_changed_since(profile_run: Any) -> None:
    db = _shop(profile_run)
    _seed_customers(db)
    reviewed = db.find(Order.where(Order.all).order_by(Order.id.asc())).results()
    add_to_an_order(db, 11, Decimal("1.00"))

    changed = cancel_reviewed_orders(db, reviewed)

    assert changed == [11]
    assert [order.id for order in db.find(Order.where(Order.all)).results()] == [11]


def test_a_target_write_to_an_unversioned_entity_is_refused(profile_run: Any) -> None:
    db = _shop(profile_run)
    _seed_customers(db)

    with raises_code(UsageError, WRITE_INSTRUCTION_INVALID):
        db.transact(
            lambda tx: tx.amend_if(
                Customer, Customer.email.set("ada@example.org"), key=1, version=1
            )
        )


def test_predicate_writes_run_at_the_call_and_answer_their_row_count(profile_run: Any) -> None:
    db = _shop(profile_run)
    _seed_customers(db)
    db.transact(
        lambda tx: (
            tx.insert(Customer(id=3, name="Ada", email="ada@example.com")),
            tx.insert(
                Shipment(
                    id=1,
                    order_id=10,
                    ship_to=Address(street="1 Fjord Vei", city="Bergen", postcode="5003"),
                    tracking_number=None,
                )
            ),
            tx.insert(
                Shipment(
                    id=2,
                    order_id=10,
                    ship_to=Address(street="1 Fjord Vei", city="Bergen", postcode="5003"),
                    tracking_number="TRK-2",
                )
            ),
        )
    )

    assert forget_an_email_address(db, "ada@example.com") == 2
    assert forget_an_email_address(db, "nobody@example.com") == 0
    assert [customer.email for customer in db.find(Customer.where(Customer.all)).results()] == [
        None,
        None,
        None,
    ]
    assert delete_the_shipments_of(db, 10) == 2
    assert db.find(Shipment.where(Shipment.all)).results() == []


def test_a_read_only_entity_is_read_but_never_written(profile_run: Any) -> None:
    # The supplier's row is seeded as stored data, the way the system that owns it
    # would write it, rather than through Parallax.
    profile_run.reset(
        model_of(SHOP_MODEL), {"Supplier": [{"id": 1, "name": "Leaf & Co"}]}, TEST_BINDING
    )
    db = own_root(
        connect(profile_run.port, SHOP_MODEL, binding=TEST_BINDING)
    ).using_database_login()

    with raises_code(UsageError, "read-only-write-target"):
        rename_a_supplier(db, 1, "Leaf Ltd")

    assert db.find(Supplier.where(Supplier.id == 1)).result().name == "Leaf & Co"


def test_a_predicate_write_to_a_versioned_entity_is_refused(profile_run: Any) -> None:
    db = _shop(profile_run)
    _seed_customers(db)

    with raises_code(UsageError, "set-based-write-target-unsupported"):
        db.transact(
            lambda tx: tx.amend_where(Order.where(Order.all), Order.total.set(Decimal("0.00")))
        )


def test_wire_writes_insert_from_json_and_amend_a_node_read_in_the_transaction(
    profile_run: Any,
) -> None:
    db = _shop(profile_run)

    add_a_customer_from_json(db, '{"id": 4, "name": "Edsger", "email": null}')
    rename_a_customer_through_wire(db, 4, "Edsger Dijkstra")

    customer = look_up_a_customer(db, 4)
    assert (customer.name, customer.email) == ("Edsger Dijkstra", None)


def test_a_read_only_call_inside_a_read_only_callback_joins_its_snapshot(
    profile_run: Any,
) -> None:
    db = _shop(profile_run)
    _seed_customers(db)
    peer = own_root(
        connect(profile_run.port, SHOP_MODEL, binding=TEST_BINDING)
    ).using_database_login()
    observer = _PeerCommitsAfterTheFirstRead(
        lambda: peer.transact(
            lambda tx: tx.insert(
                Order(id=13, customer_id=1, placed_on=dt.date(2024, 4, 5), total=Decimal("9.00"))
            )
        )
    )
    db = own_root(
        connect(profile_run.port, SHOP_MODEL, lifecycle_provider=observer, binding=TEST_BINDING)
    ).using_database_login()

    customer, orders = customer_with_their_orders(db, 1)

    # The peer committed after the customer was read; the joined read still sees
    # the transaction's snapshot, while a later read of its own sees the new order.
    assert customer.id == 1
    assert sorted(order.id for order in orders) == [10, 11]
    assert sorted(order.id for order in orders_of(db, 1)) == [10, 11, 13]


def test_a_writable_call_inside_a_read_only_callback_is_refused_and_leaves_it_usable(
    profile_run: Any,
) -> None:
    db = _shop(profile_run)
    _seed_customers(db)

    def read(rtx: ReadOnlyTxnContext) -> str:
        with raises_code(UsageError, "transaction-access-mode-mismatch"):
            db.transact(lambda tx: None)
        return rtx.find(Customer.where(Customer.id == 1)).result().name

    assert db.read_only(read) == "Ada"


def test_filters_sort_keys_and_a_limit_shape_a_query(profile_run: Any) -> None:
    db = _shop(profile_run)
    _seed_customers(db)
    db.transact(
        lambda tx: (
            tx.insert(Customer(id=3, name="Alan", email=None)),
            tx.insert(
                Order(id=14, customer_id=3, placed_on=dt.date(2024, 4, 5), total=Decimal("40.00"))
            ),
        )
    )

    # Orders 12 and 14 tie on their total; the second sort key orders them.
    assert [order.id for order in largest_orders_since(db, dt.date(2024, 4, 2), 2)] == [12, 14]
    assert [order.id for order in largest_orders_since(db, dt.date(2024, 4, 2), 5)] == [
        12,
        14,
        11,
    ]
    assert [customer.name for customer in customers_named(db, "A")] == ["Ada"]


def test_one_quantifier_needs_one_order_to_satisfy_both_conditions(profile_run: Any) -> None:
    db = _shop(profile_run)
    _seed_customers(db)
    since, minimum = dt.date(2024, 4, 5), Decimal("100.00")

    # Ada's recent order is small and her large order is old.
    assert customers_with_a_large_recent_order(db, since, minimum) == []
    assert [
        customer.name
        for customer in customers_with_a_recent_order_and_a_large_one(db, since, minimum)
    ] == ["Ada"]
    assert [
        customer.name
        for customer in customers_with_a_large_recent_order(db, dt.date(2024, 4, 1), minimum)
    ] == ["Ada"]


def test_a_family_query_narrows_to_card_payments(profile_run: Any) -> None:
    db = _shop(profile_run)
    db.transact(
        lambda tx: (
            tx.insert(
                CardPayment(id=1, order_id=10, amount=Decimal("100.00"), card_last_four="4242")
            ),
            tx.insert(BankTransfer(id=2, order_id=10, amount=Decimal("50.00"), reference="INV-10")),
            tx.insert(
                CardPayment(id=3, order_id=11, amount=Decimal("20.00"), card_last_four="1111")
            ),
        )
    )

    (card,) = card_payments_ending_in(db, "4242")
    assert (type(card), card.id) == (CardPayment, 1)
    assert [payment.id for payment in card_payments_over(db, Decimal("30.00"))] == [1]
    over_ten = card_payments_over(db, Decimal("10.00"))
    assert sorted((payment.id, payment.card_last_four) for payment in over_ten) == [
        (1, "4242"),
        (3, "1111"),
    ]


def test_an_unloaded_customer_is_told_apart_from_a_missing_one(profile_run: Any) -> None:
    db = _shop(profile_run)
    _seed_customers(db)
    db.transact(
        lambda tx: tx.insert(
            Order(id=15, customer_id=99, placed_on=dt.date(2024, 4, 6), total=Decimal("5.00"))
        )
    )
    included = Order.where(Order.id.in_([10, 15])).include(Order.customer).order_by(Order.id.asc())

    assert [who_placed(order) for order in db.find(included).results()] == ["Ada", "no customer"]
    assert who_placed(db.find(Order.where(Order.id == 10)).result()) == "not loaded"


def test_a_screen_of_orders_reads_one_page_and_says_whether_another_follows(
    profile_run: Any,
) -> None:
    db = _shop(profile_run)
    _seed_customers(db)

    screens = [a_screen_of_orders(db, screen, 2) for screen in (1, 2, 3)]
    assert [([order.id for order in orders], more) for orders, more in screens] == [
        ([11, 12], True),
        ([10], False),
        ([], False),
    ]


def test_a_page_of_orders_serves_json_and_says_whether_another_page_follows(
    profile_run: Any,
) -> None:
    db = _shop(profile_run)
    _seed_customers(db)

    pages = [json.loads(a_page_of_orders_as_json(db, offset, 2)) for offset in (0, 2)]
    assert [([order["id"] for order in page["data"]], page["hasNext"]) for page in pages] == [
        ([10, 11], True),
        ([12], False),
    ]


def test_a_page_read_in_a_transaction_licenses_amending_what_it_returned(
    profile_run: Any,
) -> None:
    db = _shop(profile_run)
    _seed_customers(db)

    assert discount_a_screen_of_orders(db, 1, 2, Decimal("5.00")) is True
    totals = {order.id: order.total for order in db.find(Order.where(Order.all)).results()}
    assert totals == {10: Decimal("145.00"), 11: Decimal("15.00"), 12: Decimal("40.00")}


@pytest.mark.parametrize("page", [1, 2, 100])
def test_a_stream_adds_up_every_order(profile_run: Any, page: int) -> None:
    db = _shop(profile_run)
    _seed_customers(db)

    assert total_of_every_order(db, page) == Decimal("210.00")


def test_a_wire_stream_exports_one_json_line_per_customer(profile_run: Any) -> None:
    db = _shop(profile_run)
    _seed_customers(db)
    out = io.StringIO()

    assert export_customers(db, out, 1) == 2

    exported = {line["id"]: line for line in map(json.loads, out.getvalue().splitlines())}
    assert sorted(exported) == [1, 2]
    assert sorted(order["id"] for order in exported[1]["orders"]) == [10, 11]
    assert exported[2]["email"] is None


def test_a_typed_result_projects_to_the_same_graph_as_wire_data(profile_run: Any) -> None:
    db = _shop(profile_run)
    _seed_customers(db)

    customer, payload = customer_for_page_and_api(db, 1)

    assert (customer.id, payload["id"], payload["name"]) == (1, 1, "Ada")
    orders = cast("Sequence[WireEntity]", payload["orders"])
    assert sorted(cast("int", order["id"]) for order in orders) == sorted(
        order.id for order in customer.orders
    )


def test_a_bitemporal_target_write_states_the_milestone_its_review_read(
    profile_run: Any,
) -> None:
    db = _shop(profile_run, clock=ScriptedClock([_T1, _T3, _T4]))
    list_a_tea(db, "TEA-1", Decimal("10.00"), _JAN)
    reviewed = db.find(Price.where(Price.sku == "TEA-1").as_of(valid_time=_APR)).result()

    reprice_from_a_review(db, reviewed, Decimal("12.00"), _APR)

    assert _price_milestones(db, "TEA-1") == {
        (Decimal("10.00"), _JAN, _OPEN, _T1, _T3),
        (Decimal("10.00"), _JAN, _APR, _T3, _OPEN),
        (Decimal("12.00"), _APR, _OPEN, _T3, _OPEN),
    }
    with pytest.raises(WritePreconditionError) as refused:
        reprice_from_a_review(db, reviewed, Decimal("13.00"), _APR)
    assert refused.value.expected == _T1


def test_a_wire_target_write_states_the_milestone_an_earlier_wire_read_showed(
    profile_run: Any,
) -> None:
    db = _shop(profile_run, clock=ScriptedClock([_T1, _T2, _T3]))
    grant_a_credit_limit(db, 1, Decimal("1000.00"))
    shown = db.wire.find(CreditLimit.where(CreditLimit.customer_id == 1)).result()

    change_a_limit_shown_earlier(db, shown, "1500.00")

    assert current_credit_limit(db, 1) == Decimal("1500.00")
    with pytest.raises(WritePreconditionError):
        change_a_limit_shown_earlier(db, shown, "2000.00")
    assert current_credit_limit(db, 1) == Decimal("1500.00")


class _PeerCommitsDuringAttempts:
    """A lifecycle provider that lets another session commit ``work`` right after
    the first read of the first attempt, or of every attempt, and records how
    each attempt of the transactions it observes ended."""

    def __init__(self, work: Callable[[], object], *, every_attempt: bool = False) -> None:
        self._work = work
        self._every_attempt = every_attempt
        self._armed = False
        self._fired = False
        self.attempts: list[str] = []

    def open(self, execution: RootExecution, /) -> ExecutionLifecycleHandler:
        return self

    def handle(self, event: ExecutionEvent, /) -> None:
        if isinstance(event, TransactionAttemptStarted):
            self._armed = self._every_attempt or not self._fired
        elif isinstance(event, ReadFinished) and self._armed:
            self._armed, self._fired = False, True
            commit_as_a_peer(self._work)
        elif isinstance(event, TransactionAttemptFinished):
            self.attempts.append(_how_the_attempt_ended(event.outcome))

    def report_handler_error(self, error: ExecutionLifecycleHandlerError, /) -> None:
        raise AssertionError(error)


def _how_the_attempt_ended(outcome: TransactionAttemptOutcome) -> str:
    if isinstance(outcome, AttemptCommitted):
        return "committed"
    assert isinstance(outcome, AttemptRolledBack)
    failed = outcome.failure
    verdict = "retried" if failed.retry_eligible else "not retried"
    diagnostic = failed.failure.diagnostic
    return f"{diagnostic.qualified_type.rsplit('.', 1)[-1]}({diagnostic.code}), {verdict}"


def _observed(
    profile_run: Any, work: Callable[[ScopedDatabase], object], *, every_attempt: bool = False
) -> tuple[ScopedDatabase, _PeerCommitsDuringAttempts]:
    """A scope whose transaction attempts let ``work`` commit, through a peer root,
    right after their first read."""
    peer = own_root(
        connect(profile_run.port, SHOP_MODEL, binding=TEST_BINDING)
    ).using_database_login()
    observer = _PeerCommitsDuringAttempts(lambda: work(peer), every_attempt=every_attempt)
    db = own_root(
        connect(profile_run.port, SHOP_MODEL, lifecycle_provider=observer, binding=TEST_BINDING)
    ).using_database_login()
    return db, observer


def _order(order_id: int, customer_id: int, total: str) -> Order:
    return Order(
        id=order_id, customer_id=customer_id, placed_on=dt.date(2024, 5, 1), total=Decimal(total)
    )


def _seed_customers_and_a_limit(profile_run: Any) -> ScopedDatabase:
    db = _shop(profile_run)
    _seed_customers(db)
    grant_a_credit_limit(db, 1, Decimal("250.00"))
    return db


def test_a_helper_joins_its_callers_transaction_and_commits_with_it(profile_run: Any) -> None:
    db = _shop(profile_run)
    _seed_customers(db)

    opened = open_an_account(db, Customer(id=3, name="Edsger", email=None), _order(13, 3, "9.00"))

    assert (opened.id, opened.name) == (3, "Edsger")
    assert [order.id for order in orders_of(db, 3)] == [13]

    # Order 10 exists already, so the joined insert fails, and the customer the
    # outer callback inserted is rolled back with it.
    with pytest.raises(DatabaseError):
        open_an_account(db, Customer(id=4, name="Barbara", email=None), _order(10, 4, "9.00"))
    assert db.find(Customer.where(Customer.id == 4)).result_or_none() is None


def test_a_caught_joined_failure_still_rolls_the_transaction_back(profile_run: Any) -> None:
    db = _shop(profile_run)
    _seed_customers(db)

    assert open_an_account_even_if_the_order_fails(
        db, Customer(id=3, name="Edsger", email=None), _order(13, 3, "9.00")
    )
    assert look_up_a_customer(db, 3).name == "Edsger"

    with pytest.raises(UsageError) as refused:
        open_an_account_even_if_the_order_fails(
            db, Customer(id=4, name="Barbara", email=None), _order(14, 4, "0.00")
        )

    assert refused.value.code == TRANSACTION_ROLLBACK_ONLY
    assert isinstance(refused.value.__cause__, ValueError)
    assert db.find(Customer.where(Customer.id == 4)).result_or_none() is None


def test_serializable_keeps_two_concurrent_orders_within_the_limit(profile_run: Any) -> None:
    _seed_customers_and_a_limit(profile_run)
    peer_placed: list[bool] = []
    db, observer = _observed(
        profile_run,
        lambda peer: peer_placed.append(
            place_an_order_within_the_limit(peer, _order(20, 1, "50.00"))
        ),
    )

    # Orders 10 and 11 total 170.00 against a limit of 250.00, so either new
    # order fits alone but not both. The peer commits between this
    # transaction's reads and its insert, so its first attempt fails to
    # serialize; the retry sees the peer's order and declines.
    placed = place_an_order_within_the_limit(db, _order(21, 1, "60.00"))

    assert peer_placed == [True]
    assert placed is False
    assert observer.attempts == ["DatabaseError(database-statement-failed), retried", "committed"]
    assert sorted(order.id for order in orders_of(db, 1)) == [10, 11, 20]


def test_a_write_another_writer_overtook_is_replayed_from_a_fresh_read(profile_run: Any) -> None:
    _seed_customers(_shop(profile_run))
    db, observer = _observed(profile_run, lambda peer: add_to_an_order(peer, 10, Decimal("5.00")))

    add_to_an_order(db, 10, Decimal("20.00"))

    assert observer.attempts == ["ConflictError(optimistic-lock-conflict), retried", "committed"]
    order = db.find(Order.where(Order.id == 10)).result()
    assert (order.total, order.version) == (Decimal("175.00"), 3)


def test_a_conflict_on_every_attempt_exhausts_ten_retries(profile_run: Any) -> None:
    _seed_customers(_shop(profile_run))
    db, observer = _observed(
        profile_run, lambda peer: add_to_an_order(peer, 10, Decimal("1.00")), every_attempt=True
    )

    with pytest.raises(ConflictError) as exhausted:
        add_to_an_order(
            db.with_options(retry=RetryPolicy(backoff=TINY_BACKOFF)), 10, Decimal("20.00")
        )

    assert exhausted.value.code == OPTIMISTIC_LOCK_CONFLICT
    assert retry_notes(exhausted.value) == [
        "bounded retry exhausted after 11 attempts (max_retries=10)"
    ]
    assert observer.attempts == ["ConflictError(optimistic-lock-conflict), retried"] * 11
    assert db.find(Order.where(Order.id == 10)).result().total == Decimal("161.00")


def test_a_locking_transaction_holds_its_read_lock_until_it_ends(profile_run: Any) -> None:
    _seed_customers(_shop(profile_run))
    refused: list[DatabaseError] = []

    def write_the_order_elsewhere(_: ScopedDatabase) -> None:
        with contextlib.closing(profile_run.control()) as control:
            control.execute_write("set lock_timeout = '200ms'", ())
            try:
                control.execute_write("update px.orders set total = total where id = 10", ())
            except DatabaseError as timed_out:
                refused.append(timed_out)

    db, observer = _observed(profile_run, write_the_order_elsewhere)

    add_to_an_order_under_a_lock(db, 10, Decimal("20.00"))

    assert [error.category for error in refused] == ["lockWaitTimeout"]
    assert observer.attempts == ["committed"]
    order = db.find(Order.where(Order.id == 10)).result()
    assert (order.total, order.version) == (Decimal("170.00"), 2)


def test_a_retried_target_write_fails_the_precondition_it_states_again(profile_run: Any) -> None:
    reviewed = _seed_customers_and_a_limit(profile_run).find(Order.where(Order.id == 10)).result()
    db, observer = _observed(profile_run, lambda peer: add_to_an_order(peer, 10, Decimal("5.00")))

    # The first attempt's write meets a row the peer changed after its
    # Serializable snapshot, which fails to serialize and is retried; the retry
    # states the same version, which no longer holds, and is not retried.
    with pytest.raises(WritePreconditionError):
        change_a_reviewed_total_within_the_limit(db, reviewed, Decimal("160.00"))

    assert observer.attempts == [
        "DatabaseError(database-statement-failed), retried",
        "WritePreconditionError(write-precondition-failed), not retried",
    ]
    assert db.find(Order.where(Order.id == 10)).result().total == Decimal("155.00")
    assert change_a_reviewed_total_within_the_limit(db, reviewed, Decimal("300.00")) is False


def test_a_single_attempt_surfaces_the_conflict_unretried(profile_run: Any) -> None:
    _seed_customers(_shop(profile_run))
    db, observer = _observed(profile_run, lambda peer: add_to_an_order(peer, 10, Decimal("5.00")))

    with pytest.raises(ConflictError) as conflicted:
        add_to_an_order_once(db, 10, Decimal("20.00"))

    assert conflicted.value.code == OPTIMISTIC_LOCK_CONFLICT
    assert retry_notes(conflicted.value) == [
        "bounded retry exhausted after 1 attempts (max_retries=0)"
    ]
    assert observer.attempts == ["ConflictError(optimistic-lock-conflict), retried"]
    assert db.find(Order.where(Order.id == 10)).result().total == Decimal("155.00")


def test_root_and_scope_defaults_resolve_each_transactions_options(profile_run: Any) -> None:
    profile_run.reset(model_of(SHOP_MODEL), {}, TEST_BINDING)
    database = own_root(
        connect_with_transaction_defaults(
            cast("PostgresAdapter", profile_run.port), SHOP_MODEL, TEST_BINDING
        )
    )
    db = database.using_database_login()
    reports = a_scope_for_reports(db)

    assert db.transact(lambda tx: tx.options) == TxnOptions(
        retry=RetryPolicy(max_retries=3), concurrency="locking", isolation="read_committed"
    )
    assert reports.transact(lambda tx: tx.options) == TxnOptions(
        retry=RetryPolicy(max_retries=3), concurrency="locking", isolation="repeatable_read"
    )
    assert reports.transact(lambda tx: tx.options, retry=RetryPolicy(max_retries=0)) == TxnOptions(
        retry=RetryPolicy(max_retries=0), concurrency="locking", isolation="repeatable_read"
    )
    assert reports.read_only(lambda rtx: rtx.options.isolation) == "repeatable_read"


def test_a_tuned_scope_runs_its_transactions_under_the_policy_it_names(profile_run: Any) -> None:
    db = a_scope_for_slow_conflicts(_shop(profile_run))

    assert db.transact(lambda tx: tx.options.retry) == RetryPolicy(
        max_retries=5, backoff=AdaptiveBackoff(base_delay=0.05, max_delay=2.0)
    )


def test_a_join_must_name_the_options_its_transaction_resolved(profile_run: Any) -> None:
    db = _seed_customers_and_a_limit(profile_run)

    with pytest.raises(UsageError):
        place_two_orders_together(db, _order(20, 1, "50.00"), _order(21, 1, "60.00"))

    assert sorted(order.id for order in orders_of(db, 1)) == [10, 11]

    # The second check sees the first order, pending in the same transaction,
    # and declines.
    placed = place_two_orders_together_serializably(
        db, _order(20, 1, "50.00"), _order(21, 1, "60.00")
    )

    assert placed == (True, False)
    assert sorted(order.id for order in orders_of(db, 1)) == [10, 11, 20]

    # Outside a transaction, each check runs and commits in a transaction of its own.
    assert place_two_orders(db, _order(22, 1, "20.00"), _order(23, 1, "20.00")) == (True, False)
    assert sorted(order.id for order in orders_of(db, 1)) == [10, 11, 20, 22]


# --------------------------------------------------------------------------- #
# Database-free run-through of recipe bodies.                                  #
# --------------------------------------------------------------------------- #
class _ScriptedPort(ConnectsAsItself):
    """A fake `m-db-port` answering successive reads with scripted rows, then
    none, every write with ``affected`` rows, and every boundary by committing."""

    dialect: Dialect = POSTGRES

    def __init__(self, *reads: Sequence[Mapping[str, object]], affected: int = 1) -> None:
        self.reads = list(reads)
        self.affected = affected

    def execute(
        self,
        sql: str,
        binds: Sequence[Bind],
        document_reads: Sequence[tuple[int, int]] = (),
        *,
        read_only: bool = False,
    ) -> list[Row]:
        answered = self.reads.pop(0) if self.reads else ()
        return [projected_row(sql, row, document_reads) for row in answered]

    def execute_write(self, sql: str, binds: Sequence[Bind]) -> int:
        return self.affected

    def transaction[T](
        self,
        body: Callable[[DatabaseConnection], T],
        *,
        isolation: str | None = None,
        access_mode: str | None = None,
    ) -> TransactionOutcome[T]:
        return Committed(body(cast("DatabaseConnection", self)))


_CUSTOMER_ROW: Mapping[str, object] = {"id": 1, "name": "Ada", "email": "ada@example.com"}
_ORDER_ROW: Mapping[str, object] = {
    "id": 10,
    "customer_id": 1,
    "placed_on": dt.date(2024, 4, 1),
    "total": Decimal("150.00"),
    "version": 1,
}
_CREDIT_LIMIT_ROW: Mapping[str, object] = {
    "customer_id": 1,
    "amount": Decimal("1000.00"),
    "in_z": _JAN,
    "out_z": _OPEN,
}
_PRICE_ROW: Mapping[str, object] = {
    "sku": "TEA-1",
    "amount": Decimal("10.00"),
    "from_z": _JAN,
    "thru_z": _OPEN,
    "in_z": _JAN,
    "out_z": _OPEN,
}
_SALE_PRICE_ROW: Mapping[str, object] = {**_PRICE_ROW, "from_z": _JUN, "thru_z": _SEP}

_SUPPLIER_ROW: Mapping[str, object] = {"id": 1, "name": "Leaf & Co"}
_PRODUCT_ROW: Mapping[str, object] = {
    "sku": "TEA-1",
    "payload": {"name": "Green tea", "description": None},
}
_DAMAGED_PRODUCT_ROW: Mapping[str, object] = {"sku": "TEA-2", "payload": {"description": "Oolong"}}
_NO_ROWS: Sequence[Mapping[str, object]] = ()


def test_the_first_program_runs_through_the_shipped_surface() -> None:
    model = DomainModel(Customer, Order)
    statements = table_statements(model, TEST_BINDING)
    assert [statement.split(" (")[0] for statement in statements] == [
        "create table px.customer",
        "create table px.orders",
        "create index pxi_orders_order_orders_custom_b818642dd60617fc200f3b8e1a175ccb on px.orders",
    ]

    adapter = configure_the_database("postgresql://shop@localhost/shop", "s3cret")
    assert type(adapter) is PostgresAdapter

    customer = add_and_find_a_customer(
        cast("PostgresAdapter", _ScriptedPort([_CUSTOMER_ROW])), TEST_BINDING
    )
    assert customer.name == "Ada"


def _over_one_hundred(db: ScopedDatabase) -> Any:
    return customers_with_an_order_over(db, Decimal("100.00"))


def _over_one_hundred_as_wire(db: ScopedDatabase) -> Any:
    return customers_with_an_order_over_as_wire(db, Decimal("100.00"))


def _limit_on_the_first_of_february(db: ScopedDatabase) -> Decimal:
    return credit_limit_on_record(db, 1, dt.datetime(2024, 2, 1, tzinfo=dt.UTC))


def _shipments_to_oslo(db: ScopedDatabase) -> list[Shipment]:
    return shipments_to(db, "Oslo")


def _payments_for_order_ten(db: ScopedDatabase) -> list[Payment]:
    return payments_for(db, 10)


def _products_named_green_tea(db: ScopedDatabase) -> list[Product]:
    return products_named(db, "Green tea")


def _look_up_customer_one(db: ScopedDatabase) -> Customer:
    return look_up_a_customer(db, 1)


def _amend_a_customer_read_earlier(db: ScopedDatabase) -> None:
    shown = look_up_a_customer(db, 1)
    with raises_code(UsageError, "write-evidence-unavailable"):
        amend_a_value_read_earlier(db, shown, "ada@example.net")


def _rename_supplier_one(db: ScopedDatabase) -> None:
    with raises_code(UsageError, "read-only-write-target"):
        rename_a_supplier(db, 1, "Leaf Ltd")


def _amend_customer_one_after_reading_it_again(db: ScopedDatabase) -> None:
    amend_after_reading_it_again(db, 1, "ada@example.net")


def _orders_since_april(db: ScopedDatabase) -> list[Order]:
    return orders_with_their_customer(db, dt.date(2024, 4, 1))


def _customer_with_adas_email(db: ScopedDatabase) -> Customer | None:
    return customer_with_email(db, "ada@example.com")


def _orders_placed_on_the_first_of_april(db: ScopedDatabase) -> list[Order]:
    return orders_placed_on(db, dt.date(2024, 4, 1))


def _surcharge_every_order(db: ScopedDatabase) -> int:
    return add_a_surcharge_to_every_order(db, Decimal("5.00"), 10)


def _current_limit_of_customer_one(db: ScopedDatabase) -> Decimal:
    return current_credit_limit(db, 1)


def _limit_history_of_customer_one(db: ScopedDatabase) -> object:
    return credit_limit_history(db, 1)


def _tea_price_in_july(db: ScopedDatabase) -> Decimal:
    return price_on(db, "TEA-1", _JUL)


def _tea_price_in_july_as_recorded_in_march(db: ScopedDatabase) -> Decimal:
    return price_on_as_recorded_at(db, "TEA-1", _JUL, _MAR)


def _where_the_tea_price_in_july_ends(db: ScopedDatabase) -> object:
    return price_holds_until(db, "TEA-1", _JUL)


def _every_stored_tea_price(db: ScopedDatabase) -> object:
    return every_stored_price(db, "TEA-1")


def _tea_prices_from_may_to_july(db: ScopedDatabase) -> object:
    return prices_during(db, "TEA-1", _MAY, _JUL)


def _tea_price_in_july_as_wire_with_its_pin(db: ScopedDatabase) -> object:
    return a_wire_price_and_its_pin(db, "TEA-1", _JUL)


def _customer_one_as_json(db: ScopedDatabase) -> str:
    return customer_as_json(db, 1)


def _register_customer_five(db: ScopedDatabase) -> Customer:
    return register_a_customer(db, 5, "Barbara")


def _change_customer_ones_email(db: ScopedDatabase) -> None:
    change_an_email(db, 1, "ada@example.org")


def _replace_customer_ones_details(db: ScopedDatabase) -> None:
    replace_contact_details(db, 1, "Ada King")


def _add_to_order_ten(db: ScopedDatabase) -> None:
    add_to_an_order(db, 10, Decimal("7.50"))


def _cancel_order_ten(db: ScopedDatabase) -> None:
    cancel_an_order(db, 10)


def _grant_customer_one_a_limit(db: ScopedDatabase) -> None:
    grant_a_credit_limit(db, 1, Decimal("1000.00"))


def _change_customer_ones_limit(db: ScopedDatabase) -> None:
    change_a_credit_limit(db, 1, Decimal("2500.00"))


def _withdraw_customer_ones_limit(db: ScopedDatabase) -> None:
    withdraw_a_credit_limit(db, 1)


def _list_tea_from_january(db: ScopedDatabase) -> None:
    list_a_tea(db, "TEA-1", Decimal("10.00"), _JAN)


def _list_a_summer_tea(db: ScopedDatabase) -> None:
    list_a_seasonal_tea(db, "TEA-2", Decimal("6.00"), _JUN, _SEP)


def _change_tea_from_april(db: ScopedDatabase) -> None:
    change_a_price_from(db, "TEA-1", Decimal("12.00"), _APR)


def _reprice_tea_from_july_to_october(db: ScopedDatabase) -> None:
    reprice_a_tea_for(db, "TEA-1", Decimal("7.00"), _JUL, _OCT)


def _discontinue_tea_in_december(db: ScopedDatabase) -> None:
    discontinue_a_tea(db, "TEA-1", _DEC)


def _correct_tea_from_january_to_april(db: ScopedDatabase) -> None:
    correct_a_past_price(db, "TEA-1", Decimal("9.50"), _JAN, _APR)


def _correct_tea_as_recorded_in_january(db: ScopedDatabase) -> None:
    with raises_code(UsageError, "transaction-time-pin-read-only"):
        correct_a_price_as_recorded_then(db, "TEA-1", Decimal("9.50"), _JAN, _APR, _T2)


def _change_a_reviewed_order(db: ScopedDatabase) -> None:
    reviewed = db.find(Order.where(Order.id == 10)).result()
    change_a_reviewed_total(db, reviewed, Decimal("140.00"))


def _change_a_reviewed_credit_limit(db: ScopedDatabase) -> None:
    reviewed = db.find(CreditLimit.where(CreditLimit.customer_id == 1)).result()
    change_a_reviewed_limit(db, reviewed, Decimal("1500.00"))


def _forget_adas_email(db: ScopedDatabase) -> int:
    return forget_an_email_address(db, "ada@example.com")


def _delete_order_tens_shipments(db: ScopedDatabase) -> int:
    return delete_the_shipments_of(db, 10)


def _add_edsger_from_json(db: ScopedDatabase) -> None:
    add_a_customer_from_json(db, '{"id": 4, "name": "Edsger", "email": null}')


def _rename_customer_one_through_wire(db: ScopedDatabase) -> None:
    rename_a_customer_through_wire(db, 1, "Ada King")


def _customer_one_with_their_orders(db: ScopedDatabase) -> object:
    return customer_with_their_orders(db, 1)


def _largest_orders_since_april(db: ScopedDatabase) -> list[Order]:
    return largest_orders_since(db, dt.date(2024, 4, 1), 2)


def _customers_named_a(db: ScopedDatabase) -> list[Customer]:
    return customers_named(db, "A")


def _customers_with_a_large_recent_order(db: ScopedDatabase) -> list[Customer]:
    return customers_with_a_large_recent_order(db, dt.date(2024, 4, 1), Decimal("100.00"))


def _customers_with_a_recent_order_and_a_large_one(db: ScopedDatabase) -> list[Customer]:
    return customers_with_a_recent_order_and_a_large_one(db, dt.date(2024, 4, 1), Decimal("100.00"))


def _card_payments_ending_in_4242(db: ScopedDatabase) -> list[Payment]:
    return card_payments_ending_in(db, "4242")


def _card_payments_over_ten(db: ScopedDatabase) -> list[CardPayment]:
    return card_payments_over(db, Decimal("10.00"))


def _total_of_every_order(db: ScopedDatabase) -> Decimal:
    return total_of_every_order(db, 10)


def _the_first_screen_of_orders(db: ScopedDatabase) -> tuple[list[Order], bool]:
    return a_screen_of_orders(db, 1, 10)


def _what_each_orders_customer_spent(db: ScopedDatabase) -> dict[int, Decimal]:
    return what_each_orders_customer_spent(db, 10)


def _orders_sharing_since_april(db: ScopedDatabase) -> list[Order]:
    return orders_sharing_their_customers(db, dt.date(2024, 4, 1))


def _export_customers(db: ScopedDatabase) -> int:
    return export_customers(db, io.StringIO(), 10)


def _customer_one_for_page_and_api(db: ScopedDatabase) -> object:
    return customer_for_page_and_api(db, 1)


def _reprice_a_reviewed_tea(db: ScopedDatabase) -> None:
    reviewed = db.find(Price.where(Price.sku == "TEA-1").as_of(valid_time=_APR)).result()
    reprice_from_a_review(db, reviewed, Decimal("12.00"), _APR)


def _change_a_limit_shown_earlier(db: ScopedDatabase) -> None:
    shown = db.wire.find(CreditLimit.where(CreditLimit.customer_id == 1)).result()
    change_a_limit_shown_earlier(db, shown, "1500.00")


_ANOTHER_ORDER_ROW: Mapping[str, object] = {**_ORDER_ROW, "id": 11, "total": Decimal("20.00")}


def _open_an_account_for_edsger(db: ScopedDatabase) -> Customer:
    return open_an_account(db, Customer(id=3, name="Edsger", email=None), _order(13, 3, "9.00"))


def _open_an_account_whatever_the_order(db: ScopedDatabase) -> bool:
    return open_an_account_even_if_the_order_fails(
        db, Customer(id=3, name="Edsger", email=None), _order(13, 3, "9.00")
    )


def _place_an_order_that_fits(db: ScopedDatabase) -> bool:
    return place_an_order_within_the_limit(db, _order(13, 1, "80.00"))


def _place_an_order_past_the_limit(db: ScopedDatabase) -> bool:
    return place_an_order_within_the_limit(db, _order(13, 1, "900.00"))


def _add_to_order_ten_under_a_lock(db: ScopedDatabase) -> None:
    add_to_an_order_under_a_lock(db, 10, Decimal("20.00"))


def _change_a_reviewed_total_within_the_limit(db: ScopedDatabase) -> bool:
    reviewed = db.find(Order.where(Order.id == 10)).result()
    return change_a_reviewed_total_within_the_limit(db, reviewed, Decimal("160.00"))


def _change_a_reviewed_total_past_the_limit(db: ScopedDatabase) -> bool:
    reviewed = db.find(Order.where(Order.id == 10)).result()
    return change_a_reviewed_total_within_the_limit(db, reviewed, Decimal("990.00"))


def _add_to_order_ten_once(db: ScopedDatabase) -> None:
    add_to_an_order_once(db, 10, Decimal("20.00"))


def _place_two_orders_together_serializably(db: ScopedDatabase) -> tuple[bool, bool]:
    return place_two_orders_together_serializably(
        db, _order(13, 1, "50.00"), _order(14, 1, "60.00")
    )


@pytest.mark.parametrize(
    ("recipe", "reads"),
    [
        pytest.param(_over_one_hundred, ([_CUSTOMER_ROW], [_ORDER_ROW]), id="relationship-filter"),
        pytest.param(_over_one_hundred_as_wire, ([_CUSTOMER_ROW], [_ORDER_ROW]), id="wire-read"),
        pytest.param(place_an_order, ([_CUSTOMER_ROW],), id="insert-and-amend"),
        pytest.param(_limit_on_the_first_of_february, ([_CREDIT_LIMIT_ROW],), id="as-of-read"),
        pytest.param(run_a_summer_sale, ([_PRICE_ROW], [_PRICE_ROW]), id="bounded-amendment"),
        pytest.param(_shipments_to_oslo, (), id="value-object-filter"),
        pytest.param(_payments_for_order_ten, (), id="family-read"),
        pytest.param(_products_named_green_tea, (), id="document-layout-read"),
        pytest.param(_look_up_customer_one, ([_CUSTOMER_ROW],), id="one-off-lookup"),
        pytest.param(
            customers_and_orders_one_read_at_a_time,
            ([_CUSTOMER_ROW], [_ORDER_ROW]),
            id="standalone-reads",
        ),
        pytest.param(
            customers_and_orders_from_one_snapshot,
            ([_CUSTOMER_ROW], [_ORDER_ROW]),
            id="read-only-reads",
        ),
        pytest.param(_amend_a_customer_read_earlier, ([_CUSTOMER_ROW],), id="amend-refused"),
        pytest.param(_rename_supplier_one, ([_SUPPLIER_ROW],), id="read-only-entity-refused"),
        pytest.param(
            _amend_customer_one_after_reading_it_again, ([_CUSTOMER_ROW],), id="amend-re-read"
        ),
        pytest.param(
            _orders_since_april, ([_ORDER_ROW], [_CUSTOMER_ROW], [_ORDER_ROW]), id="graph"
        ),
        pytest.param(_customer_with_adas_email, ([_CUSTOMER_ROW],), id="optional-one"),
        pytest.param(_orders_placed_on_the_first_of_april, ([_ORDER_ROW],), id="many"),
        pytest.param(
            products_and_unreadable_rows, ([_PRODUCT_ROW, _DAMAGED_PRODUCT_ROW],), id="checked-read"
        ),
        pytest.param(_surcharge_every_order, ([_ORDER_ROW],), id="stream-and-amend"),
        pytest.param(_current_limit_of_customer_one, ([_CREDIT_LIMIT_ROW],), id="latest"),
        pytest.param(_limit_history_of_customer_one, ([_CREDIT_LIMIT_ROW],), id="history"),
        pytest.param(_tea_price_in_july, ([_PRICE_ROW],), id="valid-time"),
        pytest.param(_tea_price_in_july_as_wire_with_its_pin, ([_PRICE_ROW],), id="wire-pin"),
        pytest.param(_tea_price_in_july_as_recorded_in_march, ([_PRICE_ROW],), id="both-axes"),
        pytest.param(_tea_prices_from_may_to_july, ([_PRICE_ROW],), id="valid-time-range"),
        pytest.param(_where_the_tea_price_in_july_ends, ([_PRICE_ROW],), id="open-valid-end"),
        pytest.param(
            _where_the_tea_price_in_july_ends, ([_SALE_PRICE_ROW],), id="finite-valid-end"
        ),
        pytest.param(_every_stored_tea_price, ([_PRICE_ROW],), id="every-stored-row"),
        pytest.param(_customer_one_as_json, ([_CUSTOMER_ROW], [_ORDER_ROW]), id="wire-document"),
        pytest.param(_register_customer_five, ([_CUSTOMER_ROW],), id="insert-and-read"),
        pytest.param(_change_customer_ones_email, ([_CUSTOMER_ROW],), id="amend-an-edit"),
        pytest.param(_replace_customer_ones_details, ([_CUSTOMER_ROW],), id="replace-an-edit"),
        pytest.param(_add_to_order_ten, ([_ORDER_ROW],), id="amend-an-assignment"),
        pytest.param(_cancel_order_ten, ([_ORDER_ROW],), id="delete"),
        pytest.param(_grant_customer_one_a_limit, (), id="transaction-time-insert"),
        pytest.param(
            _change_customer_ones_limit, ([_CREDIT_LIMIT_ROW],), id="transaction-time-amend"
        ),
        pytest.param(
            _withdraw_customer_ones_limit, ([_CREDIT_LIMIT_ROW],), id="transaction-time-terminate"
        ),
        pytest.param(_list_tea_from_january, (), id="bitemporal-insert"),
        pytest.param(_list_a_summer_tea, (), id="bitemporal-bounded-insert"),
        pytest.param(_change_tea_from_april, ([_PRICE_ROW], [_PRICE_ROW]), id="bitemporal-amend"),
        pytest.param(
            _reprice_tea_from_july_to_october, ([_PRICE_ROW], [_PRICE_ROW]), id="bitemporal-replace"
        ),
        pytest.param(
            _discontinue_tea_in_december, ([_PRICE_ROW], [_PRICE_ROW]), id="bitemporal-terminate"
        ),
        pytest.param(
            _correct_tea_from_january_to_april,
            ([_PRICE_ROW], [_PRICE_ROW]),
            id="bitemporal-correction",
        ),
        pytest.param(
            _correct_tea_as_recorded_in_january, ([_PRICE_ROW],), id="pinned-correction-refused"
        ),
        pytest.param(_change_a_reviewed_order, ([_ORDER_ROW],), id="target-version"),
        pytest.param(
            _change_a_reviewed_credit_limit,
            ([_CREDIT_LIMIT_ROW], [_CREDIT_LIMIT_ROW]),
            id="target-tx-start",
        ),
        pytest.param(_forget_adas_email, (), id="predicate-amend"),
        pytest.param(_delete_order_tens_shipments, (), id="predicate-delete"),
        pytest.param(_add_edsger_from_json, (), id="wire-insert"),
        pytest.param(_rename_customer_one_through_wire, ([_CUSTOMER_ROW],), id="wire-amend"),
        pytest.param(
            _customer_one_with_their_orders, ([_CUSTOMER_ROW], [_ORDER_ROW]), id="read-only-join"
        ),
        pytest.param(_largest_orders_since_april, ([_ORDER_ROW],), id="sort-and-limit"),
        pytest.param(_customers_named_a, ([_CUSTOMER_ROW],), id="combined-predicates"),
        pytest.param(_customers_with_a_large_recent_order, ([_CUSTOMER_ROW],), id="one-quantifier"),
        pytest.param(
            _customers_with_a_recent_order_and_a_large_one, ([_CUSTOMER_ROW],), id="two-quantifiers"
        ),
        pytest.param(_card_payments_ending_in_4242, (), id="is-a-narrowing"),
        pytest.param(_card_payments_over_ten, (), id="narrow-clause"),
        pytest.param(_total_of_every_order, ([_ORDER_ROW],), id="typed-stream"),
        pytest.param(_the_first_screen_of_orders, ([_ORDER_ROW],), id="typed-page"),
        pytest.param(
            _what_each_orders_customer_spent,
            ([_ORDER_ROW], [_CUSTOMER_ROW], [_ORDER_ROW]),
            id="page-scope-stream",
        ),
        pytest.param(
            _orders_sharing_since_april,
            ([_ORDER_ROW], [_CUSTOMER_ROW], [_ORDER_ROW]),
            id="page-scope-find",
        ),
        pytest.param(_export_customers, ([_CUSTOMER_ROW], [_ORDER_ROW]), id="wire-stream"),
        pytest.param(
            _customer_one_for_page_and_api, ([_CUSTOMER_ROW], [_ORDER_ROW]), id="wire-projection"
        ),
        pytest.param(
            _reprice_a_reviewed_tea, ([_PRICE_ROW], [_PRICE_ROW]), id="bitemporal-target-write"
        ),
        pytest.param(
            _change_a_limit_shown_earlier,
            ([_CREDIT_LIMIT_ROW], [_CREDIT_LIMIT_ROW]),
            id="wire-target-tx-start",
        ),
        pytest.param(_open_an_account_for_edsger, ([_CUSTOMER_ROW],), id="joined-insert"),
        pytest.param(_open_an_account_whatever_the_order, (), id="caught-join-unneeded"),
        pytest.param(
            _place_an_order_that_fits, ([_CREDIT_LIMIT_ROW], [_ORDER_ROW]), id="limit-fits"
        ),
        pytest.param(
            _place_an_order_past_the_limit, ([_CREDIT_LIMIT_ROW], [_ORDER_ROW]), id="limit-passed"
        ),
        pytest.param(_add_to_order_ten_under_a_lock, ([_ORDER_ROW],), id="locking-preference"),
        pytest.param(
            _change_a_reviewed_total_within_the_limit,
            ([_ORDER_ROW], [_CREDIT_LIMIT_ROW], [_ORDER_ROW, _ANOTHER_ORDER_ROW]),
            id="limited-target-write",
        ),
        pytest.param(
            _change_a_reviewed_total_past_the_limit,
            ([_ORDER_ROW], [_CREDIT_LIMIT_ROW], [_ORDER_ROW, _ANOTHER_ORDER_ROW]),
            id="limited-target-write-declined",
        ),
        pytest.param(_add_to_order_ten_once, ([_ORDER_ROW],), id="single-attempt"),
        pytest.param(
            _place_two_orders_together_serializably,
            ([_CREDIT_LIMIT_ROW], [_ORDER_ROW], [_CREDIT_LIMIT_ROW], [_ORDER_ROW]),
            id="matching-join",
        ),
    ],
)
def test_scripted_recipes_run_through_the_shipped_surface(
    recipe: Callable[[ScopedDatabase], object], reads: tuple[Sequence[Mapping[str, object]], ...]
) -> None:
    recipe(
        own_root(
            Database.connect(_ScriptedPort(*reads), SHOP_MODEL, binding=TEST_BINDING)
        ).using_database_login()
    )


@pytest.mark.parametrize(
    ("include", "reads", "named"),
    [
        pytest.param(False, ([_ORDER_ROW],), "not loaded", id="not-included"),
        pytest.param(True, ([_ORDER_ROW], [_CUSTOMER_ROW]), "Ada", id="customer"),
        pytest.param(True, ([_ORDER_ROW], _NO_ROWS), "no customer", id="no-customer"),
    ],
)
def test_naming_who_placed_an_order_runs_through_the_shipped_surface(
    include: bool, reads: tuple[Sequence[Mapping[str, object]], ...], named: str
) -> None:
    db = own_root(
        Database.connect(_ScriptedPort(*reads), SHOP_MODEL, binding=TEST_BINDING)
    ).using_database_login()
    query = Order.where(Order.id == 10)

    order = db.find(query.include(Order.customer) if include else query).result()

    assert who_placed(order) == named


class _WriteFailsPort(_ScriptedPort):
    """A scripted port whose every write fails as the database refusing it."""

    def execute_write(self, sql: str, binds: Sequence[Bind]) -> int:
        raise RuntimeError("the database refused the write")


@pytest.mark.parametrize(
    ("port", "changed"),
    [
        pytest.param(_ScriptedPort([_ORDER_ROW]), [], id="unchanged"),
        pytest.param(_ScriptedPort([_ORDER_ROW], affected=0), [10], id="changed-since-review"),
    ],
)
def test_cancelling_reviewed_orders_runs_through_the_shipped_surface(
    port: _ScriptedPort, changed: list[int]
) -> None:
    db = own_root(Database.connect(port, SHOP_MODEL, binding=TEST_BINDING)).using_database_login()
    reviewed = db.find(Order.where(Order.id == 10)).results()

    assert cancel_reviewed_orders(db, reviewed) == changed


def test_cancelling_reviewed_orders_lets_any_other_failure_through() -> None:
    db = own_root(
        Database.connect(_WriteFailsPort([_ORDER_ROW]), SHOP_MODEL, binding=TEST_BINDING)
    ).using_database_login()
    reviewed = db.find(Order.where(Order.id == 10)).results()

    with pytest.raises(RuntimeError, match="the database refused the write"):
        cancel_reviewed_orders(db, reviewed)


def test_a_caught_joined_failure_runs_through_the_shipped_surface() -> None:
    db = own_root(
        Database.connect(_ScriptedPort(), SHOP_MODEL, binding=TEST_BINDING)
    ).using_database_login()

    with pytest.raises(UsageError) as refused:
        open_an_account_even_if_the_order_fails(
            db, Customer(id=3, name="Edsger", email=None), _order(13, 3, "0.00")
        )

    assert refused.value.code == TRANSACTION_ROLLBACK_ONLY


def test_a_join_naming_another_level_runs_through_the_shipped_surface() -> None:
    db = own_root(
        Database.connect(_ScriptedPort(), SHOP_MODEL, binding=TEST_BINDING)
    ).using_database_login()

    with pytest.raises(UsageError):
        place_two_orders_together(db, _order(13, 1, "50.00"), _order(14, 1, "60.00"))


def test_a_family_stored_per_subtype_runs_through_the_shipped_surface() -> None:
    db = own_root(
        Database.connect(_ScriptedPort(), _DELIVERIES, binding=TEST_BINDING)
    ).using_database_login()

    arrange_a_pickup(db, 3, 10, "Bergen")

    assert deliveries_for(db, 10) == []
    assert tracked_deliveries_for(db, 10) == []


def test_a_tuned_scope_runs_through_the_shipped_surface() -> None:
    db = own_root(
        Database.connect(_ScriptedPort(), SHOP_MODEL, binding=TEST_BINDING)
    ).using_database_login()

    tuned = a_scope_for_slow_conflicts(db)

    assert tuned.transact(lambda tx: tx.options.retry) == RetryPolicy(
        max_retries=5, backoff=AdaptiveBackoff(base_delay=0.05, max_delay=2.0)
    )


def test_transaction_defaults_run_through_the_shipped_surface() -> None:
    database = own_root(
        connect_with_transaction_defaults(
            cast("PostgresAdapter", _ScriptedPort()), SHOP_MODEL, TEST_BINDING
        )
    )

    reports = a_scope_for_reports(database.using_database_login())

    assert reports.transact(lambda tx: tx.options) == TxnOptions(
        retry=RetryPolicy(max_retries=3), concurrency="locking", isolation="repeatable_read"
    )


def test_every_recipe_the_module_exports_has_a_driver() -> None:
    assert sorted(guide_recipes.__all__) == sorted(
        recipe.__name__
        for recipe in (
            CarrierDelivery,
            Cart,
            CartLine,
            CourierDelivery,
            Delivery,
            PostalDelivery,
            StorePickup,
            a_page_of_orders_as_json,
            a_scope_for_reports,
            a_scope_for_slow_conflicts,
            a_wire_price_and_its_pin,
            add_a_customer_from_json,
            add_a_surcharge_to_every_order,
            add_and_find_a_customer,
            add_to_an_order,
            add_to_an_order_once,
            add_to_an_order_under_a_lock,
            amend_a_value_read_earlier,
            amend_after_reading_it_again,
            arrange_a_pickup,
            cancel_an_order,
            cancel_reviewed_orders,
            cancel_unless_changed,
            card_payments_ending_in,
            card_payments_over,
            change_a_credit_limit,
            change_a_limit_shown_earlier,
            change_a_price_from,
            change_a_reviewed_limit,
            change_a_reviewed_total,
            change_a_reviewed_total_within_the_limit,
            change_an_email,
            configure_the_database,
            connect_with_transaction_defaults,
            correct_a_past_price,
            correct_a_price_as_recorded_then,
            credit_limit_history,
            credit_limit_on_record,
            current_credit_limit,
            customer_as_json,
            customer_for_page_and_api,
            customer_with_email,
            customer_with_their_orders,
            customers_and_orders_from_one_snapshot,
            customers_and_orders_one_read_at_a_time,
            customers_named,
            customers_with_a_large_recent_order,
            customers_with_a_recent_order_and_a_large_one,
            customers_with_an_order_over,
            customers_with_an_order_over_as_wire,
            delete_the_shipments_of,
            deliveries_for,
            discontinue_a_tea,
            discount_a_screen_of_orders,
            draft_a_ticket,
            every_stored_price,
            export_customers,
            file_one_draft_twice,
            forget_an_email_address,
            grant_a_credit_limit,
            largest_orders_since,
            list_a_seasonal_tea,
            list_a_tea,
            look_up_a_customer,
            open_a_ticket,
            open_a_ticket_with_a_note,
            open_an_account,
            open_an_account_even_if_the_order_fails,
            orders_of,
            orders_placed_on,
            orders_sharing_their_customers,
            orders_with_their_customer,
            payments_for,
            place_an_order,
            place_an_order_within_the_limit,
            place_two_orders,
            place_two_orders_together,
            place_two_orders_together_serializably,
            price_holds_until,
            price_on,
            price_on_as_recorded_at,
            prices_during,
            products_and_unreadable_rows,
            products_named,
            record_an_order,
            register_a_customer,
            remove_carts_in_passes,
            remove_carts_one_at_a_time,
            rename_a_customer_through_wire,
            rename_a_supplier,
            replace_contact_details,
            reprice_a_tea_for,
            reprice_from_a_review,
            resubscribe,
            run_a_summer_sale,
            shipments_to,
            subscribe,
            table_statements,
            the_shops_binding,
            the_shops_binding_as_configured,
            a_screen_of_orders,
            total_of_every_order,
            tracked_deliveries_for,
            what_each_orders_customer_spent,
            who_placed,
            withdraw_a_credit_limit,
        )
    )
