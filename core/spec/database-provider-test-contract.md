# Database Provider Test Contract

For each supported database a language implementation must show equivalent
proof at all three layers. These obligations test the module contracts,
schemas, cases and adapter. They prescribe no runtime API or file structure.

## 1. Database-free dialect contract

The pure `Dialect` layer has no I/O and no driver dependency. One conformance suite
covers every supported database, and a provider missing an answer fails it; adding
a database extends that suite rather than creating a one-off.

Each row proves the database's answers for the `m-dialect` decision catalog:

- stable dialect identifier used as the per-dialect `sql` key in a case's `then.statements` entries
- identifier quoting, including reserved and non-simple identifiers
- neutral `NULL` ordering for ascending and descending sort keys
- row-limit rendering
- shared read-lock application for locking-mode object reads and omission for
  optimistic-mode object reads
- neutral scalar to column-type mapping, including parametric decimals and
  bounded strings
- bytes projection shape and any projection-introduced binds, and the projected
  cell decoding to the same octets in either case
- temporal infinity bind representation
- paired document-read parsing, including distinct `SqlNull` and
  `StructuredDocument(document: JSON null)` results when the raw driver values use
  the same host-language null sentinel
- native error-code classification

## 2. Real-database adapter smoke contract

Exercise every shipped adapter through its real driver, independently of
the case runner. Cover:

- canonical SQL with bind placeholders and literal placeholder characters
  reaches the driver correctly through `execute`, `executePipeline`,
  `executeWrite`, and, where present, `orderedWriteTransport`; conversion is
  applied once per statement at the adapter boundary, including literal
  percent and `%s` text in string literals and quoted identifiers
- construction from the language's documented connection configuration
- a managed scalar read returning adapter-boundary values, not driver defaults
- precision-sensitive managed values read exactly through the adapter
- a Structured Column read whose SQL presence/value pair becomes one managed
  `DocumentRead`, with the presence cell absent from the returned row and SQL
  `NULL` distinct from JSON null
- ordinary and Structured Column reads return positional rows in select-list
  order, without exposing driver column-name mappings
- two independent reads submitted through `executePipeline` use distinct result
  handles, return their row batches in statement order, and complete in one
  pipeline synchronization; array-valued child keys cross the adapter as one
  bound parameter
- a single read and a pipeline of reads each submitted with read intent
  (`m-db-port`), answering exactly what the same submission answers without it,
  and row-producing DML through `execute`, whose submission carries no read
  intent unless its caller asserts one
- an adapter that answers `orderedWriteTransport` absent proves only that it does.
  One that holds the operation (`m-db-port`) proves, against the real driver:
  each presented statement converted from canonical SQL once and executed in
  order, answering its own count; mixed statement kinds and tables in one
  invocation; a server statement error reported as that statement's own fresh
  failure, followed by confirmed non-execution of the statements it kept from
  executing; an ordinary interruption reported as the confirmed outcomes it
  established, an unconfirmed span, and only an established unsent suffix,
  without a fabricated outcome; cancellation and fatal exceptions propagating
  as themselves rather than as a result; and cleanup that does not return a
  connection an interrupted invocation left in an unknown state for reuse
- a transaction callback that commits on success and reports `Committed(value)`
- distinct `BeginFailed`, callback- and commit-triggered `RolledBack`, and
  callback- and commit-triggered `RollbackFailed` boundary outcomes
- each portable Isolation Level alone and paired with each Access Mode.
  In the callback check the server's own reported names. After level-only
  requests, omit the level and verify the connection default. After paired
  requests, omit both and verify both defaults. Prove native write refusal
  in a read-only boundary
- at the driver seam, failed level or mode setup producing `BeginFailed`,
  no callback and no open transaction. Discard unsafe connections and
  continue on another
- once at connection intake, refusal of a default below Read Committed
  as a connection error where the engine honors such a default. Preserve
  defaults at or above the floor
- for adapter-owned connection lifetimes, actual reuse, bounded capacity
  (two scopes fill it, a third waits), queue overflow refusal, acquisition
  timeout, no admission after close and independent runtimes from one
  configuration. Internal suites cover checkout in a transaction, physical
  close failure and ambiguous return
