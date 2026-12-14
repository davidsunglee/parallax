# Retry categories are independently selectable

This supersedes the fixed choice of failures in
[ADR 0073](0073-internal-optimistic-conflicts-replay-automatically.md).
A caller may want to show a changed price for confirmation while recovering
automatically from a deadlock. A temporal insertion may be expected to
overlap current history, making repeated attempts costly.

Translating an error inside the callback cannot express this choice
consistently. A dependent read can surface the failure there, but with
no such read the same write may fail during the pre-commit flush.

The [Retry Policy](../../core/spec/m-auto-retry.md#the-retry-policy) keeps
one budget and lets callers disable individual categories. All remain
enabled by default to preserve existing behavior. Disabling optimistic
conflicts alone can yield different results under stronger isolation when
the database reports a serialization failure instead. Callers that require
one attempt can still set the bound to zero.
