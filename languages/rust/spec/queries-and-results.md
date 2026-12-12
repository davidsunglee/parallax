# Rust queries and results

Portable meaning belongs to [Object Query](../../../core/spec/m-object-query.md),
[Predicate](../../../core/spec/m-predicate.md),
[Temporal Read](../../../core/spec/m-temporal-read.md),
[Read Delivery](../../../core/spec/m-read-delivery.md), and
[Snapshot Publication](../../../core/spec/m-snapshot-read.md). This page owns
the Rust authoring, delivery and result choices those contracts leave open. Its
examples illustrate the spellings it fixes, over the entities
[Declarations](declarations.md) declares.

## Authoring

A query is built from closures over an entity's generated field tokens.
Building one performs no I/O.

```rust
let query = Customer::filter(|c| {
        c.email.ends_with(domain)
            .and(c.orders().any(|o| o.placed_at.ge(since).and(o.total.ge(minimum))))
    })
    .include(|c| c.orders())
    .order_by(|c| c.display_name.asc());

fn is_open(o: &OrderFields) -> Predicate<Order> {          // a reusable predicate
    o.status.eq("open").and(o.note.is_null())
}
let open = Order::filter(|o| is_open(o).and(o.total.ge(minimum)));

let everything = Order::all();                             // the unfiltered query
// c.orders().total.ge(minimum)     does not compile: a predicate crosses a to-many path in a quantifier
// o.status.ge(5)                   does not compile: the operand is no string
// o.total.is_null()                does not compile: `total` is not optional
```

Two types are generated per entity, and the others are generic and take
core's names:

| Type | What it is | Core's term |
|---|---|---|
| `OrderFields<S = Order>` | Generated. What every query closure receives: attributes as fields, relationships as methods | The entity's members |
| `OrderPaths<S = Order>` | Generated. The relationships alone, which a to-many token offers | The entity's relationships |
| `ToOne<S, T>`, `ToMany<S, T>` | What a relationship method returns, by its cardinality | Relationship |
| `Scope<'s, T>` | What a relationship's closure receives: `T`'s fields, building predicates of the scope `Bound<'s, T>` that closure binds | A bound scope |
| `Predicate<T>` | What a `filter` or quantifier closure returns | Predicate |
| `IncludePath<T>` | What an `include` closure returns | Include Path |
| `SortKey<T>` | What an `order_by` closure returns | Sort Key |
| `TypedQuery<T>` | What `Order::filter(..)` and `Order::all()` return | Object Query |

