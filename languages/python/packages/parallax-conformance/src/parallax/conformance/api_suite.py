from __future__ import annotations

import inspect
from collections import Counter
from collections.abc import Callable, Iterable, Iterator, Mapping
from dataclasses import dataclass
from typing import Final, Literal

from parallax.conformance import (
    boundary_runner,
    case_format,
    conflict_replay_stories,
    database_options_stories,
    edit_runner,
    execution_authority_stories,
    execution_lifecycle_stories,
    guide_authority_recipes,
    guide_error_recipes,
    guide_evolution_recipes,
    guide_recipes,
    read_only_stories,
    snapshot_recipes,
    source_admission_stories,
    target_write_stories,
    view_scenario_runner,
    write_value_runner,
)
from parallax.conformance.claim import SNAPSHOT_CLAIM, Claim
from parallax.conformance.forms import FORMS, Form
from parallax.conformance.graph_stories import (
    GRAPH_STORIES,
    GRAPH_STORIES_BY_ID,
    a_finite_transaction_time_pinned_view_is_read_only,
    graph_story_snippet,
)
from parallax.conformance.guide_models import (
    Address,
    BankTransfer,
    CardPayment,
    CreditLimit,
    Customer,
    Order,
    Payment,
    Price,
    Product,
    Shipment,
    Subscription,
    Supplier,
    Ticket,
    TicketNote,
)
from parallax.conformance.read_models import Balance
from parallax.conformance.read_stories import PAGE_STORIES, READ_STORIES, read_story_snippet
from parallax.conformance.stories import WRITE_STORIES, story_snippet
from parallax.conformance.story_models import Account, OrderStatus
from parallax.conformance.typed_queries import READS, WRITES

__all__ = [
    "EXAMPLES",
    "RECIPES",
    "Example",
    "Exercise",
    "PartitionError",
    "Placement",
    "Placements",
    "Recipe",
    "Unreachable",
    "active_slice",
    "authored_slice",
    "exercises",
    "partition",
    "render_partition",
    "unreachable",
]


@dataclass(frozen=True, slots=True)
class Example:
    """A documented idiomatic public-API example of one corpus case."""

    case_id: str
    title: str
    snippet: str


@dataclass(frozen=True, slots=True)
class Recipe:
    """A task-shaped public-API example executed by the snapshot recipe tests."""

    recipe_id: str
    title: str
    snippet: str


def _sources(*declarations: type | Callable[..., object]) -> str:
    return "\n\n\n".join(
        inspect.getsource(declaration).rstrip("\n") for declaration in declarations
    )


