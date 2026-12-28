import datetime as dt
import uuid
from decimal import Decimal

from parallax.core import (
    Attr,
    Document,
    DomainModel,
    Entity,
    Float32,
    Int32,
    ValueObject,
    attr,
)

_NS = "parallax.compatibility"

__all__ = [
    "DOCUMENT_CODEC_MODEL",
    "SCALAR_COLLECTION_COLUMNS_MODEL",
    "SCALAR_COLLECTION_DOCUMENT_MODEL",
    "WRITABLE_SCALARS_MODEL",
    "CollectionTwinDetail",
    "CollectionTwinNote",
    "CollectionTwinPart",
    "ColumnsCollectionTwinItem",
    "DocumentCollectionTwinItem",
    "Sample",
    "SampleEntry",
    "SampleOrigin",
    "SampleProfile",
    "WritableScalar",
]


class WritableScalar(
    Entity,
    table="writable_scalars",
    namespace=_NS,
):
    """Mirror of ``models/writable-scalars.yaml``."""

    id: Attr[int] = attr(primary_key=True)
    f32: Attr[float | None] = attr(type=Float32)
    f64: Attr[float | None]
    payload: Attr[bytes | None]
    local_time: Attr[dt.time | None]
    external_id: Attr[uuid.UUID | None]
    amount: Attr[Decimal | None] = attr(precision=18, scale=4)
    label: Attr[str | None] = attr(max_length=8)


WRITABLE_SCALARS_MODEL = DomainModel(WritableScalar)


class SampleOrigin(ValueObject):
    city: Attr[str | None]
    since: Attr[dt.date | None]


class SampleEntry(ValueObject):
    kind: Attr[str | None]
    active: Attr[bool | None]
    price: Attr[Decimal | None] = attr(precision=12, scale=2)
    issued: Attr[dt.date | None]


class SampleProfile(ValueObject):
    """One leaf of every declarable neutral type, plus a nested ``one`` and a
    nested ``many`` occurrence."""

    flag: Attr[bool | None]
    small: Attr[int | None] = attr(type=Int32)
    big: Attr[int | None]
    ratio: Attr[float | None] = attr(type=Float32)
    measure: Attr[float | None]
    text: Attr[str | None]
    amount: Attr[Decimal | None] = attr(precision=12, scale=2)
    blob: Attr[bytes | None]
    day: Attr[dt.date | None]
    clock: Attr[dt.time | None]
    instant: Attr[dt.datetime | None]
    token: Attr[uuid.UUID | None]
    origin: Attr[SampleOrigin | None]
    entries: Attr[tuple[SampleEntry, ...]]


class Sample(
    Entity,
    table="sample",
    namespace=_NS,
):
    """Mirror of ``models/document-codec.yaml``: the only corpus model whose Value
    Object reaches every row of the portable leaf encoding table, so it is also the
    only one that proves a `Decimal`, `bytes`, `time`, `timestamp`, or `uuid` leaf is
    declarable INSIDE an occurrence rather than only as an Entity Attribute."""

    id: Attr[int] = attr(primary_key=True)
    label: Attr[str] = attr(max_length=64)
    profile: Attr[SampleProfile | None]


DOCUMENT_CODEC_MODEL = DomainModel(Sample)


class CollectionTwinDetail(ValueObject):
    labels: Attr[tuple[str, ...]]


class CollectionTwinNote(ValueObject):
    words: Attr[tuple[str, ...]]


class CollectionTwinPart(ValueObject):
    sku: Attr[str]
    marks: Attr[tuple[int, ...]] = attr(type=Int32)
    note: Attr[CollectionTwinNote | None]


class ColumnsCollectionTwinItem(
    Entity, name="CollectionTwinItem", table="collection_twin", namespace=_NS
):
    id: Attr[int] = attr(primary_key=True)
    flags: Attr[tuple[bool, ...]]
    smalls: Attr[tuple[int, ...]] = attr(type=Int32)
    counts: Attr[tuple[int, ...]]
    ratios: Attr[tuple[float, ...]] = attr(type=Float32)
    scores: Attr[tuple[float, ...]]
    amounts: Attr[tuple[Decimal, ...]] = attr(precision=12, scale=2)
    tags: Attr[tuple[str, ...]]
    blobs: Attr[tuple[bytes, ...]]
    days: Attr[tuple[dt.date, ...]]
    clocks: Attr[tuple[dt.time, ...]]
    instants: Attr[tuple[dt.datetime, ...]]
    tokens: Attr[tuple[uuid.UUID, ...]]
    detail: Attr[CollectionTwinDetail | None]
    parts: Attr[tuple[CollectionTwinPart, ...]]


class DocumentCollectionTwinItem(
    Entity,
    name="CollectionTwinItem",
    table="collection_twin",
    namespace=_NS,
    layout=Document,
):
    id: Attr[int] = attr(primary_key=True)
    flags: Attr[tuple[bool, ...]]
    smalls: Attr[tuple[int, ...]] = attr(type=Int32)
    counts: Attr[tuple[int, ...]]
    ratios: Attr[tuple[float, ...]] = attr(type=Float32)
    scores: Attr[tuple[float, ...]]
    amounts: Attr[tuple[Decimal, ...]] = attr(precision=12, scale=2)
    tags: Attr[tuple[str, ...]]
    blobs: Attr[tuple[bytes, ...]]
    days: Attr[tuple[dt.date, ...]]
    clocks: Attr[tuple[dt.time, ...]]
    instants: Attr[tuple[dt.datetime, ...]]
    tokens: Attr[tuple[uuid.UUID, ...]]
    detail: Attr[CollectionTwinDetail | None]
    parts: Attr[tuple[CollectionTwinPart, ...]]


SCALAR_COLLECTION_COLUMNS_MODEL = DomainModel(ColumnsCollectionTwinItem)


SCALAR_COLLECTION_DOCUMENT_MODEL = DomainModel(DocumentCollectionTwinItem)
