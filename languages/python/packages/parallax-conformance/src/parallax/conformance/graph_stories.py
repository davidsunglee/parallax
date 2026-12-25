from __future__ import annotations

import datetime as dt
import inspect
from collections.abc import Callable, Mapping
from dataclasses import dataclass
from decimal import Decimal
from typing import Any, Final

from parallax.conformance.animal_owner import Person as AnimalOwnerPerson
from parallax.conformance.composed_beast_document_models import Beast as DocumentBeast
from parallax.conformance.composed_beast_document_models import Wolf as DocumentWolf
from parallax.conformance.composed_beast_models import Beast, Keeper, Wolf
from parallax.conformance.dormant_position_document_models import (
    Prototype as DocumentPrototype,
)
from parallax.conformance.dormant_position_document_models import (
    Workbench as DocumentWorkbench,
)
from parallax.conformance.dormant_position_models import Prototype, Workbench
from parallax.conformance.graph_models import Coverage, Invoice, InvoiceLine, Policy
from parallax.conformance.identifier_models import (
    Int32Parent,
    Int64Parent,
    StringLeaf,
    StringParent,
    UuidLeaf,
    UuidParent,
)
from parallax.conformance.rate_sheet_document_models import RateSheet as DocumentRateSheet
from parallax.conformance.read_models import (
    Animal,
    Balance,
    Cat,
    DepositRate,
    Document,
    Dog,
    FinancialDocument,
    Payment,
    Person,
    Pet,
    RateSheet,
    Ticket,
    WildBoar,
)
from parallax.conformance.scripted_clock import ScriptedClock
from parallax.conformance.story_models import Order, OrderItem
from parallax.conformance.vo_models import (
    Branch,
    Customer,
    CustomerAddress,
    CustomerGeo,
    CustomerPhone,
    CustomerPoint,
    Location,
    Supplier,
)
from parallax.core import LATEST, TX_TIME
from parallax.core.internal.unit_work import Clock
from parallax.snapshot import ScopedDatabase, Snapshot, TxnContext

__all__ = ["GRAPH_STORIES", "GRAPH_STORIES_BY_ID", "GraphStory", "graph_story_snippet"]


@dataclass(frozen=True, slots=True)
class GraphStory:
    """One executable public-API story mirroring a corpus graph-shaped case.

    ``clock`` is an optional zero-argument
    :class:`~parallax.core.internal.unit_work.Clock` factory, carrying the same contract
    :data:`~parallax.conformance.stories.WriteStory.clock` does: a story whose
    own write takes a Transaction-Time boundary sets it so the instant it
    captures is the one its mirrored case authored, rather than whenever the
    story happened to run — the only way a composition story's read-back can be
    graded against that case's own rows. A FACTORY, not a shared instance, so
    each consumer (the fake-port no-drift guard, the real-Postgres story runner)
    drives a fresh script. ``None`` connects with the system clock.
    """

    case_id: str
    title: str
    model: str
    run: Callable[[ScopedDatabase], Any]
    clock: Callable[[], Clock] | None = None


def graph_story_snippet(story: GraphStory) -> str:
    """The story's own source — the Usage Guide snippet that cannot drift."""
    return inspect.getsource(story.run).rstrip("\n")


def diamond_identity_shares_one_child_node(db: ScopedDatabase) -> Snapshot[Any]:
    return db.find(Order.where(Order.id == 1).include(Order.items, Order.items_by_ship_date))


def back_reference_cycle_resolves_to_the_root(db: ScopedDatabase) -> Snapshot[Any]:
    return db.find(Order.where(Order.id == 1).include(Order.items.order))


def closed_world_unloaded_access_raises_without_sql(db: ScopedDatabase) -> Snapshot[Any]:
    return db.find(Order.where(Order.id == 1))  # no `.include(...)`: `statuses` stays unloaded


def empty_root_materializes_no_children(db: ScopedDatabase) -> Snapshot[Any]:
    return db.find(Order.where(Order.id == 999).include(Order.items.statuses))


def empty_intermediate_level_short_circuits(db: ScopedDatabase) -> Snapshot[Any]:
    return db.find(Order.where(Order.id == 4).include(Order.items.statuses))


def a_three_hop_include_loads_every_level(db: ScopedDatabase) -> Snapshot[Any]:
    return db.find(Ticket.where(Ticket.all).include(Ticket.parking.vehicle.dealer))


def a_temporal_union_level_reads_every_branch_at_the_root_pin(db: ScopedDatabase) -> Snapshot[Any]:
    return db.find(
        RateSheet.where(RateSheet.all)
        .as_of(
            valid_time=dt.datetime(2024, 6, 1, tzinfo=dt.UTC),
            tx_time=dt.datetime(2024, 1, 15, tzinfo=dt.UTC),
        )
        .include(RateSheet.rates)
    )


def an_ordered_union_level_sorts_across_its_branches(db: ScopedDatabase) -> Snapshot[Any]:
    return db.find(
        RateSheet.where(RateSheet.all)
        .as_of(valid_time=dt.datetime(2024, 6, 1, tzinfo=dt.UTC), tx_time=LATEST)
        .include(RateSheet.ranked_rates)
    )