RECIPES: Final[list[Recipe]] = [
    Recipe(
        recipe_id="read-optional-relationships",
        title="Read optional relationships",
        snippet=(
            inspect.getsource(OrderStatus)
            + "\n\n"
            + inspect.getsource(snapshot_recipes.read_to_one_relationship_states)
        ),
    ),
    Recipe(
        recipe_id="publish-typed-result-as-wire",
        title="Publish a Typed result as Wire data",
        snippet=(
            inspect.getsource(Account)
            + "\n\n"
            + inspect.getsource(snapshot_recipes.publish_typed_read_as_wire)
        ),
    ),
    Recipe(
        recipe_id="condition-wire-write-on-read-milestone",
        title="Condition a Wire write on the milestone a read returned",
        snippet=(
            inspect.getsource(Balance)
            + "\n\n"
            + inspect.getsource(snapshot_recipes.condition_a_wire_write_on_the_milestone_it_read)
        ),
    ),
    Recipe(
        recipe_id="stream-results",
        title="Stream results",
        snippet=inspect.getsource(snapshot_recipes.stream_a_result_one_root_at_a_time),
    ),
    Recipe(
        recipe_id="getting-started-imports",
        title="Import what Getting started uses",
        snippet=(
            "import datetime as dt\n"
            "from decimal import Decimal\n"
            "\n"
            "from parallax.core import (\n"
            "    ONE_TO_MANY,\n"
            "    Attr,\n"
            "    DomainModel,\n"
            "    Entity,\n"
            "    Int32,\n"
            "    NoResultFound,\n"
            "    Password,\n"
            "    Rel,\n"
            "    TooManyResultsFound,\n"
            "    TxnOptions,\n"
            "    attr,\n"
            "    index,\n"
            "    rel,\n"
            ")\n"
            "from parallax.evolution import ABSENT, evolve, schema_delta\n"
            "from parallax.postgres import PostgresAdapter, PostgresBinding, PostgresEndpoint\n"
            "from parallax.snapshot import Database, ScopedDatabase, TxnContext, connect\n"
        ),
    ),
    Recipe(
        recipe_id="modeling-imports",
        title="Import what Modeling uses",
        snippet=(
            "import datetime as dt\n"
            "from decimal import Decimal\n"
            "\n"
            "from parallax.core import (\n"
            "    MANY_TO_ONE,\n"
            "    ONE_TO_MANY,\n"
            "    ONE_TO_ONE,\n"
            "    READ_ONLY,\n"
            "    TABLE_PER_CONCRETE_SUBTYPE,\n"
            "    AbstractRoot,\n"
            "    AbstractSubtype,\n"
            "    Attr,\n"
            "    Bitemporal,\n"
            "    ConcreteSubtype,\n"
            "    Document,\n"
            "    DomainModel,\n"
            "    Entity,\n"
            "    Int32,\n"
            "    KeySequence,\n"
            "    MetamodelValidationError,\n"
            "    Rel,\n"
            "    TablePerHierarchy,\n"
            "    TxTemporal,\n"
            "    UnloadedRelationshipError,\n"
            "    UsageError,\n"
            "    ValueObject,\n"
            "    attr,\n"
            "    desc,\n"
            "    index,\n"
            "    rel,\n"
            ")\n"
            "from parallax.postgres import PostgresBinding, PostgresLocation, PostgresTable\n"
            "from parallax.snapshot import ScopedDatabase, TxnContext\n"
        ),
    ),
    Recipe(
        recipe_id="reading-imports",
        title="Import what Reading and querying uses",
        snippet=(
            "import datetime as dt\n"
            "import json\n"
            "from decimal import Decimal\n"
            "from typing import TextIO\n"
            "\n"
            "from parallax.core import (\n"
            "    LATEST,\n"
            "    TX_TIME,\n"
            "    VALID_TIME,\n"
            "    Attr,\n"
            "    InvalidData,\n"
            "    InvalidDataError,\n"
            "    NoResultFound,\n"
            "    Pin,\n"
            "    TemporalBound,\n"
            "    TooManyResultsFound,\n"
            "    TxTemporal,\n"
            "    UnloadedRelationshipError,\n"
            "    UnsupportedError,\n"
            "    UsageError,\n"
            "    attr,\n"
            ")\n"
            "from parallax.snapshot import (\n"
            "    ReadOnlyTxnContext,\n"
            "    ScopedDatabase,\n"
            "    Snapshot,\n"
            "    TxnContext,\n"
            "    WireEntity,\n"
            "    is_view_loaded,\n"
            "    pin_of,\n"
            ")\n"
        ),
    ),
    Recipe(
        recipe_id="writing-imports",
        title="Import what Writing uses",
        snippet=(
            "import datetime as dt\n"
            "import json\n"
            "from decimal import Decimal\n"
            "\n"
            "from parallax.core import (\n"
            "    LATEST,\n"
            "    MANY_TO_ONE,\n"
            "    TX_TIME,\n"
            "    VALID_TIME,\n"
            "    Attr,\n"
            "    Bitemporal,\n"
            "    Edge,\n"
            "    Entity,\n"
            "    KeySequence,\n"
            "    NoResultFound,\n"
            "    Rel,\n"
            "    TemporalBound,\n"
            "    TxTemporal,\n"
            "    UnsupportedError,\n"
            "    UsageError,\n"
            "    WritePreconditionError,\n"
            "    attr,\n"
            "    rel,\n"
            ")\n"
            "from parallax.snapshot import ScopedDatabase, TxnContext, WireEntity, edge_of\n"
        ),
    ),
    Recipe(
        recipe_id="declare-customers-and-orders",
        title="Declare customers and their orders",
        snippet=_sources(Customer, Order),
    ),
    Recipe(
        recipe_id="declare-a-read-only-entity",
        title="Declare an entity Parallax only reads",
        snippet=_sources(Supplier, guide_recipes.rename_a_supplier),
    ),
    Recipe(
        recipe_id="declare-generated-keys",
        title="Declare keys a database sequence generates, two entities sharing one allocator",
        snippet=_sources(Ticket, TicketNote, guide_recipes.draft_a_ticket),
    ),
    Recipe(
        recipe_id="place-the-model-with-a-binding",
        title="Place a model's tables with a Database Binding, typed or from YAML",
        snippet=_sources(
            guide_recipes.the_shops_binding, guide_recipes.the_shops_binding_as_configured
        ),
    ),
    Recipe(
        recipe_id="create-tables-from-the-model",
        title="Create tables from the model",
        snippet=_sources(guide_recipes.table_statements),
    ),
    Recipe(
        recipe_id="connect-and-run-a-first-transaction",
        title="Connect and run a first transaction",
        snippet=_sources(
            guide_recipes.configure_the_database, guide_recipes.add_and_find_a_customer
        ),
    ),
    Recipe(
        recipe_id="filter-on-a-relationship",
        title="Filter on a relationship and load it",
        snippet=_sources(guide_recipes.customers_with_an_order_over),
    ),
    Recipe(
        recipe_id="read-through-wire",
        title="Run the same read through Wire",
        snippet=_sources(guide_recipes.customers_with_an_order_over_as_wire),
    ),
    Recipe(
        recipe_id="insert-and-amend-in-one-transaction",
        title="Insert and amend in one transaction",
        snippet=_sources(guide_recipes.place_an_order),
    ),
    Recipe(
        recipe_id="read-as-of-a-past-instant",
        title="Read what the database recorded at a past instant",
        snippet=_sources(CreditLimit, guide_recipes.credit_limit_on_record),
    ),
    Recipe(
        recipe_id="amend-a-valid-time-window",
        title="Amend a Bitemporal value for a window of Valid Time",
        snippet=_sources(Price, guide_recipes.run_a_summer_sale),
    ),
    Recipe(
        recipe_id="query-a-value-object",
        title="Store and query a value object",
        snippet=_sources(Address, Shipment, guide_recipes.shipments_to),
    ),
    Recipe(
        recipe_id="read-an-inheritance-family",
        title="Read an inheritance family",
        snippet=_sources(Payment, CardPayment, BankTransfer, guide_recipes.payments_for),
    ),
    Recipe(
        recipe_id="store-each-subtype-in-its-own-table",
        title="Store each concrete subtype in a table of its own",
        snippet=_sources(
            guide_recipes.Delivery,
            guide_recipes.CarrierDelivery,
            guide_recipes.CourierDelivery,
            guide_recipes.PostalDelivery,
            guide_recipes.StorePickup,
            guide_recipes.arrange_a_pickup,
            guide_recipes.deliveries_for,
            guide_recipes.tracked_deliveries_for,
        ),
    ),
    Recipe(
        recipe_id="query-a-document-layout-entity",
        title="Query an entity stored in Relational Document Layout",
        snippet=_sources(Product, guide_recipes.products_named),
    ),
    Recipe(
        recipe_id="look-up-a-customer",
        title="Look up one value with a standalone read",
        snippet=_sources(guide_recipes.look_up_a_customer),
    ),
    Recipe(
        recipe_id="reads-that-agree",
        title="Read twice standalone, then twice from one read-only snapshot",
        snippet=_sources(
            guide_recipes.customers_and_orders_one_read_at_a_time,
            guide_recipes.customers_and_orders_from_one_snapshot,
        ),
    ),
    Recipe(
        recipe_id="re-read-before-amending",
        title="Re-read a value inside the transaction that amends it",
        snippet=_sources(
            guide_recipes.amend_a_value_read_earlier, guide_recipes.amend_after_reading_it_again
        ),
    ),
    Recipe(
        recipe_id="load-orders-with-their-customer",
        title="Load a two-hop include path",
        snippet=_sources(guide_recipes.orders_with_their_customer),
    ),
    Recipe(
        recipe_id="choose-a-result-shape",
        title="Take an optional result or a list of results",
        snippet=_sources(guide_recipes.customer_with_email, guide_recipes.orders_placed_on),
    ),
    Recipe(
        recipe_id="read-rows-that-break-the-model",
        title="Read invalid stored data in band with checked()",
        snippet=_sources(guide_recipes.products_and_unreadable_rows),
    ),
    Recipe(
        recipe_id="stream-and-amend-in-a-transaction",
        title="Stream and amend every row inside one transaction",
        snippet=_sources(guide_recipes.add_a_surcharge_to_every_order),
    ),
    Recipe(
        recipe_id="read-the-latest-state",
        title="Read the latest state of a Transaction-Time-Only entity",
        snippet=_sources(guide_recipes.current_credit_limit),
    ),
    Recipe(
        recipe_id="read-transaction-time-history",
        title="Read every state a Transaction-Time-Only entity has held",
        snippet=_sources(guide_recipes.credit_limit_history),
    ),
    Recipe(
        recipe_id="read-a-price-on-both-axes",
        title="Read a Bitemporal value at a Valid Time, and as recorded at a Transaction Time",
        snippet=_sources(guide_recipes.price_on, guide_recipes.price_on_as_recorded_at),
    ),
    Recipe(
        recipe_id="read-where-a-price-ends",
        title="Read where a Bitemporal value ends in Valid Time, open or finite",
        snippet=_sources(guide_recipes.price_holds_until),
    ),
    Recipe(
        recipe_id="read-prices-over-a-valid-time-range",
        title="Read every Bitemporal milestone in a Valid-Time range",
        snippet=_sources(guide_recipes.prices_during),
    ),
    Recipe(
        recipe_id="query-with-a-wire-document",
        title="Query with a Wire document and serialize the result",
        snippet=_sources(guide_recipes.customer_as_json),
    ),
    Recipe(
        recipe_id="insert-and-read-your-own-write",
        title="Insert a value and read it back in the same transaction",
        snippet=_sources(guide_recipes.register_a_customer),
    ),
    Recipe(
        recipe_id="insert-without-a-key",
        title="Insert a value whose generated key is unset, and receive it keyed",
        snippet=_sources(guide_recipes.open_a_ticket),
    ),
    Recipe(
        recipe_id="insert-a-parent-and-its-child",
        title="Key a child by its parent's returned key, then read the parent as stored",
        snippet=_sources(guide_recipes.open_a_ticket_with_a_note),
    ),
    Recipe(
        recipe_id="insert-one-draft-twice",
        title="Insert one keyless draft twice, opening two objects",
        snippet=_sources(guide_recipes.file_one_draft_twice),
    ),
    Recipe(
        recipe_id="amend-or-replace-an-edited-value",
        title="Amend or replace an edited copy of a value read in the transaction",
        snippet=_sources(guide_recipes.change_an_email, guide_recipes.replace_contact_details),
    ),
    Recipe(
        recipe_id="amend-with-an-assignment",
        title="Amend a value read in the transaction with an explicit assignment",
        snippet=_sources(guide_recipes.add_to_an_order),
    ),
    Recipe(
        recipe_id="delete-a-value-you-read",
        title="Delete a value read in the transaction",
        snippet=_sources(guide_recipes.cancel_an_order),
    ),
    Recipe(
        recipe_id="remove-mutual-references-in-a-loop",
        title="Delete rows that reference each other, one parent at a time",
        snippet=_sources(
            guide_recipes.Cart, guide_recipes.CartLine, guide_recipes.remove_carts_one_at_a_time
        ),
    ),
    Recipe(
        recipe_id="remove-mutual-references-in-passes",
        title="Delete rows that reference each other, one kind of write at a time",
        snippet=_sources(guide_recipes.remove_carts_in_passes),
    ),
    Recipe(
        recipe_id="change-a-credit-limit",
        title="Insert and amend a Transaction-Time-Only entity",
        snippet=_sources(
            CreditLimit, guide_recipes.grant_a_credit_limit, guide_recipes.change_a_credit_limit
        ),
    ),
    Recipe(
        recipe_id="withdraw-a-credit-limit",
        title="Terminate a Transaction-Time-Only entity",
        snippet=_sources(guide_recipes.withdraw_a_credit_limit),
    ),
    Recipe(
        recipe_id="read-every-stored-price",
        title="Read every row stored for a Bitemporal value, on both axes",
        snippet=_sources(guide_recipes.every_stored_price),
    ),
    Recipe(
        recipe_id="list-a-price",
        title="Insert a Bitemporal value from a Valid-Time start, with or without an end",
        snippet=_sources(Price, guide_recipes.list_a_tea, guide_recipes.list_a_seasonal_tea),
    ),
    Recipe(
        recipe_id="insert-into-a-gap-under-a-generated-key",
        title="Cover a generated-key object again after a gap by stating its key",
        snippet=_sources(Subscription, guide_recipes.subscribe, guide_recipes.resubscribe),
    ),
    Recipe(
        recipe_id="amend-a-price-from-a-date",
        title="Amend a Bitemporal value from a Valid-Time instant onwards",
        snippet=_sources(guide_recipes.change_a_price_from),
    ),
    Recipe(
        recipe_id="replace-a-price-over-a-window",
        title="Replace a Bitemporal value over a window of Valid Time",
        snippet=_sources(guide_recipes.reprice_a_tea_for),
    ),
    Recipe(
        recipe_id="terminate-a-price",
        title="Terminate a Bitemporal value from a Valid-Time instant onwards",
        snippet=_sources(guide_recipes.discontinue_a_tea),
    ),
    Recipe(
        recipe_id="correct-a-past-price",
        title="Correct past Valid Time under the latest Transaction Time",
        snippet=_sources(
            guide_recipes.correct_a_past_price, guide_recipes.correct_a_price_as_recorded_then
        ),
    ),
    Recipe(
        recipe_id="amend-what-a-review-showed",
        title="Amend a value read earlier under the revision it showed",
        snippet=_sources(
            guide_recipes.change_a_reviewed_total, guide_recipes.change_a_reviewed_limit
        ),
    ),
    Recipe(
        recipe_id="cancel-reviewed-orders",
        title="Delete values read earlier unless they changed since",
        snippet=_sources(guide_recipes.cancel_reviewed_orders, guide_recipes.cancel_unless_changed),
    ),
    Recipe(
        recipe_id="amend-and-delete-where",
        title="Amend and delete every row a predicate selects",
        snippet=_sources(
            guide_recipes.forget_an_email_address, guide_recipes.delete_the_shipments_of
        ),
    ),
    Recipe(
        recipe_id="write-through-wire",
        title="Insert and amend through Wire",
        snippet=_sources(
            guide_recipes.add_a_customer_from_json, guide_recipes.rename_a_customer_through_wire
        ),
    ),
    Recipe(
        recipe_id="amend-a-reviewed-price",
        title="Amend a Bitemporal value read earlier under the milestone it showed",
        snippet=_sources(guide_recipes.reprice_from_a_review),
    ),
    Recipe(
        recipe_id="condition-a-wire-write-on-a-milestone",
        title="Amend a value a Wire read showed earlier under its milestone",
        snippet=_sources(guide_recipes.change_a_limit_shown_earlier),
    ),
    Recipe(
        recipe_id="transactions-imports",
        title="Import what Transactions uses",
        snippet=(
            "from decimal import Decimal\n"
            "\n"
            "from parallax.core import (\n"
            "    AdaptiveBackoff,\n"
            "    ConflictError,\n"
            "    DomainModel,\n"
            "    ReadOnlyTxnOptions,\n"
            "    RetryPolicy,\n"
            "    TxnOptions,\n"
            "    UsageError,\n"
            "    WritePreconditionError,\n"
            ")\n"
            "from parallax.postgres import PostgresAdapter, PostgresBinding, PostgresRole\n"
            "from parallax.snapshot import (\n"
            "    Database,\n"
            "    ReadOnlyTxnContext,\n"
            "    ScopedDatabase,\n"
            "    TxnContext,\n"
            "    connect,\n"
            ")\n"
        ),
    ),
    Recipe(
        recipe_id="join-the-callers-transaction",
        title="Write through a helper that joins its caller's transaction",
        snippet=_sources(guide_recipes.record_an_order, guide_recipes.open_an_account),
    ),
    Recipe(
        recipe_id="a-caught-joined-failure-still-rolls-back",
        title="Catching a joined call's failure cannot save the transaction",
        snippet=_sources(guide_recipes.open_an_account_even_if_the_order_fails),
    ),
    Recipe(
        recipe_id="place-an-order-within-a-credit-limit",
        title="Check a limit and write in one Serializable transaction",
        snippet=_sources(guide_recipes.place_an_order_within_the_limit),
    ),
    Recipe(
        recipe_id="amend-an-order-under-a-lock",
        title="Prefer locking for one transaction",
        snippet=_sources(guide_recipes.add_to_an_order_under_a_lock),
    ),
    Recipe(
        recipe_id="change-a-reviewed-total-within-the-limit",
        title="A retried transaction states its target revision again",
        snippet=_sources(guide_recipes.change_a_reviewed_total_within_the_limit),
    ),
    Recipe(
        recipe_id="make-a-single-attempt",
        title="Turn retries off for one call",
        snippet=_sources(guide_recipes.add_to_an_order_once),
    ),
    Recipe(
        recipe_id="tune-the-backoff",
        title="Tune the waits between attempts",
        snippet=_sources(guide_recipes.a_scope_for_slow_conflicts),
    ),
    Recipe(
        recipe_id="set-transaction-defaults",
        title="Set transaction defaults on a root and a scope",
        snippet=_sources(
            guide_recipes.connect_with_transaction_defaults, guide_recipes.a_scope_for_reports
        ),
    ),
    Recipe(
        recipe_id="join-with-matching-options",
        title="A joining call that names an option must match the transaction's",
        snippet=_sources(
            guide_recipes.place_two_orders,
            guide_recipes.place_two_orders_together,
            guide_recipes.place_two_orders_together_serializably,
        ),
    ),
    Recipe(
        recipe_id="join-a-read-only-transaction",
        title="Join a read-only transaction from a helper that reads",
        snippet=_sources(guide_recipes.orders_of, guide_recipes.customer_with_their_orders),
    ),
    Recipe(
        recipe_id="filter-sort-and-limit",
        title="Filter, sort and limit a query",
        snippet=_sources(guide_recipes.largest_orders_since, guide_recipes.customers_named),
    ),
    Recipe(
        recipe_id="show-results-a-screen-at-a-time",
        title="Show results a screen at a time",
        snippet=_sources(guide_recipes.a_screen_of_orders),
    ),
    Recipe(
        recipe_id="serve-a-page-as-json",
        title="Serve one page of a result as JSON",
        snippet=_sources(guide_recipes.a_page_of_orders_as_json),
    ),
    Recipe(
        recipe_id="page-and-amend-in-a-transaction",
        title="Read one page in a transaction and amend what it returned",
        snippet=_sources(guide_recipes.discount_a_screen_of_orders),
    ),
    Recipe(
        recipe_id="quantify-over-a-relationship",
        title="Filter on a to-many relationship with one quantifier or two",
        snippet=_sources(
            guide_recipes.customers_with_a_large_recent_order,
            guide_recipes.customers_with_a_recent_order_and_a_large_one,
        ),
    ),
    Recipe(
        recipe_id="narrow-a-family-to-a-subtype",
        title="Narrow an inheritance family to one subtype",
        snippet=_sources(guide_recipes.card_payments_ending_in, guide_recipes.card_payments_over),
    ),
    Recipe(
        recipe_id="tell-unloaded-from-empty",
        title="Tell an unloaded relationship from an empty one",
        snippet=_sources(guide_recipes.who_placed),
    ),
    Recipe(
        recipe_id="stream-a-large-result",
        title="Stream a result too large to hold",
        snippet=_sources(guide_recipes.total_of_every_order),
    ),
    Recipe(
        recipe_id="share-rows-across-results",
        title="Share repeated rows across the results of one read",
        snippet=_sources(guide_recipes.orders_sharing_their_customers),
    ),
    Recipe(
        recipe_id="stream-with-rows-shared-per-page",
        title="Stream a result whose pages each share their repeated rows",
        snippet=_sources(guide_recipes.what_each_orders_customer_spent),
    ),
    Recipe(
        recipe_id="export-customers-as-json-lines",
        title="Stream Wire values out as JSON lines",
        snippet=_sources(guide_recipes.export_customers),
    ),
    Recipe(
        recipe_id="project-a-typed-result-as-wire",
        title="Project a Typed result as Wire data without another read",
        snippet=_sources(guide_recipes.customer_for_page_and_api),
    ),
    Recipe(
        recipe_id="inspect-where-a-wire-read-stood",
        title="Inspect where a Wire read stood",
        snippet=_sources(guide_recipes.a_wire_price_and_its_pin),
    ),
    Recipe(
        recipe_id="execution-authority-imports",
        title="Import what Execution authority uses",
        snippet=(
            "import datetime as dt\n"
            "from dataclasses import dataclass\n"
            "from pathlib import Path\n"
            "\n"
            "from parallax.core import (\n"
            "    DRIVER_MANAGED,\n"
            "    ConnectionAcquisitionError,\n"
            "    CredentialSource,\n"
            "    Password,\n"
            "    UsageError,\n"
            ")\n"
            "from parallax.postgres import PostgresAdapter, PostgresEndpoint, PostgresRole\n"
            "from parallax.snapshot import Database, ScopedDatabase, TxnContext\n"
        ),
    ),
    Recipe(
        recipe_id="run-scheduled-work-as-the-login",
        title="Run scheduled work as the service's own login",
        snippet=_sources(guide_authority_recipes.orders_for_the_nightly_report),
    ),
    Recipe(
        recipe_id="run-a-request-as-its-user",
        title="Run a request as the application user who made it",
        snippet=_sources(
            guide_authority_recipes.ShopUser, guide_authority_recipes.change_an_email_for
        ),
    ),
    Recipe(
        recipe_id="resolve-a-password-per-connection",
        title="Read a rotating password whenever a connection is made",
        snippet=_sources(
            guide_authority_recipes.SecretFile,
            guide_authority_recipes.configure_with_a_secret_file,
        ),
    ),
    Recipe(
        recipe_id="keep-one-actor-per-transaction",
        title="A transaction keeps the actor it began with",
        snippet=_sources(
            guide_authority_recipes.rename_a_customer,
            guide_authority_recipes.another_user_can_join,
        ),
    ),
    Recipe(
        recipe_id="model-evolution-imports",
        title="Import what Model evolution uses",
        snippet=(
            "from collections.abc import Callable\n"
            "from dataclasses import dataclass\n"
            "\n"
            "from parallax.core import (\n"
            "    Attr,\n"
            "    ConcreteSubtype,\n"
            "    DomainModel,\n"
            "    InvalidData,\n"
            "    InvalidDataError,\n"
            "    ModelSelection,\n"
            "    PublicationConflictError,\n"
            "    ServingModel,\n"
            "    attr,\n"
            "    prepare_model,\n"
            ")\n"
            "from parallax.descriptor import domain_model_from_yaml, export_yaml\n"
            "from parallax.evolution import (\n"
            "    ABSENT,\n"
            "    CoordinatedEvolution,\n"
            "    Evolution,\n"
            "    MigrationStatement,\n"
            "    UnilateralEvolution,\n"
            "    coordinated_migration,\n"
            "    evolve,\n"
            "    schema_delta,\n"
            ")\n"
            "from parallax.evolution.operations import SequenceRelocated, TableRelocated\n"
            "from parallax.postgres import PostgresAdapter, PostgresBinding, PostgresRole\n"
            "from parallax.snapshot import Database, ScopedDatabase, connect\n"
        ),
    ),
    Recipe(
        recipe_id="serve-a-model-edition",
        title="Serve a Model Edition that can be replaced while the process runs",
        snippet=_sources(
            guide_evolution_recipes.connect_serving,
            guide_evolution_recipes.edition_of_a_transaction,
        ),
    ),
    Recipe(
        recipe_id="describe-a-model-change",
        title="Describe the change from the deployed model to the next release",
        snippet=_sources(
            guide_evolution_recipes.GiftCardPayment,
            guide_evolution_recipes.Deployed,
            guide_evolution_recipes.changes_since,
        ),
    ),
    Recipe(
        recipe_id="generate-the-migration",
        title="Generate a release's migration, refusing a change that needs coordination",
        snippet=_sources(
            guide_evolution_recipes.CoordinationRequiredError,
            guide_evolution_recipes.migration_for,
        ),
    ),
    Recipe(
        recipe_id="roll-out-a-release",
        title="Migrate the database once, then publish the release in every process",
        snippet=_sources(guide_evolution_recipes.migrate, guide_evolution_recipes.adopt),
    ),
    Recipe(
        recipe_id="report-what-a-release-moves",
        title="Report each table and sequence a binding change moves",
        snippet=_sources(guide_evolution_recipes.moves_in),
    ),
    Recipe(
        recipe_id="list-a-releases-migration-steps",
        title="List a release's migration steps, statements and manual steps in order",
        snippet=_sources(guide_evolution_recipes.migration_steps),
    ),
    Recipe(
        recipe_id="read-through-the-overlap-window",
        title="Set aside rows a later edition wrote that this edition cannot read",
        snippet=_sources(guide_evolution_recipes.payments_this_edition_can_read),
    ),
    Recipe(
        recipe_id="errors-imports",
        title="Import what Errors uses",
        snippet=(
            "import datetime as dt\n"
            "from collections.abc import Callable, Mapping\n"
            "\n"
            "from pydantic import ValidationError\n"
            "\n"
            "from parallax.core import (\n"
            "    Category,\n"
            "    ConflictError,\n"
            "    ConnectionAcquisitionError,\n"
            "    CredentialResolutionError,\n"
            "    DatabaseError,\n"
            "    DatabaseStartupError,\n"
            "    DomainModel,\n"
            "    EditError,\n"
            "    Entity,\n"
            "    InternalError,\n"
            "    InvalidData,\n"
            "    InvalidDataError,\n"
            "    InvalidValueError,\n"
            "    MetamodelIssue,\n"
            "    MetamodelValidationError,\n"
            "    NoResultFound,\n"
            "    ParallaxError,\n"
            "    PhysicalIndexName,\n"
            "    PublicationConflictError,\n"
            "    TooManyResultsFound,\n"
            "    TransactionRollbackError,\n"
            "    UnloadedRelationshipError,\n"
            "    UnsupportedError,\n"
            "    UsageError,\n"
            "    WritePreconditionError,\n"
            ")\n"
            "from parallax.descriptor import DescriptorError\n"
            "from parallax.evolution import SchemaDelta, UnsupportedSchemaEvolutionError\n"
            "from parallax.snapshot import ScopedDatabase, TxnContext, WireEntity, is_view_loaded\n"
        ),
    ),
    Recipe(
        recipe_id="list-a-models-problems",
        title="List every problem a rejected model reports",
        snippet=_sources(guide_error_recipes.problems_in_a_model),
    ),
    Recipe(
        recipe_id="report-every-refused-field",
        title="Report every field of a form the model refuses",
        snippet=_sources(guide_error_recipes.change_a_customer_from_a_form),
    ),
    Recipe(
        recipe_id="add-a-customer-unless-the-id-is-taken",
        title="Tell a duplicate key from other database errors",
        snippet=_sources(guide_error_recipes.add_a_customer_unless_the_id_is_taken),
    ),
    Recipe(
        recipe_id="price-a-window-unless-it-is-priced",
        title="Read temporal coverage before inserting over it",
        snippet=_sources(guide_error_recipes.price_a_window_unless_it_is_priced),
    ),
    Recipe(
        recipe_id="add-a-shipment-unless-its-tracking-number-is-taken",
        title="Tell a violation of one unique index from every other database error",
        snippet=_sources(
            guide_error_recipes.created_index_name,
            guide_error_recipes.add_a_shipment_unless_its_tracking_number_is_taken,
        ),
    ),
    Recipe(
        recipe_id="retry-a-job-later",
        title="Run a job again later only when a later run may succeed",
        snippet=_sources(guide_error_recipes.run_or_retry_later),
    ),
    Recipe(
        recipe_id="answer-a-client-query",
        title="Answer a client's mistake in a query document with a 400 or a 422",
        snippet=_sources(guide_error_recipes.find_with_a_client_query),
    ),
    Recipe(
        recipe_id="map-an-error-to-an-http-status",
        title="Map an error that escapes a request to an HTTP status",
        snippet=_sources(guide_error_recipes.http_status_for),
    ),
    Recipe(
        recipe_id="operations-imports",
        title="Import what Operations uses",
        snippet=(
            "import logging\n"
            "\n"
            "from parallax.core import CredentialSource, DomainModel, LoggingLifecycleProvider\n"
            "from parallax.postgres import (\n"
            "    OnDemandOptions,\n"
            "    PoolOptions,\n"
            "    PostgresAdapter,\n"
            "    PostgresBinding,\n"
            "    PostgresEndpoint,\n"
            "    PostgresRole,\n"
            ")\n"
            "from parallax.snapshot import Database, connect\n"
        ),
    ),
    Recipe(
        recipe_id="open-one-root-per-process",
        title="Open the process's one root with its operational settings",
        snippet=_sources(guide_error_recipes.open_the_shop_database),
    ),
]


