# Rust declarations

This page owns Rust authoring choices beyond the portable
[Metamodel](../../../core/spec/m-metamodel.md),
[Descriptor](../../../core/spec/m-descriptor.md),
[Model Formation](../../../core/spec/m-model-formation.md), and
[Wire](../../../core/spec/m-wire.md) contracts. Its examples illustrate the
spellings it fixes.

## Structs and derives

An application declares its domain as plain structs of its own and derives
`Entity` or `ValueObject` on them. The struct holds only what the application
owns. Values the framework owns, the version and the temporal milestones, are
read from the `Node<T>` handle a read returns
([Queries and results](queries-and-results.md#what-a-read-returns)).

```rust
use parallax::prelude::*;

#[derive(ValueObject)]
pub struct Address {
    pub street: String,
    pub city: String,
    pub postcode: Option<String>,        // nullable because the type says so
    pub geo: Option<GeoPoint>,           // a nested value object
}

#[derive(ValueObject)]
pub struct GeoPoint { pub lat: f64, pub lon: f64 }

#[derive(ValueObject)]
pub struct Phone { pub kind: String, pub number: String }

#[derive(Entity)]
#[parallax(namespace = "sales", table = "customers", optimistic_locking(version: i64))]
#[parallax(index("customers_email", attributes(email), unique))]
#[parallax(one_to_many(orders: Order, join(id = customer_id), order_by(placed_at.desc())))]
pub struct Customer {
    #[parallax(primary_key, key_sequence("customer_id", batch_size = 50))]
    pub id: i64,
    #[parallax(max_length = 120)]
    pub email: String,
    #[parallax(column = "display_nm")]
    pub display_name: String,
    #[parallax(read_only)]               // immutable after insert
    pub joined_on: jiff::civil::Date,
    pub billing: Address,                // value object, one
    pub shipping: Option<Address>,       // value object, one, nullable
    #[parallax(column = "phones_doc")]
    pub phones: Vec<Phone>,              // value object, many
}

#[derive(Entity)]
#[parallax(namespace = "sales", table = "orders", optimistic_locking(version: i64))]
#[parallax(reverse_of(customer: Customer.orders))]
#[parallax(one_to_many(lines: OrderLine, join(id = order_id), dependent, order_by(line_no)))]
pub struct Order {
    #[parallax(primary_key, key_sequence("order_id"))]
    pub id: i64,
    pub customer_id: i64,
    #[parallax(max_length = 20)]
    pub status: String,
    #[parallax(numeric(18, 2))]
    pub total: rust_decimal::Decimal,
    pub placed_at: jiff::Timestamp,
    pub note: Option<String>,
}

#[derive(Entity)]
#[parallax(namespace = "sales", table = "order_lines")]
#[parallax(reverse_of(order: Order.lines))]
#[parallax(many_to_one(product: Product, join(product_id = id)))]
pub struct OrderLine {
    #[parallax(primary_key)]
    pub id: i64,
    pub order_id: i64,
    pub line_no: i32,
    pub product_id: i64,
    pub quantity: i32,
}

#[derive(Entity)]
#[parallax(namespace = "sales", table = "products")]
pub struct Product {
    #[parallax(primary_key)]
    pub id: i64,
    pub sku: String,
}
```

A value object is a plain struct with no table and no key. A field of that
type declares one, `Option` of it a nullable one, and `Vec` of it many. A
value object reads as a plain field: `customer.billing.city`.

## Value objects

`#[derive(ValueObject)]` takes no header, and a field of a value object takes
`name = ".."` and `numeric(precision, scale)` alone. A value object's members
live in the document of the occurrence that holds them, so the holding entity
field alone declares a column, with `column = ".."` as `phones_doc` above, and
nested occurrences declare none. Under `storage(document(..))` the occurrence
lives in the storage policy's column, and formation refuses a `column = ".."` that
names any column but the field's default. A value object has no key, version,
read-only member or length bound; the derive refuses those keys and the
compiler refuses `primary_key`, `read_only`, `max_length` and `numeric(..)` on
an entity field whose type is a value object.

A value object type declares its shape once, however many fields hold it:
`Address` is one shape under `billing` and `shipping`. A field may hold its own
struct through `Vec`, spelled `Vec<Self>` or by name; it compiles, and
formation refuses it with `value-object-containment-cycle`. A value object
struct without fields, and `Option<Vec<T>>` of a value object, do not compile
([Compile-time refusals](rust.md#compile-time-refusals)): a value object holds
a member, and a collection of value objects is possibly empty and never null.

## The declaration grammar

The words are the descriptor's and the grammar is Rust's. Every word inside
`#[parallax(..)]` is a key or a value of the
[descriptor](../../../core/spec/m-descriptor.md), in snake case, and the
binding adds none of its own. The grammar departs from the descriptor document
in four ways:

| Descriptor grammar | Rust grammar | Examples |
|---|---|---|
| A container key holds a list or an object | The container is not written | No `relationships`, `indices`, `inheritance` or `pkGeneration` |
| A key selects one form of a closed union | The selecting word heads a group | `one_to_many(..)`, `reverse_of(..)`, `key_sequence(..)`, `numeric(18, 2)` |
| A key states what Rust syntax already says | The syntax says it | `Option<T>` for nullable; the field's type for the scalar type; a `ValueObject` field, or `Vec` of one, for a value object; a `#[parallax(parent)]` field for the inheritance parent |
| A fact sits on the entity or on the attribute | It sits on the struct or on the field | Header lines above the struct; attributes on a field |

- A key outside a union is `key = value`, or the bare key for a flag:
  `persistence = read_only`, `temporality = bitemporal`, `read_only`,
  `dependent`, `unique`.
- A group's name comes first and unnamed. It is an identifier where Rust code
  will spell it, as `orders` becomes `customer.orders()`, and a string where
  it will not, as a sequence or an index.
- A member's declared Rust name becomes its canonical name by removing each
  underscore and capitalizing the character that follows: `display_name` is
  `displayName`. The rule is one for a field and for a member a header group
  declares, so a relationship declared `line_items` is `lineItems`. A raw
  identifier's `r#` is not part of the name. `name = ".."` overrides the
  conversion: `#[parallax(name = "..")]` on a field, and inside the group for
  a member a group declares, as
  `one_to_many(lines: OrderLine, name = "orderLines", ..)`. The derive refuses
  canonical names that collide.
- A group names a member as Rust declares it, never by its canonical name.
  `join`, `order_by` and `attributes` name fields: in `join(a = b)`, `a` is a
  field of the declaring struct and `b` one of the related struct. `join` and
  `order_by` name an inherited field whose flat name another token hides
  through the parent's token, as `join(account.owner_id = id)`.
  `reverse_of` names a relationship by the name its own group declares, as
  `Customer.orders`. A relationship is a member of its struct's field tokens
  beside the fields, as well as a method of them, so a group that names a
  relationship where it needs a field, or a field where it needs a
  relationship, compiles, and formation refuses it.
- A defining group is `one_to_many`, `many_to_one` or `one_to_one`, and states
  its `join(a = b)`; `dependent` marks an owned target. A reverse group
  states neither, because its peer owns them. An ordering term is a field of
  the related struct with at most one direction and one null placement, as
  `order_by(placed_at.desc().nulls_first(), id)`, each unstated choice
  defaulting as [core's](../../../core/spec/m-metamodel.md) does.
- In a relationship target, `Self` names the entity being declared, wherever
  it is written, a type macro's arguments included.
- `storage(document(column = ".."))` selects document storage. Columns, the
  default, has no spelling. The storage policy is the family root's, and the schema
  admits it on any entity, so the derive accepts it on a subtype and
  formation refuses it there.
- `numeric(precision, scale)` accompanies every numeric field, because core
  requires both and the field's type supplies neither.
- The version is declared in the header, because the struct does not hold it:
  `optimistic_locking(version: i64)` names the descriptor attribute and states
  its width, `i32` or `i64`, and takes `column = ".."` as a field does. The
  width is always written. The name is a member name as a field's is, and
  reaches the descriptor and the column alone: the handle's accessor is
  `version()` whatever the header names the attribute
  ([Keys and versions](#keys-and-versions)). The version attribute always
  follows the fields in attribute order, because a header line has no place
  among them, so no struct's
  [canonical export](../../../core/spec/m-descriptor.md#metamodel-serde-protocol-seam)
  equals a descriptor that declares its version before a field.
- An inheritance role is stated by the syntax where it can be. A struct with a
  `strategy` and no parent field is a root, which names its strategy and, for
  a shared table, its tag column: `strategy = table_per_hierarchy`,
  `tag(column = "kind")`. A struct with a `#[parallax(parent)]` field is a
  concrete subtype, which may declare `tag_value = ".."`, unless its header
  says `role = abstract_subtype`, the one role written. The parent field
  carries no other key. Only a root or an abstract subtype takes
  `variants(..)`, which lists the structs of the concrete subtypes at or below
  it by path; leaving it out lists none
  ([Inheritance](#inheritance)).

## Composition and publication

```rust
let typed = TypedModel::builder()
    .entity::<Customer>().entity::<Order>().entity::<OrderLine>().entity::<Product>()
    .build()?;
```

Composition is explicit. Nothing registers at link time or at start-up, so one
struct can sit in several models. Value objects are reached through the fields
that hold them and are not added. `build()` runs
[Model Formation](../../../core/spec/m-model-formation.md#invocation-and-ordering),
and its `BuildError` keeps two refusals apart: the issues formation raises in
one arm, and in the other the registered structs that disagree with the model
formation accepted ([Rust binding](rust.md#refusals-of-composition)).

A model is whole-model Typed or descriptor-only. A Typed model is a
`TypedModel`, composed of derived structs, and offers Typed and Wire access. A
descriptor-only model is a `DomainModel`, ingested from a YAML or JSON
descriptor by the `parallax-descriptor` crate, and offers Wire access.
Ingestion and formation are one call, and its `LoadError` keeps them apart: a
[Descriptor Error](../../../core/spec/m-descriptor.md) in one arm, the issues
formation raises in the other. A
`TypedModel` holds the `DomainModel` formation accepted, which its
`domain_model()` returns. Composing structs and descriptor-only entities into one
model is a recorded direction that no surface offers. The descriptor crate
also exports a model's canonical descriptor, and its drift check compares a
compiled model with a shared descriptor.

Publication works on whole
[Model Editions](../../../core/spec/m-execution.md#model-editions). A Typed
model publishes new editions composed of types already compiled in. A
descriptor-only model publishes editions from descriptor text at run time and
serves them through Wire. The library carries what a serving process needs for
that: query documents and change documents deserialize, Wire results
serialize, and an edition is published from descriptor text. It ships no
server.

### Issue Codes Rust never raises

Rust's code set for each formation owner is its manifest row less these codes,
as [Fixed composition](../../../core/spec/m-model-formation.md#fixed-composition)
allows. No derived struct or descriptor reaches formation with the input each
code checks.

| Code | Why |
|---|---|
| `metamodel-primary-key-index-noncanonical` | Resolution derives the primary-key index from the key and the As-Of axes; no declaration states one. |
| `metamodel-as-of-dimension-duplicate` | Resolution derives each As-Of axis and its endpoints from the entity's temporality; no declaration states an axis. |
| `metamodel-as-of-attribute-missing` | As for `metamodel-as-of-dimension-duplicate`. |
| `metamodel-as-of-attribute-owner` | As for `metamodel-as-of-dimension-duplicate`. |
| `metamodel-as-of-attribute-type` | As for `metamodel-as-of-dimension-duplicate`. |
| `metamodel-as-of-attribute-noncanonical` | As for `metamodel-as-of-dimension-duplicate`. |
| `metamodel-as-of-attribute-duplicate` | As for `metamodel-as-of-dimension-duplicate`. |
| `metamodel-invalid-index-identity` | The derive refuses an index name that is no member identifier, and the descriptor schema refuses it by the same pattern. |
| `metamodel-index-empty` | The derive refuses `attributes()` without a member, and the descriptor schema an index without one. |
| `relationship-join-target-invalid` | Resolution looks a join's target member up on the target entity the relationship names, so a member it finds belongs to that entity, and one it does not find is `metamodel-unresolved-attribute-reference`. |
| `concurrency-multiple-version-attributes` | The derive declares an explicit version only in its one `optimistic_locking(..)` header, and the descriptor schema refuses a second `optimisticLocking` attribute on an entity. |
| `value-object-empty` | The derive refuses a value object struct without fields, and the descriptor schema an occurrence without members. |
| `value-object-many-nullable` | No field type declares a nullable collection of value objects, and the descriptor schema refuses a nullable `many` occurrence. |

## Relationships

A relationship is declared in a header line and reached through a generated
accessor trait, `OrderRelationships` for `Order`, which gives `Node<Order>` its
accessors. The struct gains no field for it. A module other than the struct's
imports the trait beside the struct.

```rust
#[parallax(one_to_many(orders: Order, join(id = customer_id), order_by(placed_at.desc())))]
pub struct Customer { .. }

// a call site in another module imports each trait beside its struct
use crate::model::{Customer, CustomerRelationships, Order, OrderRelationships};

for order in customer.orders()? { .. }        // Err(Unloaded) if the read did not include it
let placed_by = order.customer()?;            // Option<Node<Customer>>
```

An accessor answers for what the node's read included at the path that
reached the node, and returns `Err(Unloaded)` for a relationship it did not
include there, never panicking: a read of orders that includes their lines
loads each order's lines and leaves each line's own relationships unloaded.
A to-one accessor answers an `Option`, whose `None` is a loaded relationship
with no target. A to-many accessor answers a `NodeList<T>`, its targets in the
relationship's declared order, empty for a loaded relationship with none. A
list and each node it yields hold their snapshot, so they outlive the node
they came from and the snapshot value itself.

## Inheritance

Each position of an
[Inheritance Family](../../../core/spec/m-inheritance.md) is one struct, and a
subtype embeds its parent in a `#[parallax(parent)]` field. The excerpt
assumes an abstract `Payment` root with an `amount` member, declared with
`#[parallax(variants(CardPayment, BankTransfer))]`, and a second concrete
subtype, `BankTransfer`.

```rust
#[derive(Entity)]
#[parallax(tag_value = "card")]
pub struct CardPayment {
    #[parallax(parent)]
    pub payment: Payment,
    pub card_last_four: String,
}

card.amount;                                   // inherited, read flat
for payment in &db.find(Payment::all()).await? {
    payment.amount;                            // a Node<Payment>
    match payment.variant() {                  // exhaustive
        PaymentVariant::CardPayment(card) => tx.amend(card.edit(..)).await?,
        PaymentVariant::BankTransfer(transfer) => tx.delete(&transfer).await?,
    }
}
fn total<P: IsA<Payment>>(payments: &[Node<P>]) -> Decimal { .. }
```

- A generated `Deref` chain makes inherited members read flat at any depth, on
  structs, on the field tokens of a query and on the draft of an edit.
- `IsA<Parent>` types narrowing, widening and generic bounds, and every
  subtype implements `AsRef<Ancestor>` for each ancestor, its parent's
  ancestors included, and for itself. Generic code bounds on these and never
  on `Deref`.
- A concrete subtype, like an entity outside any family, is a
  `ConcreteEntity`, which `insert`, a replacement and `if_version` require;
  the root and each abstract subtype are `AbstractEntity`, which no write
  names. A subtype takes its root's key type, key sequence and version.
- An abstract position lists the concrete subtypes at or below it in
  `variants(..)`, and the derive generates `{Name}Variant`, an enum with one
  variant per listed struct, named as the struct and holding its
  `Node`. A `match` on `variant()` is therefore exhaustive, and the node it
  holds is the same object as the abstract node, which edits, replaces and
  deletes its concrete row. The listing is checked both ways at compile time:
  each entry must be a concrete subtype at or below the position, and each
  concrete subtype must be listed by its abstract parent, whose own parent,
  when abstract, must list it too. A model may register a subset of the
  listed structs; a read publishes only the concretes the model holds.
- A node of an abstract position reads its ancestor's members, `version()`
  and to-Wire form from the concrete object, and an edit through it writes
  the members that ancestor declares to the concrete row.
- The derive refuses what the descriptor schema refuses of one entity's
  family keys: a key its role does not take, a table a standalone entity or a
  table-per-hierarchy root lacks, a table an abstract subtype or a
  table-per-concrete-subtype root declares, and a standalone entity without
  members. A rule that depends on the
  family, such as whether a concrete subtype declares a table, is the model
  build's.
- The model build refuses a subtype member named like an inherited one, so no
  member is hidden. A field whose Rust name repeats an inherited one under
  another `name` hides it from flat access only.
- Entities are data: a method an application writes on a parent struct is
  callable on a subtype and cannot be overridden.
- The parent is a public field, so the explicit path `card.payment.amount`
  stays available, and the field tokens name it alike:
  `CardPayment::FIELDS.payment.amount`. Struct literals and patterns spell the nesting, and two
  simultaneous mutable borrows, one of an inherited member and one of an own
  member, need the explicit path.

## Keys and versions

The key is always a field of the struct, under either
[key generation](../../../core/spec/m-pk-gen.md), so changing the strategy
never changes the struct. `key_sequence(..)` on the key field declares the
sequence, as `key_sequence("order_id", batch_size = 50, initial_value = 1000,
increment_size = 10)`, each option defaulting as core's does; [Execution](execution.md#insert) states how `next_key` allocates a
key from it.

`order.version()` returns a `Version`, whatever name and width the header
declares, and `version` is a
[reserved name](rust.md#what-every-public-type-promises). `Version` is a type
of its own, so a key and a version cannot be exchanged:
`Order::if_version(seen, id)`, with the two swapped, does not compile
([Rust binding](rust.md#compile-time-refusals)).

## Temporal entities

`temporality = transaction_time` or `temporality = bitemporal` in the header
declares a temporal entity.

```rust
#[derive(Entity)]
#[parallax(namespace = "sales", table = "prices", temporality = bitemporal)]
pub struct Price {
    #[parallax(primary_key)]
    pub sku_id: i64,
    pub sku: String,
    #[parallax(numeric(18, 2))]
    pub amount: rust_decimal::Decimal,
}

#[derive(Entity)]
#[parallax(namespace = "sales", table = "credit_limits", temporality = transaction_time)]
pub struct CreditLimit {
    #[parallax(primary_key)]
    pub customer_id: i64,
    #[parallax(numeric(18, 2))]
    pub amount: rust_decimal::Decimal,
}
```

The struct holds no milestone: `price.valid_start()` reads one from the
handle, and `price.valid_end()` is a `TemporalBound`, an instant or
[temporal infinity](../../../core/spec/m-core.md#temporal-infinity).

The declaration decides which operations exist:

| Operation | Exists only on |
|---|---|
| `valid_time` on a query | bitemporal entities |
| `tx_time` on a query | temporal entities |
| `terminate` | temporal entities |
| `delete` | non-temporal entities |

## Scalar types

The application picks each field's type. The supported community crates are
`rust_decimal`, `jiff` and `uuid`, each behind a Cargo feature of its own name.

| Neutral Type | Field type |
|---|---|
| `Boolean` | `bool` |
| `Int32`, `Int64` | `i32`, `i64` |
| `Float32`, `Float64` | `f32`, `f64` |
| `String` | `String` |
| `Bytes` | `Vec<u8>` |
| `Numeric(p, s)` | `parallax::Numeric` with `numeric(p, s)`, or `rust_decimal::Decimal` with one of up to 28 digits |
| `Timestamp`, `Date`, `Time` | `parallax::Timestamp`, `parallax::Date`, `parallax::Time`, or `jiff::Timestamp`, `jiff::civil::Date`, `jiff::civil::Time` |
| `Uuid` | `parallax::Uuid` or `uuid::Uuid` |

`Option` of a type in the table declares a nullable attribute and `Vec` of one
a scalar collection, so `Option<Vec<u8>>` holds nullable bytes, `Vec<String>`
strings and `Vec<Vec<u8>>` byte strings. A collection is never nullable, so
`Option` of a collection, such as `Option<Vec<String>>`, is no field type.

Parallax's own value types cover what the framework hands out and what Wire
carries. `Timestamp`, `Date`, `Time`, `Numeric` and `Uuid` keep core's
[Neutral Type](../../../core/spec/m-core.md#the-neutraltype-algebra) names,
and each is a valid field type too. A read or write of a community type
converts through the Parallax value type of its Neutral Type. `Version` is no Neutral Type and no field
type: it is what `version()` returns and `if_version` takes
([Keys and versions](#keys-and-versions)), and the header that declares a
version states its width ([The declaration grammar](#the-declaration-grammar)).
A name a community crate or a web framework also exports is written with its
path, as `parallax::Timestamp`; the prelude leaves those names out so that a
glob import never decides which `Timestamp` a call site means
([Rust binding](rust.md#what-every-public-type-promises)).

A field type too small for its declaration does not compile: a
`rust_decimal::Decimal` holds 28 digits, so `numeric(30, 2)` on one is refused
by the compiler.

An instant finer than a microsecond is refused at the write that carries it, as
core's [Timestamp](../../../core/spec/m-core.md#timezone-handling) requires,
and never rounded. `parallax::Timestamp::now()` returns whole microseconds. A
community type's clock can carry nanoseconds, so a value taken from it is
truncated by the application before it is written.

## JSON

JSON is explicit. `order.to_wire()` gives a node's canonical
[Wire](../../../core/spec/m-wire.md) value, which serializes to JSON. An axum
handler returns
`axum::Json(order.to_wire())`. The value holds the node's attributes under
their member names, then each relationship its read included at the node's
path under the relationship's name: a list for a to-many relationship, an
object or `null` for a to-one. A Typed node and a Wire node at the same
position render the same value. `Node<T>` has no JSON form of its own. The
application's structs serialize as the application derives, and Parallax's
value types behind the `serde` feature.

A query document, the canonical Object Query a serving request carries,
deserializes into a `WireQuery` behind the `serde` feature, from any serde
format: an axum handler takes `axum::Json<WireQuery>`, and
`serde_json::from_str::<WireQuery>(text)` reads one from text. A document
that is no well-formed Object Query fails as the deserializer's own error,
with no Parallax code. What the model refuses, an entity, a path or a literal,
fails as `parallax::Error` with core's code when the query is read.

An integer literal within 64 bits reads exactly through any format. Any other
number reads as precisely as the format hands it over. `serde_json` with its
`arbitrary_precision` feature hands over the written digits when it reads
text, as `from_str` and axum's `Json` do, and the literal decodes once from
them. Through a `serde_json::Value` it hands over a binary64 wherever that
binary64 spells the written number. A format that hands over a binary64
alone, such as `serde_json` without that feature, gives the binary64 nearest the number: at
an integer member an integral binary64 of 2^53 or more is refused, since it
stands for several integers, and a `float32` member may round twice, once to
the binary64 and again from it.