def an_ordered_union_level_sorts_by_members_of_its_document(db: ScopedDatabase) -> Snapshot[Any]:
    return db.find(
        DocumentRateSheet.where(DocumentRateSheet.all)
        .as_of(valid_time=dt.datetime(2024, 6, 1, tzinfo=dt.UTC), tx_time=LATEST)
        .include(DocumentRateSheet.ranked_rates)
    )


def pinned_graph_at_a_past_valid_time_instant(db: ScopedDatabase) -> Snapshot[Any]:
    return db.find(
        Policy.where(Policy.all)
        .as_of(valid_time=dt.datetime(2024, 3, 1, tzinfo=dt.UTC), tx_time=LATEST)
        .include(Policy.coverages)
    )


def mutation_has_no_writeback(db: ScopedDatabase) -> tuple[Any, Snapshot[Any]]:
    order = db.find(Order.where(Order.id == 1)).result()
    mutated = order.edit(name="Mutant")  # in-memory only, never DML
    reread = db.find(Order.where(Order.id == 1))  # still observes the ORIGINAL name
    return mutated, reread


def an_edited_copy_keeps_its_source_nodes_views(db: ScopedDatabase) -> tuple[Snapshot[Any], Any]:
    snapshot = db.find(Order.where(Order.id == 1))  # no `.include(...)`: `statuses` stays unloaded
    edited = snapshot.result().edit(name="Mutant")  # the copy keeps the node's view state
    return snapshot, edited


def an_edit_keeps_a_loaded_relationship_view(db: ScopedDatabase) -> tuple[Snapshot[Any], Any]:
    snapshot = db.find(Order.where(Order.id == 1).include(Order.items))
    edited = snapshot.result().edit(name="Mutant")  # the copy keeps the LOADED items
    return snapshot, edited


def a_write_keeps_a_loaded_to_one_view(db: ScopedDatabase) -> tuple[Snapshot[Any], Any, Any]:
    snapshot = db.find(OrderItem.where(OrderItem.id == 11).include(OrderItem.order))
    loaded_order = snapshot.result().order

    def rewrite(tx: TxnContext) -> None:
        observed = tx.find(Order.where(Order.id == 1)).result()
        tx.amend(observed.edit(name="Rewritten"))

    db.transact(rewrite)
    kept_order = snapshot.result().order  # the view still holds the order it read
    return snapshot, loaded_order, kept_order


def a_write_keeps_a_loaded_empty_relationship_view(db: ScopedDatabase) -> Snapshot[Any]:
    snapshot = db.find(Order.where(Order.id == 3).include(Order.items))  # order 3 owns no items
    db.transact(lambda tx: tx.insert(OrderItem(id=31, order_id=3, sku="C-300", quantity=7)))
    return snapshot  # the loaded-EMPTY view is untouched by the item now in the table


def a_write_keeps_an_unloaded_relationship_absent(db: ScopedDatabase) -> Snapshot[Any]:
    snapshot = db.find(Order.where(Order.id == 3))  # no `.include(...)`: `items` stays unloaded
    db.transact(lambda tx: tx.insert(OrderItem(id=31, order_id=3, sku="C-300", quantity=7)))
    return snapshot  # absence is not emptiness, and the write does not make it one


def a_delete_keeps_a_loaded_relationship_view(
    db: ScopedDatabase,
) -> tuple[Snapshot[Any], Any, Any, Snapshot[Any]]:
    snapshot = db.find(Order.where(Order.id == 1).include(Order.items))
    loaded_items = snapshot.result().items

    def destroy(tx: TxnContext) -> None:
        observed = tx.find(OrderItem.where(OrderItem.id == 11)).result()
        tx.delete(observed)

    db.transact(destroy)
    kept_items = snapshot.result().items  # the view still holds both items
    reread = db.find(OrderItem.where(OrderItem.order_id == 1))  # where the delete IS observable
    return snapshot, loaded_items, kept_items, reread


def a_termination_keeps_a_loaded_relationship_view(
    db: ScopedDatabase,
) -> tuple[Snapshot[Any], Any, Any, Snapshot[Any]]:
    snapshot = db.find(
        Invoice.where(Invoice.id == 100).as_of(tx_time=LATEST).include(Invoice.lines)
    )
    loaded_lines = snapshot.result().lines

    def close(tx: TxnContext) -> None:
        observed = tx.find(InvoiceLine.where(InvoiceLine.id == 1001).as_of(tx_time=LATEST)).result()
        tx.terminate(observed)

    db.transact(close)
    kept_lines = snapshot.result().lines  # the view still holds both lines
    reread = db.find(  # where the close IS observable
        InvoiceLine.where(InvoiceLine.invoice_id == 100).as_of(tx_time=LATEST)
    )
    return snapshot, loaded_lines, kept_lines, reread


def an_edit_chain_keeps_a_loaded_relationship_view(
    db: ScopedDatabase,
) -> tuple[Snapshot[Any], Any, Any]:
    snapshot = db.find(Order.where(Order.id == 1).include(Order.items))
    renamed = snapshot.result().edit(name="Mutant")  # an AUTHORED change
    restated = renamed.edit()  # a CHANGE-FREE edit OF THAT COPY
    return snapshot, renamed, restated