@dataclass(frozen=True, slots=True)
class Exercise:
    """One case that one form performs and grades whole.

    ``drivers`` are the tests that grade the pair between them, each named as the
    module under ``tests/api`` and its function: ``test_edit_run.py::test_read_edit_case``.
    """

    case_id: str
    form: Form
    drivers: tuple[str, ...]


@dataclass(frozen=True, slots=True)
class Unreachable:
    """One case that a form has no public call for. ``difference`` is the ID the
    binding's manifest records it under."""

    case_id: str
    form: Form
    difference: str


type Placement = Literal["exercised", "already-covered"] | Unreachable
type Placements = Mapping[str, Mapping[Form, Placement]]


class PartitionError(ValueError):
    """The registrations place some pair twice, or name no case of the slice."""


def _select(
    claim: Claim, cases: list[case_format.Case] | None, exclude: tuple[str, ...]
) -> list[case_format.Case]:
    corpus = cases if cases is not None else case_format.load_cases()
    selection = case_format.SelectionFilter(
        modules=frozenset(claim.modules),
        case_shapes=frozenset(claim.case_shapes),
        include=frozenset(claim.include),
        exclude=frozenset(exclude),
    )
    return case_format.select(corpus, selection)


def active_slice(
    claim: Claim = SNAPSHOT_CLAIM,
    cases: list[case_format.Case] | None = None,
) -> list[case_format.Case]:
    """The corpus cases the claim's selection expression admits."""
    return _select(claim, cases, claim.excluded_tags)


