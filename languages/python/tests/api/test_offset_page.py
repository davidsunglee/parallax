"""Paged reads through every public reading context, against real Postgres.

The window each page reads and its statements are the corpus's paged cases; this
suite proves what the public surface adds on top: one envelope per page on every
door, Typed and Wire, pages agreeing with one stream, milestone pins, the write
license a writable attempt's page grants and a retry rereads, and the rows a locking
page leaves unlocked.
"""

from __future__ import annotations

import datetime as dt
from collections.abc import Callable
from contextlib import closing
from decimal import Decimal
from typing import Any, assert_type

import pytest

from parallax.conformance import case_format, engine, provision
from parallax.conformance._lifecycle_observation import LifecycleObservation
from parallax.conformance.graph_models import INVOICE_MODEL, InvoiceLine
from parallax.conformance.guide_models import Address, Customer, Product
from parallax.conformance.guide_models import Order as GuideOrder
from parallax.conformance.read_models import (
    DOCUMENT_MODEL,
    PAYMENT_MODEL,
    CardPayment,
    CashPayment,
    Document,
    Invoice,
    Memo,
    Payment,
)
from parallax.conformance.story_models import (
    ACCOUNT_MODEL,
    ORDERS_MODEL,
    POSITION_MODEL,
    Account,
    Order,
    Position,
)
from parallax.core import (
    LATEST,
    TX_TIME,
    Attr,
    DomainModel,
    Entity,
    ExecutionLifecycleProvider,
    ObjectQuery,
    UsageError,
    attr,
)
from parallax.core.internal.db_error import DatabaseError
from parallax.core.internal.entity import model_of
from parallax.core.internal.read_delivery import InvalidData, InvalidDataError
from parallax.core.internal.temporal_read import Pin
from parallax.snapshot import (
    CheckedSnapshotPage,
    ReadOnlyTxnContext,
    ScopedDatabase,
    SharingScope,
    Snapshot,
    SnapshotPage,
    TxnContext,
    WireEntity,
    connect,
    edge_of,
    pin_of,
)
from tests._support.bindings import TEST_BINDING
from tests._support.case_corpus import case as corpus_case
from tests._support.corpus import case_document
from tests._support.errors import raises_code
from tests._support.root_ownership import own_root

_ACCOUNTS = Account.where(Account.all)
_WIRE_ACCOUNTS: dict[str, object] = {
    "target": "parallax.compatibility.Account",
    "predicate": {"true": {}},
}

_JANUARY = dt.datetime(2024, 1, 1, tzinfo=dt.UTC)
_APRIL = dt.datetime(2024, 4, 1, tzinfo=dt.UTC)
_JUNE = dt.datetime(2024, 6, 1, tzinfo=dt.UTC)
_JULY = dt.datetime(2024, 7, 1, tzinfo=dt.UTC)

type _Reads = ScopedDatabase | ReadOnlyTxnContext | TxnContext


def _seeded(
    profile_run: Any,
    case_file: str = "m-read-delivery-002-a-first-page-reads-one-root-past-its-size.yaml",
    model: DomainModel = ACCOUNT_MODEL,
    *,
    lifecycle_provider: ExecutionLifecycleProvider | None = None,
) -> ScopedDatabase:
    case = case_format.load_case(case_format.default_cases_dir() / case_file)
    profile_run.reset(
        engine.load_case_setup_metamodel(case),
        provision.load_fixtures(engine.case_setup_model_ref(case)),
        TEST_BINDING,
    )
    return own_root(
        connect(
            profile_run.port, model, binding=TEST_BINDING, lifecycle_provider=lifecycle_provider
        )
    ).using_database_login()


def _in_each_context[T](db: ScopedDatabase, read: Callable[[_Reads], T]) -> list[T]:
    return [read(db), db.read_only(read), db.transact(read)]


def test_every_context_reads_the_same_typed_and_wire_window(profile_run: Any) -> None:
    db = _seeded(profile_run)

    def typed(reads: _Reads) -> tuple[list[int], bool]:
        page = reads.page(_ACCOUNTS, size=1, offset=1)
        return [account.id for account in page.results()], page.has_next

    def wire(reads: _Reads) -> tuple[list[object], bool]:
        page = reads.wire.page(_WIRE_ACCOUNTS, size=2, offset=1)
        return [node["id"] for node in page.results()], page.has_next

    assert _in_each_context(db, typed) == [([2], True)] * 3
    assert _in_each_context(db, wire) == [([2, 3], False)] * 3
    assert db.page(_ACCOUNTS, size=2).has_next is True
    assert db.page(_ACCOUNTS, size=2, offset=7).results() == []


