# Database-backed prototype findings for a Rust binding

Gathered 2026-12-04 against PostgreSQL 18.6 in a throwaway container, with
`rustc 1.100.1`, no TLS, and a non-superuser login that is a member of one test
role. Server state was read from `pg_stat_activity` on a separate superuser
connection. Two stacks were compared: `tokio-postgres` 0.7.19 with
`deadpool-postgres` 0.15.0, and `sqlx` 0.9.1. Other versions resolved:
tokio 1.54.1, rust_decimal 1.43.0, bigdecimal 0.4.11, pg_bigdecimal 0.1.5,
chrono 0.4.45, time 0.3.55, jiff 1.1.0, uuid 1.29.3.

These findings are evidence about how the two stacks behave. They decide
nothing.

## Dropping a future part-way through a transaction

The probe ran `BEGIN`, `SET ROLE`, then `SELECT pg_sleep(5)`, and dropped the
future after 200 ms.

- **Neither driver cancels the statement.** On both stacks the server ran it to
  the end, for the full five seconds.
- **A raw `BEGIN` leaves the connection dirty by default on both stacks.** The
  next holder received it inside the transaction with the role still set.
  sqlx's `is_in_transaction()` reported `false` there, because it reads sqlx's
  own depth counter.
- **Each driver's `Transaction` type rolls back on drop**, queued behind the
  running statement. A role set before `BEGIN` survives that rollback.
- **A role reset can itself be undone.** With the role set before a raw
  `BEGIN`, deadpool's `Clean` recycling reset the role inside the still-open
  transaction, and the next holder's `ROLLBACK` restored it.

What gave a clean connection on reuse:

| Stack | Option | Outcome |
|---|---|---|
| deadpool | `RecyclingMethod::Custom("ROLLBACK; RESET ROLE")`, or a `pre_recycle` hook running it | same backend, after waiting for the statement (4.75 s) |
| deadpool | `Object::take` in a guard's `Drop` | new backend in about 60 ms; the old one ran to completion, so two backends existed for a pool of one |
| deadpool | `Custom("ROLLBACK; DISCARD ALL")` | fails every recycle, so every checkout reconnects |
| deadpool | `Custom("DISCARD ALL")` | cleans, but breaks the statement cache (`26000 prepared statement "s1" does not exist`) |
| sqlx | `after_release` or `before_acquire` hook running `ROLLBACK; RESET ROLE` | same backend, after the wait |
| sqlx | `close_on_drop()` | new backend in about 45 ms; the old one ran to completion |

Dropped between statements, the same options applied without the wait. A
`before_acquire` hook leaves the connection idle in transaction inside the pool
until its next checkout; an `after_release` hook cleans it first.

Per-acquire latency, release build, median of 100, range over six or seven
runs. One hot round trip was about 85 µs on this machine and noise reached 2×.

| deadpool | µs | sqlx, pool of one | µs |
|---|---|---|---|
| `Fast` | under 1 | default | 166–341 |
| `Verified` | 89–196 | `test_before_acquire(false)` | 83–232 |
| `Clean` | 97–173 | `after_release` hook | 208–541 |
| `Custom(ROLLBACK; RESET ROLE)` | 96–164 | `before_acquire` hook | 210–480 |
| `pre_recycle` hook | 90–152 | `before_acquire` hook, no test | 154–416 |
| `Object::take`, reconnect | 1,285–2,044 | `close()`, reconnect | 1,217–5,177 |

deadpool does its work at checkout only. sqlx always pings on release in a
spawned task, and its figures include waiting for that task.

## Cancelling a statement

- **tokio-postgres** exposes `Client::cancel_token()` and
  `CancelToken::cancel_query`, sent over a second connection. The statement
  ended after 202 ms with SQLSTATE 57014. Drop, then cancel, then `ROLLBACK`
  left the same connection clean 206 ms after the statement began.
- **sqlx** has no cancel call; its backend key fields are unused in the source.
  `pg_cancel_backend` on another connection gave the same 57014.

## Failures

Both stacks behaved alike.

- **40001** from a concurrent update at REPEATABLE READ arrives at the
  statement. SERIALIZABLE write skew arrives at `COMMIT`. **40P01** reached one
  side after 1.0 s.
- **After a statement error inside a transaction** the backend is aborted, the
  next statement gets 25P02, and `ROLLBACK` is required. After a failed
  `COMMIT`, or an error in autocommit, the connection is usable as it is.
- **`COMMIT` on an aborted transaction returns success on both drivers.** The
  server answers with the `ROLLBACK` tag, and both result types carry only a
  row count.

How each exposes the detail:

- **tokio-postgres:** `e.code()` gives a `SqlState`; `e.as_db_error()` gives
  `message`, `detail`, `hint`, `constraint`, `table`, `schema`, `column`. A
  unique violation reported its index name through `constraint()`. `Display`
  prints only `db error`.
- **sqlx:** `Error::Database` gives `code()` as a string, `message`,
  `constraint`, `table`, and `kind()` (`UniqueViolation`; `Other` for 40001 and
  40P01). Downcasting to `PgDatabaseError` adds `detail`, `hint`, `schema`,
  `column`.

## A retrying transaction runner

