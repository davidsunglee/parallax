# Writing

Every write happens in a **transaction**, which takes effect as a whole or not at all.
`db.transact(..)` runs a closure in one. The closure gets `tx`, the context of the
transaction. It reads as `db` does, and it also writes.

To abandon the work, return `Err` from the closure. The transaction rolls back, and what it
wrote is gone. If the closure returns `Ok`, Parallax sends the writes it still holds and
commits, and that can fail too. **The work is saved when `transact` itself returns `Ok`.**

## Insert and delete

<!-- example: writing-insert -->
```rust
use parallax::prelude::*;
use parallax::{ScopedDatabase, Timestamp};
use rust_decimal::Decimal;

use crate::shop::{Order, OrderLine};

async fn place_order(
    db: &ScopedDatabase,
    customer_id: i64,
    total: Decimal,
) -> Result<i64, parallax::Error> {
    db.transact(async move |tx| {
        let id = tx.next_key::<Order>().await?;
        let order = Order {
            id,
            customer_id,
            status: "open".to_owned(),
            total,
            placed_at: Timestamp::now(),
            note: None,
        };
        tx.insert(order).await?;
        Ok(id)
    })
    .await
}

async fn remove_line(db: &ScopedDatabase, id: i64) -> Result<(), parallax::Error> {
    db.transact(async move |tx| {
        let line = tx.find(OrderLine::filter(|l| l.id.eq(id))).one().await?;
        tx.delete(&line).await
    })
    .await
}
```
<!-- /example -->

`tx.next_key::<Order>()` takes a new key from the order's sequence. The other entities of
the shop have no sequence, so choose their keys yourself. `insert` takes a plain struct. The
version is not part of it, and Parallax starts it at 1.

`tx.insert(..)` answers a handle on the new object. It can be edited like one that was
read, without reading it back.

`delete` takes the node to delete, so `remove_line` reads it first. Parallax deletes that
row alone. If you delete an order of the shop, its lines and payments stay unless you delete
them too.

