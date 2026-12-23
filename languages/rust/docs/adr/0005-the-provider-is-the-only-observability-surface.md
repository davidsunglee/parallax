# The provider is the only observability surface

A library that logs for itself chooses its application's logger, and one that
stays silent hides a connection it could not clean up. Python has a logger in its
standard library, so its engine can write there. Rust has none. Whatever the
engine wrote through would be a dependency of every application, whether or not
it reads the output.

The engine therefore depends on no logging, tracing or metrics library. Everything
it has to tell goes to the
[lifecycle providers](../../spec/execution-lifecycle.md) an application installs,
a problem met in releasing a connection included. Core was amended to let a
binding [report resources](../../../../core/spec/m-execution-lifecycle.md) to its
providers instead of a logger. An application that installs none is told nothing,
which is the cost of this choice.

Most applications want the same signals, so `parallax-telemetry` ships them as an
ordinary provider that uses nothing an application could not. It writes through
`tracing` and `metrics`, each an optional dependency, and installs neither a
subscriber nor a recorder.

- **`log` in the engine** was rejected. It carries records but no spans, and it
  would give the engine a second way to report what providers are already told.
  `tracing` forwards its records to `log` for an application that wants them there.
- **`opentelemetry`** was rejected for the shipped crate. Its 0.x minors have broken
  their API about four times a year, and a library on one shares no provider with an
  application whose SDK is on another. `tracing` has kept its 0.1 API since 2019, and
  spans that carry OpenTelemetry's field names reach an exporter through a bridge the
  application picks.
- **Shipping nothing** was rejected. Every application would write the same handler,
  and what the crate needs and cannot get from the public API shows where that API
  falls short.

**Python prior art.** Python's [resource logging](../../../python/packages/parallax-core/src/parallax/core/internal/db_port/_resource_logging.py)
writes to the fixed logger `parallax.resources`, and its
[logging provider](../../../python/packages/parallax-core/src/parallax/core/execution_lifecycle/_logging.py)
ships in core. Rust adopts the fixed name as a target, the provider's levels and its
rule that a failure's text is opt-in. It departs on where the code lives, and adds
spans and metrics.
