# Rust execution

Portable execution rules belong to [Execution](../../../core/spec/m-execution.md),
[Unit of Work](../../../core/spec/m-unit-work.md),
[Execution Authority](../../../core/spec/m-execution-authority.md),
[Concurrency Policy](../../../core/spec/m-concurrency.md),
[Automatic Retry](../../../core/spec/m-auto-retry.md), and the
[Database Port](../../../core/spec/m-db-port.md). This page owns the Rust
composition, write and failure choices those contracts leave open. Its examples
illustrate the spellings it fixes, over the entities
[Declarations](declarations.md) declares.

## Connecting

```rust
let writer = PostgresEndpoint::new(writer_conninfo, Password::new(secret));
let adapter = PostgresAdapter::builder(writer)                             // the writer is required
    .reader(PostgresEndpoint::new(reader_conninfo, rds_tokens))            // any CredentialSource
    .build();
let local = PostgresEndpoint::new("host=/var/run/postgresql dbname=app", DriverManaged);
let binding = PostgresBinding::default().default_schema("app");           // places the model's tables and sequences
let database = Database::connect(adapter, model, binding).await?;
// or, setting a root option:
let database = Database::builder(adapter, model, binding)
    .statement_cache_capacity(4096)                                        // 1024 by default
    .connect()
    .await?;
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
  `CredentialSource`, or `DriverManaged`. Core's
  [configuration contract](../../../core/spec/m-db-port.md#configuration-runtime-and-one-connection-at-a-time)
  owns what a Credential Source and Driver-Managed Credentials mean, and what
  a connection string may carry.
- **`CredentialSource` is a trait** an application may implement with a plain
  `async fn`, whose future is `Send`. An implementation is a value of the
  application's own, so it has somewhere to keep a cached token.
- **The driver stays hidden.** No type of the driver or of the TLS library
  appears in the public API. The application may supply root certificates.
- **The pool is private.** Its options are `max_size`, `min_size`,
  `max_waiting`, `max_lifetime`, `acquire_timeout` and `idle_timeout`.
- **The binding is resolved before anything is acquired.** A binding that
  does not place every table of the model is refused at `connect` with every
  problem at its document path
  ([Database Binding](../../../core/spec/m-database-binding.md)).
- **Root options are set on `Database::builder(..)`.** `Database::connect`
  takes every default. `statement_cache_capacity` bounds both the root's
  rendered statements and the statements each connection keeps prepared, so
  it bounds server memory too.
- **Routing is a writer and an optional reader.** The builder takes the
  writer and `.reader(..)` adds the reader. `ReadPolicy` names core's read
  policies, as `ReadPolicy::ReaderPreferred`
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

`IsolationLevel` names core's three levels, `ReadCommitted`, `RepeatableRead`
and `Serializable`. `Concurrency` is core's one value set, `Locking` and
`Optimistic`. The method names the role it fills here: a preference, read back
as `tx.options().concurrency_preference()`. The strategy each entity gets is
core's to derive
([Strategy derivation](../../../core/spec/m-concurrency.md#strategy-derivation)).

A `RetryPolicy` is core's
[Retry Policy](../../../core/spec/m-auto-retry.md#the-retry-policy): a bound
of reruns, 10 unless given, and an `AdaptiveBackoff`, 8 ms and 1 s unless
given. `u32` and `Duration` rule out a negative bound or delay, and
`AdaptiveBackoff::new` refuses a zero delay or a base delay above the
maximum with the kind `Usage` and the code `retry-policy-invalid`, so no
invalid policy reaches a scope.

```rust
let once = db.with_retry_policy(RetryPolicy::new(0));
let patient = db.with_retry_policy(
    RetryPolicy::new(20).with_backoff(AdaptiveBackoff::new(Duration::from_millis(20), Duration::from_secs(2))?),
);
```

`tx.options()` answers the record the transaction resolved once and every
attempt of it begins at
([Option resolution](../../../core/spec/m-execution.md#option-resolution)): a
`TxnContext` gives a `&TxnOptions`, and a `ReadOnlyTxnContext` gives a
`ReadOnlyTxnOptions`, which has the isolation level and the retry policy and
no concurrency preference.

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
  `async move` closure, and
  [Automatic Retry](../../../core/spec/m-auto-retry.md) owns when it runs
  again: each run is a fresh attempt with its own connection, transaction
  and context, at the same options.
- **What doomed the attempt decides a rerun, not what the closure
  returned.** An attempt doomed by a database failure in the `deadlock`
  category, a deadlock or a serialization failure, or by an optimistic lock
  conflict, runs the closure again whether the closure returned `Ok`, the
  failure through `?`, or an error of its own; so does a commit that fails
  that way. Any other failure, including a lock wait timeout, and an error
  the closure returns from an attempt nothing doomed, end the transaction
  after that attempt. A failure to acquire a connection or to begin ends it
  before the closure runs, and a rollback that does not complete ends it
  whatever doomed the attempt.
- **A spent bound returns the last attempt's failure**: the closure's own
  error if it returned one, and otherwise the failure that doomed the
  attempt, whose message ends by naming how many attempts ran.
- **The transaction's future is `Send` when what the application gives it
  is.** For a closure that owns what it captures, that is the closure, the
  future it returns, and that future's output, which the transaction keeps
  while the attempt completes
  ([Attempts](../../../core/spec/m-execution.md#attempts)). No signature
  requires it, so a transaction that falls short, or whose closure borrows,
  still compiles, and the compiler says so where `Send` is required, as at
  `tokio::spawn`, and not at the closure.
- **The closure returns the application's own error type**, and `transact`
  returns the same, so a business error rolls the transaction back. A closure
  that never names that type needs a hint, with the error type first:
  `db.transact::<AppError, _>(async move |tx| { .. })`.
- **A function joins a transaction by taking its context.** There is no
  ambient transaction, and a nested `transact` or `read_only` on the same task
  is refused at run time with the kind `Usage` and the code
  `transaction-nested`. The adapter names the task: under
  `parallax-postgres` it is a tokio task, so a `spawn_local` task polled
  inside a transaction runs its own, and every poll outside a task counts as
  one task per thread.

### Dropping and deadlines

Dropping a future is safe. A future never polled did nothing, and one that
ran to completion abandons nothing: the rest of this section is about a future
dropped after its first poll and before it completes.

A transaction's future dropped before the commit begins abandons the
transaction: its running statement is cancelled, nothing commits, the role is
reset, and the connection returns to the pool clean or is discarded. Once the
commit has begun it runs to completion in the background, and the caller does
not learn the outcome. Dropped while it waits to run the closure again, it
holds nothing: the failed attempt has rolled back and released its
connection, and the closure does not run again.

The future of a single operation, a connect, a read, a `try_next()`, a
`next_key` or a write, abandons that operation when so dropped: its running
statement is cancelled, it publishes nothing, and a connection it took returns
to the pool clean or is discarded. A stream whose `try_next()` was abandoned
is finished: its next `try_next()` fails with the kind `Usage` and the code
`stream-abandoned`, and every call after that answers `None`. A poll through
`futures_core::Stream` cannot tell a dropped poll from a paused one, so a
`next()` dropped while a page is read leaves that page in flight, and the
stream's next poll, through either interface, resumes it. Dropping the stream
abandons the page it was reading. Inside a transaction an abandoned operation
also makes the attempt rollback-only
([Attempts](../../../core/spec/m-execution.md#attempts)): later operations on
its context are refused and nothing commits. Dropping is the caller's own
cancellation, so the closure does not run again.

A deadline is tokio's own timeout, and Parallax adds no timeout option:

```rust
tokio::time::timeout(limit, db.transact(async move |tx| { .. })).await??;
```

An elapsed deadline therefore does not prove that the work was not committed.

## Writes

Five verbs write: `insert`, `amend`, `replace`, `terminate` and `delete`
([Write instruction vocabulary](../../../core/spec/m-unit-work.md#write-instruction-vocabulary)).
`insert` takes a struct. Each of the other four writes an object this
transaction read or inserted, or a stated target.

```rust
let id = tx.next_key::<Order>().await?;                                        // a key from the sequence
let order = tx.insert(Order { id, status: "open".into(), .. }).await?;         // Inserted<Order>
let order = tx.insert(Order { id: 42, status: "open".into(), .. }).await?;     // a key you have

