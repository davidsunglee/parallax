# ruff: noqa: UP037 - Relationship targets remain strings until model formation.

import datetime as dt
from decimal import Decimal

from parallax.core import (
    ONE_TO_MANY,
    TABLE_PER_CONCRETE_SUBTYPE,
    AbstractRoot,
    Attr,
    Bitemporal,
    ConcreteSubtype,
    Document,
    DomainModel,
    Entity,
    Int32,
    Rel,
    TablePerHierarchy,
    TxTemporal,
    ValueObject,
    attr,
    index,
    rel,
)

_NS = "parallax.compatibility"

__all__ = [
    "DOCUMENT_LAYOUT_MODEL",
    "Beacon",
    "Charter",
    "CharterTerms",
    "DocumentBook",
    "DocumentCardPayment",
    "DocumentCashPayment",
    "DocumentFilm",
    "DocumentPayment",
    "DocumentPublication",
    "Ledger",
    "LedgerDetails",
    "Mooring",
    "Traveler",
    "TravelerAddress",
    "TravelerGeo",
    "TravelerTag",
    "Trip",
    "Voyage",
    "VoyageLeg",
    "VoyageManifest",
]


class TravelerGeo(ValueObject):
    country: Attr[str | None]


class TravelerAddress(ValueObject):
    city: Attr[str | None]
    geo: Attr[TravelerGeo | None]


class TravelerTag(ValueObject):
    label: Attr[str | None]


class Traveler(
    Entity,
    table="traveler",
    namespace=_NS,
    layout=Document(),
):
    """Mirror of ``models/document-layout.yaml``'s document-mapped Entity.

    The only mirrored class whose header selects a layout, so it is the only one
    proving the whole Relational Document Layout path from the class frontend: the
    header keyword resolves the Structured Column's default name, the descriptor
    re-exports it at ``layout.document.column``, and the accepted Metamodel it forms
    equals the one the YAML forms. Nothing else about the declaration changes — every
    member is spelled exactly as a `Columns` mirror spells it, which is the property
    the layout exists to preserve.
    """

    id: Attr[int] = attr(primary_key=True)
    display_name: Attr[str | None] = attr(max_length=64)
    score: Attr[int | None]
    joined_on: Attr[dt.date | None]
    note: Attr[str | None] = attr(max_length=64)
    address: Attr[TravelerAddress | None]
    tags: Attr[tuple[TravelerTag, ...]]
    trips: Rel[tuple["Trip", ...]] = rel(
        cardinality=ONE_TO_MANY, join=("id", "traveler_id"), order_by=("id",)
    )


class Trip(
    Entity,
    table="trip",
    namespace=_NS,
    layout=Document(),
    indices=(index("trip_traveler_id", "traveler_id"),),
):
    """Mirror of ``models/document-layout.yaml``'s join side: `traveler_id` is a
    Relationship Join endpoint, so the layout keeps it in a Column of its own while
    `destination` and `nights` are document-resident."""

    id: Attr[int] = attr(primary_key=True)
    traveler_id: Attr[int]
    destination: Attr[str | None] = attr(max_length=64)
    nights: Attr[int | None] = attr(type=Int32)
    traveler: Rel[Traveler | None] = rel(reverse_of="trips")


class LedgerDetails(ValueObject):
    code: Attr[str | None]


class Ledger(
    Entity,
    table="ledger",
    namespace=_NS,
    layout=Document(),
):
    """Mirror of ``models/document-layout.yaml``'s versioned Entity: `version`
    carries the explicit optimistic lock, which the layout keeps direct, while the
    members its gated UPDATE assigns live in the document."""

    id: Attr[int] = attr(primary_key=True)
    version: Attr[int] = attr(type=Int32, optimistic_locking=True)
    label: Attr[str | None] = attr(max_length=64)
    balance: Attr[Decimal | None] = attr(precision=18, scale=2)
    details: Attr[LedgerDetails | None]


