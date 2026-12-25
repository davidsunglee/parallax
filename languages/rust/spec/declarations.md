# Rust declarations

Rust maps the [Metamodel](../../../core/spec/m-metamodel.md) to structs
and [descriptor](../../../core/spec/m-descriptor.md) keys to derive attributes.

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

## Value objects

A plain `T` with `#[derive(ValueObject)]` declares one occurrence,
`Option<T>` a nullable one and `Vec<T>` many. Access is ordinary field
access, e.g. `customer.billing.city`. Reusing a type reuses its shape.

The derive takes no header. Its fields accept only `name = ".."` and
`numeric(precision, scale)`. Only the holding entity field can declare
`column = ".."`. Under `storage(document(..))` formation refuses a
nondefault column there. See [compile-time refusals](rust.md#compile-time-refusals)
for field and collection constraints. Recursive `Vec<Self>` (or the type
by name) compiles but fails formation with `value-object-containment-cycle`.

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
- A field's declared Rust name becomes its canonical name by removing each
  underscore and capitalizing the character that follows: `display_name` is
  `displayName`. The rule is one for a struct field and for a field a header
  group declares, so a relationship declared `line_items` is `lineItems`. A
  raw identifier's `r#` is not part of the name. `name = ".."` overrides the
  conversion: `#[parallax(name = "..")]` on a field, and inside the group for
  a field a group declares, as
  `one_to_many(lines: OrderLine, name = "orderLines", ..)`. The derive refuses
  canonical names that collide.
- A group names a field as Rust declares it, never by its canonical name.
  `join`, `order_by` and `attributes` name fields: in `join(a = b)`, `a` is a
  field of the declaring struct and `b` one of the related struct. `join` and
  `order_by` name an inherited field whose flat name another token hides
  through the parent's token, as `join(account.owner_id = id)`.
  `reverse_of` names a relationship by the name its own group declares, as
  `Customer.orders`. A relationship is a field of its struct's field tokens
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
  width is always written. The name is a field name as a struct field's is, and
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

Registration is explicit per model, with no link-time or start-up effects.
Value objects enter through fields. `build()` returns a `TypedModel`
or a `BuildError` distinguishing [formation](../../../core/spec/m-model-formation.md#invocation-and-ordering)
from [registration](rust.md#refusals-of-composition) failures.

A `TypedModel` supports Typed and Wire access and exposes its accepted
`DomainModel` through `domain_model()`. Descriptor-only models offer Wire
access alone. `parallax-descriptor` loads YAML or JSON into a `DomainModel`
in one call, with `LoadError` distinguishing ingestion from formation.
It also exports canonical descriptors and checks a compiled model for drift.

[Model Editions](../../../core/spec/m-execution.md#model-editions) publish
whole models, either compiled types or runtime descriptor text. A serving
process can deserialize query and change documents and serialize Wire
results. Parallax supplies no server.

```rust
let a = prepare_model(typed_a, binding_a, "2026-12-a")?;
let serving_model: ServingModel<TypedModel> = ServingModel::new(a.clone());
let database = Database::connect_serving_model(adapter, &serving_model).await?;
let b = prepare_model(typed_b, binding_b, "2026-12-b")?;
serving_model.publish(b, &a)?;
```

`prepare_model(model, binding, edition)` returns a `ModelSelection<M>` of a
`TypedModel` or a `DomainModel`, named by the edition its publisher
chose. It resolves the binding and reaches no database, and refuses an
empty edition as `Usage` with code `model-edition-empty`. A clone of a
selection is the same selection, and two selections prepared alike under
one edition are still two. `ServingModel<M>` holds selections of one kind of
model, so a publication from Typed to descriptor-only does not compile. A
process that will serve descriptors starts as `ServingModel<DomainModel>`,
from `typed.domain_model()` where it has structs, and reads through Wire. A
Typed edition can serve a struct the binary has that an earlier edition did
not register. Holding a `Database` gives no power to publish.

`serving_model.publish(candidate, &expected)` swaps in the candidate or
refuses and changes nothing. In order, it refuses a candidate prepared for
another backend than `expected` (`publication-backend-mismatch`, `Usage`),
one under which a table or sequence `expected` also places moves or an
allocator both declare changes its batch size, increment size or key range
(`publication-breaking-change-refused`, `Usage`, carrying each
[breaking change](../../../core/spec/m-database-binding.md#breaking-changes-between-two-resolved-bindings)),
and one whose `expected` is not the very selection held now, whatever its
edition (`publication-conflict`, `Conflict`). `current()` answers the
selection held, which the publisher expects after a stale refusal.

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
| `metamodel-invalid-index-identity` | The derive refuses an index name that is no field identifier, and the descriptor schema refuses it by the same pattern. |
| `metamodel-index-empty` | The derive refuses `attributes()` without a field, and the descriptor schema an index without one. |
| `relationship-join-target-invalid` | Resolution looks a join's target field up on the target entity the relationship names, so a field it finds belongs to that entity, and one it does not find is `metamodel-unresolved-attribute-reference`. |
| `concurrency-multiple-version-attributes` | The derive declares an explicit version only in its one `optimistic_locking(..)` header, and the descriptor schema refuses a second `optimisticLocking` attribute on an entity. |
| `value-object-empty` | The derive refuses a value object struct without fields, and the descriptor schema an occurrence without fields. |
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
assumes an abstract `Payment` root with an `amount` field, declared with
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
for payment in &tx.find(Payment::all()).await? {
    payment.amount;                            // a Node<Payment>
    match payment.variant() {                  // exhaustive
        PaymentVariant::CardPayment(card) => tx.amend(card.edit(|c| c.card_last_four.set("4242"))).await?,
        PaymentVariant::BankTransfer(transfer) => tx.delete(&transfer).await?,
    }
}
fn total<P: IsA<Payment>>(payments: &[Node<P>]) -> Decimal { .. }
```

- A generated `Deref` chain makes inherited fields read flat at any depth, on
  structs, on the field tokens of a query and on the draft of an edit.
- `IsA<Parent>` types narrowing, widening and generic bounds, and every
  subtype implements `AsRef<Ancestor>` for each ancestor, its parent's
  ancestors included, and for itself. Generic code bounds on these and never
  on `Deref`.
- Standalone entities and concrete subtypes implement `ConcreteEntity`,
  required by `insert`, `replace` and `if_version`. A subtype inherits its
  root's key type, key sequence and version. Roots and abstract subtypes
  implement `AbstractEntity`.
- Each abstract position's `variants(..)` generates a `{Name}Variant` enum
  with one variant per listed concrete struct, named after it and holding
  its `Node`. A model may register a subset. An abstract node reads its
  ancestor's fields, version and Wire form from the concrete object.
  Both that node and its variant can amend or delete the concrete row
  ([examples](../tests/api/db/tests/families.rs)).
- The derive [checks](rust.md#compile-time-refusals) variant membership
  and schema rules local to one entity. Cross-entity rules such as whether
  a concrete subtype declares a table are checked at model build.
- The model build refuses a subtype field named like an inherited one, so no
  field is hidden. A field whose Rust name repeats an inherited one under
  another `name` hides it from flat access only.
- Entities are data: a method an application writes on a parent struct is
  callable on a subtype and cannot be overridden.
- The parent is a public field, so the explicit path `card.payment.amount`
  stays available, and the field tokens name it alike:
  `CardPayment::FIELDS.payment.amount`. Struct literals and patterns spell the nesting, and two
  simultaneous mutable borrows, one of an inherited field and one of an own
  field, need the explicit path.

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

The struct holds no milestone: the handle reads its endpoints.
`price.tx_start()` and, on a bitemporal entity, `price.valid_start()` are
`Timestamp`s. `price.tx_end()` and `price.valid_end()` are `TemporalBound`s, an
instant or [temporal infinity](../../../core/spec/m-core.md#temporal-infinity).
`price.temporal_pin()` is where the read stood
([Queries and results](queries-and-results.md#temporal-selection)).

[Compile-time refusals](rust.md#compile-time-refusals) specify which
operations each temporality supports.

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

Conversions between field types and stored values go through the
corresponding Parallax value type. `Version` is neither a Neutral Type
nor a field type. See [public type promises](rust.md#what-every-public-type-promises)
for conversion failures and imports.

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
their field names, then each relationship its read included at the node's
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

`ModelSelection::wire_query` answers the canonical document of a Typed or
Wire query under the selection's model, database-free. Its answer is a
`WireQuery`, which serializes:

```rust
let selection = prepare_model(model(), binding(), "2025-07")?;
let query = selection.wire_query(Order::filter(|o| o.status.eq("open")))?;
let text = serde_json::to_string(&query)?;
```

- The document reads what the query reads. It keeps the predicate and the
  Sort Keys as authored, spells every name and literal canonically, states
  the `includes` as the maximal paths they denote, and names each Temporal
  Selection.
- A query the model refuses fails as its read would. One this binding does
  not execute yet still has a document.
- A query that names an entity no reference spells reads but has no document.
  An entity without a namespace that shares its name with another entity is
  one, whether as the target, a selected subtype or the declarer of a path's
  first field. The export fails with `reference-ambiguous-entity-name`.
- A `WireQuery` read from a document serializes as it was read. One built by
  name states defaults no document may omit, so it serializes only once
  `wire_query` has resolved it, and fails as the serializer's own error
  before that.
- An exact number is written as a number, so one that needs more digits than
  a 64-bit integer or a binary64 keeps, which only an unresolved document can
  hold, fails as the serializer's own error rather than rounding.

An integer literal within 64 bits reads exactly through any format. Any other
number reads as precisely as the format hands it over. `serde_json` with its
`arbitrary_precision` feature hands over the written digits when it reads
text, as `from_str` and axum's `Json` do, and the literal decodes once from
them. Through a `serde_json::Value` it hands over a binary64 wherever that
binary64 spells the written number. A format that hands over a binary64
alone, such as `serde_json` without that feature, gives the binary64 nearest the number: at
an integer field an integral binary64 of 2^53 or more is refused, since it
stands for several integers, and a `float32` field may round twice, once to
the binary64 and again from it. For authored Wire text, use a deserializer
that preserves the digits needed for [single rounding](../../../core/spec/m-wire.md),
such as `serde_json::from_str` with `arbitrary_precision`.
