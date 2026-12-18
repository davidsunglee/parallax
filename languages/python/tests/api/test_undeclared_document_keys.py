"""Keys a stored Value Object document holds beyond its declared members survive
every temporal successor that carries the occurrence, against real Postgres
(`m-value-object`).

Each row's address holds an undeclared key at its top, inside its nested
`geo`, and inside an element of its `phones`, under both storage layouts. An
amendment of another member splits the row's range, reaches a rectangle the
caller never read, writes two rows in one statement, and writes one row twice
in one transaction; every successor keeps the stored address. Assigning the
address whole replaces it with what the caller stated, including in a row a
source later splits from the revised one without reading it again.
"""

from __future__ import annotations

import datetime as dt
import json
from typing import Any, Literal

import pytest

from parallax.conformance.scripted_clock import ScriptedClock
from parallax.core import (
    AbstractRoot,
    Attr,
    Bitemporal,
    ConcreteSubtype,
    Document,
    DomainModel,
    TablePerHierarchy,
    ValueObject,
    attr,
)
from parallax.core.internal.entity._model import model_of
from parallax.snapshot import ScopedDatabase, TxnContext, connect
from tests._support.bindings import TEST_BINDING
from tests._support.root_ownership import own_root

_NAMESPACE = "temporal.undeclared"


class Geo(ValueObject):
    country: Attr[str | None]


class Phone(ValueObject):
    number: Attr[str]


class Address(ValueObject):
    street: Attr[str | None]
    geo: Attr[Geo | None]
    phones: Attr[tuple[Phone, ...]]


class ColumnsSite(Bitemporal, table="und_columns_site", namespace=_NAMESPACE):
    id: Attr[int] = attr(primary_key=True)
    amount: Attr[int]
    address: Attr[Address | None]


class DocumentSite(Bitemporal, table="und_document_site", namespace=_NAMESPACE, layout=Document()):
    id: Attr[int] = attr(primary_key=True)
    amount: Attr[int]
    address: Attr[Address | None]


class ColumnsDepot(Bitemporal, table="und_columns_depot", namespace=_NAMESPACE):
    id: Attr[int] = attr(primary_key=True)
    amount: Attr[int]
    address: Attr[Address | None]
    billing: Attr[Address | None]


class Mooring(
    Bitemporal,
    table="und_mooring",
    namespace=_NAMESPACE,
    inheritance=AbstractRoot(TablePerHierarchy("kind")),
):
    id: Attr[int] = attr(primary_key=True)
    amount: Attr[int]


class Pier(Mooring, namespace=_NAMESPACE, inheritance=ConcreteSubtype(tag_value="pier")):
    address: Attr[Address | None]


class Buoy(Mooring, namespace=_NAMESPACE, inheritance=ConcreteSubtype(tag_value="buoy")):
    depth: Attr[int]


_MODEL = DomainModel(ColumnsSite, DocumentSite, ColumnsDepot, Mooring, Pier, Buoy)
_TABLES: dict[type[Any], str] = {
    ColumnsSite: "und_columns_site",
    DocumentSite: "und_document_site",
}
_LAYOUTS = pytest.mark.parametrize(
    "entity", [ColumnsSite, DocumentSite], ids=["columns", "document"]
)

_T0 = dt.datetime(2023, 12, 1, tzinfo=dt.UTC)
_TA = dt.datetime(2024, 1, 10, tzinfo=dt.UTC)
_TB = dt.datetime(2024, 1, 20, tzinfo=dt.UTC)
_JAN, _FEB, _MAR, _APR = (dt.datetime(2024, month, 1, tzinfo=dt.UTC) for month in range(1, 5))

_STORED = {
    "street": "1 Quay",
    "dock": "Q-7",
    "geo": {"country": "NO", "region": "Vestland"},
    "phones": [{"number": "555", "extension": "12"}],
}


def _address_column(entity: type[Any]) -> str:
    return "payload->'address'" if entity is DocumentSite else "address"


def _seeded(profile_run: Any, entity: type[Any], *ids: int) -> ScopedDatabase:
    """Each of ``ids`` open from January at amount 100, its stored address
    holding undeclared keys."""
    profile_run.reset(model_of(_MODEL), {}, TEST_BINDING)
    db = own_root(
        connect(
            profile_run.port, _MODEL, clock=ScriptedClock([_T0, _TA, _TB]), binding=TEST_BINDING
        )
    ).using_database_login()

    def seed(tx: TxnContext) -> None:
        for key in ids:
            tx.insert(
                entity(id=key, amount=100, address=Address(street="1 Quay", phones=())),
                valid_from=_JAN,
            )

    db.transact(seed)
    stored = json.dumps(_STORED)
    target = (
        f"payload = jsonb_set(payload, '{{address}}', cast('{stored}' as jsonb))"
        if entity is DocumentSite
        else f"address = cast('{stored}' as jsonb)"
    )
    profile_run.port.execute_write(f"update px.{_TABLES[entity]} set {target}", [])
    return db


