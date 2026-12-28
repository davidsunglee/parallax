from __future__ import annotations

import datetime as dt
import uuid
from decimal import Decimal
from types import MappingProxyType
from typing import TYPE_CHECKING, Any, Final

from parallax.conformance.animal_owner import Person as AnimalOwner
from parallax.conformance.composed_beast_document_models import Beast as DocumentBeast
from parallax.conformance.composed_beast_document_models import Wolf as DocumentWolf
from parallax.conformance.composed_beast_models import Beast, Keeper, Wolf
from parallax.conformance.document_layout_models import Traveler
from parallax.conformance.dormant_position_models import Concept, Prototype, Workbench
from parallax.conformance.edit_models import Note
from parallax.conformance.graph_models import Coverage, InvoiceLine, Policy
from parallax.conformance.identifier_models import (
    Int32Parent,
    Int64Parent,
    StringLeaf,
    StringParent,
    UuidLeaf,
    UuidParent,
)
from parallax.conformance.predicate_models import Basket, Owner, Parcel, StreamCoordinate
from parallax.conformance.rate_sheet_document_models import RateSheet as DocumentRateSheet
from parallax.conformance.read_models import (
    Animal,
    Balance,
    Cat,
    Collar,
    Document,
    Dog,
    FinancialDocument,
    Person,
    Pet,
    RateSheet,
    Ticket,
    TraversalDog,
    WildBoar,
)
from parallax.conformance.story_models import Account, Order, OrderItem, Position, Wallet
from parallax.conformance.value_type_models import ColumnsCollectionTwinItem, Sample
from parallax.conformance.vo_models import Branch, Customer, CustomerPhone, Supplier
from parallax.conformance.write_models import (
    Assignment,
    LayoutTwinItem,
    SequenceAccount,
    SequenceSpan,
    SequenceTag,
)
from parallax.core import LATEST, TX_TIME, VALID_TIME

if TYPE_CHECKING:
    from collections.abc import Mapping

    from parallax.core import ObjectQuery

__all__ = ["BACK_REFERENCE_READS", "GRAPH_READS", "PAGES", "READS", "WRITES"]


def _day(year: int, month: int, day: int) -> dt.datetime:
    return dt.datetime(year, month, day, tzinfo=dt.UTC)


def _span(key: int, valid_time: dt.datetime) -> ObjectQuery[SequenceSpan, SequenceSpan]:
    return SequenceSpan.where(SequenceSpan.id == key).as_of(valid_time=valid_time)


_ELEVATION = Customer.address.geo.elevation
_LATITUDE = Customer.address.geo.point.lat
_ITEM = ColumnsCollectionTwinItem
_POOR = Wallet.where(Wallet.balance < Decimal("200.00"))
_AROO = DocumentBeast.is_a(DocumentWolf, where=DocumentWolf.howl == "aroo")

