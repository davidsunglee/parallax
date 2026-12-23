# Rust execution lifecycle

How an application observes the work a `Database` does. Core's
[Execution Lifecycle](../../../core/spec/m-execution-lifecycle.md) owns the
events, their order, their attribution and what each field means. The
[binding](rust.md) fixes Rust's spellings, including those for unclaimed
features.

Rust observes standalone reads so far. A transaction and a stream open no root
yet, and neither do the reads inside them.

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
- `RootExecutionKind`, `ReadPurpose` and `DatabaseCallKind` give core's spelling
  as `name()`. `ExecutionId` prints as its UUID.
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

## Failures

A `FailureDiagnostic` describes an error without holding it. Its `type_name()`
is `parallax::Error` for Parallax's own. Rust cannot name the type of a boxed
error, so another that a callback returned is `dyn std::error::Error`. Rust
errors carry no stack, so `cause_chain()` stands for core's stack trace: the
error, then each `source()` on a line starting `caused by:`. It follows 128
causes at most. Text that a formatter fails or panics on reads `<unavailable>`.

A message or a cause chain may hold what the database reported, stored values
included. An application decides where such text may go.

## Callbacks that fail

- An error from `open` refuses the operation before any of its work, with the
  kind `Usage` and the code `lifecycle-provider-failed`. Its `source()` is the
  provider's error.
- An error from a handler ends delivery to that handler for that root. The
  operation and the other handlers go on. Its provider's `report_handler_error`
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
  through `futures_core::Stream`, and ends, whatever it had already read.

## Resource reports

`report_resource` receives what releasing a connection met when no handler
returned from an event carrying it: at startup, for a root every provider
declined, or once the handlers of a root failed. Each fact arrives once, at a
handler or here. Every provider is told, whichever roots it accepted.
Transactions and streams report theirs here too.