def _current(profile_run: Any, entity: type[Any]) -> list[tuple[object, ...]]:
    """Each current row's id, valid-time start, amount and stored address."""
    amount = "payload->'amount'" if entity is DocumentSite else "amount"
    rows = profile_run.port.execute(
        f"select id, from_z, {amount}, {_address_column(entity)} from px.{_TABLES[entity]} "
        "where out_z = 'infinity' order by id, from_z",
        [],
    )
    return [tuple(int(cell) if isinstance(cell, float) else cell for cell in row) for row in rows]


def _find(tx: TxnContext, entity: type[Any], key: int, at: dt.datetime) -> Any:
    return tx.find(entity.where(entity.id == key).as_of(valid_time=at)).result()


@_LAYOUTS
@pytest.mark.parametrize("concurrency", ["optimistic", "locking"])
def test_a_range_split_carries_undeclared_keys_into_every_successor(
    profile_run: Any, entity: type[Any], concurrency: Literal["optimistic", "locking"]
) -> None:
    db = _seeded(profile_run, entity, 1)
    db.transact(
        lambda tx: tx.amend(_find(tx, entity, 1, _FEB).edit(amount=150), until=_MAR),
        concurrency=concurrency,
    )
    assert _current(profile_run, entity) == [
        (1, _JAN, 100, _STORED),
        (1, _FEB, 150, _STORED),
        (1, _MAR, 100, _STORED),
    ]


@_LAYOUTS
def test_a_grouped_amendment_carries_each_rows_undeclared_keys(
    profile_run: Any, entity: type[Any]
) -> None:
    db = _seeded(profile_run, entity, 1, 2)

    def amend_both(tx: TxnContext) -> None:
        for key in (1, 2):
            tx.amend(_find(tx, entity, key, _JAN).edit(amount=150))

    db.transact(amend_both)
    assert _current(profile_run, entity) == [(1, _JAN, 150, _STORED), (2, _JAN, 150, _STORED)]


@_LAYOUTS
def test_a_later_write_of_the_same_row_carries_what_the_earlier_one_kept(
    profile_run: Any, entity: type[Any]
) -> None:
    db = _seeded(profile_run, entity, 1)

    def amend_twice(tx: TxnContext) -> None:
        tx.amend(_find(tx, entity, 1, _JAN).edit(amount=150))
        tx.amend(_find(tx, entity, 1, _APR).edit(amount=175))

    db.transact(amend_twice)
    assert _current(profile_run, entity) == [
        (1, _JAN, 150, _STORED),
        (1, _APR, 175, _STORED),
    ]


@_LAYOUTS
@pytest.mark.parametrize("concurrency", ["optimistic", "locking"])
def test_a_rectangle_the_caller_never_read_carries_its_undeclared_keys(
    profile_run: Any, entity: type[Any], concurrency: Literal["optimistic", "locking"]
) -> None:
    db = _seeded(profile_run, entity, 1)
    db.transact(lambda tx: tx.amend(_find(tx, entity, 1, _MAR).edit(amount=125)))
    db.transact(
        lambda tx: tx.amend(_find(tx, entity, 1, _FEB).edit(amount=150), until=_APR),
        concurrency=concurrency,
    )
    assert _current(profile_run, entity) == [
        (1, _JAN, 100, _STORED),
        (1, _FEB, 150, _STORED),
        (1, _APR, 125, _STORED),
    ]


@_LAYOUTS
def test_assigning_the_occurrence_whole_drops_its_undeclared_keys(
    profile_run: Any, entity: type[Any]
) -> None:
    db = _seeded(profile_run, entity, 1)
    replaced = Address(street="2 Pier", geo=Geo(country="SE"), phones=(Phone(number="777"),))
    db.transact(lambda tx: tx.amend(_find(tx, entity, 1, _JAN).edit(address=replaced)))
    assert _current(profile_run, entity) == [
        (
            1,
            _JAN,
            100,
            {"street": "2 Pier", "geo": {"country": "SE"}, "phones": [{"number": "777"}]},
        )
    ]


_REPLACED = Address(street="2 Pier", phones=())
_STORED_REPLACED: dict[str, object] = {"street": "2 Pier", "phones": []}


