from __future__ import annotations

import datetime as dt
import uuid
from decimal import Decimal
from types import MappingProxyType
from typing import TYPE_CHECKING, Any, Final

from parallax.conformance.document_layout_models import Traveler
from parallax.conformance.edit_models import Note
from parallax.conformance.predicate_models import Basket, Owner, Parcel, StreamCoordinate
from parallax.conformance.read_models import Balance, Collar, TraversalDog
from parallax.conformance.story_models import Order, Position, Wallet
from parallax.conformance.value_type_models import ColumnsCollectionTwinItem, Sample
from parallax.conformance.vo_models import Customer, CustomerPhone
from parallax.conformance.write_models import (
    Assignment,
    LayoutTwinItem,
    SequenceAccount,
    SequenceSpan,
    SequenceTag,
)
from parallax.core import TX_TIME, VALID_TIME

if TYPE_CHECKING:
    from collections.abc import Mapping

    from parallax.core import ObjectQuery

__all__ = ["READS", "WRITES"]


def _day(year: int, month: int, day: int) -> dt.datetime:
    return dt.datetime(year, month, day, tzinfo=dt.UTC)


def _span(key: int, valid_time: dt.datetime) -> ObjectQuery[SequenceSpan, SequenceSpan]:
    return SequenceSpan.where(SequenceSpan.id == key).as_of(valid_time=valid_time)


_ELEVATION = Customer.address.geo.elevation
_LATITUDE = Customer.address.geo.point.lat
_ITEM = ColumnsCollectionTwinItem

READS: Final[Mapping[str, ObjectQuery[Any, Any]]] = MappingProxyType(
    {
        "m-document-codec-005": Sample.where(Sample.profile.ratio > 2.0),
        "m-document-codec-006": Sample.where(Sample.profile.amount > Decimal("9.50")),
        "m-document-codec-008": Sample.where(Sample.profile.day > dt.date(2025, 12, 31)),
        "m-object-query-004": (
            Order.where(Order.all).order_by(Order.sku.asc().nulls_last()).limit(2)
        ),
        "m-predicate-003": Order.where(Order.qty != 20),
        "m-predicate-008": Order.where(Order.price.between(Decimal("20.00"), Decimal("50.75"))),
        "m-predicate-015": Order.where(Order.sku.contains("50%")),
        "m-predicate-017": Order.where(Order.name.contains("A", case_insensitive=True)),
        "m-predicate-019": Order.where(Order.id.not_in([1, 2, 42])),
        "m-predicate-061": Basket.where(Basket.tags.none()),
        "m-predicate-064": Basket.where(Basket.scores.any(Basket.scores.element.between(10, 20))),
        "m-predicate-065": Basket.where(Basket.scores.all(Basket.scores.element > 10)),
        "m-predicate-066": Basket.where(Basket.scores.none(Basket.scores.element > 10)),
        "m-predicate-069": Basket.where(
            Basket.parcels.any(Parcel.notes.none(Parcel.notes.element == "urgent"))
        ),
        "m-predicate-073": Basket.where(Basket.parcels.all(Parcel.qty > 0)),
        "m-predicate-079": Basket.where(Basket.owner.not_exists()),
        "m-predicate-084": Collar.where(~Collar.pet.is_a(TraversalDog)),
        "m-predicate-096": _ITEM.where(
            _ITEM.flags.any(_ITEM.flags.element.is_(True)),
            _ITEM.smalls.any(_ITEM.smalls.element == 3),
            _ITEM.counts.any(_ITEM.counts.element == 9007199254740993),
            _ITEM.ratios.any(_ITEM.ratios.element == 0.0),
            _ITEM.scores.any(_ITEM.scores.element == 2.5),
            _ITEM.amounts.any(_ITEM.amounts.element == Decimal("7.00")),
            _ITEM.tags.any(_ITEM.tags.element == "a"),
            _ITEM.blobs.any(_ITEM.blobs.element == b"\x0a\xff"),
            _ITEM.days.any(_ITEM.days.element == dt.date(2024, 2, 29)),
            _ITEM.clocks.any(_ITEM.clocks.element == dt.time(13, 5, 7, 250)),
            _ITEM.instants.any(
                _ITEM.instants.element == dt.datetime(2024, 6, 1, 10, tzinfo=dt.UTC)
            ),
            _ITEM.tokens.any(
                _ITEM.tokens.element == uuid.UUID("12345678-1234-5678-1234-567812345678")
            ),
        ),
        "m-predicate-098": Customer.where(Customer.address.geo.exists()),
        "m-predicate-099": Customer.where(Customer.address.geo.not_exists()),
        "m-predicate-101": Basket.where(Basket.owner.not_exists(Owner.active.is_(True))),
        "m-predicate-110": Basket.where(
            Basket.owner.name != "Ada",
            (Basket.owner.manager.name == "Bob") | Basket.owner.manager.active.is_null(),
        ),
        "m-predicate-121": Basket.where(
            Basket.owner.tags.all(Basket.owner.tags.element.starts_with("v"))
        ),
        "m-predicate-122": Basket.where(Basket.owner.baskets.all(Basket.label.ends_with("e"))),
        "m-predicate-123": Basket.where(Basket.owner.exists(), Basket.owner.tags.any()),
        "m-snapshot-read-038": StreamCoordinate.where(
            StreamCoordinate.day == dt.date(2026, 1, 15)
        ).order_by(StreamCoordinate.day.asc()),
        "m-temporal-read-006": Balance.where(Balance.all).as_of_range(
            tx_time=(_day(2024, 6, 15), _day(2024, 7, 1))
        ),
        "m-temporal-read-016": Position.where(Position.id == 1)
        .history(TX_TIME)
        .history(VALID_TIME),
        "m-temporal-read-023": Position.where(Position.id == 1).as_of_range(
            tx_time=(_day(2024, 4, 1), _day(2024, 5, 1)),
            valid_time=(_day(2024, 3, 1), _day(2024, 6, 1)),
        ),
        "m-value-object-006": Customer.where(Customer.address.city.in_(["Oslo", "Boston"])),
        "m-value-object-009": Customer.where(_ELEVATION > 8.0),
        "m-value-object-010": Customer.where(_ELEVATION < 8.0),
        "m-value-object-011": Customer.where(_LATITUDE >= 59.9),
        "m-value-object-012": Customer.where(_LATITUDE <= 50.0),
        "m-value-object-014": Customer.where(Customer.address.geo.country.is_not_null()),
        "m-value-object-020": Customer.where(
            Customer.address.phones.none(
                (CustomerPhone.type == "home") & (CustomerPhone.number == "555-9999")
            )
        ),
        "m-value-object-048": Customer.where(_ELEVATION.between(5.0, 12.0)),
        "m-value-object-050": Customer.where(
            Customer.address.phones.any(CustomerPhone.number.between("555-0000", "555-1234"))
        ),
        "m-value-object-053": Customer.where(
            Customer.address.phones.any(
                (CustomerPhone.number == "555-9999") & CustomerPhone.type.not_in(["work"])
            )
        ),
        "m-value-object-054": Customer.where(
            Customer.address.city.like("OSLO", case_insensitive=True)
        ),
        "m-value-object-062": Customer.where(
            Customer.address.phones.any(
                (CustomerPhone.type == "work") & CustomerPhone.number.not_like("555-9999")
            )
        ),
    }
)
"""The Object Query of each read case the Typed read driver runs."""

