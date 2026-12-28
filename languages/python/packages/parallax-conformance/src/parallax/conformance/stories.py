from __future__ import annotations

import contextlib
import datetime as dt
import inspect
from collections.abc import Callable, Mapping
from dataclasses import dataclass
from decimal import Decimal
from typing import Final, Literal

from parallax.conformance import key_sequence_stories
from parallax.conformance.read_models import Balance
from parallax.conformance.scripted_clock import ScriptedClock
from parallax.conformance.story_models import Account, Order, OrderItem, Position, Wallet
from parallax.conformance.vo_models import (
    Address,
    Branch,
    Customer,
    CustomerAddress,
    CustomerGeo,
    CustomerPhone,
    Geo,
    Phone,
    Supplier,
)
from parallax.core.internal.entity import Entity
from parallax.core.internal.unit_work import Clock
from parallax.snapshot import ScopedDatabase, TxnContext

__all__ = ["WRITE_STORIES", "WRITE_STORIES_BY_ID", "WriteStory", "story_snippet"]

StoryKind = Literal["commit", "abort", "boundary"]


@dataclass(frozen=True, slots=True)
class WriteStory:
    """One executable public-API story mirroring a corpus write case.

    ``run`` returns the TYPED INSTANCES a story's own final observing find
    materialized (`Snapshot[T].results()`, instance-native grading) —
    never a rendered row: the real-Postgres runner (`test_story_run.py`)
    renders them to the physical-column-keyed row form (`instance_row`) at
    the grading seam, the SAME convention the read/graph stories already use.

    ``clock`` is an optional zero-argument
    :class:`~parallax.core.internal.unit_work.Clock` factory: a
    temporal writeSequence story needing successive distinct Transaction-Time
    instants across its own choreography (one corpus writeSequence entry, one
    flushing ``db.transact`` call, one Clock read each) sets it to something
    like ``lambda: ScriptedClock([...])``
    (:class:`~parallax.conformance.scripted_clock.ScriptedClock`) — a FACTORY,
    not a shared instance, so each harness consumer (the fake-port no-drift
    guard, the real-Postgres story runner) drives its own fresh clock rather
    than exhausting a script the other consumer already advanced. ``None``
    connects with no explicit clock at all —
    the system clock (`Database.connect`'s own default).

    ``model`` names the corpus model the story mirrors, which is also how a
    consumer reaches the Domain Model of Entity Classes to connect with
    (:data:`~parallax.conformance.class_models.MODELS`) — a story's own
    observing find materializes typed instances, so it needs the class-backed
    model rather than the ingested corpus descriptor."""

    case_id: str
    title: str
    kind: StoryKind
    model: str
    run: Callable[[ScopedDatabase], list[Entity] | None]
    clock: Callable[[], Clock] | None = None


def story_snippet(story: WriteStory) -> str:
    """The story's own source — the Usage Guide snippet that cannot drift."""
    return inspect.getsource(story.run).rstrip("\n")


def insert_then_read_your_own_write(db: ScopedDatabase) -> list[Entity]:
    def fn(tx: TxnContext) -> None:
        tx.insert(Account(id=7, owner="Newton", balance=Decimal("5.00")))

    db.transact(fn)
    return list(db.find(Account.where(Account.id == 7)).results())


def aborted_update_is_discarded(db: ScopedDatabase) -> list[Entity]:
    def doomed(tx: TxnContext) -> None:
        fetched = tx.find(Account.where(Account.id == 1)).result()
        tx.amend(fetched.edit(balance=Decimal("999.00")))
        tx.find(Account.where(Account.id == 1))
        raise RuntimeError("changed my mind")

    with contextlib.suppress(RuntimeError):
        db.transact(doomed)
    return list(db.find(Account.where(Account.id == 1)).results())


def fk_ordered_inserts(db: ScopedDatabase) -> None:
    def fn(tx: TxnContext) -> None:
        tx.insert(
            Order(
                id=100,
                name="Hopper",
                sku="X-1",
                qty=1,
                price=Decimal("9.99"),
                active=True,
                ordered_on=dt.date(2024, 7, 1),
            )
        )
        tx.insert(OrderItem(id=200, order_id=100, sku="X-1", quantity=3))

    db.transact(fn)


def callback_value_withheld_on_abort(db: ScopedDatabase) -> list[Entity]:
    def fn(tx: TxnContext) -> list[Entity]:
        current = tx.find(Account.where(Account.id == 1)).result()
        tx.amend(current.edit(balance=Decimal("175.00")))
        tx.find(Account.where(Account.id == 1))
        raise RuntimeError("abort")

    return db.transact(fn)


