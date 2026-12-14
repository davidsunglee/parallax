# m-auto-retry — Bounded Retry on Transient Conflict

## Bounded automatic retry

The unit-of-work boundary **MUST** offer bounded automatic retry. On an
enabled recoverable conflict within budget, roll back, invalidate stale
cached state and re-execute the entire closure in a fresh atomic scope. Rebuild
reads and work derived from them inside the closure. Values captured
outside it are not refreshed. A stream may redeliver roots.

Configure the bound per boundary (*The Retry Policy*, `m-execution`
*Option resolution*). Zero disables replay. Exhaustion surfaces the
failure with its attempt count.

The **recoverable conflicts** are exactly:

- `m-db-error` `deadlock`, including serialization failure.
- Optimistic Lock Conflict Error.
- Temporal Conflict Error (*Closes the instant cannot follow* in
  `m-unit-work`). Replay obtains its own lazy Transaction Instant.
- **Recognized exclusion conflict**. When attributing the failure to a
  statement, execution requires both the dialect's exclusion-violation
  kind and the exact exclusion name compiled for the temporal table
  that statement wrote (`m-storage-layout` *Temporal history constraints*).
  See `m-db-error` for constraint identity. Preserve the original
  `constraintViolation` and constraint name.
  When enabled, even persistent conflicts such as an insert over current
  coverage consume the retry budget.
- A rollback-only refusal caused by any of these (`m-unit-work` *Abort*).

All other failures are terminal, including `lockWaitTimeout`, every other
constraint violation (including `uniqueViolation` and unattributed
exclusions), Missing Target, Stale Write and Cardinality Corruption.
Acquire a connection afresh per attempt. Failed acquisition always ends
the invocation without waiting or reacquisition, regardless of cause.

## Which failure decides replay

The first failure that made an attempt rollback-only prevents commit
([Abort](m-unit-work.md#abort)). If the callback propagates that failure
or returns normally, judge replay on that failure. A binding may carry it
through a typed error or a framework rollback-only refusal.

If a **different** error escapes the callback, return it after successful
rollback and do not replay. This includes a business error that cites the
conflict as its cause. Matching a code or finding a conflict in a cause
chain does not establish propagation of the original failure.

When the callback has already returned and its buffered writes fail at
the pre-commit flush, classify that failure directly. Translating the final
error outside the invocation cannot change which attempts ran.

## One verdict per attempt

The boundary classifies an attempt's failure **once**. The verdict
(`m-execution-lifecycle` `retryEligible`) is true only for a recoverable
conflict enabled by the invocation's resolved policy. A rollback-only
refusal uses the switch for its cause. The same rule applies inside the
callback, at the pre-commit flush and at commit. Disabling a category leaves
the original failure intact and ends the invocation without a retry wait.

The verdict is independent of the remaining bound. All enabled categories
share one budget. With budget left, replay an eligible attempt only after
rollback, connection release and reporting have all succeeded. A
rollback that did not complete, or a failure raised while releasing the connection or
finishing the attempt, ends the invocation instead, whatever the verdict was. A
lifecycle handler's own failure, which `m-execution-lifecycle` quarantines,
changes nothing. The error a caller receives after exhaustion, or after any
terminal failure, is the failure itself with its own causal chain.

## The Retry Policy

A **Retry Policy** is one immutable value holding everything a caller configures
about the loop:

| Field | Meaning | Built-in |
|---|---|---|
| `retryDeadlocks` | deadlocks and serialization failures | `true` |
| `retryOptimisticConflicts` | optimistic lock conflicts | `true` |
| `retryTemporalConflicts` | temporal conflicts on closing a row | `true` |
| `retryExclusionConflicts` | recognized temporal exclusion conflicts | `true` |
| `maxRetries` | the bound: re-executions after the first attempt, a nonnegative integer | `10` |
| `backoff.baseDelay` | the first attempt's fixed window, in seconds | `0.008` |
| `backoff.maxDelay` | the longest window, in seconds | `1` |

Each category switch **MUST** be a boolean. Each delay is finite and
positive, and `baseDelay` **MUST NOT** exceed `maxDelay`. Refuse an invalid
policy before acquiring or observing anything.

A policy is **one value**. A field it omits takes the built-in above, never a
value from a policy it replaces, so an explicit policy replaces an inherited one
whole. Equality compares every resolved field, including each switch.

## Waiting between attempts

Wait only before each re-execution, after rollback, connection release
and reporting. Hold no attempt or connection while waiting.

The wait after attempt `n` (the first attempt is `1`) that took `duration` is a
uniform draw from `[0, window]`:

```text
d      = n - 1
fixed  = min(maxDelay, baseDelay * 2^d)
scale  = min(8, 0.25 * 2^d)
window = min(maxDelay, max(fixed, scale * duration))
```

Measure `duration` from handing control to the attempt to receiving its
failure, excluding earlier waits. This formula applies at every ordinal
and policy independently of failure kind. Each implementation proves its
timing outside the portable case format.

## Failures a retry cannot resolve

The Write Precondition Error a target write raises (`m-unit-work`) is
never in the retriable set, and neither is a doom it caused: a retry re-states
the same caller revision against the same stored row.
