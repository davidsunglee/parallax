# Modeling

Your model is a set of Python classes. Each entity class maps to a table, and a
`DomainModel` composes the classes your application uses and checks them as a whole.
There is no global registry: a class takes part only when you pass it to `DomainModel`.
A model that breaks a rule, such as a join that names an attribute its entity doesn't
have, makes `DomainModel(...)` raise `MetamodelValidationError`, whose `issues` list
every problem found, before anything touches the database. [Errors](08-errors.md#mistakes-in-what-you-wrote)
describes those issues.

This chapter starts with a plain entity and adds one idea per section: relationships,
value objects, inheritance, history, optimistic locking and storage layout, and ends with
where a deployment keeps the tables. Every example belongs to one small shop domain. The
chapter uses these imports:

<!-- example: modeling-imports -->
```python
import datetime as dt
from decimal import Decimal

from parallax.core import (
    MANY_TO_ONE,
    ONE_TO_MANY,
    ONE_TO_ONE,
    READ_ONLY,
    TABLE_PER_CONCRETE_SUBTYPE,
    AbstractRoot,
    AbstractSubtype,
    Attr,
    Bitemporal,
    ConcreteSubtype,
    Document,
    DomainModel,
    Entity,
    Int32,
    KeySequence,
    MetamodelValidationError,
    Rel,
    TablePerHierarchy,
    TxTemporal,
    UnloadedRelationshipError,
    UsageError,
    ValueObject,
    attr,
    desc,
    index,
    rel,
)
from parallax.postgres import PostgresBinding, PostgresLocation, PostgresTable
from parallax.snapshot import ScopedDatabase, TxnContext
```
<!-- /example -->

## Entities and keys

These two entities appeared in [Getting started](01-getting-started.md):

<!-- example: declare-customers-and-orders -->
```python
class Customer(Entity, table="customer"):
    id: Attr[int] = attr(primary_key=True)
    name: Attr[str] = attr(max_length=100)
    email: Attr[str | None] = attr(max_length=200)
    orders: Rel[tuple["Order", ...]] = rel(cardinality=ONE_TO_MANY, join=("id", "customer_id"))


class Order(Entity, table="orders", indices=(index("orders_customer", "customer_id"),)):
    id: Attr[int] = attr(primary_key=True)
    customer_id: Attr[int]
    placed_on: Attr[dt.date]
    total: Attr[Decimal] = attr(precision=12, scale=2)
    version: Attr[int] = attr(type=Int32, optimistic_locking=True)
    customer: Rel[Customer | None] = rel(reverse_of="orders")
```
<!-- /example -->

The class header names the table. Each attribute's Python type decides its column
type: `int` is a 64-bit integer, and `type=Int32` narrows it; a `Decimal` states its
`precision` and `scale`; a `str` with a `max_length` is a bounded string, and one
without it, such as `Product.description` below, is unbounded text. The other attribute
types are `bool`, `float`, `bytes`, `datetime.date`, `datetime.time`,
`datetime.datetime` and `uuid.UUID`, besides value objects and tuples of one of these
types. There is no enum type. A `datetime` must be timezone-aware, and Parallax stores
it as a UTC instant; a `date` or a `time` has no timezone. The
[declarations binding](../../spec/declarations.md#python-scalar-carriers) lists what each
type accepts. An attribute is nullable only when its annotation says `| None`; there is
no separate `nullable` option.

An entity is a frozen Pydantic model, and `model_dump` works as usual. Validators you
declare run when you construct an instance and when `edit(...)` changes one, though not
when Parallax builds one from a stored row: stored data is checked against the model
itself, as [Choosing a storage layout](#choosing-a-storage-layout) describes. An
attribute takes no default value: its slot holds `attr(...)` or nothing. The constructor
needs every attribute except a nullable one, which is then `None`, and one Parallax
sets, such as `version`. To change a value, `edit(...)` returns a modified copy;
`model_copy` is refused.

`primary_key=True` makes `id` the key, with values your application assigns. A primary
key is always one attribute, of type `int`, `str` or `uuid.UUID`. An `int` key can
instead come from a database sequence, as
[Keys the database generates](#keys-the-database-generates) shows.

`indices=` in the class header declares database indices, each written
`index(name, *attributes)`, and `schema_delta` creates them with the tables. The index on
`orders.customer_id` serves the join to customers. `index(..., unique=True)` declares a
unique index instead, so the database refuses a second row with the same values.

Python names become canonical names by dropping each underscore and capitalizing the
next letter, so `customer_id` is `customerId` wherever names are serialized. Wire, the
API that reads and writes plain mappings instead of your classes, is one such place;
[Reading](03-reading.md#the-wire-api) covers it. The default column name comes back from
the canonical name, so `customer_id` is stored in a `customer_id` column. Use `column=`
to choose another.

`table=` names the table's default physical name and nothing more: the class header has
no schema option, because where a table lives is a fact of each deployment, not of the
model. A [Database Binding](#database-bindings) places it. `namespace=`, which
[Reading](03-reading.md#the-wire-api) shows, qualifies an entity's canonical name and
places nothing by itself.

The strings in `index(...)`, `join=`, `reverse_of=` and `order_by=` name Python
attributes, never columns or canonical names.

A member can't take a name Parallax uses on the class itself, such as `all`, `where`,
`include` or `edit`, nor one starting with `model_`. Creating such a class raises
`UsageError` with the code `entity-reserved-member-name`. To keep `all` as the
canonical name, give the attribute another Python name and rename it:
`all_items: Attr[int] = attr(name="all")`.

Some tables belong to another system, and your application only reads them. Declare
such an entity with `persistence=READ_ONLY` in its class header, and Parallax refuses
every write to it:

<!-- example: declare-a-read-only-entity -->
```python
class Supplier(Entity, table="supplier", persistence=READ_ONLY):
    id: Attr[int] = attr(primary_key=True)
    name: Attr[str] = attr(max_length=100)


def rename_a_supplier(db: ScopedDatabase, supplier_id: int, name: str) -> None:
    """Refused with a ``UsageError``: Parallax writes no ``Supplier``."""

    def rename(tx: TxnContext) -> None:
        supplier = tx.find(Supplier.where(Supplier.id == supplier_id)).result()
        tx.amend(supplier.edit(name=name))

    db.transact(rename)
```
<!-- /example -->

`rename_a_supplier` reads a supplier as it would read any entity, but `tx.amend` refuses
to write it. The verb raises a `UsageError` whose `code` is
`"read-only-write-target"`, before anything is buffered or sent to the database. Every
write verb refuses a read-only entity the same way, whether it writes your classes or
Wire mappings: `insert`, `amend`, `replace`, `delete` and `terminate`, and the
[target](04-writing.md#target-writes) and [predicate](04-writing.md#predicate-writes)
writes. Here the error escapes the callback, so `db.transact` raises that `UsageError`,
and the supplier keeps its name.
[Errors](08-errors.md#mistakes-in-what-you-wrote) shows what changes when you catch it
inside the callback instead.

A read-only entity is not a read-only transaction. `persistence=READ_ONLY` belongs to the
model and refuses writes to that one entity in every transaction, while a
[read-only transaction](03-reading.md#where-a-read-runs) writes nothing at all.
Reads of a read-only entity work as they do for any other. Its table is an ordinary
table, which `schema_delta` creates with the rest, and the system that owns its rows
writes them there. In an [inheritance family](#inheritance-families) only the root
declares `persistence=`, and its choice holds for the whole family: a write to any of its
subtypes is refused too.

### Keys the database generates

Declare `primary_key=KeySequence(name)` instead of `True`, and an insert that leaves the
key unset takes one from a database sequence:

<!-- example: declare-generated-keys -->
```python
class Ticket(Entity, table="ticket"):
    id: Attr[int] = attr(primary_key=KeySequence("support_ids"))
    customer_id: Attr[int]
    subject: Attr[str] = attr(max_length=200)
    version: Attr[int] = attr(type=Int32, optimistic_locking=True)


class TicketNote(Entity, table="ticket_note"):
    id: Attr[int] = attr(primary_key=KeySequence("support_ids"))
    ticket_id: Attr[int]
    body: Attr[str]


def draft_a_ticket(customer_id: int, subject: str) -> Ticket:
    """A draft leaves its generated key unset: ``id`` reads ``None`` and stays out
    of ``model_fields_set``, and an insert of it returns a separate keyed value."""
    return Ticket(customer_id=customer_id, subject=subject)
```
<!-- /example -->

The key is an `int`, stored as a 64-bit integer unless `type=Int32` narrows it.
`KeySequence`'s name is a logical allocator, not a database object: the model says which
entities draw their keys from one allocator, and each deployment's
[binding](#database-bindings) says where its sequence lives, so one model can serve
tenants whose sequences differ. Entities naming the same allocator share it on purpose,
as `Ticket` and `TicketNote` do: their keys come from one stream, so a ticket and a note
never share a number. Every declaration naming one allocator must agree on its settings
and its key type, and `DomainModel` refuses a disagreement with the issue
`pk-gen-key-sequence-conflict`.

A generated key is still one you may state: construct the instance with an `id`, and an
insert uses it as given. Leave it out, as `draft_a_ticket` does, and `id` reads `None`,
stays out of `model_fields_set`, and is taken by the insert, as
[Writing](04-writing.md#let-the-database-choose-the-key) shows. `id=None` is refused like
any other `None` for an `int`.

`KeySequence` takes three settings, shown here at their defaults:
`KeySequence("support_ids", batch_size=100, initial_value=1, increment_size=1)`. Each
`Database` root reserves `batch_size` keys at a time, the sequence advancing by
`batch_size` × `increment_size` for each block, and hands them out `increment_size` apart
with no statement of its own until the block runs out. `initial_value` is where a sequence
that Parallax creates starts. So keys aren't consecutive: each root hands out its own
block, and the keys left in a block when its root closes are never used. A larger
`batch_size` means fewer reservations, at the cost of larger gaps;
[Operations](09-operations.md#open-one-root-per-process) covers what a reservation costs.
Keys never wrap: once the key type's range is used up, an insert that needs another key
fails.

In an [inheritance family](#inheritance-families), the root declares the key and its
generation once, and every subtype takes its keys from the root's allocator. The family
is one stream, even one stored table per concrete subtype with tables in different
schemas. A subtype can't declare a generator of its own: `DomainModel` refuses one with
the issue `pk-gen-key-sequence-subtype-override`.

Keep keys application-assigned when the key means something outside the database, such
as a SKU or a number another system issues; when it is a `str` or a `uuid.UUID`; or when
your application already has its own source of unique keys. A generated key suits a
surrogate integer key that many processes create at once.

## Relationships

A relationship connects two entities through their attributes. `Customer.orders` is the
defining side: it states the cardinality and the join, from the customer's `id` to the
order's `customer_id`. `Order.customer` is the reverse side and only names the
relationship it mirrors.

The cardinality is `ONE_TO_MANY`, `MANY_TO_ONE` or `ONE_TO_ONE`, so a to-one
relationship can be the defining side too: declared on `Order`,
`rel(cardinality=MANY_TO_ONE, join=("customer_id", "id"))` would define the same link
from the order's end. There is no many-to-many relationship. Model one with an entity of
its own, such as an order line, related to each side.

The annotation states what a loaded relationship holds. `Rel[tuple[Order, ...]]` is a
to-many relationship and is never `None`; `Rel[Customer | None]` is a to-one
relationship that may load as `None`. `Order.customer` has to say `| None`: Parallax
creates no foreign key, so the customer an order points at may not exist, and
`DomainModel` refuses `Rel[Customer]` there.

Queries can filter on a relationship and load it in the same read:

<!-- example: filter-on-a-relationship -->
```python
def customers_with_an_order_over(db: ScopedDatabase, total: Decimal) -> list[Customer]:
    """Each matching customer arrives with all of its orders already loaded."""
    query = Customer.where(Customer.orders.any(Order.total > total)).include(Customer.orders)
    return db.find(query).results()
```
<!-- /example -->

A read loads only the relationships it asks for with `include`. Touching one it didn't
load raises `UnloadedRelationshipError` instead of quietly running another query, so an
unloaded relationship is never mistaken for an empty one. A to-many relationship can
also declare the order its targets load in, such as `order_by=(desc("placed_on"),)`; a
bare name sorts ascending. [Reading and querying](03-reading.md) covers loading graphs.

A relationship is not a database constraint. Parallax creates no foreign keys and
doesn't cascade a delete, so deleting a customer leaves its orders in place.

A transaction sends its writes in the order you make them, batching similar writes where
nothing in between has to run first. Declaring a relationship to a non-temporal entity
is what keeps its writes in order where a foreign key would need it: an order that
references a customer inserted in the same transaction is sent after that customer,
and a customer deleted after its orders' references to it were removed is sent after
those writes. Parallax still orders writes of the same object, and writes that free and
take a value of a unique index. It does not reorder anything else: insert a parent
before its children, and delete the children before their parent, if your database has
the foreign key. A reference to a temporal entity is not ordered at all, because its
rows' key includes their history, so a foreign key can't name one. The side that holds
the reference is the many side, or for a `ONE_TO_ONE` the side not joined on its
primary key. Where both sides join on their primary keys, `dependent=True` says the
target is owned by the defining side and holds the reference; without it, writes of
either side keep their order with writes of the other.

## Value objects

Some structured values have no identity of their own: an address belongs to the
shipment it's on and is always read and written with it. Declare such a value as a
`ValueObject` and use it as an attribute type:

<!-- example: query-a-value-object -->
```python
class Address(ValueObject):
    street: Attr[str]
    city: Attr[str]
    postcode: Attr[str]


class Shipment(
    Entity,
    table="shipment",
    indices=(index("shipment_tracking_number", "tracking_number", unique=True),),
):
    id: Attr[int] = attr(primary_key=True)
    order_id: Attr[int]
    ship_to: Attr[Address]
    tracking_number: Attr[str | None] = attr(max_length=40)


def shipments_to(db: ScopedDatabase, city: str) -> list[Shipment]:
    return db.find(Shipment.where(Shipment.ship_to.city == city)).results()
```
<!-- /example -->

A value object is frozen, like an entity, and is stored inside its entity's row; in
PostgreSQL, `ship_to` is one JSON column. Queries reach into it with ordinary attribute
paths such as `Shipment.ship_to.city`. Declare `Attr[Address | None]` for an optional
value and `Attr[tuple[Address, ...]]` for a list of them. Choose an entity instead when
the thing has its own identity, is shared between owners, or is read on its own.

`Shipment` also declares a unique index, so no two shipments can share a tracking number.
[Errors](08-errors.md#failures-the-database-reports) shows how to handle the refusal.

## Inheritance families

When several kinds of a thing share attributes, declare them as one inheritance
family. A family is a closed tree: one abstract root, the concrete subtypes you actually
store, and optionally abstract subtypes between them that group concrete subtypes and
are never stored themselves.

<!-- example: read-an-inheritance-family -->
```python
class Payment(
    Entity,
    table="payment",
    inheritance=AbstractRoot(TablePerHierarchy(tag_column="kind")),
):
    id: Attr[int] = attr(primary_key=True)
    order_id: Attr[int]
    amount: Attr[Decimal] = attr(precision=12, scale=2)


class CardPayment(Payment, inheritance=ConcreteSubtype(tag_value="card")):
    card_last_four: Attr[str] = attr(max_length=4)


class BankTransfer(Payment, inheritance=ConcreteSubtype(tag_value="transfer")):
    reference: Attr[str] = attr(max_length=40)


def payments_for(db: ScopedDatabase, order_id: int) -> list[Payment]:
    """Each payment arrives as its own concrete class."""
    return db.find(Payment.where(Payment.order_id == order_id)).results()
```
<!-- /example -->

`Payment` is abstract, so you never store one directly; you insert a `CardPayment` or a
`BankTransfer`. Reading the root returns each row as its own concrete class, carrying
its own attributes and none of its siblings'.

The root chooses how the family is stored. `TablePerHierarchy` keeps every concrete
subtype in one table, with a tag column naming each row's subtype; each concrete
subtype supplies its `tag_value`. Because every subtype's rows share the table, the
columns of a subtype's own attributes, such as `card_last_four`, are nullable there:
the other subtypes' rows leave them empty.

`AbstractRoot(TABLE_PER_CONCRETE_SUBTYPE)` instead gives each concrete subtype a table of
its own, which each subtype names with `table=` while the root names none. This family
of deliveries also has an abstract subtype, `CarrierDelivery`, which groups the two
deliveries a carrier tracks. It declares `inheritance=AbstractSubtype`, is never stored
itself, and is subclassed in turn by concrete subtypes:

<!-- example: store-each-subtype-in-its-own-table -->
```python
class Delivery(Entity, inheritance=AbstractRoot(TABLE_PER_CONCRETE_SUBTYPE)):
    id: Attr[int] = attr(primary_key=True)
    order_id: Attr[int]


class CarrierDelivery(Delivery, inheritance=AbstractSubtype):
    tracking_number: Attr[str] = attr(max_length=40)


class CourierDelivery(CarrierDelivery, table="courier_delivery", inheritance=ConcreteSubtype):
    courier: Attr[str] = attr(max_length=40)


class PostalDelivery(CarrierDelivery, table="postal_delivery", inheritance=ConcreteSubtype):
    service: Attr[str] = attr(max_length=20)


class StorePickup(Delivery, table="store_pickup", inheritance=ConcreteSubtype):
    store: Attr[str] = attr(max_length=40)


def arrange_a_pickup(db: ScopedDatabase, delivery_id: int, order_id: int, store: str) -> None:
    """Insert a concrete subtype: the row goes to ``store_pickup``, its own table."""
    db.transact(lambda tx: tx.insert(StorePickup(id=delivery_id, order_id=order_id, store=store)))


def deliveries_for(db: ScopedDatabase, order_id: int) -> list[Delivery]:
    """Read the whole family, from every subtype's table, each as its own concrete class."""
    return db.find(Delivery.where(Delivery.order_id == order_id)).results()


def tracked_deliveries_for(db: ScopedDatabase, order_id: int) -> list[CarrierDelivery]:
    """Narrow to the abstract subtype: courier and postal deliveries, never a pickup."""
    query = Delivery.where(Delivery.order_id == order_id).narrow(CarrierDelivery)
    return db.find(query).results()
```
<!-- /example -->

The generated statements create three tables, `courier_delivery`, `postal_delivery` and
`store_pickup`, and none for `Delivery` or `CarrierDelivery`. Inserting a concrete
subtype, as `arrange_a_pickup` does, writes its own table. Reading the root reads every
subtype's table, and narrowing to the abstract subtype reads only its concrete
subtypes'.

The spellings follow one rule. A role or strategy with no required argument can be
written bare or called, so `AbstractSubtype` and `AbstractSubtype()` mean the same, as do
`ConcreteSubtype` and `ConcreteSubtype()`. One given an argument is called with it, as
`TablePerHierarchy(tag_column=...)` and `ConcreteSubtype(tag_value=...)` are.
`TABLE_PER_CONCRETE_SUBTYPE` is a constant, because that strategy has no settings at all.

Under either strategy, queries can narrow a family to particular subtypes and filter on their
attributes, as [Reading and querying](03-reading.md#predicates-ordering-and-limits)
shows. Decisions that apply to the whole family, such as its history and its locking,
are made once at the root. A `DomainModel` must include a family's root along with the
subtypes you use; a concrete subtype you leave out is simply not part of that model.

## Choosing a temporality profile

Every entity has one of three temporality profiles, chosen by its base class:

| Base class | Profile | What the database keeps |
| -- | -- | -- |
| `Entity` | Non-Temporal | The current state only |
| `TxTemporal` | Transaction-Time-Only | Every state it held, and when it held it |
| `Bitemporal` | Bitemporal | Every state it held, and when each fact is true in the world |

Transaction Time records when the database learned something. A Transaction-Time-Only
entity answers "what did we have on record on 1 March?", which suits audit trails and
reproducing past reports:

<!-- example: read-as-of-a-past-instant -->
```python
class CreditLimit(TxTemporal, table="credit_limit"):
    customer_id: Attr[int] = attr(primary_key=True)
    amount: Attr[Decimal] = attr(precision=12, scale=2)


def credit_limit_on_record(db: ScopedDatabase, customer_id: int, when: dt.datetime) -> Decimal:
    """The limit the database held at ``when``, even if it has changed since."""
    query = CreditLimit.where(CreditLimit.customer_id == customer_id).as_of(tx_time=when)
    return db.find(query).result().amount
```
<!-- /example -->

Valid Time records when a fact is true in the domain, independently of when anyone
recorded it. A Bitemporal entity tracks both, so you can enter a change ahead of time or
correct the past while keeping what you previously believed. Here a price changes for
a summer window only. The `discount` callback receives the `TxnContext` that
[Getting started](01-getting-started.md#write-in-a-transaction) introduced:

<!-- example: amend-a-valid-time-window -->
```python
class Price(Bitemporal, table="price"):
    sku: Attr[str] = attr(primary_key=True, max_length=20)
    amount: Attr[Decimal] = attr(precision=12, scale=2)


def run_a_summer_sale(db: ScopedDatabase) -> None:
    """Lower a price from June to September; the rest of the year keeps the old price."""
    june = dt.datetime(2024, 6, 1, tzinfo=dt.UTC)
    september = dt.datetime(2024, 9, 1, tzinfo=dt.UTC)

    def discount(tx: TxnContext) -> None:
        price = tx.find(Price.where(Price.sku == "TEA-1").as_of(valid_time=june)).result()
        tx.amend(price.edit(amount=Decimal("8.00")), until=september)

    db.transact(discount)
```
<!-- /example -->

The callback reads the price as of June, and the amendment starts where that read
looked: Valid Time June. `until=september` ends it there, so the price before June and
from September onwards keeps its old value. [Writing](04-writing.md#bitemporal-entities)
builds Bitemporal writes up step by step.

The time-tracking attributes, `tx_start` and `tx_end` and, for a Bitemporal entity,
`valid_start` and `valid_end`, belong to Parallax. You don't declare or assign them;
you read them, and you choose the instants you read at.

To choose a profile, ask what your application will need to answer later:

- Only the current state? Use `Entity`.
- What the data looked like at a past moment, and when it changed? Use `TxTemporal`.
- What was true on a given date, including changes recorded late or in advance? Use
  `Bitemporal`.

Temporal entities change through the same verbs as other entities, with one exception:
you remove one with `terminate`, which ends its current state and keeps its history,
rather than with `delete`.
[Writing](04-writing.md) shows each profile's writes.

### Indices on temporal entities

A temporal entity's table keeps every state, so its primary key and each index you declare
end with the time-tracking columns that close a state: `out_z` on a Transaction-Time-Only
table, and `out_z, thru_z` on a Bitemporal one. The `Price` table above has the key
`(sku, out_z, thru_z)`, and `index("price_amount", "amount")` becomes an index on
`(amount, out_z, thru_z)`. A unique index therefore refuses two states sharing its values
and their ends, not two objects sharing them over overlapping time. You declare only the
attributes and Parallax adds the ends: an index naming a time-tracking attribute, such as
`index("price_end", "valid_end")`, makes `DomainModel` raise `MetamodelValidationError`
with the issue `metamodel-index-temporal-attribute`.

The Transaction-Time end comes first because almost every read, and every read a write
depends on, asks for what the database holds now, at some Valid Time: `out_z` is pinned
to `infinity` and `thru_z` is compared against the Valid Time. Ending with `out_z, thru_z`
lets PostgreSQL go straight to a key's current rows. Reads at a past Transaction Time, such
as `as_of(tx_time=...)` on a Bitemporal entity, cost more through these indices and may
use the table's temporal exclusion index instead.

If your application relies on many such audit reads, add an index with the other ending
in your own migrations, for example:

```sql
create index concurrently price_audit_tx on price (sku, thru_z, out_z);
```

Parallax can't declare this index for you, and `schema_delta` never touches it: a delta
drops only indices an earlier model declared. Name it outside the `pxc_` and `pxi_`
prefixes Parallax uses for its own constraints and indices, because a clash would only
surface when a later delta runs.

## Optimistic-lock versions

Parallax protects a write to a row a transaction read in one of two ways, its two
concurrency strategies. The optimistic strategy checks, when the write runs, that the
row still holds the state the read saw. The locking strategy takes a shared lock on the
row when it is read, so nobody else can change it until the transaction ends. Which
one applies depends on the entity and on what the transaction prefers.

`Order` declares `version` with `optimistic_locking=True`. Parallax sets the version to
1 on insert and advances it on every write; you never assign it. When a transaction
writes an order it read, the write checks that the version is still the one it read. If
another transaction changed the order in between, the write conflicts, and Parallax
re-runs your transaction against a fresh read. [Transactions](05-transactions.md#optimistic-and-locking-concurrency) shows
that replay, and how a transaction can prefer the locking strategy for every entity.

`Customer` has no version, so nothing in its row shows that it changed. Parallax always
uses the locking strategy for it: a read inside `db.transact`, a read-write transaction,
takes a shared lock on the customer's row, and the lock holds until the transaction ends.
Reads outside one take no lock, as [Reading](03-reading.md#where-a-read-runs) explains.

A temporal entity can't declare a `version`; `DomainModel` refuses one. The
Transaction-Time start of the state a transaction read already identifies that state,
and the optimistic strategy checks it instead.

## Choosing a storage layout

By default an entity uses the Columns layout: each attribute gets its own column, and
each value object its own JSON column. The Relational Document Layout instead keeps an
entity's ordinary attributes together in one JSON document column, named `payload`
unless you choose another name with `Document(column=...)`:

<!-- example: query-a-document-layout-entity -->
```python
class Product(Entity, table="product", layout=Document()):
    sku: Attr[str] = attr(primary_key=True, max_length=20)
    name: Attr[str] = attr(max_length=100)
    description: Attr[str | None]


def products_named(db: ScopedDatabase, name: str) -> list[Product]:
    """The same query a column-stored product would take."""
    return db.find(Product.where(Product.name == name)).results()
```
<!-- /example -->

The `product` table has two columns, `sku` and `payload`. Columns that give a row its
structure stay real columns, such as the primary key, relationship join columns,
temporal bounds, an optimistic-lock version, which only a Non-Temporal entity can have,
and a family's tag column.

For data that fits the model, nothing above the storage changes. The query, the values
it returns and the writes you make are the same under either layout, so you can choose
per entity without changing code that uses it. What differs is who guards the stored
data. Under Columns, each attribute's column type and constraints guard it inside the
database. A document can hold data that breaks the model, such as a missing `name`, so
Parallax checks each document as it reads it; [Reading](03-reading.md#result-shapes)
shows what a read does with a row that fails.

The Document layout can suit an entity with many optional or nested attributes that you
rarely filter on. Moving an existing entity from one layout to the other is a schema and
data migration that you run yourself.

## Database bindings

The model says what each table is called by default; a Database Binding says where one
deployment keeps it. The same `DomainModel` can therefore serve a tenant per schema, or
an existing database whose tables have other names, without changing a class. A
`parallax.postgres.PostgresBinding` places a model's tables and sequences in schemas of
the database the adapter's connection string selects:

<!-- example: place-the-model-with-a-binding -->
```python
def the_shops_binding() -> PostgresBinding:
    """Where production keeps the shop's tables: every table in schema ``shop``,
    except customers, which an older system keeps as ``crm.customer_master``."""
    return PostgresBinding(
        default=PostgresLocation(schema="shop"),
        entities={"Customer": PostgresTable(schema="crm", name="customer_master")},
    )


def the_shops_binding_as_configured() -> PostgresBinding:
    """The same binding, read from the deployment's configuration."""
    return PostgresBinding.from_yaml(
        """\
format_version: 1
backend: postgres
default: {schema: shop}
entities:
  Customer: {schema: crm, table: customer_master}
"""
    )
```
<!-- /example -->

A binding has four parts, each keyed by what the model declares:

- `default`, the schema for every table and sequence nothing more specific places;
- `namespaces`, a schema per entity namespace, matched exactly: `audit` never covers
  `audit.billing`;
- `entities`, an override per entity that owns a table, keyed by its canonical name
  (`Customer`, or `audit.Entry` for a namespaced one), which may give a schema, a
  physical table name, or both;
- `sequences`, an override per `KeySequence(...)` name, which every entity declaring that
  name shares: the schema of the native sequence keys come from, its name, or both.
  `schema_delta` creates the sequence there, as
  [Getting started](01-getting-started.md#create-the-tables) shows.

A table's schema comes from its entity's own entry, then its namespace's, then the
default, and its name from its entry, or else its `table=`. A table-per-hierarchy family
has one table, placed by its root; each concrete subtype stored in a table of its own is
placed on its own. A sequence's schema comes from its own entry or the default, never
from a table that draws keys from it, and its name from its entry, or else the
key-generation name. Every statement Parallax generates or runs names
each table schema-qualified as the binding places it, and quotes each part on its own,
so neither a `search_path` nor the connection's current schema places anything.

`PostgresBinding` refuses a malformed binding with a `BindingError` listing every
problem, at the path the YAML or JSON document would spell it. `prepare_model`, `connect`
with a `DomainModel`, and `evolve` each require a binding, and resolve it against the
model before anything opens: a key naming nothing the model declares, a table nothing
places, or two tables or sequences placed on one object raise `BindingError` there. Two
entities may declare the same `table=` when the binding places them in different
schemas. Resolving a binding checks no database: Parallax creates no schema and grants
nothing, so your deployment creates every schema a binding names and grants your
application's role access to it before the tables are created there.

`to_yaml` and `to_json` write a binding as a versioned document that `from_yaml` and
`from_json` read back equal. A MariaDB binding document has the same sections with
`database` in place of `schema`; Parallax's reference harness runs the corpus's MariaDB
bindings, such as
[this one](../../../../core/compatibility/bindings/accepted/mariadb-every-section.yaml),
against a real MariaDB server as proof that the format carries across backends. Parallax
for Python has no MariaDB adapter, and `PostgresBinding` refuses a `backend: mariadb`
document.

An application written before bindings existed calls `connect(adapter, model)` or
`prepare_model(model, edition=...)`, which now raise `UsageError` with the code
`binding-required`. Its tables were found through the connection's `search_path`,
usually in `public`. To keep serving them where they are, pass a binding naming that
schema, such as `PostgresBinding(default=PostgresLocation(schema="public"))`, to each of
those calls and to `evolve`, as `earlier_binding` and `later_binding`. A
`ServingModel`'s selections already carry their binding, so `connect` with one takes
none. [Model evolution](07-model-evolution.md#changing-a-binding) covers changing a
binding once you deploy it.

## How it works →

- The [Python declarations binding](../../spec/declarations.md) records how classes,
  attributes, relationships and value objects are spelled.
- [Primary-key generation](../../../../core/spec/m-pk-gen.md) defines generated keys,
  their allocators and their settings.
- [Metamodel](../../../../core/spec/m-metamodel.md) and
  [model formation](../../../../core/spec/m-model-formation.md) define what a model
  declares and how it is checked.
- [Database binding](../../../../core/spec/m-database-binding.md) defines how a binding
  places a model and what it refuses, and
  [ADR 0093](../../../../docs/adr/0093-a-database-binding-places-each-prepared-selection-and-publication-never-relocates.md)
  records why placement is neither model, adapter, nor root configuration.
- [Relationships](../../../../core/spec/m-relationship.md),
  [value objects](../../../../core/spec/m-value-object.md) and
  [inheritance](../../../../core/spec/m-inheritance.md) define each building block.
- [The temporal model](../../../../docs/concepts/temporal-model.md) explains the two time
  axes, milestones and how a write composes over existing history.
- [Temporal reads](../../../../core/spec/m-temporal-read.md) and
  [temporal writes](../../../../core/spec/m-temporal-write.md) define the two time axes.
- [Concurrency policy](../../../../core/spec/m-concurrency.md) defines the two concurrency
  strategies and the shared lock a Locking read takes.
- [Storage layout](../../../../core/spec/m-storage-layout.md) defines both layouts and
  why callers can't tell them apart.