def keyed_amendment_observed_in_transaction(db: ScopedDatabase) -> list[Entity]:
    def fn(tx: TxnContext) -> list[Entity]:
        current = tx.find(Account.where(Account.id == 1)).result()
        tx.amend(current.edit(balance=Decimal("175.00")))
        return list(tx.find(Account.where(Account.id == 1)).results())

    return db.transact(fn)


def keyed_delete_observed_in_transaction(db: ScopedDatabase) -> list[Entity]:
    def fn(tx: TxnContext) -> list[Entity]:
        current = tx.find(Account.where(Account.id == 3)).result()
        tx.delete(current)
        return list(tx.find(Account.where(Account.id == 3)).results())

    return db.transact(fn)


def create_then_delete_a_parent_child_pair(db: ScopedDatabase) -> None:
    def create(tx: TxnContext) -> None:
        tx.insert(
            Order(
                id=100,
                name="Hopper",
                sku="X-1",
                qty=1,
                price=Decimal("9.99"),
                active=True,
                ordered_on=dt.date(2024, 7, 1),
            )
        )
        tx.insert(OrderItem(id=200, order_id=100, sku="X-1", quantity=3))

    def teardown(tx: TxnContext) -> None:
        item = tx.find(OrderItem.where(OrderItem.id == 200)).result()
        order = tx.find(Order.where(Order.id == 100)).result()
        tx.delete(item)
        tx.delete(order)

    db.transact(create)
    db.transact(teardown)


def one_flush_combined_mixed_verb_order(db: ScopedDatabase) -> list[Entity]:
    def fn(tx: TxnContext) -> list[Entity]:
        current = tx.find(Account.where(Account.id == 1)).result()
        deleted = tx.find(Account.where(Account.id == 3)).result()
        tx.insert(Account(id=9, owner="Noether", balance=Decimal("5.00")))
        tx.amend(current.edit(balance=Decimal("20.00")))
        tx.delete(deleted)
        return list(tx.find(Account.where(Account.balance < Decimal("50.00"))).results())

    return db.transact(fn)


def aborted_insert_never_becomes_durable(db: ScopedDatabase) -> list[Entity]:
    def doomed(tx: TxnContext) -> None:
        tx.insert(Account(id=7, owner="Newton", balance=Decimal("5.00")))
        raise RuntimeError("abort")

    with contextlib.suppress(RuntimeError):
        db.transact(doomed)
    return list(db.find(Account.where(Account.id == 7)).results())


def aborted_delete_leaves_the_row_standing(db: ScopedDatabase) -> list[Entity]:
    def doomed(tx: TxnContext) -> None:
        current = tx.find(Account.where(Account.id == 3)).result()
        tx.delete(current)
        tx.find(Account.where(Account.id == 3))
        raise RuntimeError("abort")

    with contextlib.suppress(RuntimeError):
        db.transact(doomed)
    return list(db.find(Account.where(Account.id == 3)).results())


def transaction_time_only_insert_opens_a_current_milestone(db: ScopedDatabase) -> None:
    def fn(tx: TxnContext) -> None:
        tx.insert(Balance(id=1, acct_num="A", value=Decimal("100.00")))

    db.transact(fn)


def transaction_time_only_terminate_closes_the_current_milestone(db: ScopedDatabase) -> None:
    def insert(tx: TxnContext) -> None:
        tx.insert(Balance(id=1, acct_num="A", value=Decimal("100.00")))

    def close(tx: TxnContext) -> None:
        current = tx.find(Balance.where(Balance.id == 1)).result()
        tx.terminate(current)

    db.transact(insert)
    db.transact(close)


def transaction_time_only_reinsertion_at_the_terminating_instant_is_adjacent(
    db: ScopedDatabase,
) -> None:
    def insert(tx: TxnContext) -> None:
        tx.insert(Balance(id=1, acct_num="A", value=Decimal("100.00")))

    def close(tx: TxnContext) -> None:
        current = tx.find(Balance.where(Balance.id == 1)).result()
        tx.terminate(current)

    def reopen(tx: TxnContext) -> None:
        tx.insert(Balance(id=1, acct_num="A", value=Decimal("120.00")))

    db.transact(insert)
    db.transact(close)
    db.transact(reopen)


def transaction_time_only_chain_update_via_a_sparse_copy(db: ScopedDatabase) -> None:
    def insert(tx: TxnContext) -> None:
        tx.insert(Balance(id=1, acct_num="A", value=Decimal("100.00")))

    def update(tx: TxnContext) -> None:
        current = tx.find(Balance.where(Balance.id == 1)).result()
        tx.amend(current.edit(value=Decimal("150.00")))

    db.transact(insert)
    db.transact(update)