def test_invalid_page_options_issue_no_postgres_statement(profile_run: Any) -> None:
    observation = LifecycleObservation()
    db = _seeded(profile_run, lifecycle_provider=observation.provider)

    with pytest.raises(ValueError, match=r"^size"):
        db.page(_ACCOUNTS, size=0)
    with pytest.raises(ValueError, match=r"^offset"):
        db.page(_ACCOUNTS, size=1, offset=-1)

    assert observation.database_calls == 0


def test_a_page_is_a_sibling_envelope_of_a_snapshot(profile_run: Any) -> None:
    db = _seeded(profile_run)
    page = db.page(_ACCOUNTS, size=2)
    whole = db.find(_ACCOUNTS.order_by(Account.id.asc()).limit(2))

    assert_type(page, SnapshotPage[Account])
    assert not isinstance(page, Snapshot)
    assert page.results() == whole.results()
    assert page.results() is not page.results()
    assert (page.pin, page.edition) == (whole.pin, whole.edition) == (Pin(), whole.edition)
    checked = page.checked()
    assert_type(checked, CheckedSnapshotPage[Account])
    assert (checked.results(), checked.has_next) == (page.results(), True)
    projected = page.wire()
    assert_type(projected, SnapshotPage[WireEntity])
    assert [node["owner"] for node in projected.results()] == ["Ada", "Linus"]
    assert projected.has_next is True
    node = page.wire(page.results()[1])
    assert_type(node, WireEntity)
    assert node["balance"] == "250.00"
    wire_page = db.wire.page(_WIRE_ACCOUNTS, size=2)
    assert_type(wire_page, SnapshotPage[WireEntity])
    assert wire_page.results() == projected.results()
    with raises_code(UsageError, "snapshot-wire-envelope-ineligible"):
        wire_page.wire()  # pyright: ignore[reportAttributeAccessIssue, reportUnknownMemberType] - a Wire page projects no further

    with pytest.raises(AttributeError):
        page.result()  # pyright: ignore[reportAttributeAccessIssue, reportUnknownMemberType] - no singular accessor
    with pytest.raises(AttributeError):
        checked.wire()  # pyright: ignore[reportAttributeAccessIssue, reportUnknownMemberType] - no projection


class Depot(Entity, table="paged_depot"):
    id: Attr[int] = attr(primary_key=True)
    ship_to: Attr[Address]


def test_a_page_of_invalid_stored_data_is_refused_or_carried_with_its_fact(
    profile_run: Any,
) -> None:
    model = DomainModel(Depot)
    address = {"street": "1 Quay", "city": "Oslo", "postcode": "0150"}
    profile_run.reset(
        model_of(model),
        {"Depot": [{"id": key, "shipTo": address} for key in (1, 2, 3)]},
        TEST_BINDING,
    )
    with closing(profile_run.control()) as control:
        control.execute_write(
            "update px.paged_depot set ship_to = ship_to - 'street' where id = 2", ()
        )
    db = own_root(connect(profile_run.port, model, binding=TEST_BINDING)).using_database_login()

    page = db.page(Depot.where(Depot.all), size=1, offset=1)
    with pytest.raises(InvalidDataError):
        page.results()
    (record,) = page.checked().results()
    assert isinstance(record, InvalidData)
    assert record.object_key is not None
    assert page.checked().has_next is True
    projected = page.wire()
    assert projected.has_next is True
    (wire_record,) = projected.checked().results()
    assert isinstance(wire_record, InvalidData)


