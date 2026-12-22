# m-db-port — Database Execution Port

The database port exposes execution of compiled SQL and transaction
boundaries to callers, and resource lifetime to a composition root.
Language ports choose signatures, statement carriers and how to return
or raise outcomes while preserving the distinctions below.

## The port contract

The port exposes `dialect`, `transaction` and four submission operations:
`execute` (rows), `executePipeline` (row batches), `executeWrite`
(affected count) and optional `orderedWriteTransport` (ordered write
result). Each receives canonical SQL with `?` placeholders. Convert SQL
and adapt binds once per statement. Resubmit prepared SQL and binds
unchanged on replacement.

Use `executeWrite` for count-only DML. Never add a row-returning clause
merely to infer a count. Row-producing DML such as a grouped effect uses
`execute` like a read. Return the result set for the caller to interpret
and close the native result before returning. Translate failures as for
other statements.

A selected structured document crosses as one managed `DocumentRead` in its
own cell (`m-core`). The compiled statement names the cells that hold documents,
so the adapter needs no SQL presence signal and interprets no model shape.

Every returned row is **positional**, with one managed cell per projected
expression in the statement's select-list order. Column names
and driver row mappings do not cross the port. The compiled statement owns the
corresponding result keys; a name-keyed consumer MAY expose a Mapping view over
those keys and the positional row, but MUST NOT construct a dictionary per row.

A structured-document bind holds an already portable codec document, including the
recognized recursively immutable object and array carriers `m-core` admits. A
concrete adapter serializes that document directly through its driver's
structured-document binding mechanism.
It MUST NOT first thaw or recursively copy an immutable document into mutable
containers, and it MUST NOT interpret model shape or leaf meaning. Its JSON text is
`m-wire`'s `dumpDocument` of the document, so every number is stored with the exact meaning
it carries, a number retained from an earlier read included; the adapter
interprets no numeric provenance itself. The final serialized bytes and driver
buffers remain necessary adapter output.

An array bind crosses the port as one array carrier (`m-dialect` *Array carrier*).
A concrete adapter serializes each `json` element document as the
structured-document bind above serializes its document, and the carrier's literal
JSON `null` marker as JSON `null`. It binds the array as the array of the carrier's
element type, and MUST NOT infer a type from the elements or copy them into another
sequence first. The statement casts the parameter to its array type (`m-dialect`
**array parameter cast form**), so an adapter whose driver has no native array
binding MAY instead bind one correctly escaped array literal of the elements'
text spellings for the cast to type on the server. Ownership of the element
sequence passes to the statement; the caller does not mutate it afterwards.

`executePipeline` takes an ordered sequence of independent row-returning
statements, each carrying its own SQL, binds, and document cells, and returns
one row batch per statement in the same order. A conforming implementation sends
the sequence in one transport round trip. The statements share no result state:
each is fetched through its own cursor/result handle, and one statement's rows
cannot be consumed through another's. The operation is transport batching, not
a transaction boundary; it neither begins nor commits a transaction. Execution
lifecycle accounting remains one Database Call per statement rather than one
call for the pipeline as a whole.

`readOnly` is the caller's **read intent** for one `execute` or
`executePipeline` invocation, absent by default. A caller asserts it only for a
submission that has no write effect, so submitting it again could change no
stored state; for `executePipeline` it covers the whole batch, never a single
member. An adapter infers nothing of the kind itself: a statement's verb, its
result shape, and whether it returns rows grant nothing, and row-producing DML
is submitted without read intent. Read intent requests no database enforcement:
it is not an Access Mode, which remains the boundary's own independent request.
It changes no submission's rows, error, Database Call accounting, or transaction
ownership. An adapter MUST NOT submit an invocation without read intent more
than once; whether it ever resubmits a designated one is its own documented
behavior, not a requirement of this port, and any resubmission stays inside the
invocation's own acquisition (see physical replacement below).

Read `dialect` from the port. It is read-only, always available and
governs every statement. Multiple adapters can share a dialect. Never
infer a port, adapter or connection from one.

