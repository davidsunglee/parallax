"""Authored write order against real foreign keys, which the case tables lack."""

from __future__ import annotations

import re
from collections.abc import Callable
from typing import Any

import pytest

from parallax.conformance._lifecycle_observation import LifecycleObservation
from parallax.core import MANY_TO_ONE, ONE_TO_ONE, Attr, DomainModel, Entity, Rel, attr, rel
from parallax.core.internal.db_error import DatabaseError
from parallax.core.internal.entity._model import model_of
from parallax.snapshot import ScopedDatabase, TxnContext, connect
from tests._support.bindings import TEST_BINDING
from tests._support.root_ownership import own_root

_NAMESPACE = "write_order"
_FOREIGN_KEY_VIOLATION = "23503"


class Order(Entity, table="wo_order", namespace=_NAMESPACE):
    id: Attr[int] = attr(primary_key=True)
    label: Attr[str] = attr(max_length=16)
    current_item_id: Attr[int | None]
    current_item: Rel[Item | None] = rel(cardinality=MANY_TO_ONE, join=("current_item_id", "id"))


class Item(Entity, table="wo_item", namespace=_NAMESPACE):
    id: Attr[int] = attr(primary_key=True)
    order_id: Attr[int]
    sku: Attr[str] = attr(max_length=16)
    order: Rel[Order] = rel(cardinality=MANY_TO_ONE, join=("order_id", "id"))


class Person(Entity, table="wo_person", namespace=_NAMESPACE):
    id: Attr[int] = attr(primary_key=True)
    name: Attr[str] = attr(max_length=16)
    profile: Rel[Profile] = rel(cardinality=ONE_TO_ONE, join=("id", "id"), dependent=True)


class Profile(Entity, table="wo_profile", namespace=_NAMESPACE):
    id: Attr[int] = attr(primary_key=True)
    bio: Attr[str] = attr(max_length=16)


_MODEL = DomainModel(Order, Item, Person, Profile)
_FOREIGN_KEYS = (
    "alter table px.wo_item add foreign key (order_id) references px.wo_order (id)",
    "alter table px.wo_order add foreign key (current_item_id) references px.wo_item (id)",
    "alter table px.wo_profile add foreign key (id) references px.wo_person (id)",
)
_WRITTEN = re.compile(r"^(insert into|update|delete from) px\.(\w+)")


def _db(profile_run: Any, observation: LifecycleObservation | None = None) -> ScopedDatabase:
    """Empty tables whose references the database enforces at each statement."""
    profile_run.reset(model_of(_MODEL), {}, TEST_BINDING)
    control = profile_run.control()
    try:
        for statement in _FOREIGN_KEYS:
            control.execute_write(statement, [])
    finally:
        control.close()
    return own_root(
        connect(
            profile_run.port,
            _MODEL,
            binding=TEST_BINDING,
            lifecycle_provider=observation.provider if observation else None,
        )
    ).using_database_login()


def _rows(profile_run: Any, sql: str) -> list[tuple[object, ...]]:
    return [tuple(row) for row in profile_run.port.execute(sql, [])]


def _written(observation: LifecycleObservation, mark: int) -> list[tuple[str, str]]:
    """The verb and table of each write statement sent after ``mark``."""
    written: list[tuple[str, str]] = []
    for statement in observation.since(mark, "write"):
        match = _WRITTEN.match(statement.sql)
        assert match is not None, statement.sql
        written.append((match.group(1), match.group(2)))
    return written


def _orders_with_items(tx: TxnContext) -> None:
    for order_id in (1, 2):
        tx.insert(Order(id=order_id, label="open", current_item_id=None))
        tx.insert(Item(id=order_id * 10, order_id=order_id, sku="a"))


def test_a_parent_inserted_before_its_child_and_deleted_after_it_commits(
    profile_run: Any,
) -> None:
    db = _db(profile_run)

    db.transact(
        lambda tx: [
            tx.insert(Order(id=1, label="open", current_item_id=None)),
            tx.insert(Item(id=10, order_id=1, sku="a")),
        ]
    )
    assert _rows(profile_run, "select id, order_id from px.wo_item") == [(10, 1)]

    def remove(tx: TxnContext) -> None:
        tx.delete(tx.find(Item.where(Item.id == 10)).result())
        tx.delete(tx.find(Order.where(Order.id == 1)).result())

    db.transact(remove)
    assert _rows(profile_run, "select id from px.wo_order") == []
    assert _rows(profile_run, "select id from px.wo_item") == []


def _insert_child_first(tx: TxnContext) -> None:
    tx.insert(Item(id=10, order_id=1, sku="a"))
    tx.insert(Order(id=1, label="open", current_item_id=None))


def _delete_parent_first(tx: TxnContext) -> None:
    tx.delete(tx.find(Order.where(Order.id == 1)).result())
    tx.delete(tx.find(Item.where(Item.id == 10)).result())