def authored_slice(
    claim: Claim = SNAPSHOT_CLAIM,
    cases: list[case_format.Case] | None = None,
) -> list[case_format.Case]:
    """The corpus cases the claim's authored selection admits: the active slice
    before the exclusions :attr:`Claim.excluded_tags` derives from the process.
    The partition covers this slice, so every host states the same one."""
    return _select(claim, cases, claim.exclude)


# Each example teaches one case's idiomatic spelling and no more: the forms that
# run a case whole are registered in `exercises`. The query no-drift guard
# serializes each query example to its case's Object Query.
EXAMPLES: Final[list[Example]] = [
    Example(
        "m-temporal-write-092",
        "A finite Transaction-Time pin refuses amendment",
        _sources(Balance, a_finite_transaction_time_pinned_view_is_read_only),
    ),
    # The Predicate / temporal-read / navigate / single-concrete-inheritance
    # read examples: each is an executable read story
    # (`parallax.conformance.read_stories`) — the snippet is `read_story_
    # snippet(story)` (single-sourced from the story's own `concurrency`
    # field rather than the bare `snippet`,
    # which would render a `m-concurrency` transactional story identically to
    # its non-transactional siblings), and the real-Postgres suite executes
    # the SAME `build()` through the shipped `parallax.snapshot.connect` +
    # `parallax-postgres` (test_story_run's generic runner), grading the
    # mirrored case's own `then.rows` (order-insensitive, exact-typed) and
    # `then.databaseCalls`.
    *(Example(story.case_id, story.title, read_story_snippet(story)) for story in READ_STORIES),
    *(Example(story.case_id, story.title, story.snippet) for story in PAGE_STORIES),
    # The developer transaction surface: each write example is
    # an executable story (`parallax.conformance.stories`) — the snippet is the
    # story's own source, the real-Postgres suite executes it through the shipped
    # `parallax.snapshot.connect` + `parallax-postgres` (test_story_run), and the
    # fake-port write no-drift guard drives the same function against the golden
    # DML. One source, three consumers: the guide cannot drift from execution.
    *(Example(story.case_id, story.title, story_snippet(story)) for story in WRITE_STORIES),
    # Refused inputs, each beside the error the public call raises. The write whose
    # member is missing is refused while its instance is constructed, and the query
    # whose operand or path is malformed while it is authored.
    Example(
        "m-value-object-038",
        "A nested comparison whose literal type mismatches the declared attribute",
        "Customer.where(Customer.address.city == 42)\n"
        '# raises InvalidValueError(code="query-expression-invalid")',
    ),
    Example(
        "m-inheritance-040",
        "A narrow that broadens beyond its position",
        'Animal.where(Animal.is_a(Person))\n# raises UsageError(code="narrow-outside-position")',
    ),
    Example(
        "m-inheritance-041",
        "A concrete-subtype attribute referenced outside a narrow scope",
        "Animal.where(Dog.bark_volume > 5)\n"
        '# raises UsageError(code="subtype-attribute-outside-narrow-scope")',
    ),
    Example(
        "m-inheritance-042",
        "A nested narrow that broadens back out of the enclosing position",
        "Animal.where(Animal.is_a(Dog, where=Animal.is_a(Cat)))\n"
        '# raises UsageError(code="narrow-outside-position")',
    ),
    Example(
        "m-inheritance-064",
        "A relationship-scope narrow past its target's reachable set",
        "Person.pets.any(Pet.is_a(WildBoar))\n"
        '# raises UsageError(code="narrow-outside-relationship-target")',
    ),
    Example(
        "m-inheritance-132",
        "A Subtype Selection with overlapping alternatives",
        "Animal.where(Animal.is_a(Dog, Pet))\n"
        '# raises UsageError(code="subtype-selection-overlapping-alternatives")',
    ),
    Example(
        "m-inheritance-133",
        "A Subtype Selection with an exact duplicate",
        'Animal.is_a(Dog, Dog)\n# raises UsageError(code="query-path-invalid")',
    ),
    Example(
        "m-inheritance-088",
        "A keyed write aimed at an abstract inheritance position",
        'db.transact(lambda tx: tx.insert(Payment(id=10, amount=Decimal("200.00"))))\n'
        '# raises UsageError(code="abstract-write-target")',
    ),
    Example(
        "m-pk-gen-024",
        "A one-key increment document at a scalar member",
        "def fn(tx):\n"
        "    account = tx.wire.find(Account.where(Account.id == 1)).result()\n"
        '    tx.wire.amend(account, {"balance": {"increment": 5}})\n'
        "\n"
        "db.transact(fn)\n"
        '# raises InvalidValueError(code="neutral-literal-type-mismatch")',
    ),
    Example(
        "m-value-object-039",
        "A write missing a required value-object attribute at depth 1",
        "db.transact(\n"
        "    lambda tx: tx.insert(\n"
        "        Contact(\n"
        "            id=1,\n"
        '            name="Acme",\n'
        "            address=ContactAddress(\n"
        '                city="Oslo", geo=ContactGeo(country="NO", '
        "point=ContactPoint(lat=59.9, lon=10.7))\n"
        "            ),\n"
        "        )\n"
        "    )\n"
        ")\n"
        "# raises ValidationError naming street",
    ),
    Example(
        "m-value-object-040",
        "A write missing a required value-object attribute at depth 2",
        "db.transact(\n"
        "    lambda tx: tx.insert(\n"
        "        Contact(\n"
        "            id=2,\n"
        '            name="Beacon",\n'
        "            address=ContactAddress(\n"
        '                street="1 Main St",\n'
        '                city="Oslo",\n'
        "                geo=ContactGeo(point=ContactPoint(lat=59.9, lon=10.7)),\n"
        "            ),\n"
        "        )\n"
        "    )\n"
        ")\n"
        "# raises ValidationError naming country",
    ),
    Example(
        "m-value-object-041",
        "A write missing a required value-object attribute at depth 3",
        "db.transact(\n"
        "    lambda tx: tx.insert(\n"
        "        Contact(\n"
        "            id=3,\n"
        '            name="Cairn",\n'
        "            address=ContactAddress(\n"
        '                street="2 Fjord Vei",\n'
        '                city="Bergen",\n'
        '                geo=ContactGeo(country="NO", point=ContactPoint(lon=5.3)),\n'
        "            ),\n"
        "        )\n"
        "    )\n"
        ")\n"
        "# raises ValidationError naming lat",
    ),
    Example(
        "m-value-object-042",
        "A write missing a required NESTED value object entirely",
        "db.transact(\n"
        "    lambda tx: tx.insert(\n"
        "        Contact(\n"
        "            id=4,\n"
        '            name="Delta",\n'
        '            address=ContactAddress(street="3 Harbour Rd", city="Oslo"),\n'
        "        )\n"
        "    )\n"
        ")\n"
        "# raises ValidationError naming geo",
    ),
    Example(
        "m-value-object-044",
        "A write missing a required TOP-LEVEL value object entirely",
        'db.transact(lambda tx: tx.insert(Shipment(id=5, name="Express")))\n'
        "# raises ValidationError naming destination",
    ),
    Example(
        "m-predicate-write-047",
        "A predicate amendment of a versioned Entity",
        "db.transact(\n"
        "    lambda tx: tx.amend_where(\n"
        '        Account.where(Account.balance < Decimal("200.00")),\n'
        '        Account.balance.set(Decimal("0.00")),\n'
        "    )\n"
        ")\n"
        '# raises UsageError(code="set-based-write-target-unsupported")',
    ),
    Example(
        "m-predicate-write-048",
        "A predicate deletion of a Transaction-Time Entity",
        'db.transact(lambda tx: tx.delete_where(Balance.where(Balance.acct_num == "A-1")))\n'
        '# raises UsageError(code="set-based-write-target-unsupported")',
    ),
    Example(
        "m-predicate-write-049",
        "A predicate replacement of a Bitemporal Entity",
        "db.transact(\n"
        "    lambda tx: tx.replace_where(\n"
        '        Position.where(Position.acct_num == "A-1"),\n'
        '        Position(id=1, acct_num="A-1", value=Decimal("0.00")),\n'
        "    )\n"
        ")\n"
        '# raises UsageError(code="set-based-write-target-unsupported")',
    ),
    Example(
        "m-unit-work-066",
        "A keyed insert into a ReadOnly Entity",
        "db.transact(\n"
        "    lambda tx: tx.insert(\n"
        "        ScalarThing(\n"
        "            id=2,\n"
        "            f32=1.5,\n"
        "            f64=2.25,\n"
        '            payload=bytes.fromhex("01020304"),\n'
        "            local_time=dt.time(12, 34, 56),\n"
        '            external_id=uuid.UUID("123e4567-e89b-12d3-a456-426614174000"),\n'
        "        )\n"
        "    )\n"
        ")\n"
        '# raises UsageError(code="read-only-write-target")',
    ),
    Example(
        "m-unit-work-067",
        "An amendment of a ReadOnly Entity that assigns nothing",
        "db.transact(\n"
        "    lambda tx: tx.amend(tx.find(ScalarThing.where(ScalarThing.id == 1)).result())\n"
        ")\n"
        '# raises UsageError(code="read-only-write-target")',
    ),
    Example(
        "m-unit-work-068",
        "A target amendment of a ReadOnly family's concrete subtype",
        "db.transact(\n"
        "    lambda tx: tx.amend_if(\n"
        '        Magazine, Magazine.title.set("Spring issue"), key=1, version=1\n'
        "    )\n"
        ")\n"
        '# raises UsageError(code="read-only-write-target")',
    ),
    Example(
        "m-unit-work-096",
        "A target amendment of a ReadOnly family's concrete subtype omitting its key",
        "db.transact(\n"
        "    lambda tx: tx.wire.amend_if(\n"
        '        "Magazine", {"title": "Spring issue"}, version=1\n'
        "    )\n"
        ")\n"
        '# raises UsageError(code="read-only-write-target")',
    ),
    Example(
        "m-unit-work-097",
        "A target amendment of a ReadOnly family's concrete subtype stating a null key",
        "db.transact(\n"
        "    lambda tx: tx.amend_if(\n"
        '        Magazine, Magazine.title.set("Spring issue"), key=None, version=1\n'
        "    )\n"
        ")\n"
        '# raises UsageError(code="read-only-write-target")',
    ),
    Example(
        "m-unit-work-098",
        "A target amendment whose key names no object, beside an out-of-space balance",
        "db.transact(\n"
        "    lambda tx: tx.wire.amend_if(\n"
        '        "Account",\n'
        '        {"id": "bad-key", "balance": "99999999999999999999.00"},\n'
        "        version=1,\n"
        "    )\n"
        ")\n"
        '# raises InvalidValueError(code="neutral-literal-type-mismatch")',
    ),
    Example(
        "m-unit-work-099",
        "A Wire insert authoring the framework-owned version",
        "db.transact(\n"
        "    lambda tx: tx.wire.insert(\n"
        '        "Account", {"id": 7, "owner": "Newton", "balance": "5.00", "version": 1}\n'
        "    )\n"
        ")\n"
        '# raises UsageError(code="framework-owned-member-assigned")',
    ),
    Example(
        "m-unit-work-069",
        "A predicate amendment of a ReadOnly Entity",
        "db.transact(\n"
        "    lambda tx: tx.amend_where(\n"
        "        ScalarThing.where(ScalarThing.id == 1), ScalarThing.f64.set(3.5)\n"
        "    )\n"
        ")\n"
        '# raises UsageError(code="read-only-write-target")',
    ),
    Example(
        "m-unit-work-070",
        "A keyed insert at a ReadOnly family's abstract root",
        'db.transact(lambda tx: tx.insert(Publication(id=2, title="Annual report")))\n'
        '# raises UsageError(code="read-only-write-target")',
    ),
    Example(
        "m-predicate-write-055",
        "A predicate replacement omitting a required member",
        "db.transact(\n"
        "    lambda tx: tx.replace_where(\n"
        '        Wallet.where(Wallet.balance < Decimal("200.00")),\n'
        '        Wallet(id=1, owner="Ada"),\n'
        "    )\n"
        ")\n"
        "# raises ValidationError naming balance: an instance states every required\n"
        "# member, so Typed refuses the omission when the payload is constructed",
    ),
    # Snapshot/graph semantics (m-snapshot-read, m-navigate x m-temporal-read):
    # each example IS an executable graph story
    # (`parallax.conformance.graph_stories`) — the snippet is the story's own
    # source, and the real-Postgres suite executes it through the shipped
    # `parallax.snapshot.connect` + `parallax-postgres`, in the tests
    # `_graph_story_exercises` registers, grading the mirrored case's own
    # oracle (a `then.graph` position, a closed-world
    # `UnloadedRelationshipError`, a `pin`/`edge_of` coordinate, or a scenario's
    # own per-step observable, `sameObjectAs` included).
    *(Example(story.case_id, story.title, graph_story_snippet(story)) for story in GRAPH_STORIES),
    *(
        Example(case.case_id, edit_runner.title(case), edit_runner.snippet(case))
        for case in authored_slice()
        if edit_runner.runs(case)
    ),
    # The joined transaction under an installed Provider (m-execution-lifecycle):
    # the case's own oracle states the whole delivered stream and the boundary
    # runner grades it, so what this executable story adds is the SPELLING no
    # oracle can state — the Provider named at composition, the fresh Handler
    # per root, and events arriving while the boundary runs rather than a record
    # read back after it. Executed against real Postgres by
    # `tests/api/test_execution_lifecycle_story.py`.
    Example(
        "m-execution-lifecycle-006",
        "A joined unit of work is observed inside the OUTER transaction attempt",
        execution_lifecycle_stories.joined_lifecycle_snippet(),
    ),
    # Scoped execution authority: unlike the portable boundary oracle, this
    # story shows the public root lifetime, both authority-selection spellings,
    # option derivation, and an independently captured equal-principal join.
    # `tests/api/test_execution_authority.py` executes the same source against
    # real Postgres.
    Example(
        "m-execution-authority-001",
        "Scopes capture login or principal authority under one owned Database Root",
        execution_authority_stories.scoped_authority_snippet(),
    ),
    # Root-configured transaction defaults (m-unit-work / m-auto-retry /
    # m-db-port, ADR 0065): the case's own oracle states what a joining call is
    # held to under an outer call that overrode the root, and the boundary
    # runner grades it. What this executable story adds is the SPELLING — one
    # `TxnOptions` record at `connect`, a sparse keyword on the one call
    # that wants something else, and `tx.options` answering the resolved record
    # inside the work. Executed against real Postgres by
    # `tests/api/test_database_options.py`.
    Example(
        "m-unit-work-041",
        "A root default is overridden per call, and a joining call inherits the override",
        database_options_stories.root_options_snippet(),
    ),
    # A Retry Policy is one value (m-auto-retry): the cases' own oracles state
    # the policy each invocation resolved. What this executable story adds is
    # the SPELLING — a tuned `RetryPolicy` on the root's record and a call or
    # join naming another. Executed against real Postgres by
    # `tests/api/test_database_options.py`.
    Example(
        "m-auto-retry-012",
        "A tuned Retry Policy is inherited until a call replaces it whole",
        database_options_stories.retry_policy_snippet(),
    ),
    # Read-only transactions (m-execution): the case's own oracle states the
    # read-only boundary, its explicit level, and the joined read-only call,
    # and the boundary runner grades it. What this executable story adds is the
    # SPELLING — `db.read_only(fn, isolation=...)`, a context with reads and no
    # writes, and a writable call refused inside it. Executed against real
    # Postgres by `tests/api/test_read_only_transactions.py`.
    Example(
        "m-execution-002",
        "Reads run in one read-only transaction at a chosen isolation",
        read_only_stories.read_only_snippet(),
    ),
    # Current-attempt source admission (m-unit-work): the case's own oracle
    # states the refusal of a value a read-only transaction read, and the
    # write-value runner grades it. What this executable story adds is the
    # MIGRATION — a value read before the writing transaction states the version
    # it saw through `amend_if` instead of handing itself to `amend`. Executed
    # against real Postgres by `tests/api/test_source_admission.py`.
    Example(
        "m-unit-work-056",
        "A value read before the transaction is written under the version it showed",
        source_admission_stories.source_admission_snippet(),
    ),
    # The target write family (m-unit-work *Target writes*): the case states a
    # stale and a missing deletion failing their
    # precondition, and the run lane grades it. What this story adds is the
    # caller's workflow — versions a read-only review saw, stated through
    # `delete_if` in later transactions, one of them outdated by another writer.
    # Executed against real Postgres by `tests/api/test_target_write_stories.py`.
    Example(
        "m-concurrency-041",
        "Accounts reviewed earlier are deleted under the versions the review saw",
        target_write_stories.reviewed_deletion_snippet(),
    ),
    # The unversioned Locking fallback (m-unit-work *Strategy selection*): an
    # Entity with no revision takes no target write, so it is written
    # through a read of the writing transaction, whose shared lock the case's
    # golden statements render. Executed against real Postgres by
    # `tests/api/test_target_write_stories.py`.
    Example(
        "m-concurrency-023",
        "A row with no revision is written through a read of the writing transaction",
        target_write_stories.unversioned_write_snippet(),
    ),
    # Recoverable-conflict replay (m-auto-retry): the case grades the gate race
    # production's own loop replays, each attempt's statements and the final
    # table. What this story adds is the caller's side — reads and work stay
    # inside the callback, so the replay rebuilds them from what it read, with
    # no retry option to set. Executed against real Postgres by
    # `tests/api/test_conflict_replay.py`.
    Example(
        "m-concurrency-009",
        "A write another writer overtook is replayed from a fresh read",
        conflict_replay_stories.conflict_replay_snippet(),
    ),
]