tx.amend(order.edit(|o| o.total.set(order.total + amount))).await?;
tx.replace(order.edit(|o| { o.status.set("shipped"); o.note.set(None); })).await?;
tx.delete(&order).await?;
tx.terminate(&limit).await?;
// order.version()                   does not compile: an inserted object has no version to read
```

### Insert

The struct is the insert payload, and `insert` returns an `Inserted<T>`: a
handle that dereferences to the struct, has `edit(..)`, and is accepted by the
write verbs.
[Insertion authority](../../../core/spec/m-unit-work.md#insertion-authority)
owns what it carries and which later writes it backs. It has no `version()` and
no milestone accessor of its own
([Rust binding](rust.md#compile-time-refusals)). `Node<T>` stays the handle a
read returns. A clone of an `Inserted<T>` carries the insertion's authority
too; a struct copied out of it is a fresh value, which only `insert` takes.

- A struct always holds its key, so a Typed `insert` is core's supplied-key
  insert.
  [Native key sequences](../../../core/spec/m-pk-gen.md#native-key-sequences)
  owns an insert from Wire input, which this binding leaves unchanged.
- `tx.next_key::<Order>()` allocates a key from the entity's key sequence
  ahead of the insert and returns it as the key field's type. Core's
  [Native key sequences](../../../core/spec/m-pk-gen.md#native-key-sequences)
  owns the allocation and what becomes of a key no insert states. The row
  that states the key is then inserted as any supplied key is. A key that
  cannot be allocated is refused as a keyless [Wire](#wire) insert's is.
- `next_key` is a method of `TxnContext`, and it does not compile for an
  entity whose key has no key sequence
  ([Rust binding](rust.md#compile-time-refusals)). An attempt that runs again
  allocates again.

### Edit

An edit is a closure over a generated draft, `OrderDraft` for `Order`. Members
are assigned with `.set`, which records which members were assigned, and the
source is never changed. `order.edit(..)` is the input of `amend` and
`replace`.

- The draft has a field for each field that is neither a key nor read-only
  ([Rust binding](rust.md#compile-time-refusals)).
- `.set` takes the field's type or a value it is built from, as `&str` for a
  `String`. An optional scalar field takes the value it holds as well, so
  `note.set("gift")` assigns `Some("gift")` and `note.set(None)` assigns
  null, while a field never set keeps its stored value.
- `amend` and `delete` answer `()`. Values are judged when the write is
  awaited: a draft accepts `f64::NAN`, and `amend` refuses it as
  `field-value-unstorable`.
- An amendment of an explicitly versioned object whose version is already its
  declared width's largest value cannot advance it, and is refused as
  `version-exhausted` of kind `Usage`.

### Wire

A Wire write uses the same verbs. A Wire insert takes a row built from the
entity's name, and a Wire node's edit assigns members by name on a
`WireDraft`:

```rust
let order = tx.insert(Wire::row("Order").set("id", 42_i64).set("status", "open")).await?; // Inserted<Wire>
tx.amend(order.edit(|o| o.set("status", "approved"))).await?;
tx.delete(&order).await?;
```

- A nullable member an inserted row omits is inserted null, and a member
  stated twice keeps its last value.
- A value is judged against its member's Neutral Type when the write is
  awaited, and its carrier is never converted. It is refused as core refuses a
  [serialized value](../../../core/spec/m-unit-work.md#serialized-write-elaboration):
  `set("total", 5)` states an `i32`, which an `Int64` member refuses as
  `neutral-literal-type-mismatch`, and `f64::NAN`, or a numeric its
  declaration cannot hold, is `neutral-literal-out-of-space`. A `Value` holds
  a value rather than a spelling, so no Wire value is
  `neutral-literal-noncanonical`, and a numeric stated at a smaller scale is
  the same value at its declared one.
- A member the entity lacks is refused as `write-name-undeclared`, an
  amendment of a key or read-only member as `write-attribute-not-assignable`,
  and a required member omitted or set to `Value::Null` as
  `write-required-attribute-missing`, except an omitted key its
  [key sequence](../../../core/spec/m-pk-gen.md) allocates; a key set to
  `Value::Null` is always refused.
- An inserted row that omits such a key is stored under the next key of its
  sequence, which the returned `Inserted<Wire>` reads back; a struct always
  states its key. A key that cannot be allocated is refused with the kind
  `Usage` and core's code, `key-sequence-missing`, `key-sequence-mismatch` or
  `key-sequence-exhausted`, and the transaction may carry on.

### Stated targets

An `amend`, `replace`, `terminate` or `delete` of an object this transaction
has neither read nor inserted states its target
([Target writes](../../../core/spec/m-unit-work.md#target-writes)):
`Order::if_version(key, version)`, or `Price::if_tx_start(key, tx_start)` for
a temporal entity.

```rust
tx.amend(Order::if_version(id, seen).edit(|o| o.status.set("approved"))).await?;
tx.delete(Order::if_version(id, seen)).await?;
tx.replace(Order::if_version(id, seen).with(order)).await?;
tx.terminate(CreditLimit::if_tx_start(customer_id, seen_at)).await?;
// OrderLine::if_version(key, seen)  does not compile: `OrderLine` has no explicit version
```

`.edit(..)` on a stated target assigns members and `.with(row)` states a whole
replacement. `if_version` comes from the prelude's `StatedTargets` trait,
which every concrete entity has and no abstract one does, and is callable only
where the entity's header, or its family root's, declares an explicit version,
so a concrete subtype of a versioned root takes its root's key and version.
`if_tx_start` exists only on a temporal entity
([Rust binding](rust.md#compile-time-refusals)).

A Wire stated target names its entity first, and its key converts from any
value a Wire row takes:

```rust
tx.amend(Wire::if_version("Order", 42_i64, seen).edit(|o| o.set("status", "approved"))).await?;
tx.delete(Wire::if_version("Order", 42_i64, seen)).await?;
tx.replace(Wire::if_version("Order", 42_i64, seen).with(Wire::row("Order").set("status", "open"))).await?;
```

- A Wire target is judged when the write is awaited: an unknown entity is
  `entity-not-in-model`, a key of another type or a null key is refused as a
  Wire row's value is, an entity without an explicit version is
  `write-instruction-invalid`, and an abstract position of an inheritance
  family is `abstract-write-target`.
- Where Target writes fails a stated target for a missing or revised row, the
  failure is `write-precondition-failed`, of kind `Precondition`, and the
  closure does not run again. Under the Optimistic strategy the write gates
  on the stated version and fails when it is flushed, with a write effect
  ([Errors](#errors)). Under Locking the awaited call reads the row under the
  shared lock, unless a pending write of the same state stands in, and
  refuses there, leaving the transaction able to commit.
- An object this transaction inserted takes no stated target, even once its
  insertion is flushed or deleted: `write-evidence-inserted`. A stated target
  that cannot join its object's pending writes, such as one stating another
  version, is `write-evidence-already-claimed`.
- A stated `edit` that assigns nothing is judged and then dropped, with no
  database work.
- `replace` takes an edit or a stated target's `with(row)`, and writes every
  writable member: one the edit or a Wire row leaves out is written null, or
  refused as `write-required-attribute-missing` where it is required. A struct
  passed to `with` states its key, which must be the target's, and its
  read-only fields, which a replacement passes over; a Wire row may state the
  key only as the target's and states no read-only member.

### Valid Time

On a bitemporal entity, Valid Time follows the verb:

```rust
tx.insert(new_price).valid_from(june).until(september).await?;            // new_price: a `Price` struct
tx.amend(price.edit(|p| p.amount.set(amount))).until(september).await?;   // price: read or inserted by this transaction
tx.amend(Price::if_tx_start(sku_id, seen_at).edit(|p| p.amount.set(amount)))
    .valid_from(june).until(september).await?;