def a_write_keeps_a_loaded_value_object_document(
    db: ScopedDatabase,
) -> tuple[Snapshot[Any], Any, Any, Snapshot[Any]]:
    snapshot = db.find(Location.where(Location.id == 100).include(Location.customer))
    loaded_customer = snapshot.result().customer

    def rewrite(tx: TxnContext) -> None:
        observed = tx.find(Customer.where(Customer.id == 1)).result()
        tx.amend(
            observed.edit(
                address=CustomerAddress(  # a changed city AND the phones in the opposite order
                    street="1 Park Ave",
                    city="Bergen",
                    geo=CustomerGeo(
                        country="NO", elevation=10.5, point=CustomerPoint(lat=59.9, lon=10.7)
                    ),
                    phones=(
                        CustomerPhone(type="work", number="555-9999"),
                        CustomerPhone(type="home", number="555-1234"),
                    ),
                )
            )
        )

    db.transact(rewrite)
    kept_customer = snapshot.result().customer  # the view still holds the document it read
    reread = db.find(Customer.where(Customer.id == 1))  # where the write IS observable
    return snapshot, loaded_customer, kept_customer, reread


def a_write_keeps_a_view_over_freshly_inserted_rows(
    db: ScopedDatabase,
) -> tuple[Snapshot[Any], Any, Any, Snapshot[Any]]:
    def create(tx: TxnContext) -> None:
        tx.insert(
            Order(
                id=6,
                name="Hopper",
                sku="F-600",
                qty=2,
                price=Decimal("60.00"),
                active=True,
                ordered_on=dt.date(2024, 7, 7),
            )
        )
        tx.insert(OrderItem(id=61, order_id=6, sku="C-610", quantity=4))

    db.transact(create)  # PROVENANCE: the rows the graph below is made of
    snapshot = db.find(Order.where(Order.id == 6).include(Order.items))
    loaded_items = snapshot.result().items

    def rewrite(tx: TxnContext) -> None:
        observed = tx.find(OrderItem.where(OrderItem.id == 61)).result()
        tx.amend(observed.edit(sku="Rewritten"))

    db.transact(rewrite)
    kept_items = snapshot.result().items  # the view still holds the item it read
    reread = db.find(OrderItem.where(OrderItem.id == 61))  # where the write IS observable
    return snapshot, loaded_items, kept_items, reread


def a_grouped_read_observes_its_own_relationship_writes(
    db: ScopedDatabase,
) -> tuple[Snapshot[Any], Snapshot[Any]]:
    def read_your_own_writes(tx: TxnContext) -> tuple[Snapshot[Any], Snapshot[Any]]:
        before = tx.find(Order.where(Order.id == 1).include(Order.items))
        loaded_item = before.result().items[1]  # item 11, by the declared `id desc`
        tx.insert(OrderItem(id=13, order_id=1, sku="D-130", quantity=6))
        tx.amend(loaded_item.edit(sku="Rewritten"))  # settles against the RELATIONSHIP's own row
        after = tx.find(Order.where(Order.id == 1).include(Order.items))  # sees both, uncommitted
        return before, after

    return db.transact(read_your_own_writes)


def a_multi_hop_access_drops_its_null_branches(db: ScopedDatabase) -> Snapshot[Any]:
    return db.find(Order.where(Order.id == 1).include(Order.statuses.order_item))


def a_rectangle_split_keeps_a_loaded_relationship_view(
    db: ScopedDatabase,
) -> tuple[Snapshot[Any], Any, Any, Snapshot[Any]]:
    pin = dt.datetime(2024, 5, 1, tzinfo=dt.UTC)
    snapshot = db.find(
        Policy.where(Policy.id == 2).as_of(valid_time=pin, tx_time=LATEST).include(Policy.coverages)
    )
    loaded_coverages = snapshot.result().coverages

    def split(tx: TxnContext) -> None:
        observed = tx.find(
            Coverage.where(Coverage.id == 20).as_of(
                valid_time=dt.datetime(2024, 3, 1, tzinfo=dt.UTC)
            )
        ).result()
        tx.amend(
            observed.edit(amount=Decimal("999.00")),
            until=dt.datetime(2024, 9, 1, tzinfo=dt.UTC),
        )

    db.transact(split)
    kept_coverages = snapshot.result().coverages  # the view still holds the undivided rectangle
    reread = db.find(  # the SAME pin, where the split IS observable
        Coverage.where(Coverage.policy_id == 2).as_of(valid_time=pin, tx_time=LATEST)
    )
    return snapshot, loaded_coverages, kept_coverages, reread


def a_finite_transaction_time_pinned_view_is_read_only(db: ScopedDatabase) -> None:

    def mutate_the_pinned_view(tx: TxnContext) -> None:
        superseded = tx.find(
            Balance.where(Balance.id == 1).as_of(tx_time=dt.datetime(2024, 3, 1, tzinfo=dt.UTC))
        ).result()
        tx.amend(superseded.edit(value=Decimal("999.00")))  # refused at the verb, before any DML

    db.transact(mutate_the_pinned_view, concurrency="optimistic")


def history_of_a_concrete_temporal_node_distinguishes_milestones(
    db: ScopedDatabase,
) -> Snapshot[Any]:
    return db.find(DepositRate.where(DepositRate.all).history(TX_TIME).as_of(valid_time=LATEST))


def one_to_one_peer_attaches_as_a_single_object(db: ScopedDatabase) -> Snapshot[Any]:
    return db.find(Person.where(Person.all).include(Person.passport))