The port depends only on neutral `m-core` types and driver-free `m-dialect`.
Under its **normalize-at-boundary contract**, return managed values without
exposing raw driver representations. A `bytes` cell crosses as its octets,
never as a driver's buffer type. `executeWrite`
returns the concrete driver's native affected-row count and no rows; whether that
count includes rows an `UPDATE` matched and left unchanged is the dialect's
declared fact (`m-dialect` *Unchanged-row count*), and an adapter reports counts
with the meaning its dialect declares. Where the dialect requires a connection
mode for that meaning, every connection the adapter opens establishes it, and the
count is the configured driver's own result: an adapter never adjusts, recovers,
or recomputes it.

`transaction` reports one closed, ephemeral boundary outcome, so which boundary
failed is never lost:

```text
Committed(value)
BeginFailed(error)
RolledBack(CallbackRaised(error) | CommitFailed(error))
RollbackFailed(CallbackRaised(error) | CommitFailed(error), rollbackError)
```

The composition root consumes this value immediately. It returns a committed
callback value, propagates a triggering error after successful rollback, and
preserves both triggering and rollback errors when rollback fails. The outcome
is not public provenance and transaction begin, commit, and rollback remain
outside Database Call accounting.

## Ordered write transport

`orderedWriteTransport` is optional. A connection either holds one operation
for its whole lifetime or answers its absence, and absence means every
count-only write runs alone through `executeWrite`. Presence is a qualification
claim — the adapter satisfies this whole section — not a statement that its
driver can pipeline; nothing selects it from a dialect.

The operation takes an ordered, nonempty sequence of count-only DML statements
and presents them to the database in that order in one invocation. Each carries
its canonical SQL and binds. Every statement fits
the dialect's bind limit on its own (`m-dialect`); the statements share no
parameter budget. One invocation is neither a transaction boundary nor a
promise of one network exchange, and execution lifecycle accounting is one
Database Call per presented statement.

It answers one closed result:

```text
Complete(outcomes)
Interrupted(confirmed, unconfirmedCount, unsentCount, error)

outcome := affectedRowCount | StatementFailed(error) | StatementNotExecuted
```

`Complete` means result collection finished, with one outcome per presented
statement in presentation order; it says nothing about success or commit. A
count is that statement's native affected-row count, with the meaning the
dialect declares. `StatementFailed` carries that statement's own translated
failure. `StatementNotExecuted` is confirmed non-execution, admitted only after
an earlier confirmed `StatementFailed` of the same invocation.

`Interrupted` reports an ordinary transport failure that ended collection
early. The presented statements partition, in order, into the `confirmed`
outcomes, a contiguous span of `unconfirmedCount` statements whose execution
cannot be established, and a suffix of `unsentCount` statements the adapter
established it never sent; the three lengths sum to the number presented.
`error` is the one transport failure, reported once for the invocation and
never copied into a statement's outcome. An adapter reports only what it
established: it MUST NOT fabricate a count, a statement failure, or
non-execution to fill the form, and uncertainty alone never claims that a
particular statement failed.

Counts and span lengths are nonnegative integers, never Booleans, and every
failure a result carries is an ordinary exception. The consumer validates the
whole result against the statements it presented before interpreting any of
it: a result they contradict is a broken adapter contract, refused as a
non-retriable **Write Result Integrity Error** whose diagnostic is
bounded structure — positions, counts, and type names — rather than
statements, binds, or outcome values. The same error refuses a grouped effect's
returned rows where they are not one ordinal of a presented step each
(`m-execution`). Interpreting a valid result's counts
stays the unit of work's (`m-unit-work`).

A control-flow or fatal exception, cancellation included, is never converted
into an `Interrupted` result; it propagates from the operation as itself.
Neither the adapter nor its consumer replays, retries, or recovers any
statement of a failed or interrupted invocation.

A decorating port, and the transaction-scoped port `transaction` hands its
body, answers absence exactly where the port it stands in for does. A decorator
that intercepts writes holds an operation of its own wherever the inner one is
present, keeping that interception and forwarding the canonical statements
unchanged; only a decorator that leaves writes undecorated MAY answer the inner
operation itself.

## Configuration, runtime, and one connection at a time

Query code receives execution alone and cannot acquire or release.
Composition receives lifetime alone and cannot execute.

```text
adapter configuration          immutable, resource-free; opens an independent runtime
  runtime<Authorization>       the running resource one Database Root owns
    bound context source       a resource-free authorization binding
      connection context       one single-use acquisition, yielding scoped execution
```

