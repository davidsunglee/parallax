from __future__ import annotations

import datetime as dt
from collections.abc import Callable
from dataclasses import dataclass
from decimal import Decimal
from typing import Any, Final

from parallax.conformance.dormant_position_document_models import Concept as DocumentConcept
from parallax.conformance.dormant_position_models import Concept
from parallax.conformance.graph_models import Coverage, InvoiceLine, Policy
from parallax.conformance.read_models import (
    Animal,
    CardPayment,
    DepositRate,
    Document,
    Dog,
    FinancialDocument,
    Folder,
    Invoice,
    Person,
)
from parallax.conformance.read_models import Balance as _Balance
from parallax.conformance.story_models import Account, Order, OrderItem, OrderStatus, Position
from parallax.core import LATEST, TX_TIME, ObjectQuery
from parallax.core.internal.concurrency import ConcurrencyPreference

__all__ = [
    "PAGE_STORIES",
    "READ_STORIES",
    "PageStory",
    "ReadStory",
    "read_story_snippet",
]


@dataclass(frozen=True, slots=True)
class ReadStory:
    """One case-driven idiomatic read example: build the statement, mirror one
    corpus ``read``-shape case whose oracle is ``then.rows``/``then.databaseCalls``.
    ``snippet`` is the bare ``query = ...`` reading every entry authors (a plain
    assignment, matching every other example's presentation) — kept alongside
    ``build`` rather than derived via ``inspect.getsource`` (a lambda's own
    source line would render the dict-literal/comma noise around it).
    :func:`read_story_snippet` is the Usage Guide's OWN rendered source: it
    layers the Concurrency Preference wrapper on top of ``snippet``, single-
    sourced from ``concurrency`` below rather than a second, independently-
    authored string.

    ``concurrency`` (the `m-concurrency` matrix's -046/-049 object-find pair) opts
    a story into the TRANSACTIONAL read half instead of
    the default non-transactional one: ``None`` (every other entry, unchanged)
    runs ``db.find(build())``; a declared mode runs
    ``db.transact(lambda tx: tx.find(build()), concurrency=...)`` — a
    participating `tx.find`, whose emitted SQL carries (or, `optimistic`,
    omits) the dialect's shared read-lock suffix per the SAME `m-concurrency`
    policy read planning applies production-side. `test_story_run.py`'s own generic
    runner branches on this SAME field to build the executed callable — the
    ONE place the mode is authored, flowing into both the rendered snippet
    (:func:`read_story_snippet`) and the execution, so neither can drift from
    the other."""

    case_id: str
    title: str
    model: str
    build: Callable[[], ObjectQuery[Any, Any]]
    snippet: str
    concurrency: ConcurrencyPreference | None = None


def read_story_snippet(story: ReadStory) -> str:
    """The story's rendered Usage Guide source: ``story.snippet``'s bare
    ``query = ...`` reading, PLUS — for a story whose own ``concurrency`` opts
    into the transactional read half — the SAME
    ``db.transact(lambda tx: tx.find(query), concurrency=...)`` wrapper
    `test_story_run.py`'s generic runner actually executes, rendered from
    that SAME field rather than a second, independently-typed copy of the
    mode (a `m-concurrency-046` vs. `-049`-style
    pair renders IDENTICALLY otherwise, hiding the one thing the pair
    exists to demonstrate)."""
    if story.concurrency is None:
        return story.snippet
    return (
        f"{story.snippet}\ndb.transact(lambda tx: tx.find(query), "
        f'concurrency="{story.concurrency}")'
    )


@dataclass(frozen=True, slots=True)
class PageStory:
    """One corpus page case read through the Typed ``page`` verb.

    ``query`` is the snippet's ``query = ...`` reading of what ``build`` returns, and
    ``concurrency`` opts the page into a ``db.transact`` attempt of that mode.
    """

    case_id: str
    title: str
    build: Callable[[], ObjectQuery[Any, Any]]
    query: str
    size: int
    offset: int
    concurrency: ConcurrencyPreference | None = None

    @property
    def snippet(self) -> str:
        page = f"page(query, size={self.size}, offset={self.offset})"
        if self.concurrency is None:
            return f"{self.query}\nresult = db.{page}"
        return (
            f"{self.query}\n"
            f'result = db.transact(lambda tx: tx.{page}, concurrency="{self.concurrency}")'
        )