def transaction_time_only_chain_update_carries_every_new_attribute(db: ScopedDatabase) -> None:
    def insert(tx: TxnContext) -> None:
        tx.insert(Balance(id=1, acct_num="A", value=Decimal("100.00")))

    def update(tx: TxnContext) -> None:
        current = tx.find(Balance.where(Balance.id == 1)).result()
        tx.amend(current.edit(acct_num="B", value=Decimal("250.00")))

    db.transact(insert)
    db.transact(update)


def transaction_time_only_chain_update_from_existing_history(db: ScopedDatabase) -> None:
    def update(tx: TxnContext) -> None:
        current = tx.find(Balance.where(Balance.id == 1)).result()
        tx.amend(current.edit(value=Decimal("175.00")))

    db.transact(update)


def transaction_time_only_target_replacement_gates_on_the_callers_milestone(
    db: ScopedDatabase,
) -> None:
    def insert(tx: TxnContext) -> None:
        tx.insert(Balance(id=1, acct_num="A", value=Decimal("100.00")))

    def replace(tx: TxnContext) -> None:
        tx.replace_if(
            Balance(id=1, acct_num="B", value=Decimal("150.00")),
            tx_start=dt.datetime(2024, 1, 1, tzinfo=dt.UTC),
        )

    db.transact(insert, concurrency="optimistic")
    db.transact(replace, concurrency="optimistic")


def transaction_time_only_target_termination_gates_on_the_callers_milestone(
    db: ScopedDatabase,
) -> None:
    def insert(tx: TxnContext) -> None:
        tx.insert(Balance(id=1, acct_num="A", value=Decimal("100.00")))

    def terminate(tx: TxnContext) -> None:
        tx.terminate_if(Balance, key=1, tx_start=dt.datetime(2024, 1, 1, tzinfo=dt.UTC))

    db.transact(insert, concurrency="optimistic")
    db.transact(terminate, concurrency="optimistic")


def versioned_update_advances_the_version_ungated_in_locking_mode(db: ScopedDatabase) -> None:
    def fn(tx: TxnContext) -> None:
        current = tx.find(Account.where(Account.id == 2)).result()
        tx.amend(current.edit(balance=Decimal("500.00")))

    db.transact(fn, concurrency="locking")


def target_amendment_gates_on_the_callers_version(db: ScopedDatabase) -> None:
    def fn(tx: TxnContext) -> None:
        tx.amend_if(Account, Account.balance.set(Decimal("250.00")), key=2, version=1)

    db.transact(fn, concurrency="optimistic")


def target_replacement_states_every_writable_member(db: ScopedDatabase) -> None:
    def fn(tx: TxnContext) -> None:
        tx.replace_if(Account(id=3, owner="Hopper", balance=Decimal("12.00")), version=1)

    db.transact(fn, concurrency="optimistic")


def target_deletion_gates_on_the_callers_version(db: ScopedDatabase) -> None:
    def fn(tx: TxnContext) -> None:
        tx.delete_if(Account, key=2, version=1)

    db.transact(fn, concurrency="optimistic")


def locking_target_deletion_reads_its_row_under_the_shared_lock(db: ScopedDatabase) -> None:
    def fn(tx: TxnContext) -> None:
        tx.delete_if(Account, key=1, version=1)

    db.transact(fn, concurrency="locking")


def wallet_predicate_delete_is_readless(db: ScopedDatabase) -> list[Entity]:
    def fn(tx: TxnContext) -> None:
        deleted = tx.delete_where(Wallet.where(Wallet.balance < Decimal("200.00")))
        assert deleted == 2

    db.transact(fn)
    return list(db.find(Wallet.where(Wallet.balance < Decimal("200.00"))).results())


def wallet_predicate_amend_is_readless(db: ScopedDatabase) -> list[Entity]:
    def fn(tx: TxnContext) -> None:
        amended = tx.amend_where(
            Wallet.where(Wallet.balance < Decimal("200.00")),
            Wallet.balance.set(Decimal("150.00")),
            Wallet.owner.set("Updated"),
        )
        assert amended == 2

    db.transact(fn)
    return list(db.find(Wallet.where(Wallet.owner == "Updated")).results())


def bitemporal_insert_until_opens_one_bounded_rectangle(db: ScopedDatabase) -> None:
    def fn(tx: TxnContext) -> None:
        tx.insert(
            Position(id=1, acct_num="A", value=Decimal("100.00")),
            valid_from=dt.datetime(2024, 3, 1, tzinfo=dt.UTC),
            until=dt.datetime(2024, 9, 1, tzinfo=dt.UTC),
        )

    db.transact(fn)