**Configuration owns nothing.** It is immutable, validates locally where
possible, opens no connections, pools or workers and is safe before fork
and across threads. Each open creates an independent runtime. Resolve
external connection-string inputs on physical connection creation.

**Configuration carries where, and a Credential Source carries how.**
Reject login passwords in connection strings as configuration errors
regardless of the credential option.
Construction errors that might reveal input must use
fixed text without echoing input or chaining messages that do.

Require exactly one credential option:

- A **Credential Source** supplies one **Credential** (a login password)
  before every attempt to establish a physical connection, including
  failures and retries. Never consult it on reuse or disturb an open
  connection on credential expiry. There is no refresh or expiry field.
  A source MUST bound its own I/O and disclose any operator-configured
  program the operator must bound. Source errors must never contain the
  secret. Report other source failures as credential resolution failures
  with fixed text and the original cause.
- **Driver-Managed Credentials** leaves authentication to driver and server.
  The implementation resolves and supplies nothing. It need not detect
  passwords in driver-owned mechanisms.

The credential authenticates the **Database Login Identity**. Database
Authorization binds separately to an acquisition.

**A runtime binds before it acquires.** Its `Authorization` parameter is an
opaque provider value. The runtime captures the actual authenticated login
identity during readiness and exposes it after publication. Binding either that
existing login authority or one validated `Authorization` produces a stable,
resource-free context source; it performs no I/O and acquires nothing. A
provider-invalid authorization is refused at binding. Each context the source
creates is fresh and carries that binding through exactly one acquisition.

The runtime has no direct context-producing operation. Selection of login or
principal authority is therefore explicit before any context can be created.

**Key reservations borrow a capacity of their own.** A runtime also offers a
resource-free **reservation source** (`m-pk-gen`), which states the budget one
reservation may spend — its acquisition timeout — and creates single-use
contexts each bounded by one absolute deadline rather than a Read Policy. Each
acquires the `writer` under the runtime's own Database Login Identity, whatever
authority the execution that needed keys runs under, from capacity apart from
every route a Read Policy selects: at most one connection per runtime, shared by
every sequence and every caller, and opened only when a reservation first needs
it, so a runtime whose routes hold N connections holds at most N + 1. Its
checkout, setup, statement, and cleanup all spend that one deadline: the setup
carries what remains of it into the session as a statement timeout, which bounds
a statement waiting on a live server, a lock wait included, and the connection's
socket liveness settings bound one whose server vanished only approximately. A
closed runtime refuses a reservation's acquisition as it refuses any other.

**Routes are roles defined by what a caller observes.** A runtime declares the
**Routes** it serves, immutably and without I/O: `writer` always, `reader`
optionally. `writer` serves writes and sees every committed change; `reader`
offloads reads and may lag behind the writer. A reader promises no physical
replica — a reader endpoint may itself reach the writer — and nothing about a
route is inferred from where its connections go. Each declared route states its
**Route Capabilities**: the Isolation Levels a read-only transaction may begin
at on it, empty for a route that serves no transactions. A single-endpoint
runtime declares only `writer`, at every level.

A context is created for one requested **Read Policy** (`m-execution` *Read
routing*), which core resolves against the declared routes before asking, so a
source is never asked for a route its runtime does not declare. Entering the
context selects the route that serves the lease and reports it as the context's
**Route Selection**: the route, and the **fallback reason** — `unavailable` or
`connection-lost` — where a preferred acquisition moved from the reader to the
writer before any modeled work. Like the cleanup result, the selection is absent
before entry; a failed entry that selected a route reports it on the context and
on the acquisition failure it raises alike, and one refused before any route was
selected reports none. Entry's setup is not always the last: a transaction's
outer boundary opens on the entered lease and MAY still move it (*A preferred
acquisition*, below), so the selection is stable once the lease's setup has
ended — at entry for every other lease, and once the outer boundary has opened
or failed for a transaction attempt's. Nothing modeled runs before then.

