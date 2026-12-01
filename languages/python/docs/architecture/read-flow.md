# Read flow

> **Status:** a non-normative map of the current Python implementation. The
> [specification](../../../../core/spec/00-overview.md) and the
> [Python binding](../../spec/python.md) own behaviour; where this page and they
> disagree, they win. [The read flow](../../../../docs/concepts/read-flow.md)
> explains the same flow in domain terms.

This page follows one read through the code, from the method you call to the values
you get back. Four diagrams cover it: which public surface enters which read, how a
query becomes a judged Page, how a Page becomes Typed or Wire values, and where eager,
milestone-set and streamed delivery part ways.

Diagrams and prose use short names. The *Symbols* list closing each section names
every implementation symbol the section mentions by its defining module, as
`module:QualifiedName`.
[`check_architecture_references.py`](../../tools/check_architecture_references.py)
checks that each of those references names a declaration in that module; whether the
arrows between them are right is for review.

## Which public surface enters which read

`root` is a `Database`, `db` a `ScopedDatabase`, `rtx` a `ReadOnlyTxnContext` and `tx`
a `TxnContext`.

```text
Database (root) — owns, through RootResources, the runtime, the Serving Model, the
  │               ReadPlanCache and the TransactionRunner, once for every scope
  ├ using_database_login()
  └ using_principal(principal)
            │
            ▼
     ScopedDatabase (db) — wraps one ExecutionScope
       ├ db.find / db.stream / db.wire.find / db.wire.stream
       │     → ExecutionScope → a StandaloneRead per operation
       ├ db.read_only(fn) → TransactionRunner.read_only
       │     → ReadOnlyTxnAttempt per attempt → read_only_context_for → rtx → fn(rtx)
       └ db.transact(fn)  → TransactionRunner.transact
             → TxnAttempt per attempt         → transaction_for       → tx  → fn(tx)

rtx.find / rtx.page / rtx.stream / rtx.wire.* → the ReadOnlyTxnAttempt
 tx.find /  tx.page /  tx.stream /  tx.wire.* → the TxnAttempt

public spelling     captured as (convert_query)                representation        graph execution
──────────────────  ─────────────────────────────────────────  ────────────────────  ───────────────────────
Typed find/page/    ObjectQuery → typed_read_query             TypedRepresentation   read_whole_result /
  stream              → AuthoredQuery                          .at(scope)            read_offset_page /
                                                                                     StreamDelivery
Wire find/page/     mapping → deserialize → ObjectQueryNode    WireRepresentation    read_whole_result /
  stream            ObjectQueryNode → itself                   .at(scope)            read_offset_page /
                    ObjectQuery → typed_read_query                                   StreamDelivery
                    ObjectQuery → typed_read_query
                      → AuthoredQuery
```

Each call site passes one `ReadRepresentation` value: its `convert_query` captures the
spelling, and its `publication_for` builds the delivery's publication once a selection
is adopted.

The root selects authority and derives option aliases; it runs no read itself. The
runner constructs each attempt inside the port's transaction callback and only then
builds the context the callback receives, so a callback never sees a half-wired
attempt. A retry constructs a fresh attempt; a joining call reuses the active one.

`ExecutionScope` never looks for an active transaction, so calling `db.find` inside a
callback still runs a standalone read on its own connection. The three lane objects —
`StandaloneRead`, `ReadOnlyTxnAttempt` and `TxnAttempt` — all satisfy one protocol,
`ReadExecution`, which supplies the bracket a read runs inside; everything after the
capture is the same code for every lane and both representations. Typed and Wire reads
share one instance-form plan. Row form belongs to a write's acquisition, which passes
its described read through `ReadPlanner.plan_acquisition` and consumes judged member
rows; it publishes nothing. Read Delivery derives its target or coverage lock and
caches its preparation, while acquisition keeps its activity and consumption brackets.

### Symbols