_ACCOUNTS = "query = Account.where(Account.all)"
_LIMITED_ACCOUNTS = "query = Account.where(Account.all).limit(2)"
_LATEST_LINES = "query = InvoiceLine.where(InvoiceLine.invoice_id == 100).as_of(tx_time=LATEST)"

PAGE_STORIES: Final = (
    PageStory(
        "m-read-delivery-002",
        "Read the first page",
        lambda: Account.where(Account.all),
        _ACCOUNTS,
        size=2,
        offset=0,
    ),
    PageStory(
        "m-read-delivery-003",
        "Read a middle page",
        lambda: Account.where(Account.all),
        _ACCOUNTS,
        size=1,
        offset=1,
    ),
    PageStory(
        "m-read-delivery-004",
        "Read an exactly full final page",
        lambda: Account.where(Account.all),
        _ACCOUNTS,
        size=2,
        offset=1,
    ),
    PageStory(
        "m-read-delivery-005",
        "Read past the end",
        lambda: Account.where(Account.all),
        _ACCOUNTS,
        size=2,
        offset=3,
    ),
    PageStory(
        "m-read-delivery-006",
        "Read within a limit",
        lambda: Account.where(Account.all).limit(2),
        _LIMITED_ACCOUNTS,
        size=2,
        offset=1,
    ),
    PageStory(
        "m-read-delivery-007",
        "Read at a spent limit",
        lambda: Account.where(Account.all).limit(2),
        _LIMITED_ACCOUNTS,
        size=2,
        offset=2,
    ),
    PageStory(
        "m-read-delivery-008",
        "Read a locking page",
        lambda: Account.where(Account.all),
        _ACCOUNTS,
        size=1,
        offset=1,
        concurrency="locking",
    ),
    PageStory(
        "m-read-delivery-009",
        "Page a query whose null placement decides the window",
        lambda: Order.where(Order.all).order_by(Order.active.desc(), Order.sku.asc().nulls_first()),
        "query = Order.where(Order.all).order_by(\n"
        "    Order.active.desc(), Order.sku.asc().nulls_first()\n"
        ")",
        size=2,
        offset=1,
    ),
    PageStory(
        "m-read-delivery-010",
        "Page a history, one milestone per root",
        lambda: InvoiceLine.where(InvoiceLine.invoice_id == 100).history(TX_TIME),
        "query = InvoiceLine.where(InvoiceLine.invoice_id == 100).history(TX_TIME)",
        size=1,
        offset=1,
    ),
    PageStory(
        "m-read-delivery-011",
        "Page a valid-time range at the latest transaction time",
        lambda: (
            Position.where(Position.id == 1)
            .as_of(tx_time=LATEST)
            .as_of_range(
                valid_time=(
                    dt.datetime(2024, 3, 1, tzinfo=dt.UTC),
                    dt.datetime(2024, 7, 1, tzinfo=dt.UTC),
                )
            )
        ),
        "query = Position.where(Position.id == 1).as_of(tx_time=LATEST).as_of_range(\n"
        "    valid_time=(datetime(2024, 3, 1, tzinfo=UTC), datetime(2024, 7, 1, tzinfo=UTC))\n"
        ")",
        size=1,
        offset=0,
    ),
    PageStory(
        "m-read-delivery-012",
        "Page roots and include their relationships",
        lambda: Order.where(Order.id.in_([1, 2, 42])).include(Order.items.statuses),
        "query = Order.where(Order.id.in_([1, 2, 42])).include(Order.items.statuses)",
        size=1,
        offset=1,
    ),
    PageStory(
        "m-read-delivery-017",
        "Read a locking page of a temporal entity",
        lambda: InvoiceLine.where(InvoiceLine.invoice_id == 100).as_of(tx_time=LATEST),
        _LATEST_LINES,
        size=1,
        offset=1,
        concurrency="locking",
    ),
    PageStory(
        "m-read-delivery-018",
        "Page a position with no composed concrete",
        lambda: Concept.where(Concept.all),
        "query = Concept.where(Concept.all)",
        size=2,
        offset=1,
    ),
)