**A preferred acquisition tries the reader within a share of its budget.** Every
acquisition has ONE absolute budget. A `reader-only` or `writer-only` one spends
all of it on its route. A `reader-preferred` one gives the reader a share its
language states, never the whole and never so much that the writer is left no real
part of the budget to serve the fallback, measured from the acquisition's start,
and the writer whatever remains of the whole: every reader setup phase — checkout, admission, a pending reader's proof,
authorization setup, and the outer boundary's opening — spends that same
budget, and nothing earns a fresh allowance. It moves to the writer for exactly
two reasons, both before any callback or modeled statement runs:

- **unavailable** — the reader's checkout failed as *unavailable* (below),
  or the reader is already known to be unavailable and
  this acquisition is not the one trying it;
- **connection-lost** — the connection the reader handed over was lost at the
  lease's first submission while that submission was setup — a pending reader's
  proof, authorization setup, or the outer boundary — and the replacement rule
  below would have permitted resubmitting it. That one replacement opportunity
  is spent moving to the writer instead of retrying on the reader, and the lost
  connection is disposed of first; a disposal that was not established ends the
  acquisition rather than licensing the move.

Nothing else moves it: a spent share with no failure on record, a full queue, a
closed runtime, a credential, authentication, or authorization refusal, a
reader `refused` at verification, any other preparation failure, and a loss
after the lease's first submission each end the acquisition on the reader. A
read the caller designated is modeled work, so its replacement stays on the
route that began serving it. A lease that moved keeps the bound authorization:
the writer's connection is authorized before it is admitted, and authorization
setup there is no longer the lease's first submission, so it earns no
replacement of its own.

A reader known to be unavailable — its latest establishment outcome was
*unavailable* (*Acquisition and readiness failures*), and it holds no idle
connection that could serve regardless — delays at most one preferred acquisition
at a time: that one tries it within its share of the budget, and every other moves
to the writer at once without waiting on the reader. If the probing
acquisition's checkout budget expires with the outage still on record, its
checkout fails as *unavailable*. Any connection the route hands over ends that
knowledge. No route is skipped for good, and a `reader-only` acquisition always
waits on the reader for its whole budget and recovers as soon as the reader does.

**A runtime is ready or it is not.** Before publication, acquire a real
connection, prove read-path decoding and require the connection back.
Check one cooperative budget between phases. On expiry start no new phase,
without promising interruption of in-flight calls. A failed open publishes
nothing, releases acquired resources under the release rule below and
reports only the cleanup established.

**Every declared route proves the same login.** A runtime declaring a reader
proves the writer first and then the reader, within the same one budget, and
the reader's proof MUST also establish that it authenticated the writer's
Database Login Identity, however differently the two are credentialed. A
login mismatch or other readiness failure fails the open and releases both
routes, subject to the reader deferral rule below. Readiness adds no
physical-writer check: a writer route that reaches a replica stays valid, and
its writes fail natively.

**An unavailable reader MAY defer its proof.** Where configuration
permits it, a reader that is unavailable — or whose share of the budget
ran out with no other failure on record — leaves the open successful with the
reader's **Route Readiness** `pending` rather than `verified`; configuration MAY
instead require the reader, so the same outage fails the open naming the
reader. Every connection a pending reader hands over runs the readiness proof
before any authorization setup or modeled work, under the acquisition's own
budget and as the lease's first submission, so it spends the one replacement
opportunity that submission carries. The first proof that succeeds makes the
reader `verified`. A proof whose identity or decoding positively does not match
makes a reader that is still pending `refused`, terminally: from then on every
acquisition on it fails as preparation failure, chained to that refusal, and no
proof that succeeds concurrently can admit work after it or undo it. The first
of those two outcomes decides the reader: a mismatch reported after a
concurrent proof has made it `verified` fails only its own acquisition, as
preparation failure. A proof that fails for any
other reason fails only its own acquisition and changes no readiness, and a
credential or authentication refusal met on a pending reader is the same
ordinary acquisition failure it is on a verified one. A deferral and each later
transition are reported once, in fixed text, through restricted resource
reporting.

**One acquisition is single-use.** Creating a connection context from a bound
source takes nothing. Entering it acquires, prepares, establishes the bound
authorization where one is required, and admits, or fails having already run
that same cleanup over whatever partial ownership it took — so nothing is left
for the caller to release, and what the cleanup established is readable on the
context. Leaving it revokes the execution it yielded, restores scoped
authorization where reuse remains possible, and
releases the connection exactly once. Re-entering one, entering one that has
exited, and entering one whose entry failed are each refused without touching
the resource. Each entry yields FRESH execution access even where the physical
connection is reused, so a reference kept past the exit executes nothing and
retains nothing.