# The hand-written story tests and the case each drives. Every other registration
# is selected from the corpus or from the table its parametrized driver runs.
_GRAPH_STORY_TESTS: Final[Mapping[str, tuple[str, ...]]] = {
    "test_diamond_identity_shares_one_child_node": ("m-snapshot-read-001",),
    "test_closed_world_unloaded_access_raises_without_sql": ("m-snapshot-read-009",),
    "test_empty_root_materializes_no_children": ("m-snapshot-read-004",),
    "test_empty_intermediate_level_short_circuits": ("m-snapshot-read-005",),
    "test_a_three_hop_include_loads_every_level_in_four_calls": ("m-snapshot-read-051",),
    "test_a_temporal_union_level_reads_every_branch_at_the_root_pin": ("m-read-planning-028",),
    "test_an_ordered_union_level_sorts_across_its_branches": ("m-read-planning-029",),
    "test_an_ordered_union_level_sorts_by_members_of_its_document": ("m-read-planning-030",),
    "test_pinned_graph_at_a_past_valid_time_instant": ("m-navigate-013",),
    "test_mutation_has_no_writeback": ("m-snapshot-read-010",),
    "test_an_edited_copy_keeps_its_source_nodes_views": ("m-snapshot-read-015",),
    "test_an_edit_keeps_a_loaded_relationship_view": ("m-snapshot-read-016",),
    "test_a_write_keeps_a_loaded_to_one_view": ("m-snapshot-read-017",),
    "test_a_write_keeps_a_loaded_empty_relationship_view": ("m-snapshot-read-018",),
    "test_a_write_keeps_an_unloaded_relationship_absent": ("m-snapshot-read-019",),
    "test_a_delete_keeps_a_loaded_relationship_view": ("m-snapshot-read-020",),
    "test_a_rectangle_split_keeps_a_loaded_relationship_view": ("m-snapshot-read-025",),
    "test_a_termination_keeps_a_loaded_relationship_view": ("m-snapshot-read-021",),
    "test_an_edit_chain_keeps_a_loaded_relationship_view": ("m-snapshot-read-022",),
    "test_a_write_keeps_a_loaded_value_object_document": ("m-snapshot-read-023",),
    "test_a_write_keeps_a_view_over_freshly_inserted_rows": ("m-snapshot-read-024",),
    "test_a_multi_hop_access_drops_its_null_branches": ("m-snapshot-read-026",),
    "test_a_grouped_read_observes_its_own_relationship_writes": ("m-unit-work-029",),
    "test_one_to_one_peer_attaches_as_a_single_object": ("m-snapshot-read-007",),
    "test_animal_owner_reaches_root_and_narrowed_subtype_view": ("m-snapshot-read-012",),
    "test_an_older_reader_diagnoses_a_stored_subtype_it_does_not_compose": ("m-inheritance-147",),
    "test_a_broad_include_diagnoses_a_child_subtype_its_reader_does_not_compose": (
        "m-inheritance-148",
    ),
    "test_a_narrowed_include_keeps_its_guard_over_the_only_composed_subtype": (
        "m-inheritance-149",
    ),
    "test_a_document_reader_diagnoses_a_stored_subtype_it_does_not_compose": ("m-inheritance-151",),
    "test_a_subtype_document_filter_reads_only_the_composed_subtypes": ("m-inheritance-152",),
    "test_a_subtype_document_filter_leaves_its_include_levels_unfiltered": ("m-inheritance-153",),
    "test_a_subtype_with_no_composed_concrete_reads_no_roots_without_a_statement": (
        "m-inheritance-154",
    ),
    "test_includes_of_a_subtype_with_no_composed_concrete_load_without_a_statement": (
        "m-inheritance-160",
    ),
    "test_includes_of_a_tpcs_position_with_no_concrete_load_without_a_statement": (
        "m-inheritance-162",
    ),
    "test_narrowed_pets_view_populates_per_owner": ("m-inheritance-065",),
    "test_equivalent_narrow_spellings_dedupe_to_one_view": ("m-inheritance-066",),
    "test_distinct_narrowed_views_populate_independently": ("m-inheritance-067",),
    "test_a_redundant_narrow_populates_a_view_beside_the_broad_one": ("m-inheritance-068",),
    "test_disjoint_root_guards_fill_one_owner_view": ("m-inheritance-074",),
    "test_a_root_guard_beside_a_broad_path_stays_its_own_hop": ("m-inheritance-075",),
    "test_guarded_branches_keep_their_own_parents": ("m-inheritance-078",),
    "test_a_guarded_root_continues_through_a_narrowed_hop": ("m-inheritance-076",),
    "test_transaction_time_only_vo_owner_as_of_latest": ("m-value-object-028",),
    "test_transaction_time_only_vo_owner_as_of_a_past_instant": ("m-value-object-029",),
    "test_bitemporal_vo_owner_as_of_latest": ("m-value-object-030",),
    "test_bitemporal_vo_owner_as_of_a_past_audit_point": ("m-value-object-031",),
    "test_tph_abstract_root_read_materializes_typed_per_variant_instances": ("m-inheritance-106",),
    "test_tph_narrow_to_abstract_subtype_materializes_typed_per_variant_instances": (
        "m-inheritance-107",
    ),
    "test_tph_or_across_branches_materializes_typed_per_variant_instances": ("m-inheritance-108",),
    "test_tpcs_narrow_to_abstract_subtype_materializes_typed_per_variant_instances": (
        "m-inheritance-109",
    ),
    "test_customer_locations_deep_fetch_materializes_the_child_document_too": (
        "m-read-planning-018",
    ),
    "test_customer_nested_predicate_story_selects_the_golden_owners": (
        "m-value-object-001",
        "m-value-object-002",
        "m-value-object-007",
        "m-value-object-015",
        "m-value-object-016",
        "m-value-object-017",
        "m-value-object-019",
    ),
    "test_customer_owner_materializes_its_composite": (
        "m-value-object-023",
        "m-value-object-024",
    ),
}