// tx.insert(new_price).until(september).await   does not compile: the insert states no `valid_from`
```

`valid_from` is required on an insert and on a stated target, and a request
without it cannot be awaited
([Rust binding](rust.md#compile-time-refusals)). It is not offered on a write
backed by an object this transaction read or inserted, which supplies the
start
([Insertion authority](../../../core/spec/m-unit-work.md#insertion-authority)
for an inserted one). `until` is optional.

### What backs a write

There is one node type, whatever read it, and one inserted type, so no type
says which attempt a value belongs to: core's
[Current-attempt source admission](../../../core/spec/m-unit-work.md#current-attempt-source-admission)
stays a run-time refusal.

A value's type carries the rest of its provenance. `insert` takes no read or
inserted object, so core's AlreadyStored refusal, and its ForeignLifecycle
refusal of an insert, cannot be written, and a struct or Wire row has no
`edit(..)` to hand to `amend` ([Rust binding](rust.md#compile-time-refusals)).
Each `Database` is its own framework-managed source, even over the same store.
What stays at run time is an edit of a node another `Database` read, refused
as `write-value-foreign-lifecycle`, and an edit of an inserted object whose
insertion's authority has ended, refused as `write-value-not-stored`.

## Errors

```rust
match result {
    Err(e) if e.kind() == ErrorKind::Precondition => reload_and_ask_again(),
    Err(e) if e.as_database_error().is_some_and(|d| d.constraint() == Some(email_index)) => email_taken(),
    other => other?,
}
```

One `parallax::Error` has a `kind()`, a stable `code()`, `is_transient()` and
detail accessors. A kind exists only where handling differs: `Usage`,
`Conflict`, `Precondition`, `NoResult`, `TooManyResults`, `Database`,
`Unavailable`, `InvalidData` and `Internal`.

- `as_database_error()` gives a database failure's detail. Its `constraint()`
  is core's
  [violated constraint name](../../../core/spec/m-db-error.md#the-violated-constraint-name),
  a physical name: `email_index` above holds the Physical Index Name the
  deployment gave the `customers_email` index, and not that declared name.
- `is_transient()` says that a later attempt of the same work may succeed
  once Parallax's own retries are spent. It is advice to the caller and wider
  than what the retry loop replays: an acquisition that timed out is
  transient, and it is one of the
  [acquisition failures](../../../core/spec/m-db-port.md#acquisition-and-readiness-failures-are-outside-the-sql-categories)
  no retry rule reads.
- `as_write_effect()` gives a
  [Write Effect Error](../../../core/spec/m-unit-work.md#affected-row-enforcement)'s
  facts, for a flushed write that affected another number of rows than it
  expected: a `WriteEffect` with the entity, each object's key and the two
  counts. Its code is `optimistic-lock-conflict`, `stale-write` or
  `missing-target`, of kind `Conflict`, `write-precondition-failed`, of kind
  `Precondition`, for a stated target's gate, or `cardinality-corruption`, of
  kind `Internal`. Only the first is transient, and only it runs the closure
  again.
- `NoResult` and `TooManyResults` come only from a read that asked for a
  fixed number ([Queries and results](queries-and-results.md#delivery)). No
  kind says "not found" for a write: where
  [Target writes](../../../core/spec/m-unit-work.md#target-writes) fails a
  stated target whose row is missing, the kind is `Precondition`.
- `Unloaded` is a type of its own, returned by a relationship accessor
  ([Declarations](declarations.md#relationships)) and by a `Node<Wire>`'s
  `one` and `many` ([Queries and results](queries-and-results.md#wire)), and
  it converts into `parallax::Error`.