- `parallax.snapshot._handle._database:Database`
- `parallax.snapshot._handle._database:ScopedDatabase`
- `parallax.snapshot._handle._database:ScopedDatabase.find`
- `parallax.snapshot._handle._database:ScopedDatabase.stream`
- `parallax.snapshot._handle._database:ScopedDatabase.wire`
- `parallax.snapshot._handle._database:ScopedDatabase.read_only`
- `parallax.snapshot._handle._database:ScopedDatabase.transact`
- `parallax.core._execution._root:DatabaseRoot.using_database_login`
- `parallax.core._execution._root:DatabaseRoot.using_principal`
- `parallax.core._execution._root:RootResources`
- `parallax.core.internal.read_delivery._read_plan:ReadPlanCache`
- `parallax.core.internal.read_delivery._read_plan:ReadPlanner.plan_acquisition`
- `parallax.core._execution._transaction._runner:TransactionRunner.transact`
- `parallax.core._execution._transaction._runner:TransactionRunner.read_only`
- `parallax.core._execution._scope:ExecutionScope`
- `parallax.core._execution._read_pipeline:StandaloneRead`
- `parallax.core._execution._read_pipeline:ReadExecution`
- `parallax.core._execution._transaction._attempt:ReadOnlyTxnAttempt`
- `parallax.core._execution._transaction._attempt:TxnAttempt`
- `parallax.snapshot._handle._transaction:ReadOnlyTxnContext`
- `parallax.snapshot._handle._transaction:ReadOnlyTxnContext.find`
- `parallax.snapshot._handle._transaction:ReadOnlyTxnContext.stream`
- `parallax.snapshot._handle._transaction:ReadOnlyTxnContext.wire`
- `parallax.snapshot._handle._transaction:TxnContext`
- `parallax.snapshot._handle._transaction:TxnContext.find`
- `parallax.snapshot._handle._transaction:TxnContext.stream`
- `parallax.snapshot._handle._transaction:TxnContext.wire`
- `parallax.snapshot._handle._transaction:read_only_context_for`
- `parallax.snapshot._handle._transaction:transaction_for`
- `parallax.snapshot._handle._wire:WireDatabaseView`
- `parallax.snapshot._handle._wire:WireDatabaseView.find`
- `parallax.snapshot._handle._wire:WireDatabaseView.stream`
- `parallax.snapshot._handle._wire:WireTransactionView`
- `parallax.snapshot._handle._read:wire_read_query`
- `parallax.core.internal.object_query._fluent:ObjectQuery`
- `parallax.core.internal.object_query._fluent:typed_read_query`
- `parallax.core.internal.entity._expressions:AuthoredQuery`
- `parallax.core.internal.object_query._nodes:ObjectQueryNode`
- `parallax.core.internal.object_query.serde:deserialize`
- `parallax.core._execution._read_pipeline:ReadRepresentation`
- `parallax.snapshot._handle._read:TypedRepresentation.at`
- `parallax.snapshot._handle._read:WireRepresentation.at`
- `parallax.core._execution._read_pipeline:read_whole_result`
- `parallax.core._execution._read_pipeline:read_offset_page`
- `parallax.core.internal.read_delivery._acquired_rows:publishable_member_rows`
- `parallax.core.internal.read_delivery._stream:StreamDelivery`

## From query spelling to a judged Page

An eager graph read, from the lane's entry point to the sealed Page:

```text
 ExecutionScope.find / ReadOnlyTxnAttempt.find / TxnAttempt.find
   │ refuse_reentry
   │ the read's selection: ExecutionScope.begin adopts one (AdoptedExecution)
   │   → SelectedReadModel; an attempt reuses the one it adopted at open
   │ representation.publication_for(selected) → TypedPublication | WirePublication
   │   (the Typed one refuses a selection with no EntityGraphConstruction)
   │ representation.convert_query(query) → ReadQuery: AuthoredQuery | ObjectQueryNode
   ▼
 read_whole_result(read, query, publication, planner)                 _read_pipeline
   │ interpreted(selected, query)
   │   ObjectQueryNode → itself
   │   AuthoredQuery   → typed_query_interpretation: InterpretedQuery with lazy
   │                     predicate and Include adapters
   ▼
 resolve_read_query(..., form="graph")                                  _read_query
   │ resolve the target → validate_object_query → refuse deferred_features
   ▼
 ResolvedObjectQuery
   │ ReadExecution.run_read — the lane's bracket, entered only after the gate:
   │   StandaloneRead      open the Read root, then lease this operation's connection
   │   ReadOnlyTxnAttempt  TxnAttemptLifetime.ensure_open, Read activity, attempt's connection
   │   TxnAttempt          UnitOfWork.read flushes pending writes, Read activity,
   │                       attempt's connection
   │ → ReadInputs(connection, preference, evidence_context)
   ▼
 ReadPlanner.plan(edition, model, dialect, query, preference)            _read_plan
   ▼
 ReadPlanCache: hit → reuse; miss → build below, once per key
   ├ decide kind, milestone shape and evidence eligibility
   ├ milestone set: reuse the resolved shape to derive Continuation Order
   ├ read_planning.plan → ObjectQueryPlan
   │     root: PlannedEntityQuery
   │     includes: IncludeTree
   │     fetch_steps: QueryFetchStep | BackReferenceFetchStep
   ├ _takes_shared_lock(versioning, entity, preference) for the root and each query fetch step
   ├ compile_template(cached root, each query fetch step) / compile_read(uncached root)
   │                                                                     sql_gen._compile
   │     resolve storage layout, inheritance and physical reads; append the lock
   │     a SelectListBuilder per select list renders each cell           sql_gen._select_list
   │       (the dialect renders scalar cells) and records what it carries
   │     → SelectListBuilder.result_contract → one ReadResultContract:
   │       each Entity's member sources, a scalar slot per cell, and the
   │       ordinals of the row identity, the shared document and each coordinate
   ├ bind(model, result_contract, projection) → a ReadRowConverter per compiled read
   └ ReadPlan: kind + purpose + milestone shape + prepared read work
   │ rendered for this query: current Pin and query values; predicate operands, finite
   │ temporal bounds, a page's cap and offset, and a stream page's seek coordinate
   │ are bound
   ▼
 PageReadContext(connection, calls, fresh origin collector)             _page_reader
   │ publication.from_find(read_page(plan, context), plan.milestones)   _read_pipeline
   ▼
 read_page(plan, context, optional PageRequest)                         _page_reader
   ▼
 execute_read(connection, CompiledRead, calls)                          _fetch
   LoweredStatement + document-read ordinals → canonical SQL → DatabaseConnection.execute
   ▼
 driver rows
   ▼
 ReadRowConverter.record_rows → PageBuilder                             _row_converter
   row_identity: the concrete Entity from the identity cell, the shared document
   from its cell, skipped where every row names one Entity; each member read at its
   own cell or at its name in that document; record the row identity; judge the
   payload now on a level that records each row key once, else when it is needed;
   the origin collector observes each fetched row
   ▼
 each round of ready fetch steps (ReadPlan.ready_fetches):
   guarded_parents → gather_keys → CompiledTemplate.render(keys, query=query)
   one statement: execute_read; several: DatabaseConnection.execute_pipeline
   record rows → attach_children / attach_back_reference / attach_empty
   ▼
 PageBuilder.finish(root refs, plan.pin)
   ▼
 PageResult(page, includes, origins = collector.origins_for(page))
```

The gate runs before the bracket, so a query the model refuses opens no activity,
acquires no connection and flushes nothing. A stream crosses the same gate once, when
it is entered, through `ExecutionScope.resolved` or the attempt's `resolved`.

A `CompiledRead` carries its statement, the `ResolvedReadProjection`, the
document-read ordinals and one `ReadResultContract` together. The `SelectListBuilder` that renders a select list builds the contract from
the cells it emitted, so where each value sits in a driver row is recorded once, when
the statement is rendered. It refuses a select list that does not carry what its plan
requires, union branches or NULL-tail branches whose cells disagree, and two cells one
Entity would publish under one key. `bind` builds the converter from that same contract
and projection. Binding, conversion, row identity and Continuation Order coordinates
all index the folded row by ordinal, so no column alias is reconciled per row, and
nothing above this stage knows whether an Entity is stored in Columns or as a document.
A position with no concrete subtype compiles to `EmptyRead` and executes no statement.

`_takes_shared_lock` answers no when there is no Concurrency Preference, which is
the case for every standalone and read-only read; inside a writable attempt each level
asks the Concurrency Facet about its own Entity, and SQL lowering receives only that
yes or no.