def animal_owner_reaches_root_and_narrowed_subtype_view(db: ScopedDatabase) -> Snapshot[Any]:
    return db.find(
        AnimalOwnerPerson.where(AnimalOwnerPerson.id == 10).include(
            AnimalOwnerPerson.animals, AnimalOwnerPerson.pets.narrow(Dog)
        )
    )


def narrowed_pets_view_populates_per_owner(db: ScopedDatabase) -> Snapshot[Any]:
    return db.find(
        AnimalOwnerPerson.where(AnimalOwnerPerson.all).include(AnimalOwnerPerson.pets.narrow(Dog))
    )


def equivalent_narrow_spellings_dedupe_to_one_view(db: ScopedDatabase) -> Snapshot[Any]:
    return db.find(
        AnimalOwnerPerson.where(AnimalOwnerPerson.all).include(
            AnimalOwnerPerson.pets.narrow(Pet), AnimalOwnerPerson.pets.narrow(Cat, Dog)
        )
    )


def a_redundant_narrow_populates_a_view_beside_the_broad_one(db: ScopedDatabase) -> Snapshot[Any]:
    return db.find(
        AnimalOwnerPerson.where(AnimalOwnerPerson.all).include(
            AnimalOwnerPerson.pets, AnimalOwnerPerson.pets.narrow(Pet)
        )
    )


def distinct_narrowed_views_populate_independently(db: ScopedDatabase) -> Snapshot[Any]:
    return db.find(
        AnimalOwnerPerson.where(AnimalOwnerPerson.all).include(
            AnimalOwnerPerson.pets.narrow(Dog), AnimalOwnerPerson.pets.narrow(Cat)
        )
    )


def disjoint_root_guards_fill_one_owner_view(db: ScopedDatabase) -> Snapshot[Any]:
    return db.find(Animal.where(Animal.all).include(Dog.owner, Cat.owner))


def a_root_guard_beside_a_broad_path_stays_its_own_hop(db: ScopedDatabase) -> Snapshot[Any]:
    return db.find(Animal.where(Animal.all).include(Animal.owner, Dog.owner))


def guarded_branches_keep_their_own_parents(db: ScopedDatabase) -> Snapshot[Any]:
    return db.find(Animal.where(Animal.all).include(Dog.owner, WildBoar.owner, Dog.owner.pets))


def a_guarded_root_continues_through_a_narrowed_hop(db: ScopedDatabase) -> Snapshot[Any]:
    return db.find(Animal.where(Animal.all).include(Pet.owner.pets.narrow(Dog)))


def transaction_time_only_vo_owner_as_of_latest(db: ScopedDatabase) -> Snapshot[Any]:
    return db.find(Supplier.where(Supplier.all).as_of(tx_time=LATEST))


def transaction_time_only_vo_owner_as_of_a_past_instant(db: ScopedDatabase) -> Snapshot[Any]:
    return db.find(
        Supplier.where(Supplier.all).as_of(tx_time=dt.datetime(2024, 4, 1, tzinfo=dt.UTC))
    )


def bitemporal_vo_owner_as_of_latest(db: ScopedDatabase) -> Snapshot[Any]:
    return db.find(Branch.where(Branch.all).as_of(valid_time=LATEST, tx_time=LATEST))


def bitemporal_vo_owner_as_of_a_past_audit_point(db: ScopedDatabase) -> Snapshot[Any]:
    return db.find(
        Branch.where(Branch.all).as_of(
            valid_time=dt.datetime(2024, 3, 1, tzinfo=dt.UTC),
            tx_time=dt.datetime(2024, 2, 1, tzinfo=dt.UTC),
        )
    )


def tph_abstract_root_read_materializes_typed_per_variant_instances(
    db: ScopedDatabase,
) -> Snapshot[Any]:
    return db.find(Payment.where(Payment.all))


def tph_narrow_to_abstract_subtype_materializes_typed_per_variant_instances(
    db: ScopedDatabase,
) -> Snapshot[Any]:
    return db.find(Animal.where(Animal.is_a(Pet)))


def tph_or_across_branches_materializes_typed_per_variant_instances(
    db: ScopedDatabase,
) -> Snapshot[Any]:
    return db.find(
        Animal.where(
            Animal.is_a(Dog, where=Dog.bark_volume > 5)
            | Animal.is_a(Cat, where=Cat.indoor.is_(True))
        )
    )


def tpcs_narrow_to_abstract_subtype_materializes_typed_per_variant_instances(
    db: ScopedDatabase,
) -> Snapshot[Any]:
    return db.find(Document.where(Document.is_a(FinancialDocument)))


def customer_nested_eq_city_selects_matching_owners(db: ScopedDatabase) -> Snapshot[Any]:
    return db.find(Customer.where(Customer.address.city == "Oslo"))


def customer_deep_nested_eq_country_selects_the_matching_owner(db: ScopedDatabase) -> Snapshot[Any]:
    return db.find(Customer.where(Customer.address.geo.country == "US"))


def customer_nested_is_null_collapses_every_not_present_state(db: ScopedDatabase) -> Snapshot[Any]:
    return db.find(Customer.where(Customer.address.city.is_null()))


def customer_to_many_nested_exists_is_a_nonempty_test(db: ScopedDatabase) -> Snapshot[Any]:
    return db.find(Customer.where(Customer.address.phones.any()))