def test_a_page_classifies_a_missing_required_document_attribute(profile_run: Any) -> None:
    model = DomainModel(Product)
    profile_run.reset(
        model_of(model),
        {"Product": [{"sku": sku, "name": "Green tea"} for sku in ("TEA-1", "TEA-2")]},
        TEST_BINDING,
    )
    with closing(profile_run.control()) as control:
        control.execute_write(
            "update px.product set payload = payload - 'name' where sku = 'TEA-2'", ()
        )
    db = own_root(connect(profile_run.port, model, binding=TEST_BINDING)).using_database_login()
    query = Product.where(Product.all)

    assert [product.sku for product in db.page(query, size=1).results()] == ["TEA-1"]
    page = db.page(query, size=1, offset=1)
    with pytest.raises(InvalidDataError):
        page.results()
    (typed,) = page.checked().results()
    (wire,) = db.wire.page(query, size=1, offset=1).checked().results()
    for record in (typed, wire):
        assert isinstance(record, InvalidData)
        assert {issue.code for issue in record.issues} == {"stored-data-attribute-null"}


def test_a_page_scope_page_shares_one_node_per_logical_row(profile_run: Any) -> None:
    model = DomainModel(Customer, GuideOrder)
    profile_run.reset(
        model_of(model),
        {
            "Customer": [{"id": 1, "name": "Ada", "email": None}],
            "Order": [
                {
                    "id": key,
                    "customerId": 1,
                    "placedOn": "2024-04-01",
                    "total": "5.00",
                    "version": 1,
                }
                for key in (10, 11, 12)
            ],
        },
        TEST_BINDING,
    )
    db = own_root(connect(profile_run.port, model, binding=TEST_BINDING)).using_database_login()
    query = GuideOrder.where(GuideOrder.all).include(GuideOrder.customer)

    shared = db.page(query, size=2, offset=1, sharing_scope="page").results()
    unshared = db.page(query, size=2, offset=1).results()

    assert [order.id for order in shared] == [11, 12]
    assert shared[0].customer is shared[1].customer
    assert unshared[0].customer is not unshared[1].customer


def test_a_writable_page_licenses_an_amend_and_no_other_does(profile_run: Any) -> None:
    db = _seeded(profile_run)

    def amend_from_its_own_page(tx: TxnContext) -> None:
        (account,) = tx.page(_ACCOUNTS, size=1, offset=1).results()
        tx.amend(account.edit(balance=Decimal("251.00")))
        (node,) = tx.wire.page(_WIRE_ACCOUNTS, size=1, offset=2).results()
        tx.wire.amend(node, {"balance": "11.00"})

    db.transact(amend_from_its_own_page)
    assert {account.id: account.balance for account in db.find(_ACCOUNTS).results()} == {
        1: Decimal("100.00"),
        2: Decimal("251.00"),
        3: Decimal("11.00"),
    }

    (standalone,) = db.page(_ACCOUNTS, size=1).results()
    (read_only,) = db.read_only(lambda rtx: rtx.page(_ACCOUNTS, size=1).results())
    for unlicensed in (standalone, read_only):
        with raises_code(UsageError, "write-evidence-unavailable"):
            db.transact(lambda tx, source=unlicensed: tx.amend(source.edit(owner="Eve")))


def _writable_from_a_peer(profile_run: Any, *keys: int) -> list[object]:
    outcomes: list[object] = []
    for key in keys:
        with closing(profile_run.control()) as peer:
            peer.execute_write("set lock_timeout = '200ms'", ())
            try:
                outcomes.append(
                    peer.execute_write(f"update px.account set owner = owner where id = {key}", ())
                )
            except DatabaseError as failure:
                outcomes.append(failure.category)
    return outcomes


def test_a_locking_page_locks_its_window_and_not_the_roots_it_skips(profile_run: Any) -> None:
    db = _seeded(profile_run)

    def page_then_probe(tx: TxnContext) -> list[object]:
        assert [account.id for account in tx.page(_ACCOUNTS, size=1, offset=1).results()] == [2]
        return _writable_from_a_peer(profile_run, 1, 2, 3)

    # Root 1 is skipped, root 2 delivered, and root 3 the lookahead.
    assert db.transact(page_then_probe, concurrency="locking") == [
        1,
        "lockWaitTimeout",
        "lockWaitTimeout",
    ]