@pytest.mark.parametrize(
    "write",
    [
        pytest.param(_insert_child_first, id="child-inserted-first"),
        pytest.param(_delete_parent_first, id="parent-deleted-first"),
    ],
)
def test_a_reference_authored_out_of_order_is_sent_as_authored_and_refused(
    profile_run: Any, write: Callable[[TxnContext], None]
) -> None:
    db = _db(profile_run)
    if write is _delete_parent_first:
        db.transact(
            lambda tx: [
                tx.insert(Order(id=1, label="open", current_item_id=None)),
                tx.insert(Item(id=10, order_id=1, sku="a")),
            ]
        )

    with pytest.raises(DatabaseError) as refused:
        db.transact(write)

    assert refused.value.native_code == _FOREIGN_KEY_VIOLATION
    expected = [] if write is _insert_child_first else [(1,)]
    assert _rows(profile_run, "select id from px.wo_order") == expected


def test_a_loop_of_null_mutual_references_sends_two_statements(profile_run: Any) -> None:
    observation = LifecycleObservation()
    db = _db(profile_run, observation)

    mark = observation.database_calls
    db.transact(_orders_with_items)

    assert _written(observation, mark) == [("insert into", "wo_order"), ("insert into", "wo_item")]
    assert _rows(profile_run, "select id, order_id from px.wo_item order by id") == [
        (10, 1),
        (20, 2),
    ]


def test_a_loop_over_a_dependent_shared_key_pair_sends_two_statements(profile_run: Any) -> None:
    observation = LifecycleObservation()
    db = _db(profile_run, observation)

    def register(tx: TxnContext) -> None:
        for person_id in (1, 2):
            tx.insert(Person(id=person_id, name="ada"))
            tx.insert(Profile(id=person_id, bio="first"))

    mark = observation.database_calls
    db.transact(register)

    assert _written(observation, mark) == [
        ("insert into", "wo_person"),
        ("insert into", "wo_profile"),
    ]
    assert _rows(profile_run, "select id from px.wo_profile order by id") == [(1,), (2,)]


def test_an_insertion_authorized_current_item_follows_the_item_it_names(
    profile_run: Any,
) -> None:
    observation = LifecycleObservation()
    db = _db(profile_run, observation)

    def open_order(tx: TxnContext) -> None:
        order = tx.insert(Order(id=1, label="open", current_item_id=None))
        tx.insert(Item(id=10, order_id=1, sku="a"))
        tx.amend(order.edit(current_item_id=10))

    mark = observation.database_calls
    db.transact(open_order)

    assert _written(observation, mark) == [
        ("insert into", "wo_order"),
        ("insert into", "wo_item"),
        ("update", "wo_order"),
    ]
    assert _rows(profile_run, "select id, current_item_id from px.wo_order") == [(1, 10)]
    assert _rows(profile_run, "select id, order_id from px.wo_item") == [(10, 1)]


def test_a_further_edit_joins_the_insertion_authorized_update_kept_apart_from_its_insert(
    profile_run: Any,
) -> None:
    observation = LifecycleObservation()
    db = _db(profile_run, observation)

    def open_order(tx: TxnContext) -> None:
        order = tx.insert(Order(id=1, label="open", current_item_id=None))
        tx.insert(Item(id=10, order_id=1, sku="a"))
        tx.amend(order.edit(current_item_id=10))
        tx.amend(order.edit(label="closed"))

    mark = observation.database_calls
    db.transact(open_order)

    assert _written(observation, mark) == [
        ("insert into", "wo_order"),
        ("insert into", "wo_item"),
        ("update", "wo_order"),
    ]
    assert _rows(profile_run, "select id, label, current_item_id from px.wo_order") == [
        (1, "closed", 10)
    ]


@pytest.mark.parametrize(
    "moved", [False, True], ids=["insertion-alone", "after-an-edit-kept-apart"]
)
def test_deleting_an_insertion_a_later_write_follows_keeps_both_and_commits(
    profile_run: Any, moved: bool
) -> None:
    db = _db(profile_run)
    db.transact(
        lambda tx: [
            tx.insert(Order(id=1, label="open", current_item_id=None)),
            tx.insert(Item(id=10, order_id=1, sku="a")),
        ]
    )

    def replace_current_item(tx: TxnContext) -> None:
        order = tx.find(Order.where(Order.id == 1)).result()
        stored = tx.find(Item.where(Item.id == 10)).result()
        interim = tx.insert(Item(id=20, order_id=1, sku="b"))
        tx.amend(order.edit(current_item_id=20))
        tx.delete(stored)
        tx.insert(Item(id=30, order_id=1, sku="c"))
        tx.amend(order.edit(current_item_id=30))
        if moved:
            tx.insert(Order(id=2, label="spare", current_item_id=None))
            tx.amend(interim.edit(order_id=2))
        tx.delete(interim)

    db.transact(replace_current_item)

    assert _rows(profile_run, "select id, current_item_id from px.wo_order order by id") == [
        (1, 30),
        *([(2, None)] if moved else []),
    ]
    assert _rows(profile_run, "select id from px.wo_item") == [(30,)]