READS: Final[Mapping[str, ObjectQuery[Any, Any]]] = MappingProxyType(
    {
        "m-document-codec-005": Sample.where(Sample.profile.ratio > 2.0),
        "m-document-codec-006": Sample.where(Sample.profile.amount > Decimal("9.50")),
        "m-document-codec-008": Sample.where(Sample.profile.day > dt.date(2025, 12, 31)),
        "m-navigate-006": Order.where(Order.items.none(), Order.active.is_(True)),
        "m-navigate-010": Order.where(Order.items.none(OrderItem.statuses.any())),
        "m-navigate-018": Policy.where(
            Policy.coverages.any(Coverage.amount >= Decimal("600.00"))
        ).as_of(tx_time=LATEST, valid_time=LATEST),
        "m-navigate-028": OrderItem.where(OrderItem.order.exists(Order.name == "Ada")),
        "m-object-query-004": (
            Order.where(Order.all).order_by(Order.sku.asc().nulls_last()).limit(2)
        ),
        "m-predicate-003": Order.where(Order.qty != 20),
        "m-predicate-008": Order.where(Order.price.between(Decimal("20.00"), Decimal("50.75"))),
        "m-predicate-011": Order.where(Order.sku.like("A-%")),
        "m-predicate-015": Order.where(Order.sku.contains("50%")),
        "m-predicate-017": Order.where(Order.name.contains("A", case_insensitive=True)),
        "m-predicate-019": Order.where(Order.id.not_in([1, 2, 42])),
        "m-predicate-021": Order.where((Order.qty < 10) | (Order.qty > 25)),
        "m-predicate-025": Order.where(
            (Order.qty >= 25) | ((Order.qty <= 5) & Order.active.is_(True))
        ),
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
        "m-value-object-007": Customer.where(Customer.address.city.is_null()),
        "m-value-object-009": Customer.where(_ELEVATION > 8.0),
        "m-value-object-010": Customer.where(_ELEVATION < 8.0),
        "m-value-object-011": Customer.where(_LATITUDE >= 59.9),
        "m-value-object-012": Customer.where(_LATITUDE <= 50.0),
        "m-value-object-014": Customer.where(Customer.address.geo.country.is_not_null()),
        "m-value-object-015": Customer.where(Customer.address.phones.any()),
        "m-value-object-016": Customer.where(Customer.address.phones.none()),
        "m-value-object-020": Customer.where(
            Customer.address.phones.none(
                (CustomerPhone.type == "home") & (CustomerPhone.number == "555-9999")
            )
        ),
        "m-value-object-028": Supplier.where(Supplier.all).as_of(tx_time=LATEST),
        "m-value-object-031": Branch.where(Branch.all).as_of(
            valid_time=_day(2024, 3, 1), tx_time=_day(2024, 2, 1)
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
"""The Object Query of each case whose roots answer it by their own members."""

GRAPH_READS: Final[Mapping[str, ObjectQuery[Any, Any]]] = MappingProxyType(
    {
        "m-inheritance-066": AnimalOwner.where(AnimalOwner.all).include(
            AnimalOwner.pets.narrow(Pet), AnimalOwner.pets.narrow(Cat, Dog)
        ),
        "m-inheritance-067": AnimalOwner.where(AnimalOwner.all).include(
            AnimalOwner.pets.narrow(Dog), AnimalOwner.pets.narrow(Cat)
        ),
        "m-inheritance-068": AnimalOwner.where(AnimalOwner.all).include(
            AnimalOwner.pets, AnimalOwner.pets.narrow(Pet)
        ),
        "m-inheritance-074": Animal.where(Animal.all).include(Dog.owner, Cat.owner),
        "m-inheritance-075": Animal.where(Animal.all).include(Animal.owner, Dog.owner),
        "m-inheritance-076": Animal.where(Animal.all).include(Pet.owner.pets.narrow(Dog)),
        "m-inheritance-078": Animal.where(Animal.all).include(
            Dog.owner, WildBoar.owner, Dog.owner.pets
        ),
        "m-inheritance-108": Animal.where(
            Animal.is_a(Dog, where=Dog.bark_volume > 5)
            | Animal.is_a(Cat, where=Cat.indoor.is_(True))
        ),
        "m-inheritance-109": Document.where(Document.is_a(FinancialDocument)),
        "m-inheritance-147": Beast.where(Beast.all).order_by(Beast.id.asc()),
        "m-inheritance-148": (
            Keeper.where(Keeper.all).order_by(Keeper.id.asc()).include(Keeper.beasts)
        ),
        "m-inheritance-149": (
            Keeper.where(Keeper.all).order_by(Keeper.id.asc()).include(Keeper.beasts.narrow(Wolf))
        ),
        "m-inheritance-151": (
            DocumentBeast.where(DocumentBeast.all).order_by(DocumentBeast.id.asc())
        ),
        "m-inheritance-152": DocumentBeast.where(_AROO | (DocumentBeast.name == "Bruno")),
        "m-inheritance-153": (
            DocumentBeast.where(_AROO | (DocumentBeast.name == "Bruno"))
            .order_by(DocumentBeast.id.asc())
            .include(DocumentBeast.followers)
        ),
        "m-inheritance-154": Prototype.where(Prototype.all).include(
            Prototype.workbenches.prototype
        ),
        "m-inheritance-160": (
            Workbench.where(Workbench.all)
            .order_by(Workbench.id.asc())
            .include(Workbench.prototype, Workbench.prototypes.workbenches, Workbench.gadgets)
        ),
        "m-inheritance-162": (
            Workbench.where(Workbench.all)
            .order_by(Workbench.id.asc())
            .include(Workbench.concept, Workbench.concepts, Workbench.gadgets)
        ),
        "m-navigate-013": (
            Policy.where(Policy.all)
            .as_of(valid_time=_day(2024, 3, 1), tx_time=LATEST)
            .include(Policy.coverages)
        ),
        "m-read-planning-018": Customer.where(Customer.all).include(Customer.locations),
        "m-read-planning-028": (
            RateSheet.where(RateSheet.all)
            .as_of(valid_time=_day(2024, 6, 1), tx_time=_day(2024, 1, 15))
            .include(RateSheet.rates)
        ),
        "m-read-planning-029": (
            RateSheet.where(RateSheet.all)
            .as_of(valid_time=_day(2024, 6, 1), tx_time=LATEST)
            .include(RateSheet.ranked_rates)
        ),
        "m-read-planning-030": (
            DocumentRateSheet.where(DocumentRateSheet.all)
            .as_of(valid_time=_day(2024, 6, 1), tx_time=LATEST)
            .include(DocumentRateSheet.ranked_rates)
        ),
        "m-snapshot-read-001": Order.where(Order.id == 1).include(
            Order.items, Order.items_by_ship_date
        ),
        "m-snapshot-read-004": Order.where(Order.id == 999).include(Order.items.statuses),
        "m-snapshot-read-005": Order.where(Order.id == 4).include(Order.items.statuses),
        "m-snapshot-read-007": Person.where(Person.all).include(Person.passport),
        "m-snapshot-read-051": Ticket.where(Ticket.all).include(Ticket.parking.vehicle.dealer),
    }
)
"""The Object Query of each case answered by a graph of related or polymorphic nodes."""

BACK_REFERENCE_READS: Final[Mapping[str, ObjectQuery[Any, Any]]] = MappingProxyType(
    {
        "m-relationship-001": Int32Parent.where(Int32Parent.all).include(
            Int32Parent.children.parent
        ),
        "m-relationship-002": Int64Parent.where(Int64Parent.all).include(
            Int64Parent.children.parent
        ),
        "m-relationship-003": StringParent.where(StringParent.all).include(
            StringParent.children.parent
        ),
        "m-relationship-004": UuidParent.where(UuidParent.all).include(UuidParent.children.parent),
        "m-relationship-008": StringLeaf.where(StringLeaf.all).include(StringLeaf.children.parent),
        "m-relationship-009": UuidLeaf.where(UuidLeaf.all).include(UuidLeaf.children.parent),
        "m-snapshot-read-011": Order.where(Order.id == 1).include(Order.items.order),
        "m-snapshot-read-056": (
            OrderItem.where(OrderItem.id.in_([11, 12]))
            .order_by(OrderItem.id.asc())
            .include(OrderItem.order.items.order)
        ),
    }
)
"""The Object Query of each graph that returns through a back-reference to a node it came
from."""

PAGES: Final[Mapping[str, ObjectQuery[Any, Any]]] = MappingProxyType(
    {
        "m-read-delivery-007": Account.where(Account.all).limit(2),
        "m-read-delivery-009": (
            Order.where(Order.all).order_by(Order.active.desc(), Order.sku.asc().nulls_first())
        ),
        "m-read-delivery-010": InvoiceLine.where(InvoiceLine.invoice_id == 100).history(TX_TIME),
        "m-read-delivery-011": (
            Position.where(Position.id == 1)
            .as_of(tx_time=LATEST)
            .as_of_range(valid_time=(_day(2024, 3, 1), _day(2024, 7, 1)))
        ),
        "m-read-delivery-012": Order.where(Order.id.in_([1, 2, 42])).include(Order.items.statuses),
        "m-read-delivery-017": (
            InvoiceLine.where(InvoiceLine.invoice_id == 100).as_of(tx_time=LATEST)
        ),
        "m-read-delivery-018": Concept.where(Concept.all),
    }
)
"""The Object Query of each case delivered as one page."""

WRITES: Final[Mapping[str, tuple[ObjectQuery[Any, Any], ...]]] = MappingProxyType(
    {
        "m-concurrency-028": (),
        "m-concurrency-040": (),
        "m-concurrency-071": (),
        "m-core-003": (),
        "m-core-006": (),
        "m-document-codec-001": (),
        "m-edit-010": (Note.where(Note.id == 1),),
        "m-inheritance-143": (),
        "m-pk-gen-014": (),
        "m-pk-gen-021": (),
        "m-predicate-write-005": (_POOR, _POOR),
        "m-predicate-write-006": (_POOR, Wallet.where(Wallet.owner == "Updated")),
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
        "m-temporal-write-042": (),
        "m-temporal-write-043": (),
        "m-temporal-write-044": (
            _span(2, _day(2024, 4, 1)),
            _span(3, _day(2024, 7, 1)),
        ),
        "m-temporal-write-053": (_span(9, _day(2024, 3, 1)),),
        "m-temporal-write-059": (),
        "m-temporal-write-070": (),
        "m-temporal-write-084": (),
        "m-unit-work-007": (),
        "m-unit-work-009": (
            Account.where(Account.id == 1),
            Account.where(Account.id == 3),
            Account.where(Account.balance < Decimal("50.00")),
        ),
        "m-unit-work-015": tuple(
            Position.where(Position.id == 1).as_of(valid_time=_day(2024, month, 1))
            for month in (3, 9)
        ),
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
        "m-value-object-027": (),
        "m-value-object-033": (),
        "m-value-object-077": (Customer.where(Customer.id.in_([301, 302, 303])),),
    }
)
"""The Object Queries of each case the Typed write runner performs, one for each find
and each target Predicate its steps state, in authored order."""