Entering opens no transaction and leaving neither commits nor rolls back:
transaction outcomes stay the execution interface's, authoritative and unchanged.

**Physical replacement stays inside the logical acquisition.** An entered
context is one lease, not a promise of one physical session. An adapter MAY
dispose of the physical connection beneath it and take another, but only to
submit again work whose repetition can have no effect — an invocation carrying
read intent, or setup the context or a boundary performs before any callback
runs — and never a callback, a write, or an invocation without read intent. The
replacement is taken within the acquisition's own budget and carries the same
bound authorization. It is not another acquisition: the context still yields one
execution access, reports one cleanup result, and adds no Database Call. Each
intermediate handoff follows the release rule below and is attempted once; one
whose disposal or accounting was not established ends replacement rather than
licensing another checkout. The context's cleanup result describes the
ownership it ended with — the connection it held at release, or the result of
the last handoff when no replacement was obtained — never an intermediate
handoff or a history of them, and it stays absent until the context's entry
fails or its exit completes.

**Admission decides what may finish.** Starting an acquisition reserves no right
to execute. Expiry and closure are decided together immediately before the
connection is handed over. An implementation MAY make an earlier check before
provider setup, but after installing bound authorization it MUST recheck
admission before publication; setup cannot reserve a right to execute across a
concurrent close or an expired budget. A native success that arrives after the
budget is spent is released and reported as a timeout rather than admitted. Work
already admitted may finish everything it was going to do, including statements
it has not issued yet; anything needing a NEW acquisition after a close — a
retry, a delivery that has not read its first page — is refused from then on.

**Close is idempotent and permanent.** It stops admission, detaches the metrics
source described below where it published one, and then releases what the
runtime owns. It neither waits for borrowers nor interrupts their statements.
Detachment precedes the release, so a reading BEGUN after it reports detachment
rather than reaching a resource being torn down, and a release that is slow or
that fails does not widen that window. A reading already in progress is not
revoked by detachment and MAY complete, as the source section below states. Ordinary problems met while closing are diagnostic-only: a Database Root that
refused to close would leave a caller unwinding with nothing better to do.

## What releasing a connection establishes

Every acquisition — however it ends, including a statement failure, a conversion
failure, a transaction that could not be undone, an abandoned delivery, an
observer that raised, and language-native control flow — reaches ONE cleanup
path, and that path reports what it ESTABLISHED rather than what it attempted:

| Outcome | Confirmed meaning |
|---|---|
| Returned | The handoff completed. It promises nothing about retention, idle availability, or later background work |
| Invalidated | Physical disposal was established BEFORE the handoff, and the handoff then completed for accounting |
| ReleaseUnconfirmed | Required disposal or the accounting after it failed, or could not be confirmed |

Cleanup follows the finite phase order **inspect → restore → dispose → return**.
Restore removes scoped authorization only while reuse remains possible; a
restore failure makes disposal mandatory. Its stable condition is
`authorization-restore-failed`, alongside the inspection conditions and the
existing `close-failed` and `handoff-failed` disposal/accounting conditions.

One inspection condition states no problem. Where cancellation ends an operation
whose release is still running, a binding that cannot wait for the result reports
ReleaseUnconfirmed with `not-awaited`: the cleanup continues, and what it
establishes is not known yet. A problem it meets afterwards reaches restricted
resource reporting (`m-execution-lifecycle`).

Reuse is offered only for a connection that is idle, has had scoped
authorization restored, and was not declared suspect by execution. Anything
else is disposed of FIRST and handed back second:
disposal alone would leak the capacity, and a handoff alone would offer a
connection nothing may reuse. Nothing repairs an unexpected state in order to
reuse it, and idle status alone does not establish arbitrary session
cleanliness — safety also rests on owned initialization, controlled execution,
and the absence of raw access to a pooled connection.

Three refusals are required rather than optional. A failed physical disposal
MUST NOT fall back to returning a still-suspect connection. A failed handoff MUST
NOT be retried and MUST NOT be followed by a close, because a return that raised
may still have handed the connection to another borrower. A completed handoff
MUST NOT be inspected afterwards, for the same reason. Exactly-once handling is
therefore a guarantee about the SEQUENCE, never a promise of physical
reclamation when disposal or accounting itself fails.