def bitemporal_insert_meeting_current_coverage_in_valid_time_is_adjacent(
    db: ScopedDatabase,
) -> None:
    def first(tx: TxnContext) -> None:
        tx.insert(
            Position(id=1, acct_num="A", value=Decimal("100.00")),
            valid_from=dt.datetime(2024, 3, 1, tzinfo=dt.UTC),
            until=dt.datetime(2024, 9, 1, tzinfo=dt.UTC),
        )

    def adjacent(tx: TxnContext) -> None:
        tx.insert(
            Position(id=1, acct_num="A", value=Decimal("150.00")),
            valid_from=dt.datetime(2024, 9, 1, tzinfo=dt.UTC),
            until=dt.datetime(2024, 12, 1, tzinfo=dt.UTC),
        )

    db.transact(first)
    db.transact(adjacent)


def bitemporal_plain_update_splits_head_and_new_tail(db: ScopedDatabase) -> None:
    def insert(tx: TxnContext) -> None:
        tx.insert(
            Position(id=1, acct_num="A", value=Decimal("100.00")),
            valid_from=dt.datetime(2024, 1, 1, tzinfo=dt.UTC),
        )

    def correct(tx: TxnContext) -> None:
        current = tx.find(
            Position.where(Position.id == 1).as_of(
                valid_time=dt.datetime(2024, 6, 1, tzinfo=dt.UTC)
            )
        ).result()
        tx.amend(current.edit(value=Decimal("200.00")))

    db.transact(insert)
    db.transact(correct)


def bitemporal_plain_insert_opens_a_fully_current_rectangle(db: ScopedDatabase) -> None:
    def fn(tx: TxnContext) -> None:
        tx.insert(
            Position(id=1, acct_num="A", value=Decimal("100.00")),
            valid_from=dt.datetime(2024, 1, 1, tzinfo=dt.UTC),
        )

    db.transact(fn)


def bitemporal_amend_until_splits_head_middle_tail(db: ScopedDatabase) -> None:
    def insert(tx: TxnContext) -> None:
        tx.insert(
            Position(id=1, acct_num="A", value=Decimal("100.00")),
            valid_from=dt.datetime(2024, 1, 1, tzinfo=dt.UTC),
        )

    def split(tx: TxnContext) -> None:
        current = tx.find(
            Position.where(Position.id == 1).as_of(
                valid_time=dt.datetime(2024, 3, 1, tzinfo=dt.UTC)
            )
        ).result()
        tx.amend(
            current.edit(value=Decimal("200.00")),
            until=dt.datetime(2024, 9, 1, tzinfo=dt.UTC),
        )

    db.transact(insert)
    db.transact(split)


def bitemporal_target_amendment_gates_on_the_callers_milestone(db: ScopedDatabase) -> None:
    def insert(tx: TxnContext) -> None:
        tx.insert(
            Position(id=1, acct_num="A", value=Decimal("100.00")),
            valid_from=dt.datetime(2024, 1, 1, tzinfo=dt.UTC),
        )

    def patch(tx: TxnContext) -> None:
        tx.amend_if(
            Position,
            Position.value.set(Decimal("200.00")),
            key=1,
            valid_from=dt.datetime(2024, 3, 1, tzinfo=dt.UTC),
            until=dt.datetime(2024, 9, 1, tzinfo=dt.UTC),
            tx_start=dt.datetime(2024, 1, 1, tzinfo=dt.UTC),
        )

    db.transact(insert, concurrency="optimistic")
    db.transact(patch, concurrency="optimistic")


def bitemporal_target_replacement_acquires_its_start_under_locking(db: ScopedDatabase) -> None:
    def insert(tx: TxnContext) -> None:
        tx.insert(
            Position(id=1, acct_num="A", value=Decimal("100.00")),
            valid_from=dt.datetime(2024, 1, 1, tzinfo=dt.UTC),
        )

    def replace(tx: TxnContext) -> None:
        tx.replace_if(
            Position(id=1, acct_num="B", value=Decimal("300.00")),
            valid_from=dt.datetime(2024, 3, 1, tzinfo=dt.UTC),
            tx_start=dt.datetime(2024, 1, 1, tzinfo=dt.UTC),
        )

    db.transact(insert, concurrency="locking")
    db.transact(replace, concurrency="locking")


def a_close_settles_against_the_milestone_its_own_find_observed(db: ScopedDatabase) -> None:
    def fn(tx: TxnContext) -> None:
        head = tx.find(
            Position.where(Position.id == 1).as_of(
                valid_time=dt.datetime(2024, 3, 1, tzinfo=dt.UTC)
            )
        ).result()
        tx.find(
            Position.where(Position.id == 1).as_of(
                valid_time=dt.datetime(2024, 9, 1, tzinfo=dt.UTC)
            )
        ).result()
        tx.amend(head.edit(value=Decimal("150.00")))

    db.transact(fn, concurrency="optimistic")


