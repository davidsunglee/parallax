# m-execution — Execution Runtime

Execution selects the authority, model, options, activity, connection and
transaction for each operation. It delegates reads to `m-read-delivery`,
acquires rows and executes Planned Steps for `m-unit-work`. The managed
value lifecycle supplies the Publication, exposes the transaction surface
and converts values to write instructions.

## Database Root

A **Database Root** is the configured owner of one runtime (`m-db-port`). It
owns that runtime, the installed Execution Lifecycle Provider
(`m-execution-lifecycle`), the clock a transaction instant is read from, and the
Serving Model it serves. Every Execution Scope derived from the root shares them.
Closing the root closes its runtime and the registrations it owns, and a scope
derived from a closed root executes nothing.

A root exposes authority selection and option and read-policy derivation, never a
modeled read, stream, or transaction of its own: modeled work is invoked through
an Execution Scope (`m-execution-authority` *Scope creation and use*).

### Options a root is configured with

A root carries a complete immutable record of **transaction options**.
Defaults are the built-in Retry Policy (`m-auto-retry`), `optimistic`
Concurrency Preference (`m-unit-work`) and Read Committed, requested
explicitly (`m-db-port`).

Each scope inherits that record with any patches applied field by field.
Only omission inherits. No field accepts an absent value. Authority
selection and option derivation preserve each other.

### Option resolution

An outer transaction resolves each explicit option over its scope's
effective value. A Retry Policy replaces the inherited policy whole.
Expose the resolved record with the same shape for every attempt and
join. Read-only transactions resolve and expose only Retry Policy and
Isolation Level. Standalone reads and streams use no transaction options.

A join inherits omitted options from the active transaction. Compare
only its entrypoint's explicit options for exact equality with the active
record, ignoring scope and root defaults. Any difference is an **option
conflict**, refused before the callback. See `m-execution-authority`
*Join authority* for precedence.

### Read routing

Each root and scope carries one **read policy** separate from transaction
options: `writer-only`, `reader-only` or `reader-preferred`. Default to
`reader-only` when the runtime declares a reader and `writer-only` otherwise.
Policy derivation composes in any order with option and authority selection,
preserves both and acquires nothing. Refuse undeclared routes at connection
or derivation, before acquisition (`m-db-port`).

Requests for new execution:

| Operation | Requests |
|---|---|
| A standalone read, and every page of a standalone stream | the scope's read policy |
| An outer read-only transaction, on every attempt | the scope's read policy |
| An outer writable transaction, on every attempt | `writer-only`, whatever the scope's policy |
| A participating read, stream or join | none, use the attempt's connection |

Joins ignore the joining scope's policy. A standalone read inside a
callback still requests its own scope's policy.

Check the resolved isolation of an outer read-only invocation against
Route Capabilities (`m-db-port`) before observing or acquiring. Refuse
unsupported strict requests, naming `writer-only` as the remedy for a
reader request. Under `reader-preferred`, if the reader cannot begin at
that level, request `writer-only` without spending the reader's share or
reporting fallback.

Fallback is limited to setup before callbacks or modeled work (`m-db-port`
*A preferred acquisition*). It never moves an active transaction or
authorizes replay. Once an acquisition reports fallback, request
`writer-only` for all later acquisitions of that operation, including
stream pages and retries. Each retry still starts a fresh attempt and
snapshot.

## Model Editions

A **Model Selection** is a fully prepared, process-local, immutable selection of
one accepted model, placed by one Database Binding, under one **Model
Edition**, an opaque nonempty token compared only for equality. Within one
publication history, the publisher MUST NOT reuse an edition token for a
changed model.

Preparation requires the binding — no connection default or search path stands in for an
omitted one — and resolves it against the model (`m-database-binding`), so an
invalid binding or one that cannot place the model is refused before anything
is served or any runtime opens. Preparation completes every fallible derivation
the model and binding determine before the selection can be served, so no such
derivation fails on a request path; every statement a selection executes names
its tables as that resolved binding places them. Preparation guarantees
structural readiness, not schema readiness, object existence or access, valid
stored data, or the success of a later operation.

A root composed directly from a model takes that model's binding and prepares it
once; a root composed from a Serving Model takes none, since each selection
carries its own. Either way a binding for another backend than the runtime's
dialect is refused before the runtime opens.

