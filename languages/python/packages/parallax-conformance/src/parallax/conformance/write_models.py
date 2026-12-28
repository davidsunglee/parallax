import datetime as dt
from decimal import Decimal

from parallax.core import (
    TABLE_PER_CONCRETE_SUBTYPE,
    AbstractRoot,
    AbstractSubtype,
    Attr,
    Bitemporal,
    ConcreteSubtype,
    DomainModel,
    Entity,
    Int32,
    TablePerHierarchy,
    TxTemporal,
    ValueObject,
    attr,
    index,
)

_NS = "parallax.compatibility"

__all__ = [
    "AUTHORED_INDEX_MODEL",
    "BUFFERED_SEQUENCE_MODEL",
    "COLLECTION_LIFECYCLE_MODEL",
    "EVENT_MODEL",
    "INSTRUMENT_MODEL",
    "LAYOUT_TWIN_MODEL",
    "UNCHANGED_MILESTONE_MODEL",
    "Assignment",
    "Bond",
    "Event",
    "Handle",
    "Instrument",
    "KeptLog",
    "KeptSpan",
    "LayoutTwinItem",
    "Memo",
    "SequenceAccount",
    "SequenceSpan",
    "SequenceTag",
    "Stock",
    "TagAsset",
    "TagDesk",
    "TagDevice",
    "TagDrill",
    "TagKit",
    "TagLedger",
    "TagLog",
    "TagPhone",
    "TagRoute",
    "TagSaw",
    "TagSpan",
]


class Memo(ValueObject):
    note: Attr[str | None]


class SequenceSpan(Bitemporal, table="sequence_span", namespace=_NS):
    id: Attr[int] = attr(primary_key=True)
    amount: Attr[int]
    label: Attr[str] = attr(max_length=16)
    memo: Attr[Memo | None]


class SequenceAccount(Entity, table="sequence_account", namespace=_NS):
    id: Attr[int] = attr(primary_key=True)
    balance: Attr[int]
    version: Attr[int] = attr(type=Int32, optimistic_locking=True)
    memo: Attr[Memo | None]


class SequenceTag(Entity, table="sequence_tag", namespace=_NS):
    id: Attr[int] = attr(primary_key=True)
    quantity: Attr[int]
    label: Attr[str] = attr(max_length=16)


BUFFERED_SEQUENCE_MODEL = DomainModel(SequenceSpan, SequenceAccount, SequenceTag)


class KeptSpan(Bitemporal, table="kept_span", namespace=_NS):
    id: Attr[int] = attr(primary_key=True)
    amount: Attr[int]
    label: Attr[str] = attr(max_length=16)
    memo: Attr[Memo | None]


class KeptLog(TxTemporal, table="kept_log", namespace=_NS):
    id: Attr[int] = attr(primary_key=True)
    amount: Attr[int]
    memo: Attr[Memo | None]


UNCHANGED_MILESTONE_MODEL = DomainModel(KeptSpan, KeptLog)


class TagRoute(ValueObject):
    stops: Attr[tuple[str, ...]]


class TagLedger(Entity, table="tag_ledger", namespace=_NS):
    id: Attr[int] = attr(primary_key=True)
    label: Attr[str] = attr(max_length=16)
    tags: Attr[tuple[str, ...]]
    version: Attr[int] = attr(type=Int32, optimistic_locking=True)
    route: Attr[TagRoute | None]


class TagLog(TxTemporal, table="tag_log", namespace=_NS):
    id: Attr[int] = attr(primary_key=True)
    tags: Attr[tuple[str, ...]]


class TagSpan(Bitemporal, table="tag_span", namespace=_NS):
    id: Attr[int] = attr(primary_key=True)
    amount: Attr[int]
    marks: Attr[tuple[int, ...]] = attr(type=Int32)


class TagAsset(
    Entity,
    table="tag_asset",
    namespace=_NS,
    inheritance=AbstractRoot(TablePerHierarchy(tag_column="kind")),
):
    id: Attr[int] = attr(primary_key=True)
    tags: Attr[tuple[str, ...]]


class TagDevice(TagAsset, namespace=_NS, inheritance=AbstractSubtype):
    ports: Attr[tuple[int, ...]] = attr(type=Int32)


class TagPhone(TagDevice, namespace=_NS, inheritance=ConcreteSubtype(tag_value="phone")):
    numbers: Attr[tuple[str, ...]]
    codes: Attr[tuple[bytes, ...]]


class TagDesk(TagAsset, namespace=_NS, inheritance=ConcreteSubtype(tag_value="desk")):
    legs: Attr[tuple[str, ...]]


class TagKit(Entity, namespace=_NS, inheritance=AbstractRoot(TABLE_PER_CONCRETE_SUBTYPE)):
    id: Attr[int] = attr(primary_key=True)
    tags: Attr[tuple[str, ...]]


class TagDrill(TagKit, table="tag_drill", namespace=_NS, inheritance=ConcreteSubtype):
    bits: Attr[tuple[int, ...]] = attr(type=Int32)


class TagSaw(TagKit, table="tag_saw", namespace=_NS, inheritance=ConcreteSubtype):
    blades: Attr[tuple[str, ...]]


COLLECTION_LIFECYCLE_MODEL = DomainModel(
    TagLedger,
    TagLog,
    TagSpan,
    TagAsset,
    TagDevice,
    TagPhone,
    TagDesk,
    TagKit,
    TagDrill,
    TagSaw,
)


class LayoutTwinItem(Entity, table="storage_layout_transparency", namespace=_NS):
    id: Attr[int] = attr(primary_key=True)
    label: Attr[str] = attr(max_length=64)
    rank: Attr[int] = attr(type=Int32)


LAYOUT_TWIN_MODEL = DomainModel(LayoutTwinItem)


class Instrument(
    Bitemporal,
    table="instrument",
    namespace=_NS,
    inheritance=AbstractRoot(TablePerHierarchy(tag_column="kind")),
):
    id: Attr[int] = attr(primary_key=True)
    price: Attr[Decimal] = attr(precision=18, scale=2)


class Bond(Instrument, namespace=_NS, inheritance=ConcreteSubtype(tag_value="bond")):
    coupon: Attr[Decimal | None] = attr(precision=18, scale=2)


class Stock(Instrument, namespace=_NS, inheritance=ConcreteSubtype(tag_value="stock")):
    ticker: Attr[str | None] = attr(max_length=8)


INSTRUMENT_MODEL = DomainModel(Instrument, Bond, Stock)


class Handle(
    TxTemporal,
    table="handle",
    namespace=_NS,
    indices=(index("handle_code", "code", unique=True), index("handle_label", "label")),
):
    id: Attr[int] = attr(primary_key=True)
    code: Attr[str] = attr(max_length=32)
    label: Attr[str] = attr(max_length=64)


class Assignment(
    Bitemporal,
    table="assignment",
    namespace=_NS,
    indices=(index("assignment_code", "code", unique=True), index("assignment_label", "label")),
):
    id: Attr[int] = attr(primary_key=True)
    code: Attr[str] = attr(max_length=32)
    label: Attr[str] = attr(max_length=64)
    rate: Attr[int]


AUTHORED_INDEX_MODEL = DomainModel(Handle, Assignment)


class Event(Entity, table="event", namespace=_NS):
    id: Attr[int] = attr(primary_key=True)
    occurred_at: Attr[dt.datetime]


EVENT_MODEL = DomainModel(Event)
