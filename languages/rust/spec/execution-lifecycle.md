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
- `RootExecutionKind`, `ReadPurpose`, `DatabaseCallKind`, `FlushTrigger` and
  `AttemptPhase` give core's spelling as `name()`. `ExecutionId` prints as its
  UUID.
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
- `batch_size()` is the stream's `page_size`, 1024 unless the application set
  it. A stream's `purpose()` is `Typed` or `Wire`.
- A page is read when the stream is asked for a root and has none left, and its
  roots are handed out after its `StreamBatchFinished`. An observed page of a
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
  interest ends. The `Database` and everything derived from it share one set.
  When the last of them is dropped the pools close, every source answers
  `Detached`, and then the observations are dropped, in the order they were
  made. A drop reports no failure, so nothing says that an observation would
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
  waits on no release, one already under way included. Its provider's `report_handler_error`
  is given a `HandlerError`, which names the event by its position and never
  holds it.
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
  meanwhile says so in its own events, whose `AcquisitionFinished` has the route
  `Writer` and the fallback `Unavailable`.