def customer_to_many_nested_not_exists_folds_every_not_present_state(
    db: ScopedDatabase,
) -> Snapshot[Any]:
    return db.find(Customer.where(Customer.address.phones.none()))


def customer_to_many_any_element_eq_matches_some_element(db: ScopedDatabase) -> Snapshot[Any]:
    return db.find(Customer.where(Customer.address.phones.any(CustomerPhone.type == "home")))


def customer_to_many_scoped_exists_requires_one_element_to_satisfy_both(
    db: ScopedDatabase,
) -> Snapshot[Any]:
    return db.find(
        Customer.where(
            Customer.address.phones.any(
                (CustomerPhone.type == "home") & (CustomerPhone.number == "555-9999")
            )
        )
    )


def customer_owner_materializes_its_whole_nested_composite(db: ScopedDatabase) -> Snapshot[Any]:
    return db.find(Customer.where(Customer.all))


def customer_owner_materializes_its_composite_under_a_filter(db: ScopedDatabase) -> Snapshot[Any]:
    return db.find(Customer.where(Customer.address.city == "Oslo"))


def customer_locations_deep_fetch_materializes_the_child_document_too(
    db: ScopedDatabase,
) -> Snapshot[Any]:
    return db.find(Customer.where(Customer.all).include(Customer.locations))


def _snapshot_read_021_clock() -> Clock:
    """`m-snapshot-read-021`'s own authored Transaction Instant: the `at:` its
    terminate declares, which the close binds as the milestone's end."""
    return ScriptedClock([dt.datetime(2024, 8, 1, tzinfo=dt.UTC)])


def _snapshot_read_025_clock() -> Clock:
    """`m-snapshot-read-025`'s own authored Transaction Instant.

    One instant, because the story flushes one `db.transact`, and that instant
    is the `at:` its mirrored case's `amendUntil` declares — the split's three
    chained rectangles open at 2024-07-01 on the Transaction-Time axis, which is
    what lets the story's read-back be graded against the case's own rows.
    """
    return ScriptedClock([dt.datetime(2024, 7, 1, tzinfo=dt.UTC)])


def int32_identifiers(db: ScopedDatabase) -> Snapshot[Any]:
    return db.find(Int32Parent.where(Int32Parent.all).include(Int32Parent.children.parent))


def int64_identifiers(db: ScopedDatabase) -> Snapshot[Any]:
    return db.find(Int64Parent.where(Int64Parent.all).include(Int64Parent.children.parent))


def string_identifiers(db: ScopedDatabase) -> Snapshot[Any]:
    return db.find(StringParent.where(StringParent.all).include(StringParent.children.parent))


def uuid_identifiers(db: ScopedDatabase) -> Snapshot[Any]:
    return db.find(UuidParent.where(UuidParent.all).include(UuidParent.children.parent))


def inherited_string_document(db: ScopedDatabase) -> Snapshot[Any]:
    return db.find(StringLeaf.where(StringLeaf.all).include(StringLeaf.children.parent))


def inherited_uuid_document(db: ScopedDatabase) -> Snapshot[Any]:
    return db.find(UuidLeaf.where(UuidLeaf.all).include(UuidLeaf.children.parent))


def an_older_reader_diagnoses_a_subtype_it_does_not_compose(db: ScopedDatabase) -> Snapshot[Any]:
    return db.find(Beast.where(Beast.all).order_by(Beast.id.asc()))


def a_broad_include_diagnoses_a_child_subtype_it_does_not_compose(
    db: ScopedDatabase,
) -> Snapshot[Any]:
    return db.find(Keeper.where(Keeper.all).order_by(Keeper.id.asc()).include(Keeper.beasts))


def a_narrowed_include_reads_only_its_own_subtype(db: ScopedDatabase) -> Snapshot[Any]:
    return db.find(
        Keeper.where(Keeper.all).order_by(Keeper.id.asc()).include(Keeper.beasts.narrow(Wolf))
    )


def a_document_reader_diagnoses_a_subtype_it_does_not_compose(
    db: ScopedDatabase,
) -> Snapshot[Any]:
    return db.find(DocumentBeast.where(DocumentBeast.all).order_by(DocumentBeast.id.asc()))


def a_subtype_document_filter_reads_only_composed_subtypes(db: ScopedDatabase) -> Snapshot[Any]:
    return db.find(
        DocumentBeast.where(
            DocumentBeast.is_a(DocumentWolf, where=DocumentWolf.howl == "aroo")
            | (DocumentBeast.name == "Bruno")
        )
    )


def a_subtype_document_filter_leaves_its_includes_unfiltered(
    db: ScopedDatabase,
) -> Snapshot[Any]:
    return db.find(
        DocumentBeast.where(
            DocumentBeast.is_a(DocumentWolf, where=DocumentWolf.howl == "aroo")
            | (DocumentBeast.name == "Bruno")
        )
        .order_by(DocumentBeast.id.asc())
        .include(DocumentBeast.followers)
    )


def a_subtype_with_no_composed_concrete_reads_no_roots(db: ScopedDatabase) -> Snapshot[Any]:
    return db.find(Prototype.where(Prototype.all).include(Prototype.workbenches.prototype))


def a_document_subtype_with_no_composed_concrete_reads_no_roots(
    db: ScopedDatabase,
) -> Snapshot[Any]:
    return db.find(
        DocumentPrototype.where(DocumentPrototype.all).include(
            DocumentPrototype.workbenches.prototype
        )
    )


