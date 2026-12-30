# Rust execution lifecycle

How an application observes the work a `Database` does. Core's
[Execution Lifecycle](../../../core/spec/m-execution-lifecycle.md) owns the
events, their order, their attribution and what each field means. The
[binding](rust.md) fixes Rust's spellings, including those for unclaimed
features.

## Installing a provider

```rust
use parallax::{BoxError, ExecutionEvent, LifecycleHandler, LifecycleProvider, RootExecution};

struct Metrics(Sender<Duration>);

impl LifecycleProvider for Metrics {
    fn open(&self, _root: &RootExecution) -> Result<Option<Box<dyn LifecycleHandler>>, BoxError> {
        let calls = self.0.clone();
        Ok(Some(Box::new(move |event: &ExecutionEvent<'_>| {
            if let ExecutionEvent::DatabaseCallFinished(call) = event {
                calls.try_send(call.duration())?;
            }
            Ok(())
        })))
    }
}

let database = Database::connect(adapter, model, binding)
    .add_lifecycle_provider(Metrics(sender))
    .await?;
```

- A `Database` holds the providers its request added, in that order, and each
  is asked about each root. `open` answers a handler of its own for the root,
  or `None` to decline it. Adding several is Rust's fan-out, so there is no
  provider that combines others.
- A handler is `Send`, is called through `&mut self` and needs no lock: a root's
  events reach it one at a time. A closure taking `&ExecutionEvent<'_>` is a
  handler. A provider is shared by every root and is `Send + Sync`.
- An event is borrowed for the call, with its statement, binds and diagnostics.
  The compiler refuses a handler that keeps one, so it copies out what it needs.
  Fields are read through methods, and each outcome is an enum to match on.
- Callbacks run synchronously, on the task that runs the operation or wherever
  its future is dropped, and must not block. A handler that has to wait hands
  its work to a channel or a task.
- Each enum an event states without data gives core's spelling as `name()`, such
  as `ReadPurpose`, `Route` and `ConnectionAcquisitionReason`. `ExecutionId`
  prints as its UUID.
- The application writes `parallax::BoxError` with its path, since axum exports
  the same name. No lifecycle name is in the prelude.

## What a read reports

- Preflight ends when the query is planned and the selection it runs under is
  adopted. Planning is deterministic and reaches no database, so a query it
  refuses opens no root. A read never polled opens none either.