Cleanup carries a finite, ordered set of issues describing conditions met, not
the disposition reached: a recovered condition may accompany a safe
invalidation. An ordinary post-execution cleanup problem is diagnostic-only and
**preserves what the operation already established** — a successful read, an
exhausted or closed delivery, a committed value, and an existing exception all
survive it — and it never authorizes replay. It does not suppress lost-connection
execution errors, rollback failure, uncertain commit, or fatal and control-flow
exceptions, whose existing precedence and cleanup rules are unchanged.

## Acquisition and readiness failures are outside the SQL categories

An acquisition that produces no usable connection reports one of eight
driver-neutral reasons, with the Route Selection its failure was terminal on
where it selected one: **timeout**, **queue rejected**, **closed**,
**unavailable**, **preparation failed**, **authorization failed**,
**authentication refused**, or **credentials refused**. An implementation
classifies every attempt to establish a physical connection on a route, on
whichever thread made it, and keeps that route's latest outcome so a caller
waiting on a pool learns what its establishment met. An expired checkout reports
the latest failure still on record, regardless of when it was recorded. Only a
usable connection clears the record.

Unavailable covers a dial that met no server, a server not yet accepting
connections, or a server at its connection limit. It also covers a connection
lost while the lease was being set up and a spent budget with an unavailable
dial still on record.
Timeout is a spent budget with no failure on record, including a native success
that arrived after it.
Preparation failure covers establishing or preparing execution access
otherwise: a dial the server refused for any reason not classified here, a
session configuration the codecs cannot execute under, a checkout that handed
over a connection which was not idle, and a route `refused` at verification.
Authorization failure means the provider could not establish the source's bound
authorization. Authentication refused means the server was reached and refused
the connection once it was offered the login's credential: an
authorization-class refusal, and — where a driver reports a connect-time
refusal without its code — a failed dial that reports the credential it sent.
For a codeless refusal, an implementation can recognize a connection limit
from the server's message and report unavailable. After a credential is
offered, a message that exactly matches the server's report that the
requested database does not exist is a preparation failure. Other codeless
refusals, including reworded or translated messages that do not match,
report authentication refused after a credential is offered and unavailable
before it is offered.
Credentials refused means
the Credential Source produced no credential, so nothing was offered to the
server. Each refusal is reported wherever it is what the acquisition met,
whether it was raised on the acquiring thread or read from what the route last
recorded. No modeled statement ran, so nothing was classified: these are not
`m-db-error` categories and no retry rule reads them.

A runtime that did not become ready reports which route and which readiness
phase stopped it and what is known about a connection it had already acquired.
An earlier readiness
failure stays primary; cleanup that follows it reports through the
implementation's restricted resource reporting rather than replacing it.

Over retained capacity, a credential refusal MUST NOT end readiness early.
Establishment is retried for as long as the readiness budget allows, exactly as
a preparation refusal is, unless a limit the adapter's configuration places on
retrying failed establishment ends it first. Either way readiness fails when
that budget is spent — naming the refusal rather than the wait, and
distinguishing a credential that was never produced from a connection that was
produced and then refused. A
mode that establishes on the acquiring thread meets a credential or preparation
refusal there instead, and readiness fails at once with the same naming and
distinction: nothing above the mode's own establishment retries it. A later
acquisition in that mode meets a refusal the same way when it establishes its
own connection; one served by establishment it did not make itself meets the
refusal as what the route last recorded, as over retained capacity.

## A pooling runtime publishes what it measures about itself

A runtime that manages a pool keeps bookkeeping an operator wants and MAY
publish a read-only **Pool Metrics Source** for it — one per pool, each naming
the Route whose pool it reads and the **pool purpose** its connections serve:
`application` for a pool a Read Policy selects, or `reservation` for the
capacity key reservations borrow on the writer. One that manages no pool
publishes none, and absence is an honest answer rather than a source that
reports nothing.

The source is **stable**: one object for the runtime's whole life, shutdown
included, so a holder keeps what it was given and what a close changes is the
ANSWER rather than which object answers. Reading through it runs no statement,
takes no connection, and exposes no credential or native connection — it reads
what the runtime already maintains.