def _seeded_depot(profile_run: Any) -> ScopedDatabase:
    """Depot 1 open from January at amount 100, its stored address and billing
    each holding undeclared keys."""
    profile_run.reset(model_of(_MODEL), {}, TEST_BINDING)
    db = own_root(
        connect(
            profile_run.port, _MODEL, clock=ScriptedClock([_T0, _TA, _TB]), binding=TEST_BINDING
        )
    ).using_database_login()
    plain = Address(street="1 Quay", phones=())
    db.transact(
        lambda tx: tx.insert(
            ColumnsDepot(id=1, amount=100, address=plain, billing=plain), valid_from=_JAN
        )
    )
    stored = json.dumps(_STORED)
    profile_run.port.execute_write(
        "update px.und_columns_depot set address = cast(? as jsonb), billing = cast(? as jsonb)",
        [stored, stored],
    )
    return db


def _current_depot(profile_run: Any) -> list[tuple[object, ...]]:
    """Each current row's valid-time start, amount, and stored address and billing."""
    rows = profile_run.port.execute(
        "select from_z, amount, address, billing from px.und_columns_depot "
        "where out_z = 'infinity' order by from_z",
        [],
    )
    return [(row[0], int(row[1]), row[2], row[3]) for row in rows]


def test_a_range_after_an_assignment_stores_the_assigned_occurrence_and_keeps_the_others_keys(
    profile_run: Any,
) -> None:
    db = _seeded_depot(profile_run)

    db.transact(lambda tx: tx.amend(_find(tx, ColumnsDepot, 1, _MAR).edit(amount=125)))

    def assign_then_amend_a_range(tx: TxnContext) -> None:
        tx.amend(_find(tx, ColumnsDepot, 1, _MAR).edit(amount=150))
        tx.amend(_find(tx, ColumnsDepot, 1, _MAR).edit(address=_REPLACED))
        tx.amend(_find(tx, ColumnsDepot, 1, _FEB).edit(amount=175), until=_APR)

    db.transact(assign_then_amend_a_range)
    assert _current_depot(profile_run) == [
        (_JAN, 100, _STORED, _STORED),
        (_FEB, 175, _STORED, _STORED),
        (_MAR, 175, _STORED_REPLACED, _STORED),
        (_APR, 150, _STORED_REPLACED, _STORED),
    ]


def test_a_source_continuing_past_its_assignment_stores_the_assigned_occurrence(
    profile_run: Any,
) -> None:
    # The source reaches the row its assignment revised without reading it
    # again, so splitting that row stores what the assignment stated, while
    # billing keeps its undeclared keys.
    db = _seeded_depot(profile_run)

    def flush(tx: TxnContext) -> None:
        tx.find(ColumnsDepot.where(ColumnsDepot.id == 2).as_of(valid_time=_JAN))

    def assign_then_amend_a_range(tx: TxnContext) -> None:
        source = _find(tx, ColumnsDepot, 1, _MAR)
        tx.amend(source.edit(amount=150))
        flush(tx)
        tx.amend(source.edit(address=_REPLACED))
        flush(tx)
        tx.amend(source.edit(amount=175), until=_APR)

    db.transact(assign_then_amend_a_range)
    assert _current_depot(profile_run) == [
        (_JAN, 100, _STORED, _STORED),
        (_MAR, 175, _STORED_REPLACED, _STORED),
        (_APR, 150, _STORED_REPLACED, _STORED),
    ]


def test_a_family_read_carries_the_undeclared_keys_of_the_concrete_it_amends(
    profile_run: Any,
) -> None:
    profile_run.reset(model_of(_MODEL), {}, TEST_BINDING)
    db = own_root(
        connect(
            profile_run.port, _MODEL, clock=ScriptedClock([_T0, _TA, _TB]), binding=TEST_BINDING
        )
    ).using_database_login()

    def seed(tx: TxnContext) -> None:
        tx.insert(
            Pier(id=1, amount=100, address=Address(street="1 Quay", phones=())), valid_from=_JAN
        )
        tx.insert(Buoy(id=2, amount=100, depth=9), valid_from=_JAN)

    db.transact(seed)
    profile_run.port.execute_write(
        "update px.und_mooring set address = cast(? as jsonb) where id = 1", [json.dumps(_STORED)]
    )

    def amend_the_pier(tx: TxnContext) -> None:
        moorings = tx.find(Mooring.where(Mooring.all).as_of(valid_time=_FEB)).results()
        (pier,) = (mooring for mooring in moorings if isinstance(mooring, Pier))
        tx.amend(pier.edit(amount=150))

    db.transact(amend_the_pier)
    rows = profile_run.port.execute(
        "select from_z, amount, address from px.und_mooring "
        "where id = 1 and out_z = 'infinity' order by from_z",
        [],
    )
    assert [(row[0], int(row[1]), row[2]) for row in rows] == [
        (_JAN, 100, _STORED),
        (_FEB, 150, _STORED),
    ]