- An observed read waits for its connection's
  [release](../../../core/spec/m-db-port.md) before it publishes, so its events
  stand in core's order. A read with no live handler waits on nothing
  ([Identity and options](execution.md#identity-and-options)).
- `find(..).one()` that finds nothing fails its Read with `no-result-found`, as
  it fails its caller.
- A read dropped after its first poll finishes each activity it had started,
  innermost first, with the code `read-abandoned`. An acquisition so dropped
  gives the reason `PreparationFailed` with no route. A release so dropped
  finishes with the outcome it had reached, or as `inspect / not-awaited`, and
  what it later meets goes to `report_resource`.
- A pipeline that answers another number of result sets than it was given
  statements fails every one of its calls with the kind `Internal` and the code
  `read-result-integrity-violated`.

## What a transaction reports

- `transact` and `read_only` each open one root for all their attempts, once
  nesting, the options and the read policy have been judged. One never polled
  opens none.
- An observed attempt waits for its connection's release before it finishes, so
  a transaction answers, or backs off before its next attempt, after that.
- An attempt that failed once it had begun says in which `AttemptPhase` it did,
  and whether the retry policy admits another after it. `retry_eligible()` says
  nothing of the retries that are left, so it is true of the last attempt too,
  and of one whose failed rollback ended the transaction. An attempt that could
  not begin has neither.
- `RollbackFailed` carries what the attempt was rolling back for and what the
  rollback failed with. The caller receives the first, with its type.
- A reservation is a Read under the attempt that needed the key, with a
  connection of its own. One that finds another task refilled the block while it
  waited for that connection makes no Database Call. The Read of a spent sequence
  fails with what the database said, and its caller receives
  `key-sequence-exhausted`.
- A connection's hold starts once it is ready but for its transaction, so it
  overlaps the acquisition for as long as `BEGIN` takes.

A transaction that is dropped, or an operation a closure drops, finishes each
activity it had started, innermost first, with the code
`attempt-rollback-only`:

- What was running decides the outcome: an unfinished acquisition gives
  `BeginFailed`, and an attempt that had begun gives `RolledBack` in the phase it
  was in. An attempt that had already failed reports that failure.
- One dropped while it commits gives `RolledBack` in the phase `Commit`, though
  the commit runs on and may succeed. One dropped after its commit was
  confirmed gives `Committed`.
- One dropped while it backs off fails its invocation alone.
- The connection is given back in the background, so its release finishes as
  `inspect / not-awaited` and what it later meets goes to `report_resource`.
- Ordered writes in flight finish as `Unconfirmed`.

## What a stream reports

- A stream starts at its first poll, once its query is planned, and adopts one
  selection for all its pages. One never polled opens no root, and neither does
  one whose query or page size is refused.
- A stream's `page_size()` is 1024 unless the application set it, and its
  `purpose()` is `Typed` or `Wire`.
- A page is read when the stream is asked for a root and has none left, and its
  roots are handed out after its `StreamPageFinished`. An observed page of a
  standalone stream waits for its connection's release first, as an observed
  read does.
- A stream in a transaction is a child of the attempt. The flush a page waits on
  is the attempt's too, so it starts after the stream and beside it. A stream
  opened on an attempt that can only roll back is refused and reports nothing.
- `Exhausted` is reported by the call that answers `None`. A stream dropped after
  its last root and before that call is `ClosedEarly`.
- An ordinary stream fails at an invalid root, and a checked one hands it out and
  goes on. That failure, any other of a root, and
  `snapshot-stream-continuation-order-not-total` are the stream's own, reported
  after the roots before it. Its page has completed by then.

A stream that is dropped, or whose `try_next()` is dropped while it reads a page,
finishes at once as `ClosedEarly`. The page it was reading fails first, with each
activity under it, as a dropped read's do. The code is `stream-abandoned`, or
`attempt-rollback-only` in a transaction, whose attempt is then
rolled back for a failure of its own and not the stream's. A dropped poll through
`futures_core::Stream`, as `next()` makes, finishes nothing: the page stays open
until the stream is [polled again or dropped](execution.md#dropping-and-deadlines).

## What a pool's source answers

```rust
fn observe_pool(
    &self,
    source: Arc<dyn PoolMetricsSource>,
) -> Result<Option<PoolObservation>, BoxError> {
    let sampler = self.runtime.spawn(sampled_every(self.period, source));
    Ok(Some(PoolObservation::new(AbortOnDrop(sampler))))
}
```

- Awaiting `Database::connect` offers each provider the
  [source](../../../core/spec/m-db-port.md#a-pooling-runtime-publishes-what-it-measures-about-itself)
  of each pool once the adapter is open: on Postgres the writer's, then the
  reader's where there is one, then that of the writer's reservations. Every
  provider is offered a source before the next one, and a provider that does
  not implement `observe_pool` declines them all.
- `sample()` may be called from any thread, a callback included, and never
  blocks on the database. Parallax itself samples nothing.
- An `Available` sample has the five gauges core requires and no counters,
  since the Postgres pool keeps none. It says the route's readiness beside them.
  The writer's covers its reservations.
- A `PoolObservation` holds any `Send` value, and dropping that value is how an
  interest ends. A `Database` and everything derived from it share one set.
  [When it closes](execution.md#when-a-database-closes), the pools close, every
  source answers `Detached`, and then the observations are dropped, in the
  order they were made. A drop reports no failure, so nothing says that an observation would
  not close.
- A source kept for longer keeps nothing of the `Database` alive.

## Failures

A `FailureDiagnostic` describes an error without holding it. Its `type_name()`
is `parallax::Error` for Parallax's own. Rust cannot name the type of a boxed
error, so another that a callback returned is `dyn std::error::Error`. An error
type of the caller's that a transaction's closure returned is named by its Rust
path. It need not implement `std::error::Error`, so the rest describes the
Parallax failure its `TransactionError` propagates, or reads `<unavailable>`
where it propagates none. Rust errors carry no stack, so `cause_chain()` stands
for core's stack trace: the error, then each `source()` on a line starting
`caused by:`. It follows 128 causes at most. Text that a formatter fails or
panics on reads `<unavailable>`.

A message or a cause chain may hold what the database reported, stored values
included. An application decides where such text may go.

## Callbacks that fail

- An error from `open` refuses the operation before any of its work, with the
  kind `Usage` and the code `lifecycle-provider-failed`. Its `source()` is the
  provider's error.
- An error from `observe_pool` fails the connecting with the same kind, code and
  `source()`. The pools close, and then the observations already made are
  dropped. A panic there does the same and unwinds through the request.
- An error from a handler ends delivery to that handler for that root. The
  operation and the other handlers go on. Once no handler is left, the root
  waits on no release, one already under way included. Its provider's
  `report_handler_error` is given a `LifecycleHandlerError`, which names the
  event by its position and never holds it.
- **A panic is not caught.** From `open`, a handler or `report_handler_error` it
  unwinds through the operation, which releases its connection, and nothing more
  of that root is delivered to any handler.
- `report_resource` may be called from a drop or from a task of the adapter's
  own. A panic there unwinds through the operation that was dropped or ends that
  task, and one raised while the thread already unwinds aborts the process, as
  any destructor's does.
- An operation of the same `Database` that is first polled inside one of its
  callbacks is refused with the kind `Usage` and the code `lifecycle-reentered`,
  ahead of `transaction-nested`. Another `Database` is usable there, and so is a
  task the callback spawns.
- A transaction refuses each of its reads and writes there too, and is left as
  it stood. A stream refuses a `try_next()` first polled there and every poll
  through `futures_core::Stream`, and ends, whatever it had already read. It
  finishes as `ClosedEarly`.

## Resource reports

`report_resource` receives two kinds of fact. Every provider is told of each,
whichever roots it accepted, and its `Display` is one fixed sentence without
the server's text.

- `Cleanup` is what releasing a connection met when no handler returned from an
  event carrying it: at startup, for a root every provider declined, or once
  the handlers of a root failed. Each arrives once, at a handler or here. Its
  occasion is `Startup` until the adapter is open, and `Operation` after. The
  Postgres adapter learns of no failure as it closes, so it makes no report of
  the occasion `Shutdown`.
- `Readiness` is a reader's
  [deferred proof](execution.md#connecting): `Pending` as the root opens, before
  any pool is offered, and later `Verified` or `Refused`, from within the
  acquisition that settled it. Each is reported once. A reader proved as the
  root opened is not reported. A `ReaderPreferred` read that ran on the writer
  meanwhile says so in its own events, whose `ConnectionAcquisitionFinished`
  has the route `Writer` and the fallback `Unavailable`.

## Logs, spans and metrics

```rust
use parallax_telemetry::Telemetry;

let database = Database::connect(adapter, model, binding)
    .add_lifecycle_provider(Telemetry::builder().database("orders").build())
    .await?;
```

`parallax-telemetry` is an optional crate with one provider, `Telemetry`, over the
API above. It writes through `tracing` and `metrics`, and the application installs
the subscriber, the recorder and the exporters. Why it is a crate of its own is in
[ADR 0005](../docs/adr/0005-the-provider-is-the-only-observability-surface.md).

| Cargo feature | Gives | Default |
|---|---|---|
| `tracing` | log records and spans | on |
| `metrics` | metrics | on |
| `log` | log records on `log`, where the process has set no `tracing` subscriber | off |

`Telemetry::builder()` has a switch for each signal, `logs`, `spans` and `metrics`,
which are on unless set.

A signal that is off costs nothing for each event. With all three off no root is
handled, with metrics off the recorder is never called, and with spans off an activity
that ends with nothing to log asks nothing of the subscriber.

`database(name)` on the builder names the `Database`. Every span, log record and metric
carries the name as `parallax.database`, resource reports included, so two `Database`s in
one process are told apart. It is `default` unless set, on every signal.

- The name is a role the application chooses, such as `orders`. Every process of a fleet
  gives the same one, and the exporter tells the instances apart.
- It is not the name Postgres has for the database, which is OpenTelemetry's
  `db.namespace` and stands on no signal.
- Each name is a series of its own of every metric, so one made for each tenant
  multiplies them all.
- An application with several `Database`s names each. Two that share a name are not
  detected: they add to the same counters and histograms and set the same gauges, the
  last one winning.

A fact has one key on every signal: OpenTelemetry's where that means exactly the same
thing, and otherwise one that starts `parallax.`.

What a signal may say:

| Fact | Where | Unless set |
|---|---|---|
| The name of the `Database` | every signal | always |
| Kinds, entities, routes, outcomes, row counts and durations | every signal, as far as it has them | always |
| A failure's type and code, and the database's category and native code | spans and log records | always |
| SQL, each value a placeholder | the span of an invocation, as `db.query.text` | shown, `statement_text` |
| A failure's message and cause chain | spans and log records | hidden, `failure_text` |
| Bind values | nowhere | never |

**Spans** have the target `parallax::lifecycle` and the level `INFO`, one for each
activity but a Database Call:

- A root's span stands under the span that is current as the operation is first
  polled, and holds that span open until the root ends. Every other stands under
  its parent activity's, or the nearest one the subscriber took.
- All of a root's spans and log records go to the subscriber that is current then,
  whichever is current where the operation goes on or is dropped.
- A root that begins where no subscriber is current has no spans, so a `log` logger is
  given the log records alone. `tracing` would otherwise write it a line for each field a
  span is given, which names neither the `Database` nor the execution. An application
  that wants the SQL and the timing of each step installs a subscriber.
- `parallax.database_invocation` is one for each invocation of the database, whatever
  number of Database Calls it presents, so none stands for a call. It opens at the first
  one's Started event and closes at the last one's Finished, and its activity id is the
  first one's. Why it is not one for each call is in
  [ADR 0006](../docs/adr/0006-a-span-covers-an-invocation-and-not-a-database-call.md).
- `parallax.duration_ns` on it is how long the database took to answer. The span itself
  also lasts while the handlers of the calls' events run.
- `parallax.target` is the entity its calls name, and is absent where two differ.
  `parallax.returned_rows` and `parallax.affected_rows` are their sums.
- `parallax.outcome` and the fields of a failure are those of the first call that did not
  complete.
- `parallax.failed_call` is that call's position, counted from 1. It is there only where
  the call finished failed and another finished otherwise, as in an ordered write one of
  whose statements failed. A read pipeline that failed names none, since its calls share
  [one failure that is no single call's](../../../core/spec/m-execution-lifecycle.md#calls-one-port-invocation-carries).
  Neither does a call that failed alone, nor an invocation whose first call that did not
  complete is unconfirmed or was not executed.
- `db.query.text`, `parallax.target`, `db.operation.batch.size` and the row counts are
  recorded as the last call finishes, so the span of an invocation still open has none of
  them.

An invocation of two or more statements follows OpenTelemetry's convention for a batch.
`db.operation.batch.size` is how many there are, and is absent for one. `db.query.text` is
the text they share. Where they differ it has each run of identical statements once, joined
by a semicolon and a space, and cut off at 4 KiB, which a trailing `...` marks.

**Log records** of what an operation did have the target `parallax::lifecycle`. A
root that ends writes one, at `INFO` or, where it failed, `ERROR`, with the totals of
what it ran. A failure within a root is `DEBUG`, that of each Database Call included, a
rollback the retry policy admits another attempt after `WARN`, and a rollback that failed
`ERROR`. An activity that succeeds within a root writes none.

Records of a [resource report](#resource-reports) have the target
`parallax::resources`, so that they can be routed or silenced alone. They are
`WARN`, save that of a verified reader, which is `INFO`. A problem a Release or a
failed Acquisition carries is one too, under that activity's span.

**Metrics** are all named `parallax.*`. None borrows a name of OpenTelemetry's, since
none carries the attributes OpenTelemetry gives it:

| Metric | Kind | Labels |
|---|---|---|
| `parallax.database_calls` | counter | `parallax.call_kind`, `parallax.outcome` |
| `parallax.database_invocation.duration` | histogram, seconds, once for each invocation | `parallax.call_kind`, `parallax.outcome` |
| `parallax.connection_pool.wait_time` | histogram, seconds | `parallax.route`, `parallax.pool_purpose`, `parallax.outcome`, and on a failure `parallax.acquisition_reason` |
| `parallax.connection_pool.use_time` | histogram, seconds | `parallax.route`, `parallax.pool_purpose` |
| `parallax.connection_pool.min_size` | gauge | `parallax.route`, `parallax.pool_purpose` |
| `parallax.connection_pool.max_size` | gauge | `parallax.route`, `parallax.pool_purpose` |
| `parallax.connection_pool.managed` | gauge | `parallax.route`, `parallax.pool_purpose` |
| `parallax.connection_pool.idle` | gauge | `parallax.route`, `parallax.pool_purpose` |
| `parallax.connection_pool.waiting` | gauge | `parallax.route`, `parallax.pool_purpose` |

- Each has the label `parallax.database` too.
- An invocation is timed as its last call finishes, and its `parallax.outcome` is its
  span's.
- An acquisition's `parallax.outcome` is `acquired` or `failed`, as its span's is.
- An acquisition that was dropped names no route, so its `parallax.route` is `unknown`.
- `parallax.pool_purpose` is that of the [pool](#what-a-pools-source-answers), `application` or
  `reservation`.
- A recorder is given the units and descriptions once, as the first root opens or the
  gauges are first set, so one installed later has the values without them.

**The gauges of a pool are set when the application asks, and never otherwise.** No
operation samples a pool, and the crate has no timer. `Telemetry::pool_gauges()` answers a
`PoolGauges`, to be taken before the `Database` consumes the provider, and its `record()`
sets the five gauges of each pool of that `Database`. An application calls it as it
answers a scrape:

```rust
let telemetry = Telemetry::builder().database("orders").build();
let gauges = telemetry.pool_gauges();
let database = Database::connect(adapter, model, binding)
    .add_lifecycle_provider(telemetry)
    .await?;

async fn scraped(State((gauges, exporter)): State<(PoolGauges, PrometheusHandle)>) -> String {
    gauges.record();
    exporter.render()
}
```

or, where metrics are pushed, on an interval of its own:

```rust
tokio::spawn(async move {
    let mut ticks = tokio::time::interval(Duration::from_secs(15));
    loop {
        ticks.tick().await;
        gauges.record();
    }
});
```

- Between two calls the gauges stand as they were last set. An application that never
  calls has none, which is easier to notice than a stale one.
- A pool whose sample is not `Available` keeps the values it had. Once the `Database` has
  closed, or with `metrics(false)`, `record()` does nothing.
