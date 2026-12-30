# Rust execution

The [binding](rust.md) fixes Rust spellings, including those for unclaimed
features. Examples use the [declaration](declarations.md) models.

## Connecting

```rust
let writer = PostgresEndpoint::new(writer_conninfo, Password::new(secret));
let adapter = PostgresAdapter::builder(writer).build();
let binding = PostgresBinding::default().default_schema("app");
let database = Database::connect(adapter, model, binding).await?;
```

- The [application](rust.md#8-deployable-artifact-topology) selects the
  adapter. Its types carry the `Postgres` prefix, apart from `ReaderStartup`
  and `RootCertificates`, which name no backend. An endpoint requires
  [credentials](../../../core/spec/m-db-port.md#configuration-runtime-and-one-connection-at-a-time)
  from the common runtime (`Password`, an application's `CredentialSource`,
  or `DriverManaged`). A source may cache a token and implement `password`
  with an `async fn` returning a `Send` future.
- An endpoint is verified TLS or plaintext, and its root certificates say which:

  ```rust
  let roots = RootCertificates::from_pem(&std::fs::read("global-bundle.pem")?)?;
  let writer = PostgresEndpoint::new(writer_conninfo, Password::new(secret)).root_certificates(roots);
  ```

  With them, every connection and every request to cancel a statement runs over
  TLS with the server's certificate chain and host name verified, or fails. The
  name is the connection string's `host`, also where a `hostaddr` says where to
  connect. Without them, every connection is plaintext. `sslmode=disable` beside
  root certificates and `sslmode=require` without them are each refused as
  `database-configuration-invalid`, as is a bundle that holds no certificate or
  one that cannot be read. Trust belongs to one endpoint, so a writer and a
  reader may trust different authorities. A server that is not verified is no
  outage: the acquisition fails with the code `connection-unavailable`,
  `ReaderPreferred` does not move to the writer, and a deferred reader still
  fails the request. Where none of a connection string's addresses serves, a
  server that declined TLS or was not verified at one of them still decides
  this, though the others are out of reach.
- The pool stays private. Set `max_size`, `min_size`, `max_waiting`,
  `max_lifetime` and `idle_timeout` on the endpoint, `acquire_timeout` on
  the adapter builder. That one budget bounds an acquisition's wait,
  connection, a deferred reader's proof, role and `BEGIN`, and then, measured
  afresh as the connection is released, the reset of its
  [role](#identity-and-options).
- `Database::connect` returns an inert `Connect` request that does nothing
  until awaited. Awaiting it prepares the root's
  [Model Selection](../../../core/spec/m-execution.md#model-editions) under a
  new edition `static-<n>`, reporting every
  [binding](../../../core/spec/m-database-binding.md) problem at its document
  path. It then refuses a statement cache capacity of zero
  (`statement-cache-capacity-invalid`) and a binding for another backend than
  the adapter's (`connect-backend-mismatch`), both `Usage`, before the adapter
  opens. For a nondefault statement cache, chain
  `.statement_cache_capacity(n)` before `.await`. The capacity (default 1024)
  bounds rendered statements per adopted selection and prepared statements
  per connection.
- `Database::connect_serving_model(adapter, &serving_model)` returns the same
  request for a root that serves whichever selection a
  [Serving Model](declarations.md#composition-and-publication) holds, each
  with its own binding, so it takes none. Awaiting it refuses as `connect`
  does, the backend judged from the selection held then. Each read, stream
  and transaction attempt adopts the selection held as it starts and keeps
  it to its end, a retry adopts afresh, and the root's key reservations
  survive every publication. A root renders statements anew after each
  publication.
- A [binding document](../../../core/spec/m-database-binding.md#the-binding-document)
  deserializes into a `BindingDocument` behind the `serde` feature, from any
  serde format, and the adapter's binding reads it:

  ```rust
  let document: BindingDocument = serde_json::from_str(text)?;
  let binding = PostgresBinding::try_from(document)?;
  ```

  `try_from` refuses a document with a `BindingRefusal` carrying every
  [definition](../../../core/spec/m-database-binding.md#definition-diagnostics)
  issue at its path. Text that is not well-formed, and a key repeated in one
  object, fail as the deserializer's own error, so Rust raises no
  `binding-syntax-invalid`. A format that hands a number over by its digits,
  as `serde_json` does under `arbitrary_precision`, hands it as an object
  whose one key is `$serde_json::private::Number` and whose value is a
  string. Such an object written out reads alike, so it is judged as that
  number. A binding read from a document is a
  `PostgresBinding` like a built one, which its methods adjust further, and
  two bindings are equal when they place alike, however each was written.
- The [Transaction Instant](../../../core/spec/m-unit-work.md#the-transaction-instant)
  comes from the root's `Clock`, `Timestamp::now` unless the request's
  `.clock(clock)` replaces it. A closure returning a `Timestamp` is a
  clock, so a test steps one:

  ```rust
  let next = Arc::new(AtomicI64::new(start_micros));
  let clock = move || Timestamp::from_unix_microseconds(next.fetch_add(1, Relaxed)).unwrap();
  let database = Database::connect(adapter, model, binding).clock(clock).await?;
  ```

  An attempt calls it at most once, when the first temporal write that
  survives coalescing settles: as its flush plans, or once the flush has read
  the coverage that write reaches beyond the rows it holds. A clock that answers one instant to two
  attempts turns the later attempt's change of the earlier one's row into
  a [Temporal Conflict](#errors).
- The [read routing](../../../core/spec/m-execution.md#read-routing)
  spelling adds an optional reader to the required writer with
  `.reader(endpoint)` on the adapter builder. The reader has a pool and
  credentials of its own and authenticates the writer's login. Awaiting the
  request proves the writer and then the reader, within one
  `acquire_timeout`. A reader that authenticates another login, or that cannot
  be reached and is required as below, fails it as a writer that is not ready
  does, with the kind `Unavailable` and the code
  `database-not-ready`, in a text that names the route. A scope's
  [`ReadPolicy`](#identity-and-options) picks the route. The reader's share of a
  [preferred acquisition](../../../core/spec/m-db-port.md#configuration-runtime-and-one-connection-at-a-time)
  is the first half of `acquire_timeout`, and the writer has what remains of
  the whole. A dial left unanswered spends that half and fails the acquisition
  as a timeout. A `connect_timeout` in the reader's connection string, shorter
  than the half, has an address that accepts no connection count as
  unavailable instead.
- A root opens while its reader is unavailable, or used up the budget with no
  other failure on record, and leaves the reader's proof
  [pending](../../../core/spec/m-db-port.md#configuration-runtime-and-one-connection-at-a-time).
  `.reader_startup(ReaderStartup::Required)` on the adapter builder fails the
  request instead. `Deferrable` is the default, and stating either without a
  reader is refused as `database-configuration-invalid`. Any other failure of
  the reader still fails the request. While the proof is pending, each
  acquisition on the reader runs it before taking its role, within its own
  budget. The first proof that holds verifies the reader. The first that finds
  another login refuses it for good, so every later acquisition on it fails
  with the code `connection-unavailable`, and `ReaderPreferred` does not move
  to the writer. A mistyped address looks like an outage and never heals, so a
  deployment that relies on its reader requires it or watches the reader's
  readiness. An installed lifecycle provider is [told of the deferral and of
  how it ends](execution-lifecycle.md#resource-reports). Without one, only the
  reads that ask for the reader show it.
- While a route is proved, an endpoint whose `min_size` is above zero retries
  a refused credential or a connection the server would not prepare until the
  budget is spent, and then reports the last refusal. An endpoint with
  `min_size(0)` reports the first one at once, and an unreachable server is
  reported at once by either. Once the root is open, each connection a pool
  makes asks its endpoint's `CredentialSource` again, so a rotated password
  takes effect at the next connection and disturbs none already open.

### When a database closes

Nothing closes a `Database` by a call. Its runtime closes
[by ownership](../../../core/spec/m-execution-authority.md#scope-creation-and-use):
the `Database` and its clones, every `ScopedDatabase` derived from it, and every
stream of a scope that has not ended keep it open, and it closes when the last
of them lets go. A stream lets go when it answers its end or fails, when a
`try_next()` that reads its next page is [dropped](#dropping-and-deadlines), or
when it is dropped itself, so one still handing out its last page holds on, as
does one whose `next()` was dropped while it read a page. A scope that is kept,
in a background task for instance, therefore keeps the pools open, and a service
closes them by dropping every one it holds. [What a pool's source
answers](execution-lifecycle.md#what-a-pools-source-answers) says what an
observer sees then.

## Identity and options

```rust
let db = database.using_database_login();
db.with_isolation(IsolationLevel::Serializable)
    .with_concurrency_preference(Concurrency::Locking)
    .transact(async move |tx| { .. })
    .await?;
```

`Database` is the root and `ScopedDatabase` the
[Execution Scope](../../../core/spec/m-execution-authority.md#scope-creation-and-use).
The root requires an explicit identity before reading or writing. The principal
spelling is `database.using_principal(&user.id, PostgresRole::new(&user.db_role)?)?`,
taking a subject and a role without an application trait. A
[subject](../../../core/spec/m-execution-authority.md#principal-contract) that
is empty or starts `db-login:`, a role name that is empty, `none` or longer
than Postgres keeps whole, and another adapter's authorization are refused as
`principal-invalid`, of kind `Usage`. A plain string as the role does not
compile.

A scope works on the runtime that created it and on no other. The core rule
that refuses any other use is met by the compiler, so it has no error code:
`ScopedDatabase` holds its runtime and its authority together, and no operation
takes a second runtime. `parallax_core` holds its direct callers to the same.
Only a `DatabaseRuntime` makes a `ScopedDatabaseRuntime`, by
`using_database_login` or `using_principal`, over itself and the authority it
captured there. `ScopedDatabaseRuntime::run_transaction` and
`StandaloneRead::begin` start from that one value, and a `TransactionAttempt`
holds its runtime. The closure of `run_transaction` borrows a context that owns
the attempt and returns only its result, so it has no attempt to keep or to hand
to another transaction.

Each transaction attempt and standalone read takes the role on the connection it
leases, before `BEGIN`, and the connection resets it before other work has it. A
result, a commit's included, is answered without waiting on the reset, which
holds the connection's place in the pool until it ends. Work that a [lifecycle
handler](execution-lifecycle.md) observes is the exception: a read or a page of
a stream publishes, and a transaction answers, once its connection's release,
the reset included, has ended. A connection whose reset fails or outlasts its
bound is discarded. A role the server does not grant the login fails the work
that would run as it with the kind `Unavailable` and the code
`authorization-failed`, not transient, in a text that names no role. A key
reservation always runs as the login.

Both handles derive reusable values with `with_isolation`,
`with_concurrency_preference` and `with_retry_policy`. For read routing
the corresponding method is `with_read_policy`, which returns a `Result`:
a policy that requests a reader the adapter does not have is refused as
`read-route-undeclared`. `ReadPolicy` names `WriterOnly`, `ReaderOnly` and
`ReaderPreferred`. `read_only` under `ReaderOnly` at an isolation level the
reader cannot begin, `Serializable` on Postgres, is refused as
`reader-isolation-unsupported` before a connection is taken, and under
`ReaderPreferred` runs on the writer. Both refusals are of kind `Usage`.
`IsolationLevel` names `ReadCommitted`, `RepeatableRead` and `Serializable`.
`Concurrency` names `Locking` and `Optimistic`, a [preference per transaction](../../../core/spec/m-concurrency.md#strategy-derivation).
`tx.options()` exposes the [resolved](../../../core/spec/m-execution.md#option-resolution)
`&TransactionOptions` (including `concurrency_preference()`) or
`ReadOnlyTransactionOptions` (isolation and retry policy only).
`tx.edition()` names the edition of the selection the attempt adopted, which
every read and write in it uses; a retried attempt adopts afresh.

`RetryPolicy::new(max_retries)` takes a `u32`. Set an individual
[conflict switch](../../../core/spec/m-auto-retry.md#the-retry-policy)
with a builder such as `.with_retry_optimistic_conflicts(false)` and read it
with `.retry_optimistic_conflicts()`. A deployment whose clock it trusts
opts out of the exclusion replay where it creates the policy:
`RetryPolicy::new(3).with_retry_exclusion_conflicts(false)`.
Override the
[built-in backoff](../../../core/spec/m-auto-retry.md#the-retry-policy)
with `.with_backoff(AdaptiveBackoff::new(base, max)?)`. Invalid
`Duration` pairs return `Usage` with code `retry-policy-invalid`.

## Transactions

A closure can return `parallax::Error` directly. For an application error,
implement `From<parallax::Error>` for `?` and `TransactionError` to distinguish
propagation from a business decision. For an error type from another crate,
use a local wrapper or convert the error after the transaction returns.

```rust
enum AppError {
    Parallax(parallax::Error),
    OverLimit,
}

impl From<parallax::Error> for AppError {
    fn from(error: parallax::Error) -> Self {
        Self::Parallax(error)
    }
}

impl parallax::TransactionError for AppError {
    fn parallax_error(&self) -> Option<&parallax::Error> {
        match self {
            Self::Parallax(error) => Some(error),
            Self::OverLimit => None,
        }
    }
}
```

```rust
let sku = sku.to_owned();
db.transact(async move |tx| {
    let order = tx.find(Order::filter(|o| o.id.eq(id))).one().await?;
    if order.total > limit { return Err(AppError::OverLimit); }
    reserve_stock(tx, &sku, 1).await?;                 // joins by taking &TransactionContext
    Ok(tx.amend(order.edit(|o| o.status.set("approved"))).await?)
})
.await?;
```

- `transact` and `read_only` run an async closure with a fresh
  `&TransactionContext` or `&ReadOnlyTransactionContext` per attempt. There is
  no manual begin/commit pair.
- For [Automatic Retry](../../../core/spec/m-auto-retry.md), return
  `Some` only for the Parallax failure being propagated. A clone preserves
  its identity. Return `None` for a business decision even if it carries
  the failure as a source. On exhaustion the closure's error is returned
  unchanged if present. Otherwise the failure that ended the attempt
  names the attempt count.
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
- **Operations of one transaction can be joined on its task**, as
  `tokio::join!(tx.find(..), tx.find(..))` does. The transaction's
  [flushes](../../../core/spec/m-unit-work.md#the-unit-of-work) run one at a
  time: a read that meets a running flush waits for it to end and then flushes
  what is buffered, so it observes every write buffered before it was first
  polled. The reads themselves then run together. A write through a source
  waits for a running flush too.
- **Joined operations must be polled together.** One left neither polled nor
  dropped while it flushes holds up every read and source write awaited
  meanwhile, for as long as it is held. A future that a `select!` borrows can
  be held so, and so can a stream whose `next()` was
  [dropped](#dropping-and-deadlines) while it read a page.

### Dropping and deadlines

Dropping a future is safe. A future never polled did nothing, and one that
ran to completion abandons nothing: the rest of this section is about a future
dropped after its first poll and before it completes.

Dropping the transaction future is
[caller cancellation](../../../core/spec/m-execution.md#cancellation).
The provider cancels any running statement and handles cleanup in the
background. A commit already in progress runs to completion in the
background, and the caller does not learn the outcome.

The future of a single operation, a connect, a read, a `try_next()`, a
`next_key`, a `next_key_of` or a write, abandons that operation when so
dropped: its running statement is cancelled, it publishes nothing, and a
connection it took returns to the pool clean or is discarded. A stream whose
`try_next()` was abandoned is finished: its next `try_next()` fails with the
kind `Usage` and the code `stream-abandoned`, and every call after that
answers `None`. A poll through
`futures_core::Stream` cannot tell a dropped poll from a paused one, so a
`next()` dropped while a page is read leaves that page in flight, and the
stream's next poll, through either interface, resumes it. Dropping the stream
abandons the page it was reading. In a transaction, dropping an in-flight
operation counts as [cancellation](../../../core/spec/m-execution.md#cancellation).

A deadline is tokio's own timeout, and Parallax adds no timeout option:

```rust
tokio::time::timeout(limit, db.transact(async move |tx| { .. })).await??;
```

An elapsed deadline therefore does not prove that the work was not committed.

## Writes

[Write instructions](../../../core/spec/m-unit-work.md#write-instruction-vocabulary)
are methods on `TransactionContext`. See the
[write examples](../tests/api/db/tests/writes.rs) for complete transactions.

```rust
let id = tx.next_key::<Order>().await?;
let order = tx.insert(Order { id, ..new_order }).await?;
tx.amend(order.edit(|o| o.total.set(order.total + amount))).await?;
tx.delete(&order).await?;
tx.terminate(&limit).await?;
```

`delete` removes a non-temporal object's row and `terminate` ends a temporal
object's current milestone, keeping its history. Each refuses the other kind
of entity at compile time ([Rust binding](rust.md#compile-time-refusals)), and
a Wire write so mismatched is refused when awaited as
`write-instruction-invalid`. A node read at a past Transaction-Time instant,
or from a Transaction-Time history, is read-only: a write through it is
refused as `transaction-time-pin-read-only` and writes nothing.

### Insert

A Typed `insert` takes a struct with a supplied key. For a
[key sequence](../../../core/spec/m-pk-gen.md#native-key-sequences),
`tx.next_key::<Order>().await?` allocates the key in the field's type.
Each retry allocates afresh. Allocation failures match a keyless [Wire](#wire)
insert.

`Inserted<T>` dereferences to the struct and supports [`edit(..)`](#edit).
Cloning the handle preserves [insertion authority](../../../core/spec/m-unit-work.md#insertion-authority).
Copying out the struct produces a fresh value. See
[compile-time refusals](rust.md#compile-time-refusals) for restrictions
on version and milestone access.

### Edit

An edit is a closure over a generated draft, `OrderDraft` for `Order`. Fields
are assigned with `.set`, which records which fields were assigned, and the
source is never changed.

An edit of a node answers an `Edited<T>`, and one of an inserted object an
`Edited<T, Inserted<T>>`. Its `value()` and `to_wire()` produce the
[derived value](../../../core/spec/m-edit.md#the-edit-operation), and `amend`
and `replace` take it.

```rust
let edited = order.edit(|o| o.status.set("approved"));
assert_eq!(edited.value()?.status, "approved");
edited.source().customer()?;   // the view the order's read loaded
let edited = edited.edit(|o| o.note.set(None)); // assigns both fields
tx.amend(edited).await?;
```

- `value()` answers the struct with every assignment applied, and
  `to_wire()` its Wire value without relationships. A further `edit` keeps
  every field assigned before it, one assigned the value it held among them,
  and the last value of a field assigned twice.
- `source()` answers the node or inserted object the first edit was made of,
  which carries what no edit assigns: the loaded relationships, the version
  and the milestone. An edit of a join field leaves the relationship its
  source loaded. An inserted object's own
  [restrictions](rust.md#compile-time-refusals) hold there.
- Its value is derived when it is first read, so an edit only written copies
  no row. It keeps its source's snapshot alive until it is dropped or
  written.
- `edit` itself never fails. An edit `amend` would refuse for what it assigns
  derives no value: `value()` and `to_wire()` answer the refusal, and `Debug`
  prints it. Reading an edit changes nothing about when or how its write is
  refused.
- A [stated target](#stated-targets)'s edit has no object to derive from. It
  answers an `Edit<T, S>`, which `amend` and `replace` take and nothing reads.
  `S` is whether the write still needs its [`valid_from`](#valid-time).

Only an object a read or an insertion answered is edited this way. A struct an
application built and a value object are plain values, which Parallax has no
call to edit. Where the struct derives `Clone` and every field is visible,
Rust's struct update derives one from another:

```rust
let heavier = Tag { weight: Some(5), ..tag.clone() };
```

In Wire both are [inputs](#wire), which are stated and never read back.

The draft of either:

- The draft has a field for each field that is neither a key nor read-only
  ([Rust binding](rust.md#compile-time-refusals)).
- `.set` takes the field's type or a value it is built from, as `&str` for a
  `String`. An optional scalar field takes the value it holds as well, so
  `note.set("gift")` assigns `Some("gift")` and `note.set(None)` assigns
  null. Only an amendment preserves unassigned fields.
- `amend` and `delete` answer `()`. Values are judged when the write is
  awaited: a draft accepts `f64::NAN`, and `amend` refuses it as
  `field-value-unstorable`.
- An [exhausted version](../../../core/spec/m-concurrency.md#version-arithmetic)
  fails during flush planning with kind `Usage` and code `version-exhausted`.

### Wire

A Wire write uses the same verbs. A Wire insert takes an object input built
from the entity's name, and a Wire node's edit assigns fields by name on a
`WireDraft`:

```rust
let product = Wire::object("sales.Product").set("id", 42_i64).set("sku", "A");
let product = tx.insert(product).await?; // Inserted<Wire>
tx.amend(product.edit(|p| p.set("sku", "B"))).await?;
tx.delete(&product).await?;
```

- `set` takes a `WireFieldInput`, which a `Value` and each Rust carrier of
  one convert into: a `Vec` or array of them states a scalar collection,
  `Wire::value_object().set("city", "Oslo")` a value object, and a `Vec` of
  those many. A value object's field omitted there has no value, and
  `None::<WireValueObjectInput>` states a nullable value object with none.
- `WireInputs` holds the fields one write states, by name.
  `WireValueObjectInput` is the same type, and `set_all` on an object input,
  a draft or a value object states each of its fields as `set` does.
- A nullable field an inserted object omits is inserted null, an omitted
  collection empty, and a field stated twice keeps its last value in the
  place it was first stated.
- A value is judged against its field's Neutral Type when the write is
  awaited, and its carrier is never converted. It is refused as core refuses a
  [serialized value](../../../core/spec/m-unit-work.md#serialized-write-elaboration):
  `set("customerId", 5)` states an `i32`, which an `Int64` field refuses as
  `neutral-literal-type-mismatch`, and `f64::NAN`, or a numeric its
  declaration cannot hold, is `neutral-literal-out-of-space`. A `Value` holds
  a value rather than a spelling, so no `Value` is
  `neutral-literal-noncanonical`, and a numeric stated at a smaller scale is
  the same value at its declared one.
- A change document, the object of field names and values a serving request
  writes, deserializes into `WireInputs` behind the `serde` feature, from any
  serde format, and `set_all` states it:

  ```rust
  let fields: WireInputs = serde_json::from_str(text)?;
  let product = tx.insert(Wire::object("sales.Product").set_all(fields)).await?;
  ```

  A document that is not an object, or that names a field twice in one
  object at any depth, fails as the deserializer's own error, with no
  Parallax code. A null states no value, as `Value::Null` does, and an
  omitted name states nothing. Arrays and objects are lists and value
  objects as the builders state them. A string, number or boolean is kept
  as written, a number as precisely as the format hands it over, as a
  [query document's](declarations.md#json) is, and an object
  stating a number by the marker reads as that number, as a binding
  document's does. The field it is stated for decodes it when the write is
  awaited, as core [decodes Wire](../../../core/spec/m-wire.md#operations-and-failures):
  a literal its type cannot denote is `neutral-literal-type-mismatch`, one
  denoting no value of it `neutral-literal-out-of-space`, and one spelling a
  value other than canonically, such as `"1.5"` at a `numeric(10,2)` field
  or an uppercase uuid, `neutral-literal-noncanonical`. A query document's
  literals are refused alike when the query is read.
- A field the entity lacks is refused as `write-name-undeclared`, an
  amendment of a key or read-only field as `write-attribute-not-assignable`,
  and a required field omitted or set to `Value::Null` as
  `write-required-attribute-missing`, except an omitted key its
  [key sequence](../../../core/spec/m-pk-gen.md) allocates; a key set to
  `Value::Null` is always refused.
- A required value object omitted or set to `Value::Null`, or many set to
  it, is refused as `write-required-value-object-missing`, and a value
  object field stated in a form its multiplicity does not take as
  `write-value-type-mismatch`; an attribute stated as a list or a value
  object refuses as any value it cannot hold does. A refusal inside a value
  object names its place, such as `billing.phones[0].number`.
- An inserted row that omits such a key is stored under the next key of its
  sequence, which the returned `Inserted<Wire>` reads back. A key that cannot
  be allocated is refused with the kind `Usage` and core's code,
  `key-sequence-missing`, `key-sequence-mismatch` or `key-sequence-exhausted`,
  and the transaction may carry on.
- `tx.next_key_of("sales.Order").await?` allocates such a key
  [ahead of the insert](#insert) and answers a `Value`, which `set` takes. It
  refuses a name as an insert does, and an entity whose key declares no
  sequence as `key-sequence-undeclared`. Like `next_key`, it takes an abstract
  entity too, whose family shares one sequence.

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

`.edit(..)` on a stated target assigns fields and `.with(row)` states a whole
replacement. `if_version` comes from the prelude's `StatedTargets` trait,
which every concrete entity has and no abstract one does, and is callable only
where the entity's header, or its family root's, declares an explicit version,
so a concrete subtype of a versioned root takes its root's key and version.
`if_tx_start` exists only on a temporal entity
([Rust binding](rust.md#compile-time-refusals)).

A Wire stated target names its entity first, and its key converts from any
value a Wire row takes:

```rust
tx.amend(Wire::if_version("sales.Order", 42_i64, seen).edit(|o| o.set("status", "approved"))).await?;
tx.delete(Wire::if_version("sales.Order", 42_i64, seen)).await?;
tx.replace(Wire::if_version("sales.Order", 42_i64, seen).with(replacement_row)).await?;
tx.terminate(Wire::if_tx_start("credit.CreditLimit", 7_i64, seen_at)).await?;
```

- A Wire target is judged when the write is awaited: an unknown entity is
  `entity-not-in-model`, a key of another type or a null key is refused as a
  Wire row's value is, `if_version` on an entity without an explicit
  version, `if_tx_start` on a non-temporal one and a write of a bitemporal
  one that states no `valid_from` are `write-instruction-invalid`, and an
  abstract position of an inheritance family is `abstract-write-target`.
- Core's [Target writes](../../../core/spec/m-unit-work.md#target-writes)
  governs gate timing, empty edits and evidence conflicts. A failed
  precondition is `write-precondition-failed` of kind `Precondition`.
  Under Locking it surfaces at the awaited call. Under Optimistic it
  surfaces at flush, with a [write effect](#errors) where the gated
  statement refused the write.
- `replace` accepts an edit or a stated target's `with(row)`.
  [Core](../../../core/spec/m-unit-work.md#source-authorized-replacement)
  defines how omitted fields are completed or refused
  (`write-required-attribute-missing`). A supplied key must match the target.
  A struct's read-only fields are ignored. A Wire row must omit them.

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
for an inserted one). `until` is optional, and a `Price` insert answers
`Inserted<Price>`, with no milestone accessors: the milestone it opens is
stamped at flush.

A write backed by a read starts at the Valid-Time instant the read stood at,
whatever the start of the row it returned, so to amend from June, read as of
June:

```rust
let price = tx.find(Price::filter(|p| p.sku.eq(sku)).valid_time(AsOf(june))).one().await?;
tx.amend(price.edit(|p| p.amount.set(amount))).until(september).await?;
// the row read, valid [april, december), becomes [april, june) as it was,
// [june, september) with the new amount, and [september, december) as it was
```

A write backed by an inserted object starts at that insertion's
`valid_from`. Core's
[Observed writes span their requested extent](../../../core/spec/m-temporal-write.md#observed-writes-span-their-requested-extent)
governs the split. A source read at Valid-Time `Latest` names no instant to
start from, and a source an insertion no longer anchors names none either:
each is refused as `write-instruction-invalid`, as is an `until` that does
not follow the start. A source read at a finite Transaction-Time instant is
`transaction-time-pin-read-only`.

A Wire insert takes `.valid_from(..)` and `.until(..)` on any entity, judged
when it is awaited with core's
[window rules](../../../core/spec/m-unit-work.md#write-instruction-vocabulary):
a bitemporal row needs `valid_from`, an entity without Valid Time takes
neither, `until` needs `valid_from` and must follow it. Each is refused as
`write-instruction-invalid`. A Wire row stating an endpoint such as `tx_start`
is refused as `framework-owned-member-assigned`. A Wire `amend`, `replace` or
`terminate` takes both too, judged the same way, and one backed by a read or
an inserted object refuses `valid_from`, since its source supplies the
start.

### What backs a write

[Attempt membership](../../../core/spec/m-unit-work.md#current-attempt-source-admission)
is checked at run time. Each `Database` is its own source even over the
same store. Awaiting `amend` on another database's node fails with
`write-value-foreign-lifecycle`, or on an expired insertion with
`write-value-not-stored`. The type system
[prevents](rust.md#compile-time-refusals) inserting a node or inserted
handle and amending a bare struct or Wire row.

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
- `as_invalid_root()` gives the
  [invalid root](queries-and-results.md#delivery) an `InvalidData` error
  stands for: the one `?` converted, or the first an unchecked read or
  stream refused, with its issues, ordinal and locators. Its code is the
  root's first issue's. No other error carries one.
- `as_write_effect()` gives a
  [Write Effect Error](../../../core/spec/m-unit-work.md#affected-row-enforcement)'s
  facts, for a flushed write that affected another number of rows than it
  expected: a `WriteEffect` with the entity, each object's key and the two
  counts. Its code is `optimistic-lock-conflict`, `stale-write` or
  `missing-target`, of kind `Conflict`, `write-precondition-failed`, of kind
  `Precondition`, for a stated target's gate, or `cardinality-corruption`, of
  kind `Internal`. Only the first is transient and eligible for replay
  under the resolved retry policy.
- `as_temporal_conflict()` gives a
  [Temporal Conflict](../../../core/spec/m-unit-work.md#closes-the-instant-cannot-follow)'s
  facts, for a close the attempt's instant does not follow: a
  `TemporalConflict` with the entity, the object's key, the instant and the
  stored Transaction-Time start. Its code is `temporal-conflict`, of kind
  `Conflict` and transient, and it carries no write effect.
- `is_temporal_overlap()` marks a database failure as the temporal exclusion
  the binding names on the written table refusing an overlapping milestone.
  It stays the `Database` failure `database-statement-failed`, not
  transient, and the exclusion switch replays it.
- `as_breaking_changes()` gives each `BreakingChange` a refused
  publication would have made, in core's order, on
  `publication-breaking-change-refused`: a `TableRelocated` with its owner
  and the earlier and later `ResolvedTable`, or a `SequenceRelocated` or
  `AllocatorSettingsChanged` with its allocator and the earlier and later
  `ResolvedSequence`. `as_publication_conflict()` gives a
  `PublicationConflict`'s `expected()` and `held()` editions on
  `publication-conflict`; the held selection itself is the Serving Model's
  `current()`.
- `edition()` gives the
  [Model Edition](../../../core/spec/m-execution.md#model-editions) of the
  selection the failing operation adopted: a read's, a stream's, or a
  transaction attempt's, including an invalid root's refused after its read.
  A refusal made before any adoption, such as a refused `connect` or
  `transaction-nested`, reports none. A closure's own error is returned
  unchanged.
- `NoResult` and `TooManyResults` come only from a read that asked for a
  fixed number ([Queries and results](queries-and-results.md#delivery)). No
  kind says "not found" for a write: where
  [Target writes](../../../core/spec/m-unit-work.md#target-writes) fails a
  stated target whose row is missing, the kind is `Precondition`.
- `Unloaded` is a type of its own, returned by a relationship accessor
  ([Declarations](declarations.md#relationships)) and by a `Node<Wire>`'s
  `one` and `many` ([Queries and results](queries-and-results.md#wire)), and
  it converts into `parallax::Error`.
