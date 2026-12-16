"""Writes of one object kept separate settle in stages of one flush."""

from __future__ import annotations

from typing import Any

import pytest

from parallax.conformance._lifecycle_observation import LifecycleObservation
from parallax.core import Attr, DomainModel, Entity, Int32, attr, index
from parallax.core.internal.base import UsageError
from parallax.core.internal.entity._model import model_of
from parallax.snapshot import ScopedDatabase, TxnContext, connect
from tests._support.bindings import TEST_BINDING
from tests._support.root_ownership import own_root

_MAXIMUM = 2**31 - 1


class Product(
    Entity,
    table="fs_product",
    namespace="flush.stages",
    indices=(index("fs_product_sku", "sku", unique=True),),
):
    id: Attr[int] = attr(primary_key=True)
    sku: Attr[str] = attr(max_length=8)
    version: Attr[int] = attr(type=Int32, optimistic_locking=True)


_MODEL = DomainModel(Product)


def _db(profile_run: Any, observation: LifecycleObservation) -> ScopedDatabase:
    """Product 1 one advance short of its version's maximum, and product 2."""
    profile_run.reset(model_of(_MODEL), {}, TEST_BINDING)
    db = own_root(
        connect(
            profile_run.port,
            _MODEL,
            binding=TEST_BINDING,
            lifecycle_provider=observation.provider,
        )
    ).using_database_login()
    db.transact(lambda tx: [tx.insert(Product(id=1, sku="A")), tx.insert(Product(id=2, sku="B"))])
    profile_run.port.execute("update px.fs_product set version = ? where id = 1", [_MAXIMUM - 1])
    return db


def _stored(profile_run: Any) -> list[tuple[object, ...]]:
    return [
        tuple(row)
        for row in profile_run.port.execute(
            "select id, sku, version from px.fs_product order by id", []
        )
    ]


def test_a_later_stage_exhausting_a_version_dooms_the_attempt(profile_run: Any) -> None:
    observation = LifecycleObservation()
    db = _db(profile_run, observation)
    refusals: list[UsageError] = []
    sent: list[tuple[str, tuple[object, ...]]] = []

    def swap(tx: TxnContext) -> None:
        # Product 2 takes the sku product 1 releases, and product 1 then the one
        # product 2 releases, so product 1's updates settle in separate stages.
        first, second = tx.find(Product.where(Product.id < 3).order_by(Product.id.asc())).results()
        tx.amend(first.edit(sku="S"))
        tx.amend(second.edit(sku="A"))
        tx.amend(first.edit(sku="B"))
        mark = observation.database_calls
        try:
            tx.find(Product.where(Product.id == 3)).results()
        except UsageError as refusal:
            refusals.append(refusal)
        sent.extend(
            (statement.sql, statement.binds) for statement in observation.since(mark, "write")
        )

    with pytest.raises(UsageError) as doomed:
        db.transact(swap)

    (refusal,) = refusals
    assert refusal.code == "version-exhausted"
    assert doomed.value.code == "transaction-rollback-only"
    assert doomed.value.__cause__ is refusal
    update = "update px.fs_product set sku = ?, version = ? where id = ? and version = ?"
    assert sent == [
        (update, ("S", _MAXIMUM, 1, _MAXIMUM - 1)),
        (update, ("A", 2, 2, 1)),
    ]
    assert _stored(profile_run) == [(1, "A", _MAXIMUM - 1), (2, "B", 1)]