Sampling is a question asked on the reader's own cadence, never a subscription.
It answers exactly one of three:

| Sample | Meaning |
|---|---|
| Available | These are the measurements, as read, and the Route Readiness of the route the pool serves |
| Unavailable | The reading did not happen, and the source is still attached |
| Detached | The runtime has closed; there is nothing to read and nothing was tried |

Unavailable carries the implementation's detached failure projection and stays
ATTACHED: the runtime is alive and a later sample may succeed. What must not
follow is a substituted zero, a stale reading reported as current, or an
immediate retry — a reading nobody took is not a value, and the cadence is the
reader's. An ordinary failure to read is Unavailable rather than a raise; a
control-flow or fatal exception is neither and propagates. A sample already in
progress when the runtime closes MAY complete and report what it measured; every
sample begun after that reports Detached.

Measurements are five required **gauges** — configured minimum and maximum,
managed size, idle availability, and queue length — and the **counters** the
implementation's pool instruments, each a nonnegative integer. They mean what
the pool means by them and MUST NOT be strengthened: managed size includes
capacity reserved before it is ready, a queue length MAY include entries whose
own wait has already expired, counters include the pool's own housekeeping and
MAY reset, and accumulated milliseconds are whole units rather than averages.
The reading is not atomic, so two fields MAY describe instants a moment apart
and no relationship between them is checked. There is no pool-wide count of
connections actively executing: managed size minus idle availability is not one,
and the hold duration a Release reports is one operation's rather than a
pool-wide total.

A counter absent from a successful reading is zero, which is what a pool means
by omitting a counter it has never incremented. A missing gauge, a value that is
not a nonnegative integer, and a measurement that cannot be read at all are each
Unavailable instead. Measurements the contract does not name are ignored, so a
pool that instruments something new is still readable.

## The dialect is preserved through every port that stands in for another

Decorators and transaction-scoped ports report the wrapped port's
dialect. Concrete adapters expose it without a connection. Adapter,
driver and configuration identity stay with the composition root,
outside the port and harness envelopes.

The port carries two independent optional requests unchanged for one
boundary: `isolation` (Isolation Level) and `accessMode` (Access Mode,
`read-only` prohibiting writes the database can refuse, or `read-write`).
Report a boundary failure if either cannot be honored exactly. Omission
leaves the adapter's default. Modeled transactions always supply both
explicitly (`m-execution`).

A freshly parsed document transfers to the read consumer as owned input; the adapter does not
freeze every ordinary read. A predecessor or evidence owner MAY retain the
transferred document by reference while no public path reaches it, and makes it
recursively immutable before it crosses the port again as a bind.

## The portable isolation vocabulary

Parallax names exactly three Isolation Levels, each defined by the anomalies it
forbids rather than by any vendor's implementation of it. The serialized values
are `read-committed`, `repeatable-read`, and `serializable`.

| Level | Forbids | Still permitted |
|---|---|---|
| Read Committed | dirty reads | nonrepeatable reads, phantoms, serialization anomalies |
| Repeatable Read | dirty reads, nonrepeatable reads | phantoms, serialization anomalies such as write skew |
| Serializable | all of the above; committed participating transactions are equivalent to some serial order | a retryable failure rather than eventual success |

No other level or substitution is allowed. Never require a permitted
anomaly. Where phantoms are permitted, a deep fetch or paged stream has
no portable cross-statement predicate consistency guarantee.

Serializable protects committed outcomes only among transactions that all
request it. Engines may differ in blocking and may refuse a participant
with a retryable failure.

### Mapping obligations

Apply both requests before the callback on each physical attempt.
Never issue a query to force snapshot acquisition.

Check the connection default once at intake, even when a concrete level
will be requested. Preserve a default effectively at least Read Committed.
Refuse a weaker default as a connection error. Where the adapter owns the
connection this check runs at initialization and refusal is an acquisition
preparation failure.

Manage any required session state for the attempt only. On MariaDB set
`innodb_snapshot_isolation` to `ON` throughout Repeatable Read and `OFF`
throughout Read Committed, regardless of defaults. Never set it for
Serializable.

Setup failure means the boundary never opened and no callback runs.
Leave subsequent users the session state they would have had without
the attempt. Failed restoration after commit or rollback preserves that
outcome and requires discarding the connection.

