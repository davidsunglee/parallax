"""Class-backed models whose stored state a real read can reject.

A native Column is accepted exactly as its provider normalized it, so a Page
suite that needs a stored-data issue converts rows of these models instead:
each stores its non-key members inside one Structured Column, ``payload``, which
the document codec classifies. A malformed Bytes spelling there is an
undecodable stored value, and an absent or JSON-null required member a null
one.

Exported names carry no leading underscore: importing an underscored name across
modules is a ``reportPrivateUsage`` error under pyright strict, so privacy is
carried by this MODULE's underscore. Never imported by production code.
"""

from __future__ import annotations

from parallax.conformance.vo_models import Address
from parallax.core import (
    ONE_TO_MANY,
    Attr,
    Document,
    DomainModel,
    Entity,
    Int32,
    Rel,
    attr,
    rel,
)

__all__ = [
    "DOC_ACCOUNT",
    "DOC_ORDERS",
    "DocAccount",
    "DocOrder",
    "DocOrderItem",
]

_NAMESPACE = "parallax.compatibility"


class DocOrder(Entity, table="doc_order", namespace=_NAMESPACE, layout=Document(column="payload")):
    """An order with Bytes payloads and two sibling item relationships over
    one join so a single item row can be reached through two projections."""

    id: Attr[int] = attr(primary_key=True)
    name: Attr[str]
    badge: Attr[bytes | None]
    address: Attr[Address | None]
    items: Rel[tuple[DocOrderItem, ...]] = rel(cardinality=ONE_TO_MANY, join=("id", "order_id"))
    items_by_code: Rel[tuple[DocOrderItem, ...]] = rel(
        cardinality=ONE_TO_MANY, join=("id", "order_id"), order_by=("code",)
    )


class DocOrderItem(
    Entity, table="doc_order_item", namespace=_NAMESPACE, layout=Document(column="payload")
):
    """An item whose required ``code`` is a Bytes member."""

    id: Attr[int] = attr(primary_key=True)
    order_id: Attr[int]
    code: Attr[bytes]
    order: Rel[DocOrder | None] = rel(reverse_of="items")


DOC_ORDERS = DomainModel(DocOrder, DocOrderItem)


class DocAccount(
    Entity, table="doc_account", namespace=_NAMESPACE, layout=Document(column="payload")
):
    """A versioned Entity whose required ``token`` is a Bytes member."""

    id: Attr[int] = attr(primary_key=True)
    token: Attr[bytes]
    version: Attr[int] = attr(type=Int32, optimistic_locking=True)


DOC_ACCOUNT = DomainModel(DocAccount)
