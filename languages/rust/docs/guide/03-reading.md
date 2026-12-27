# Reading

The shop has data in it. This chapter gets it out: some rows, one row, rows with their
related objects, and results too large to hold at once.

## Filter, sort and limit

<!-- example: reading-find -->
```rust
use parallax::prelude::*;
use parallax::{ScopedDatabase, Snapshot};
use rust_decimal::Decimal;

use crate::shop::Order;

async fn open_orders(
    db: &ScopedDatabase,
    minimum: Decimal,
) -> Result<Snapshot<Order>, parallax::Error> {
    let query = Order::filter(|o| o.status.eq("open").and(o.total.ge(minimum)))
        .order_by(|o| o.placed_at.desc())
        .limit(20);
    db.find(query).await
}
```
<!-- /example -->

The closures receive a token for each field. A token has the comparisons that suit the
field's type, and conditions join with `.and(..)` and `.or(..)`. A comparison with the
wrong type does not compile.

Building the query does nothing. `db.find(query)` runs it when awaited, and answers a
`Snapshot`, which holds every result. Go through it with `for order in &orders` or
`orders.iter()`. Each item is a `Node<Order>`, a handle on one order as the read found
it. Use the fields of your struct on it directly, as in `order.total`. It never changes.
To see newer data, read again.

## Expect one row

<!-- example: reading-one -->
```rust
use parallax::prelude::*;
use parallax::{Node, ScopedDatabase};

use crate::shop::Customer;

async fn customer(db: &ScopedDatabase, id: i64) -> Result<Node<Customer>, parallax::Error> {
    db.find(Customer::filter(|c| c.id.eq(id))).one().await
}

async fn customer_with_email(
    db: &ScopedDatabase,
    email: &str,
) -> Result<Option<Node<Customer>>, parallax::Error> {
    let query = Customer::filter(|c| c.email.eq(email));
    db.find(query).optional().await
}
```
<!-- /example -->

`.one()` fails with the kind `NoResult` where nothing matches. `.optional()` answers
`None` there. Both fail with `TooManyResults` where more than one row matches, so use
them with a condition that at most one row can meet.

## Filter through related data

A condition can follow a value object or a relationship:

<!-- example: reading-paths -->
```rust
use parallax::prelude::*;
use parallax::{ScopedDatabase, Snapshot};

use crate::shop::{Customer, Order};

async fn buyers_in(
    db: &ScopedDatabase,
    city: &str,
    product: &str,
) -> Result<Snapshot<Customer>, parallax::Error> {
    let query = Customer::filter(|c| {
        c.address
            .city
            .eq(city)
            .and(c.orders().any(|o| o.lines().any(|l| l.product.eq(product))))
    });
    db.find(query).await
}

async fn orders_of(
    db: &ScopedDatabase,
    customer: &str,
) -> Result<Snapshot<Order>, parallax::Error> {
    db.find(Order::filter(|o| o.customer().name.eq(customer)))
        .await
}
```
<!-- /example -->

A path to one thing is written with dots, as in `c.address.city` and
`o.customer().name`. A customer has many orders, so you say how many of them must match:
`.any(..)`, `.all(..)` or `.none(..)`. The inner closure receives the fields of one
order.

A comparison with a null is neither true nor false, so by itself it selects nothing. That is
why `c.address.city.ne("London")` leaves out customers without an address. Add
`.or(c.address.not_exists())` to keep them.

## Share conditions and reads

A condition used twice can be a function, and so can a whole read:

<!-- example: reading-shared -->
```rust
use parallax::prelude::*;
use parallax::{Predicate, Snapshot};

use crate::shop::{Customer, Order, OrderFields};

fn is_open<S>(o: &OrderFields<S>) -> Predicate<S> {
    o.status.eq("open")
}

async fn all_open_orders(db: &impl Readable) -> Result<Snapshot<Order>, parallax::Error> {
    db.find(Order::filter(is_open).order_by(|o| o.id.asc()))
        .await
}

async fn waiting_customers(db: &impl Readable) -> Result<Snapshot<Customer>, parallax::Error> {
    let query = Customer::filter(|c| c.orders().any(|o| is_open(o)));
    db.find(query.order_by(|c| c.id.asc())).await
}
```
<!-- /example -->

`OrderFields` is the type of the `o` in the closures, made by the derive beside `Order`.
The `S` lets one function serve a query of orders and the inside of a relationship. Pass
it to `Order::filter` by name. Inside `.any(..)` call it through a closure, as here,
because the name alone does not compile there.

`Readable` is what can read: a `ScopedDatabase`, and the context of a
[transaction](05-transactions.md). A function that takes `&impl Readable` works with all
of them.

## Load related objects

A read does not load relationships unless you ask. `.include(..)` names the ones you want:

<!-- example: reading-graph -->
```rust
use parallax::ScopedDatabase;
use parallax::prelude::*;

use crate::shop::{Customer, CustomerRelationships, OrderRelationships};

async fn bought(db: &ScopedDatabase, customer: i64) -> Result<Vec<String>, parallax::Error> {
    let query = Customer::filter(|c| c.id.eq(customer)).include(|c| c.orders().lines());
    let customer = db.find(query).one().await?;
    let mut bought = Vec::new();
    for order in customer.orders()? {
        for line in order.lines()? {
            bought.push(format!("{} {}", line.quantity, line.product));
        }
    }
    Ok(bought)
}
```
<!-- /example -->

`c.orders().lines()` loads the customer's orders and the lines of each. The two traits
imported at the top give a node its `orders()` and `lines()`. Neither method goes to the
database. To include one relationship alone you can name its method: `OrderFields::lines`
means the same as `|o| o.lines()`.

**An accessor fails where the read did not include its relationship.** The error is
`Unloaded`, and `?` turns it into a `parallax::Error` of the kind `Usage`. Parallax does not
load it for you at that point, so a loop cannot hide a query for each item. The fix is an
`.include(..)`. An included relationship may well have nothing in it. That is no error, and
`orders()` then gives an empty list.

## Tell the kinds apart

A query of `Payment` finds card payments and transfers alike. `variant()` says which one
each is:

<!-- example: reading-variants -->
```rust
use parallax::ScopedDatabase;
use parallax::prelude::*;

use crate::shop::{Payment, PaymentVariant};

async fn payments(db: &ScopedDatabase) -> Result<Vec<String>, parallax::Error> {
    let payments = db.find(Payment::all().order_by(|p| p.id.asc())).await?;
    let described = payments.iter().map(|payment| match payment.variant() {
        PaymentVariant::CardPayment(card) => {
            format!("{} by card {}", card.amount, card.last_four)
        }
        PaymentVariant::BankTransfer(transfer) => {
            format!("{} by transfer {}", transfer.amount, transfer.reference)
        }
    });
    Ok(described.collect())
}
```
<!-- /example -->

The `match` covers the structs that `variants(..)` lists. If you add a kind of payment
there, this `match` does not compile until it handles the new one. To read one kind alone,
query it: `CardPayment::all()`.

## Read a page

<!-- example: reading-page -->
```rust
use parallax::ScopedDatabase;
use parallax::prelude::*;

use crate::shop::Customer;

async fn customer_names(
    db: &ScopedDatabase,
    page: usize,
) -> Result<(Vec<String>, bool), parallax::Error> {
    let size = 2;
    let query = Customer::all().order_by(|c| c.name.asc());
    let customers = db.page(query, size).offset(page * size).await?;
    let names = customers.iter().map(|c| c.name.clone()).collect();
    Ok((names, customers.has_next()))
}
```
<!-- /example -->

`has_next()` says whether anything follows, without counting the rows. Customers with the
same name come in the order of their keys. Each page is a read of its own. A customer added
or removed in between moves the others, and a row can then appear on two pages, or on none.

## Read a large result

`find` holds its whole result in memory. A stream does not:

<!-- example: reading-stream -->
```rust
use parallax::ScopedDatabase;
use parallax::prelude::*;
use rust_decimal::Decimal;

use crate::shop::Order;

async fn total_sold(db: &ScopedDatabase) -> Result<Decimal, parallax::Error> {
    let mut orders = db.stream(Order::all()).page_size(500);
    let mut total = Decimal::ZERO;
    while let Some(order) = orders.try_next().await? {
        total += order.total;
    }
    Ok(total)
}
```
<!-- /example -->

It reads 500 orders at a time and hands them out one by one. Without `page_size` it reads
1024 at a time. `try_next()` answers `None` at the end. Two things differ from a
`find`:

- A stream can fail halfway, when you have already used some of the results.
- Its pages are separate reads, so the data can change between them.