def includes_of_a_subtype_with_no_composed_concrete_load_empty(
    db: ScopedDatabase,
) -> Snapshot[Any]:
    return db.find(
        Workbench.where(Workbench.all)
        .order_by(Workbench.id.asc())
        .include(Workbench.prototype, Workbench.prototypes.workbenches, Workbench.gadgets)
    )


def document_includes_of_a_subtype_with_no_composed_concrete_load_empty(
    db: ScopedDatabase,
) -> Snapshot[Any]:
    return db.find(
        DocumentWorkbench.where(DocumentWorkbench.all)
        .order_by(DocumentWorkbench.id.asc())
        .include(
            DocumentWorkbench.prototype,
            DocumentWorkbench.prototypes.workbenches,
            DocumentWorkbench.gadgets,
        )
    )


def includes_of_a_tpcs_subtype_with_no_composed_concrete_load_empty(
    db: ScopedDatabase,
) -> Snapshot[Any]:
    return db.find(
        Workbench.where(Workbench.all)
        .order_by(Workbench.id.asc())
        .include(Workbench.concept, Workbench.concepts, Workbench.gadgets)
    )


def document_includes_of_a_tpcs_subtype_with_no_composed_concrete_load_empty(
    db: ScopedDatabase,
) -> Snapshot[Any]:
    return db.find(
        DocumentWorkbench.where(DocumentWorkbench.all)
        .order_by(DocumentWorkbench.id.asc())
        .include(DocumentWorkbench.concept, DocumentWorkbench.concepts, DocumentWorkbench.gadgets)
    )