WRITES: Final[Mapping[str, tuple[ObjectQuery[Any, Any], ...]]] = MappingProxyType(
    {
        "m-concurrency-071": (),
        "m-core-003": (),
        "m-core-006": (),
        "m-document-codec-001": (),
        "m-edit-010": (Note.where(Note.id == 1),),
        "m-inheritance-143": (),
        "m-predicate-write-012": (_ITEM.where(_ITEM.id < 3),),
        "m-predicate-write-052": (
            Wallet.where(Wallet.owner == "Linus"),
            Wallet.where(Wallet.owner == "Lin"),
        ),
        "m-predicate-write-056": (LayoutTwinItem.where(LayoutTwinItem.all),),
        "m-predicate-write-058": (LayoutTwinItem.where(LayoutTwinItem.all),),
        "m-storage-layout-024": (
            Traveler.where(Traveler.id == 40),
            Traveler.where(Traveler.id == 41),
            Traveler.where(Traveler.id == 42),
        ),
        "m-storage-layout-037": (),
        "m-temporal-write-011": (),
        "m-temporal-write-044": (
            _span(2, _day(2024, 4, 1)),
            _span(3, _day(2024, 7, 1)),
        ),
        "m-temporal-write-053": (_span(9, _day(2024, 3, 1)),),
        "m-temporal-write-059": (),
        "m-temporal-write-070": (),
        "m-unit-work-047": (
            _span(1, _day(2024, 3, 1)),
            _span(1, _day(2024, 4, 1)),
            _span(3, _day(2024, 2, 1)),
        ),
        "m-unit-work-059": (
            SequenceAccount.where(SequenceAccount.id == 1),
            SequenceAccount.where(SequenceAccount.id == 1),
            SequenceTag.where(SequenceTag.id == 1),
            SequenceTag.where(SequenceTag.id == 1),
            SequenceTag.where(SequenceTag.id == 2),
            SequenceTag.where(SequenceTag.id == 2),
        ),
        "m-unit-work-071": (),
        "m-unit-work-078": (),
        "m-unit-work-129": (),
        "m-unit-work-152": (),
        "m-unit-work-161": (
            Assignment.where(Assignment.id == 1).as_of(valid_time=_day(2024, 3, 1)),
        ),
        "m-value-object-077": (Customer.where(Customer.id.in_([301, 302, 303])),),
    }
)
"""The Object Queries of each case the Typed write runner performs, one for each find
and each target Predicate its steps state, in authored order."""
