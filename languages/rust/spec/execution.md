# Rust execution

Portable execution rules belong to [Execution](../../../core/spec/m-execution.md),
[Unit of Work](../../../core/spec/m-unit-work.md),
[Execution Authority](../../../core/spec/m-execution-authority.md),
[Concurrency Policy](../../../core/spec/m-concurrency.md),
[Automatic Retry](../../../core/spec/m-auto-retry.md), and the
[Database Port](../../../core/spec/m-db-port.md). This page owns the Rust
composition, write and failure choices those contracts leave open. Its examples
illustrate the spellings it fixes, over the entities
[Declarations](declarations.md#structs-and-derives) declares.

## Connecting

```rust
let writer = PostgresEndpoint::new(writer_conninfo, Password::new(secret));
let adapter = PostgresAdapter::builder(writer)                             // the writer is required
    .reader(PostgresEndpoint::new(reader_conninfo, rds_tokens))            // any CredentialSource
    .build();
let local = PostgresEndpoint::new("host=/var/run/postgresql dbname=app", DriverManaged);
let binding = PostgresBinding::default();                                  // places the model's tables and sequences
let database = Database::connect(adapter, model, binding).await?;
// PostgresEndpoint::new(conninfo)   does not compile: an endpoint says how it authenticates
```

- **The application names the adapter crate.** Its manifest depends on
  `parallax` and on `parallax-postgres`
  ([Rust binding](rust.md#8-deployable-artifact-topology)).
- **Every adapter type carries the adapter's name:** `PostgresAdapter`,
  `PostgresEndpoint`, `PostgresBinding`, `PostgresRole`. `Password`,
  `CredentialSource` and `DriverManaged` belong to the common runtime and take
  no prefix.
- **An endpoint cannot be built without saying how it authenticates.** The
  second argument of `PostgresEndpoint::new` is a `Password`, any
  `CredentialSource`, or `DriverManaged`, core's
  [Driver-Managed Credentials](../../../core/spec/m-db-port.md#configuration-runtime-and-one-connection-at-a-time).
  A connection string that itself contains a password is refused.
- **`CredentialSource` is a trait** an application may implement with a plain
  `async fn`, whose future is `Send`. It is asked each time a physical
  connection is attempted, so an implementation can keep a cached token and
  decide when to renew it.
- **The driver stays hidden.** No type of the driver or of the TLS library
  appears in the public API. The application may supply root certificates.
- **The pool is private.** Its options are `max_size`, `min_size`,
  `max_waiting`, `max_lifetime`, `acquire_timeout` and `idle_timeout`.
- **Routing is a writer and an optional reader**, which may be absent at
  start-up. `ReadPolicy` is writer only, reader only or reader preferred, and
  writable work always uses the writer
  ([Read routing](../../../core/spec/m-execution.md#read-routing)).

## Identity and options

```rust
struct App { database: Database }             // the root cannot read or write

let db: ScopedDatabase = app.database.using_principal(&user.id, PostgresRole::new(&user.db_role)?)?;
let db: ScopedDatabase = app.database.using_database_login();
// app.database.find(..)             does not compile: the root has no modeled verb
```

`Database` is Rust's facade over core's Database Root and `ScopedDatabase` its
facade over an Execution Scope
([Execution Authority](../../../core/spec/m-execution-authority.md#scope-creation-and-use)).
The root cannot read or write until the work is given an identity, through one
of two methods. There is no default and no ambient identity. The calling user
is two values, a subject and a database role, and no trait to implement.

Options live on the scope, and the root has the same methods: a `with_` method
each for isolation, concurrency preference, retry policy and read policy. Each
returns a new value, so a configured scope is reusable.

```rust
db.with_isolation(IsolationLevel::Serializable)
    .with_concurrency_preference(Concurrency::Locking)
    .transact(async move |tx| { .. })
    .await?;
let reports = db.with_read_policy(ReadPolicy::ReaderPreferred);
```

`Concurrency` is core's one value set, `Locking` and `Optimistic`. The method
names the role it fills here: a preference, read back as
`tx.options().concurrency_preference()`. The strategy each entity gets is
core's to derive
([Strategy derivation](../../../core/spec/m-concurrency.md#strategy-derivation)).

## Transactions

```rust
let sku = sku.to_owned();
db.transact(async move |tx| {
    let order = tx.find(Order::filter(|o| o.id.eq(id))).one().await?;
    if order.total > limit { return Err(AppError::OverLimit); }
    reserve_stock(tx, &sku, 1).await?;                 // joins by taking &TxnContext
    Ok(tx.amend(order.edit(|o| o.status.set("approved"))).await?)
})
.await?;
```

- **`transact` and `read_only` take a closure.** There is no `begin` and
  `commit` pair. The closure receives a `&TxnContext`, named `tx` by
  convention; `read_only` hands a `&ReadOnlyTxnContext`, which has no write
  verb. Each is one attempt's context and no database transaction.
- **The closure owns what it captures and may run again.** It is an
  `async move` closure, and a retry runs the whole of it again, bounded, with
  core's defaults and back-off
  ([Automatic Retry](../../../core/spec/m-auto-retry.md)). Whether an attempt
  is retried follows from what the transaction recorded and not from the error
  the closure returned.
- **The closure returns the application's own error type**, and `transact`
  returns the same, so a business error rolls the transaction back. A closure
  that never names that type needs a hint, with the error type first:
  `db.transact::<AppError, _>(async move |tx| { .. })`.
- **A function joins a transaction by taking its context.** There is no
  ambient transaction, and a nested `transact` or `read_only` on the same task
  is refused at run time.

### Dropping and deadlines

Dropping a transaction's future is safe. Dropped before the commit begins, the
transaction is abandoned: its running statement is cancelled, nothing commits,
the role is reset, and the connection returns to the pool clean or is
discarded. Once the commit has begun it runs to completion in the background,
and the caller does not learn the outcome.

A deadline is tokio's own timeout, and Parallax adds no timeout option:

```rust
tokio::time::timeout(limit, db.transact(async move |tx| { .. })).await??;
```

An elapsed deadline therefore does not prove that the work was not committed.

## Writes

Five verbs write: `insert`, `amend`, `replace`, `terminate` and `delete`
([Write instruction vocabulary](../../../core/spec/m-unit-work.md#write-instruction-vocabulary)).
Each takes something this transaction read or inserted, or something stated.

```rust
let order = tx.insert_with(|id| Order { id, status: "open".into(), .. }).await?;   // key from the sequence
let order = tx.insert(Order { id: 42, status: "open".into(), .. }).await?;          // a key you have

tx.amend(order.edit(|o| o.total.set(order.total + amount))).await?;
tx.replace(order.edit(|o| { o.status.set("shipped"); o.note.set(None); })).await?;
tx.delete(&order).await?;
tx.terminate(&limit).await?;
```

### Insert

The struct is the insert payload, and `insert` and `insert_with` return the
inserted object as a `Node<T>`.

- `insert` takes a row whose key the application supplies. Core uses a
  supplied key as given under either key generation.
- `insert_with` takes the key from the entity's sequence and hands it to a
  closure that builds the row. It is core's omitted key, and it does not
  compile for an entity that declares no key sequence.
- The key is taken before the row is checked, because the row does not exist
  until the closure has seen the key. What needs no row is checked first: the
  entity is writable, the transaction is usable, the sequence exists. A row
  refused after that spends its key
  ([Rust binding](rust.md#where-rust-differs-from-core-and-from-python)).

### Edit

An edit is a closure over a generated draft, `OrderDraft` for `Order`. Members
are assigned with `.set`, which records which members were assigned, and the
source is never changed. `order.edit(..)` is the input of `amend` and
`replace`.

### Stated targets

A write of an object this transaction has not read states its target
([Target writes](../../../core/spec/m-unit-work.md#target-writes)):
`Order::if_version(key, version)`, or `Price::if_tx_start(key, tx_start)` for
a temporal entity.

```rust
tx.amend(Order::if_version(id, seen).edit(|o| o.status.set("approved"))).await?;
tx.delete(Order::if_version(id, seen)).await?;
tx.replace(Order::if_version(id, seen).with(order)).await?;
tx.terminate(CreditLimit::if_tx_start(customer_id, seen_at)).await?;
// OrderLine::if_version(key, seen)  does not compile: `OrderLine` declares no version
```

`.edit(..)` on a stated target assigns members and `.with(row)` states a whole
replacement. A target that no longer stands as stated fails with the kind
`Precondition` and is never retried. `if_version` exists only on an entity
that declares a version and `if_tx_start` only on a temporal one.

### Valid Time

On a bitemporal entity, Valid Time follows the verb:

```rust
tx.insert(price).valid_from(june).until(september).await?;
tx.amend(price.edit(|p| p.amount.set(amount))).until(september).await?;
tx.amend(Price::if_tx_start(sku_id, seen_at).edit(|p| p.amount.set(amount)))
    .valid_from(june).until(september).await?;
```

`valid_from` is required when nothing was read, on an insert and on a stated
target, and is not offered when a read object supplies it. `until` is
optional.

### What backs a write

A value read in one attempt cannot back a write in another: the write is
refused at run time
([Current-attempt source admission](../../../core/spec/m-unit-work.md#current-attempt-source-admission)).
There is one node type, whatever read it.

## Errors

```rust
match result {
    Err(e) if e.kind() == ErrorKind::Precondition => reload_and_ask_again(),
    Err(e) if e.as_database_error().is_some_and(|d| d.constraint() == Some("customer_email_key")) => email_taken(),
    other => other?,
}
```

One `parallax::Error` has a `kind()`, a stable `code()`, `is_transient()` and
detail accessors. A kind exists only where handling differs: `Usage`,
`Conflict`, `Precondition`, `NoResult`, `TooManyResults`, `Database`,
`Unavailable`, `InvalidData` and `Internal`.

- `is_transient()` says that a later attempt of the same work may succeed
  once Parallax's own retries are spent. It is advice to the caller and wider
  than what the retry loop replays: a failure to acquire a connection is
  transient, and core never retries it.
- `NoResult` and `TooManyResults` come only from a read that asked for a
  fixed number ([Queries and results](queries-and-results.md#delivery)). A
  stated-target write whose row is missing fails with `Precondition`, which
  core makes indistinguishable from a moved version.
- `Unloaded` is a type of its own, returned by a relationship accessor
  ([Declarations](declarations.md#relationships)), and it converts into
  `parallax::Error`.