def supplier_transaction_time_only_chain_update_carries_the_document(db: ScopedDatabase) -> None:
    def insert(tx: TxnContext) -> None:
        tx.insert(
            Supplier(
                id=1,
                name="Nordic Foods",
                address=Address(
                    street="1 Old Street",
                    city="Oslo",
                    geo=Geo(country="NO"),
                    phones=(Phone(type="home", number="555-0100"),),
                ),
            )
        )

    def update(tx: TxnContext) -> None:
        current = tx.find(Supplier.where(Supplier.id == 1)).result()
        tx.amend(
            current.edit(
                address=Address(
                    street="2 New Avenue",
                    city="Bergen",
                    geo=Geo(country="NO"),
                    phones=(
                        Phone(type="work", number="555-0200"),
                        Phone(type="home", number="555-0201"),
                    ),
                )
            )
        )

    db.transact(insert)
    db.transact(update)


def branch_bitemporal_rectangle_split_carries_the_document(db: ScopedDatabase) -> None:
    def insert(tx: TxnContext) -> None:
        tx.insert(
            Branch(
                id=1,
                name="Central Branch",
                address=Address(
                    street="10 Old Road",
                    city="Helsinki",
                    geo=Geo(country="FI"),
                    phones=(Phone(type="main", number="555-1000"),),
                ),
            ),
            valid_from=dt.datetime(2024, 1, 1, tzinfo=dt.UTC),
        )

    def split(tx: TxnContext) -> None:
        current = tx.find(
            Branch.where(Branch.id == 1).as_of(valid_time=dt.datetime(2024, 3, 1, tzinfo=dt.UTC))
        ).result()
        tx.amend(
            current.edit(
                address=Address(
                    street="30 New Road",
                    city="Tampere",
                    geo=Geo(country="FI"),
                    phones=(
                        Phone(type="main", number="555-3000"),
                        Phone(type="fax", number="555-3001"),
                    ),
                )
            ),
            until=dt.datetime(2024, 9, 1, tzinfo=dt.UTC),
        )

    db.transact(insert)
    db.transact(split)


def customer_insert_carries_the_whole_address_document(db: ScopedDatabase) -> None:
    def fn(tx: TxnContext) -> None:
        tx.insert(
            Customer(
                id=100,
                name="Solveig",
                address=CustomerAddress(
                    street="12 Aurora Ave",
                    city="Tromso",
                    geo=CustomerGeo(country="NO"),
                    phones=(
                        CustomerPhone(type="home", number="555-0001"),
                        CustomerPhone(type="work", number="555-0002"),
                    ),
                ),
            )
        )

    db.transact(fn)


def customer_update_replaces_the_whole_address_document(db: ScopedDatabase) -> None:
    def insert(tx: TxnContext) -> None:
        tx.insert(
            Customer(
                id=200,
                name="Ingrid",
                address=CustomerAddress(
                    street="3 Old Road",
                    city="Bergen",
                    geo=CustomerGeo(country="NO"),
                    phones=(CustomerPhone(type="home", number="555-1111"),),
                ),
            )
        )

    def replace(tx: TxnContext) -> None:
        current = tx.find(Customer.where(Customer.id == 200)).result()
        tx.amend(
            current.edit(
                address=CustomerAddress(
                    street="9 New Way",
                    city="Stavanger",
                    phones=(CustomerPhone(type="work", number="555-2222"),),
                )
            )
        )

    db.transact(insert)
    db.transact(replace)


def customer_update_nulls_the_address_document_out(db: ScopedDatabase) -> None:
    def insert(tx: TxnContext) -> None:
        tx.insert(
            Customer(
                id=300,
                name="Bjorn",
                address=CustomerAddress(
                    street="7 Fjord Vei", city="Alesund", geo=CustomerGeo(country="NO")
                ),
            )
        )

    def null_out(tx: TxnContext) -> None:
        current = tx.find(Customer.where(Customer.id == 300)).result()
        tx.amend(current.edit(address=None))

    db.transact(insert)
    db.transact(null_out)


def _temporal_write_001_clock() -> Clock:
    return ScriptedClock([dt.datetime(2024, 1, 1, tzinfo=dt.UTC)])


def _temporal_write_002_clock() -> Clock:
    return ScriptedClock(
        [dt.datetime(2024, 1, 1, tzinfo=dt.UTC), dt.datetime(2024, 6, 1, tzinfo=dt.UTC)]
    )


def _temporal_write_003_clock() -> Clock:
    return ScriptedClock(
        [dt.datetime(2024, 1, 1, tzinfo=dt.UTC), dt.datetime(2024, 8, 1, tzinfo=dt.UTC)]
    )