def test_a_limit_capped_locking_page_leaves_the_excluded_next_root_unlocked(
    profile_run: Any,
) -> None:
    db = _seeded(profile_run)

    def page_then_probe(tx: TxnContext) -> list[object]:
        page = tx.page(_ACCOUNTS.limit(2), size=2, offset=1)
        assert ([account.id for account in page.results()], page.has_next) == ([2], False)
        return _writable_from_a_peer(profile_run, 2, 3)

    assert db.transact(page_then_probe, concurrency="locking") == ["lockWaitTimeout", 1]


_NULL_PLACED_ORDERS = (
    Order.where(Order.all).order_by(Order.active.desc(), Order.sku.asc().nulls_first()).limit(5)
)
_LINE_HISTORY = InvoiceLine.where(InvoiceLine.invoice_id == 100).history(TX_TIME)
_POSITION_RANGE = (
    Position.where(Position.id == 1)
    .as_of(tx_time=LATEST)
    .as_of_range(valid_time=(dt.datetime(2024, 3, 1, tzinfo=dt.UTC), _JULY))
)


def _order_identity(order: Order) -> object:
    return order.id


def _milestone_identity(line: InvoiceLine) -> object:
    return line.id, edge_of(line)


def _laid_end_to_end(db: ScopedDatabase, query: ObjectQuery[Any, Any], size: int) -> list[Any]:
    roots: list[Any] = []
    offset = 0
    while True:
        page = db.page(query, size=size, offset=offset)
        roots.extend(page.results())
        if not page.has_next:
            return roots
        offset += size


@pytest.mark.parametrize(
    ("case_file", "model", "query", "identity"),
    [
        pytest.param(
            "m-read-delivery-009-null-placement-decides-which-roots-a-page-holds.yaml",
            ORDERS_MODEL,
            _NULL_PLACED_ORDERS,
            _order_identity,
            id="nullable-sort-within-a-limit",
        ),
        pytest.param(
            "m-read-delivery-010-each-milestone-of-a-history-is-one-root-of-a-page.yaml",
            INVOICE_MODEL,
            _LINE_HISTORY,
            _milestone_identity,
            id="history-milestones",
        ),
    ],
)
def test_pages_laid_end_to_end_and_every_window_equal_one_stream(
    profile_run: Any,
    case_file: str,
    model: DomainModel,
    query: ObjectQuery[Any, Any],
    identity: Callable[[Any], object],
) -> None:
    db = _seeded(profile_run, case_file, model)
    with db.stream(query, page_size=2) as stream:
        streamed = [identity(root) for root in stream]
    assert len(streamed) > 2

    for size in (1, 2, 4):
        assert [identity(root) for root in _laid_end_to_end(db, query, size)] == streamed
    for offset in range(len(streamed) + 1):
        page = db.page(query, size=2, offset=offset)
        assert [identity(root) for root in page.results()] == streamed[offset : offset + 2]
        assert page.has_next is (offset + 2 < len(streamed))


@pytest.mark.parametrize(
    ("case_file", "model", "query", "offset", "pins", "change"),
    [
        pytest.param(
            "m-read-delivery-010-each-milestone-of-a-history-is-one-root-of-a-page.yaml",
            INVOICE_MODEL,
            _LINE_HISTORY,
            1,
            [Pin(tx_time=_APRIL), Pin(tx_time=_JANUARY)],
            {"amount": Decimal("1.00")},
            id="history",
        ),
        pytest.param(
            "m-read-delivery-011-a-range-page-orders-by-every-axis-start-including-a-pinned-one.yaml",
            POSITION_MODEL,
            _POSITION_RANGE,
            0,
            [Pin(tx_time=_APRIL, valid_time=_JANUARY), Pin(tx_time=_APRIL, valid_time=_JUNE)],
            {"value": Decimal("1.00")},
            id="range",
        ),
    ],
)
def test_a_milestone_page_pins_each_root_at_its_own_milestone_and_licenses_no_write(
    profile_run: Any,
    case_file: str,
    model: DomainModel,
    query: ObjectQuery[Any, Any],
    offset: int,
    pins: list[Pin],
    change: dict[str, object],
) -> None:
    db = _seeded(profile_run, case_file, model)

    page = db.page(query, size=2, offset=offset)

    assert page.pin == Pin()
    assert [pin_of(root) for root in page.results()] == pins

    def amend_a_milestone(tx: TxnContext) -> None:
        root = tx.page(query, size=2, offset=offset).results()[0]
        tx.amend(root.edit(**change))

    with raises_code(UsageError, "transaction-time-pin-read-only"):
        db.transact(amend_a_milestone)


