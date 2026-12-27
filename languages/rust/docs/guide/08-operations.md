# Operations

The shop works. This chapter prepares it for production: seeing what it does, reading from
a replica, and deciding what must be there for it to start.

## Add telemetry

Telemetry is a crate of its own. Add it and a subscriber to the `[dependencies]` of
`Cargo.toml`, with the same `git` and `tag` as the others:

```toml
parallax-telemetry = { git = "https://github.com/davidsunglee/parallax", tag = "rust-v0.1.0" }
tracing-subscriber = "0.3"
```

`Telemetry` writes logs and spans through `tracing` and metrics through `metrics`. Without
something to receive them they go nowhere. For logs, call
`tracing_subscriber::fmt::init();` as the first line of `main`. It prints them, and the
environment variable `RUST_LOG` chooses which. Metrics need a recorder, such as
the one of a Prometheus exporter.

## Add a reader

If the database has a replica, reads can go there and leave the writer its capacity. This
function takes the endpoint of each, and it also adds the telemetry:

<!-- example: operations-reader -->
```rust
use std::error::Error;

use parallax::{Database, ReadPolicy, ScopedDatabase};
use parallax_postgres::{PostgresAdapter, PostgresBinding, PostgresEndpoint};
use parallax_telemetry::Telemetry;

async fn open(
    writer: PostgresEndpoint,
    reader: PostgresEndpoint,
) -> Result<Database, Box<dyn Error>> {
    let adapter = PostgresAdapter::builder(writer).reader(reader).build();
    let binding = PostgresBinding::default().default_schema("shop");
    let database = Database::connect(adapter, crate::shop::model()?, binding)
        .add_lifecycle_provider(Telemetry::new())
        .await?;
    Ok(database)
}

fn for_pages(db: &ScopedDatabase) -> Result<ScopedDatabase, parallax::Error> {
    db.with_read_policy(ReadPolicy::ReaderPreferred)
}

fn for_reports(db: &ScopedDatabase) -> Result<ScopedDatabase, parallax::Error> {
    db.with_read_policy(ReadPolicy::ReaderOnly)
}
```
<!-- /example -->

Make the reader's `PostgresEndpoint` as you made the writer's, with its own connection
string and the same login. It gets a pool of its own.

**Adding a reader moves your reads.** Unless you choose otherwise, `db.find(..)` and the
other reads outside a transaction then go to the reader, and so does `read_only`. `transact`
always uses the writer. A replica runs a little behind, so a read just after a write may not
find it.

A replica cannot run a transaction at `Serializable`. If you use `read_only` at that level,
run it on the writer, with the policy `WriterOnly` from the next section. Otherwise it can
be refused with the code `reader-isolation-unsupported`.

## Choose what happens when the reader is down

A **read policy** says where the reads of a scope go:

| `ReadPolicy` | Where reads go | When the reader cannot be reached |
|---|---|---|
| `ReaderOnly`, the default with a reader | the reader | a read fails |
| `ReaderPreferred` | the reader, if it can serve them | a read can move to the writer |
| `WriterOnly`, the default without one | the writer | nothing changes |

`for_pages` asks for `ReaderPreferred`: customers should see the shop, even if the writer
has to do more. `for_reports` asks for `ReaderOnly`: a report can wait, and must not slow
the writer down. While the reader is down, a report can fail with the kind `Unavailable` and
the code `connection-unavailable`. The pages can still be read from the writer.

`with_read_policy` returns a `Result`, because a scope cannot use a reader that was never
set up. For a read that must see the latest write, use `WriterOnly`.

**`ReaderPreferred` does not make every read succeed.** A read can move to the writer while
Parallax gets it a connection, for example when the reader refuses one. A query that already
runs on the reader stays there, and can fail with it. A stream outside a transaction gets a
connection for each page. So it can begin on the reader and go on from the writer.

An address that does not answer at all can take up half of the time allowed for getting a
connection, and then the read can fail too. To move on instead, put a short
`connect_timeout` in the connection string of the reader.
[Connecting](../../spec/execution.md#connecting) has the details, and [Read
routing](../../../../core/spec/m-execution.md#read-routing) has the exact rules.

## Notice a missing reader

The connection to the writer has to work, or `Database::connect` fails. A reader is
different. If it cannot be reached at startup, the service starts without it and checks it
when a read first asks for it. This is called a **deferred** reader. It lets you restart the
service while the replica is down. Other mistakes still make `Database::connect` fail, such
as a reader that logs in as someone else than the writer.

It also hides a mistake. A wrong host name looks just like a replica that is down, but
never comes back.

**Without telemetry, nothing tells you at startup.** Parallax does not write to the log by
itself. It reports to the lifecycle providers you add. With `ReaderPreferred` you may not
notice later either, because the writer can answer the reads while the reader stays away.

With `.add_lifecycle_provider(Telemetry::new())`, the service logs a warning when it starts
without its reader. The record has the target `parallax::resources`, and
`parallax.readiness` is `pending`. The first read that gets a connection to the reader
checks it. If the reader passes, there is a second record, with `verified`. If the check
cannot finish, the reader stays `pending`, and the next read checks it again. Alert on a
`pending` that no `verified` follows.

**Keep the level `INFO` for that target.** `pending` is a warning, but `verified` is only
`INFO`. If you collect warnings alone, a reader that came back still looks missing.

A record with `refused` is also a warning. The reader logs in as someone else than the
writer, or its answers cannot be read as they should be. That does not heal, and
`ReaderPreferred` does not get around it. Correct the setup and start again.

## Require the reader

If the service is of no use without its reader, let it fail at startup:

<!-- example: operations-required -->
```rust
use std::error::Error;

use parallax::Database;
use parallax_postgres::{PostgresAdapter, PostgresBinding, PostgresEndpoint, ReaderStartup};
use parallax_telemetry::Telemetry;

async fn open_with_reader(
    writer: PostgresEndpoint,
    reader: PostgresEndpoint,
) -> Result<Database, Box<dyn Error>> {
    let adapter = PostgresAdapter::builder(writer)
        .reader(reader)
        .reader_startup(ReaderStartup::Required)
        .build();
    let binding = PostgresBinding::default().default_schema("shop");
    let database = Database::connect(adapter, crate::shop::model()?, binding)
        .add_lifecycle_provider(Telemetry::new())
        .await?;
    Ok(database)
}
```
<!-- /example -->

If the reader cannot be reached, `Database::connect` now fails with the kind `Unavailable`
and the code `database-not-ready`, and the message names the reader. Your deployment sees
that the new version does not start. The price is that you cannot restart while the replica
is down.

This is about startup alone. A reader that goes down later is handled by the read policy.

## Watch the pool

Each endpoint has a pool of connections. Set its size on the endpoint, with `.max_size(n)`
and `.min_size(n)`. When all of them are in use, work waits for one, up to 15 seconds unless
you set `.acquire_timeout(..)` on the adapter's builder.

To watch the pools, take `telemetry.pool_gauges()` before you hand the telemetry over, and
call `record()` on it each time metrics are collected. [Logs, spans and
metrics](../../spec/execution-lifecycle.md#logs-spans-and-metrics) describes the signals,
and [Connecting](../../spec/execution.md#connecting) covers TLS, credentials and the rest of
the setup.

This is the end of the guide. The [Rust binding](../../spec/rust.md) is the place to
look things up, and the [release notes](../releases.md) say what changes from one
release to the next.