**The closure can run more than once.** After some conflicts with another transaction,
Parallax rolls back and calls it again. That is why `place_order` makes its struct inside
the closure, and why a closure must not send mail or call another service.
[Transactions](05-transactions.md#expect-the-closure-to-run-again) says more.

## Change what you read

You never change a node. You **edit** it, which makes a new value, and then write that:

<!-- example: writing-edit -->
```rust
use parallax::ScopedDatabase;
use parallax::prelude::*;

use crate::shop::{Order, OrderFields, OrderRelationships};

async fn approve(db: &ScopedDatabase, id: i64) -> Result<String, parallax::Error> {
    db.transact(async move |tx| {
        let query = Order::filter(|o| o.id.eq(id)).include(OrderFields::customer);
        let order = tx.find(query).one().await?;

        let approved = order.edit(|o| o.status.set("approved"));
        let status = &approved.value()?.status;
        let customer = approved.source().customer()?;
        let customer = customer.map_or("nobody".to_owned(), |c| c.name.clone());
        let message = format!("the order of {customer} is {status}");

        tx.amend(approved).await?;
        Ok(message)
    })
    .await
}
```
<!-- /example -->

There are two objects here:

- `order` is what the read found. It stays as it was.
- `approved` is the edit. It has not been written yet.

Read the new state with `approved.value()?`, which answers the struct with the change in it.
The `?` is there because an edit can be invalid. A total of a billion does not fit
`numeric(10, 2)`, for example, and `value()` fails with the code `field-value-unstorable`.
There is no `approved.status`, so that you do not forget the check.

An edit has no relationships, because they belong to what was read. `approved.source()` is
the original node, and `source().customer()?` is the customer that the read included.

`tx.amend(approved)` writes the fields you set and leaves the others alone. Set an
optional field to null with `o.note.set(None)`.

**Read what you change in the same transaction.** The read is the evidence that the write
starts from the latest state. A node from `db.find(..)`, or from another transaction, is
refused with the code `write-evidence-unavailable`.

## Replace a whole object

`amend` keeps what you do not mention. `replace` takes the edit as the new state:

<!-- example: writing-replace -->
```rust
use parallax::ScopedDatabase;
use parallax::prelude::*;

use crate::shop::Customer;

async fn anonymize(db: &ScopedDatabase, id: i64) -> Result<(), parallax::Error> {
    db.transact(async move |tx| {
        let customer = tx.find(Customer::filter(|c| c.id.eq(id))).one().await?;
        tx.replace(customer.edit(|c| c.name.set("removed"))).await
    })
    .await
}
```
<!-- /example -->

The edit sets only the name, so the email and the address become null. The name is required,
so an edit without it would be refused with the code `write-required-attribute-missing`. Use
`replace` where the new state is complete, and what is missing should go.

## Refuse an outdated change

Between showing a form and saving it, someone else may change the order. The transaction
that saves the form cannot tell, because its own read finds the newer order. So
send the version along with the form, and state it when you save:

<!-- example: writing-version -->
```rust
use parallax::prelude::*;
use parallax::{ScopedDatabase, Version};

use crate::shop::Order;

async fn order_form(
    db: &ScopedDatabase,
    id: i64,
) -> Result<(String, Version), parallax::Error> {
    let order = db.find(Order::filter(|o| o.id.eq(id))).one().await?;
    Ok((order.status.clone(), order.version()))
}

async fn save_status(
    db: &ScopedDatabase,
    id: i64,
    seen: Version,
    status: &str,
) -> Result<(), parallax::Error> {
    db.transact(async |tx| {
        let edit = Order::if_version(id, seen).edit(|o| o.status.set(status));
        tx.amend(edit).await
    })
    .await
}
```
<!-- /example -->

`Order::if_version(id, seen)` stands for the order as long as it still has that version. You
do not have to read it first. If the order has changed, or is gone, the write is refused
with the kind `Precondition`, and Parallax does not try again: the user has to look at the
new state and decide. The refusal can come at the end of the transaction, after `amend` has
returned, so handle it where you handle the result of `transact`.

A `Version` prints and parses as text, so it can travel in a URL or a hidden field. With
the `serde` feature it also serializes.

## Write a price for a time

A write of a price says when the price applies:

<!-- example: writing-prices -->
```rust
use parallax::prelude::*;
use parallax::{AsOf, ScopedDatabase, Timestamp};
use rust_decimal::Decimal;

use crate::shop::Price;

async fn launch(
    db: &ScopedDatabase,
    sku: &str,
    amount: Decimal,
    from: Timestamp,
) -> Result<(), parallax::Error> {
    db.transact(async |tx| {
        let price = Price {
            sku: sku.to_owned(),
            amount,
        };
        tx.insert(price).valid_from(from).await?;
        Ok(())
    })
    .await
}

async fn discount(
    db: &ScopedDatabase,
    sku: &str,
    amount: Decimal,
    from: Timestamp,
    until: Timestamp,
) -> Result<(), parallax::Error> {
    db.transact(async |tx| {
        let query = Price::filter(|p| p.sku.eq(sku)).valid_time(AsOf(from));
        let price = tx.find(query).one().await?;
        tx.amend(price.edit(|p| p.amount.set(amount)))
            .until(until)
            .await
    })
    .await
}
```
<!-- /example -->

`launch` inserts a price that holds from a day on. `discount` changes it for a while. It
reads the price as of the first day of the discount, and that day is where the change
starts. `.until(until)` is where it ends, and the old price holds again from then on.
Without it the change has no end.

Take ink launched at 9.00 on 1 June, with a discount to 7.00 for July. The shop then has
three prices: 9.00 for June, 7.00 for July, and 9.00 from August.

To end a price, use `tx.terminate(&price)`. A temporal entity has no `delete`, because the
history stays. [Valid Time](../../spec/execution.md#valid-time) has the details.

## Write from JSON

A change can be a document too. The Wire form takes its fields by name:

<!-- example: writing-wire -->
```rust
use std::error::Error;

use parallax::{ScopedDatabase, Version, Wire, WireInputs, WireObject};

async fn add_order(db: &ScopedDatabase, document: &str) -> Result<WireObject, Box<dyn Error>> {
    let fields: WireInputs = serde_json::from_str(document)?;
    let row = Wire::object("Order").set_all(fields);
    let order = db
        .transact(async |tx| Ok::<_, parallax::Error>(tx.insert(row.clone()).await?.to_wire()))
        .await?;
    Ok(order)
}

async fn change_order(
    db: &ScopedDatabase,
    id: i64,
    seen: Version,
    document: &str,
) -> Result<(), Box<dyn Error>> {
    let fields: WireInputs = serde_json::from_str(document)?;
    db.transact(async |tx| {
        let order = Wire::if_version("Order", id, seen);
        tx.amend(order.edit(|o| o.set_all(fields.clone()))).await
    })
    .await?;
    Ok(())
}
```
<!-- /example -->

The first function takes a document such as:

```json
{
  "customerId": 3,
  "status": "open",
  "total": "9.00",
  "placedAt": "2026-03-09T08:00:00.000000Z"
}
```

It leaves out the `id`, and a Wire insert then takes a new key from the sequence. The answer
is the new order, with its key.

The second function changes only the fields its document names, and states a version as
before. A field the entity does not have is refused, and so is a value of the wrong type.

**The document decides which fields it sets.** Check the names first if the sender may
change only some of them. [Wire writes](../../spec/execution.md#wire) describes the
refusals.

Next: [Transactions](05-transactions.md).