# Graph reads run in both forms at every Sharing Scope, each returning through a
# back-reference to a node it came from.
_BACK_REFERENCE_READS: Final[tuple[str, ...]] = (
    "m-relationship-001",
    "m-relationship-002",
    "m-relationship-003",
    "m-relationship-004",
    "m-relationship-008",
    "m-relationship-009",
    "m-snapshot-read-011",
    "m-snapshot-read-056",
)
_BACK_REFERENCE_DRIVER: Final[str] = (
    "test_back_reference_read_run.py::test_a_back_reference_reads_alike_at_every_sharing_scope"
)

_TYPED_QUERY_REFUSALS: Final[tuple[str, ...]] = (
    "m-inheritance-040",
    "m-inheritance-041",
    "m-inheritance-042",
    "m-inheritance-064",
    "m-inheritance-132",
    "m-inheritance-178",
    "m-predicate-039",
    "m-predicate-040",
    "m-predicate-045",
    "m-predicate-055",
    "m-read-planning-032",
)

_WRITE_REFUSALS: Final[Mapping[Form, tuple[str, ...]]] = {
    "typed": (
        "m-predicate-write-047",
        "m-predicate-write-048",
        "m-predicate-write-049",
        "m-unit-work-066",
        "m-unit-work-067",
        "m-unit-work-068",
        "m-unit-work-069",
        "m-unit-work-070",
        "m-unit-work-090",
        "m-unit-work-097",
    ),
    "wire": ("m-pk-gen-024", "m-unit-work-096", "m-unit-work-098", "m-unit-work-099"),
}