If the total has to be right for one moment, call `stream` in a
[read-only transaction](05-transactions.md#read-without-writing) at `RepeatableRead`. In
PostgreSQL every page of it then reads the same snapshot.

## Read a price at a time

Prices have two times, so a read says which it wants:

<!-- example: reading-prices -->
```rust
use parallax::prelude::*;
use parallax::{AsOf, ScopedDatabase, Timestamp};
use rust_decimal::Decimal;

use crate::shop::Price;

async fn price_on(
    db: &ScopedDatabase,
    sku: &str,
    day: Timestamp,
) -> Result<Decimal, parallax::Error> {
    let query = Price::filter(|p| p.sku.eq(sku)).valid_time(AsOf(day));
    Ok(db.find(query).one().await?.amount)
}

async fn price_as_known(
    db: &ScopedDatabase,
    sku: &str,
    day: Timestamp,
    known: Timestamp,
) -> Result<Decimal, parallax::Error> {
    let query = Price::filter(|p| p.sku.eq(sku))
        .valid_time(AsOf(day))
        .tx_time(AsOf(known));
    Ok(db.find(query).one().await?.amount)
}
```
<!-- /example -->

A query of prices has to say which valid time it reads. Without that it does not compile
when you pass it to `find`. Both functions say it with `valid_time`. `price_on` says nothing
else, so it gets what the shop knows now. `price_as_known` also goes back to what the shop
knew at another time, with `tx_time`. For the notebook of the tables script, the functions
answer:

| The price for | As known on | Answer |
|---|---|---|
| 1 March 2026 | today | 10.00 |
| 1 May 2026 | today | 12.50 |
| 1 May 2026 | 10 January 2026 | 10.00 |

A query can also ask for the prices of a span, with `.valid_time(start..end)`, or for the
full valid-time history as known today, with `.valid_time(History)`. To read again where an
earlier result stood, use `at_pin`. [Temporal selection](../../spec/queries-and-results.md#temporal-selection) has the
rules.

## Answer with JSON

The nodes themselves do not serialize. Ask for their **Wire** value, which does:

<!-- example: reading-json -->
```rust
use std::error::Error;

use parallax::ScopedDatabase;
use parallax::prelude::*;

use crate::shop::{Order, OrderFields};

async fn order_json(db: &ScopedDatabase, id: i64) -> Result<String, Box<dyn Error>> {
    let query = Order::filter(|o| o.id.eq(id)).include(OrderFields::lines);
    let order = db.find(query).one().await?;
    Ok(serde_json::to_string_pretty(&order.to_wire())?)
}
```
<!-- /example -->

It has the fields and what the read included. The names here are in camel case, and a
decimal is a string, so that no digit is lost:

```json
{
  "id": 3,
  "customerId": 2,
  "status": "open",
  "total": "80.00",
  "placedAt": "2026-03-05T11:15:00.000000Z",
  "note": "gift",
  "version": 1,
  "lines": [
    { "id": 30, "orderId": 3, "lineNo": 1, "product": "lamp", "quantity": 1 }
  ]
}
```

## Name the entity at run time

Everything so far is the **Typed** form of the API: your structs name the entities. The
**Wire** form names them with strings, for code that learns at run time what to read:

<!-- example: reading-wire -->
```rust
use parallax::prelude::*;
use parallax::{ScopedDatabase, Value, Wire};

async fn field_of(
    db: &ScopedDatabase,
    entity: &str,
    id: i64,
    field: &str,
) -> Result<Option<Value>, parallax::Error> {
    let object = db.find(Wire::query(entity).eq("id", id)).one().await?;
    Ok(object.to_wire().get(field).cloned())
}
```
<!-- /example -->

The same verbs take both forms: `find`, `page` and `stream`. The compiler cannot check a
string, so a wrong name in the query fails when the read runs. A value has to have the type
of its field as well, and `id` is an `i64` here. **A wrong name given to `get` does not
fail.** The read is over by then, and `get` answers `None`, as it does for a value object.
Prefer Typed queries where you know the entity.

A Wire query can also come from a document. This lets a client send a query, or a job
store one:

<!-- example: reading-documents -->
```rust
use std::error::Error;

use parallax::prelude::*;
use parallax::{ScopedDatabase, WireObject, WireQuery, prepare_model};
use parallax_postgres::PostgresBinding;

use crate::shop::Order;

async fn search(db: &ScopedDatabase, document: &str) -> Result<String, Box<dyn Error>> {
    let query: WireQuery = serde_json::from_str(document)?;
    let found = db.find(query).await?;
    let found: Vec<WireObject> = found.iter().map(|node| node.to_wire()).collect();
    Ok(serde_json::to_string(&found)?)
}

fn open_orders_document() -> Result<String, Box<dyn Error>> {
    let binding = PostgresBinding::default().default_schema("shop");
    let selection = prepare_model(crate::shop::model()?, binding, "2026-03")?;
    let query = selection.wire_query(Order::filter(|o| o.status.eq("open")))?;
    Ok(serde_json::to_string_pretty(&query)?)
}
```
<!-- /example -->

The document that `open_orders_document` makes is:

```json
{
  "target": "Order",
  "predicate": { "eq": { "path": "Order.status", "value": "open" } }
}
```

`prepare_model` joins the model with the place of its tables under an edition, a name you
choose for that pair. It needs no database.

**A query document can ask for any entity in the model.** Parallax checks that the query
is valid, not that the sender may see the answer. Run a document from outside as a
principal whose database role allows only what the sender may read, as [Execution
authority](06-execution-authority.md) shows.

Next: [Writing](04-writing.md).