class Beacon(
    Entity,
    table="beacon",
    namespace=_NS,
    layout=Document(),
):
    """Mirror of ``models/document-layout.yaml``'s member-free document Entity: it
    declares the layout and only its primary key, which the layout keeps direct."""

    id: Attr[int] = attr(primary_key=True)


class VoyageManifest(ValueObject):
    cargo: Attr[str | None]


class VoyageLeg(ValueObject):
    port: Attr[str | None]


class Voyage(
    TxTemporal,
    table="voyage",
    namespace=_NS,
    layout=Document(),
):
    """Mirror of ``models/document-layout.yaml``'s Transaction-Time-Only Entity: the
    framework-supplied axis bounds are designated Attributes, which the layout keeps
    direct, while every domain member rides the Structured Column a chained
    successor patches."""

    id: Attr[int] = attr(primary_key=True)
    title: Attr[str | None] = attr(max_length=64)
    crew: Attr[int | None] = attr(type=Int32)
    manifest: Attr[VoyageManifest | None]
    legs: Attr[tuple[VoyageLeg, ...]]


class CharterTerms(ValueObject):
    clause: Attr[str | None]


class Charter(
    Bitemporal,
    table="charter",
    namespace=_NS,
    layout=Document(),
):
    """Mirror of ``models/document-layout.yaml``'s Bitemporal Entity: all four axis
    bounds stay direct and each rectangle a split chains carries a whole
    document."""

    id: Attr[int] = attr(primary_key=True)
    route: Attr[str | None] = attr(max_length=64)
    terms: Attr[CharterTerms | None]


class Mooring(
    Bitemporal,
    table="mooring",
    namespace=_NS,
    layout=Document(),
):
    """Mirror of ``models/document-layout.yaml``'s member-free Bitemporal Entity: it
    declares the layout, and its primary key and four axis bounds are all the layout
    keeps direct, so nothing it declares lives inside its Structured Column."""

    id: Attr[int] = attr(primary_key=True)


class DocumentPayment(
    Entity,
    name="Payment",
    table="payment_document",
    namespace=_NS,
    layout=Document(),
    inheritance=AbstractRoot(TablePerHierarchy(tag_column="kind")),
):
    id: Attr[int] = attr(primary_key=True)


class DocumentCardPayment(
    DocumentPayment,
    name="CardPayment",
    namespace=_NS,
    inheritance=ConcreteSubtype(tag_value="card"),
):
    detail: Attr[str] = attr(max_length=64)
    authorization_code: Attr[str] = attr(max_length=32)


class DocumentCashPayment(
    DocumentPayment,
    name="CashPayment",
    namespace=_NS,
    inheritance=ConcreteSubtype(tag_value="cash"),
):
    detail: Attr[Decimal] = attr(precision=18, scale=2)


class DocumentPublication(
    Entity,
    name="Publication",
    namespace=_NS,
    layout=Document(),
    inheritance=AbstractRoot(TABLE_PER_CONCRETE_SUBTYPE),
):
    id: Attr[int] = attr(primary_key=True)
    title: Attr[str] = attr(max_length=64)


class DocumentBook(
    DocumentPublication,
    name="Book",
    table="publication_book",
    namespace=_NS,
    inheritance=ConcreteSubtype(),
):
    detail: Attr[str] = attr(max_length=32)
    pages: Attr[int] = attr(type=Int32)


class DocumentFilm(
    DocumentPublication,
    name="Film",
    table="publication_film",
    namespace=_NS,
    inheritance=ConcreteSubtype(),
):
    detail: Attr[int] = attr(type=Int32)
    minutes: Attr[int] = attr(type=Int32)


DOCUMENT_LAYOUT_MODEL = DomainModel(
    Traveler,
    Trip,
    Ledger,
    Beacon,
    Voyage,
    Charter,
    Mooring,
    DocumentPayment,
    DocumentCardPayment,
    DocumentCashPayment,
    DocumentPublication,
    DocumentBook,
    DocumentFilm,
)