The runner had the signature
`async fn transact<R, E, F>(&self, work: F) -> Result<R, E>` with
`F: AsyncFnMut(&Tx) -> Result<R, E>` and `E: From<Error>`. `Tx` owned the pooled
connection, had `&self` methods, and issued `BEGIN`, `COMMIT` and `ROLLBACK`
itself.

- **It compiles on both stacks and retries correctly.** A serialization failure
  and a deadlock each succeeded on the second attempt with the expected final
  rows.
- **`Send` behaved as in the compiler-only sketch.** Owned captures are `Send`,
  including inside `tokio::spawn` and with owned state mutated across attempts.
  Any borrowed capture is rejected once `Send` is required. `FnMut(Arc<Tx>) ->
  Fut` accepts borrowed captures; `AsyncFnMut(Arc<Tx>)` does not.
- **The runner cannot inspect `E`,** so `Tx` records retryable SQLSTATEs
  itself. It must also record any statement failure, because `COMMIT` reports
  success otherwise: a closure that swallowed a 23505 and returned `Ok` was
  caught only by that record.
- **Interior synchronisation.** tokio-postgres needs none for the connection,
  because `Client` methods take `&self`, and statements started together are
  pipelined: 300 queries took 26.8 ms awaited one by one and 0.84 ms started
  together. `tokio_postgres::Transaction` borrows `&mut Client`, so an owning
  `Tx` cannot hold one. sqlx needed a `tokio::sync::Mutex` around the pooled
  connection, and statements started together were serialised (24.9 ms against
  23.1 ms).
- **After a dropped future** every next checkout was clean under each of these:
  discard the connection (next transaction 62 ms later on a new backend on
  tokio-postgres, 50 ms on sqlx); a spawned `ROLLBACK` (same backend after
  4.8 s on both); a spawned cancel plus `ROLLBACK` (tokio-postgres only: same
  backend, next transaction complete 41 ms after the drop).
- **Dropping without a runtime.** Dropping a sqlx `PoolConnection` with no
  tokio runtime current panics. Dropping a deadpool `Object` does not.

## Per-connection hooks

- **A fresh password for each new physical connection.** deadpool-postgres:
  implement `Connect` and pass it to `Manager::from_connect`; the callback ran
  once per new connection and not on reuse. sqlx has no per-connection
  callback; `Pool::set_connect_options` replaces the options for future
  connections, driven from a refresher task.
- **A role set at checkout and reset at return.** deadpool has no hook on
  return, so the reset before return needed a caller-side guard. sqlx's
  `after_release` resets in the release task and discards on `Ok(false)`;
  `before_acquire` did not run for a connection opened by `acquire()` itself.
  Hooks on neither stack receive a per-checkout argument.
- **Lifetime and idle limits.** sqlx has `max_lifetime` and `idle_timeout`.
  deadpool has neither built in; `Pool::retain` with the object's age and
  last-used metrics covers them.
- **Writer and reader.** Two pools on either stack. tokio-postgres also has
  `target_session_attrs` (`Any`, `ReadWrite`, `ReadOnly`), several hosts, and
  `load_balance_hosts`. sqlx's connect options take one host.

## Types over the binary protocol

| Value | tokio-postgres | sqlx |
|---|---|---|
| 44-digit `numeric` | `rust_decimal` fails; `pg_bigdecimal` and a hand-written `FromSql` succeed; `bigdecimal` has no `FromSql` | `rust_decimal` fails; `bigdecimal` succeeds |
| `'NaN'::numeric` | `rust_decimal` fails; `pg_bigdecimal` and hand-written succeed | both decimal crates fail; raw bytes only |
| `timestamptz` | chrono, time, jiff, `SystemTime` | chrono, time; no jiff feature |
| `'infinity'::timestamptz` | chrono, time, jiff fail; `postgres_types::Timestamp<T>` reports it; `SystemTime` returns a finite value with no error | chrono and time fail; the raw `i64` is reachable |
| `date` | chrono, time, jiff; `Date<T>` covers infinity | chrono, time; infinity fails |
| `jsonb`, `bytea`, `uuid` | `serde_json::Value` and `Json<T>`; `Vec<u8>`; `uuid::Uuid` | the same |

`String` decodes none of `numeric`, `jsonb` or `uuid` on either stack.

Instants finer than a microsecond were checked through tokio-postgres's own
encoders, without a server. PostgreSQL stores microseconds.

- **The encoders drop the extra digits without an error,** for jiff, chrono
  and time alike, and they cut toward the year 2000: 1.999 µs past a second
  was encoded as 1 µs for a 2026 instant and as 2 µs for a 1970 one.
- **`jiff::Timestamp::now()` returned whole microseconds on the macOS host.**
  Linux clocks report nanoseconds; that was not run here.

## Not verified

- TLS, including a cancel request over TLS, and behaviour behind a pooler or
  proxy.
- Real cloud token services; rotation was simulated with `ALTER ROLE`.
- The lifetime, idle and multi-host settings were read from crate source, not
  run.
- sqlx's lack of a cancel call and of a credential callback rests on reading
  its source.
- Latency under concurrency; every loop ran as a single task on a shared
  laptop.
- The `Send` cases were run in full only against the tokio-postgres runner.