def _temporal_write_084_clock() -> Clock:
    return ScriptedClock(
        [
            dt.datetime(2024, 1, 1, tzinfo=dt.UTC),
            dt.datetime(2024, 8, 1, tzinfo=dt.UTC),
            dt.datetime(2024, 8, 1, tzinfo=dt.UTC),
        ]
    )


def _temporal_write_085_clock() -> Clock:
    return ScriptedClock(
        [dt.datetime(2024, 1, 1, tzinfo=dt.UTC), dt.datetime(2024, 2, 1, tzinfo=dt.UTC)]
    )


def _temporal_write_005_clock() -> Clock:
    return ScriptedClock([dt.datetime(2024, 9, 1, tzinfo=dt.UTC)])


def _temporal_write_019_clock() -> Clock:
    return ScriptedClock([dt.datetime(2024, 1, 1, tzinfo=dt.UTC)])


def _temporal_write_017_clock() -> Clock:
    return ScriptedClock(
        [dt.datetime(2024, 1, 1, tzinfo=dt.UTC), dt.datetime(2024, 2, 15, tzinfo=dt.UTC)]
    )


def _temporal_write_022_clock() -> Clock:
    return ScriptedClock(
        [dt.datetime(2024, 1, 1, tzinfo=dt.UTC), dt.datetime(2024, 7, 1, tzinfo=dt.UTC)]
    )


def _temporal_write_025_clock() -> Clock:
    return ScriptedClock([dt.datetime(2024, 1, 1, tzinfo=dt.UTC)])


def _unit_work_015_clock() -> Clock:
    return ScriptedClock([dt.datetime(2024, 10, 1, tzinfo=dt.UTC)])


def _value_object_032_clock() -> Clock:
    return ScriptedClock(
        [dt.datetime(2024, 1, 1, tzinfo=dt.UTC), dt.datetime(2024, 6, 1, tzinfo=dt.UTC)]
    )


def _pk_gen_014_clock() -> Clock:
    return ScriptedClock([dt.datetime(2024, 5, 1, tzinfo=dt.UTC)])


def _value_object_033_clock() -> Clock:
    return ScriptedClock(
        [dt.datetime(2024, 1, 1, tzinfo=dt.UTC), dt.datetime(2024, 2, 15, tzinfo=dt.UTC)]
    )


