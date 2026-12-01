"""Paged reads through every public reading context, against real Postgres.

The window each page reads and its statements are the corpus's
(`m-read-delivery-002`..`-008`); this suite proves what the public surface adds
on top: one envelope per page on every door, Typed and Wire, the write license a
writable attempt's page grants, and the rows a locking page leaves unlocked.
"""

from __future__ import annotations

from collections.abc import Callable
from contextlib import closing
from decimal import Decimal
from typing import Any, assert_type

import pytest

from parallax.conformance import case_format, engine, provision
from parallax.conformance.guide_models import Address, Customer, Order
from parallax.conformance.story_models import ACCOUNT_MODEL, Account
from parallax.core import Attr, DomainModel, Entity, UsageError, attr
from parallax.core.internal.db_error import DatabaseError
from parallax.core.internal.entity import model_of
from parallax.core.internal.read_delivery import InvalidData, InvalidDataError
from parallax.core.internal.temporal_read import Pin
from parallax.snapshot import (
    CheckedSnapshotPage,
    ReadOnlyTxnContext,
    ScopedDatabase,
    Snapshot,
    SnapshotPage,
    TxnContext,
    WireEntity,
    connect,
)
from tests._support.bindings import TEST_BINDING
from tests._support.errors import raises_code
from tests._support.root_ownership import own_root

_ACCOUNTS = Account.where(Account.all)
_WIRE_ACCOUNTS: dict[str, object] = {
    "target": "parallax.compatibility.Account",
    "predicate": {"true": {}},
}

type _Reads = ScopedDatabase | ReadOnlyTxnContext | TxnContext


def _seeded(profile_run: Any) -> ScopedDatabase:
    case = case_format.load_case(
        case_format.default_cases_dir()
        / "m-read-delivery-002-a-first-page-reads-one-root-past-its-size.yaml"
    )
    profile_run.reset(
        engine.load_case_setup_metamodel(case),
        provision.load_fixtures(engine.case_setup_model_ref(case)),
        TEST_BINDING,
    )
    return own_root(
        connect(profile_run.port, ACCOUNT_MODEL, binding=TEST_BINDING)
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


def test_a_page_scope_page_shares_one_node_per_logical_row(profile_run: Any) -> None:
    model = DomainModel(Customer, Order)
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
    query = Order.where(Order.all).include(Order.customer)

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
