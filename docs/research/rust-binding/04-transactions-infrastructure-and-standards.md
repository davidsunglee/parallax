# Rust landscape: transactions, infrastructure, and coding standards

Gathered 2026-12-03 from primary sources for the design of the Parallax Rust binding. This document is evidence, not a contract: crate versions and feature status go stale, and nothing here decides a Parallax design question.

## Sourcing and legend

Sources are docs.rs, crates.io, official repositories and blogs, the Rust blog and tracking issues, the PostgreSQL documentation, and AWS documentation. They were read through a summarising fetch tool, so "not on the fetched page" means absence was observed, not proven.

- **[U]** = not verified from a primary source during this research.
- **[Δ]** = differs from what was true in 2025.

Options and trade-offs are presented neutrally; no option is recommended.

## 1. Driver

| | tokio-postgres (+ sync `postgres`) | sqlx (postgres) | diesel `PgConnection` / diesel-async `AsyncPgConnection` |
|---|---|---|---|
| Version, health | 0.7.18 (2026-06-12), `postgres` 0.19.14; five releases since 2025-09; edition 2024, MSRV 1.85 since 0.7.17 [Δ] ([crates.io](https://crates.io/crates/tokio-postgres), [changelog](https://github.com/rust-postgres/rust-postgres/blob/master/tokio-postgres/CHANGELOG.md)) | 0.9.1 (2026-11-18); 0.9.0 in 2026-05 after a year on 0.8.6; repo moving to `transact-rs` org [Δ] ([changelog](https://github.com/launchbadge/sqlx/blob/main/CHANGELOG.md)) | diesel 2.4.0 and diesel-async 0.10.0 (both 2026-11-13); monthly 2.3.x patches; MSRV 1.88 [Δ] ([changelog](https://github.com/diesel-rs/diesel/blob/master/CHANGELOG.md)) |
| Pipelining | Automatic when futures are polled concurrently ([docs](https://docs.rs/tokio-postgres/latest/tokio_postgres/)) | Not mentioned in README or connection docs [U as to absence] | diesel-async: "supports pipelined requests", automatic on concurrent polling ([docs](https://docs.rs/diesel-async/latest/diesel_async/pg/struct.AsyncPgConnection.html)); sync diesel: not documented |
| NUMERIC | No built-in mapping ([postgres-types](https://docs.rs/postgres-types/latest/postgres_types/trait.ToSql.html)); `rust_decimal` 1.43 provides `db-postgres` / `db-tokio-postgres` ([docs](https://docs.rs/rust_decimal/latest/rust_decimal/)); `bigdecimal`/`fraction` integration [U] | `rust_decimal` and `bigdecimal` features ([types](https://docs.rs/sqlx/latest/sqlx/postgres/types/index.html)) | `rust_decimal` `db-diesel-postgres`; diesel's own bigdecimal support [U] |
| Timestamps | chrono 0.4, time 0.2/0.3, jiff 0.1/0.2 feature flags. jiff reached 1.0 on 2026-11-15 [Δ]; no 1.0 flag seen ([jiff](https://crates.io/crates/jiff)) | chrono, time; no jiff feature on the types page | chrono/time [U]; jiff support is in the *unreleased* changelog section |
| uuid, jsonb, arrays | `with-uuid-1`, `with-serde_json-1`; `Vec<T>`/`&[T]` as 1-D arrays behind `array-impls` | `uuid`, `json` (`Json<T>`, `Value`, `RawValue`); `Vec<T>`/`&[T]` | Supported; 2.3 added array functions |
| Ranges | None on the fetched page | `PgRange<T>` for int4/int8/ts/tstz/date/num ranges | Range operators and multirange since 2.3.0 |
| Statement cache | None documented for `&str` queries; docs say prepare up front. `deadpool-postgres` adds `prepare_cached` | Per-connection LRU, default 100 ([PgConnectOptions](https://docs.rs/sqlx/latest/sqlx/postgres/struct.PgConnectOptions.html)) | `set_prepared_statement_cache_size(CacheSize)` |
| `= ANY($1)` | Docs recommend it explicitly | Works via array binds | Supported [U] |
| COPY | `copy_in`, `copy_out`, `binary_copy` module | `copy_in_raw`, `copy_out_raw` ([PgConnection](https://docs.rs/sqlx/latest/sqlx/postgres/struct.PgConnection.html)) | Sync diesel has COPY FROM/TO; not on the diesel-async page |
| Cancellation | `CancelToken` | No cancel API on the fetched page | diesel-async has a cancel token |
| TLS | External: `postgres-openssl`, `postgres-native-tls` (first-party), `tokio-postgres-rustls` 0.14.0 (third-party). Direct TLS negotiation (PG17+), channel binding ([Config](https://docs.rs/tokio-postgres/latest/tokio_postgres/config/struct.Config.html)) | `tls-native-tls`, `tls-rustls` (ring or aws-lc-rs; webpki or native roots) | `establish` has no TLS; build from a TLS-enabled tokio-postgres client |
| Runtime | Any `AsyncRead + AsyncWrite`; tokio only behind default `runtime` feature | tokio, plus `runtime-smol` / `runtime-async-global-executor` replacing async-std [Δ] | Sync is blocking; diesel-async rides tokio-postgres |
| Error detail | `DbError`: `code()` (SQLSTATE), `constraint()` (covers indexes), `table`, `column`, `schema`, `detail`, `hint` ([DbError](https://docs.rs/tokio-postgres/latest/tokio_postgres/error/struct.DbError.html)) | `PgDatabaseError`: same field set ([docs](https://docs.rs/sqlx/latest/sqlx/postgres/struct.PgDatabaseError.html)) | `DatabaseErrorInformation::sqlstate` on every server error [Δ] ([PgConnection](https://docs.rs/diesel/latest/diesel/pg/struct.PgConnection.html)) |
| Notices | `AsyncMessage` / `Notification` types exist; delivery semantics [U] | LISTEN/NOTIFY supported; no notice API found [U] | `notifications_iter` / `notifications_stream` |

**Newcomers** (all self-described; adoption not verified):

- `xitca-postgres` 0.4.0 depends on rust-postgres types, has a built-in pool with pipelining and a blocking API, and documents "no built-in back-pressure" ([docs](https://docs.rs/xitca-postgres/latest/xitca_postgres/)).
- `qail-pg` 1.3.x is an AST-first driver with self-reported benchmarks ([docs](https://docs.rs/crate/qail-pg/1.3.6)).
- `resolute` is a pure-Rust driver with a retry module treating 40001/40P01 as transient ([source](https://docs.rs/crate/resolute/0.4.0/source/src/retry.rs)) [U].

**What ORMs build on:**

- SeaORM 2.0.4 (2.0.0 shipped 2026-07) builds on sqlx 0.9 ([migration guide via blog](https://www.sea-ql.org/blog/)) [Δ].
- diesel-async wraps `tokio_postgres::Client`. Sync Diesel takes libpq-format URLs; the pq-sys dependency was not on the fetched page [U].
- Tokio's Toasty 0.11 depends on `tokio-postgres`, with optional rust_decimal, bigdecimal, jiff 0.2 and rustls ([Cargo.toml](https://raw.githubusercontent.com/tokio-rs/toasty/main/crates/toasty-driver-postgresql/Cargo.toml)).
- 90-day downloads: sqlx 65M, tokio-postgres 31M, diesel 14M, diesel-async 7.5M, sea-orm 6.8M (crates.io API).

## 2. Sync vs async public API

**Expectations.** No primary source was found stating what users expect; this is inferred from practice [U].

- New data libraries are async-first on tokio: sqlx, SeaORM, Toasty, the official Spanner client.
- Sync remains heavily used: Diesel's sync API has about twice diesel-async's downloads.
- The 2025 State of Rust survey says async closures are "very popular and often used" ([survey](https://blog.rust-lang.org/2026/03/02/2025-State-Of-Rust-Survey-results)).

**Ways to offer both:**

| Technique | Example | Cost |
|---|---|---|
| Blocking wrapper over a private runtime | `postgres`: "lightweight wrapper over tokio-postgres", holds a tokio `Runtime` and blocks on futures ([docs](https://docs.rs/postgres/latest/postgres/)) | Pulls tokio into sync users. `reqwest::blocking` (0.13.5) "must not be executed within an async runtime, or it will panic" ([docs](https://docs.rs/reqwest/latest/reqwest/blocking/index.html)) |
| Async wrapper over sync | diesel-async `SyncConnectionWrapper` | Thread hop per call; fixed a panic on dropped futures in 0.8.0 |
| `maybe-async` 0.2.11 | Proc macro strips `async`/`await` under `is_sync` ([docs](https://docs.rs/maybe-async/latest/maybe_async/)) | One mode per build; docs warn conflicting async/blocking dependents "can fail compilation" |
| Source generation | `sea-orm-sync`: a script rewrites the async source into a second crate, removing `async`, `Send + Sync` bounds, `Stream`→`Iterator`; rusqlite only [Δ] ([blog list](https://www.sea-ql.org/blog/)) | Two published crates; build tooling to maintain |
| Sans-IO core | Microsoft M-IMPL-IO ([guidelines](https://microsoft.github.io/rust-guidelines/guidelines/checklist/index.html)); [Firezone write-up](https://firezone.dev/blog/sans-io) | Hand-written state machines; easier for protocols than for an ORM session layer |

Microsoft's guidelines also show per-runtime constructors (`builder_tokio`, `builder_smol`) behind features ([UX](https://microsoft.github.io/rust-guidelines/guidelines/libs/ux/index.html)).

**Stable Rust is 1.100.1** (2026-11-27; 1.100.0 on 2026-11-12) ([releases](https://blog.rust-lang.org/releases/)).

| Feature | Status |
|---|---|
| Async closures, `AsyncFn*` | Stable since 1.85 ([post](https://blog.rust-lang.org/2025/02/20/Rust-1.85.0/)) |
| `async fn` in traits | Stable since 1.75 [U, not re-fetched] |
| `dyn` with async fn traits | Unstable experiment; RFC and stabilisation unchecked ([#133119](https://github.com/rust-lang/rust/issues/133119)) |
| Return-type notation | Unstable; marked blocked on 2026-12-01 ([#109417](https://github.com/rust-lang/rust/issues/109417)) |
| `AsyncDrop` | Unstable; dyn case unhandled as of 2026-07 ([#126482](https://github.com/rust-lang/rust/issues/126482)) |
| `gen` blocks | Unstable; open soundness issues; `gen` keyword reserved in 2024 ([#117078](https://github.com/rust-lang/rust/issues/117078)) |
| Let-chains | Stable since 1.88 (edition 2024); `if let` match guards added in 1.95 [Δ] ([1.95](https://blog.rust-lang.org/2026/04/16/Rust-1.95.0/)) |
| Trait upcasting | Stable since 1.86 [U, not re-fetched] |
| Type-alias-impl-trait | Unstable; blocked on the next trait solver since 2026-01 ([#63063](https://github.com/rust-lang/rust/issues/63063)) |

Also new in 1.100 [Δ]: the never type `!` is stable, and `core::mem::DropGuard` runs a closure on every exit path ([1.100](https://blog.rust-lang.org/2026/11/12/Rust-1.100.0/)).

## 3. Pooling

| | deadpool 0.13.1 / deadpool-postgres 0.15.0 (2026-12-02) | bb8 0.9.1 (2025-11) | sqlx `Pool` 0.9.1 | mobc 0.9.0 (2025-06) |
|---|---|---|---|---|
| Sizing, timeouts | `max_size`; separate wait/create/recycle timeouts; `queue_mode` ([PoolBuilder](https://docs.rs/deadpool/latest/deadpool/managed/struct.PoolBuilder.html)) | `max_size` 10, `min_idle`, `connection_timeout` 30s, `max_lifetime` 30min, `idle_timeout` 10min ([Builder](https://docs.rs/bb8/latest/bb8/struct.Builder.html)) | `max/min_connections`, `acquire_timeout`, `max_lifetime`, `idle_timeout`; FIFO-fair acquire ([Pool](https://docs.rs/sqlx/latest/sqlx/struct.Pool.html)) | `max_open` and others ([docs](https://docs.rs/mobc/latest/mobc/)); 232k recent downloads |
| Health, recycling | `RecyclingMethod`: `Fast` (`is_closed` only, default), `Verified` (test query), `Clean`, `Custom(sql)` ([docs](https://docs.rs/deadpool-postgres/latest/deadpool_postgres/enum.RecyclingMethod.html)) | `test_on_check_out` (default true) calls `is_valid`; `has_broken` | `test_before_acquire` (default true) | `Manager::check` |
| Lifecycle hooks | `post_create`, `pre_recycle`, `post_recycle` | `CustomizeConnection::on_acquire`, which runs only right after `connect`, not per checkout ([docs](https://docs.rs/bb8/latest/bb8/trait.CustomizeConnection.html)) | `after_connect`, `before_acquire` (→ bool), `after_release` (→ bool) ([PoolOptions](https://docs.rs/sqlx/latest/sqlx/pool/struct.PoolOptions.html)) | None seen |
| Extras | Per-connection statement cache; `GenericClient` over client and transaction | `State`, `Statistics` | `set_connect_options` changes options for future connections only | — |

`RecyclingMethod::Clean` is relevant to role and session reset. It runs:

```sql
CLOSE ALL; SET SESSION AUTHORIZATION DEFAULT; RESET ALL; UNLISTEN *;
SELECT pg_advisory_unlock_all(); DISCARD TEMP; DISCARD SEQUENCES;
```

The docs describe it as like `DISCARD ALL` but keeping prepared statements.

**Bring-your-own-pool shapes:**

- Pool-side traits: deadpool `Manager { create, recycle, detach }` ([docs](https://docs.rs/deadpool/latest/deadpool/managed/trait.Manager.html)); bb8 `ManageConnection { connect, is_valid, has_broken }` ([docs](https://docs.rs/bb8/latest/bb8/trait.ManageConnection.html)). Neither is dyn-compatible.
- Library-side abstraction over "a thing that runs queries": tokio-postgres `GenericClient`, sqlx `Executor`/`Acquire`, SeaORM `ConnectionTrait`.
- Adapter features: diesel-async ships `deadpool`, `bb8`, `mobc`, `r2d2` feature flags over one `pooled_connection` module ([docs](https://docs.rs/diesel-async/latest/diesel_async/)).

## 4. Transaction API idioms

### Closure-based signatures

| Library | Closure bound | Retries? |
|---|---|---|
| sqlx `Connection::transaction` | `for<'c> FnOnce(&'c mut Transaction<'_, DB>) -> Pin<Box<dyn Future + Send + 'c>>` ([docs](https://docs.rs/sqlx/latest/sqlx/trait.Connection.html)) | No |
| SeaORM 2.0 `transaction` | `for<'c> FnOnce(&'c Self::Transaction) -> Pin<Box<dyn Future + Send + 'c>>` ([docs](https://docs.rs/sea-orm/latest/sea_orm/trait.TransactionTrait.html)) | None seen |
| Diesel (sync) | `FnOnce(&mut Self) -> Result<T, E>`, `E: From<Error>` ([docs](https://docs.rs/diesel/latest/diesel/connection/trait.Connection.html)) | No; docs only say rollback is attempted on serialization failure |
| diesel-async 0.10 [Δ] | `for<'r> F: AsyncFnOnce(&'r mut Self) -> Result<R, E> + AsyncFunc<&'r mut Self, Result<R, E>, Fut: Send> + Send` ([docs](https://docs.rs/diesel-async/latest/diesel_async/trait.AsyncConnection.html)) | No |
| FoundationDB 0.11 `run` | `Fn(RetryableTransaction, MaybeCommitted) -> Fut` ([docs](https://docs.rs/foundationdb/latest/foundationdb/struct.Database.html)) | Yes, until a non-retryable error; can retry indefinitely unless `RetryLimit`/`Timeout` is set |
| Firestore 0.67 `run_transaction` | `for<'b> Fn(FirestoreDb, &'b mut FirestoreTransaction<'_>) -> BoxFuture<'b, Result<T, BackoffError<E>>>` ([docs](https://docs.rs/firestore/latest/firestore/struct.FirestoreDb.html)) | Yes; 4 retries by default, exponential backoff, optional elapsed-time cap |
| google-cloud-spanner 0.35 `TransactionRunner::run` [Δ] | `AsyncFnMut(ReadWriteTransaction) -> Result<T>` ([docs](https://docs.rs/google-cloud-spanner/latest/google_cloud_spanner/transaction/struct.TransactionRunner.html)) | Yes, per `TransactionRetryPolicy`; defaults not on the page |

Observations:

- Before 1.85, borrowing the transaction forced `for<'c>` plus a boxed future (sqlx, SeaORM, Firestore) or the `scoped_futures` crate. diesel-async 0.9.0 (2026-04) replaced that with real async closures: `conn.transaction(async |conn| …)` ([changelog](https://raw.githubusercontent.com/weiznich/diesel_async/main/CHANGELOG.md)).
- `AsyncFn*` fixes the borrow, but not the `Send` bound on the returned future. Return-type notation is unstable, so diesel-async adds a helper trait (`AsyncFunc<…, Fut: Send>`). Spanner passes an owned handle and shows no `Send` bound.
- Retry requires a re-invocable closure. Every retrying API uses `Fn` or `AsyncFnMut`; every non-retrying one uses `FnOnce` or `AsyncFnOnce`.
- FoundationDB passes `MaybeCommitted` and Firestore distinguishes `Transient`/`Permanent`, so the closure can participate in idempotence and retry decisions.

```rust
// Spanner, stable async closure, automatically retried
let runner = database_client.read_write_transaction().build();
let result = runner.run(async |transaction| { /* reads, DML */ Ok(counts) }).await?;
```

### RAII guards without `AsyncDrop`

- tokio-postgres: "Transactions will implicitly roll back when dropped." `Drop` is synchronous and calls a private rollback on the client; `rollback().await` is the variant that returns errors ([source](https://raw.githubusercontent.com/rust-postgres/rust-postgres/master/tokio-postgres/src/transaction.rs)).
- sqlx: `Drop` calls `start_rollback`, which queues a rollback for "the next asynchronous invocation of the underlying connection (including if the connection is returned to a pool)" ([source](https://raw.githubusercontent.com/launchbadge/sqlx/main/sqlx-core/src/transaction.rs)). 0.9.x fixed transactions dropped or cancelled during `BEGIN`.
- Firestore: drop only logs a warning; the server-side transaction stays open until expiry.

### Automatic retry on 40001/40P01

None of tokio-postgres, sqlx, Diesel or diesel-async document a built-in retry; none was seen in SeaORM's transaction docs.

- PostgreSQL says to retry 40001 unconditionally, "may" retry 40P01, and that 23505/23P01 need care. It must be "the complete transaction, including all logic", and may need many attempts ([PG 18](https://www.postgresql.org/docs/18/mvcc-serialization-failure-handling.html)).
- CockroachDB points to per-language helpers and lists none for Rust ([reference](https://docs.cockroachlabs.com/docs/stable/transaction-retry-error-reference)).
- AWS's Aurora DSQL sqlx connector has opt-in `retry_on_occ(&config, || async { … })`: default 3 attempts, exponential backoff with jitter, and a warning that the whole closure re-runs ([AWS docs](https://docs.aws.amazon.com/aurora-dsql/latest/userguide/SECTION_program-with-dsql-connector-for-rust-sqlx.html)) [Δ].
- `cratestack-sqlx` has `run_in_isolated_tx` with 3 retries on 40001/40P01 ([source](https://docs.rs/crate/cratestack-sqlx/0.3.5/source/src/isolation.rs)) [U, search snippet].
- Generic retry crates: `backon` 1.7.0 has `.retry(ExponentialBuilder)`, `.when(|e| …)`, `.notify(…)`, pluggable sleepers including a blocking one ([docs](https://docs.rs/backon/latest/backon/)); `tokio-retry` 0.3.2.

### Read-only and isolation level

- tokio-postgres: `build_transaction().isolation_level(..).read_only(bool).deferrable(bool).start()` ([docs](https://docs.rs/tokio-postgres/latest/tokio_postgres/struct.TransactionBuilder.html)).
- Diesel and diesel-async: `build_transaction().read_only().serializable().deferrable().run(..)` ([docs](https://docs.rs/diesel-async/latest/diesel_async/pg/struct.TransactionBuilder.html)).
- sqlx: raw SQL through `begin_with(statement)`; errors if already in a transaction.
- SeaORM: `TransactionOptions { isolation_level, access_mode, sqlite_transaction_mode }`; four isolation variants ([docs](https://docs.rs/sea-orm/latest/sea_orm/struct.TransactionOptions.html)).

### Nesting

Savepoints everywhere: tokio-postgres `transaction()`/`savepoint(name)`, sqlx (depth-tracked), Diesel ("savepoints will be used instead"), SeaORM ("nested transactions via SAVEPOINTs"). No "join the outer transaction" mode was found.

## 5. Primary/replica routing hooks

- **tokio-postgres:** multiple hosts tried in turn; `target_session_attrs` (`read-write`; `ReadOnly` since 0.7.11); `load_balance_hosts = random`; `connect_timeout` per address ([Config](https://docs.rs/tokio-postgres/latest/tokio_postgres/config/struct.Config.html)). deadpool-postgres re-exports these and adds a `Connect` trait returning `(Client, JoinHandle)` for custom connection logic ([docs](https://docs.rs/deadpool-postgres/latest/deadpool_postgres/trait.Connect.html)).
- **sqlx:** `PgConnectOptions` documents a single `host`/`hostaddr`/`port`; no multi-host or `target_session_attrs`.
- **SeaORM, Diesel:** no built-in read/write splitting found [U]. Community crates wrap separate read and write connection types.
- **AWS Advanced Wrapper:** exists for JDBC, Python, Node.js, Go, .NET, Ruby and ODBC. **No Rust wrapper is listed** ([index](https://aws.github.io/aws-advanced-drivers)).
- **RDS IAM auth:** `aws-sdk-rds` 1.167.0, `auth_token::AuthTokenGenerator::new(Config).auth_token(&SdkConfig) -> Result<AuthToken, BoxError>`; config builder takes `hostname`, `port`, `username` ([docs](https://docs.rs/aws-sdk-rds/latest/aws_sdk_rds/auth_token/struct.AuthTokenGenerator.html)).
- **Aurora DSQL:** `aws-sdk-dsql` 1.84.0 has `db_connect_auth_token` and `db_connect_admin_auth_token` ([docs](https://docs.rs/aws-sdk-dsql/latest/aws_sdk_dsql/auth_token/struct.AuthTokenGenerator.html)). The `aurora-dsql-sqlx-connector` crate (announced 2026-03) refreshes pool tokens in a background task at 80% of token lifetime [Δ].

**Hook shapes seen:**

1. Connection factory trait: deadpool `Manager`, deadpool-postgres `Connect`, bb8 `ManageConnection`.
2. Mutable connect options plus pool callbacks: sqlx `set_connect_options`, `after_connect`, `before_acquire`, `after_release`.
3. Credential provider trait: `aws-credential-types` 1.3.1 `ProvideCredentials::provide_credentials(&self) -> future::ProvideCredentials<'_>`, with `SharedCredentialsProvider` for type erasure ([docs](https://docs.rs/aws-credential-types/latest/aws_credential_types/provider/index.html)).
4. Wrapper crate over the core's public types, as the DSQL connector does over sqlx.

Tower-style layers were not found in any Postgres client surveyed [U].

## 6. Request-scoped principal propagation

| Idiom | Evidence | Trade-off |
|---|---|---|
| Explicit parameter or context | Microsoft M-PARAMETER-CONSISTENCY puts ubiquitous parameters last ([UX](https://microsoft.github.io/rust-guidelines/guidelines/libs/ux/index.html)) | Compiler-enforced presence; verbose signatures |
| `tokio::task_local!` | Value set with `scope(value, future)`; `with`/`get` panic when unset, `try_with` returns `AccessError`; no lazy init ([LocalKey](https://docs.rs/tokio/latest/tokio/task/struct.LocalKey.html)) | Ambient; tokio-only; absence is a runtime error. `tenaxum` notes it "does not cross `tokio::spawn`" and ships helpers for that |
| Extension maps (`http::Extensions`) | `tenaxum` 0.2.0: auth layer inserts `TenantId` into request extensions, middleware moves it to a task-local ([docs](https://docs.rs/tenaxum/latest/tenaxum/)) | Type-keyed, runtime lookup; an HTTP-layer concept [U for the `http` crate docs] |
| `tracing` span fields | Not fetched [U] | Observability only; not readable as program state |

**Postgres mechanics:**

- `SET LOCAL ROLE` follows `SET LOCAL` scoping. The session user needs the `SET` option on the target role. `current_user` changes; `session_user` does not. `SET ROLE` cannot be used inside a `SECURITY DEFINER` function, and does not apply the role's `ALTER ROLE` settings ([SET ROLE](https://www.postgresql.org/docs/18/sql-set-role.html)).
- `set_config(name, value, is_local => true)`: "the new value will only apply during the current transaction" ([docs](https://www.postgresql.org/docs/18/functions-admin.html)).

**Rust prior art and pool hygiene:**

- `tenaxum` offers per-transaction `begin_tenant` (`SET LOCAL`) and pool-hook scoping (set on checkout, reset on release). It warns that superusers bypass RLS and tables need `FORCE ROW LEVEL SECURITY`.
- Transaction-local settings clean themselves at commit or rollback. Session-level `SET` persists on the pooled connection ([Encore article](https://encore.dev/articles/postgres-row-level-security-multi-tenant), secondary source).
- Reset mechanisms: deadpool-postgres `RecyclingMethod::Clean` or `Custom`; sqlx `after_release` / `before_acquire`.

```sql
BEGIN;
SET LOCAL ROLE app_end_user;                          -- reverts at COMMIT/ROLLBACK
SELECT set_config('app.principal_id', $1, true);      -- transaction-local
```

## 7. Error design

**Guidance:**

- Rust API Guidelines C-GOOD-ERR: implement `std::error::Error`; be `Send + Sync` (and `'static` for trait objects); never use `()`; `Display` lowercase without trailing punctuation ([guidelines](https://rust-lang.github.io/api-guidelines/interoperability.html)).
- Microsoft M-ERRORS-CANONICAL-STRUCTS: errors are situation-specific *structs* with a backtrace and optional cause; an internal `ErrorKind` "should not be exposed directly", only through `is_xxx()` methods. M-FROM-ERROR prefers `From` over `map_err` ([UX](https://microsoft.github.io/rust-guidelines/guidelines/libs/ux/index.html)).
- Google's guide: `#[non_exhaustive]` on public enums and structs used across team boundaries ([guide](https://google.github.io/styleguide/rustguide.html)).

**Practice, which is split:**

- Opaque struct with accessors: `tokio_postgres::Error` has `code() -> Option<&SqlState>`, `as_db_error()`, `is_closed()` ([docs](https://docs.rs/tokio-postgres/latest/tokio_postgres/error/struct.Error.html)).
- Public `#[non_exhaustive]` kind enum plus predicates: sqlx `ErrorKind` (five constraint kinds and `Other`) with `is_unique_violation()` and similar ([docs](https://docs.rs/sqlx/latest/sqlx/error/enum.ErrorKind.html)). Diesel `DatabaseErrorKind` includes `SerializationFailure`, `ReadOnlyTransaction`, `ClosedConnection` ([docs](https://docs.rs/diesel/latest/diesel/result/enum.DatabaseErrorKind.html)).
- Derive crates: `thiserror` 2.0.21, `snafu` 0.9.2.

**"Is this retriable":**

- Neither sqlx nor tokio-postgres exposes a retryable predicate; callers match SQLSTATE.
- AWS models it as a classification enum, `aws_smithy_types::retry::ErrorKind` (`TransientError`, `ThrottlingError`, `ServerError`, `ClientError`), `#[non_exhaustive]` ([docs](https://docs.rs/aws-smithy-types/latest/aws_smithy_types/retry/enum.ErrorKind.html)).
- Firestore makes the closure return `BackoffError::Transient` or `Permanent`. FoundationDB uses a `TransactError` trait bound. `backon` takes a predicate via `.when(..)`.

**Stable code plus accumulated issues.** SQLSTATE strings are the de facto stable code in all three drivers. For accumulation, `garde` 0.23.0 threads a `&mut Report` through nested validation and renders path-qualified messages such as `username: length is lower than 3` ([docs](https://docs.rs/garde/latest/garde/)). No primary guidance was found on a stable code registry for library-defined (non-SQLSTATE) errors [U].

## 8. Platform coding standards and tooling

### Prior art

- **Rust API Guidelines checklist** — 11 sections (Naming through Necessities), items such as C-CONV, C-COMMON-TRAITS, C-GOOD-ERR, C-SEND-SYNC, C-SEALED, C-STRUCT-PRIVATE, C-BUILDER, C-DEBUG, C-STABLE. No status statement on the page ([checklist](https://rust-lang.github.io/api-guidelines/checklist.html)).
- **Microsoft Pragmatic Rust Guidelines** — ten groups: Universal, Libraries (Interop, UX, Resilience, Building), Macros, Applications, FFI, Correctness, Performance, Project, Documentation, and an **AI** group (M-DESIGN-FOR-AI, M-SINGLE-ITEM-PATH, M-NO-META-DESIGN-DOCUMENTATION, M-TAUTOLOGICAL-TESTS, M-RUST-SHAPED) [Δ]. Project rules include M-CARGO-WORKSPACE, M-CRATES-FLAT-FOLDER, M-LATEST-EDITION, M-MSRV ([checklist](https://microsoft.github.io/rust-guidelines/guidelines/checklist/index.html)).
- **Rust Style Guide** — 2015/2018/2021 share one style edition; 2024 is current (version-sort, Unicode-aware ordering); a "Rust next" style edition is in progress ([editions](https://doc.rust-lang.org/nightly/style-guide/editions.html)).
- **Google Rust Style Guide** — now public [Δ], covering google3, Android, ChromeOS, Fuchsia and Chrome. Defers to public Rust style unless in conflict. Non-leaf modules hold only declarations and re-exports; glob imports discouraged; `expect` over `unwrap`; generics over `dyn` in libraries; recommends `missing_docs`. Several rules are Chromium-specific (no async, small crates) ([guide](https://google.github.io/styleguide/rustguide.html)). Chromium's page defers to it plus the Rust Style Guide and API Guidelines ([Chromium](https://chromium.googlesource.com/chromium/src/+/HEAD/styleguide/rust/rust.md)).
- **Comprehensive Rust, "Idiomatic Rust"** — API design foundations, type-system patterns (newtype, typestate, RAII, token types), borrow checker, polymorphism, error handling; marked under active development ([course](https://google.github.io/comprehensive-rust/idiomatic/welcome.html)).
- **Fuchsia** — rustfmt with few custom settings, warnings as errors, separate pages for unsafe and external crates ([Fuchsia](https://fuchsia.dev/fuchsia-src/development/languages/rust)).
- **Embark Studios lints** — "standard lints v6 for Rust 1.55+": `-Dunsafe_code`, `clippy::all`, about 70 cherry-picked pedantic/restriction lints (`dbg_macro`, `todo`, `unimplemented`, `map_err_ignore`, `await_holding_lock`, `mem_forget`), plus `future_incompatible`, `nonstandard_style`, `rust_2018_idioms`. Appears unchanged for years ([lints.toml](https://raw.githubusercontent.com/EmbarkStudios/rust-ecosystem/main/lints.toml)).

### Lint configuration

- `[workspace.lints]` with `[lints] workspace = true` per member, respected since 1.74 ([Cargo](https://doc.rust-lang.org/cargo/reference/workspaces.html)). Cargo now has its own `[lints.cargo]` including `missing_lints_inheritance` and `unused_dependencies` (warn by default; does not cover dev-dependencies) [Δ, 1.100] ([Cargo lints](https://doc.rust-lang.org/cargo/reference/lints.html)).
- Clippy's guidance: `pedantic` can be enabled whole with selective allows; `restriction` and `nursery` should be cherry-picked, not enabled whole ([Clippy](https://doc.rust-lang.org/clippy/lints.html)).
- Microsoft's M-STATIC-VERIFICATION baseline ([Universal](https://microsoft.github.io/rust-guidelines/guidelines/universal/index.html)), abridged:

```toml
[lints.rust]
missing_debug_implementations = "warn"
unused_lifetimes = "warn"
[lints.clippy]
cargo    = { level = "warn", priority = -1 }
pedantic = { level = "warn", priority = -1 }   # plus complexity/correctness/perf/style/suspicious
allow_attributes_without_reason = "warn"
clone_on_ref_ptr = "warn"
map_err_ignore = "warn"
undocumented_unsafe_blocks = "warn"
unused_result_ok = "warn"
```

- M-LINT-OVERRIDE-EXPECT: use `#[expect(.., reason = "..")]` rather than `#[allow]`.
- Complexity lints: `too_many_lines` is `pedantic`, `too_many_arguments` is `complexity` ([source](https://raw.githubusercontent.com/rust-lang/rust-clippy/master/clippy_lints/src/functions/mod.rs)). `cognitive_complexity` is in `restriction` in current source, whose docs say it must not be treated as a measurement tool ([source](https://raw.githubusercontent.com/rust-lang/rust-clippy/master/clippy_lints/src/cognitive_complexity.rs)). It is recalled as `nursery` in 2025 [U, Δ].
- `unsafe_code = "forbid"` is the example in Cargo's own workspace-lints docs; sqlx uses `#![forbid(unsafe_code)]` outside SQLite.

### Tools

Latest versions are from crates.io.

| Purpose | Tool |
|---|---|
| Licences, bans, advisories, sources | `cargo-deny` 0.22.3 (2026-12-03) |
| Advisories | `cargo-audit` 0.23.0 |
| Semver violations | `cargo-semver-checks` 0.52.0 (2026-12-02) |
| Public API listing and diff | `cargo-public-api` 0.53.0 |
| Feature powerset, per-crate checks | `cargo-hack` 0.6.46 |
| Test runner | `cargo-nextest` 0.9.152 |
| Coverage | `cargo-llvm-cov` 0.9.2 |
| Mutation testing | `cargo-mutants` 27.1.0 |
| Unused dependencies | `cargo-machete` 0.10.1, `cargo-udeps` 0.1.61, now overlapping Cargo's built-in lint |
| README from crate docs | `cargo-rdme` 2.2.3 |
| Module graph | `cargo-modules` 0.28.0: `dependencies --acyclic` fails on cycles, `orphans --deny`; no allowed-direction rules ([README](https://raw.githubusercontent.com/regexident/cargo-modules/main/README.md)) |
| Crate graph | `cargo-depgraph` 1.6.0, last released 2023-12 |

Microsoft's gate list is compiler lints, clippy, rustfmt, cargo-audit, cargo-hack, cargo-udeps and miri. Miri itself was not fetched [U]. No dedicated tool was found for declaring allowed dependency directions; workspace crate boundaries remain the compiler-enforced mechanism [U].

### MSRV, resolver, edition

- Resolver 3 is the default for edition 2024 (needs 1.84+) and prefers dependency versions compatible with the declared `rust-version`. Results are heuristic in workspaces with mixed MSRVs ([resolver](https://doc.rust-lang.org/cargo/reference/resolver.html)).
- Current library MSRVs: tokio-postgres 1.85, diesel 1.88, sqlx 0.9 cycle 1.94.
- Edition 2024 (1.85, 2025-02-20) is the latest. No newer edition exists; a 2027 edition is discussed but no official schedule was found [U] ([edition guide](https://doc.rust-lang.org/edition-guide/rust-2024/index.html), [internals thread](https://internals.rust-lang.org/t/we-have-only-two-years-to-prepare-the-rust-2027-edition/22494)).
- Cargo 1.100 added `global-min-publish-age` (dependency cooldown) and 1.97 added `CARGO_BUILD_WARNINGS=deny` for CI [Δ].

### Conventions for AI agents and contributors

- Microsoft's AI guideline group (above).
- sqlx added an `AI_POLICY.md` restricting agent-authored PRs in 0.9.1 [Δ].
- `rig`'s `AGENTS.md` shows one shape: focused per-crate nextest commands, a single `xtask verify` gate, workspace clippy forbidding `unwrap`/`expect`/`todo`, test-layout checks, doc-length rules, "do not commit unless asked" ([file](https://raw.githubusercontent.com/0xPlaygrounds/rig/HEAD/AGENTS.md)).
- Community templates converge on `cargo fmt --check`, `cargo clippy -- -D warnings`, `cargo nextest run` as the done-criteria [U, secondary].

## Not verified

- sqlx: absence of pipelining, cancellation and a notice API is inferred from doc pages that do not mention them.
- Diesel sync: libpq/pq-sys basis, TLS behaviour and bigdecimal support.
- tokio-postgres: notice delivery semantics; `bigdecimal`/`fraction` integrations; range support via third-party crates.
- SeaORM and Diesel read/write splitting: search-only.
- diesel-async's `AsyncFunc` helper: the bound is in the published signature, but the trait's own doc page returned 404.
- "What users expect" in section 2 is inference from ecosystem practice and download counts.
- 2026 Rust project goals for RTN, async drop, AFIDT and the next edition: the goals site moved to `goals.rust-lang.org` and individual goal pages were not reached; feature status comes from the tracking issues.
- deadpool-postgres 0.14.2's date is 2025-08-26 in its changelog and 2026-08-26 in the crates.io reading; 0.15.0 (2026-12-02) is consistent in both.
- AFIT (1.75) and trait upcasting (1.86) versions are from memory, not re-fetched.
