# A span covers an invocation and not a Database Call

The [shipped telemetry](../../spec/execution-lifecycle.md#logs-spans-and-metrics) gives
each invocation of the database one span, from its first Database Call's start to its
last one's finish. A read pipeline and an ordered write present any number of statements
in one invocation, and core reports a Database Call for each. All of them start before
the database is asked and finish after it answers, with one duration between them.

A trace is read for where the time went, and the invocation is what takes the time. Its
span is kept with the activity it runs under, beside a count of the calls still to
finish and, where statements are shown, the text of those that differ, cut off at 4 KiB.
What it holds is bounded whatever the number of statements.
[Core](../../../../core/spec/m-execution-lifecycle.md) bounds live memory the same way.
What a statement alone had is summed, or told of the first call that did not complete.
A failed call still has a log record of its own.

- **A span for each call, opened and closed as its Finished event is handled,** is what
  the crate did first. It holds one span at a time, but none has a width, so a trace
  shows no time in the database unless its reader knows to look at a field.
- **A span for each call, open from its start to its finish,** was rejected. It holds a
  live span for each statement of an invocation, and all of them cover the same
  interval, so a wide write would look like that many concurrent ones.
- **The entity on `DatabaseCallFinished`** was not needed. The span takes it from the
  Started events, and core's events stay as they are.

[ADR 0005](0005-the-provider-is-the-only-observability-surface.md) decided that spans are
written through `tracing` in a crate of their own, and stands.

**Python prior art.** Python's
[logging provider](../../../python/packages/parallax-core/src/parallax/core/execution_lifecycle/_logging.py)
charges a duration once for each invocation (`charged_timing_id`). Rust adopts the
invocation as the timed unit. Python ships no spans to copy.