@pytest.mark.parametrize("sharing_scope", ["root", "page"])
def test_a_typed_page_with_includes_projects_to_the_wire_page_of_its_query(
    profile_run: Any, sharing_scope: SharingScope
) -> None:
    case_file = "m-read-delivery-012-a-page-fetches-includes-for-its-kept-roots-alone.yaml"
    db = _seeded(profile_run, case_file, ORDERS_MODEL)
    wire_query = case_document(corpus_case("m-read-delivery-012"))["when"]["objectQuery"]
    query = Order.where(Order.id.in_([1, 2, 42])).include(Order.items.statuses)

    typed = db.page(query, size=2, offset=1, sharing_scope=sharing_scope)
    wire = db.wire.page(wire_query, size=2, offset=1, sharing_scope=sharing_scope)

    assert [[item.id for item in order.items] for order in typed.results()] == [[21], [422, 421]]
    assert typed.wire().results() == wire.results()
    assert typed.has_next is wire.has_next is False


def test_a_page_over_a_hierarchy_or_concrete_tables_publishes_each_roots_own_type(
    profile_run: Any,
) -> None:
    hierarchy = _seeded(
        profile_run, "m-inheritance-001-tph-concrete-target-read.yaml", PAYMENT_MODEL
    )
    paid = hierarchy.page(Payment.where(Payment.all), size=2, offset=1).results()
    assert [(type(payment), payment.id) for payment in paid] == [(CardPayment, 2), (CashPayment, 3)]

    tables = _seeded(profile_run, "m-inheritance-134-tpcs-union-ordered.yaml", DOCUMENT_MODEL)
    titled = Document.where(Document.all).order_by(Document.title.asc())
    page = tables.page(titled, size=2, offset=1)
    assert [(type(document), document.title) for document in page.results()] == [
        (Invoice, "Invoice-B"),
        (Memo, "Memo-A"),
    ]
    assert page.has_next is True

    locked = tables.transact(
        lambda tx: tx.page(titled, size=2, offset=1).results(), concurrency="locking"
    )
    assert [(type(document), document.title) for document in locked] == [
        (Invoice, "Invoice-B"),
        (Memo, "Memo-A"),
    ]


def test_a_retried_attempt_flushes_and_rereads_its_page_rather_than_reusing_it(
    profile_run: Any,
) -> None:
    db = _seeded(profile_run)
    read: list[tuple[int, int]] = []

    def amend_the_second_root(tx: TxnContext) -> None:
        tx.insert(Account(id=0, owner="Zero", balance=Decimal("0.00")))
        (account,) = tx.page(_ACCOUNTS, size=1, offset=1).results()
        read.append((account.id, account.version))
        if len(read) == 1:
            with closing(profile_run.control()) as peer:
                peer.execute_write("update px.account set version = version + 1 where id = 1", ())
        tx.amend(account.edit(owner="Eve"))

    db.transact(amend_the_second_root)

    # The buffered insert of account 0 flushes before each page reads, so offset 1
    # reaches account 1; the retry reads it again at the version the peer wrote.
    assert read == [(1, 1), (1, 2)]
    committed = {account.id: account for account in db.find(_ACCOUNTS).results()}
    assert (committed[0].owner, committed[1].owner, committed[1].version) == ("Zero", "Eve", 3)


def test_an_offset_page_over_a_lost_constraint_has_no_tie_refusal(profile_run: Any) -> None:
    db = _seeded(profile_run)
    with closing(profile_run.control()) as control:
        control.execute_write("alter table px.account drop constraint account_pkey", ())
        control.execute_write(
            "insert into px.account (id, owner, balance, version) values (2, 'Twin', 1.00, 1)", ()
        )

    page = db.page(_ACCOUNTS, size=4)

    assert sorted(account.owner for account in page.results()) == ["Ada", "Grace", "Linus", "Twin"]
    assert [account.id for account in page.results()][1:3] == [2, 2]
    with (
        raises_code(InvalidDataError, "snapshot-stream-continuation-order-not-total"),
        db.stream(_ACCOUNTS, page_size=4) as stream,
    ):
        list(stream)