READ_STORIES: Final[tuple[ReadStory, ...]] = (
    # -- m-predicate spellings + m-object-query orderBy, models/orders.yaml -- #
    ReadStory(
        "m-predicate-002",
        "Equality on the primary key",
        "orders",
        lambda: Order.where(Order.id == 42),
        "query = Order.where(Order.id == 42)",
    ),
    ReadStory(
        "m-predicate-009",
        "Is-null predicate",
        "orders",
        lambda: Order.where(Order.sku.is_null()),
        "query = Order.where(Order.sku.is_null())",
    ),
    ReadStory(
        "m-predicate-011",
        "SQL-pattern LIKE",
        "orders",
        lambda: Order.where(Order.sku.like("A-%")),
        'query = Order.where(Order.sku.like("A-%"))',
    ),
    ReadStory(
        "m-predicate-013",
        "Literal starts-with (wildcards escaped)",
        "orders",
        lambda: Order.where(Order.sku.starts_with("A-")),
        'query = Order.where(Order.sku.starts_with("A-"))',
    ),
    ReadStory(
        "m-predicate-018",
        "Membership (IN)",
        "orders",
        lambda: Order.where(Order.id.in_([1, 2, 42])),
        "query = Order.where(Order.id.in_([1, 2, 42]))",
    ),
    ReadStory(
        "m-predicate-020",
        "Conjoined filters (big-AND)",
        "orders",
        lambda: Order.where(Order.active.is_(True), Order.qty > 10),
        "query = Order.where(Order.active.is_(True), Order.qty > 10)",
    ),
    ReadStory(
        "m-predicate-021",
        "Disjunction with parentheses",
        "orders",
        lambda: Order.where((Order.qty < 10) | (Order.qty > 25)),
        "query = Order.where((Order.qty < 10) | (Order.qty > 25))",
    ),
    ReadStory(
        "m-predicate-024",
        "Grouped precedence — an OR under an AND",
        "orders",
        lambda: Order.where((Order.qty >= 25) | (Order.qty <= 5), Order.active.is_(True)),
        "query = Order.where((Order.qty >= 25) | (Order.qty <= 5), Order.active.is_(True))",
    ),
    ReadStory(
        "m-predicate-025",
        "Natural precedence — an AND under an OR (no group)",
        "orders",
        lambda: Order.where((Order.qty >= 25) | ((Order.qty <= 5) & Order.active.is_(True))),
        "query = Order.where((Order.qty >= 25) | ((Order.qty <= 5) & Order.active.is_(True)))",
    ),
    ReadStory(
        "m-object-query-003",
        "Ordering and limiting",
        "orders",
        lambda: Order.where(Order.all).order_by(Order.active.desc(), Order.qty.asc()).limit(2),
        "query = Order.where(Order.all).order_by(Order.active.desc(), Order.qty.asc()).limit(2)",
    ),
    # -- m-temporal-read, models/balance.yaml -------------------------------- #
    ReadStory(
        "m-temporal-read-003",
        "As-of read at a past instant",
        "balance",
        lambda: _Balance.where(_Balance.all).as_of(tx_time=dt.datetime(2024, 4, 1, tzinfo=dt.UTC)),
        "query = Balance.where(Balance.all).as_of(tx_time=datetime(2024, 4, 1, tzinfo=UTC))",
    ),
    # -- m-navigate (relationship existence), models/orders.yaml ------------- #
    ReadStory(
        "m-navigate-002",
        "Relationship occupancy (bare `.any()`)",
        "orders",
        lambda: Order.where(Order.items.any()),
        "query = Order.where(Order.items.any())",
    ),
    ReadStory(
        "m-navigate-003",
        "Relationship emptiness (bare `.none()`)",
        "orders",
        lambda: Order.where(Order.items.none()),
        "query = Order.where(Order.items.none())",
    ),
    ReadStory(
        "m-navigate-004",
        "Relationship quantifier with a predicate",
        "orders",
        lambda: Order.where(Order.items.any(OrderItem.quantity >= 4)),
        "query = Order.where(Order.items.any(OrderItem.quantity >= 4))",
    ),
    ReadStory(
        "m-navigate-026",
        "A relationship quantifier over a disjunction",
        "orders",
        lambda: Order.where(
            Order.items.any((OrderItem.sku == "A-100") | (OrderItem.sku == "B-200"))
        ),
        "query = Order.where(Order.items.any("
        '(OrderItem.sku == "A-100") | (OrderItem.sku == "B-200")))',
    ),
    ReadStory(
        "m-navigate-027",
        "No related element satisfies a disjunction",
        "orders",
        lambda: Order.where(
            Order.items.none((OrderItem.sku == "A-100") | (OrderItem.sku == "B-200"))
        ),
        "query = Order.where(Order.items.none("
        '(OrderItem.sku == "A-100") | (OrderItem.sku == "B-200")))',
    ),
    ReadStory(
        "m-navigate-006",
        "A navigation filter composed with a scalar predicate",
        "orders",
        lambda: Order.where(Order.items.none(), Order.active.is_(True)),
        "query = Order.where(Order.items.none(), Order.active.is_(True))",
    ),
    ReadStory(
        "m-navigate-008",
        "Nested relationship quantifiers",
        "orders",
        lambda: Order.where(Order.items.any(OrderItem.statuses.any(OrderStatus.code == "PACKED"))),
        "query = Order.where(Order.items.any("
        'OrderItem.statuses.any(OrderStatus.code == "PACKED")))',
    ),
    ReadStory(
        "m-navigate-007",
        "A field through a to-one relationship, guarded by its presence",
        "orders",
        lambda: OrderItem.where(OrderItem.order.exists() & (OrderItem.order.name == "Ada")),
        'query = OrderItem.where(OrderItem.order.exists() & (OrderItem.order.name == "Ada"))',
    ),
    ReadStory(
        "m-navigate-028",
        "A to-one relationship matching a predicate",
        "orders",
        lambda: OrderItem.where(OrderItem.order.exists(Order.name == "Ada")),
        'query = OrderItem.where(OrderItem.order.exists(Order.name == "Ada"))',
    ),
    ReadStory(
        "m-navigate-009",
        "Existence over a to-one (nullable) relationship",
        "orders",
        lambda: OrderStatus.where(OrderStatus.order_item.exists()),
        "query = OrderStatus.where(OrderStatus.order_item.exists())",
    ),
    ReadStory(
        "m-navigate-010",
        "A relationship emptiness over a nested occupancy",
        "orders",
        lambda: Order.where(Order.items.none(OrderItem.statuses.any())),
        "query = Order.where(Order.items.none(OrderItem.statuses.any()))",
    ),
    ReadStory(
        "m-navigate-011",
        "A field through a one-to-one relationship, guarded by its presence",
        "person",
        lambda: Person.where(Person.passport.exists() & (Person.passport.number == "P-AAA")),
        'query = Person.where(Person.passport.exists() & (Person.passport.number == "P-AAA"))',
    ),
    # -- m-navigate x m-temporal-read (per-hop as-of), models/policy.yaml ---- #
    ReadStory(
        "m-navigate-018",
        "A relationship quantifier across a temporal hop, explicitly pinned to latest",
        "policy",
        lambda: Policy.where(Policy.coverages.any(Coverage.amount >= Decimal("600.00"))).as_of(
            tx_time=LATEST, valid_time=LATEST
        ),
        'query = Policy.where(Policy.coverages.any(Coverage.amount >= Decimal("600.00")))'
        ".as_of(\n"
        "    tx_time=LATEST, valid_time=LATEST\n"
        ")",
    ),
    ReadStory(
        "m-navigate-023",
        "The same quantifier, selecting current Valid Time and defaulting Transaction Time",
        "policy",
        lambda: Policy.where(Policy.coverages.any(Coverage.amount >= Decimal("600.00"))).as_of(
            valid_time=LATEST
        ),
        (
            'query = Policy.where(Policy.coverages.any(Coverage.amount >= Decimal("600.00")))'
            ".as_of(\n"
            "    valid_time=LATEST\n"
            ")"
        ),
    ),
    # -- m-inheritance (TPH/TPCS rows reads), payment/document/animal.yaml --- #
    ReadStory(
        "m-inheritance-001",
        "Table-per-hierarchy concrete-target read",
        "payment",
        lambda: CardPayment.where(CardPayment.all),
        "query = CardPayment.where(CardPayment.all)",
    ),
    # `m-inheritance-003` (Payment abstract-root, `_type`),
    # `m-inheritance-013`/`-015` (Animal narrowed to Pet / an OR of Dog+Cat
    # branches), and `m-inheritance-052` (Document narrowed to
    # FinancialDocument) are DELIBERATELY absent: every one resolves to a
    # MULTI-concrete polymorphic position it must PROJECT (not merely
    # semi-join), and `db.find`'s instance-form materialization cannot
    # reproduce a flat `then.rows` comparison for that shape — a table-per-
    # hierarchy multi-concrete row's own typed instance carries only ITS OWN
    # concrete class's fields (never a sibling's nullable column the wire
    # row's superset includes), and a table-per-concrete-subtype union row's
    # instance likewise publishes only its own branch's fields. See
    # `api_suite.CASE_SKIP_REASONS` for the reasoned skip.
    ReadStory(
        "m-inheritance-005",
        "Table-per-concrete-subtype concrete read",
        "document",
        lambda: Invoice.where(Invoice.all),
        "query = Invoice.where(Invoice.all)",
    ),
    ReadStory(
        "m-inheritance-012",
        "A result narrowed to one concrete subtype, filtered by its own attribute",
        "animal",
        lambda: Animal.where(Animal.is_a(Dog, where=Dog.bark_volume > 3)),
        "query = Animal.where(Animal.is_a(Dog, where=Dog.bark_volume > 3))",
    ),
    ReadStory(
        "m-inheritance-070",
        "Polymorphic navigation over table-per-concrete-subtype (grouped OR)",
        "document",
        lambda: Folder.where(Folder.documents.any()),
        "query = Folder.where(Folder.documents.any())",
    ),
    ReadStory(
        "m-inheritance-071",
        "The same polymorphic navigation, narrowed to one abstract subtype",
        "document",
        lambda: Folder.where(Folder.documents.any(Document.is_a(FinancialDocument))),
        "query = Folder.where(Folder.documents.any(Document.is_a(FinancialDocument)))",
    ),
    ReadStory(
        "m-inheritance-100",
        "Table-per-concrete-subtype concrete-target read pinning an inherited root-owned axis",
        "rate",
        lambda: DepositRate.where(DepositRate.all).as_of(
            valid_time=LATEST, tx_time=dt.datetime(2024, 1, 15, tzinfo=dt.UTC)
        ),
        "query = DepositRate.where(DepositRate.all).as_of(\n"
        "    valid_time=LATEST, tx_time=datetime(2024, 1, 15, tzinfo=UTC)\n"
        ")",
    ),
    ReadStory(
        "m-inheritance-156",
        "A table-per-concrete-subtype position with no composed concrete reads no rows",
        "dormant-position-layout-twin-columns",
        lambda: Concept.where(Concept.all),
        "query = Concept.where(Concept.all)",
    ),
    ReadStory(
        "m-inheritance-157",
        "The same position under Relational Document Layout",
        "dormant-position-layout-twin-document",
        lambda: DocumentConcept.where(DocumentConcept.all),
        "query = Concept.where(Concept.all)",
    ),
    # -- m-read-delivery (whole-result delivery), account.yaml --------------- #
    ReadStory(
        "m-read-delivery-001",
        "A whole-result read delivers every selected row",
        "account",
        lambda: Account.where(Account.all),
        "query = Account.where(Account.all)",
    ),
    # -- m-concurrency (runtime object-find lock/omit pair), account.yaml ---- #
    ReadStory(
        "m-concurrency-046",
        "A locking-mode object find carries the shared read lock",
        "account",
        lambda: Account.where(Account.id == 2),
        "query = Account.where(Account.id == 2)",
        concurrency="locking",
    ),
    ReadStory(
        "m-concurrency-049",
        "An optimistic-mode object find omits the shared read lock",
        "account",
        lambda: Account.where(Account.id == 2),
        "query = Account.where(Account.id == 2)",
        concurrency="optimistic",
    ),
)
