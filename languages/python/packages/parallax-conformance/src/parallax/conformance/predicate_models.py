# ruff: noqa: UP037 - Relationship targets remain strings until model formation.

import datetime as dt
import uuid
from decimal import Decimal

from parallax.core import (
    MANY_TO_ONE,
    READ_ONLY,
    Attr,
    Document,
    DomainModel,
    Entity,
    Float32,
    Int32,
    Rel,
    ValueObject,
    attr,
    rel,
)

_NS = "parallax.compatibility"

__all__ = [
    "PREDICATE_COLLECTIONS_MODEL",
    "STREAM_COORDINATES_MODEL",
    "Basket",
    "BasketMeta",
    "Owner",
    "Parcel",
    "Shipment",
    "StreamCoordinate",
]


class Parcel(ValueObject):
    sku: Attr[str]
    qty: Attr[int] = attr(type=Int32)
    notes: Attr[tuple[str, ...]]


class BasketMeta(ValueObject):
    labels: Attr[tuple[str, ...]]


class Basket(Entity, table="basket", namespace=_NS):
    id: Attr[int] = attr(primary_key=True)
    label: Attr[str] = attr(max_length=32)
    owner_id: Attr[int | None]
    tags: Attr[tuple[str, ...]]
    scores: Attr[tuple[int, ...]]
    prices: Attr[tuple[Decimal, ...]] = attr(precision=8, scale=2)
    flags: Attr[tuple[bool, ...]]
    parcels: Attr[tuple[Parcel, ...]]
    basket_meta: Attr[BasketMeta | None] = attr(name="meta", column="meta")
    owner: Rel["Owner | None"] = rel(cardinality=MANY_TO_ONE, join=("owner_id", "id"))


class Owner(Entity, table="basket_owner", namespace=_NS):
    id: Attr[int] = attr(primary_key=True)
    name: Attr[str] = attr(max_length=32)
    active: Attr[bool | None]
    manager_id: Attr[int | None]
    tags: Attr[tuple[str, ...]]
    manager: Rel["Owner | None"] = rel(cardinality=MANY_TO_ONE, join=("manager_id", "id"))
    baskets: Rel[tuple[Basket, ...]] = rel(reverse_of="owner")


class Shipment(Entity, table="basket_shipment", namespace=_NS):
    id: Attr[int] = attr(primary_key=True)
    basket_id: Attr[int | None]
    basket: Rel[Basket | None] = rel(cardinality=MANY_TO_ONE, join=("basket_id", "id"))


PREDICATE_COLLECTIONS_MODEL = DomainModel(Basket, Owner, Shipment)


class StreamCoordinate(
    Entity,
    table="stream_coordinate",
    namespace=_NS,
    persistence=READ_ONLY,
    layout=Document(column="coordinates"),
):
    id: Attr[int] = attr(primary_key=True)
    day: Attr[dt.date]
    clock: Attr[dt.time]
    amount: Attr[Decimal] = attr(precision=12, scale=2)
    payload: Attr[bytes]
    token: Attr[uuid.UUID]
    instant: Attr[dt.datetime]
    f32: Attr[float] = attr(type=Float32)
    f64: Attr[float]


STREAM_COORDINATES_MODEL = DomainModel(StreamCoordinate)