A root's **Serving Model** holds its current selection. Reading it returns that
exact selection with no compilation, I/O, or callback. Publishing a candidate
replaces it atomically only when the held selection is the exact one the
publisher expected, compared by identity rather than by edition, and a stale
publication is refused, naming the expected and the held selection, leaving the
current one in place. Before that comparison, against the expected selection, a
candidate prepared for another backend is refused, and so is one under which a
table or sequence the expected selection also holds relocates, or an allocator
it also declares changes its allocation settings (`m-database-binding`
*Breaking changes*), naming each such change: binding and model changes publish
like model editions while nothing surviving moves or changes how it allocates.
A root's key reservations (`m-pk-gen`) are keyed by physical sequence and
allocation settings alone, so a publication that changes neither keeps them. Holding a root
confers no authority to change the model it serves.

Adopt one selection to completion: before a standalone eager read,
at stream entry for all pages, or before each attempt's physical
boundary. Joins inherit that selection. Retries adopt afresh. Publication
never revises an adoption. Results and failures, including delayed
invalid-data refusals, report the adopted edition as the binding specifies.

## Attempts

Each physical **Attempt** owns one **lifetime** tracking admission,
rollback-only status and first cause, consulted by its handles, streams,
joins, commit and writable unit of work. A failure escaping a joined
callback dooms it. See `m-unit-work` *Abort* for flush failures.
A writable attempt must have its unit of work ready before exposure
to the lifecycle or callback. Read-only attempts have none. Joins use
the active attempt and its lifecycle surface. Retries start fresh.

Once the callback returns, an attempt refuses to commit a rollback-only
lifetime, then — writable only — flushes what its unit of work still buffers
while the lifetime admits work, and finally fences its handles and streams
before the port commits. A callback or completion failure withholds the
callback's value, discards a writable attempt's buffered state, fences the
attempt, and the port rolls back.

### Cancellation

Where a binding supports cancellation, abandoning the invocation before
commit begins prevents commit and replay. Discard buffered work, fence the
attempt and roll back any open transaction. Cancellation during a retry wait
ends the invocation without starting another attempt.

Abandoning an in-flight operation inside a transaction makes the attempt
rollback-only even if the callback continues. Refuse further work on it.
Caller cancellation is never a recoverable conflict.