`ReadPlanCache` (owned once by `RootResources`) keeps the reusable planning products
and nothing else: no execution query, Pin, collector, Page, result, connection, evidence
or publication. The [Python execution binding](../../spec/execution.md#models-roots-and-scopes) defines its
key. A cached plan is planned with the place each predicate operand and finite
temporal bound renders from, compiled once into templates, and released from those
associations before the plan is kept. Every delivery renders the root template from its
own query, and each child level it executes from that query and the level's gathered
keys, so a propagated As-Of coordinate is the current one. A miss whose key differs
from a cached plan's only in its page shape reuses that plan's fetch work and plans
only the root. A zero-capacity `ReadPlanCache` builds the same products through the
same code without keeping them. A single-instant
publication shares its prepared schema; milestone-set and write-support Pages each get
a fresh plain schema. Write-support converters defer occurrence judgement and retain
raw documents for acquisition. Validation and read admission stay outside the cache.

### Symbols

- `parallax.core._execution._scope:ExecutionScope.find`
- `parallax.core._execution._scope:ExecutionScope.begin`
- `parallax.core._execution._scope:ExecutionScope.resolved`
- `parallax.core._execution._transaction._attempt:_TxnAttemptBase.find`
- `parallax.core._execution._transaction._attempt:_TxnAttemptBase.resolved`
- `parallax.core.execution_lifecycle._activity:refuse_reentry`
- `parallax.core._execution._adoption:AdoptedExecution`
- `parallax.core._execution._publication:SelectedReadModel`
- `parallax.core._execution._read_pipeline:ReadRepresentation.publication_for`
- `parallax.core._execution._read_pipeline:ReadRepresentation.convert_query`
- `parallax.snapshot._handle._read:TypedRepresentation.publication_for`
- `parallax.snapshot._handle._read:TypedPublication`
- `parallax.snapshot._handle._read:WirePublication`
- `parallax.core.internal.entity._graph_construction:EntityGraphConstruction`
- `parallax.core._execution._read_pipeline:ReadQuery`
- `parallax.core._execution._read_pipeline:interpreted`
- `parallax.core.internal.object_query._nodes:InterpretedQuery`
- `parallax.core.internal.entity._authored_resolver:typed_query_interpretation`
- `parallax.core._execution._read_query:resolve_read_query`
- `parallax.core.internal.object_query.validate:validate_object_query`
- `parallax.core._execution._features:deferred_features`
- `parallax.core.internal.object_query._resolved:ResolvedObjectQuery`
- `parallax.core._execution._read_pipeline:ReadExecution.run_read`
- `parallax.core._execution._transaction._lifetime:TxnAttemptLifetime.ensure_open`
- `parallax.core._execution._unit_work.uow:UnitOfWork.read`
- `parallax.core._execution._read_pipeline:ReadInputs`
- `parallax.core._execution._read_pipeline:ReadInputs.connection`
- `parallax.core._execution._read_pipeline:ReadInputs.preference`
- `parallax.core._execution._read_pipeline:ReadInputs.evidence_context`
- `parallax.core.internal.read_delivery._page_reader:PageReadContext`
- `parallax.core.internal.read_delivery._page_reader:read_page`
- `parallax.core.internal.read_delivery._read_plan:ReadPlanner.plan`
- `parallax.core.internal.read_delivery._read_plan:ReadPlanCache`
- `parallax.core.internal.read_planning:plan`
- `parallax.core.internal.read_planning:ObjectQueryPlan`
- `parallax.core.internal.read_planning:ObjectQueryPlan.root`
- `parallax.core.internal.read_planning:ObjectQueryPlan.includes`
- `parallax.core.internal.read_planning:ObjectQueryPlan.fetch_steps`
- `parallax.core.internal.read_planning:PlannedEntityQuery`
- `parallax.core.internal.read_planning._include_tree:IncludeTree`
- `parallax.core.internal.read_planning:QueryFetchStep`
- `parallax.core.internal.read_planning:BackReferenceFetchStep`
- `parallax.core.internal.read_planning:ResolvedReadProjection`
- `parallax.core.internal.read_delivery._read_plan:_takes_shared_lock`
- `parallax.core.internal.sql_gen._compile:compile_read`
- `parallax.core.internal.sql_gen._compile:compile_template`
- `parallax.core.internal.sql_gen._compile:CompiledRead`
- `parallax.core.internal.sql_gen._compile:CompiledTemplate.render`
- `parallax.core.internal.sql_gen._select_list:SelectListBuilder`
- `parallax.core.internal.sql_gen._select_list:SelectListBuilder.result_contract`
- `parallax.core.internal.dialect:Dialect.render_scalar`
- `parallax.core.internal.sql_gen._inheritance:ReadResultContract`
- `parallax.core.internal.sql_gen._inheritance:ReadResultContract.entity_sources`
- `parallax.core.internal.sql_gen._inheritance:ReadResultContract.slots`
- `parallax.core.internal.sql_gen._inheritance:ReadResultContract.identity_ordinal`
- `parallax.core.internal.sql_gen._inheritance:ReadResultContract.shared_document_ordinal`
- `parallax.core.internal.sql_gen._inheritance:ReadResultContract.coordinate_ordinals`
- `parallax.core.internal.sql_gen._inheritance:EntitySources`
- `parallax.core.internal.read_delivery._row_converter:bind`
- `parallax.core.internal.read_delivery._row_converter:ReadRowConverter`
- `parallax.core.internal.read_delivery._row_converter:ReadRowConverter.record_rows`
- `parallax.core.internal.read_delivery._row_decoding:row_identity`
- `parallax.core.internal.read_delivery._read_plan:ReadPlan`
- `parallax.core.internal.read_delivery._read_plan:ReadPlan.ready_fetches`
- `parallax.core.internal.read_delivery._read_plan:EmptyRead`
- `parallax.core.internal.read_delivery._page._views:ViewSchema`
- `parallax.core.internal.read_delivery._fetch:execute_read`
- `parallax.core.internal.sql_gen._context:LoweredStatement`
- `parallax.core.internal.db_port:DatabaseConnection.execute`
- `parallax.core.internal.db_port:DatabaseConnection.execute_pipeline`
- `parallax.core.internal.read_delivery._page._rows:PageBuilder`
- `parallax.core.internal.read_delivery._page._rows:PageBuilder.finish`
- `parallax.core.internal.read_delivery._fetch:guarded_parents`
- `parallax.core.internal.read_delivery._fetch:gather_keys`
- `parallax.core.internal.read_delivery._fetch:attach_children`
- `parallax.core.internal.read_delivery._fetch:attach_back_reference`
- `parallax.core.internal.read_delivery._fetch:attach_empty`
- `parallax.core.internal.read_delivery._page_reader:PageResult`
- `parallax.core.internal.read_delivery._page_reader:PageOriginCollector.origins_for`
- `parallax.core._execution._root:RootResources`

## From Page to application values

```text
 PageResult (Page + IncludeTree; publication origins where eligible; a page's outcome)
              │
              ▼
 TypedPublication | WirePublication
   .roots_of(page, includes, atomic, origins, milestones)                _handle/_read
              │   a milestone root's pin comes from its own edge
              ▼
 publish_roots: one pass per Page                                       _root_publication
              │   page_schedule and page_edges once; one GraphView for the pass
              │   each root: resolve logical rows, states, carried views and, for a
              │              root publishing no finding, its Read Evidence
              │              → release the Page rows it finished with
              │              → publish_root(root view, result ordinal)
              ├ eager (atomic): hold every root's values, release the Page,
              │                 then hand them all over
              └ stream:         hand over each root in turn
              │
              ▼
 TypedRootPublisher / WireRootPublisher, one per Page            _typed / _wire_render
              ├ classify_root: a conforming root, or an InvalidData record
              ├ Read Evidence reaches the nodes of a conforming root only
              ├ NodeProvenance: one per entity, conformance and pin per Page;
              │                 a node carrying Read Evidence owns its own
              ├ Typed: EntityGraphConstruction.publish(Root View) → frozen Entity instances
              └ Wire:  WireRenderer along the requested Include Paths, one prepared
                        plan per render token and concrete → frozen WireEntity mappings
              │
              ▼
 conforming value | InvalidData[value]
              ├ eager: from_find → Snapshot[T] / Snapshot[WireEntity]
              │          result() and results() raise InvalidDataError for an invalid root;
              │          checked() → CheckedSnapshot, with InvalidData in band
              ├ page:  from_page → SnapshotPage[T] / SnapshotPage[WireEntity], the same
              │          composition plus has_next; checked() → CheckedSnapshotPage
              └ stream: SnapshotStream iteration raises InvalidDataError at an invalid
                         root; SnapshotStream.checked yields InvalidData in band
```

A Root View is one root's view over the Page, and the pass points its one Root View at
each root in turn. Within a root, one logical row is one node, so a diamond of include
paths shares a node and following a relationship never reads. Two roots never share a
node object, even when they reached the same Entity State. A relationship value the
root's carried views discard, such as an overwritten view, is still compared and judged
but publishes nowhere, so its findings do not classify the root.

At `sharing_scope="page"`, `roots_of` takes `publish_shared_roots`, which tries one
`GraphView` over all of a Page's roots before any root is handed over. A Page that
overlaps and proves compatible publishes one Shared Graph for its valid roots, through
each publisher's `publish_shared_graph`. Each invalid root still publishes alone
through `publish_root`: an eager read does that before releasing the Page, and a stream
does it when delivery reaches that root. Every other Page, and any failure in the
attempt, ends in `publish_roots`.

The eager path publishes nothing until every root is ready, which is the whole-result
boundary; a stream publishes each root as soon as it is ready and keeps what it has
already published if a later root fails. Typed publication needs the selection's
`EntityGraphConstruction`; Wire publication does not, so Wire can serve a model with no
classes. Model preparation derives every Entity's Wire facts, for class-less models
too, and the compiled read's include tree keeps the plans rendered from them, so every
Wire reader of one read — each direct root, each stream Page, each Typed projection —
renders through the same plans. The Wire publication holds one scalar encoder for the
delivery and drops it when the delivery releases the publication.

`Snapshot.wire()` and a paused Typed stream's `SnapshotStream.wire` project values that
are already published into Wire form in memory, with no further read, through one
`TypedWireProjection`: a call-scoped one for the eager result, and for a stream one
its `TypedPublication` owns, which answers only while that publication is publishing a
Page.

### Symbols

- `parallax.core.internal.read_delivery._page_reader:PageResult`
- `parallax.snapshot._handle._read:TypedPublication.roots_of`
- `parallax.snapshot._handle._read:WirePublication.roots_of`
- `parallax.snapshot._handle._read:TypedPublication.from_find`
- `parallax.snapshot._handle._read:TypedPublication.from_page`
- `parallax.snapshot._handle._read:WirePublication.from_find`
- `parallax.snapshot._handle._read:WirePublication.from_page`
- `parallax.snapshot._publication._root_publication:publish_roots`
- `parallax.snapshot._publication._root_publication:publish_shared_roots`
- `parallax.core.internal.read_delivery._page._rows:page_schedule`
- `parallax.core.internal.read_delivery._page._rows:page_edges`
- `parallax.core.internal.read_delivery._page._rows:release_finished_rows`
- `parallax.snapshot._publication._graph_view:GraphView`
- `parallax.snapshot._publication._typed:TypedRootPublisher`
- `parallax.snapshot._publication._wire_render:WireRootPublisher`
- `parallax.snapshot._publication._classify:classify_root`
- `parallax.snapshot._publication._wire_render:WireRenderer`
- `parallax.core._execution._planning:wire_model_facts`
- `parallax.snapshot._publication._wire:WireEntity`
- `parallax.snapshot._publication._wire:wire_scalar_cache`
- `parallax.core._stored_data:InvalidData`
- `parallax.core._stored_data:InvalidDataError`
- `parallax.snapshot._handle._read:Snapshot`
- `parallax.snapshot._handle._read:Snapshot.result`
- `parallax.snapshot._handle._read:_PublishedRoots.results`
- `parallax.snapshot._handle._read:Snapshot.checked`
- `parallax.snapshot._handle._read:_PublishedRoots.wire`
- `parallax.snapshot._handle._read:CheckedSnapshot`
- `parallax.snapshot._handle._read:SnapshotPage`
- `parallax.snapshot._handle._read:CheckedSnapshotPage`
- `parallax.snapshot._handle._stream:SnapshotStream`
- `parallax.snapshot._handle._stream:SnapshotStream.checked`
- `parallax.snapshot._handle._stream:SnapshotStream.wire`
- `parallax.snapshot._handle._wire_projection:TypedWireProjection`
- `parallax.snapshot._handle._read:TypedPublication.project`

## Where eager, milestone-set and streamed delivery diverge

```text
 ResolvedObjectQuery
        │
        ├ eager, one instant
        │     ReadPlanner.plan → ReadPlan + PageReadContext → read_page
        │     → PageResult → TypedPublication / WirePublication.from_find
        │     → Snapshot at the plan's current Pin
        │
        ├ eager milestone set (history / as_of_range)
        │     ReadPlanner.plan: decide kind → continuation.plan(...).ordered()
        │     → ReadPlan + PageReadContext → read_page → root-only Page
        │     → the publication's from_find with the plan's milestone shape
        │     → Snapshot with an empty Pin; each root at its own milestone edge
        │
        ├ page (read_offset_page, in the eager bracket)
        │     PageRequest.for_page(size, limit, offset) → a request for no root
        │     at or past the limit
        │     → continuation.plan(...).offset_page(offset, limit=request size)
        │     → ReadPlanner.plan → read_page with the request: no statement for an
        │     empty request; otherwise a root statement in the Continuation Order
        │     reading one lookahead root, page_outcome by count, trim, fetch and
        │     convert the kept roots → the publication's from_page → SnapshotPage
        │
        └ stream
              construct  SnapshotStream → ExecutionScope.stream or the attempt's stream:
                         convert_query, check_batch_size; no read begins
              enter      StreamDelivery.enter: begin → publication_for → resolved
                         (the shared gate) → continuation.plan → StreamPlan, Pin and
                         milestone shape; no page planned → Stream activity
              each page  read_stream_page, inside the lane's
                         ReadExecution.run_stream_batch bracket and a Stream Batch:
                           StreamPlan.request_for(delivered) → PageRequest
                           → ContinuationPlan.stream_page(after=position, limit=size)
                           → ReadPlanner.plan, the first page included
                           → PageReadContext + PageRequest → _page_reader.read_page
                           → root statement, reading one lookahead root;
                             row_coordinates reads each root's coordinate cells
                           → stream_page_outcome: keep a strictly ordered prefix,
                             detect a tie
                           → convert and fetch levels for the kept roots
                           → PageResult with PageOutcome
                             (delivered, resume_from, exhausted, tie)
              publish    outside the batch: roots_of for this Page; roots handed over
                         one at a time
              then       resume_from → next page | exhausted → done
                         | tie → InvalidDataError(snapshot-stream-continuation-order-not-total)
              milestone-set stream: the same pages, root-only, each root at its own
                         edge, and an empty delivery Pin

 connection  StandaloneRead → one lease around an eager read or a page, held until
                              its result exists; one lease per stream page, returned before
                              that page's roots are published
             ReadOnlyTxnAttempt / TxnAttempt → the attempt's own connection;
                              a TxnAttempt flushes pending writes before every read
                              and every page

 origins     plan.collects_evidence and current attempt's evidence context
               → fresh ReadEvidenceCollector → attempt's SourceRegistry
               → origins_for(page) → Read Evidence on conforming Typed and Wire nodes
             no evidence context, or plan ineligible → EMPTY_PAGE_ORIGIN_COLLECTOR
```

The `ReadInputs` a lane passes decide most of this. A standalone read passes its own
connection, no Concurrency Preference and no evidence context; a read-only attempt
passes its connection and neither of the others; a writable attempt passes its
connection, its unit of work's preference and that unit of work's `SourceRegistry` as
the evidence context. `_page_origin_collector` in `_read_pipeline` turns "no evidence
context, or an ineligible plan" into `EMPTY_PAGE_ORIGIN_COLLECTOR`; `_page_reader.read_page`
also applies the plan's eligibility when it receives a collector.

Read Evidence is not authority. The `SourceRegistry` is the attempt's one judge of
what its sources and insertions still license. A source write of a value a read
returned hands the value's evidence to `SourceRegistry.resolve_read_evidence`, which
refuses it unless a read of this attempt produced it (`write-evidence-unavailable`),
before anything is buffered; a value this attempt inserted is licensed instead by its
insertion, while `SourceRegistry.insertion_anchor` answers that insertion as
standing. The
value's pin is checked at the same verb: a value read at a finite Transaction-Time
instant is refused by `validate_source_pin` with `transaction-time-pin-read-only`,
even when a writable attempt read it. Publication provenance — the concrete Entity,
the Pin, and whether the root conformed — is recorded on every published value, with
or without evidence, as one `NodeProvenance` that a Typed node's state and a Wire node
share for the same facts. A standalone or read-only value therefore stays a stored value
whose revision a target write can state, though it cannot license a source write.
[Write flow](write-flow.md#what-licenses-each-admitted-write) follows the write from
admission onward.

A stream keeps the selection it adopted at entry for every page. A participating stream
is admitted again for each page, so a stream that outlives its attempt reads nothing
more, and closing a stream releases its publication and delivery state whether it was
exhausted, failed or stopped early.

### Symbols

- `parallax.core.internal.object_query._fluent:ObjectQuery.history`
- `parallax.core.internal.object_query._fluent:ObjectQuery.as_of_range`
- `parallax.core.internal.continuation:ContinuationPlan.offset_page`
- `parallax.core.internal.read_delivery._paging:page_outcome`
- `parallax.core.internal.continuation:plan`
- `parallax.core.internal.continuation:ContinuationPlan.ordered`
- `parallax.core.internal.continuation:ContinuationPlan.stream_page`
- `parallax.core.internal.continuation:ContinuationPlan.milestones`
- `parallax.core.internal.read_delivery._page_reader:PageReadContext`
- `parallax.core.internal.read_delivery._paging:PageRequest`
- `parallax.core.internal.read_delivery._page_reader:read_page`
- `parallax.core.internal.read_delivery._paging:PageOutcome.delivered`
- `parallax.core.internal.read_delivery._paging:PageOutcome.resume_from`
- `parallax.core.internal.read_delivery._paging:PageOutcome.exhausted`
- `parallax.core.internal.read_delivery._paging:PageOutcome.tie`
- `parallax.snapshot._handle._stream:SnapshotStream`
- `parallax.core.internal.read_delivery._read_plan:ReadPlanner.plan`
- `parallax.core.internal.read_delivery._read_plan:ReadPlan.collects_evidence`
- `parallax.core.internal.read_delivery._stream:StreamScope.page_at`
- `parallax.core._execution._read_pipeline:ReadInputs`
- `parallax.core._execution._scope:ExecutionScope.stream`
- `parallax.core._execution._transaction._attempt:_TxnAttemptBase.stream`
- `parallax.core.internal.read_delivery._stream:check_batch_size`
- `parallax.core.internal.read_delivery._stream:StreamDelivery.enter`
- `parallax.core.internal.read_delivery._stream:_continuation_tie_refusal`
- `parallax.core.internal.read_delivery._paging:StreamPlan`
- `parallax.core.internal.read_delivery._paging:StreamPosition`
- `parallax.core.internal.read_delivery._paging:stream_page_outcome`
- `parallax.core.internal.read_delivery._row_decoding:row_coordinates`
- `parallax.core._execution._read_pipeline:read_stream_page`
- `parallax.core._execution._read_pipeline:ReadExecution.run_stream_batch`
- `parallax.core._execution._read_pipeline:_page_origin_collector`
- `parallax.core._execution._page_origins:ReadEvidenceCollector`
- `parallax.core.internal.read_delivery._page_reader:EMPTY_PAGE_ORIGIN_COLLECTOR`
- `parallax.core._execution._unit_work.evidence:ReadEvidence`
- `parallax.core._execution._retention:ReadEvidenceContext`
- `parallax.core._execution._unit_work.source_registry:SourceRegistry`
- `parallax.core._execution._unit_work.source_registry:SourceRegistry.resolve_read_evidence`
- `parallax.core._execution._unit_work.source_registry:SourceRegistry.insertion_anchor`
- `parallax.core._execution._keyed_writes:validate_source_pin`
- `parallax.core._execution._keyed_writes:TRANSACTION_TIME_PIN_READ_ONLY`

## Where the contracts live

| Stage | Contract owner |
| -- | -- |
| Entry points, lanes, adoption, connections | [`m-execution`](../../../../core/spec/m-execution.md), [Python execution binding](../../spec/execution.md) |
| Query value and its resolution | [`m-object-query`](../../../../core/spec/m-object-query.md) |
| Levels and `1 + L` | [`m-read-planning`](../../../../core/spec/m-read-planning.md) |
| Statements, seeks, locks | [`m-sql`](../../../../core/spec/m-sql.md), [`m-concurrency`](../../../../core/spec/m-concurrency.md) |
| Storage layout | [`m-storage-layout`](../../../../core/spec/m-storage-layout.md#storage-layout-transparency) |
| Plan cache | [Python execution binding](../../spec/execution.md) |
| Page, delivery, streams | [`m-read-delivery`](../../../../core/spec/m-read-delivery.md) |
| Root Views, classification, Snapshot values | [`m-snapshot-read`](../../../../core/spec/m-snapshot-read.md), [Python queries and results](../../spec/queries-and-results.md) |
| Read Evidence and write admission | [`m-unit-work`](../../../../core/spec/m-unit-work.md#current-attempt-source-admission) |
| Typed and Wire as peers | [ADR 0057](../../../../docs/adr/0057-typed-and-wire-are-peer-interfaces-over-one-transaction.md) |