- identical per-connection setup at initial capacity, growth, replacement
  and on-demand establishment. Read back the same boundary values across
  several acquisitions in each retention mode
- for a Credential Source supplied through documented adapter configuration,
  one request per physical connection and none on reuse. Cover those four
  paths plus maximum-lifetime retirement. Identify sessions on the server.
  Authenticate the same login with Driver-Managed Credentials, making no
  request and supplying no password
- for a source yielding no credential, the credential-refusal reason or
  phase and cause at retained readiness, retained runtime acquisition and
  on-demand acquisition. The last reports immediately on its own thread.
  With default retry limits retained readiness retries within budget.
  Other source exceptions become fixed-text credential refusals preserving
  the cause, with no source message in driver pool logs
- for a reader route, two endpoints on one server with separate capacity
  and credential sources. Each strict policy leases only its route, each
  source serves only its own physical connections, and both routes use
  the same login and bound authorization. Declare no reader read-only
  level the standby refuses. Check [readiness](m-db-port.md#acquisition-and-readiness-failures-are-outside-the-sql-categories)
  writer first, releasing both routes on open failure. An unreachable
  required reader prevents opening. A deferrable one stays pending. Even with
  deferral, a bad reader password fails opening as authentication refusal
  and an absent reader database as preparation failure
- for a reader route, preferred acquisition on a healthy reader, writer fallback with a
  transaction under bound authorization for an unreachable reader, and
  no fallback for a busy reader. Internal suites cover different reader
  login, pending reader refusal and recovery, concurrent proofs, at most
  one acquisition probing a known unavailable reader, deadline allocation
  and connection loss during setup
- where physical replication exists, a real standby. Check on the servers
  that reader sessions are in recovery under the writer login, writes fail
  natively as read-only and an unsupported read-only isolation level fails
  natively. Pause replay. A committed change appears on writer reads but
  not reader or preferred reads until replay passes the writer log position.
  Cover eager and streamed reads in every representation and Storage Layout.
  A standalone stream may exhaust without lagging rows or see later replay
  positions across pages. In a reader Repeatable Read read-only transaction,
  it retains the first snapshot across resumed replay
- a **connection that is idle between operations**: a standalone statement opens
  no implicit whole-operation transaction, so a connection comes back with no
  transaction of its own and the next scope over it starts clean
- **isolation between two concurrent scopes** of one runtime: uncommitted work in
  one is not visible in the other, and becomes visible when it commits
- a bytes write round trip through the dialect bind seam
- affected-row semantics for matched and unmatched DML
- **row-producing DML** through `execute` (`m-db-port`): an insert answering a
  value it stored returns it as a positional managed row inside a transaction
  that also runs a count-only write, and a row-producing statement
  that fails translates like any other and leaves the connection usable for the
  next statement
- feasible transient classification through the portable database error surface
- a derived Physical Index Name at exactly the engine's identifier limit,
  with the readable half shortened. Verify the stored catalog name matches
  exactly, fingerprint intact
- a duplicate whose neutral error names the violated index from structured
  driver diagnostics, matching the creating Schema Delta.

If local tooling makes a transient proof impractical, record the gap and
the deeper suite proving that classification in the language testing map.

Where a level needs session state (`m-db-port`, including MariaDB Read
Committed and Repeatable Read), prove at the driver seam that each retry
gets the required state, and that commit and rollback restore the prior
state before reuse. Prove a failed restore preserves the outcome and
discards the connection. The API suite also runs the portable `boundary` cases.

Prove **dialect binding**. This needs no database. Read each adapter's metadata
without connecting and verify it identifies the strategy the adapter executes.
The transaction body port preserves the opening port's dialect. Enumerate
all shipped port decorators and verify each preserves a wrapped port's
dialect that no shipped adapter declares.

Prove **failure-instance identity** on one adapter with a driver reusing
one exception object. Repeat failures at every site (`execute`,
`executePipeline`, `executeWrite`, transaction begin, commit and rollback).
Every port exception must be distinct within and across sites, preserving
category, native code and message. A database-free test suffices.

A transaction body's own exception must propagate unchanged after
successful rollback, even for a driver exception. A driver failure during
rollback surfaces as the translated boundary error instead. Test both
branches, including one exception object shared by body and rollback.

## 3. Provider and matrix contract

The `m-case-format` database provider is the case-runner provisioning surface. It
is selected at the composition root and must not leak concrete driver dependencies
into above-seam runtime modules.

A provider contract suite must prove these capabilities; the names below label them
and need not exist:

- `reset`: return the database to an empty, isolated state: drop and recreate
  every location (PostgreSQL schema, MariaDB database) the case's resolved
  bindings place a table or sequence in, and every location an earlier reset
  created, so no case leaks resources into the next; then grant the case's
  sessions access to every bound location. Only provider-owned locations are
  reset — a provider never treats arbitrary deployment resources as its own
- `applyDdl`: apply the ordered DDL derived for a case model under its binding
- `loadFixtures`: resolve fixture cells through the target Entity Layout and
  insert them in Table Layout order into the physical table the case binding
  places each Entity's rows in
- `query`: execute row-returning canonical SQL and return wire-normalized rows
- `exec`: execute DML and return affected rows
- `execRolledBack`: execute DML in a transaction that is rolled back
- `peer`: expose an independent connection for concurrent-writer
  checks when the language's composition root needs one. Where the target
  owns connection lifetimes, this is a **separately owned** session the caller
  closes — never a connection borrowed from what serves application work, and
  never a raw accessor on a Database Root
- `session`: open a manual-commit held session at the level a case resolves,
  and in an access mode where one is requested, one context per attempt of a
  two-session choreography. Where the engine needs session state for that level or mode,
  the provider owns it as an adapter does
  (`m-db-port` *Mapping obligations*): each context saves the state before
  configuring the level or mode and, on exit, rolls back an unfinished transaction,
  restores the saved state, and closes the connection. A cleanup failure never
  replaces the body's own failure. A session also lifts its lowered lock-wait
  budget on request, for a statement a choreography expects to wait on its peer
- `lockWaits`: report how many transactions of the provider's database are
  waiting for a lock now, read from the engine's own lock-wait view, so a
  choreography's blocking step is proven to wait rather than merely to run slowly
  (`m-case-format` *Error cases*)
- `catalog`: report what the database itself holds for a named set of tables —
  each table's columns with their types and nullability, and each index with its
  ordered columns and its uniqueness. Exclude column ordinals. Compare
  the actual catalogs produced by Schema Delta and independent provisioning.

A provider whose `session` owns engine session state owes the two session-state
proofs section 2 asks of an adapter, against that session owner: the restored
value read back from the real server over repeated contexts, and, at the driver
seam, a failed setup that runs no body and a failed restore that keeps the
outcome already reached, fails the run visibly, and closes the connection.
Where `m-db-port` *Adapter profile* grades an engine release
floor, the provider pins that engine's image by digest and asserts the release
the booted server reports against the floor, because a digest names an image
rather than a release.

The provider matrix must be declared with named profiles. A profile records:

- provider/adapter under test
- case-selection rule
- whether it is full or partial
- expected included case ids or a mechanically checked count
- explicit exclusions with reasons
- the command or recipe that runs it

Derive the profile's dialect only from adapter metadata, without a
connection or container. The matrix recipe and every profile selector
must resolve the same declaration. A run takes a profile, whose own
recipe opens the database it reports against, even when two profiles
share a dialect.

A full profile runs every case in the claimed slice for that dialect. A partial
profile is first-class only when its omissions are explicit. In particular, a
second dialect with incomplete `m-case-format` coverage must classify cases whose
`then.statements` entries carry no `sql` key for that dialect as profile
exclusions, not as silent skips.

## Reporting

Database-backed suites may be skipped when Docker or another documented database
substrate is unavailable. The skip must be visible in the test output or final
verification report, and the language implementation must report which
database-backed checks were skipped.