Once commit begins, losing the result does not establish rollback. Never
replay the invocation on that basis. In every phase the provider remains
responsible for [connection cleanup](m-db-port.md#what-releasing-a-connection-establishes).

### Read-only transactions

The entrypoint fixes access mode for the invocation. Request an explicit
read-only or read/write boundary at the resolved level on every attempt.
Refuse joins across modes as **access-mode mismatch** before the callback.

A **read-only transaction** exposes reads only, refusing modeled mutations
before native enforcement. Its reads take no participation lock, stamp no
participation and force no flush. Immutable results remain readable after
commit. Live streams end with the attempt. Revisions may condition a target
write but results cannot authorize later source mutations (`m-unit-work`).

External callback effects and implicit native locks or refusals lie outside
this guarantee. In either mode standalone reads lease their own connection.

### Reads under an Attempt or a scope

A read through a scope or an Attempt runs one fixed ladder: refuse re-entry from
inside a lifecycle handler (`m-execution-lifecycle`), adopt (or, inside an
Attempt, reuse the adopted selection), have the lifecycle build its Publication
from the adopted read projection, convert and validate the query against the
adopted model, then — inside an Attempt — admit the read through the attempt's lifetime,
which a writable attempt does through its unit of work's read gate, forcing its
pending writes out first (`m-unit-work`), and finally deliver the read inside
its Read or Stream activity and connection bracket. A model-dependent refusal
therefore precedes query conversion and any force-flush, and a stream
converts its query when it is constructed but adopts and builds its Publication
only at entry. A standalone read leases a connection for its read, and a
standalone stream for each page (`m-read-delivery` *The connection a delivery
holds*); a read inside an Attempt runs on the Attempt's connection.

Execution retains each eligible Page's state observations, and no Page, so that a
published value can later serve as a write source (`m-unit-work` *Write value
provenance*).

### Row acquisition

A write that must read existing rows reads them through the unit of work's
**row acquisition** port (`m-unit-work` *Row acquisition*). The read's resources
are settled however the unit of work's use of the rows ends. The request kind
decides the bracket:

| Request | Bracket |
|---|---|
| Target of a Locking target write | its own Read under the attempt, with no force-flush |
| Coverage of a deferred range | a read Database Call inside the current Flush, opening no Read; one per bounded statement the uncovered parts of its range, or of its acquisition span (`m-unit-work` *Shared coverage acquisition*), need |
| Completion of retained rows | none: no statement, Database Call, or activity, before the range's coverage is read |

A row whose stored data is invalid is refused with the same judgement and
refusal every other read uses (`m-read-delivery` *Invalid stored data*) before
it contributes evidence. A retaining target read hands the unit of work each row
with only what a read of the row alone judges judged, and its Value Object
occurrences pending; a completion judges those occurrences, from the retained
row alone, with the judgement and refusal the read would have applied to them.

### Flush execution

Within a Flush execute its stages in order and, within each, one Write Group
at a time (`m-unit-work` *Flush stages*, *Write Groups complete before later
work runs*). Prepare stored payloads as
needed, lower through `m-sql`, execute through the port and have the
unit of work enforce each step. Finish the group before preparing or
lowering later groups. Shared coverage reads are row acquisition.

For grouped effects, ordered transport and grouped inserts below, decide
eligibility before demanding payloads. An ordinary failure preparing,
lowering or appending a later step requires submitting and enforcing the
prepared prefix as selected, even one step alone. Never prepare again,
replay or split it. Propagate that failure only if the prefix succeeds.
A first-step failure submits nothing. A control-flow or fatal exception
submits no prefix.

Where the dialect has the array parameter cast form (`m-dialect`), execution
applies the like effects of a Write Group (`m-unit-work` *Write Group formation*)
with one **grouped effect**: one row-producing statement whose
source binds one array per source column and returns the source ordinal of
every target row it changed or removed (`m-sql` *Grouped effects*). Each effect remains its
own Planned Step, and the statement is one Database Call, submitted through the
port's row-returning operation. Its whole result is validated before any count
is read: every row holds exactly one ordinal, an integer that is no Boolean,
naming one of the statement's effects; a result that contradicts this fails
with the write result integrity error (`m-db-port`) ahead of any shortfall.
Each effect's count is then how many times its own ordinal returned, a missing
ordinal counting zero and a repeated one each time, and the unit of work
enforces the effects in canonical order against those counts, each under its
own policy. A grouped effect holds effects of one row each that *Write Group
formation* lets share it, one source row per effect, and nothing beyond them; it
is enforced before any later step is prepared or lowered, and no ordered run
takes the step opening one. On a dialect without the array parameter cast form,
and where the effects' fixed columns and shared scalars would exceed the
dialect's bind limit, no grouped effect forms and each effect runs as it would
otherwise. Recognize temporal exclusion failures against the effects'
shared Entity.

Where the connection holds ordered write transport (`m-db-port`), a run of two
or more contiguous count-only non-insert steps on one row each — temporal closes,
guards, revisions, and removals, and Non-Temporal updates and deletes of one
key that expect an exact count — is presented in one invocation instead of one
call each; every other step, a multi-key or predicate-selected one included,
and every step on a connection holding none, runs alone. Whether a step
may join a run is decided from the step itself before its payload is demanded;
a statement of a run that then exceeds the dialect's bind limit is a lowering
failure. A run never crosses an insert or a Write Group, and an internal
statement cap may end it. A step that could open a run but whose successor
cannot join, or that has no successor, runs alone, and that successor is neither
prepared nor lowered before the step is enforced. The whole result is validated
before any of it is interpreted, so a malformed one fails the invocation with the integrity error
ahead of any shortfall it reports. Confirmed outcomes are then enforced in
original order against the exact steps they were lowered from: an earlier
shortfall outranks a later statement failure or interruption, a statement
failure propagates as itself, and an interruption no earlier outcome overtook
propagates last. Nothing after the run is lowered before the run is enforced.

Later steps of the run may be lowered before prefix submission and may
execute and take locks before enforcement detects an earlier shortfall.
Rollback, retry and cancellation or fatal exception precedence are unchanged.

On every connection combine contiguous single-entry inserts of one
Entity and member set within a Write Group in one multi-row statement
(`m-sql` *Requested ranges* and *Batched insert / update*). Each remains
a distinct Planned Step. The statement is one Database Call. Bind one
array per Column on array dialects without limiting run length. Otherwise
stop before the next row would exceed the bind limit. Run the statement
before preparing or lowering anything beyond it. A logical multi-entry
insert always runs alone, split only as required by the bind limit on
non-array dialects (`m-dialect`). Other inserts run individually.

A grouped effect or insert succeeds or fails as a whole. Classify the
statement's own error for retry without attributing it to a row or object,
reading or replaying to diagnose it. Propagate the first failure in
presentation order: all deferred binding precedes execution, non-inserts
precede inserts, and effects of distinct objects of one Write Batch may
reorder (`m-unit-work` *Write Group formation*). Failure completes no write of the group and
dooms the attempt, even if individual execution would have reported a
different failure.