# Reads whose stated lifecycle names the Wire form, so a Typed run of one matches the
# rows alone.
WIRE_READS: Final[frozenset[str]] = frozenset({"m-read-delivery-001"})

# Reads that differ only in the row lock their concurrency takes, which either form's
# read must take or leave.
_ROW_LOCK_READS: Final[frozenset[str]] = frozenset({"m-concurrency-046", "m-concurrency-049"})

# Cases one form cannot state, by the difference that records why.
_TYPED_DIFFERENCES: Final[Mapping[str, tuple[str, ...]]] = {
    "a-path-guard-names-one-class": ("m-inheritance-073", "m-inheritance-077"),
    "queries-are-checked-as-written": (
        "m-inheritance-133",
        "m-object-query-010",
        "m-predicate-042",
        "m-predicate-043",
        "m-predicate-044",
        "m-predicate-050",
        "m-predicate-052",
        "m-predicate-053",
        "m-predicate-054",
        "m-predicate-056",
        "m-predicate-058",
        "m-predicate-107",
        "m-temporal-read-024",
        "m-value-object-034",
        "m-value-object-035",
        "m-value-object-036",
    ),
    "members-name-their-entity": (
        "m-predicate-048",
        "m-predicate-049",
        "m-predicate-057",
        "m-predicate-108",
    ),
    "no-typed-constant-is-false": ("m-predicate-023", "m-predicate-095"),
    "sort-keys-state-their-direction": (
        "m-inheritance-191",
        "m-object-query-008",
        "m-snapshot-read-032",
        "m-snapshot-read-039",
        "m-snapshot-read-040",
        "m-snapshot-read-041",
        "m-snapshot-read-042",
        "m-snapshot-read-043",
        "m-snapshot-read-044",
        "m-snapshot-read-045",
        "m-snapshot-read-047",
        "m-snapshot-read-048",
        "m-snapshot-read-049",
    ),
    "assignments-are-checked-as-written": (
        "m-concurrency-044",
        "m-temporal-write-086",
        "m-temporal-write-087",
        "m-temporal-write-088",
        "m-temporal-write-089",
    ),
    "typed-operands-are-native-values": (
        "m-pk-gen-024",
        "m-predicate-041",
        "m-predicate-write-014",
        "m-predicate-write-062",
        "m-predicate-write-063",
        "m-unit-work-098",
        "m-value-object-038",
        "m-value-object-043",
        "m-value-object-070",
        "m-value-object-074",
        "m-value-object-075",
    ),
    "instances-are-checked-when-constructed": (
        "m-inheritance-089",
        "m-predicate-write-055",
        "m-unit-work-099",
        "m-value-object-039",
        "m-value-object-040",
        "m-value-object-041",
        "m-value-object-042",
        "m-value-object-044",
        "m-value-object-069",
        "m-value-object-071",
        "m-value-object-072",
        "m-value-object-073",
    ),
    "typed-writes-state-declared-members": (
        "m-inheritance-086",
        "m-inheritance-087",
        "m-inheritance-088",
        "m-inheritance-131",
        "m-inheritance-169",
        "m-inheritance-189",
        "m-inheritance-190",
    ),
    "target-writes-require-their-key": ("m-unit-work-096",),
}

