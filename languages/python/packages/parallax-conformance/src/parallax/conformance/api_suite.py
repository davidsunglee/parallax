from __future__ import annotations

import inspect
from collections.abc import Callable, Mapping
from dataclasses import dataclass, field
from typing import Final

from parallax.conformance import (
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
)
from parallax.conformance.claim import SNAPSHOT_CLAIM, Claim
from parallax.conformance.graph_stories import (
    GRAPH_STORIES,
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

__all__ = [
    "CASE_SKIP_REASONS",
    "EXAMPLES",
    "RECIPES",
    "SKIP_REASONS",
    "Example",
    "Partition",
    "Recipe",
    "Skip",
    "active_slice",
    "authored_slice",
    "build_skips",
    "compute_partition",
    "partition_report",
    "stale_skip_reasons",
]


@dataclass(frozen=True, slots=True)
class Example:
    """A documented idiomatic public-API example exercising one corpus case."""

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
            "    TX_TIME,\n"
            "    VALID_TIME,\n"
            "    Attr,\n"
            "    Bitemporal,\n"
            "    Edge,\n"
            "    KeySequence,\n"
            "    NoResultFound,\n"
            "    TemporalBound,\n"
            "    TxTemporal,\n"
            "    UnsupportedError,\n"
            "    UsageError,\n"
            "    WritePreconditionError,\n"
            "    attr,\n"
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
class Skip:
    """A reasoned skip: a corpus case with no idiomatic example yet, plus why."""

    case_id: str
    reason: str


@dataclass(frozen=True, slots=True)
class Partition:
    """The coverage-partition result over the active slice."""

    active: frozenset[str]
    exercised: frozenset[str]
    skipped: frozenset[str]
    errors: tuple[str, ...] = field(default_factory=tuple)

    @property
    def ok(self) -> bool:
        return not self.errors


# Registered idiomatic examples mirror corpus cases and are checked by the
# query no-drift guard, which serializes each example to its case's Object Query.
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
    # `then.databaseCalls`. The relationship quantifier siblings (the identical
    # correlated-EXISTS lowering over another relationship), the deep-fetch-bearing temporal
    # siblings, the multi-concrete polymorphic PROJECTING inheritance reads,
    # and the Customer value-object predicate-read siblings (whose flagship
    # reads are executed graph stories; see GRAPH_STORIES below)
    # are reasoned-skipped; see CASE_SKIP_REASONS.
    *(Example(story.case_id, story.title, read_story_snippet(story)) for story in READ_STORIES),
    *(Example(story.case_id, story.title, story.snippet) for story in PAGE_STORIES),
    # The developer transaction surface: each write example is
    # an executable story (`parallax.conformance.stories`) — the snippet is the
    # story's own source, the real-Postgres suite executes it through the shipped
    # `parallax.snapshot.connect` + `parallax-postgres` (test_story_run), and the
    # fake-port write no-drift guard drives the same function against the golden
    # DML. One source, three consumers: the guide cannot drift from execution.
    *(Example(story.case_id, story.title, story_snippet(story)) for story in WRITE_STORIES),
    # Rejected-case build-time proofs (m-predicate/m-navigate/m-value-object):
    # the idiomatic surface refuses the SAME invalid input the corpus's own
    # rejected lane grades, through the SAME model-aware validator
    # (`validate_predicate`), naming the SAME classified rule — proven by
    # `test_idiomatic_statement_build_rejects_the_corpus_rule`.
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
        "Animal.where(Pet.is_a(Dog, where=Animal.is_a(Cat)))\n"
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
    # Rejected-case build/buffer-time proof: the write-side counterpart of the
    # read-side proofs above —
    # `tx.insert` refuses the SAME invalid write the corpus's own rejected
    # lane grades, through the SAME concrete-subtype write rule
    # (`inheritance.validate_subtype_write`), naming the SAME classified rule —
    # proven by `test_idiomatic_write_build_rejects_the_corpus_rule`
    # (`tests/api/test_write_no_drift.py`).
    Example(
        "m-inheritance-088",
        "A keyed write aimed at an abstract inheritance position",
        'db.transact(lambda tx: tx.insert(Payment(id=10, amount=Decimal("200.00"))))\n'
        '# raises UsageError(code="abstract-write-target")',
    ),
    Example(
        "m-pk-gen-024",
        "A one-key increment document at a scalar member",
        "db.transact(\n"
        "    lambda tx: tx.wire.amend_if(\n"
        '        "Account", {"id": 1, "balance": {"increment": 5}}, version=1\n'
        "    )\n"
        ")\n"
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
        '# raises InvalidValueError(code="write-required-attribute-missing")',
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
        '# raises InvalidValueError(code="write-required-attribute-missing")',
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
        '# raises InvalidValueError(code="write-required-attribute-missing")',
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
        '# raises InvalidValueError(code="write-required-value-object-missing")',
    ),
    Example(
        "m-value-object-044",
        "A write missing a required TOP-LEVEL value object entirely",
        'db.transact(lambda tx: tx.insert(Shipment(id=5, name="Express")))\n'
        '# raises InvalidValueError(code="write-required-value-object-missing")',
    ),
    # Rejected-case preparation proofs for predicate writes: the Typed verb
    # refuses the SAME instruction the corpus's own rejected lane prepares
    # through Wire, naming the SAME classified rule — proven by
    # `test_idiomatic_predicate_write_rejects_the_corpus_rule`
    # (`tests/api/test_write_no_drift.py`).
    Example(
        "m-batch-write-047",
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
        "m-batch-write-048",
        "A predicate deletion of a Transaction-Time Entity",
        'db.transact(lambda tx: tx.delete_where(Balance.where(Balance.acct_num == "A-1")))\n'
        '# raises UsageError(code="set-based-write-target-unsupported")',
    ),
    Example(
        "m-batch-write-049",
        "A predicate replacement of a Bitemporal Entity",
        "db.transact(\n"
        "    lambda tx: tx.replace_where(\n"
        '        Position.where(Position.acct_num == "A-1"),\n'
        '        Position(id=1, acct_num="A-1", value=Decimal("0.00")),\n'
        "    )\n"
        ")\n"
        '# raises UsageError(code="set-based-write-target-unsupported")',
    ),
    # Persistence-admission proofs: each Typed verb refuses the SAME write to a
    # ReadOnly Entity the corpus's rejected lane prepares through Wire, naming the
    # SAME classified rule before anything is written — proven by
    # `test_idiomatic_read_only_write_rejects_the_corpus_rule`
    # (`tests/api/test_write_no_drift.py`).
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
    # Wire payload-order proofs: each Wire verb refuses the SAME payload the
    # corpus's rejected lane prepares, naming the SAME classified rule before
    # anything is written — proven by
    # `test_idiomatic_wire_payload_rejects_the_corpus_rule`
    # (`tests/api/test_write_no_drift.py`).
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
        "m-batch-write-055",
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
    # `parallax.snapshot.connect` + `parallax-postgres` (test_story_run),
    # grading the mirrored case's own oracle (a `then.graph` position, a
    # closed-world `UnloadedRelationshipError`, a `pin`/`edge_of` coordinate, or
    # a scenario's own per-step observable, `sameObjectAs` included).
    *(Example(story.case_id, story.title, graph_story_snippet(story)) for story in GRAPH_STORIES),
    *(
        Example(case.case_id, edit_runner.title(case), edit_runner.snippet(case))
        for case in edit_runner.reachable_edit_cases()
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

# Primary module -> reason its active cases have no idiomatic API example.
# The registry is intentionally independent of the active slice, so an active
# case absent from both registries fails the coverage partition. Per-story
# clocks are factories, allowing temporal stories to use distinct
# Transaction-Time instants without sharing exhausted clock state.
SKIP_REASONS: Final[dict[str, str]] = {
    "m-core": (
        "m-core neutral-type behaviour has no standalone developer surface; it is "
        "exercised through the read path"
    ),
    "m-descriptor": (
        "descriptor introspection is proven by the descriptor no-drift guard; the read "
        "path compiles/runs its descriptor cases"
    ),
    "m-document-codec": (
        "the portable document encoding has no developer surface of its own: a leaf's "
        "spelling is never named, chosen, or observed by an application, which is the "
        "module's reason to exist. Its comparison decisions are graded byte-exact by "
        "the compile/run lanes over `models/document-codec.yaml`, whose declaration — "
        "one leaf of every neutral type inside one occurrence — is itself mirrored by "
        "idiomatic classes and proven equivalent by the descriptor no-drift guard; its "
        "two encoding witnesses are writeSequence cases the reference harness executes "
        "against both engines"
    ),
    "m-predicate": (
        "representative predicate and grouping spellings are exercised as idiomatic "
        "examples; the remaining cases in this bucket are graded through the "
        "compile/run lanes"
    ),
    "m-object-query": (
        "the ordering-and-cap spelling is exercised as an idiomatic example "
        "(`m-object-query-003`); the remaining clause witnesses — the single-key "
        "orderings, all four Null Placement combinations, the rejected Sort Key "
        "position, and the ordered narrowed include root — vary the query VALUE a "
        "developer builds rather than the call that builds it, which is one "
        "`order_by(...).limit(...)` story restated per clause value, so they are "
        "graded byte-exact through the compile/run lanes instead"
    ),
    "m-temporal-read": (
        "the representative as-of spelling is exercised as an idiomatic example; the "
        "remaining temporal-read cases are graded end-to-end by the run lanes. The gated "
        "Transaction-Time close after a find (`m-temporal-read-009`) is a single-group "
        "scenario graded by the run lane alone (query-result-dependent): its developer "
        "spelling is the exercised `tx.terminate` close (`m-temporal-write-003`), and what it "
        "adds is the framework-emitted `and in_z = ?` gate no caller spells. The "
        "stale-`in_z` race (`-010`) and the replay of a conflicted "
        "Transaction-Time-Only write (`-011`) have their own case-scoped entries below"
    ),
    "m-db-error": (
        "the m-db-error corpus cases are graded end-to-end by the run lanes — the "
        "single-connection triggers by the error run sweep, the two-connection "
        "choreography by the case-driven concurrency rounds runner "
        "(`parallax.conformance.concurrency_runner`); the neutral DatabaseError surface "
        "the developer sees "
        "is exercised through the transact abort/retry unit tests"
    ),
    "m-auto-retry": (
        "the bounded retry loop is implemented (parallax.core.internal.auto_retry) and proven "
        "by fake-port unit tests of db.transact (test_database_transact), including the "
        "recoverable-conflict classification; the boundary-shape cases (transient retry, "
        "a `maxRetries` of 0 disabling the loop, and bound exhaustion) are graded end-to-end "
        "by the "
        "case-driven boundary runner (`tests/api/test_boundary_run.py`, "
        "driving the REAL db.transact against the provisioned database through a "
        "fault-injecting port decorator): a retry/backoff choreography has no "
        "single-callback idiomatic developer spelling distinct from what the boundary "
        "runner already exercises directly"
    ),
    "m-concurrency": (
        "the versioned keyed LOCKING-mode advance has an "
        "idiomatic story (`m-concurrency-002`); the OPTIMISTIC-mode forms have none, for "
        "two DIFFERENT reasons: `-005` is a stale-gate case whose competing writer is "
        "applied out of band (`given.apply`), which no single-session story can stage, "
        "while `-006` and `-013` are single-session SUCCESSES needing no "
        "second writer at all — their developer spelling is the exercised `m-concurrency-002` "
        "story's observe-edit-update, taken under optimistic concurrency, and what they add "
        "is framework-emitted SQL no caller spells (the `and version = ?` gate optimistic "
        "mode renders, and the multi-column SET ordering ahead of ONE version advance). The "
        "conflict-lane replay (`-009`) has a usage-guide story, and the boundary "
        "runner's zero-bound and default-replay pair (`-010`/`-011`) and the interleaved "
        "two-session race (`-012`, over the `peer` seam) each have their own case-scoped "
        "entry below"
    ),
    "m-temporal-write": (
        "the milestone-chaining write forms (insert / close-and-chain update / "
        "terminate, plus the TPH/TPCS and value-object compositions) and the "
        "rectangle-split write forms (insert / amendUntil / terminateUntil / plain "
        "update / plain terminate, the optimistic observed-in_z gate, and the "
        "TPH/TPCS compositions) are graded end-to-end by the compile/run conformance "
        "lanes. Idiomatic stories exist for the Transaction-Time-Only insert / terminate "
        "/ close-and-chain-update family (`m-temporal-write-001`..`-005`, each over a "
        "per-story scripted clock, which is what lets one story chain milestones across "
        "several Transaction-Time instants), and for the flagship Bitemporal insert / "
        "amendUntil rectangle split (`-017`), `insertUntil` (`-019`), the plain-amend "
        "two-way degenerate (`-022`), and the plain insert (`-025`). The remaining cases "
        "have no idiomatic story, and what each is missing differs. The optimistic-gated "
        "chaining update (`-006`, a single-session success whose observed `in_z` is "
        "FRESH, so what it adds over the exercised chaining-update stories is the "
        "framework-emitted `and in_z = ?` predicate on the closing UPDATE rather than a "
        "developer spelling) is graded end-to-end by the run lane alone "
        "(query-result-dependent: it settles against its own group's find). "
        "`-018`/`-023` spell the "
        "TERMINATE half of the bounded/plain verb pair whose UPDATE half is exercised "
        "(`-017`/`-022`), so what distinguishes them is which segments the rectangle "
        "split leaves re-inserted. `-020`/`-024` add no second writer at all — their "
        "observed `in_z` is fresh and the gate matches — and what they grade beyond an "
        "exercised sibling is the framework-emitted `and in_z = ?` predicate no caller "
        "spells (`-020` closing exactly the rectangle its own group's find observed, "
        "query-result-dependent); `-021`, the stale-observation twin, has its own "
        "case-scoped entry below. Every one of those distinctions is an emitted-SQL "
        "or concurrency-staging contract, graded end-to-end by the compile/run "
        "conformance lanes (or the run lane alone for the query-result-dependent ones)"
    ),
    "m-database-binding": (
        "a binding's physical placement is graded end-to-end by the compile/run "
        "conformance lanes, which prepare every case's model under its own binding or "
        "the corpus default and compare exactly qualified SQL and table state, and its "
        "definition and resolution refusals by the rejected lane; the public Typed and "
        "Wire placement stories are the binding API tests "
        "(`tests/api/test_database_binding.py`), not a case-driven suite story"
    ),
    "m-model-evolution": (
        "describing the difference between two accepted models has no developer surface "
        "at all in this slice: nothing an application builds, connects, or executes "
        "reaches `evolve`, and an evolution case names no query, no write, and no "
        "database. Its cases are graded as VALUES by the database-free evolution run "
        "sweep (`tests/compatibility/test_evolution_sweep.py`), which compares the whole "
        "described Evolution against the case's own `then.evolution` through a refusing "
        "port, and structurally by the reference harness beside it"
    ),
    "m-storage-layout": (
        "canonical physical composition has no standalone developer surface. Its "
        "positive witnesses (shared-table applicability and effective physical "
        "nullability, table-per-concrete-subtype ancestry with legal sibling Column "
        "reuse, and the top-level document slot's position after every scalar tier) "
        "are graded end-to-end by the compile/run conformance lanes over the "
        "`storage-layout` model, which places already-mirrored table-per-hierarchy, "
        "table-per-concrete-subtype, and value-object declarations in one descriptor "
        "so physical composition can be witnessed — it adds no declaration construct "
        "of its own, so it carries no class mirror to write an instance-native story "
        "against (`tests/_support/mirrored_models.py`'s own UNMIRRORED reason). Its physical "
        "Column and Table mapping rejects are model-declaration invariants the Rule "
        "Set classifies at model construction (a `MetamodelValidationError` issue), not "
        "a query or write the Usage Guide's statement- and verb-level examples "
        "could spell"
    ),
    "m-batch-write": (
        "the set-based collapse and readless forms (multi-row INSERT collapse, batched "
        "UPDATE, collapsed DELETE, and readless predicate update/delete) are graded "
        "end-to-end by the compile/run conformance lanes. The readless predicate delete "
        "and amendment have idiomatic stories (`m-batch-write-005`, `tx.delete_where`; "
        "`m-batch-write-006`, `tx.amend_where`); the remaining forms have none, "
        "each for its own reason. `-001`/`-002`/`-003` are BUFFERED keyed writes — "
        "multi-row insert, per-key versus batched update, collapsed delete — spelling the "
        "same `tx.insert`/`tx.amend`/`tx.delete` verbs the exercised `m-unit-work` "
        "stories show (`-001`/`-005`/`-006`/`-009`), and adding only the planner's "
        "COLLAPSE decision, an emitted-SQL contract the compile lane grades byte-exact. "
        "`-050`, the empty amendment, is `-006`'s `tx.amend_where` naming no "
        "assignment, and its whole observable is that no statement runs, which the "
        "lanes grade by database-call count. `-051` through `-054` are `tx.replace_where` "
        "spelling the same readless update as `-006`/`-015`, adding only the "
        "completed SET, an emitted-SQL contract the conformance lanes grade "
        "byte-exact. "
        "The versioned per-key materialize (`-004`) carries its own case-scoped "
        "entry below"
    ),
}

# Case-scoped skips take precedence over the module registry. This lets a module
# be mostly exercised without a broad reason silently absorbing a case that
# loses its example; without an `m-unit-work` module entry, such a case fails the
# partition as "covered by neither."
_COALESCING_WITNESS_REASON: Final[str] = (
    "a same-transaction coalescing witness: it buffers an insert+update / insert+delete "
    "pair whose one-statement / zero-statement collapse is m-batch-write behavior — the "
    "planner folding is unit-pinned (test_write_lowering) and graded end-to-end by the "
    "compile/run conformance lanes too; no idiomatic story covers this exact "
    "same-transaction coalescing shape, for the m-batch-write bucket's own reason above"
)

_OBSERVED_STATE_COALESCING_REASON: Final[str] = (
    "an Observed-State Coalescing witness: several buffered writes settle against ONE "
    "observed state, and what the case grades is which single statement the flush emits "
    "for them. The developer spelling is ordinary — two `tx.amend` calls, or an update "
    "then a delete — so an idiomatic story would narrate the verbs rather than the "
    "collapse, which is a planner property the compile/run conformance lanes already "
    "grade end to end and `tests/unit/test_write_claims.py` pins per rule"
)

_OBJECT_CLAIM_COALESCING_REASON: Final[str] = (
    "the same Observed-State Coalescing witness against a target that observes no state: "
    "an unversioned Non-Temporal row's writes claim the OBJECT, and what the case grades "
    "is the single statement the flush emits for two of them. The developer spelling is "
    "the ordinary keyed verb an idiomatic story already shows, so what would be narrated "
    "is the collapse — a planner property the compile/run conformance lanes grade end to "
    "end and `tests/unit/test_write_claims.py` pins per rule"
)

_WRITE_GROUP_WITNESS_REASON: Final[str] = (
    "a Write Group call-shape witness: it buffers ordinary inserts an idiomatic story "
    "already shows, and what the case grades is that execution inserts two distinct "
    "objects' rows with one statement — an execution property the compile/run conformance "
    "lanes grade end to end and `tests/unit/snapshot/_handle/test_transaction_write_groups.py` "
    "pins per call shape"
)

_UNIQUE_VALUE_HAND_OFF_REASON: Final[str] = (
    "a flush-order witness: it amends two sources an idiomatic story already shows, and what "
    "the case grades is that two effects run in their authored order so the unique key "
    "admits the hand-off, an execution property the run conformance lane grades end to end "
    "and no developer verb spells"
)

_OBSERVED_GENERATION_REASON: Final[str] = (
    "an object-state KEYING witness: it grades which of a unit of work's several "
    "observed generations of one key a write settles against, which a case states by "
    "naming the find its value came from. A developer names it by holding the value that "
    "read returned, so there is nothing for an idiomatic story to spell — the reference "
    "exists because the corpus holds instructions rather than values"
)

_STREAMED_EVIDENCE_REASON: Final[str] = (
    "the observed-generation witness above, over STREAMED deliveries rather than finds: "
    "what it adds is that the delivery a root arrived through decides nothing about the "
    "write it licenses. A developer writes it by holding a value the stream handed over, "
    "which is `tx.stream` plus `tx.amend` and states nothing an idiomatic story could "
    "make its own claim — the reference exists because the corpus holds instructions "
    "rather than values, and the page partition each step authors is the same thing "
    "`_STREAMED_DELIVERY_REASON` records for the read-shape lane. Both halves are graded "
    "for real elsewhere: the run sweep drives the case's own deliveries against real "
    "Postgres and compares every page's statement and every gate's binds, and the "
    "evidence contract the surface adds on top is graded against the shipped surface by "
    "`tests/unit/test_transaction_streams.py`"
)

# Remaining active cases under graph and inheritance modules use case-scoped
# reasons grouped by identical justification.

# Rows-form inheritance reads (TPH tag-predicate/abstract-root/narrow, TPCS
# union-all/narrow) that are a REPRESENTATIVE SIBLING of an already-exercised
# SINGLE-CONCRETE example: the SAME correlated tag-predicate / superset-projection
# mechanism, proven once per shape (m-inheritance-001/012, the two exercised
# single-concrete-resolving reads), applied to a different family or narrow
# combination. No new developer-facing spelling to add; the no-drift guard
# already proves the mechanism these siblings would only repeat. (The
# MULTI-concrete-resolving siblings — abstract-root / narrow-to-2+-concretes —
# are NOT covered by this reason: see
# `_INHERITANCE_MULTI_CONCRETE_PROJECTION_UNREACHABLE_REASON` below, which is
# a genuinely different, structural block, not a mere spelling repeat.)
_TPH_ROW_SIBLING_REASON: Final[str] = (
    "a representative sibling of the exercised TPH single-concrete tag-predicate "
    "examples (m-inheritance-001/012): the SAME correlated tag-predicate + "
    "superset-projection mechanism, over a different family or narrow combination — no "
    "distinct developer-facing spelling to add"
)
_TPCS_ROW_SIBLING_REASON: Final[str] = (
    "a representative sibling of the exercised TPCS single-concrete/semi-join examples "
    "(m-inheritance-005/070/071): the SAME union-all-over-concretes + narrow-scope "
    "mechanism, over a different subtype combination — no distinct developer-facing "
    "spelling to add"
)
_TPCS_UNION_RESULT_SHAPE_REASON: Final[str] = (
    "the developer-facing spelling is `order_by(...)` / `.limit(...)`, already exercised "
    "as an idiomatic example (`m-object-query-003`), asked here of an abstract "
    "table-per-concrete-subtype target: the call a developer writes is identical and "
    "only the emitted statement differs, wrapping the union as a derived table so the "
    "result-shape tail has somewhere to land — which the compile/run lanes grade "
    "byte-exact on both dialects"
)
_TPH_POLYMORPHIC_EXISTS_SIBLING_REASON: Final[str] = (
    "a representative sibling of the exercised polymorphic-navigation examples "
    "(m-inheritance-070/071 for table-per-concrete-subtype; m-navigate-004/008/010 for "
    "the correlated-EXISTS form itself): the TPH analogue is the SAME "
    "EXISTS-over-effective-concrete-set mechanism, just the other inheritance strategy"
)
# A path-ROOT guard is authored by reaching an inherited relationship through a
# subtype (`Dog.owner`), so one class access spells exactly one subtype. Two guard
# relations need a multi-subtype `to` that no class access reaches: equivalence
# (`to: [Pet]` beside `to: [Cat, Dog]`) and proper overlap, which the family tree
# cannot produce from two single-class guards at all — any two of those are equal,
# disjoint, or nested. Both properties are graded by the corpus against the
# reference harness and by the planner's own unit tests, and the guard mechanism
# they share is executed for real by the three sibling stories.
_ROOT_GUARD_MULTI_SUBTYPE_SPELLING_UNREACHABLE_REASON: Final[str] = (
    "the guard relation needs a multi-subtype path-root guard (`to: [Cat, Dog]`), which no "
    "idiomatic spelling reaches: a root guard is authored by reaching an inherited "
    "relationship through ONE subtype class, and two single-class guards over one family "
    "are always equal, disjoint, or nested. Resolved-source-set hop identity at the root "
    "is graded by the corpus and by the planner's own unit tests, and the guard mechanism "
    "itself is executed for real (m-inheritance-074/075/076, `graph_stories.py`)"
)
_TEMPORAL_INHERITANCE_ROW_SIBLING_REASON: Final[str] = (
    "a representative sibling combining two INDEPENDENTLY exercised capabilities — the "
    "as-of spelling (m-temporal-read-003) and the TPH/TPCS single-concrete tag-predicate "
    "read (m-inheritance-001/005) — over a bitemporal instrument/rate family neither "
    "existing example mirrors; no new mechanism, no distinct spelling"
)

# The TPH concrete-target temporal read (m-inheritance-101, Bond): a strategy sibling
# of the concrete-target root-owned-axis inheritance mechanism m-inheritance-100's
# OWN ReadStory proves for real (through `db.find`, real Postgres, the SAME generic
# case-driven runner every other read story uses) — TPH's own tag-predicate
# composition is independently proven by m-inheritance-001, and its as-of
# composition by m-temporal-read-003; the genuinely new mechanism (a
# concrete-target read resolves its family's
# root-declared axes) is proven once, by the TPCS witness, not twice.
_CONCRETE_TARGET_TEMPORAL_ROOT_AXIS_SIBLING_REASON: Final[str] = (
    "a table-per-hierarchy strategy sibling of the concrete-target root-owned-axis "
    "inheritance mechanism `m-inheritance-100`'s own ReadStory proves for real (through "
    "`db.find`, real Postgres): TPH's own tag-predicate composition is already proven "
    "by `m-inheritance-001`, its as-of composition by `m-temporal-read-003` — the "
    "genuinely new mechanism (a concrete-target read resolves its family's root-declared "
    "axes) is proven once by the TPCS witness, not twice"
)

# Multi-concrete polymorphic PROJECTING inheritance reads (an abstract-root read,
# or a narrow resolving to 2+ concretes) — the `then.rows` originals
# (m-inheritance-003/-013/-015/-052): each states the position's scalar superset,
# `null` where a row's own branch contributes nothing, while `db.find` materializes
# per-variant Typed nodes (the Python binding: the right observation is
# `type(node)`, not a flattened dict), so a flat `then.rows` comparison can never be
# reproduced from typed instances for these — a permanent, structural non-fit, not
# a capability gap. Each of these four has an executed `then.graph` sibling proving
# the identical capability through the shipped surface
# (m-inheritance-106/-107/-108/-109, `graph_stories.py`) — these four originals stay
# the flat-assertion witnesses permanently, run through `wire.find` by the run lane
# and cross-referencing their own `then.graph` sibling.
_INHERITANCE_MULTI_CONCRETE_PROJECTION_UNREACHABLE_REASON: Final[str] = (
    "a multi-concrete polymorphic PROJECTING read (an abstract-root read, or a narrow "
    "resolving to 2+ concretes) — the `then.rows` original: it states the position's "
    "scalar superset while `db.find` materializes per-variant Typed nodes "
    "(queries-and-results.md: the right observation is `type(node)`, not a flattened dict), "
    "so a flat `then.rows` comparison can never be reproduced from typed instances — a "
    "permanent, structural non-fit. Its own `then.graph` sibling "
    "(m-inheritance-106/-107/-108/-109 respectively) "
    "IS executed through `db.find` (`graph_stories.py`), proving the identical capability "
    "the OTHER way, so both assertions of the same behavior are expressed"
)

# Temporal inheritance-family termination splits into two skip reasons by which
# story the case is missing. The audit-only close's verb is exercised on a plain
# entity, so the family case adds only routing; the bitemporal terminations'
# verbs are exercised nowhere, on any surface.
_INHERITANCE_AUDIT_TERMINATE_REASON: Final[str] = (
    "an audit-only (Transaction-Time-Only) milestone close over a table-per-hierarchy or "
    "table-per-concrete-subtype family: graded end-to-end by the compile/run conformance "
    "lanes; no idiomatic story covers it because its developer spelling is the exercised "
    "`tx.terminate` close (`m-temporal-write-003`), typed at a concrete subtype, and what "
    "the family composition adds is table routing plus the shared-table tag guard — an "
    "emitted-SQL contract, not a spelling (the SAME posture the non-temporal "
    "inheritance-family write forms carry, `_INHERITANCE_WRITE_CONFORMANCE_LANE_REASON`)"
)
_INHERITANCE_BITEMPORAL_TERMINATE_REASON: Final[str] = (
    "a BITEMPORAL terminate / terminateUntil over a table-per-hierarchy or "
    "table-per-concrete-subtype family: graded end-to-end by the compile/run conformance "
    "lanes; no idiomatic story covers it because NO story spells a bitemporal "
    "termination at all — the exercised bitemporal stories are the insert and UPDATE "
    "halves (`m-temporal-write-017`/`-019`/`-022`/`-025`), and the plain-entity TERMINATE "
    "halves these compose (`m-temporal-write-023` plain, `-018` bounded) are themselves "
    "storyless for the `m-temporal-write` bucket's own reason above. What the family "
    "composition adds over those is table routing plus the shared-table tag guard"
)
# The composed TPH/audit/optimistic-lock case is an interleaved race, not a
# writeSequence: its skip turns on the second session its stale gate needs, not on
# a spelling an exercised story already shows.
_INHERITANCE_COMPOSED_CONFLICT_REASON: Final[str] = (
    "a table-per-hierarchy audit-only close GATED on a STALE observed Transaction-Time "
    "start (m-inheritance x m-temporal-write x m-concurrency composed): graded end-to-end by "
    "the run sweep's interleaved-group runner; no idiomatic story covers it because the "
    "staleness it grades is produced by a concurrent unit of work committing first over a "
    "session of its own, which one single-session callback cannot stage (the SAME posture "
    "the interleaved optimistic-lock races carry)"
)
# Non-temporal TPH/TPCS insert, update, and delete cases are graded end-to-end
# by the compile/run lanes, including deep-chain, sibling-branch, and
# optimistic-lock compositions. They have no idiomatic instance-native story.
_INHERITED_SCALAR_COLLECTION_REASON: Final[str] = (
    "the developer spellings are the abstract-target `db.find`, the concrete `tx.insert`, "
    "and the source-authorized `tx.amend` an inherited Entity already exercises, over "
    "members declared `Attr[tuple[T, ...]]`; what the case pins is where each family's "
    "collections are projected and bound, graded byte-exact by the compile lane and end "
    "to end by the database-backed run lane"
)
_INHERITED_SCALAR_COLLECTION_FLAT_ROWS_REASON: Final[str] = (
    "the `then.rows` original of m-inheritance-141/-142: it states the position's scalar "
    "superset while `db.find` materializes per-variant Typed nodes, so a flat `then.rows` "
    "comparison can never be reproduced from typed instances; the compile lane grades "
    "each branch's collection projection byte-exact and the database-backed run lane "
    "grades the superset rows"
)
_INHERITANCE_WRITE_CONFORMANCE_LANE_REASON: Final[str] = (
    "a non-temporal inheritance-family keyed write (table-per-hierarchy or table-per-"
    "concrete-subtype insert/update/delete, including the opt-lock composition pair): "
    "graded end-to-end by the compile/run conformance lanes; no idiomatic story covers "
    "an inheritance-family write, whose developer spelling is the plain-entity keyed "
    "write an exercised story already shows, typed at a concrete subtype"
)
# The abstract-root find licensing a concrete-subtype gated update is the one
# family write whose subject is NOT its write spelling: both halves of the
# observation it turns on are exercised, and what it pins is their junction.
_INHERITANCE_ABSTRACT_OBSERVATION_LICENSES_WRITE_REASON: Final[str] = (
    "an abstract-root find licensing the CONCRETE subtype's version-gated update: graded "
    "by the run lane alone (`compileEligibility: run-only` — the gate binds the version "
    "the group's OWN find returned). What it pins is not the write's spelling but the "
    "junction of two separately exercised halves: an abstract-root read resolving each "
    "row to its own concrete is executed for real (`m-inheritance-106`, "
    "`graph_stories.py`), and a write settling against the observation its own find "
    "produced is too (`m-unit-work-015`); no idiomatic story was authored for reading at "
    "the abstract root and naming the concrete in the write"
)
# The non-temporal optimistic-lock keyed write splits into two skip reasons: a
# stale gate needs a competing writer, while a matching gate needs none and is
# distinguished from its exercised locking-mode sibling only by emitted SQL.
_OPT_LOCK_STALE_GATE_SECOND_WRITER_REASON: Final[str] = (
    "a non-temporal optimistic-lock keyed write whose version gate is STALE when it "
    "runs (the 0-row conflict a zero bound leaves unreplayed): graded "
    "end-to-end by the run lane; no idiomatic story covers it because the staleness is "
    "produced by a competing writer applied out of band (`given.apply`), which one "
    "single-session callback cannot stage"
)
_OPT_LOCK_MATCHING_GATE_EMITTED_SQL_REASON: Final[str] = (
    "a non-temporal optimistic-lock keyed write whose version gate MATCHES — a "
    "single-session success needing no concurrent writer: graded end-to-end by the run "
    "lane; no idiomatic story covers it because its developer spelling is the exercised "
    "locking-mode advance's (`m-concurrency-002`: observe, edit, update) taken under "
    "optimistic concurrency, and everything it adds is framework-emitted SQL no "
    "caller spells — the `and version = ?` gate optimistic mode renders, and the "
    "multi-column SET ordering ahead of ONE version advance"
)
# A versioned set-based delete refuses the key-membership collapse its unversioned
# sibling takes (m-batch-write-003) and lowers per resolved row instead.
_BATCH_WRITE_VERSIONED_MATERIALIZE_REASON: Final[str] = (
    "a versioned set-based delete's per-key materialize, running under the declared "
    "`locking` preference where each keyed delete is UNGATED: graded end-to-end by the "
    "run lane; no "
    "idiomatic story covers it because what it pins is the planner's refusal to collapse "
    "a versioned set delete into one key-membership statement, an emitted-SQL contract rather "
    "than a developer spelling"
)
# The optimistic-conflict boundary witnesses cover a conflict surfacing after
# one attempt under a zero bound (`m-concurrency-010`) and replayed to success by
# default (`m-concurrency-011`, and `m-temporal-read-011` over a
# Transaction-Time-Only milestone) — graded by the SAME case-driven boundary
# runner the `m-auto-retry` module bucket names.
_OPT_LOCK_BOUNDARY_RUNNER_REASON: Final[str] = (
    "an optimistic conflict's own boundary witness (the conflict surfacing after one "
    "attempt under a zero bound, or replayed to success by default) is graded "
    "end-to-end by the case-driven boundary runner "
    "(`tests/api/test_boundary_run.py`) against the real, provisioned "
    "database (the boundary runner's own generic action mapping is deliberately not "
    "itself an idiomatic developer surface); a retry/backoff choreography has no "
    "single-callback idiomatic developer spelling distinct from what the boundary "
    "runner already exercises directly"
)
# The interleaved two-session optimistic-lock races (`m-concurrency-012` over a
# versioned row, `m-temporal-read-010` over a Transaction-Time-Only milestone,
# `m-temporal-write-021` over a bitemporal rectangle; `m-case-format` unit-of-work
# grouping) hold two concurrent
# `db.transact` units of work, each over a dedicated session of its own,
# sequenced in authored order — `parallax.conformance.engine.run_interleaved_scenario_case`.
_OPT_LOCK_INTERLEAVED_RACE_REASON: Final[str] = (
    "the interleaved two-session optimistic-lock race (two concurrently-held "
    "`db.transact` units of work, each over a dedicated session of its own, "
    "sequenced in authored order) is graded end-to-end by the run sweep's own interleaved-group "
    "runner (`parallax.conformance.engine.run_interleaved_scenario_case`); no idiomatic "
    "example exists (a two-connection race has no single-callback developer "
    "expression) — the reference harness remains its independent behavioral "
    "cross-check"
)
# The Locking strategy's single-connection golden (`m-concurrency-045`) verifies
# that an object find resolving to the Locking strategy carries the shared read
# lock and is graded end-to-end by the compile and run sweeps. Its own declared
# `locking` preference is all it needs (its api-conformance-lane runtime
# siblings `-046` and `-049` are already exercised above).
_READ_LOCK_HARNESS_GOLDEN_REASON: Final[str] = (
    "the module's own harness-lane single-connection golden (a Locking-strategy "
    "object find carries the shared read lock) is graded end-to-end by the "
    "compile AND run sweeps; no idiomatic example is "
    "needed beyond the runtime matrix's own api-conformance siblings "
    "(`m-concurrency-046`/`-049`, exercised as idiomatic read-story examples "
    "above) — this witness needs nothing from `db.transact` beyond the "
    "`locking` preference the case itself declares"
)
_READ_LOCK_PARTITIONED_GOLDEN_REASON: Final[str] = (
    "the wire-level locking golden proves one outer base-row lock over the cast-safe "
    "tag-partitioned TPH document relation and is graded by the compile/run sweeps; "
    "the API suite's existing locking-mode object-find story already proves the "
    "developer Concurrency Preference surface, while this case isolates SQL shape"
)
_READ_LOCK_STREAM_CONTINUATION_REASON: Final[str] = (
    "the Scenario-owned locking stream is graded end-to-end by the compatibility "
    "run sweep, including both page statements and their binds; "
    "test_snapshot_delivery_contract independently drives the same multi-page "
    "developer surface against live PostgreSQL and spends a published unversioned "
    "root's pessimistic authority on an update, so another narrative example would "
    "duplicate that dedicated contract proof"
)
# The Locking strategy's two-session behavioral proofs
# (`m-concurrency-050`/`-051`/`-055`/`-056`/`-057`/`-059`) cover a genuine
# two-connection concurrency property (a shared lock blocking/admitting a writer or
# a second reader) no single-session idiomatic example can demonstrate — graded by
# the case-driven `when.concurrency` rounds runner instead.
_READ_LOCK_TWO_SESSION_REASON: Final[str] = (
    "the two-session behavioral proof (a Locking-strategy reader's shared lock "
    "blocking/admitting a writer or a second reader) is graded end-to-end by the "
    "case-driven `when.concurrency` "
    "rounds runner (`parallax.conformance.concurrency_runner`, "
    "`test_run_sweep.test_read_lock_concurrency_rounds`) — a genuine two-connection "
    "concurrency property no single-session idiomatic example can demonstrate; the "
    "reference harness remains its own independent cross-check"
)
# The isolation scenarios (`m-unit-work-031`/`-032`/`-034`) each hold TWO units of
# work open at once and grade what the reading one observes across the writing
# one's commit. There is no single-callback developer expression of two concurrent
# units of work, exactly as `_OPT_LOCK_INTERLEAVED_RACE_REASON` records for the
# optimistic-lock race. The run sweep's interleaved-group runner drives all three
# (`test_run_sweep._INTERLEAVED_UOW_GROUP_CASES`).
_ISOLATION_SCENARIO_REASON: Final[str] = (
    "the guarantee a portable Isolation Level makes to a READING unit of work while a "
    "concurrent one writes: two units of work held open at once, which has no "
    "single-callback developer expression and therefore no idiomatic example. The "
    "reference harness grades it on both engines, which is also the only place the "
    "MariaDB half of the promise is observable at all; the run sweep's "
    "interleaved-group runner drives each against real Postgres through the shipped "
    "`db.transact`"
)
_ISOLATION_WITNESS_REASON: Final[str] = (
    "a two-session isolation witness: two transactions held open at once over the "
    "statements Parallax emits, which has no single-callback developer expression. The "
    "case-driven `when.concurrency` rounds runner "
    "(`parallax.conformance.concurrency_runner`) grades it against real Postgres, and "
    "the reference harness grades it on both engines"
)
_PK_GEN_FORMATION_REJECT_REASON: Final[str] = (
    "a `when.model` shared-allocator conflict Model Formation's m-pk-gen Rule Set "
    "classifies at model construction (a `MetamodelValidationError` issue), not a query or "
    "write the Usage Guide's statement- and verb-level examples could spell. Entity Classes "
    "declaring one KeySequence name with different settings form into the SAME issue "
    "(`tests/unit/core/pk_gen/test_pk_gen_rules.py` exercises that seam), but the observable "
    "is a rejected model, which the rejected sweep grades"
)
_PK_GEN_UNIT_PER_ROOT_REASON: Final[str] = (
    "a write sequence whose every entry is a unit of work of its own, so each reserves a block "
    "of its own (m-case-format *Reservation statements*), under a case binding placing the "
    "leaves and the allocator in schemas of their own: one developer root inserting the three "
    "drafts would hand the second and third keys out of the first block, which is the root's "
    "sharing the live suite proves (`tests/api/test_primary_key_generation.py`), while the "
    "per-unit blocks are graded end-to-end by the run lane and the reference harness"
)


_INHERITANCE_SIBLING_ATTRIBUTE_UNREACHABLE_REASON: Final[str] = (
    "a payload combining two SIBLING branches' own columns (CardPayment's `cardNetwork` AND "
    "CashPayment's `tendered`) has no idiomatic spelling: each concrete mirror class declares "
    "only its OWN branch's fields, and Pydantic's default `extra='ignore'` policy SILENTLY "
    "DROPS a field the target class does not declare (empirically verified: "
    "`CardPayment(..., tendered=...)` constructs successfully but never carries `tendered`), "
    "so no single typed instance can reproduce this payload's cross-branch shape to drive "
    "`tx.insert`/`tx.amend` through it — `test_write_instructions.py` exercises the "
    "classified rule directly at the write preparation seam (`prepare_insert`) instead. "
    "The same holds for the keyed-instruction twin (m-inheritance-131), whose row carries the "
    "sibling column alone: the typed surface reaches write preparation only through an "
    "instance, and the instance cannot carry the field"
)
_INHERITANCE_METADATA_FIELD_UNREACHABLE_REASON: Final[str] = (
    "an authored `tagValue` or `_type` has no idiomatic spelling: each is framework-owned "
    'metadata (m-inheritance "Metadata is framework-owned, never authored"), derived from '
    "the class and its `inheritance=ConcreteSubtype(tag_value=...)` at CLASS-DEFINITION "
    "time, never a per-instance Pydantic field a caller can pass to `tx.insert`/`tx.amend` "
    "— `test_write_instructions.py` exercises the classified rule directly at the write "
    "preparation seam (`prepare_insert`) instead"
)
_INHERITANCE_SET_BASED_UNSUPPORTED_UNREACHABLE_REASON: Final[str] = (
    "the idiomatic spelling EXISTS: `subtype-write-set-based-unsupported`'s natural "
    "developer-facing trigger is a set-based `_where` verb (`tx.amend_where` / "
    "`tx.delete_where`) targeting an inheritance family (execution.md, refused by "
    "`inheritance.reject_predicate_write`) — "
    "`test_transaction_predicate_writes.py` exercises it through `tx.amend_where`; the "
    "rejected-case's OWN keyless-row shape (`m-inheritance-089`) still has no idiomatic keyed "
    "spelling (no single typed instance construction denotes a payload with no primary key at "
    "all), so this remains a reasoned skip for the CASE's OWN authored shape — a permanent, "
    "structural non-fit, not a deferred story"
)

# `when.model` descriptor-shape rejects (m-inheritance-020..032, plus the
# root-ownership witnesses 098/099/129, plus the optimistic-
# locking root-ownership witnesses 102/103): a DIFFERENT validation surface
# than the Object Query rejected lane.
# `parallax.descriptor.validate_inheritance_families` classifies these exact rules for a raw
# descriptor, and the class grammar reaches most of them through a different
# surface: hierarchy-derived `parent`/`role` makes most of these shapes
# unspellable at all (Python's own class system additionally forbids a literal
# inheritance cycle), while the ones that stay spellable — a table on an
# abstract node, a descendant extending a temporal base of its own
# (098/099, `inheritance-temporality-not-root-owned`), a descendant declaring
# its own `optimisticLocking` attribute (102/103,
# `inheritance-optimistic-locking-not-root-owned`, ADR 0027) — are rejected
# either at class creation as an `entity-*` `UsageError` or at model construction
# as the shared formation-time `inheritance-*` issue
# (`test_inheritance_frontend.py`), never as a family refusal's code. No case in
# this group can therefore reproduce `then.rejectedRule` through the public
# class surface.
_INHERITANCE_DESCRIPTOR_REJECT_UNREACHABLE_REASON: Final[str] = (
    "a `when.model` raw-descriptor invariant `descriptor.validate_inheritance_families` "
    "classifies (parent/root/cycle/strategy/tag/temporal-axis-ownership/optimistic-"
    "locking-ownership/layout-ownership shape) — the class metaclass never calls this "
    "validator ("
    "`parent`/`role` are DERIVED from the live Python class hierarchy, never separately "
    "authored, so most of these malformed shapes — an unknown parent, a cycle, multiple "
    "roots, a missing root, a redeclared strategy, a duplicate/misplaced tag — have no "
    "idiomatic spelling at all); the table-placement rules AND a descendant's own "
    "temporal base / `optimisticLocking` ARE independently authorable, but the class "
    "frontend's own existing checks raise a different, unclassified error in each case, "
    "not the family refusal's code — so reaching the classified vocabulary idiomatically "
    "would need a frontend path that does not exist, which is a structural non-fit "
    "rather than a missing story"
)

# The rules only Model Formation classifies are the `when.model` rejects the class
# grammar CAN spell: the role is authored per class, Python subclassing supplies the
# parent, and `attr(column=...)` or `TablePerHierarchy(...)` names a Column, so a
# concrete class with a concrete subclass, or a Column colliding with a materialized
# field key, reaches `DomainModel` construction and is refused there as the shared
# formation-time issue. The observable is a rejected model.
_INHERITANCE_FORMATION_REJECT_REASON: Final[str] = (
    "a `when.model` invariant Model Formation classifies at model construction "
    "(a `MetamodelValidationError` issue), not a query or write the Usage Guide's "
    "statement- and verb-level examples could spell. The class frontend reaches the "
    "SAME issue — a concrete class with a concrete subclass forms into "
    "`inheritance-concrete-subtype-with-children`, and a member or tag Column colliding "
    "with a materialized field key forms into `inheritance-materialization-key-collision`, "
    "each at `DomainModel` construction (`test_inheritance_frontend.py` and "
    "`test_type_column_routes.py` exercise that seam) — but the observable is a rejected "
    "model, not a developer verb an idiomatic story can narrate"
)

# Relationship-quantifier siblings of the exercised `.any(...)` / `.none(...)`
# examples: the same correlated-EXISTS lowering over another relationship.
_RELATIONSHIP_QUANTIFIER_SIBLING_REASON: Final[str] = (
    "a sibling of the exercised relationship quantifier examples "
    "(m-navigate-002/003/004/006/008/010): the IDENTICAL correlated-EXISTS lowering over "
    "another relationship — no distinct developer-facing shape to add"
)

_INHERITANCE_FAMILY_FORMATION_REJECT_REASON: Final[str] = (
    "a `when.model` family invariant Model Formation's Inheritance Rule Set classifies "
    "at model construction (a `MetamodelValidationError` issue), not a query or write "
    "the Usage Guide's statement- and verb-level examples could spell; the observable is "
    "a rejected model, which the rejected sweep grades"
)

# A result narrow naming a dormant position: the exercised narrow spelling over an
# empty selection.
_NARROW_EMPTY_EFFECTIVE_SET_REASON: Final[str] = (
    "the rejected lane's `narrow-empty-effective-set`: the developer spelling is the "
    "ordinary result narrow the exercised `m-inheritance-040` example shows, here naming "
    "an abstract subtype with no composed concrete descendant, and the refusal is graded "
    "by the rejected sweep"
)

# A back-reference level's refusal and its narrowed views: the ordinary include
# spelling, whose count and selection the run sweep grades.
_BACK_REFERENCE_PATH_REFUSAL_REASON: Final[str] = (
    "the rejected lane's `deep-fetch-past-back-reference`: the developer spelling is the "
    "ordinary include path the exercised orders stories show, and the refusal is graded by "
    "the rejected sweep and proven through every read in the unit suite"
)
_NARROWED_BACK_REFERENCE_REASON: Final[str] = (
    "a narrowed back-reference level: the developer spelling is the ordinary segment narrow "
    "the exercised stories show, and what this case pins is a Database Call count and a "
    "selection among fetched objects, which the run sweep grades. models/keeper.yaml has no "
    "classes in this package, so no story can be written against it here"
)

# Temporal deep-fetch GRAPH siblings of the executed m-navigate-013 story (the
# ONE representative proof that a root as-of pin propagates per-hop into a
# deep-fetch child level): every other axis/cardinality/model permutation of
# the SAME propagation mechanism.
_TEMPORAL_DEEPFETCH_GRAPH_SIBLING_REASON: Final[str] = (
    "a representative sibling of the EXECUTED `m-navigate-013` graph story (the "
    "as-of-pin-propagates-per-hop-into-a-deep-fetch-level capability, real-Postgres "
    "proven via `parallax.snapshot.connect` + `db.find`): the SAME propagation "
    "mechanism, a different axis/cardinality/model permutation — building a second "
    "executable story would re-prove the identical mechanism, not a new one"
)

# The Relational Document Layout relationship witnesses. Both traverse the very
# relationship shapes an executed story already spells; what they pin is where the
# layout PUT each level's members, which no developer surface names.
_DOCUMENT_LAYOUT_RELATIONSHIP_REASON: Final[str] = (
    "a relationship traversal over Relational Document Layout: the developer spelling "
    "is the ordinary hop / deep fetch the exercised orders stories already show, and "
    "what this case pins is physical — that both join endpoints keep Columns while "
    "every other member moves into each level's one Structured Column, which is "
    "`m-storage-layout`'s subject and has no developer surface. The classes for "
    "models/document-layout.yaml live in the test-support mirror rather than in this "
    "package, so no story can be written against them here"
)

# Snapshot-graph siblings of the executed orders-family graph stories (diamond
# identity, back-reference cycle, closed-world, empty root/intermediate): a
# different relationship shape (to-one nullable, shared-prefix dedup, declared
# ordering) over the SAME materializer already exercised for real.
_ORDERS_GRAPH_SIBLING_REASON: Final[str] = (
    "a representative sibling of the executed orders-family graph stories "
    "(m-snapshot-read-001/004/005/009/010/011): a different relationship shape "
    "(to-one nullable, shared-prefix dedup, declared child ordering) over the SAME "
    "assembler + frozen-node wrap already proven for real against Postgres"
)

# `models/person.yaml`'s own Person/Passport pair and `models/animal.yaml`'s
# own polymorphic owner (ALSO named `Person`) both name one canonical Entity,
# which is unremarkable once a model is an explicit class set: they are
# different classes in different models (`read_models.PERSON_MODEL` and
# `animal_owner.ANIMAL_MODEL`), so both flip to executable graph stories
# (`graph_stories.py`) and no case-scoped reason remains for either.
#
# Milestone-set GRAPH siblings of the executed history proof. `history` /
# `as_of_range` over a Transaction-Time entity answers one graph per
# milestone (`then.graphs`), and the shipped-surface half of that — a real
# `db.find(... .history(TX_TIME))` against Postgres resolving two milestones of
# one domain key as distinct milestone-pinned nodes — is executed and graded as the
# supplemental `graph_stories.history_of_a_concrete_temporal_node_
# distinguishes_milestones`. The wire half is graded for these two cases
# THEMSELVES: both are compile-exercised and run-exercised
# (`sweep_goldens._SNAPSHOT_READ_MILESTONE_SET_READS`), materializing and
# grading their own `then.graphs`. Neither case combines a scan with an include
# — neither query carries Includes at all — so the deferred
# `snapshot-history-includes` Feature says nothing about them.
_MILESTONE_SET_GRAPH_SIBLING_REASON: Final[str] = (
    "a representative sibling of the executed milestone-set graph proof "
    "(`graph_stories.history_of_a_concrete_temporal_node_distinguishes_milestones`, "
    "real-Postgres via `parallax.snapshot.connect` + `db.find(....history(TX_TIME))`, "
    "resolving one key's two milestones as distinct milestone-pinned nodes): the SAME "
    "per-milestone partition and milestone pin over a different model, and — for "
    "`m-snapshot-read-014` — with `as_of_range`'s overlap window in place of the full "
    "chain; both cases are themselves graded end-to-end by the compile AND run sweeps, "
    "which materialize their own `then.graphs`"
)

_STREAMED_DELIVERY_REASON: Final[str] = (
    "the corpus's streamed-delivery lane, whose claim is the PAGE PARTITION rather than "
    "the values published: the size each page asks for, lookahead root included, the "
    "Continuation Order coordinates each later page seeks from, and the page that came "
    "back short of what it asked for and so ended the delivery. An idiomatic story "
    "publishes roots and never statements, so one over "
    "`db.stream` would grade the graph its eager sibling already grades and nothing that "
    "makes the case a streamed one. Both halves are graded for real elsewhere: the run "
    "sweep drives `db.wire.stream` itself against real Postgres, compares every statement "
    "the delivery executed to the authored pages, and materializes the case's own result — "
    "`then.graph`, or the per-milestone `then.graphs` a milestone-set delivery publishes "
    "one milestone-pinned root at a time; and the delivery contract the surface adds on top — "
    "single pass, one view, scope binding, continuation past invalid stored data, and "
    "page-size invariance over storage the model describes, in BOTH namespaces — is "
    "graded against the shipped surface by `tests/unit/test_snapshot_stream.py`"
)

_PAGED_DOCUMENT_LAYOUT_REASON: Final[str] = (
    "a page over models/document-layout.yaml, whose classes live in the test-support "
    "mirror rather than in this package, so no story can be written against them here. "
    "Its developer spelling is the `page` call the executed paged stories already show; "
    "what it pins is the window's placement in SQL — after document ordering paths, on "
    "a partitioned or concrete-table union's outer select, or inside the candidate a "
    "locking partitioned page joins back from. The compile sweep holds production's "
    "`db.wire.page` statements to each golden, and the run sweep drives the same door "
    "against real Postgres, grading every statement, the ordered roots, and `hasNext`"
)

_PAGED_STEP_REASON: Final[str] = (
    "a paged read step in a locking unit of work, whose claim is the step's own statement "
    "order: the buffered insert flushes before the page's join-back statement reads and "
    "locks its window. The run sweep drives the scenario's `tx.wire.page` against real "
    "Postgres and compares every statement and the ordered roots; the Typed page's flush, "
    "write license, retry, and locks are graded against the shipped surface by "
    "`tests/api/test_offset_page.py`"
)

_SHARING_SCOPE_TWIN_REASON: Final[str] = (
    "the corpus's sharing-scope twins, whose claim is that a Sharing Scope moves no "
    "statement and no Wire document: the run sweep grades each arm at its own scope against "
    "real Postgres, and the static twin gate holds the two arms to one read. An idiomatic "
    "story over the same read would publish equal values and show nothing, because what a "
    "Sharing Scope changes is reference identity, which `tests/api/test_page_sharing.py` "
    "proves by counting unique published nodes"
)

_CORRUPT_STORED_STATE_REASON: Final[str] = (
    "the corpus's corrupt-stored-state lane, whose claim is a verdict about STORAGE the "
    "case itself wrote (`m-case-format` *Corrupting stored state*) rather than anything a "
    "client can do. An idiomatic story would have to author the same non-conforming "
    "document out of band and would then grade the classification the run sweep already "
    "grades over the real provider, position by position, against the case's own "
    "`then.storedDataIssues`. What the surface adds on top of that verdict — the evidence "
    "each published issue carries, its structural equality, and its absence from every "
    "automatic rendering — is graded against the shipped surface by "
    "`tests/unit/test_snapshot_classification.py` and `tests/unit/test_snapshot_conversion.py`"
)


# Value-object nested/absence/cast/array-traversal PREDICATE reads: rows-form,
# representative siblings of the Customer.address predicate graph stories NOW
# EXECUTED for real (m-value-object-001/002/007/015/016/017/019 in
# `graph_stories.py`, via the installed
# `vo_models.Customer`/`Location`/`Depot` mirror) — the SAME
# nested-path resolution / absence-collapse / any-element lowering, a
# different operator, depth, or dialect-cast variant: no distinct developer-
# facing shape to add, the SAME mechanism already proven against Postgres.
_VO_PREDICATE_SIBLING_REASON: Final[str] = (
    "a representative sibling of the Customer.address predicate graph stories now "
    "executed for real (m-value-object-001/002/007/015/016/017/019, `graph_stories.py`): "
    "the SAME nested-path resolution / absence-collapse / any-element lowering, a "
    "different operator, depth, or dialect-cast variant — no distinct developer-facing "
    "shape to add, the SAME mechanism already proven against Postgres"
)

_VO_CLASSIFIED_SELECTION_REASON: Final[str] = (
    "a representative sibling of the Customer.address stories executed for real: the nested "
    "null test (m-value-object-007) and bare `none` (m-value-object-016) already select through "
    "the absence collapse, and the whole-composite read (m-value-object-023) publishes these "
    "rows' classifications. This case composes them on one read, adding no developer-facing "
    "shape; the run sweep grades its diagnoses against `then.storedDataIssues`"
)

# Value-object STRUCTURE rejects: each empirically confirmed (a REPL probe
# against the shipped surface) to have NO idiomatic spelling that reaches
# `validate_predicate` with the corpus's own invalid shape — four DISTINCT
# failure modes, not one generic gap.
_VO_UNKNOWN_NESTED_FIELD_REASON: Final[str] = (
    "`Customer.contact` (the invalid path's first segment) is not a declared "
    "attribute at all: `vm.Customer.contact.city == ...` raises a plain Python "
    "`AttributeError` at attribute-access time — before any predicate exists to "
    "validate, so the corpus's own invalid shape (a schema-valid but model-unknown "
    "path) has no idiomatic spelling to build"
)
_VO_DEEPFETCH_SEGMENT_REASON: Final[str] = (
    "`.include(...)` only accepts `IncludePath` arguments; `Customer.address` (a "
    "value-object expression, not a relationship) raises a plain Python `TypeError` "
    "when passed to it — the type system itself prevents authoring the corpus's "
    "invalid deep-fetch-through-a-value-object shape"
)
_VO_QUANTIFIED_SINGLE_REASON: Final[str] = (
    "`Customer.address` is a single value-object expression, which offers "
    "`exists()` / `not_exists()` and no quantifier: `Customer.address.any(...)` is a "
    "static error and raises `AttributeError` at access — the corpus's invalid "
    "quantifier over a single value object has no idiomatic spelling to build"
)

# Value-type mismatch (m-value-object-043): empirically confirmed (a REPL
# probe against the shipped surface) to have NO idiomatic spelling through
# `tx.insert` — `ContactAddress(street=42, ...)` raises Pydantic's own
# `ValidationError` (a `str` field never coerces an `int`) before the
# instance can even be constructed, let alone reach write preparation. Its
# four Contact/Shipment siblings (`-039..042`/`-044`) do have an idiomatic
# spelling through `vo_models.py` and are exercised as build-time proofs
# above. This case is a sanctioned exception because its invalid input is
# unrepresentable through the typed surface.
_VO_PORTABLE_LITERAL_UNREACHABLE_REASON: Final[str] = (
    'the case authors a WIRE literal — the string `"-0.00"` at a `numeric(12,2)` — and the '
    "typed surface has no position for one: `SampleProfile.amount` is a `decimal.Decimal` "
    "field, so a developer hands over a native `Decimal` the input policy never parses "
    "(`coerce_neutral_input` admits no string for a `Decimal`), and Pydantic refuses the "
    "string before construction. The portable literal grammar this case pins belongs to the "
    "serde ingress (`decode_wire`), which `test_metamodel_values.py` exercises "
    "directly; there is no idiomatic spelling that routes a wire literal through `tx.insert`"
)

_VO_WIRE_INTEGER_OUT_OF_SPACE_UNREACHABLE_REASON: Final[str] = (
    "the case authors an out-of-range WIRE integer at `Contact.id`, while the typed "
    "surface accepts only an already-constructed native `int64` member. Pydantic rejects "
    "the value while constructing `Contact`, before `tx.insert` can exercise the serialized "
    "`decode_wire` classification. The conformance rejected lane and m-wire codec tests grade "
    "the normative `neutral-literal-out-of-space` result; no idiomatic Typed spelling can "
    "route this authored Wire number through the write verb"
)

_VO_VALUE_TYPE_MISMATCH_UNREACHABLE_REASON: Final[str] = (
    "`ContactAddress(street=42, ...)` raises Pydantic's own `ValidationError` (a `str` "
    "field never coerces an `int`) before the instance can even be constructed, let alone "
    "reach write preparation — the type system itself prevents authoring the corpus's "
    "invalid value-type-mismatch shape through `tx.insert`; its four Contact/Shipment "
    "siblings (`-039..042`/`-044`) DO have an idiomatic spelling and are exercised as "
    "build-time proofs against the installed mirror. This case's own skip is a "
    "sanctioned exception: Pydantic's own field-level coercion makes the "
    "corpus's invalid shape structurally unrepresentable through the typed surface, not "
    "a coverage gap this frontend can idiomatically close"
)

# Depth-0 write validation (m-value-object-069/070): the SAME sanctioned
# exception one level out. The corpus grades a bare `when.write` row against the
# ENTITY's own Attributes, and this frontend declares each of them a Python field,
# so a missing required Attribute and an uncoercible literal are refused at
# construction and neither shape can reach a validator.
_VO_DEPTH_ZERO_ATTRIBUTE_UNREACHABLE_REASON: Final[str] = (
    "the defect sits at the ENTITY's own Attribute, which this frontend declares as a "
    "Python field: `Contact(id=1, address=...)` (omitting the required `name`) and "
    "`Contact(id='five', ...)` each raise Pydantic's own `ValidationError` before the "
    "instance exists, let alone reaches write preparation. Same sanctioned exception as "
    "m-value-object-043's, one level out from the document: the type system prevents "
    "authoring the invalid shape, so this is not a coverage gap the frontend can close"
)

# Occurrence-shape write validation (m-value-object-071/072/073): a Value Object
# member position admits only its own class (or, for a `many`, a tuple of them), so
# the frontend refuses a scalar there with its OWN TypeError before any validator
# runs — a stronger refusal than Pydantic's, and equally unreachable.
_VO_OCCURRENCE_SHAPE_UNREACHABLE_REASON: Final[str] = (
    "a Value Object member accepts only an instance of its class — never a raw mapping "
    "and never a scalar — so `Contact(address='1 Main St')`, `phones='555'`, and "
    "`phones=('555',)` each raise the frontend's own `TypeError` at construction "
    "(\"requires a 'ContactAddress' instance\" / \"requires a tuple of 'ContactPhone' "
    "instances\" / \"element '555' is not a 'ContactPhone' instance\"), before "
    "write preparation sees anything. Same sanctioned exception as m-value-object-043's: "
    "the type system prevents authoring the corpus's invalid occurrence shape"
)

# The remaining value-object write-family siblings each use the matching
# module-level reason above.
_VO_BATCH_WRITE_REASON: Final[str] = (
    "a multi-row (batched) insert, each row's whole value-object document carried as "
    "one atomic document bind — the set-based flush collapse is graded "
    "end-to-end by the compile/run conformance lanes, matching this registry's own "
    "m-batch-write bucket reason; no idiomatic story was authored for this VO-bearing "
    "batched shape"
)
_VO_SQL_NULL_STORAGE_REASON: Final[str] = (
    "a null value object written by a single-row insert, a multi-row insert, or an "
    "amend: the developer spelling is the null `address` the m-value-object-027 story "
    "already shows, and what these cases pin is the stored state — SQL NULL, not JSON "
    "null — which the case's own `referenceSql` oracle and the run lane's driver-bind "
    "grading observe; the compile/run conformance lanes grade their emitted SQL and binds"
)
_VO_OPT_LOCK_CONFLICT_REASON: Final[str] = (
    "a versioned write under an optimistic-lock gate over a value-object-bearing "
    "entity: the m-concurrency keyed-write machinery is graded end-to-end by the "
    "compile/run conformance lanes; no idiomatic story was authored for this VO-bearing "
    "optimistic-conflict shape, matching this registry's own m-concurrency bucket reason"
)
# The finite-pin mutation contrast pair (a finite Valid-Time pin stays writable;
# a finite Transaction-Time pin is read-only) is graded end-to-end by the run
# sweep through the conformance adapter's `errors` observation, and the
# developer-facing refusal itself is unit-pinned at every keyed verb.
_BITEMP_PIN_CONTRAST_REASON: Final[str] = (
    "the finite-pin mutation contrast witness (a finite Valid-Time pin stays writable — "
    "the retroactive correction; a finite Transaction-Time pin is read-only, "
    "`transaction-time-pin-read-only`): graded end-to-end by the run sweep's "
    "`expectError` grading through the adapter's `errors` observation "
    "(`m-conformance-adapter`), and the developer-facing refusal itself is unit-pinned "
    "at every keyed verb (`UsageError` `transaction-time-pin-read-only`, "
    "test_transaction_writes.py); no idiomatic story exists beyond that refusal — the "
    "writable half's full rectangle-split lowering already has its own idiomatic story "
    "(`m-temporal-write-022`)"
)

_PER_VIEW_PIN_REASON: Final[str] = (
    "the per-view mutation witness (two reads of ONE primary key at coordinates "
    "resolving to DIFFERENT milestones leave two independently pinned views, so the "
    "mutation verb answers per view rather than per key): graded end-to-end by the run "
    "sweep's `expectError` grading through the adapter's `errors` observation "
    "(`m-conformance-adapter`) — accepted on the Valid-Time-pinned view, "
    "`transaction-time-pin-read-only` on the Transaction-Time-pinned one — and the "
    "refusal itself is unit-pinned at every keyed verb (test_transaction_writes.py); "
    "the idiomatic spelling is the ordinary find-then-mutate every managed story "
    "already shows, twice"
)

_METAMODEL_MODEL_REJECT_UNREACHABLE_REASON: Final[str] = (
    "a `when.model` foundational Metamodel invariant the fixed resolver classifies at "
    "model construction (a `MetamodelValidationError` issue), not a query or write "
    "the Usage Guide's statement- and verb-level examples could spell. The class "
    "frontend reaches the SAME issue — it derives the primary-key Index and hands it to "
    "the same resolver, so an `indices=` entry claiming the derived name is refused "
    "identically (`test_domain_model.py` exercises it at that seam) — but the "
    "observable is a rejected model, not a developer verb an idiomatic story can narrate"
)

_METAMODEL_FORMATION_REJECT_REASON: Final[str] = (
    "a `when.model` foundational Metamodel invariant the fixed resolver classifies at "
    "model construction (a `MetamodelValidationError` issue), not a query or write the "
    "Usage Guide's statement- and verb-level examples could spell; the observable is a "
    "rejected model, which the rejected sweep grades"
)

_TEMPORAL_MEMBER_RESERVED_UNREACHABLE_REASON: Final[str] = (
    "a `when.model` foundational Metamodel invariant the fixed resolver classifies at "
    "model construction (a `MetamodelValidationError` issue), not a query or write the "
    "Usage Guide's statement- and verb-level examples could spell. The class frontend "
    "reaches the SAME issue for a member a non-temporal class names after a temporal "
    "endpoint, and refuses one below a temporal base earlier, at class definition "
    "(`test_domain_model.py` exercises both at that seam) — but the observable is a "
    "rejected model, not a developer verb an idiomatic story can narrate"
)

_INVALID_ROOT_WRITE_VALUE_REASON: Final[str] = (
    "the invalid-root write-authority witness: the case-driven write-value runners "
    "(`tests/api/test_write_value_run.py` against real Postgres and "
    "`tests/unit/conformance/test_write_value_runner.py` Docker-free) arrange its "
    "`invalidRoot` through an explicitly corrupted Customer read, then drive the real "
    "`tx.amend` verb and prove the diagnostic node is refused before DML. This case "
    "needs that invalid-root arranger rather than the generic provenance-token mapping "
    "used by m-unit-work-017 through -020"
)

_SOURCE_ADMISSION_REASON: Final[str] = (
    "a current-attempt source-admission witness (m-unit-work *Current-attempt source "
    "admission*, m-case-format *Keyed write action steps*): graded end-to-end by the "
    "case-driven write-value runner (`tests/api/test_write_value_run.py` against real "
    "Postgres and `tests/unit/conformance/test_write_value_runner.py` Docker-free), which "
    "reads the value where its `sourceRead` says — standalone, in a read-only transaction, or "
    "in an earlier transaction — before the writing one opens, and drives the real "
    "`tx.amend` and `tx.wire.amend` over it. The migration a caller holding such a value "
    "makes is the `amend_if` usage-guide example (`m-unit-work-056`)"
)

_SHARED_STATE_ROOT_AUTHORITY_REASON: Final[str] = (
    "the root-local authority sibling of the corrupt-storage lane: the run sweep "
    "grades this case's two-root graph and stored-data diagnosis against the real "
    "provider, while `tests/unit/snapshot/test_read_evidence.py` proves the additional "
    "authority claim the graph cannot render — two root-local Customer nodes may borrow "
    "one page-owned Entity State, but only the node reached through the valid root "
    "carries Read Evidence. m-unit-work-028 separately grades the invalid node's "
    "write-visible refusal"
)

_WRITE_VALUE_PROVENANCE_REASON: Final[str] = (
    "a keyed write value-provenance witness (m-unit-work *Write value provenance*, "
    "m-case-format *Keyed write action steps*): graded end-to-end by the case-driven "
    "write-value runner (`tests/api/test_write_value_run.py`, driving the REAL "
    "`tx.insert` / `tx.amend` against the provisioned database, and "
    "`tests/unit/test_write_value_runner.py` Docker-free), which arranges each stated "
    "provenance through the source that produces it: a read through the source under "
    "test, a read through the second managed source the adapter supplies "
    "(`foreign_lifecycle_source.ForeignLifecycleSource`), and a plain construction "
    "for the one token no managed read produced. The runner's generic "
    "provenance-to-value mapping is deliberately not a per-case hand function, and the "
    "refusals themselves are unit-pinned at every keyed verb "
    "(`UsageError` `write-value-*`, test_transaction_writes.py); the idiomatic spelling is "
    "the ordinary find-then-write every managed story already shows, called with the "
    "value the other verb accepts"
)

_EXECUTION_LIFECYCLE_SWEEP_GRADED_REASON: Final[str] = (
    "the harness-lane half of the m-execution-lifecycle spine: each carries golden SQL and "
    "its `then.executionLifecycle` oracle is graded end-to-end by the run sweep "
    "(`tests/compatibility/test_run_sweep.py`) against the stream a REAL execution delivered "
    "to an installed Provider. The observable is the delivery itself rather than a developer "
    "verb — an application reaches it by naming a Provider at `connect`, which the joined "
    "story above already shows — so an idiomatic example would narrate the same seam twice"
)

_EXECUTION_LIFECYCLE_BOUNDARY_RUNNER_REASON: Final[str] = (
    "an m-execution-lifecycle spine case whose stream needs an injected fault and an "
    "exhausted retry bound — observables a single-connection harness cannot provoke — "
    "graded end-to-end by the case-driven boundary runner "
    "(`tests/api/test_boundary_run.py`), which drives the REAL `db.transact` against the "
    "provisioned database and compares the whole delivered stream to the case's own "
    "`then.executionLifecycle`. A retry/exhaustion choreography has no single-callback "
    "idiomatic spelling distinct from what that runner already exercises directly"
)

_EXECUTION_LIFECYCLE_RESOURCE_RUNNER_REASON: Final[str] = (
    "an m-execution-lifecycle spine case whose stream needs an injected RESOURCE fault — an "
    "acquisition that grants no connection, or a release that cannot be confirmed — which "
    "no application call can ask a healthy database for and no single-connection harness can "
    "provoke, graded end-to-end by the case-driven boundary runner "
    "(`tests/api/test_boundary_run.py`) against the REAL `db.transact` and the provisioned "
    "database. The application spelling under test is an ordinary `db.transact`, which every "
    "transaction story here already shows; what the case pins is what the connection under it "
    "did, and only an injected fault reaches that"
)

_EXECUTION_AUTHORITY_BOUNDARY_RUNNER_REASON: Final[str] = (
    "an execution-authority join witness graded end-to-end by the case-driven boundary "
    "runner (`tests/api/test_boundary_run.py`), which derives the case's outer and "
    "independently authored joining scopes from one REAL Database Root and verifies the "
    "case's outcome and exact modeled Database Call count. The Usage Guide's "
    "`m-execution-authority-001` story separately executes the public root lifetime, scope "
    "selection, option derivation, and both authority modes; these remaining cases add only "
    "the refusal or login-equality variant already graded by the boundary runner"
)

# The root-configured boundary witnesses (m-case-format *Root configuration*):
# what each proves is what the loop DOES under a configured root — an
# invocation naming no option resolving all three from the root, a zero root
# bound (over a transient, and over a conflict, `m-concurrency-024`), a root level
# over every attempt, and each one's explicit override, plus the three-field
# join rule under a configured root — graded by the SAME case-driven boundary
# runner, which connects the case's root record and forwards only the authored
# request. The developer spelling those cases share is the one executable story
# above (`m-unit-work-041`).
_ROOT_OPTIONS_BOUNDARY_RUNNER_REASON: Final[str] = (
    "a Database Root's configured transaction default reaching the loop it governs — "
    "an invocation naming no option resolving all three from the root, "
    "a zero root bound disabling the loop, a root level requested on every attempt, "
    "each one's explicit per-call override, and a "
    "joining call held to the outer call's resolved values rather than the root's — "
    "graded end-to-end by the case-driven boundary runner (`tests/api/test_boundary_run.py`), "
    "which connects the REAL `db` with the case's own `TxnOptions` record and "
    "forwards only the fields the case authored; the developer spelling every one of "
    "these shares is the one root-options story the usage guide already shows "
    "(`m-unit-work-041`), so a second narrative per configured field would repeat it"
)
# The Retry Policy's boundary witnesses, beside the one story that spells it
# (`m-auto-retry-012`).
_RETRY_POLICY_BOUNDARY_RUNNER_REASON: Final[str] = (
    "one facet of a Retry Policy being one exact value — a tuned policy resolved and "
    "replayed under, a partial policy taking built-in rather than inherited values, a "
    "read-only invocation reporting its policy, and a join compared by value — graded "
    "end-to-end by the case-driven boundary runner (`tests/api/test_boundary_run.py`), "
    "which hands the REAL `db` the authored policy unchanged; the developer spelling is "
    "the one Retry Policy story (`m-auto-retry-012`)"
)
# The Locking strategy's root-configured golden witnesses: the locking stream
# inheriting its root's preference, the explicit optimistic override of that
# root, the standalone read a locking root leaves untouched, and the
# transactional read that inherits it. Each is a SQL shape the compile/run
# sweeps grade byte-exact and the reference harness executes independently; the
# developer spelling — `TxnOptions` at `connect` — is the root-options
# story above.
_READ_LOCK_ROOT_GOLDEN_REASON: Final[str] = (
    "a golden-SQL witness of a Database Root's configured `locking` preference — a "
    "`uow` group's transactional stream inheriting the shared-lock pages, the same "
    "stream lock-free under an explicit `optimistic` request, a standalone read the "
    "root's defaults never reach, and a transactional read requesting nothing that "
    "inherits the shared lock — graded end-to-end by the compile and run sweeps "
    "against the authored goldens and executed independently by the reference "
    "harness; the developer spelling is `TxnOptions(concurrency=...)` at "
    "`connect`, which the root-options story already shows, and the SQL shape is "
    "what these cases isolate"
)
_ACCESS_MODE_BOUNDARY_RUNNER_REASON: Final[str] = (
    "an access mode's own boundary obligation — a joining call refused for selecting "
    "the other mode, and an access-mode session setup that fails before the boundary "
    "opens — graded end-to-end by the case-driven boundary runner "
    "(`tests/api/test_boundary_run.py`), which drives the REAL `db.read_only` and "
    "`db.transact` against the provisioned database. The developer spelling is the "
    "read-only story the usage guide already shows (`m-execution-002`), whose refused "
    "writable join is the same refusal, so a story per direction would repeat it"
)
_READ_ONLY_READ_LOCK_GOLDEN_REASON: Final[str] = (
    "a golden-SQL witness that a read-only transaction's read renders no shared-row-lock "
    "suffix — under a `locking` root, and for an unversioned Entity whose writable reads "
    "take the fallback lock — graded end-to-end by the compile and run sweeps against the "
    "authored goldens; the developer spelling is the read-only story the usage guide "
    "already shows (`m-execution-002`), and the SQL shape is what these cases isolate"
)
_ISOLATION_BOUNDARY_RUNNER_REASON: Final[str] = (
    "a portable Isolation Level's own boundary obligation — a joining call refused for "
    "naming a second level, one requested level standing over every attempt of a retried "
    "invocation, a connection whose default the adapter judges at intake, and a session "
    "setup that fails before the boundary opens — graded end-to-end by the case-driven "
    "boundary runner (`tests/api/test_boundary_run.py`), which drives the REAL "
    "`db.transact` against the provisioned database. None has a single-callback idiomatic "
    "spelling that adds anything: the developer surface is the `isolation=` argument the "
    "usage guide's transaction examples already show, and what these cases assert is what "
    "the boundary does with it"
)

_EXECUTION_LIFECYCLE_STREAMED_ROOT_REASON: Final[str] = (
    "the m-execution-lifecycle spine's streamed case: its `then.executionLifecycle` oracle is "
    "graded end-to-end by the run sweep (`tests/compatibility/test_run_sweep.py`) against the "
    "stream a REAL `db.wire.stream` delivered to an installed Provider, and the spelling an "
    "application reaches that stream through — a Provider named at `connect` — is the one the "
    "joined story above already shows. What a streamed story would ADD is the page partition, "
    "which is what an idiomatic example cannot show at all: it publishes roots and never "
    "activities, so it would grade the graph the eager sibling already grades. The stream's "
    "own activity tree — a root of its own, one Stream Batch per page, and per-root "
    "publication outside every batch — is graded against the shipped surface by "
    "`tests/unit/test_execution_lifecycle_stream.py`"
)

_WIRE_EDIT_OCCURRENCE_REASON: Final[str] = (
    "the portable Wire `mutate` adapter's whole-occurrence replacement, graded from the "
    "case's own `expectRows` by the reference harness and by the Python compatibility "
    "run test `test_edit_occurrence_run_grades_each_derived_copy`. The idiomatic copy "
    "verb and its native state witnesses are exercised by "
    "the edit-shape examples, so repeating this mapping-only adapter spelling in the API "
    "suite would not add a developer surface"
)

_RELATIONSHIP_FORMATION_REASON: Final[str] = (
    "inline model-formation refusals have no standalone GraphStory; "
    "tests/api/test_identifier_types.py exercises the public Typed/descriptor "
    "negative matrix and detailed issues"
)

_RELATIONSHIP_DECLARATION_REJECT_REASON: Final[str] = (
    "a `when.model` relationship declaration invariant Model Formation's Relationship "
    "Rule Set classifies at model construction (a `MetamodelValidationError` issue), not "
    "a query or write the Usage Guide's statement- and verb-level examples could spell; "
    "the observable is a rejected model, which the rejected sweep grades"
)

_TARGET_REPLACEMENT_TWIN_REASON: Final[str] = (
    "a layout-twin replacement graded per twin by the compile/run conformance lanes and "
    "by the reference harness; its developer spelling is the exercised `m-temporal-write-016` "
    "Transaction-Time-Only replacement story, and what the twins add is the empty value "
    "each omitted occurrence is written as under each Storage Layout, which no caller spells"
)

_BUFFERED_SEQUENCE_REASON: Final[str] = (
    "a state-graded buffered sequence, run per layout twin through the public verbs by "
    "the run conformance lane and checked for consistency by the reference harness; "
    "its developer spellings are the real-database public witnesses of the target, "
    "disjoint, predicate-write and dependent-read suites, so a story here would add no "
    "developer surface"
)

_TEMPORAL_CONFLICT_REASON: Final[str] = (
    "a state-graded buffered sequence whose refused closes run per layout twin through the "
    "public verbs by the run conformance lane and are checked for consistency by the "
    "reference harness; a fixed per-unit clock cannot show the replay a Temporal Conflict "
    "earns, so its developer spelling — the caught refusal, the rollback, and the retry at a "
    "fresh instant through Typed and Wire under both layouts — is the real-database suite "
    "`tests/api/test_temporal_conflicts.py`"
)

_UNCHANGED_MILESTONE_REASON: Final[str] = (
    "a state-graded buffered sequence, run per layout twin through the public verbs by "
    "the run conformance lane and checked for consistency by the reference harness; "
    "its developer spellings are the real-database public witnesses of the "
    "unchanged-milestone suite, so a story here would add no developer surface"
)

_SHARED_COVERAGE_REASON: Final[str] = (
    "a layout-twin flush whose deferred writes share or do not share their coverage reads, "
    "graded per twin by the run conformance lane and checked for consistency by the reference "
    "harness; the reads a flush makes are no developer verb, and its developer spellings are "
    "the real-database public witnesses of shared coverage acquisition, so a story here "
    "would add no developer surface"
)

_TARGET_TERMINATION_REASON: Final[str] = (
    "a layout-twin flush of target terminations grouped into one close, committed or "
    "falling short on one stated start, graded per twin by the run conformance lane and "
    "checked for consistency by the reference harness; whether a termination reads its row "
    "is no developer verb, and its developer spellings are the real-database public "
    "witnesses of target terminations, so a story here would add no developer surface"
)

_INDEPENDENT_OPENING_REASON: Final[str] = (
    "a state-graded buffered sequence whose read-authorized correction and independent "
    "pending insertion share one flush, run through the public verbs by the run "
    "conformance lane and checked for consistency by the reference harness; its developer "
    "spellings are the real-database public witnesses of insertion authority, so a story "
    "here would add no developer surface"
)

_NULL_TARGET_KEY_REASON: Final[str] = (
    "a layout-twin target write stating its key as null, refused when the rejected lane "
    "prepares it through Wire write ingress; its developer spellings — every Typed and Wire "
    "target verb refused at the call, temporal and Non-Temporal, under both Storage "
    "Layouts — are the real-database witnesses of the target-write suites, so a story here "
    "would add no developer surface"
)

CASE_SKIP_REASONS: Final[dict[str, str]] = {
    "m-relationship-005": _RELATIONSHIP_FORMATION_REASON,
    "m-relationship-006": _RELATIONSHIP_FORMATION_REASON,
    "m-relationship-007": _RELATIONSHIP_FORMATION_REASON,
    "m-relationship-010": _RELATIONSHIP_DECLARATION_REJECT_REASON,
    "m-relationship-011": _RELATIONSHIP_DECLARATION_REJECT_REASON,
    "m-relationship-012": _RELATIONSHIP_DECLARATION_REJECT_REASON,
    "m-relationship-013": _RELATIONSHIP_DECLARATION_REJECT_REASON,
    "m-relationship-014": _RELATIONSHIP_DECLARATION_REJECT_REASON,
    "m-relationship-015": _RELATIONSHIP_DECLARATION_REJECT_REASON,
    # -- m-edit: portable Wire adapter, independently run-graded -------------- #
    "m-edit-010": _WIRE_EDIT_OCCURRENCE_REASON,
    "m-edit-011": _WIRE_EDIT_OCCURRENCE_REASON,
    # -- m-execution-authority: dedicated boundary runner -------------------- #
    "m-execution-authority-002": _EXECUTION_AUTHORITY_BOUNDARY_RUNNER_REASON,
    "m-execution-authority-003": _EXECUTION_AUTHORITY_BOUNDARY_RUNNER_REASON,
    "m-execution-authority-004": _EXECUTION_AUTHORITY_BOUNDARY_RUNNER_REASON,
    "m-execution-authority-005": _EXECUTION_AUTHORITY_BOUNDARY_RUNNER_REASON,
    # -- m-execution-lifecycle: the spine's own two graders -------------------- #
    # (`-006` is an exercised story above: the composition spelling no oracle states)
    "m-execution-lifecycle-001": _EXECUTION_LIFECYCLE_SWEEP_GRADED_REASON,
    "m-execution-lifecycle-002": _EXECUTION_LIFECYCLE_SWEEP_GRADED_REASON,
    "m-execution-lifecycle-003": _EXECUTION_LIFECYCLE_SWEEP_GRADED_REASON,
    "m-execution-lifecycle-011": _EXECUTION_LIFECYCLE_SWEEP_GRADED_REASON,
    "m-execution-lifecycle-012": _EXECUTION_LIFECYCLE_SWEEP_GRADED_REASON,
    "m-execution-lifecycle-013": _EXECUTION_LIFECYCLE_SWEEP_GRADED_REASON,
    "m-execution-lifecycle-014": _EXECUTION_LIFECYCLE_SWEEP_GRADED_REASON,
    "m-execution-lifecycle-015": _EXECUTION_LIFECYCLE_SWEEP_GRADED_REASON,
    "m-execution-lifecycle-004": _EXECUTION_LIFECYCLE_BOUNDARY_RUNNER_REASON,
    "m-execution-lifecycle-005": _EXECUTION_LIFECYCLE_BOUNDARY_RUNNER_REASON,
    "m-execution-lifecycle-007": _EXECUTION_LIFECYCLE_STREAMED_ROOT_REASON,
    "m-unit-work-008": _COALESCING_WITNESS_REASON,
    "m-unit-work-010": _COALESCING_WITNESS_REASON,
    "m-unit-work-021": _OBSERVED_STATE_COALESCING_REASON,
    "m-unit-work-022": _OBSERVED_STATE_COALESCING_REASON,
    "m-unit-work-023": _OBSERVED_STATE_COALESCING_REASON,
    "m-unit-work-024": _OBSERVED_GENERATION_REASON,
    "m-unit-work-030": _STREAMED_EVIDENCE_REASON,
    "m-unit-work-100": _PAGED_STEP_REASON,
    "m-unit-work-025": _OBSERVED_STATE_COALESCING_REASON,
    "m-unit-work-026": _OBJECT_CLAIM_COALESCING_REASON,
    "m-unit-work-027": _OBJECT_CLAIM_COALESCING_REASON,
    "m-unit-work-058": _WRITE_GROUP_WITNESS_REASON,
    "m-unit-work-065": _INDEPENDENT_OPENING_REASON,
    "m-unit-work-073": _UNIQUE_VALUE_HAND_OFF_REASON,
    "m-unit-work-017": _WRITE_VALUE_PROVENANCE_REASON,
    "m-unit-work-018": _WRITE_VALUE_PROVENANCE_REASON,
    "m-unit-work-019": _WRITE_VALUE_PROVENANCE_REASON,
    "m-unit-work-020": _WRITE_VALUE_PROVENANCE_REASON,
    "m-unit-work-028": _INVALID_ROOT_WRITE_VALUE_REASON,
    "m-unit-work-055": _SOURCE_ADMISSION_REASON,
    "m-unit-work-057": _SOURCE_ADMISSION_REASON,
    "m-unit-work-043": _TARGET_REPLACEMENT_TWIN_REASON,
    "m-unit-work-044": _TARGET_REPLACEMENT_TWIN_REASON,
    **dict.fromkeys(
        (
            "m-unit-work-061",
            "m-unit-work-062",
            "m-unit-work-063",
            "m-unit-work-064",
            *(f"m-unit-work-{number:03d}" for number in range(74, 84)),
        ),
        _SHARED_COVERAGE_REASON,
    ),
    **dict.fromkeys(
        (f"m-unit-work-{number:03d}" for number in range(84, 90)), _TARGET_TERMINATION_REASON
    ),
    **dict.fromkeys(
        (f"m-unit-work-{number:03d}" for number in range(90, 96)), _NULL_TARGET_KEY_REASON
    ),
    # -- buffered sequences, state-graded ------------------------------------ #
    **dict.fromkeys(
        (
            "m-unit-work-045",
            "m-unit-work-046",
            "m-unit-work-047",
            "m-unit-work-048",
            "m-unit-work-049",
            "m-unit-work-050",
            "m-unit-work-059",
            "m-unit-work-060",
            "m-unit-work-071",
            "m-unit-work-072",
            "m-temporal-write-044",
            "m-temporal-write-045",
            "m-temporal-write-046",
            "m-temporal-write-047",
            "m-temporal-write-048",
            "m-temporal-write-049",
            "m-concurrency-030",
            "m-concurrency-031",
            "m-temporal-write-070",
            "m-temporal-write-071",
            "m-temporal-write-072",
            "m-temporal-write-073",
            "m-temporal-write-074",
            "m-temporal-write-075",
        ),
        _BUFFERED_SEQUENCE_REASON,
    ),
    **dict.fromkeys(
        ("m-concurrency-065", "m-concurrency-066", "m-temporal-write-050", "m-temporal-write-051"),
        _UNCHANGED_MILESTONE_REASON,
    ),
    **dict.fromkeys(("m-temporal-write-076", "m-temporal-write-077"), _TEMPORAL_CONFLICT_REASON),
    # -- m-concurrency: non-temporal write family, conformance-lane covered ----- #
    "m-concurrency-005": _OPT_LOCK_STALE_GATE_SECOND_WRITER_REASON,
    "m-concurrency-006": _OPT_LOCK_MATCHING_GATE_EMITTED_SQL_REASON,
    "m-concurrency-013": _OPT_LOCK_MATCHING_GATE_EMITTED_SQL_REASON,
    # -- m-concurrency concurrency cases ---------------------------------------- #
    "m-concurrency-010": _OPT_LOCK_BOUNDARY_RUNNER_REASON,
    "m-concurrency-011": _OPT_LOCK_BOUNDARY_RUNNER_REASON,
    "m-concurrency-012": _OPT_LOCK_INTERLEAVED_RACE_REASON,
    "m-temporal-read-010": _OPT_LOCK_INTERLEAVED_RACE_REASON,
    "m-temporal-write-021": _OPT_LOCK_INTERLEAVED_RACE_REASON,
    "m-concurrency-045": _READ_LOCK_HARNESS_GOLDEN_REASON,
    "m-concurrency-050": _READ_LOCK_TWO_SESSION_REASON,
    "m-concurrency-051": _READ_LOCK_TWO_SESSION_REASON,
    "m-concurrency-054": _READ_LOCK_PARTITIONED_GOLDEN_REASON,
    "m-concurrency-055": _READ_LOCK_TWO_SESSION_REASON,
    "m-concurrency-056": _READ_LOCK_TWO_SESSION_REASON,
    "m-concurrency-057": _READ_LOCK_TWO_SESSION_REASON,
    "m-concurrency-059": _READ_LOCK_TWO_SESSION_REASON,
    "m-concurrency-060": _READ_LOCK_STREAM_CONTINUATION_REASON,
    "m-concurrency-061": _READ_LOCK_ROOT_GOLDEN_REASON,
    "m-concurrency-062": _READ_LOCK_ROOT_GOLDEN_REASON,
    "m-concurrency-063": _READ_LOCK_ROOT_GOLDEN_REASON,
    "m-concurrency-064": _READ_LOCK_ROOT_GOLDEN_REASON,
    "m-concurrency-068": _READ_ONLY_READ_LOCK_GOLDEN_REASON,
    "m-concurrency-069": _READ_ONLY_READ_LOCK_GOLDEN_REASON,
    "m-concurrency-070": (
        "the wire-level Optimistic golden proves an unlocked tag-partitioned TPH document "
        "union and is graded by the compile/run sweeps; the existing Optimistic object-find "
        "story proves the developer Concurrency Preference surface while this case "
        "isolates SQL shape"
    ),
    # -- m-unit-work: the isolation scenarios ------------------------------- #
    "m-unit-work-031": _ISOLATION_SCENARIO_REASON,
    "m-unit-work-032": _ISOLATION_SCENARIO_REASON,
    "m-unit-work-034": _ISOLATION_SCENARIO_REASON,
    # -- the two-session isolation witnesses, whichever module states each -- #
    **dict.fromkeys(
        (
            "m-unit-work-051",
            "m-unit-work-052",
            "m-unit-work-053",
            "m-unit-work-054",
            "m-concurrency-034",
            "m-concurrency-035",
            "m-concurrency-036",
            "m-concurrency-037",
            "m-concurrency-038",
            "m-batch-write-020",
            "m-batch-write-022",
            "m-batch-write-024",
            "m-batch-write-026",
            "m-batch-write-028",
            "m-batch-write-030",
            "m-batch-write-032",
            "m-batch-write-034",
            "m-batch-write-036",
            "m-batch-write-038",
            "m-batch-write-040",
            "m-batch-write-041",
            "m-concurrency-067",
            "m-temporal-write-061",
            "m-temporal-write-062",
            "m-temporal-write-080",
            "m-temporal-write-064",
            "m-temporal-write-065",
            "m-temporal-write-066",
            "m-temporal-write-067",
            "m-temporal-write-068",
            "m-db-error-012",
            "m-db-error-013",
            "m-db-error-014",
        ),
        _ISOLATION_WITNESS_REASON,
    ),
    # -- the isolation boundary obligations, whichever module states each ---- #
    "m-auto-retry-006": _ISOLATION_BOUNDARY_RUNNER_REASON,
    "m-execution-lifecycle-008": _ISOLATION_BOUNDARY_RUNNER_REASON,
    # -- m-execution-lifecycle: the two resource-fault cases ------------------ #
    "m-execution-lifecycle-009": _EXECUTION_LIFECYCLE_RESOURCE_RUNNER_REASON,
    "m-execution-lifecycle-010": _EXECUTION_LIFECYCLE_RESOURCE_RUNNER_REASON,
    "m-unit-work-035": _ISOLATION_BOUNDARY_RUNNER_REASON,
    "m-unit-work-036": _ISOLATION_BOUNDARY_RUNNER_REASON,
    # -- the access-mode boundary obligations (m-execution-002 is the story) -- #
    "m-execution-003": _ACCESS_MODE_BOUNDARY_RUNNER_REASON,
    "m-execution-004": _ACCESS_MODE_BOUNDARY_RUNNER_REASON,
    "m-execution-005": _ACCESS_MODE_BOUNDARY_RUNNER_REASON,
    # -- the root-configured boundary witnesses (m-unit-work-041 is the story) - #
    "m-execution-001": _ROOT_OPTIONS_BOUNDARY_RUNNER_REASON,
    "m-auto-retry-007": _ROOT_OPTIONS_BOUNDARY_RUNNER_REASON,
    "m-auto-retry-008": _ROOT_OPTIONS_BOUNDARY_RUNNER_REASON,
    "m-auto-retry-009": _ROOT_OPTIONS_BOUNDARY_RUNNER_REASON,
    "m-auto-retry-010": _ROOT_OPTIONS_BOUNDARY_RUNNER_REASON,
    "m-auto-retry-011": _RETRY_POLICY_BOUNDARY_RUNNER_REASON,
    "m-auto-retry-013": _RETRY_POLICY_BOUNDARY_RUNNER_REASON,
    "m-auto-retry-014": _RETRY_POLICY_BOUNDARY_RUNNER_REASON,
    "m-auto-retry-015": _RETRY_POLICY_BOUNDARY_RUNNER_REASON,
    "m-auto-retry-016": _RETRY_POLICY_BOUNDARY_RUNNER_REASON,
    "m-concurrency-024": _ROOT_OPTIONS_BOUNDARY_RUNNER_REASON,
    "m-concurrency-025": _ROOT_OPTIONS_BOUNDARY_RUNNER_REASON,
    "m-temporal-read-011": _OPT_LOCK_BOUNDARY_RUNNER_REASON,
    "m-unit-work-037": _ROOT_OPTIONS_BOUNDARY_RUNNER_REASON,
    "m-unit-work-038": _ROOT_OPTIONS_BOUNDARY_RUNNER_REASON,
    "m-unit-work-040": _ROOT_OPTIONS_BOUNDARY_RUNNER_REASON,
    # -- m-batch-write: versioned per-key delete materialization ------------- #
    "m-batch-write-004": _BATCH_WRITE_VERSIONED_MATERIALIZE_REASON,
    # -- m-pk-gen: formation refusals and per-unit blocks ---------------------- #
    "m-pk-gen-015": _PK_GEN_FORMATION_REJECT_REASON,
    "m-pk-gen-016": _PK_GEN_FORMATION_REJECT_REASON,
    "m-pk-gen-017": _PK_GEN_FORMATION_REJECT_REASON,
    "m-pk-gen-018": _PK_GEN_FORMATION_REJECT_REASON,
    "m-pk-gen-019": _PK_GEN_FORMATION_REJECT_REASON,
    "m-pk-gen-023": _PK_GEN_UNIT_PER_ROOT_REASON,
    # -- m-inheritance: rows-form representative siblings ------------------- #
    "m-inheritance-002": _TPH_ROW_SIBLING_REASON,
    "m-inheritance-004": _TPH_ROW_SIBLING_REASON,
    "m-inheritance-011": _TPH_ROW_SIBLING_REASON,
    "m-inheritance-014": _TPH_ROW_SIBLING_REASON,
    "m-inheritance-016": _TPH_ROW_SIBLING_REASON,
    "m-inheritance-017": _TPH_ROW_SIBLING_REASON,
    "m-inheritance-006": _TPCS_ROW_SIBLING_REASON,
    "m-inheritance-050": _TPCS_ROW_SIBLING_REASON,
    "m-inheritance-051": _TPCS_ROW_SIBLING_REASON,
    "m-inheritance-053": _TPCS_ROW_SIBLING_REASON,
    "m-inheritance-134": _TPCS_UNION_RESULT_SHAPE_REASON,
    "m-inheritance-135": _TPCS_UNION_RESULT_SHAPE_REASON,
    "m-inheritance-060": _TPH_POLYMORPHIC_EXISTS_SIBLING_REASON,
    "m-inheritance-061": _TPH_POLYMORPHIC_EXISTS_SIBLING_REASON,
    "m-inheritance-062": _TPH_POLYMORPHIC_EXISTS_SIBLING_REASON,
    "m-inheritance-063": _TPH_POLYMORPHIC_EXISTS_SIBLING_REASON,
    # -110 adds a branch predicate to -062's narrowed hop to pin BIND ORDER inside
    # the correlated EXISTS (m-sql "Grouped branch predicates"). Both halves of that
    # spelling — the narrow and the comparison — are already exercised developer
    # surface; what it adds is an emitted-SQL contract, which the compile/run sweeps
    # grade byte-exact rather than a story.
    "m-inheritance-110": _TPH_POLYMORPHIC_EXISTS_SIBLING_REASON,
    "m-inheritance-073": _ROOT_GUARD_MULTI_SUBTYPE_SPELLING_UNREACHABLE_REASON,
    "m-inheritance-077": _ROOT_GUARD_MULTI_SUBTYPE_SPELLING_UNREACHABLE_REASON,
    "m-inheritance-118": (
        "the portable deep-fetch graph collision witness is exercised by the database-backed "
        "run lane; no separate idiomatic API story is needed"
    ),
    "m-inheritance-164": (
        "a family Value Object stored apart from its occurrence name is exercised by the "
        "compile and database-backed run lanes; no separate idiomatic API story is needed"
    ),
    "m-inheritance-170": (
        "a family Attribute named like the retired variant key is exercised by the compile "
        "and database-backed run lanes; no separate idiomatic API story is needed"
    ),
    "m-inheritance-120": (
        "qualified duplicate-local variant identity and scalar-alias preservation are "
        "exercised by the compile and database-backed run lanes; no separate idiomatic API "
        "story is needed"
    ),
    "m-inheritance-123": (
        "heterogeneous TPH document decoding is exercised by the compile and database-backed "
        "run lanes; no separate idiomatic API story is needed"
    ),
    "m-inheritance-124": (
        "tag-partitioned sibling document-path predicates are exercised by the compile and "
        "database-backed run lanes; no separate idiomatic API story is needed"
    ),
    "m-inheritance-126": (
        "per-branch TPCS document decoding is exercised by the compile and database-backed "
        "run lanes; no separate idiomatic API story is needed"
    ),
    "m-inheritance-127": (
        "nested TPCS narrow lowering is exercised by the compile and database-backed run "
        "lanes; no separate idiomatic API story is needed"
    ),
    "m-inheritance-136": _TPCS_UNION_RESULT_SHAPE_REASON,
    "m-inheritance-137": (
        "the developer spelling is the exercised instance-form abstract-target `db.find` "
        "of m-inheritance-109, asked of the whole root position instead of a narrowed one: "
        "the call is identical and what differs is the emitted projection, which carries "
        "the document read pair for the one branch declaring the occurrence and the typed "
        "`NULL` placeholder for the branches declaring none — graded byte-exact by the "
        "compile lane and end to end by the database-backed run lane"
    ),
    "m-inheritance-139": _INHERITED_SCALAR_COLLECTION_REASON,
    "m-inheritance-140": _INHERITED_SCALAR_COLLECTION_REASON,
    "m-inheritance-141": _INHERITED_SCALAR_COLLECTION_REASON,
    "m-inheritance-142": _INHERITED_SCALAR_COLLECTION_REASON,
    "m-inheritance-143": _INHERITED_SCALAR_COLLECTION_REASON,
    "m-inheritance-144": _INHERITED_SCALAR_COLLECTION_REASON,
    "m-inheritance-145": _INHERITED_SCALAR_COLLECTION_FLAT_ROWS_REASON,
    "m-inheritance-146": _INHERITED_SCALAR_COLLECTION_FLAT_ROWS_REASON,
    "m-inheritance-092": _TEMPORAL_INHERITANCE_ROW_SIBLING_REASON,
    "m-inheritance-093": _TEMPORAL_INHERITANCE_ROW_SIBLING_REASON,
    "m-inheritance-101": _CONCRETE_TARGET_TEMPORAL_ROOT_AXIS_SIBLING_REASON,
    # `then.rows` originals (their `then.graph` siblings are executed) ------- #
    "m-inheritance-003": _INHERITANCE_MULTI_CONCRETE_PROJECTION_UNREACHABLE_REASON,
    "m-inheritance-013": _INHERITANCE_MULTI_CONCRETE_PROJECTION_UNREACHABLE_REASON,
    "m-inheritance-015": _INHERITANCE_MULTI_CONCRETE_PROJECTION_UNREACHABLE_REASON,
    "m-inheritance-052": _INHERITANCE_MULTI_CONCRETE_PROJECTION_UNREACHABLE_REASON,
    # -- m-inheritance: non-temporal write family, conformance-lane covered -- #
    "m-inheritance-007": _INHERITANCE_WRITE_CONFORMANCE_LANE_REASON,
    "m-inheritance-008": _INHERITANCE_WRITE_CONFORMANCE_LANE_REASON,
    "m-inheritance-009": _INHERITANCE_WRITE_CONFORMANCE_LANE_REASON,
    "m-inheritance-010": _INHERITANCE_WRITE_CONFORMANCE_LANE_REASON,
    "m-inheritance-080": _INHERITANCE_WRITE_CONFORMANCE_LANE_REASON,
    "m-inheritance-081": _INHERITANCE_WRITE_CONFORMANCE_LANE_REASON,
    "m-inheritance-082": _INHERITANCE_WRITE_CONFORMANCE_LANE_REASON,
    "m-inheritance-083": _INHERITANCE_WRITE_CONFORMANCE_LANE_REASON,
    "m-inheritance-084": _INHERITANCE_WRITE_CONFORMANCE_LANE_REASON,
    "m-inheritance-085": _INHERITANCE_WRITE_CONFORMANCE_LANE_REASON,
    "m-inheritance-104": _INHERITANCE_WRITE_CONFORMANCE_LANE_REASON,
    "m-inheritance-125": _INHERITANCE_WRITE_CONFORMANCE_LANE_REASON,
    "m-inheritance-128": _INHERITANCE_WRITE_CONFORMANCE_LANE_REASON,
    "m-inheritance-179": _INHERITANCE_WRITE_CONFORMANCE_LANE_REASON,
    "m-inheritance-130": _INHERITANCE_ABSTRACT_OBSERVATION_LICENSES_WRITE_REASON,
    # -- m-inheritance: temporal write family -------------------------------- #
    "m-inheritance-090": _INHERITANCE_AUDIT_TERMINATE_REASON,
    "m-inheritance-091": _INHERITANCE_AUDIT_TERMINATE_REASON,
    "m-inheritance-094": _INHERITANCE_BITEMPORAL_TERMINATE_REASON,
    "m-inheritance-095": _INHERITANCE_BITEMPORAL_TERMINATE_REASON,
    "m-inheritance-096": _INHERITANCE_BITEMPORAL_TERMINATE_REASON,
    "m-inheritance-097": _INHERITANCE_BITEMPORAL_TERMINATE_REASON,
    "m-inheritance-105": _INHERITANCE_COMPOSED_CONFLICT_REASON,
    "m-inheritance-086": _INHERITANCE_SIBLING_ATTRIBUTE_UNREACHABLE_REASON,
    "m-inheritance-131": _INHERITANCE_SIBLING_ATTRIBUTE_UNREACHABLE_REASON,
    "m-inheritance-087": _INHERITANCE_METADATA_FIELD_UNREACHABLE_REASON,
    "m-inheritance-169": _INHERITANCE_METADATA_FIELD_UNREACHABLE_REASON,
    "m-inheritance-089": _INHERITANCE_SET_BASED_UNSUPPORTED_UNREACHABLE_REASON,
    # -- m-inheritance: `when.model` descriptor rejects (unreachable) -------- #
    "m-inheritance-020": _INHERITANCE_DESCRIPTOR_REJECT_UNREACHABLE_REASON,
    "m-inheritance-021": _INHERITANCE_DESCRIPTOR_REJECT_UNREACHABLE_REASON,
    "m-inheritance-023": _INHERITANCE_DESCRIPTOR_REJECT_UNREACHABLE_REASON,
    "m-inheritance-024": _INHERITANCE_DESCRIPTOR_REJECT_UNREACHABLE_REASON,
    "m-inheritance-025": _INHERITANCE_DESCRIPTOR_REJECT_UNREACHABLE_REASON,
    "m-inheritance-026": _INHERITANCE_DESCRIPTOR_REJECT_UNREACHABLE_REASON,
    "m-inheritance-027": _INHERITANCE_DESCRIPTOR_REJECT_UNREACHABLE_REASON,
    "m-inheritance-028": _INHERITANCE_DESCRIPTOR_REJECT_UNREACHABLE_REASON,
    "m-inheritance-029": _INHERITANCE_DESCRIPTOR_REJECT_UNREACHABLE_REASON,
    "m-inheritance-030": _INHERITANCE_DESCRIPTOR_REJECT_UNREACHABLE_REASON,
    "m-inheritance-031": _INHERITANCE_DESCRIPTOR_REJECT_UNREACHABLE_REASON,
    "m-inheritance-032": _INHERITANCE_DESCRIPTOR_REJECT_UNREACHABLE_REASON,
    "m-inheritance-098": _INHERITANCE_DESCRIPTOR_REJECT_UNREACHABLE_REASON,
    "m-inheritance-099": _INHERITANCE_DESCRIPTOR_REJECT_UNREACHABLE_REASON,
    "m-inheritance-102": _INHERITANCE_DESCRIPTOR_REJECT_UNREACHABLE_REASON,
    "m-inheritance-103": _INHERITANCE_DESCRIPTOR_REJECT_UNREACHABLE_REASON,
    "m-inheritance-121": _INHERITANCE_DESCRIPTOR_REJECT_UNREACHABLE_REASON,
    "m-inheritance-122": _INHERITANCE_DESCRIPTOR_REJECT_UNREACHABLE_REASON,
    "m-inheritance-129": _INHERITANCE_DESCRIPTOR_REJECT_UNREACHABLE_REASON,
    "m-inheritance-175": _INHERITANCE_DESCRIPTOR_REJECT_UNREACHABLE_REASON,
    "m-inheritance-176": _INHERITANCE_DESCRIPTOR_REJECT_UNREACHABLE_REASON,
    "m-inheritance-177": _INHERITANCE_DESCRIPTOR_REJECT_UNREACHABLE_REASON,
    # -- m-inheritance: `when.model` formation rejects (no story) ------------ #
    "m-inheritance-115": _INHERITANCE_FORMATION_REJECT_REASON,
    "m-inheritance-116": _INHERITANCE_FORMATION_REJECT_REASON,
    "m-inheritance-117": _INHERITANCE_FORMATION_REJECT_REASON,
    "m-inheritance-119": _INHERITANCE_FORMATION_REJECT_REASON,
    "m-inheritance-138": _INHERITANCE_FORMATION_REJECT_REASON,
    "m-inheritance-165": _INHERITANCE_FORMATION_REJECT_REASON,
    "m-inheritance-166": _INHERITANCE_FORMATION_REJECT_REASON,
    "m-inheritance-167": _INHERITANCE_FORMATION_REJECT_REASON,
    "m-inheritance-168": _INHERITANCE_FORMATION_REJECT_REASON,
    "m-inheritance-171": _INHERITANCE_FORMATION_REJECT_REASON,
    "m-inheritance-172": _INHERITANCE_FAMILY_FORMATION_REJECT_REASON,
    "m-inheritance-173": _INHERITANCE_FAMILY_FORMATION_REJECT_REASON,
    "m-inheritance-174": _INHERITANCE_FAMILY_FORMATION_REJECT_REASON,
    # -- m-inheritance: result narrow over an empty selection ----------------- #
    "m-inheritance-178": _NARROW_EMPTY_EFFECTIVE_SET_REASON,
    # -- m-metamodel: foundational model-declaration reject ------------------ #
    "m-metamodel-001": _METAMODEL_MODEL_REJECT_UNREACHABLE_REASON,
    "m-metamodel-002": _TEMPORAL_MEMBER_RESERVED_UNREACHABLE_REASON,
    "m-metamodel-003": _TEMPORAL_MEMBER_RESERVED_UNREACHABLE_REASON,
    "m-metamodel-004": _TEMPORAL_MEMBER_RESERVED_UNREACHABLE_REASON,
    "m-metamodel-005": _TEMPORAL_MEMBER_RESERVED_UNREACHABLE_REASON,
    "m-metamodel-006": _METAMODEL_FORMATION_REJECT_REASON,
    "m-metamodel-007": _METAMODEL_FORMATION_REJECT_REASON,
    "m-metamodel-008": _METAMODEL_FORMATION_REJECT_REASON,
    "m-metamodel-009": _METAMODEL_FORMATION_REJECT_REASON,
    "m-metamodel-010": _METAMODEL_FORMATION_REJECT_REASON,
    "m-metamodel-011": _METAMODEL_FORMATION_REJECT_REASON,
    "m-metamodel-012": _METAMODEL_FORMATION_REJECT_REASON,
    "m-metamodel-013": _METAMODEL_FORMATION_REJECT_REASON,
    "m-metamodel-014": _METAMODEL_FORMATION_REJECT_REASON,
    "m-metamodel-015": _METAMODEL_FORMATION_REJECT_REASON,
    "m-metamodel-016": _METAMODEL_FORMATION_REJECT_REASON,
    # -- m-navigate: relationship quantifier siblings -------------------------- #
    "m-navigate-001": _RELATIONSHIP_QUANTIFIER_SIBLING_REASON,
    "m-navigate-005": _RELATIONSHIP_QUANTIFIER_SIBLING_REASON,
    "m-navigate-029": _RELATIONSHIP_QUANTIFIER_SIBLING_REASON,
    # -- m-navigate / m-snapshot-read: temporal deep-fetch graph siblings ---- #
    "m-navigate-012": _TEMPORAL_DEEPFETCH_GRAPH_SIBLING_REASON,
    "m-navigate-014": _TEMPORAL_DEEPFETCH_GRAPH_SIBLING_REASON,
    "m-navigate-015": _TEMPORAL_DEEPFETCH_GRAPH_SIBLING_REASON,
    "m-navigate-016": _TEMPORAL_DEEPFETCH_GRAPH_SIBLING_REASON,
    "m-navigate-017": _TEMPORAL_DEEPFETCH_GRAPH_SIBLING_REASON,
    "m-navigate-019": _TEMPORAL_DEEPFETCH_GRAPH_SIBLING_REASON,
    "m-navigate-020": _TEMPORAL_DEEPFETCH_GRAPH_SIBLING_REASON,
    "m-navigate-021": _TEMPORAL_DEEPFETCH_GRAPH_SIBLING_REASON,
    "m-navigate-022": _TEMPORAL_DEEPFETCH_GRAPH_SIBLING_REASON,
    "m-navigate-024": _TEMPORAL_DEEPFETCH_GRAPH_SIBLING_REASON,
    # -- m-navigate / m-read-planning: Relational Document Layout traversals ----- #
    "m-navigate-025": _DOCUMENT_LAYOUT_RELATIONSHIP_REASON,
    "m-read-planning-024": _DOCUMENT_LAYOUT_RELATIONSHIP_REASON,
    # -- m-read-planning: back-reference levels ---------------------------------- #
    "m-read-planning-031": _ORDERS_GRAPH_SIBLING_REASON,
    "m-read-planning-032": _BACK_REFERENCE_PATH_REFUSAL_REASON,
    "m-read-planning-033": _NARROWED_BACK_REFERENCE_REASON,
    "m-read-planning-034": _NARROWED_BACK_REFERENCE_REASON,
    "m-read-planning-035": _NARROWED_BACK_REFERENCE_REASON,
    "m-read-planning-036": _NARROWED_BACK_REFERENCE_REASON,
    "m-snapshot-read-002": _TEMPORAL_DEEPFETCH_GRAPH_SIBLING_REASON,
    # -- m-snapshot-read: orders-family graph siblings ----------------------- #
    "m-snapshot-read-003": _ORDERS_GRAPH_SIBLING_REASON,
    "m-snapshot-read-006": _ORDERS_GRAPH_SIBLING_REASON,
    "m-snapshot-read-008": _ORDERS_GRAPH_SIBLING_REASON,
    # -- m-snapshot-read: milestone-set graph siblings ----------------------- #
    "m-snapshot-read-013": _MILESTONE_SET_GRAPH_SIBLING_REASON,
    "m-snapshot-read-014": _MILESTONE_SET_GRAPH_SIBLING_REASON,
    # -- m-snapshot-read: the composition case on an unmirrored model --------- #
    # -- m-read-delivery: the paged-delivery lane ---------------------------- #
    **{f"m-read-delivery-{n:03d}": _PAGED_DOCUMENT_LAYOUT_REASON for n in range(13, 17)},
    # -- m-snapshot-read: the streamed-delivery lane ------------------------- #
    "m-snapshot-read-027": _STREAMED_DELIVERY_REASON,
    "m-snapshot-read-028": _STREAMED_DELIVERY_REASON,
    "m-snapshot-read-029": _STREAMED_DELIVERY_REASON,
    "m-snapshot-read-030": _STREAMED_DELIVERY_REASON,
    "m-snapshot-read-031": _STREAMED_DELIVERY_REASON,
    "m-snapshot-read-032": _STREAMED_DELIVERY_REASON,
    "m-snapshot-read-033": _STREAMED_DELIVERY_REASON,
    "m-snapshot-read-034": _STREAMED_DELIVERY_REASON,
    "m-snapshot-read-035": _STREAMED_DELIVERY_REASON,
    "m-snapshot-read-036": _STREAMED_DELIVERY_REASON,
    "m-snapshot-read-037": _STREAMED_DELIVERY_REASON,
    "m-snapshot-read-038": _STREAMED_DELIVERY_REASON,
    "m-snapshot-read-039": _STREAMED_DELIVERY_REASON,
    "m-snapshot-read-040": _STREAMED_DELIVERY_REASON,
    "m-snapshot-read-041": _STREAMED_DELIVERY_REASON,
    "m-snapshot-read-042": _STREAMED_DELIVERY_REASON,
    "m-snapshot-read-043": _STREAMED_DELIVERY_REASON,
    "m-snapshot-read-044": _STREAMED_DELIVERY_REASON,
    "m-snapshot-read-045": _STREAMED_DELIVERY_REASON,
    "m-snapshot-read-046": _STREAMED_DELIVERY_REASON,
    "m-snapshot-read-047": _STREAMED_DELIVERY_REASON,
    "m-snapshot-read-048": _STREAMED_DELIVERY_REASON,
    # -- m-inheritance: a partially composed family's streamed delivery ------ #
    "m-inheritance-150": _STREAMED_DELIVERY_REASON,
    # -- m-inheritance: a position with no concrete subtype, streamed -------- #
    "m-inheritance-158": _STREAMED_DELIVERY_REASON,
    "m-inheritance-159": _STREAMED_DELIVERY_REASON,
    # -- m-snapshot-read: the sharing-scope twins ---------------------------- #
    **{f"m-snapshot-read-{n:03d}": _SHARING_SCOPE_TWIN_REASON for n in range(52, 64)},
    # -- m-snapshot-read: the corrupt-stored-state lane ---------------------- #
    "m-snapshot-read-049": _CORRUPT_STORED_STATE_REASON,
    "m-snapshot-read-050": _SHARED_STATE_ROOT_AUTHORITY_REASON,
    # -- m-value-object: predicate-read representative siblings ------------- #
    "m-value-object-004": _VO_PREDICATE_SIBLING_REASON,
    "m-value-object-005": _VO_PREDICATE_SIBLING_REASON,
    "m-value-object-006": _VO_PREDICATE_SIBLING_REASON,
    "m-value-object-008": _VO_PREDICATE_SIBLING_REASON,
    "m-value-object-009": _VO_PREDICATE_SIBLING_REASON,
    "m-value-object-010": _VO_PREDICATE_SIBLING_REASON,
    "m-value-object-011": _VO_PREDICATE_SIBLING_REASON,
    "m-value-object-012": _VO_PREDICATE_SIBLING_REASON,
    "m-value-object-013": _VO_PREDICATE_SIBLING_REASON,
    "m-value-object-014": _VO_PREDICATE_SIBLING_REASON,
    "m-value-object-018": _VO_PREDICATE_SIBLING_REASON,
    "m-value-object-020": _VO_PREDICATE_SIBLING_REASON,
    "m-value-object-021": _VO_PREDICATE_SIBLING_REASON,
    "m-value-object-022": _VO_PREDICATE_SIBLING_REASON,
    "m-value-object-048": _VO_PREDICATE_SIBLING_REASON,
    "m-value-object-049": _VO_PREDICATE_SIBLING_REASON,
    "m-value-object-050": _VO_PREDICATE_SIBLING_REASON,
    "m-value-object-051": _VO_PREDICATE_SIBLING_REASON,
    "m-value-object-052": _VO_PREDICATE_SIBLING_REASON,
    "m-value-object-053": _VO_PREDICATE_SIBLING_REASON,
    "m-value-object-054": _VO_PREDICATE_SIBLING_REASON,
    "m-value-object-055": _VO_PREDICATE_SIBLING_REASON,
    "m-value-object-056": _VO_PREDICATE_SIBLING_REASON,
    "m-value-object-057": _VO_PREDICATE_SIBLING_REASON,
    "m-value-object-058": _VO_PREDICATE_SIBLING_REASON,
    "m-value-object-059": _VO_PREDICATE_SIBLING_REASON,
    "m-value-object-060": _VO_PREDICATE_SIBLING_REASON,
    "m-value-object-061": _VO_PREDICATE_SIBLING_REASON,
    "m-value-object-062": _VO_PREDICATE_SIBLING_REASON,
    "m-value-object-063": _VO_PREDICATE_SIBLING_REASON,
    "m-value-object-064": _VO_PREDICATE_SIBLING_REASON,
    "m-value-object-065": _VO_PREDICATE_SIBLING_REASON,
    "m-value-object-079": _VO_CLASSIFIED_SELECTION_REASON,
    "m-value-object-068": (
        "a scoped `where` constraining ONE element-relative path twice with different "
        "values: the quantifier spelling is the same one the flagship same-element "
        "story already shows, and what this case pins is a DIALECT boundary — MariaDB's "
        "containment candidate cannot carry two values for one key — which no developer "
        "surface exposes and which this Postgres-only target never reaches"
    ),
    # -- m-value-object: structural rejects (no idiomatic spelling exists) --- #
    "m-value-object-034": _VO_UNKNOWN_NESTED_FIELD_REASON,
    "m-value-object-035": _VO_DEEPFETCH_SEGMENT_REASON,
    "m-value-object-036": _VO_QUANTIFIED_SINGLE_REASON,
    # -- m-value-object: write-input validation rejects ---------------------- #
    "m-value-object-043": _VO_VALUE_TYPE_MISMATCH_UNREACHABLE_REASON,
    "m-value-object-069": _VO_DEPTH_ZERO_ATTRIBUTE_UNREACHABLE_REASON,
    "m-value-object-070": _VO_DEPTH_ZERO_ATTRIBUTE_UNREACHABLE_REASON,
    "m-value-object-071": _VO_OCCURRENCE_SHAPE_UNREACHABLE_REASON,
    "m-value-object-072": _VO_OCCURRENCE_SHAPE_UNREACHABLE_REASON,
    "m-value-object-073": _VO_OCCURRENCE_SHAPE_UNREACHABLE_REASON,
    "m-value-object-074": _VO_PORTABLE_LITERAL_UNREACHABLE_REASON,
    "m-value-object-075": _VO_WIRE_INTEGER_OUT_OF_SPACE_UNREACHABLE_REASON,
    # -- m-value-object: remaining write-family siblings --------------------- #
    "m-value-object-045": _VO_BATCH_WRITE_REASON,
    "m-value-object-046": _VO_OPT_LOCK_CONFLICT_REASON,
    "m-value-object-076": _VO_SQL_NULL_STORAGE_REASON,
    "m-value-object-077": _VO_SQL_NULL_STORAGE_REASON,
    "m-value-object-078": _VO_SQL_NULL_STORAGE_REASON,
    "m-value-object-067": (
        "a top-level occurrence inside an ENTITY document (Relational Document Layout): "
        "the developer spelling is the ordinary whole-occurrence assignment every "
        "mirrored value-object story already shows, and what this case pins is where "
        "the layout PUT that occurrence — its containment path inside the shared "
        "Structured Column, and the subtree the assignment replaces there. That is a "
        "physical composition question with no developer surface, exactly as the rest "
        "of `m-storage-layout` is, and models/document-layout.yaml carries no class "
        "mirror (`tests/_support/mirrored_models.py`'s own UNMIRRORED reason)"
    ),
    # -- m-temporal-write: the finite-pin mutation contrast pair -------------- #
    "m-temporal-write-031": _BITEMP_PIN_CONTRAST_REASON,
    "m-temporal-write-032": _BITEMP_PIN_CONTRAST_REASON,
    # -- m-temporal-write: the per-view half of that contrast ----------------- #
    "m-temporal-write-039": _PER_VIEW_PIN_REASON,
}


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
    The skip registries are written against this slice, so they stay valid in a
    process whose derived exclusions narrow the active one."""
    return _select(claim, cases, claim.exclude)


def build_skips(
    active: list[case_format.Case],
    examples: list[Example],
    reasons: Mapping[str, str] = SKIP_REASONS,
    case_reasons: Mapping[str, str] = CASE_SKIP_REASONS,
) -> list[Skip]:
    """Reasoned skips for un-exercised active cases the registries cover.

    A case-scoped reason (``case_reasons``, keyed by case id) takes precedence
    over the module registry. A case covered by neither is deliberately left
    uncovered — the partition then flags it as covered by neither, forcing a
    human to classify the newly reachable case rather than letting a broad
    module bucket absorb it.
    """
    exercised = {example.case_id for example in examples}
    skips: list[Skip] = []
    for case in active:
        if case.case_id in exercised:
            continue
        if case.case_id in case_reasons:
            skips.append(Skip(case.case_id, case_reasons[case.case_id]))
        elif case.primary_module in reasons:
            skips.append(Skip(case.case_id, reasons[case.primary_module]))
    return skips


def stale_skip_reasons(
    selected: list[case_format.Case],
    examples: list[Example],
    reasons: Mapping[str, str] = SKIP_REASONS,
    case_reasons: Mapping[str, str] = CASE_SKIP_REASONS,
) -> list[str]:
    """Error strings for registry entries that name no un-exercised selected case.

    A module entry is stale when its module is absent from ``selected`` or
    every case it would cover is already exercised (or case-scoped); a
    case-scoped entry is stale when its case is unselected or exercised. Either
    way the entry produces no skip and is dead weight that must be pruned.
    """
    exercised = {example.case_id for example in examples}
    unexercised = [case for case in selected if case.case_id not in exercised]
    covered = {case.primary_module for case in unexercised if case.case_id not in case_reasons}
    stale = [
        f"stale skip-registry entry {module!r}: names no un-exercised selected case"
        for module in sorted(reasons)
        if module not in covered
    ]
    unexercised_ids = {case.case_id for case in unexercised}
    stale.extend(
        f"stale case-skip entry {case_id!r}: not an un-exercised selected case"
        for case_id in sorted(case_reasons)
        if case_id not in unexercised_ids
    )
    return stale


def compute_partition(
    active_ids: frozenset[str],
    exercised: list[Example],
    skips: list[Skip],
) -> Partition:
    """Compute and validate the coverage partition of the active slice.

    Records an error for any stale ID (exercised/skipped outside the slice), any
    empty skip reason, any case both exercised and skipped, and any active case
    covered by neither.
    """
    exercised_ids = frozenset(example.case_id for example in exercised)
    skipped_ids = frozenset(skip.case_id for skip in skips)
    errors: list[str] = []
    for case_id in sorted(exercised_ids - active_ids):
        errors.append(f"stale exercised id (not in active slice): {case_id}")
    for case_id in sorted(skipped_ids - active_ids):
        errors.append(f"stale skipped id (not in active slice): {case_id}")
    for skip in skips:
        if not skip.reason.strip():
            errors.append(f"empty skip reason: {skip.case_id}")
    for case_id in sorted(exercised_ids & skipped_ids):
        errors.append(f"case both exercised and skipped: {case_id}")
    for case_id in sorted(active_ids - (exercised_ids | skipped_ids)):
        errors.append(f"active case covered by neither exercised nor skipped: {case_id}")
    return Partition(active_ids, exercised_ids, skipped_ids, tuple(errors))


def partition_report(
    claim: Claim = SNAPSHOT_CLAIM,
    cases: list[case_format.Case] | None = None,
    examples: list[Example] | None = None,
) -> Partition:
    """Load the active slice and compute its partition against the skip
    registry, flagging registry entries stale against the authored slice."""
    active = active_slice(claim, cases)
    registered = examples if examples is not None else EXAMPLES
    skips = build_skips(active, registered, SKIP_REASONS)
    active_ids = frozenset(case.case_id for case in active)
    partition = compute_partition(active_ids, registered, skips)
    stale = stale_skip_reasons(authored_slice(claim, cases), registered, SKIP_REASONS)
    if not stale:
        return partition
    return Partition(
        partition.active,
        partition.exercised,
        partition.skipped,
        (*partition.errors, *stale),
    )
