# Errors

Reads and writes fail with a `parallax::Error`. This chapter shows how to decide what to do
about one.

## Ask for the kind

An error has a kind, which says what kind of answer it needs. These are the usual cases:

| `ErrorKind` | What happened | What to do |
|---|---|---|
| `NoResult` | `.one()` found nothing | Say that there is no such object |
| `TooManyResults` | `.one()` or `.optional()` found several | Correct the query or the data |
| `Precondition` | An object no longer has the version you stated | Show the new state and ask again |
| `Conflict` | Another change got in the way | Try later, or ask the user to |
| `Database` | The database refused a statement | Look at the [detail](#recognize-a-broken-rule) |
| `Unavailable` | No connection could be had | Try later, or look at the setup |
| `InvalidData` | A stored row does not fit the model | [Find it](#find-rows-that-do-not-fit) and repair it |
| `Usage` | The program asked for something it may not | Correct the program |
| `Internal` | Parallax has a fault | Report it |

A web service can turn the kind into a status:

<!-- example: errors-kind -->
```rust
use parallax::ErrorKind;

fn http_status(error: &parallax::Error) -> u16 {
    match error.kind() {
        ErrorKind::NoResult => 404,
        ErrorKind::Conflict => 409,
        ErrorKind::Precondition => 412,
        _ if error.is_transient() => 503,
        _ => 500,
    }
}
```
<!-- /example -->

The `_` arms are needed because a later release may add a kind. `is_transient()` says that
the same work may succeed later. Parallax has then already done the tries of its
[retry policy](05-transactions.md#expect-the-closure-to-run-again), where that applies.

To tell two errors of one kind apart, use `error.code()`. It is a fixed string, such as
`write-precondition-failed`. Do not compare messages, which may change. Do not show them
to your users either, since a message can repeat what the database said, stored values
included.

## Recognize a broken rule

Two people can register one email at the same time, so checking first is not enough. Let
the unique index decide, and recognize its refusal:

<!-- example: errors-unique -->
```rust
use parallax::{DatabaseError, ScopedDatabase};

use crate::shop::Customer;

async fn register(db: &ScopedDatabase, id: i64, email: &str) -> Result<bool, parallax::Error> {
    let inserted = db
        .transact::<parallax::Error, _>(async |tx| {
            let customer = Customer {
                id,
                name: "New customer".to_owned(),
                email: Some(email.to_owned()),
                address: None,
            };
            tx.insert(customer).await?;
            Ok(())
        })
        .await;
    let Err(error) = inserted else {
        return Ok(true);
    };
    match error
        .as_database_error()
        .and_then(DatabaseError::violated_index)
    {
        Some("customer_email") => Ok(false),
        _ => Err(error),
    }
}
```
<!-- /example -->

`as_database_error()` answers the detail of a `Database` error. `violated_index()` is the
name of the unique index that refused the row, as the database knows it. In `tables.sql` it
is `customer_email`. A primary key has such an index too, so compare the name rather than
ask only whether there is one. For a check constraint, for example, `constraint()` has the
name.

The `::<parallax::Error, _>` names the error type of the closure. The compiler needs it
where nothing else in the function says what that type is.

Catch this outside `transact`, as here. A write is sent later than it is made, so the
`insert` line has usually returned before the database refuses the row.

## Use what a read did not load

An accessor such as `customer.orders()` returns an `Unloaded` error if the read did not
include the relationship. With `?` it becomes a `parallax::Error` of the kind `Usage`. Add
the `.include(..)` that [Reading](03-reading.md#load-related-objects) shows. Trying again
does not help.

## Find rows that do not fit

Something other than your application may have written to the tables. An address can then
lack its street, for example, which the struct requires. A `find` or `page` that meets such
a row fails with `InvalidData`, and you get no rows at all. A stream fails when it comes to
that row, and has already handed out the ones before it. A checked read hands out the good
rows and says what is wrong with the others:

<!-- example: errors-checked -->
```rust
use parallax::ScopedDatabase;
use parallax::prelude::*;

use crate::shop::Customer;

async fn audit(db: &ScopedDatabase) -> Result<(usize, Vec<String>), parallax::Error> {
    let mut customers = db.stream(Customer::all()).checked();
    let (mut valid, mut invalid) = (0, Vec::new());
    while let Some(customer) = customers.try_next().await? {
        match customer {
            Ok(_) => valid += 1,
            Err(root) => invalid.push(root.to_string()),
        }
    }
    Ok((valid, invalid))
}
```
<!-- /example -->

`.checked()` works on `find`, `page` and `stream`. Each item is then a `Result`. The
error is an `InvalidRoot`. Printed, it says what is wrong and where, and leaves out the
value:

```text
Customer [Int64(2)]: the field address.street holds no value, which it requires
```

It names the entity, the key and the field where they can be told. A row whose key is
broken has no key to name, and a payment whose `kind` is unknown has no field either. So a
program that repairs rows has to expect an error without them.

[Errors](../../spec/execution.md#errors) describes the other details an error can carry.

Next: [Operations](08-operations.md).
