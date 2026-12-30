# Transactions

[Writing](04-writing.md) used a transaction for each task. This chapter shows how to roll
one back, share it between functions, set its options, and live with other transactions.

## Roll back on your own error

The closure may return an error type of yours. Then a rule of the shop can stop the work:

<!-- example: transactions-decision -->
```rust
use parallax::prelude::*;
use parallax::{ScopedDatabase, TransactionError};
use rust_decimal::Decimal;

use crate::shop::Order;

#[derive(Debug)]
enum ApprovalError {
    Parallax(parallax::Error),
    OverLimit { total: Decimal },
}

impl From<parallax::Error> for ApprovalError {
    fn from(error: parallax::Error) -> Self {
        Self::Parallax(error)
    }
}

impl TransactionError for ApprovalError {
    fn parallax_error(&self) -> Option<&parallax::Error> {
        match self {
            Self::Parallax(error) => Some(error),
            Self::OverLimit { .. } => None,
        }
    }
}

async fn approve_within(
    db: &ScopedDatabase,
    id: i64,
    limit: Decimal,
) -> Result<(), ApprovalError> {
    db.transact(async move |tx| {
        let order = tx.find(Order::filter(|o| o.id.eq(id))).one().await?;
        tx.amend(order.edit(|o| o.status.set("approved"))).await?;
        if order.total > limit {
            return Err(ApprovalError::OverLimit { total: order.total });
        }
        Ok(())
    })
    .await
}
```
<!-- /example -->

The order is approved, found to be over the limit, and the transaction rolls back. The
order stays open. The caller gets the same `OverLimit` that the closure returned.

Your type needs two things. `From<parallax::Error>` makes `?` work. `TransactionError`
tells Parallax which of your errors carry a failure of its own. Return `Some` for those,
so that Parallax can see a conflict and run the closure again. Return `None` for a
decision of yours, which running again would not change.

## Join a transaction

A function joins a transaction by taking its context:

<!-- example: transactions-join -->
```rust
use parallax::prelude::*;
use parallax::{ScopedDatabase, TransactionContext};

use crate::shop::{Order, OrderLine};

async fn set_status(
    tx: &TransactionContext,
    id: i64,
    status: &str,
) -> Result<(), parallax::Error> {
    let order = tx.find(Order::filter(|o| o.id.eq(id))).one().await?;
    tx.amend(order.edit(|o| o.status.set(status))).await
}

async fn merge(db: &ScopedDatabase, from: i64, into: i64) -> Result<usize, parallax::Error> {
    db.transact(async move |tx| {
        for line in &tx.find(OrderLine::filter(|l| l.order_id.eq(from))).await? {
            tx.amend(line.edit(|l| l.order_id.set(into))).await?;
        }
        set_status(tx, from, "merged").await?;
        let lines = tx.find(OrderLine::filter(|l| l.order_id.eq(into)));
        Ok(lines.await?.len())
    })
    .await
}
```
<!-- /example -->

`set_status` works in whatever transaction its caller has. If it fails, `merge` fails
with it, and the lines go back too.

The last read in `merge` counts the lines that were just moved. Parallax holds writes back
and sends them together. It sends them before the transaction reads again, so this read sees
the moved lines. What is still held back is sent just before the commit. A write that the
database refuses can therefore fail at a later read, or at the end.

Do not call `db.transact(..)` inside a transaction. It would be a second one, and is
refused with the code `transaction-nested`. Pass `tx` on instead.

## Set options

An option is set on the scope. That gives a new scope and leaves the old one as it was:

<!-- example: transactions-options -->
```rust
use parallax::prelude::*;
use parallax::{Concurrency, IsolationLevel, ScopedDatabase};
use rust_decimal::Decimal;

use crate::shop::{Order, Payment};

async fn owed(db: &ScopedDatabase) -> Result<Decimal, parallax::Error> {
    db.with_isolation(IsolationLevel::RepeatableRead)
        .read_only(async |tx| {
            let orders = tx.find(Order::all()).await?;
            let payments = tx.find(Payment::all()).await?;
            let ordered: Decimal = orders.iter().map(|order| order.total).sum();
            let paid: Decimal = payments.iter().map(|payment| payment.amount).sum();
            Ok(ordered - paid)
        })
        .await
}

async fn close_open_orders(db: &ScopedDatabase) -> Result<(), parallax::Error> {
    db.with_concurrency_preference(Concurrency::Locking)
        .transact(async |tx| {
            for order in &tx.find(Order::filter(|o| o.status.eq("open"))).await? {
                tx.amend(order.edit(|o| o.status.set("closed"))).await?;
            }
            Ok(())
        })
        .await
}
```
<!-- /example -->