GRAPH_STORIES: tuple[GraphStory, ...] = (
    GraphStory(
        "m-relationship-008",
        "Inherited String Document graph",
        "identifier-tph-document",
        inherited_string_document,
    ),
    GraphStory(
        "m-relationship-009",
        "Inherited Uuid Document graph",
        "identifier-tpcs-document",
        inherited_uuid_document,
    ),
    GraphStory("m-relationship-001", "Int32 identifiers", "identifier-types", int32_identifiers),
    GraphStory("m-relationship-002", "Int64 identifiers", "identifier-types", int64_identifiers),
    GraphStory("m-relationship-003", "String identifiers", "identifier-types", string_identifiers),
    GraphStory("m-relationship-004", "Uuid identifiers", "identifier-types", uuid_identifiers),
    GraphStory(
        "m-snapshot-read-001",
        "Diamond identity: two include paths reaching the same rows share one node",
        "orders",
        diamond_identity_shares_one_child_node,
    ),
    GraphStory(
        "m-snapshot-read-011",
        "A back-reference cycle resolves to the SAME root node",
        "orders",
        back_reference_cycle_resolves_to_the_root,
    ),
    GraphStory(
        "m-snapshot-read-009",
        "Closed-world: an un-included relationship raises with zero SQL",
        "orders",
        closed_world_unloaded_access_raises_without_sql,
    ),
    GraphStory(
        "m-snapshot-read-004",
        "An empty root elides every child statement",
        "orders",
        empty_root_materializes_no_children,
    ),
    GraphStory(
        "m-snapshot-read-005",
        "An empty intermediate level short-circuits the grandchild fetch",
        "orders",
        empty_intermediate_level_short_circuits,
    ),
    GraphStory(
        "m-snapshot-read-051",
        "A three-hop include loads every level, one statement per hop",
        "predicate-traversal",
        a_three_hop_include_loads_every_level,
    ),
    GraphStory(
        "m-read-planning-028",
        "A temporal union level reads every branch at the root's pin",
        "rate-sheet",
        a_temporal_union_level_reads_every_branch_at_the_root_pin,
    ),
    GraphStory(
        "m-read-planning-029",
        "An ordered union level sorts its children across the branches",
        "rate-sheet",
        an_ordered_union_level_sorts_across_its_branches,
    ),
    GraphStory(
        "m-read-planning-030",
        "An ordered union level sorts by members its document holds",
        "rate-sheet-document",
        an_ordered_union_level_sorts_by_members_of_its_document,
    ),
    GraphStory(
        "m-navigate-013",
        "A deep fetch pinned to a past Valid-Time instant materializes the superseded milestone",
        "policy",
        pinned_graph_at_a_past_valid_time_instant,
    ),
    GraphStory(
        "m-snapshot-read-010",
        "Mutating a snapshot node never writes back",
        "orders",
        mutation_has_no_writeback,
    ),
    GraphStory(
        "m-snapshot-read-015",
        "An edited copy answers its source node's views, with zero SQL",
        "orders",
        an_edited_copy_keeps_its_source_nodes_views,
    ),
    GraphStory(
        "m-snapshot-read-016",
        "An edited copy holds the SAME loaded relationship objects, with zero SQL",
        "orders",
        an_edit_keeps_a_loaded_relationship_view,
    ),
    GraphStory(
        "m-snapshot-read-017",
        "A committed write leaves a loaded to-one view holding the SAME object",
        "orders",
        a_write_keeps_a_loaded_to_one_view,
    ),
    GraphStory(
        "m-snapshot-read-018",
        "A committed write leaves a loaded-EMPTY relationship loaded and empty",
        "orders",
        a_write_keeps_a_loaded_empty_relationship_view,
    ),
    GraphStory(
        "m-snapshot-read-019",
        "A committed write leaves an UNLOADED relationship absent, not empty",
        "orders",
        a_write_keeps_an_unloaded_relationship_absent,
    ),
    GraphStory(
        "m-snapshot-read-020",
        "A committed DELETE leaves the destroyed row's own node in the view that held it",
        "orders",
        a_delete_keeps_a_loaded_relationship_view,
    ),
    GraphStory(
        "m-snapshot-read-021",
        "A termination leaves the closed milestone open in the view that held it",
        "invoice",
        a_termination_keeps_a_loaded_relationship_view,
        clock=_snapshot_read_021_clock,
    ),
    GraphStory(
        "m-snapshot-read-022",
        "A CHAIN of edits leaves every copy holding the SAME loaded relationship objects",
        "orders",
        an_edit_chain_keeps_a_loaded_relationship_view,
    ),
    GraphStory(
        "m-snapshot-read-023",
        "A committed write leaves a loaded view answering its own value-object document",
        "customer",
        a_write_keeps_a_loaded_value_object_document,
    ),
    GraphStory(
        "m-snapshot-read-024",
        "A view materialized over freshly inserted rows survives a write like any other",
        "orders",
        a_write_keeps_a_view_over_freshly_inserted_rows,
    ),
    GraphStory(
        "m-snapshot-read-025",
        "A bitemporal rectangle split leaves a pinned view answering its own rectangle",
        "policy",
        a_rectangle_split_keeps_a_loaded_relationship_view,
        clock=_snapshot_read_025_clock,
    ),
    GraphStory(
        "m-snapshot-read-026",
        "A fanned-out multi-hop access answers its non-null terminals alone",
        "orders",
        a_multi_hop_access_drops_its_null_branches,
    ),
    GraphStory(
        "m-unit-work-029",
        "A dependent find observes its own writes across a relationship",
        "orders",
        a_grouped_read_observes_its_own_relationship_writes,
    ),
    GraphStory(
        "m-snapshot-read-007",
        "A one-to-one peer attaches as a single object, not a collection",
        "person",
        one_to_one_peer_attaches_as_a_single_object,
    ),
    GraphStory(
        "m-snapshot-read-012",
        "Family-normalized, projection-independent diamond over a real animal-family owner",
        "animal",
        animal_owner_reaches_root_and_narrowed_subtype_view,
    ),
    GraphStory(
        "m-inheritance-065",
        "A single narrowed subtype view over a table-per-hierarchy family",
        "animal",
        narrowed_pets_view_populates_per_owner,
    ),
    GraphStory(
        "m-inheritance-066",
        "Equivalent authored narrowings dedupe to the same derived view",
        "animal",
        equivalent_narrow_spellings_dedupe_to_one_view,
    ),
    GraphStory(
        "m-inheritance-067",
        "Two distinct narrowed views over the same relationship populate independently",
        "animal",
        distinct_narrowed_views_populate_independently,
    ),
    GraphStory(
        "m-inheritance-068",
        "A redundant narrow populates its own view beside the broad relationship",
        "animal",
        a_redundant_narrow_populates_a_view_beside_the_broad_one,
    ),
    GraphStory(
        "m-inheritance-074",
        "Disjoint path-root guards fetch one relationship into one view",
        "animal",
        disjoint_root_guards_fill_one_owner_view,
    ),
    GraphStory(
        "m-inheritance-075",
        "A path-root guard subsumed by a broad path stays its own hop",
        "animal",
        a_root_guard_beside_a_broad_path_stays_its_own_hop,
    ),
    GraphStory(
        "m-inheritance-076",
        "A guarded path root composes with a narrowed hop target",
        "animal",
        a_guarded_root_continues_through_a_narrowed_hop,
    ),
    GraphStory(
        "m-inheritance-078",
        "Two guarded branches over one relationship keep their own parents",
        "animal",
        guarded_branches_keep_their_own_parents,
    ),
    GraphStory(
        "m-value-object-028",
        "A value object rides its Transaction-Time-only owner's current milestone",
        "supplier",
        transaction_time_only_vo_owner_as_of_latest,
    ),
    GraphStory(
        "m-value-object-029",
        "A value object rides its Transaction-Time-only owner's superseded milestone",
        "supplier",
        transaction_time_only_vo_owner_as_of_a_past_instant,
    ),
    GraphStory(
        "m-value-object-030",
        "A value object rides a full bitemporal owner's fully-current rectangle",
        "branch",
        bitemporal_vo_owner_as_of_latest,
    ),
    GraphStory(
        "m-value-object-031",
        "A bitemporal audit read reconstructs the originally-believed document",
        "branch",
        bitemporal_vo_owner_as_of_a_past_audit_point,
    ),
    GraphStory(
        "m-inheritance-147",
        "A reader composing part of a family diagnoses a stored subtype it does not compose",
        "composed-beast-reader",
        an_older_reader_diagnoses_a_subtype_it_does_not_compose,
    ),
    GraphStory(
        "m-inheritance-148",
        "A broad include keeps its abstract target and diagnoses an uncomposed child",
        "composed-beast-reader",
        a_broad_include_diagnoses_a_child_subtype_it_does_not_compose,
    ),
    GraphStory(
        "m-inheritance-149",
        "A narrowed include reads only its own subtype, even when it is the only one composed",
        "composed-beast-reader",
        a_narrowed_include_reads_only_its_own_subtype,
    ),
    GraphStory(
        "m-inheritance-151",
        "A document reader diagnoses a stored subtype it does not compose",
        "composed-beast-document-reader",
        a_document_reader_diagnoses_a_subtype_it_does_not_compose,
    ),
    GraphStory(
        "m-inheritance-152",
        "A subtype-specific document filter reads only the subtypes the reader composes",
        "composed-beast-document-reader",
        a_subtype_document_filter_reads_only_composed_subtypes,
    ),
    GraphStory(
        "m-inheritance-154",
        "A subtype with no composed concrete reads no roots and issues no statement",
        "dormant-position-layout-twin-columns",
        a_subtype_with_no_composed_concrete_reads_no_roots,
    ),
    GraphStory(
        "m-inheritance-155",
        "A document subtype with no composed concrete reads no roots and issues no statement",
        "dormant-position-layout-twin-document",
        a_document_subtype_with_no_composed_concrete_reads_no_roots,
    ),
    GraphStory(
        "m-inheritance-160",
        "Includes of a subtype with no composed concrete load empty or null without a statement",
        "dormant-position-layout-twin-columns",
        includes_of_a_subtype_with_no_composed_concrete_load_empty,
    ),
    GraphStory(
        "m-inheritance-161",
        "Document includes of a subtype with no composed concrete load empty or null",
        "dormant-position-layout-twin-document",
        document_includes_of_a_subtype_with_no_composed_concrete_load_empty,
    ),
    GraphStory(
        "m-inheritance-162",
        "Includes of a table-per-concrete-subtype position with no concrete load empty or null",
        "dormant-position-layout-twin-columns",
        includes_of_a_tpcs_subtype_with_no_composed_concrete_load_empty,
    ),
    GraphStory(
        "m-inheritance-163",
        "Document includes of a table-per-concrete-subtype position with no concrete load empty",
        "dormant-position-layout-twin-document",
        document_includes_of_a_tpcs_subtype_with_no_composed_concrete_load_empty,
    ),
    GraphStory(
        "m-inheritance-153",
        "A subtype-specific document filter does not filter the levels it includes",
        "composed-beast-document-reader",
        a_subtype_document_filter_leaves_its_includes_unfiltered,
    ),
    GraphStory(
        "m-inheritance-106",
        "A table-per-hierarchy abstract-root read materializes typed per-variant instances",
        "payment",
        tph_abstract_root_read_materializes_typed_per_variant_instances,
    ),
    GraphStory(
        "m-inheritance-107",
        "A narrow to an abstract subtype materializes typed per-variant instances",
        "animal",
        tph_narrow_to_abstract_subtype_materializes_typed_per_variant_instances,
    ),
    GraphStory(
        "m-inheritance-108",
        "An OR across two concrete-subtype branches materializes typed per-variant instances",
        "animal",
        tph_or_across_branches_materializes_typed_per_variant_instances,
    ),
    GraphStory(
        "m-inheritance-109",
        "A table-per-concrete-subtype narrow to an abstract subtype materializes "
        "typed per-variant instances",
        "document",
        tpcs_narrow_to_abstract_subtype_materializes_typed_per_variant_instances,
    ),
    GraphStory(
        "m-value-object-001",
        "A nested equality predicate through a value-object attribute",
        "customer",
        customer_nested_eq_city_selects_matching_owners,
    ),
    GraphStory(
        "m-value-object-002",
        "A DEEP nested equality predicate, two levels into the composite",
        "customer",
        customer_deep_nested_eq_country_selects_the_matching_owner,
    ),
    GraphStory(
        "m-value-object-007",
        "A nested is-null presence test collapsing every not-present state",
        "customer",
        customer_nested_is_null_collapses_every_not_present_state,
    ),
    GraphStory(
        "m-value-object-015",
        "A to-many nested existence test (non-empty)",
        "customer",
        customer_to_many_nested_exists_is_a_nonempty_test,
    ),
    GraphStory(
        "m-value-object-016",
        "A to-many nested absence test folding every not-present state",
        "customer",
        customer_to_many_nested_not_exists_folds_every_not_present_state,
    ),
    GraphStory(
        "m-value-object-017",
        "An any-element predicate through a to-many nested member",
        "customer",
        customer_to_many_any_element_eq_matches_some_element,
    ),
    GraphStory(
        "m-value-object-019",
        "A scoped to-many predicate requiring ONE element to satisfy both fields",
        "customer",
        customer_to_many_scoped_exists_requires_one_element_to_satisfy_both,
    ),
    GraphStory(
        "m-value-object-023",
        "The whole nested composite materializes with its owner in one Database Call",
        "customer",
        customer_owner_materializes_its_whole_nested_composite,
    ),
    GraphStory(
        "m-value-object-024",
        "The same materialization rides a filtered owner read too",
        "customer",
        customer_owner_materializes_its_composite_under_a_filter,
    ),
    GraphStory(
        "m-read-planning-018",
        "A deep fetch materializes the child's own value-object document too",
        "customer",
        customer_locations_deep_fetch_materializes_the_child_document_too,
    ),
)

GRAPH_STORIES_BY_ID: Final[Mapping[str, GraphStory]] = {
    story.case_id: story for story in GRAPH_STORIES
}