### Adapter profile — nonportable, per engine

These profiles support dialect-keyed assertions only. Nothing above
the adapter may depend on them as portable behavior.

| Decision point | Postgres | MariaDB |
|---|---|---|
| Read Committed | fresh statement snapshot; a statement that waited on a row another transaction changed re-evaluates its conditions against that row's new version while keeping the versions of every other row it read | fresh statement/read snapshot with `innodb_snapshot_isolation` off, so no snapshot conflict raises `1020`; a statement that waited on a row another transaction changed re-reads that row's committed version, and a key-selecting statement may then exclude a row Postgres would still write |
| Repeatable Read | transaction-stable snapshot taken by the first statement; no phantoms on supported versions; write skew possible; writing or locking a row whose physical version changed after the snapshot raises `40001`, whether or not a modeled value changed | transaction-stable snapshot with `innodb_snapshot_isolation` on, taken by the first consistent read; no phantoms on the supported floor; write skew possible; a locking read or write of a row changed after that read view raises `1020`, which retries, while a transaction that writes before it reads anything has no read view yet and writes the latest committed row |
| Serializable / conflict behavior | SSI; conflict raises `40001`, which retries | shared locking reads and range protection; conflict raises `1213`, which retries |
| Read-only transactions on a reader route | a hot standby begins Read Committed and Repeatable Read and refuses Serializable with `0A000`, so a reader route declares only the first two | no reader route is declared |

Two-session compatibility cases qualify Read Committed and Repeatable
Read per dialect. A stable snapshot neither validates a caller's earlier
revision nor coordinates concurrent gap creation, prevents write skew
or guarantees a predicate at commit.

Grade MariaDB **12.3.2+** only, requiring both
[MDEV-36639](https://jira.mariadb.org/browse/MDEV-36639) and
[MDEV-39263](https://jira.mariadb.org/browse/MDEV-39263). Snapshot
conflicts classify as `deadlock` on both engines (`m-db-error`).

## One error instance per failed invocation

Create a fresh error at each port failure site. Never share an instance
across statements or invocations, including pipeline failures, ordered
statement failures and interruptions, and transaction begin, commit or
rollback failures. Call attribution depends on identity. `CallbackRaised`
preserves the caller's original object.

Every adapter proves this under the [database-provider test contract](database-provider-test-contract.md).
Consumers need not retain past errors to detect reuse.

## Concrete adapter artifacts — one per database type

Each independently deployable adapter implements the port over one
driver, its only database-specific external runtime dependency. Its
only Parallax dependencies are the port and pure dialect layer. It owns
driver setup, connection and pool acquisition and result conversion
under `m-dialect`. Only the composition root selects and injects the
concrete adapter. Runtime layers above it depend solely on the port for
database access.

Adding a database adds an artifact and enforcement scope, leaving the
behavioral graph and port unchanged. See the
[required artifact topology](modules.md#required-production-artifact-topology).

## Managed at the boundary, wire at the grader

Normalize raw cells once at the boundary (*The port contract*).
Adapters contain no result rendering or grading. Above the port the
harness uses explicit Metadata to render managed values to canonical
Wire (`m-conformance-adapter`, `m-wire`). Grade by exact structural
equality except for explicit case tolerances (`m-case-format`).

`DocumentRead` is likewise a managed transport value, but never a developer or
grader result cell. The compiled row transform consumes it to preserve or
classify the document carrier before ordinary row/graph serialization. A harness
that observes a logical row therefore renders the classified logical member, not
the `DocumentRead` tag.

## Deployable packaging contract

The abstract port and pure dialect strategies may ship together or in
separate driver-free artifacts. Each adapter depends on its matching
strategy, never the reverse. Keep SQL dialect rules outside adapters.
Installing an adapter must not install, initialize or load any other
adapter or driver.

A **credential-provider artifact** supplies configuration at the
composition root. Neither the port, adapters nor runtime layers above
them may require it. Its engine-independent part depends on no adapter.
An engine-specific surface may depend on the one adapter it configures.

## Test obligation

The [database-provider test contract](database-provider-test-contract.md)
covers the database-free dialect suite, real-database smoke tests per
adapter and the `m-case-format` provider contract.