### Read without writing

`read_only` runs a transaction that cannot write. Its context has no `insert` or
`amend`, so an attempt does not compile. Use it where several reads must agree.

Set the **isolation level** as well. At `ReadCommitted`, the default, each statement sees
what is committed when it starts, so a payment can arrive between the two reads of `owed`.
At `RepeatableRead` both see the same moment. `Serializable` is the strictest: PostgreSQL
makes such transactions behave as if they ran one after the other, or fails one of them.

### Choose how to meet others

Two transactions may read one order and both change it. The second must not silently undo
the first. There are two ways to prevent that:

- `Concurrency::Optimistic`, the default, reads an entity with a version without locking
  it. The write checks that the row still has the version that was read. If it does not,
  that is a conflict.
- `Concurrency::Locking` locks each row as it is read. Others can still read the row, but
  wait to change it until this transaction ends. That also protects rows it reads and does
  not write, so use it where a decision rests on such rows. Two locking transactions that
  change one row can block each other. PostgreSQL then fails one of them, and Parallax
  can run that one again.

An entity with neither a version nor `temporality`, such as `OrderLine`, has nothing to
check. A transaction that can write locks its rows as it reads them, whichever of the two
you choose.

## Expect the closure to run again

Such a conflict usually passes when the work is done again. Parallax can do that for you:

<!-- example: transactions-retry -->
```rust
use parallax::prelude::*;
use parallax::{RetryPolicy, ScopedDatabase};
use rust_decimal::Decimal;

use crate::shop::Order;

async fn add_postage(
    db: &ScopedDatabase,
    id: i64,
    postage: Decimal,
) -> Result<Decimal, parallax::Error> {
    db.with_retry_policy(RetryPolicy::new(3))
        .transact(async move |tx| {
            let order = tx.find(Order::filter(|o| o.id.eq(id))).one().await?;
            let total = order.total + postage;
            tx.amend(order.edit(|o| o.total.set(total))).await?;
            Ok(total)
        })
        .await
}
```
<!-- /example -->

Suppose another transaction changes the total of the order after this one read it. The
write finds a newer version. Parallax rolls back, waits a moment and calls the closure
again. It reads the new total and adds the postage to that, so neither change is lost.

This works because the total is computed from what the closure read. Keep to these rules:

- Read inside the closure whatever the decision depends on.
- Have no effect in it that a rollback does not undo. Send the mail after `transact` has
  returned.
- Pass a Parallax error on, as `?` does. If you return an error of your own that hides it,
  Parallax does not run the closure again.
- Return `Err` when the whole transaction has to be abandoned. A write can be refused as you
  call it, for example because a total is too large. If you catch that error and return
  `Ok`, the other writes can still be saved.
  [Abort](../../../../core/spec/m-unit-work.md#abort) has the exact rules.

Not every failure is worth another try. Parallax tries again when someone else changed the
order first, for example, or after a deadlock. It does not after a broken unique index, or
when a stated version is out of date. You get that failure at once. [Automatic
retry](../../../../core/spec/m-auto-retry.md) has the exact rules.

Parallax runs the closure again up to 10 times. `RetryPolicy::new(3)` makes that 3, and
`RetryPolicy::new(0)` turns it off. If the last try fails too, you get its failure.

## Set a deadline

Parallax has no timeout for a transaction. Use tokio's, with its `time` feature:
`tokio::time::timeout(limit, db.transact(..)).await`. When the time is up, the transaction
is dropped, and a statement that is running is cancelled.

**After a timeout you do not know whether the work was saved.** A commit that was already on
its way still finishes in the background, and nobody tells you how it ended. The same is
true if the connection breaks during the commit. Reading the data once does not settle it,
because the commit can land just after your read. So do not simply call `add_postage`
again: the order could be charged twice.

Make the work safe to repeat instead. Choose a key for the request before the first try. In
the same transaction as the change, insert a row with that key into a table where it is
unique. If the first try was saved, the second one fails on the key and changes nothing.
[Errors](07-errors.md#recognize-a-broken-rule) shows how to recognize that failure.
[Dropping and deadlines](../../spec/execution.md#dropping-and-deadlines) has the details.

Next: [Execution authority](06-execution-authority.md).
