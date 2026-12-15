"""A reinsertion of rows a transaction removed, against a real foreign key."""

from __future__ import annotations

from typing import Any

from parallax.core import MANY_TO_ONE, Attr, DomainModel, Entity, Rel, attr, rel
from parallax.core.internal.base import UsageError
from parallax.core.internal.entity._model import model_of
from parallax.snapshot import ScopedDatabase, TxnContext, connect
from tests._support.bindings import TEST_BINDING
from tests._support.errors import raises_code
from tests._support.root_ownership import own_root

_NAMESPACE = "reinsertion"


class Owner(Entity, table="ri_owner", namespace=_NAMESPACE):
    id: Attr[int] = attr(primary_key=True)
    name: Attr[str] = attr(max_length=16)


class Badge(Entity, table="ri_badge", namespace=_NAMESPACE):
    id: Attr[int] = attr(primary_key=True)
    owner_id: Attr[int]
    code: Attr[str] = attr(max_length=16)
    owner: Rel[Owner] = rel(cardinality=MANY_TO_ONE, join=("owner_id", "id"))


_MODEL = DomainModel(Owner, Badge)


def _db(profile_run: Any) -> ScopedDatabase:
    """Owner 1 with badges 10 and 11, which reference it through a foreign key."""
    profile_run.reset(model_of(_MODEL), {}, TEST_BINDING)
    control = profile_run.control()
    try:
        control.execute_write(
            "alter table px.ri_badge add foreign key (owner_id) references px.ri_owner (id)", []
        )
    finally:
        control.close()
    db = own_root(connect(profile_run.port, _MODEL, binding=TEST_BINDING)).using_database_login()
    db.transact(
        lambda tx: [
            tx.insert(Owner(id=1, name="ada")),
            tx.insert(Badge(id=10, owner_id=1, code="a")),
            tx.insert(Badge(id=11, owner_id=1, code="b")),
        ]
    )
    return db


def _rows(profile_run: Any, sql: str) -> list[tuple[object, ...]]:
    return [tuple(row) for row in profile_run.port.execute(sql, [])]


def test_a_reinsertion_chain_authored_referenced_row_first_is_inserted_in_that_order(
    profile_run: Any,
) -> None:
    db = _db(profile_run)

    def fn(tx: TxnContext) -> None:
        owner = tx.find(Owner.where(Owner.id == 1)).result()
        for badge_id in (10, 11):
            tx.delete(tx.find(Badge.where(Badge.id == badge_id)).result())
        tx.delete(owner)
        tx.insert(Owner(id=1, name="grace"))
        tx.insert(Badge(id=10, owner_id=1, code="c"))

    db.transact(fn)
    assert _rows(profile_run, "select id, name from px.ri_owner") == [(1, "grace")]
    assert _rows(profile_run, "select id, owner_id, code from px.ri_badge") == [(10, 1, "c")]


def test_a_removed_rows_read_value_is_no_insert_of_it(profile_run: Any) -> None:
    db = _db(profile_run)

    def fn(tx: TxnContext) -> None:
        badge = tx.find(Badge.where(Badge.id == 10)).result()
        tx.delete(badge)
        with raises_code(UsageError, "write-value-already-stored"):
            tx.insert(badge.edit(code="c"))

    db.transact(fn)
    assert _rows(profile_run, "select id from px.ri_badge order by id") == [(11,)]
