# Release notes

## Unreleased

A `PostgresAdapter` with a reader now opens while that reader is unavailable. Its
default is `ReaderStartup::Deferrable`, where it was `ReaderStartup::Required`. An
application that does not call `.reader_startup(..)` therefore changes in these ways:

- A reader outage no longer fails `Database::connect`, so it does not hold up a deploy
  or a restart. Until the reader can be reached, reads under `ReadPolicy::ReaderPreferred`
  run on the writer. Reads under `ReadPolicy::ReaderOnly`, the default policy of an
  adapter with a reader, fail as `connection-unavailable`.
- A reader address that leaves a connection unanswered is a timeout, not an outage. A
  `ReaderPreferred` read then waits for half of `acquire_timeout` and fails, unless the
  reader's connection string sets a shorter `connect_timeout`.
- The first connection the reader gives proves it, and reads return to it without a
  restart. One that authenticates another login than the writer's refuses the reader for
  as long as the `Database` is open, and reads under either policy then fail.
- A mistyped reader address is no longer caught as the application starts, because it
  looks like an outage. A reader that is reached and refuses the credential, lacks the
  database or authenticates another login still fails the open.

To keep the old behavior, build the adapter with
`.reader_startup(ReaderStartup::Required)`. An application that already names a mode is
unaffected.

To watch a deferred reader, install a `LifecycleProvider`. Its `report_resource` is told
once that the reader is pending and once that it was verified or refused, and nothing is
reported where no provider is installed. Its `observe_pool` is offered a source for each
connection pool, whose samples hold the pool's size, idle connections and waiting callers
beside the route's readiness. [Execution lifecycle](../spec/execution-lifecycle.md)
describes both.

The new optional crate `parallax-telemetry` turns what a provider observes into log
records, spans and metrics, on the application's own `tracing` subscriber and `metrics`
recorder. Add `Telemetry::new()` with `.add_lifecycle_provider(..)`. An invocation of the
database has one span, however many statements it carries. By default that span holds
their SQL with placeholders, and the text of failures is left out. Every signal names its
`Database`, and an application with several names each with
`Telemetry::builder().database(..)`. The gauges of the connection pools are set only when
the application calls `record()` on what `Telemetry::pool_gauges()` returned, from its
scrape handler or on an interval. Every metric is named `parallax.*`.
[Logs, spans and metrics](../spec/execution-lifecycle.md#logs-spans-and-metrics) says what
each signal holds and how to switch it off.