- Operators are methods on a field token: `eq`, `ne`, `lt`, `le`, `gt`, `ge`,
  `between(low, high)`, `is_in` and `not_in`, and `is_null` and `is_not_null`
  on optional members only. An operand is whatever the member's type accepts
  ([Rust binding](rust.md#what-every-public-type-promises)).
- A string member, optional or not, adds `like` and `not_like`, which take an
  SQL pattern, and `starts_with`, `ends_with` and `contains`, which take plain
  text. `.ignoring_case()` offers the same five, matching without regard to
  case: `c.email.ignoring_case().ends_with(domain)`.
- Predicates combine with `.and(..)` and `.or(..)` and negate with a trailing
  `.not()`. The operators `!`, `&` and `|` are not offered. A chain evaluates
  in the order it was written: `a.or(b).and(c)` requires `c` of either side.
  `Predicate::always()` and `Predicate::never()` are the constants.
- `.order_by(..)` returns one Sort Key or a tuple of them, most significant
  first: `.order_by(|o| (o.placed_at.desc(), o.id.asc()))`. A key sorts its
  nulls last unless `.nulls_first()` says otherwise. `.limit(n)` caps the
  roots. Each replaces what an earlier call set.
- Tokens are generic over the scope whose predicate they build, which
  defaults to their own entity, so `&OrderFields` names the queried scope's.
  A token reached through a relationship builds the scope's predicate along
  that path. A relationship's closure binds a scope of its own, distinct from
  every enclosing scope even where both reach one entity, so a token of
  another scope does not compile inside it.
- A helper used inside a relationship's closure is generic over the scope
  and called through a closure: `fn is_open<S>(o: &OrderFields<S>) ->
  Predicate<S>` serves `Order::filter(is_open)` and `c.orders().any(|o|
  is_open(o))` alike. A helper taking `&OrderFields` serves the queried scope
  alone.
- A to-one relationship method dereferences to the target's fields, so a
  dotted path reads them: `o.customer().name.eq("Ada")`. It tests presence
  with `exists()` and `not_exists()`, and with a closure over the target's
  fields with `exists_where(..)` and `not_exists_where(..)`: Rust has no
  overloading, so each form has a name. A dotted path is a filter's, and a
  Sort Key through a relationship is refused when the read is awaited, as
  `query-clause-invalid`.
- A to-many relationship method answers core's quantifiers `any`, `all` and
  `none`, each taking a closure over the target's fields, as
  `c.orders().any(|o| ..)`, and `is_empty()` and `not_empty()` test
  occupancy. It offers none of the target's attributes outside a quantifier,
  and dereferences to the target's relationships alone. An Include Path chains
  relationships and takes no quantifier. The quantifier `.all(..)` sits on a
  to-many path and takes a predicate; `Order::all()` is an associated function
  that takes none and starts the unfiltered query.
- `.include(..)` takes a closure over the same fields.

### Narrowing

Core's four consumers of a Subtype Selection have three Typed spellings, each
naming one subtype `T` bound by `IsA<P>`, where `P` is the entity the narrowed
position names, so a subtype outside the position does not compile. A query
narrowed to one subtype is a query of it: `CardPayment::all()`. A list of
subtypes is two calls joined with `.or(..)`, two `include_for` calls, or their
shared abstract subtype.

```rust
Payment::filter(|p| p.is_a_where::<CardPayment>(|c| c.card_last_four.eq("4242"))
    .or(p.is_a::<BankTransfer>()))
Owner::filter(|o| o.favorite().is_a::<Dog>())                  // the to-one target
Owner::filter(|o| o.pets().narrow::<Dog>().any(|d| d.bark.gt(3)))
Animal::all().include_for::<Dog>(|d| d.trainer())              // from the dogs alone
Owner::all().include(|o| o.pets().narrow::<Dog>().trainer())   // a view of the dogs
let dogs: NodeList<Dog> = owner.view(|o| o.pets().narrow::<Dog>())?;
```

- `is_a::<T>()` and `is_a_where::<T>(|t| ..)`, on the tokens of an
  inheritance family's member, are core's predicate `narrow`: a filter, which
  never changes the result's type. On a to-one target's tokens the test is
  path-targeted, so a missing target fails it. The closure binds a scope of its
  own, as a relationship's does.
- A family member's member tokens take a second parameter, the position they
  stand at: `AnimalFields<S = Animal, P = Animal>`. A subtype's tokens embed
  their parent's at the subtype's own position, so `d.animal` on `DogFields`
  is an `AnimalFields<S, Dog>`: it reaches every inherited member, and its
  `is_a` names `Dog` or one of its subtypes, never a sibling such as `Cat`.
- `.narrow::<T>()` on a relationship's token reaches the targets that are a `T`
  alone. A to-one's tokens past it read the narrowed target, and a to-many's
  quantifiers range over its `T`s alone, so a target that is no `T` is no
  counterexample to `.all(..)`. A predicate reads past a narrowed to-many only
  inside its quantifiers, as past any to-many.
- `.include_for::<T>(..)` takes a closure over `T`'s fields and is core's
  `appliesTo`: the path is followed from the roots that are a `T` alone, and a
  relationship only `T` declares is reachable from a query of its root. Another
  root's accessor answers `Err(Unloaded)` for it. A guard creates no view, so
  past the root a guarded path fills the position its unguarded spelling
  would. A relationship continuing it is loaded at the nodes the path
  reached and at no other: a node of the same object reached by an unguarded
  path from another root answers `Err(Unloaded)` for it, whatever the data,
  while a broad path continuing through it loads it everywhere.
- A narrowed navigation in an include is core's segment `narrowTo`. It fills a
  view of its own, which `node.view(..)` reads with the same path spelling, as
  a list for a to-many and an `Option` for a to-one, typed as `T`. A view is
  identified by the concretes it selects, so the broad relationship stays
  unloaded and its accessor answers `Err(Unloaded)`, as `view` does for a view
  the read did not include.

### Scope errors

Inside a relationship's closure, a token of another scope, or a helper
written for one scope, fails to compile with one of these errors:

| The compiler reports | Cause | Fix |
|---|---|---|
| `this predicate reads a token from another scope`, at an operator or relationship method of the token | A token of the queried scope, or of a scope reaching another entity, inside a relationship's closure: `c.orders().any(\|_\| c.name.eq(..))` | Read the closure's parameter, `c.orders().any(\|o\| o.status.eq(..))`, or move the test outside the closure. |
| `lifetime may not live long enough`, where the closure returns, naming the invariant `Bound<'_, T>` | A token of an enclosing relationship's closure inside a nested one: `r.reports().any(\|_\| r.id.eq(..))` | Read the nested closure's own parameter. Its suggestion to add `move` does not apply. |
| `mismatched types`, expected `&OrderFields` and found `&Scope<'_, Order>` | A helper taking `&OrderFields` called inside a relationship's closure | Make the helper generic over the scope, as `fn is_open<S>(o: &OrderFields<S>) -> Predicate<S>`. |
| `type mismatch in function arguments`, expected `&Scope<'_, Order>` | A helper passed by name to a relationship method: `c.orders().any(is_open)` | Call it through a closure: `c.orders().any(\|o\| is_open(o))`. |

## Delivery

A read is chosen first and runs at the `.await`. Every setting before the
`.await` belongs to a request not yet sent, and Rust has no keyword arguments,
so optional arguments are chained methods. A `find` or a `page` runs once, and
every failure arrives at that one `?`. A stream reads a page at a time, so
each `try_next().await?` can fail after earlier results were delivered
([Streamed delivery](../../../core/spec/m-read-delivery.md#streamed-delivery)).

```rust
let customers = db.find(query).await?;                                // Snapshot<Customer>: every result
let order = db.find(Order::filter(|o| o.id.eq(id))).one().await?;      // Node<Order>
let maybe = db.find(Order::filter(|o| o.id.eq(id))).optional().await?; // Option<Node<Order>>

let page = db.page(Order::all().order_by(|o| o.id.asc()), 25).offset(50).await?;   // SnapshotPage<Order>
let mut orders = db.stream(Order::filter(|o| o.status.eq("open"))).page_size(500);   // SnapshotStream<Order>
while let Some(order) = orders.try_next().await? { .. }
```

- **Cardinality is strict.** `.one()` fails with the kind `NoResult` when the
  query selects nothing, and `.one()` and `.optional()` fail with
  `TooManyResults` when it selects more than one, before fetching anything the
  query includes. Neither takes the first of several
  ([Execution](execution.md#errors)).
- **`.checked()`** hands back roots whose stored data is invalid as values in
  place of failing the read
  ([Invalid stored data](../../../core/spec/m-read-delivery.md#invalid-stored-data)).
  It is the last setting of a `find`, a `page` or a stream, and each root it
  delivers is a `Result<Node<T>, InvalidRoot>`, in result order. An
  `InvalidRoot` lists its issues: each a code, the entity it is reported at,
  and the rejected stored value, which only `rejected_value()` returns and
  which no printing of the issue or the root shows. Unchecked, a `find` or a
  `page` fails at its `?` with the kind `InvalidData` and the first invalid
  root's code once every root is read, and a stream fails at the invalid
  root after every root before it. The `InvalidRoot` converts into that
  error, so `root?` inside a loop over a checked result is the unchecked
  read's behavior.
- **`page(query, size)`** reads one page
  ([Paged delivery](../../../core/spec/m-read-delivery.md#paged-delivery));
  `.offset(n)` counts results, and a page starts at the first unless it is
  set. A page follows the query's Sort Keys, then its primary key ascending
  unless a Sort Key orders by it, and the query's `.limit(..)` caps every
  page. A page of size zero is refused when awaited, as
  `query-clause-invalid`. Inside `transact`, a page of an entity whose
  strategy under the transaction's concurrency preference is Locking locks
  the roots its statement selects, and none its offset skips
  ([Paged delivery](../../../core/spec/m-read-delivery.md#paged-delivery)).
- **`stream(query)`** delivers results page by page, `.page_size(n)` results
  to a page and 1024 unless it is set, in the order a page follows, the
  query's `.limit(..)` capping the whole stream. The stream implements
  `futures_core::Stream` and has a `try_next()` of its own, so a loop needs
  no import, no further crate and no pinning step. Opening a stream reaches
  no database: the first `try_next()` reads the first page, and refuses a
  page size of zero as `query-clause-invalid`. Each failure is reported
  once, after every result before it, and every call after it answers
  `None`. Two results at one position of that order fail the stream with
  the kind `InvalidData` and the code
  `snapshot-stream-continuation-order-not-total`, after the results before
  them.
  - A scope's `stream` owns a clone of the scope, so the stream can be
    returned, stored or moved into a task. Each page leases a connection and
    releases it before the page's first result is handed out.
  - A stream a transaction opened borrows that transaction's context, and
    flushes its buffered writes before each page. Inside `transact`, each
    page of a stream locks the roots it selects as a page does.

  [Execution](execution.md#dropping-and-deadlines) states what dropping a
  read's future or a stream's `try_next()` before it completes does.

## What a read returns

| Call | Returns | Holds |
|---|---|---|
| `find(q)` | `Snapshot<T>` | Every result. Iterates as `Node<T>`; `len()`, `first()`, `get(i)`, `edition()` |
| `find(q).one()` / `.optional()` | `Node<T>` / `Option<Node<T>>` | One result |
| A to-many accessor, or `many(name)` of a `Node<Wire>` | `NodeList<T>` | One node's targets. Iterates as `Node<T>`; `len()`, `first()`, `get(i)` |
| `page(q, n)` | `SnapshotPage<T>` | One page. Iterates as `Node<T>`; `len()`, `first()`, `get(i)`, `edition()`, `has_next()` |
| `stream(q)` | `SnapshotStream<T>` | Results, page by page |
| `find(q).checked()`, `page(q, n).checked()`, `stream(q).checked()` | `CheckedSnapshot<T>`, `CheckedSnapshotPage<T>`, `CheckedSnapshotStream<T>` | The same, each root a `Result<Node<T>, InvalidRoot>` |

A `Snapshot<T>` and a `SnapshotPage<T>` are frozen values and no database
snapshot. An empty `Snapshot<T>` still carries the edition it was read under.
A `SnapshotStream<T>` delivers such values and is not one consistent view
across its pages:
[Stability under concurrent writing](../../../core/spec/m-read-delivery.md#stability-under-concurrent-writing)
owns what a delivery promises.

`Node<T>` is a small handle into a snapshot, which tasks share, so an
entity's struct is `Send + Sync`. It dereferences to the application's
struct, and it carries what the struct does not hold: the relationships its
read loaded at the node's path, the version and the milestone's bounds. A
read publishes one store per snapshot, which every node and list of the
snapshot reaches, so a node, a list and an iterator outlive the
`Snapshot<T>` value. The store holds each fetched row once, except where
separate roots reached unequal observations of it, which core's
[Root View](../../../core/spec/m-snapshot-read.md#root-view) keeps apart. `Debug` prints a node's entity and
attributes, and none of the graph it reaches. `version()`, `edit(..)` and
`to_wire()` are methods of the handle, and relationship
accessors come from the entity's generated trait
([Declarations](declarations.md#relationships)). Core's
[Page](../../../core/spec/m-read-delivery.md#entity-state-and-the-page) is no
public type, so the word appears only in `page(..)`, the request `Page` it
returns, `page_size(..)` and `SnapshotPage<T>`.

## One helper for every reader

`ScopedDatabase`, `TxnContext` and `ReadOnlyTxnContext` implement `Readable`,
which carries `find`, `page` and `stream`. A read helper takes
`&impl Readable` and works on a scope and in either kind of transaction.

```rust
async fn open_orders(db: &impl Readable, customer: i64) -> Result<Snapshot<Order>, parallax::Error> {
    db.find(
        Order::filter(|o| o.customer_id.eq(customer).and(o.status.eq("open")))
            .order_by(|o| o.placed_at.desc()),
    )
    .await
}

let orders = open_orders(&db, customer).await?;                // through a scope
for order in &orders {                                         // Node<Order>
    total += order.total;                                      // reads the struct through the handle
}
db.read_only(async move |tx| open_orders(tx, customer).await).await?;   // in a transaction

let first_page = db.page(Order::all().order_by(|o| o.id.asc()), 25).await?;   // SnapshotPage<Order>
if first_page.has_next() { .. }

async fn export_open(db: &impl Readable) -> Result<(), parallax::Error> {
    let mut open = db.stream(Order::filter(|o| o.status.eq("open")));           // SnapshotStream<Order>; borrows a transaction's context
    while let Some(order) = open.try_next().await? { .. }                       // Node<Order>, a page at a time
    Ok(())
}
export_open(&db).await?;
db.read_only(async move |tx| export_open(tx).await).await?;

let wire = db.find(Wire::query("Order")).await?;               // Snapshot<Wire>, of Node<Wire>
```

## Temporal selection

A temporal read takes one method per axis, `valid_time(..)` and
`tx_time(..)`, and a selection value. The words are the query document's and
the grammar is Rust's.

```rust
Price::filter(|p| p.sku.eq(sku)).valid_time(AsOf(instant)).tx_time(AsOf(recorded_at));
Price::filter(|p| p.sku.eq(sku)).valid_time(start..end);              // end excluded
CreditLimit::filter(|l| l.customer_id.eq(id)).tx_time(History);
// .valid_time(AsOf(Latest))        does not compile: `Latest` is written alone
// .valid_time(start..=end)         does not compile: a range excludes its end
// db.find(Price::all())            does not compile: a bitemporal read selects Valid Time
```

| Rust | Canonical query | Note |
|---|---|---|
| `AsOf(t)` | `asOf(t)` | `t` is a finite instant |
| `Latest` | `asOf(Latest)` | Core's coordinate, written alone and normalized by the binding. It is the one spelling |
| `start..end` | `asOfRange(start, end)` | Start included, end excluded, both finite. `start..=end`, `start..`, `..end` and `..` do not compile; a start not before its end is refused at run time |
| `History` | `history` | |

[Selections](../../../core/spec/m-temporal-read.md#selections) owns what each
selects, and [Latest and Now](../../../core/spec/m-temporal-read.md#latest-and-now)
what an omitted axis selects.

Core's Pin, where a read stood, and Edge, where a node's own milestone starts,
are `TemporalPin` and `TemporalEdge` in Rust. They form one family with
`TemporalBound`, and neither is `std::pin::Pin`.

## Wire

Wire uses the same verbs, with the representation in the type: a Wire query
passed to `find`, `page` or `stream` returns `Snapshot<Wire>`,
`SnapshotPage<Wire>` or `SnapshotStream<Wire>`, whose elements are
`Node<Wire>`. A Wire query has no generated type to start from, so it starts
from the entity's name, `Wire::query("Order")`, and names a member as a
string, `Wire::query("Order").eq("id", 42_i64)`. `TypedQuery<T>` and
`WireQuery` are the two forms of the trait `parallax::Query`, which every read
takes. A query document's `includes` plan what a Typed query's `.include(..)`
plans. A Typed node projects to its Wire value with `to_wire()`
([Declarations](declarations.md#json)), which a `WireObject` holds: `get`
reads an attribute, and `member` and `iter` also reach the included
relationships, as `WireMember::Value`, `Object` or `List`. The Wire value of
an inheritance family's concrete entity also holds `_type`, its canonical
entity name, after its attributes
([Inheritance](../../../core/spec/m-inheritance.md#materialized-field-keys)).
A `Node<Wire>` reaches an included relationship by its name, as a Typed
node's generated accessor does: `node.one("customer")` answers an
`Option<Node<Wire>>` and `node.many("items")` a `NodeList<Wire>`. Each
answers for what the node's read included at the path that reached the node,
and returns `Err(Unloaded)` naming the relationship where the read included
no relationship of that name and cardinality there.