_ALLOCATION_DIFFERENCE: Final[str] = "keys-are-allocated-on-insert"
_EDIT_DIFFERENCE: Final[str] = "wire-values-are-not-edited"
_SOURCE_DIFFERENCE: Final[str] = "wire-values-have-one-source"

_VIEW_SCENARIO_DRIVER: Final[str] = (
    "test_view_scenario_run.py::test_a_scenario_over_published_views_runs_whole"
)


def _graph_story_exercises() -> Iterator[Exercise]:
    """Each graph story under the test that grades every read it makes against its
    case, and under the test that grades what only an instance can show."""
    projected = (
        "test_graph_story_no_drift.py::test_every_graph_story_read_projects_like_a_direct_wire_twin"
    )
    own_test = {
        **{
            case_id: f"test_story_run.py::{test}"
            for test, case_ids in _GRAPH_STORY_TESTS.items()
            for case_id in case_ids
        },
        **dict.fromkeys(_BACK_REFERENCE_READS, _BACK_REFERENCE_DRIVER),
    }
    for story in GRAPH_STORIES:
        own = own_test.get(story.case_id)
        yield Exercise(story.case_id, "typed", (projected,) if own is None else (projected, own))


def _runner_exercises(cases: Iterable[case_format.Case]) -> Iterator[Exercise]:
    """The cases a runner performs from the corpus document, but for the scenarios over
    published views a Typed story performs."""
    for case in cases:
        if boundary_runner.runs(case):
            yield Exercise(
                case.case_id,
                "typed",
                ("test_boundary_run.py::test_boundary_case_runs_through_the_shipped_surface",),
            )
        elif edit_runner.runs(case):
            origin = edit_runner.source_origin(case)
            yield Exercise(case.case_id, "typed", (f"test_edit_run.py::test_{origin}_edit_case",))
        elif write_value_runner.runs(case):
            for form in write_value_runner.forms(case):
                yield Exercise(
                    case.case_id,
                    form,
                    (
                        "test_write_value_run.py"
                        "::test_write_value_case_runs_through_the_shipped_verbs",
                    ),
                )
        elif view_scenario_runner.runs(case):
            for form in view_scenario_runner.forms(case):
                if form == "wire" or case.case_id in view_scenario_runner.TYPED_CALLS:
                    yield Exercise(case.case_id, form, (_VIEW_SCENARIO_DRIVER,))


def _each(case_ids: Iterable[str], form: Form, driver: str) -> Iterator[Exercise]:
    return (Exercise(case_id, form, (driver,)) for case_id in case_ids)


def exercises(cases: Iterable[case_format.Case]) -> tuple[Exercise, ...]:
    """Every pair the suite runs: the ``cases`` a runner performs, then the
    stories and refusals registered by case."""
    stories = "test_story_run.py::"
    return (
        *_runner_exercises(cases),
        *_each(
            ("m-temporal-write-092",),
            "typed",
            f"{stories}test_a_finite_transaction_time_pinned_view_is_read_only",
        ),
        *_each(
            (story.case_id for story in READ_STORIES if story.case_id not in WIRE_READS),
            "typed",
            f"{stories}test_read_story_runs_through_the_shipped_surface",
        ),
        *_each(
            sorted(_ROW_LOCK_READS),
            "wire",
            f"{stories}test_read_story_runs_through_the_shipped_surface",
        ),
        *_each(
            sorted(WIRE_READS),
            "wire",
            f"{stories}test_a_wire_read_reports_its_execution_lifecycle",
        ),
        *_each(
            (story.case_id for story in PAGE_STORIES),
            "typed",
            f"{stories}test_page_story_runs_through_the_shipped_surface",
        ),
        *_each(
            (story.case_id for story in WRITE_STORIES if story.kind != "boundary"),
            "typed",
            f"{stories}test_story_runs_through_the_shipped_surface",
        ),
        *_each(READS, "typed", "test_typed_case_run.py::test_a_typed_query_answers_its_cases_read"),
        *_each(
            WRITES,
            "typed",
            "test_typed_case_run.py::test_typed_writes_leave_what_their_case_states",
        ),
        *_graph_story_exercises(),
        *_each(
            (case_id for case_id in _BACK_REFERENCE_READS if case_id not in GRAPH_STORIES_BY_ID),
            "typed",
            _BACK_REFERENCE_DRIVER,
        ),
        *_each(_BACK_REFERENCE_READS, "wire", _BACK_REFERENCE_DRIVER),
        *_each(
            _TYPED_QUERY_REFUSALS,
            "typed",
            "test_object_query_no_drift.py::test_find_refuses_the_corpus_query",
        ),
        *_each(
            ("m-object-query-011",),
            "typed",
            "test_object_query_no_drift.py"
            "::test_a_sorted_read_refuses_the_corpus_keys_naming_one_attribute_twice",
        ),
        *(
            exercise
            for form in FORMS
            for exercise in _each(
                _WRITE_REFUSALS[form],
                form,
                "test_write_no_drift.py::test_the_public_write_refuses_the_corpus_input",
            )
        ),
    )


def unreachable(cases: Iterable[case_format.Case]) -> tuple[Unreachable, ...]:
    """Every pair a form has no public call for."""
    return (
        *(entry for case in cases for entry in _runner_differences(case)),
        *(
            Unreachable(case_id, "typed", difference)
            for difference, case_ids in _TYPED_DIFFERENCES.items()
            for case_id in case_ids
        ),
    )


def _runner_differences(case: case_format.Case) -> Iterator[Unreachable]:
    """The forms ``case`` cannot be performed in, by the difference that records why."""
    if boundary_runner.allocates_ahead(case):
        performed, difference = (), _ALLOCATION_DIFFERENCE
    elif edit_runner.runs(case):
        performed, difference = ("typed",), _EDIT_DIFFERENCE
    elif view_scenario_runner.runs(case):
        performed, difference = view_scenario_runner.forms(case), _EDIT_DIFFERENCE
    elif write_value_runner.runs(case):
        performed, difference = write_value_runner.forms(case), _SOURCE_DIFFERENCE
    else:
        return
    yield from (
        Unreachable(case.case_id, form, difference) for form in FORMS if form not in performed
    )


def partition(
    cases: Iterable[case_format.Case],
    exercised: Iterable[Exercise],
    unreached: Iterable[Unreachable],
) -> Placements:
    """Place every pair of ``cases``: as registered, and ``already-covered`` where
    no registration names it.

    :class:`PartitionError` names every pair registered more than once, every
    exercised pair with no driver, and every registration whose case is not among
    ``cases``.
    """
    placements: dict[str, dict[Form, Placement]] = {
        case.case_id: dict.fromkeys(FORMS, "already-covered") for case in cases
    }
    registered = [*exercised, *unreached]
    pairs = Counter((entry.case_id, entry.form) for entry in registered)
    problems = [
        f"{case_id} {form} is registered {count} times"
        for (case_id, form), count in sorted(pairs.items())
        if count > 1
    ]
    problems.extend(
        f"{entry.case_id} {entry.form} is exercised by no driver"
        for entry in registered
        if isinstance(entry, Exercise) and not entry.drivers
    )
    problems.extend(
        f"{case_id} is registered but the claim selects no such case"
        for case_id in sorted({case_id for case_id, _ in pairs} - placements.keys())
    )
    if problems:
        raise PartitionError("\n".join(problems))
    for entry in registered:
        placements[entry.case_id][entry.form] = (
            entry if isinstance(entry, Unreachable) else "exercised"
        )
    return placements


def render_partition(placements: Placements) -> str:
    """The committed partition file: one line per case, in case order."""
    return "".join(
        f"{case_id}: {{{', '.join(f'{form}: {_spelling(forms[form])}' for form in FORMS)}}}\n"
        for case_id, forms in sorted(placements.items())
    )


def _spelling(placement: Placement) -> str:
    if isinstance(placement, Unreachable):
        return f"{{unreachable: {placement.difference}}}"
    return placement