WRITE_STORIES: Final[tuple[WriteStory, ...]] = (
    WriteStory(
        "m-unit-work-001",
        "Insert, then read your own write",
        "commit",
        "account",
        insert_then_read_your_own_write,
    ),
    WriteStory(
        "m-unit-work-002",
        "An aborted update is discarded",
        "abort",
        "account",
        aborted_update_is_discarded,
    ),
    WriteStory(
        "m-unit-work-003",
        "Foreign-key-ordered inserts in one transaction",
        "commit",
        "orders",
        fk_ordered_inserts,
    ),
    WriteStory(
        "m-unit-work-004",
        "The callback value is withheld on abort",
        "boundary",
        "account",
        callback_value_withheld_on_abort,
    ),
    WriteStory(
        "m-unit-work-005",
        "Keyed amendment, observed in-transaction",
        "commit",
        "account",
        keyed_amendment_observed_in_transaction,
    ),
    WriteStory(
        "m-unit-work-006",
        "Keyed delete, observed in-transaction",
        "commit",
        "account",
        keyed_delete_observed_in_transaction,
    ),
    WriteStory(
        "m-unit-work-007",
        "Create, then later delete, a parent/child pair",
        "commit",
        "orders",
        create_then_delete_a_parent_child_pair,
    ),
    WriteStory(
        "m-unit-work-009",
        "One flush, combined mixed-verb order",
        "commit",
        "account",
        one_flush_combined_mixed_verb_order,
    ),
    WriteStory(
        "m-unit-work-011",
        "An aborted insert never becomes durable",
        "abort",
        "account",
        aborted_insert_never_becomes_durable,
    ),
    WriteStory(
        "m-unit-work-012",
        "An aborted delete leaves the row standing",
        "abort",
        "account",
        aborted_delete_leaves_the_row_standing,
    ),
    WriteStory(
        "m-temporal-write-001",
        "Transaction-Time-Only insert opens a current milestone",
        "commit",
        "balance",
        transaction_time_only_insert_opens_a_current_milestone,
        clock=_temporal_write_001_clock,
    ),
    WriteStory(
        "m-temporal-write-002",
        "Transaction-Time-Only chain update via a sparse edited copy",
        "commit",
        "balance",
        transaction_time_only_chain_update_via_a_sparse_copy,
        clock=_temporal_write_002_clock,
    ),
    WriteStory(
        "m-temporal-write-003",
        "Transaction-Time-Only terminate closes the current milestone",
        "commit",
        "balance",
        transaction_time_only_terminate_closes_the_current_milestone,
        clock=_temporal_write_003_clock,
    ),
    WriteStory(
        "m-temporal-write-084",
        "Transaction-Time-Only reinsertion at the terminating instant is adjacent",
        "commit",
        "balance",
        transaction_time_only_reinsertion_at_the_terminating_instant_is_adjacent,
        clock=_temporal_write_084_clock,
    ),
    WriteStory(
        "m-temporal-write-004",
        "Transaction-Time-Only chain update carries every new attribute",
        "commit",
        "balance",
        transaction_time_only_chain_update_carries_every_new_attribute,
        clock=_temporal_write_002_clock,
    ),
    WriteStory(
        "m-temporal-write-005",
        "Transaction-Time-Only chain update starting from existing history",
        "commit",
        "balance",
        transaction_time_only_chain_update_from_existing_history,
        clock=_temporal_write_005_clock,
    ),
    WriteStory(
        "m-temporal-write-016",
        "A Transaction-Time-Only target replacement gates on its caller's milestone",
        "commit",
        "balance",
        transaction_time_only_target_replacement_gates_on_the_callers_milestone,
        clock=_temporal_write_002_clock,
    ),
    WriteStory(
        "m-temporal-write-069",
        "A Transaction-Time-Only target termination gates on its caller's milestone",
        "commit",
        "balance",
        transaction_time_only_target_termination_gates_on_the_callers_milestone,
        clock=_temporal_write_002_clock,
    ),
    WriteStory(
        "m-concurrency-002",
        "Versioned update advances the version ungated in locking mode",
        "commit",
        "account",
        versioned_update_advances_the_version_ungated_in_locking_mode,
    ),
    WriteStory(
        "m-concurrency-027",
        "A target amendment states its key and the version its caller last observed",
        "commit",
        "account",
        target_amendment_gates_on_the_callers_version,
    ),
    WriteStory(
        "m-concurrency-028",
        "A target replacement states the object's whole writable state",
        "commit",
        "account",
        target_replacement_states_every_writable_member,
    ),
    WriteStory(
        "m-concurrency-039",
        "A target deletion states its key and the version its caller last observed",
        "commit",
        "account",
        target_deletion_gates_on_the_callers_version,
    ),
    WriteStory(
        "m-concurrency-040",
        "A Locking target deletion reads its row under the shared lock",
        "commit",
        "account",
        locking_target_deletion_reads_its_row_under_the_shared_lock,
    ),
    WriteStory(
        "m-predicate-write-005",
        "A predicate-selected delete over an unversioned entity is readless",
        "commit",
        "wallet",
        wallet_predicate_delete_is_readless,
    ),
    WriteStory(
        "m-predicate-write-006",
        "A predicate-selected amendment over an unversioned entity is readless",
        "commit",
        "wallet",
        wallet_predicate_amend_is_readless,
    ),
    WriteStory(
        "m-temporal-write-017",
        "Bitemporal amend-until splits head/middle/tail",
        "commit",
        "position",
        bitemporal_amend_until_splits_head_middle_tail,
        clock=_temporal_write_017_clock,
    ),
    WriteStory(
        "m-temporal-write-042",
        "A bitemporal target amendment states its window and its caller's milestone",
        "commit",
        "position",
        bitemporal_target_amendment_gates_on_the_callers_milestone,
        clock=_temporal_write_017_clock,
    ),
    WriteStory(
        "m-temporal-write-043",
        "A Locking bitemporal target replacement reads its start under the shared lock",
        "commit",
        "position",
        bitemporal_target_replacement_acquires_its_start_under_locking,
        clock=_temporal_write_002_clock,
    ),
    WriteStory(
        "m-temporal-write-019",
        "Bitemporal insert-until opens one bounded rectangle",
        "commit",
        "position",
        bitemporal_insert_until_opens_one_bounded_rectangle,
        clock=_temporal_write_019_clock,
    ),
    WriteStory(
        "m-temporal-write-085",
        "Bitemporal insert meeting current coverage in Valid Time is adjacent",
        "commit",
        "position",
        bitemporal_insert_meeting_current_coverage_in_valid_time_is_adjacent,
        clock=_temporal_write_085_clock,
    ),
    WriteStory(
        "m-temporal-write-022",
        "Bitemporal plain update splits head and new tail",
        "commit",
        "position",
        bitemporal_plain_update_splits_head_and_new_tail,
        clock=_temporal_write_022_clock,
    ),
    WriteStory(
        "m-temporal-write-025",
        "Bitemporal plain insert opens a fully-current rectangle",
        "commit",
        "position",
        bitemporal_plain_insert_opens_a_fully_current_rectangle,
        clock=_temporal_write_025_clock,
    ),
    WriteStory(
        "m-unit-work-015",
        "A close settles against the milestone its own find observed",
        "commit",
        "position",
        a_close_settles_against_the_milestone_its_own_find_observed,
        clock=_unit_work_015_clock,
    ),
    WriteStory(
        "m-value-object-032",
        "Supplier Transaction-Time-Only chain update carries the address document",
        "commit",
        "supplier",
        supplier_transaction_time_only_chain_update_carries_the_document,
        clock=_value_object_032_clock,
    ),
    WriteStory(
        "m-value-object-033",
        "Branch bitemporal rectangle split carries the address document",
        "commit",
        "branch",
        branch_bitemporal_rectangle_split_carries_the_document,
        clock=_value_object_033_clock,
    ),
    WriteStory(
        "m-value-object-025",
        "Customer insert carries the whole address document atomically",
        "commit",
        "customer",
        customer_insert_carries_the_whole_address_document,
    ),
    WriteStory(
        "m-value-object-026",
        "Customer update replaces the whole address document",
        "commit",
        "customer",
        customer_update_replaces_the_whole_address_document,
    ),
    WriteStory(
        "m-value-object-027",
        "Customer update nulls the address document out",
        "commit",
        "customer",
        customer_update_nulls_the_address_document_out,
    ),
    WriteStory(
        "m-pk-gen-004",
        "A keyless insert takes the one key a block of one holds",
        "commit",
        "pk-sequence",
        key_sequence_stories.a_block_of_one_holds_one_key,
    ),
    WriteStory(
        "m-pk-gen-005",
        "Each transaction reserves the next block of one",
        "commit",
        "pk-sequence",
        key_sequence_stories.each_transaction_reserves_the_next_block,
    ),
    WriteStory(
        "m-pk-gen-006",
        "A first reservation answers the initial value",
        "commit",
        "pk-sequence",
        key_sequence_stories.a_reservation_answers_its_initial_value,
    ),
    WriteStory(
        "m-pk-gen-007",
        "Each reservation of a block of one advances by the stride",
        "commit",
        "pk-sequence",
        key_sequence_stories.each_reservation_of_a_block_of_one_advances_by_the_stride,
    ),
    WriteStory(
        "m-pk-gen-008",
        "Keyless drafts take keys from one reserved block",
        "commit",
        "pk-sequence",
        key_sequence_stories.keyless_drafts_take_keys_from_one_reserved_block,
    ),
    WriteStory(
        "m-pk-gen-009",
        "The draft that exhausts a block refills the reservation",
        "commit",
        "pk-sequence",
        key_sequence_stories.the_fourth_draft_refills_the_reservation,
    ),
    WriteStory(
        "m-pk-gen-010",
        "An unused remainder of a block is abandoned",
        "commit",
        "pk-sequence",
        key_sequence_stories.an_unused_remainder_of_a_block_is_abandoned,
    ),
    WriteStory(
        "m-pk-gen-011",
        "A stride spaces the keys of a block",
        "commit",
        "pk-sequence",
        key_sequence_stories.a_stride_spaces_the_keys_of_a_block,
    ),
    WriteStory(
        "m-pk-gen-012",
        "Each unit of work reserves the next strided block",
        "commit",
        "pk-sequence",
        key_sequence_stories.each_unit_of_work_reserves_the_next_strided_block,
    ),
    WriteStory(
        "m-pk-gen-014",
        "A keyless Transaction-Time insert opens its milestone under its key",
        "commit",
        "pk-audit",
        key_sequence_stories.a_keyless_transaction_time_insert_opens_its_milestone_under_its_key,
        clock=_pk_gen_014_clock,
    ),
    WriteStory(
        "m-pk-gen-020",
        "Keyless drafts take keys ten apart from one block",
        "commit",
        "pk-key-sequence",
        key_sequence_stories.keyless_drafts_take_keys_ten_apart_from_one_block,
    ),
    WriteStory(
        "m-pk-gen-021",
        "Supplied keys spend nothing beside a keyless draft",
        "commit",
        "pk-sequence",
        key_sequence_stories.supplied_keys_spend_nothing_beside_a_keyless_draft,
    ),
    WriteStory(
        "m-pk-gen-022",
        "A block is clipped at the key range's end",
        "commit",
        "pk-sequence",
        key_sequence_stories.a_block_is_clipped_at_the_key_range_end,
    ),
)

WRITE_STORIES_BY_ID: Final[Mapping[str, WriteStory]] = {
    story.case_id: story for story in WRITE_STORIES
}
