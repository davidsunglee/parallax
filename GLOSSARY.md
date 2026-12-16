# Parallax terminology

This is a navigation aid. Definitions and behavior belong to the linked
contract owners; this index does not add requirements.

| Term | Distinction | Contract owner |
|---|---|---|
| Descriptor | Serialized model input, distinct from the runtime model view | [Descriptor](core/spec/m-descriptor.md) |
| Metamodel Interface | Language-neutral view of accepted model declarations | [Metamodel](core/spec/m-metamodel.md) |
| Entity Identity | Namespace/name identity of a declaration, not a row's primary key | [Metamodel](core/spec/m-metamodel.md) |
| Entity Namespace | The dotted lowercase qualifier of an Entity Identity; a Database Binding may select a location by it, but it places nothing | [Metamodel](core/spec/m-metamodel.md) |
| Attribute / Relationship Identity | A member's declaration identity | [Metamodel](core/spec/m-metamodel.md) |
| Reference | An Attribute through which an Entity's rows hold another Entity's primary key, on the side of a relationship its direction names, whichever side declared it | [Relationships](core/spec/m-relationship.md#reference-direction) |
| Neutral Type / Neutral Value | Portable logical types and their managed values | [Core](core/spec/m-core.md) |
| Model Formation | Validation and composition of model declarations | [Formation](core/spec/m-model-formation.md) |
| Inheritance Family | One closed tree of entity declarations | [Inheritance](core/spec/m-inheritance.md) |
| Storage Layout | Mapping from logical members to physical storage: Tables and Columns that name no member, and the mappings that place each member on them | [Storage](core/spec/m-storage-layout.md#layout-values) |
| Mapping Owner | The one Entity whose declaration owns a table: a standalone Entity, a table-per-hierarchy root, or a table-per-concrete-subtype concrete subtype | [Storage](core/spec/m-storage-layout.md) |
| Table / Table Layout / Column | A Mapping Owner's physical table, the value stating its Columns in table order, and one Column: its name, data type, nullability, and tier, which names the discriminator and shared document Columns | [Storage](core/spec/m-storage-layout.md#tables-and-columns) |
| Entity Mapping / Member Placement | One row-owning Entity's placement of each member on its Table — a Column, or a Document Path inside one — and so the only statement of which Column stores which member and which rows store it | [Storage](core/spec/m-storage-layout.md#entity-mappings) |
| Concrete Selection / Concrete Selection Mapping | The canonical concrete Entities a read's position resolves to, and how they line up in one result: one shared table, or one table per concrete with absent Columns padded | [Storage](core/spec/m-storage-layout.md#entity-and-selection-views) |
| Logical Allocator | A model-wide key-generation identity that equal keys share deliberately, placed apart from the tables drawing keys from it | [Key generation](core/spec/m-pk-gen.md#logical-allocators) |
| Database Binding | One deployment's placement of a model's tables and sequences, distinct from Entity identity, the model's declared names, and adapter connectivity | [Database binding](core/spec/m-database-binding.md) |
| Resolved Binding / Physical Table / Physical Sequence | A Database Binding resolved against one model, and the qualifier and raw local name it gives each Mapping Owner's table and each Logical Allocator's sequence | [Database binding](core/spec/m-database-binding.md#resolving-a-binding-against-a-model) |
| Relocation | A table or sequence two resolved bindings both hold but place differently: refused by publication, coordinated by evolution | [Database binding](core/spec/m-database-binding.md#breaking-changes-between-two-resolved-bindings) |
| Value Object | A structured value embedded in an entity | [Value objects](core/spec/m-value-object.md) |
| Predicate | The portable selection algebra | [Predicates](core/spec/m-predicate.md) |
| Object Query | An authored read, including its result and traversal choices | [Queries](core/spec/m-object-query.md) |
| Execution Runtime | The lifecycle-neutral root, scopes, and attempts that run reads and writes | [Execution](core/spec/m-execution.md) |
| Database Root | Resource owner from which execution scopes are derived, configured with option defaults | [Execution](core/spec/m-execution.md) |
| Execution Scope | Authority-selected view through which modeled work is invoked | [Execution authority](core/spec/m-execution-authority.md) |
| Transaction Attempt | One execution attempt, distinct from the invocation that may replay it and the native transaction it may open | [Execution](core/spec/m-execution.md) |
| Principal / Execution Actor | Application input versus captured execution authority | [Execution authority](core/spec/m-execution-authority.md) |
| Unit of Work | Writable-work coordination within a transaction attempt, distinct from the transaction itself | [Unit of work](core/spec/m-unit-work.md) |
| Read Evidence | Read-derived identity, participation, and state facts evaluated for source-write admission, distinct from general publication provenance | [Unit of work](core/spec/m-unit-work.md) |
| Row Acquisition | A write's read of the existing rows it needs, described by the unit of work and executed by the runtime | [Unit of work](core/spec/m-unit-work.md) |
| Retained Starting Row | The row a Locking target write's acquisition read whole, kept as pending data its range reuses while no earlier settled write changed it | [Unit of work](core/spec/m-unit-work.md) |
| Observed / Insertion-Authorized Write | A write authorized by genuine read provenance versus one authorized by an admitted insertion's own source | [Unit of work](core/spec/m-unit-work.md) |
| Target Write | A write addressing one existing logical object by primary key under the starting revision its caller states, independently of a source value | [Unit of work](core/spec/m-unit-work.md) |
| Settled Write | One caller write after settlement: the completion facts it publishes and the Planned Steps it executes | [Unit of work](core/spec/m-unit-work.md) |
| Write Group | Settled writes that execute as one sequence of Planned Steps and complete together, before any later group executes: a Write Plan's planned group, or the ready deferred writes of an Acquisition Span bound together at execution | [Unit of work](core/spec/m-unit-work.md) |
| Acquisition Span | One or more consecutive deferred settled writes of distinct objects of one Entity that share their coverage reads, granting permission to read ahead while their Write Groups follow readiness | [Unit of work](core/spec/m-unit-work.md#shared-coverage-acquisition) |
| Write Batch / Flush Stage | A flush's writes of one concrete Entity and kind placed together in authored order, each object at most once — not a collapsed write's one statement, a driver batch, or a Stream Batch — and a run of consecutive Write Batches writing each object once, which settles only after every earlier stage of its flush completed | [Unit of work](core/spec/m-unit-work.md#write-batches) |
| Planned Step | One semantic effect of a write on stored rows, distinct from the SQL that lowers it | [Planned steps](core/spec/m-planned-step.md) |
| Object Key / Object State Key | A logical object across its states versus one version or temporal milestone of that object | [Planned steps](core/spec/m-planned-step.md) |
| State Observation / Predecessor Row | The evidence a write against existing state retains, and the complete observed row a temporal one carries | [Planned steps](core/spec/m-planned-step.md) |
| Write Row / executed assignments | One represented row before its realization is chosen, and the members it states explicitly rather than carries | [Planned steps](core/spec/m-planned-step.md) |
| Write payload | What a planned step persists, prepared once and rendered by SQL lowering | [Write payload](core/spec/m-write-payload.md) |
| Predecessor / Successor | An existing milestone a temporal write acts on, versus a row derived from exactly one predecessor over part of its coverage | [Temporal writes](core/spec/m-temporal-write.md) |
| Coverage Transform / Coverage Segment | What an object's composed writes do to its existing coverage, and one requested window of it | [Temporal writes](core/spec/m-temporal-write.md) |
| Coverage Gap | Part of a replacement's extent no existing coverage holds, opened as a new lineage rather than a successor | [Temporal writes](core/spec/m-temporal-write.md) |
| Predecessor Expansion | The per-milestone rules that settle one predecessor's effect and successors | [Temporal writes](core/spec/m-temporal-write.md) |
| Merged row / contribution | One opened row covering adjacent produced rows of identical stored state, and the part of it each original or insertion contributed | [Temporal writes](core/spec/m-temporal-write.md) |
| Unchanged Milestone / Guard | A milestone a write leaves exactly as it was and keeps, versus the write that proves it still stands as observed | [Temporal writes](core/spec/m-temporal-write.md) |
| Temporal Conflict | A close the attempt's Transaction Instant cannot follow, because the row it would end starts at or after that instant: refused and retried at a fresh instant, never clamped, and distinct from an Optimistic Lock Conflict's moved gate | [Temporal writes](core/spec/m-temporal-write.md) |
| Concurrency Preference / Strategy | Requested policy versus the strategy resolved for an entity | [Concurrency policy](core/spec/m-concurrency.md#strategy-derivation) |
| Retry Policy | The retry categories, bound and backoff, one immutable value resolved whole | [Bounded retry](core/spec/m-auto-retry.md#the-retry-policy) |
| Transaction Time / Valid Time | Audit history versus effective-world history | [Temporal reads](core/spec/m-temporal-read.md) |
| Pin / Edge / Milestone Pin | Where a read stood, where a node's own milestone starts, and the Pin of a history or range root, which holds that root's own Edge instants | [Temporal reads](core/spec/m-temporal-read.md) |
| Read Delivery | Turning a validated read into a judged Page, delivered whole, as one page counted by size and offset, or streamed | [Read delivery](core/spec/m-read-delivery.md) |
| Page / Entity State | One read's bounded result, and the judged state of one logical Entity on it | [Read delivery](core/spec/m-read-delivery.md) |
| Sharing Scope / Shared Graph / Node sharing | How far a read may reuse published nodes, the one graph a page-scope read publishes for a Page's valid roots, and that reuse, which Entity State sharing does not depend on | [Snapshot Publication](core/spec/m-snapshot-read.md) |
| Include tree / Include position / Fetch | A read's root position and one position below it per distinct parent position, relationship, and view its Include Paths reach, and what a read asks the database for one distinct navigation into a position: one statement, or none for a back reference or an empty parent-key set. Guarded and broad paths reaching one position share it, so a position holds one fetch per resolved source set | [Read planning](core/spec/m-read-planning.md#deep-fetch-one-query-per-non-empty-fetch) |
| Fetched row / Row key / Logical row / Stored values | One database row as one statement returned it for one include position's fetch, the (family, primary key, as-of coordinates) identity it records, every fetched row on a Page sharing one row key, and a fetched row's provider-normalized values before judgment | [Read delivery](core/spec/m-read-delivery.md) |
| Publication | The lifecycle behavior delivery invokes to turn Page states into values | [Read delivery](core/spec/m-read-delivery.md) |
| Snapshot | A published value graph with explicit loading state | [Snapshot reads](core/spec/m-snapshot-read.md) |
| Execution Activity | An observable unit of execution work | [Execution lifecycle](core/spec/m-execution-lifecycle.md) |
| Single statement / Ordered invocation / Grouped insert | The call shapes execution presents a sequence of Planned Steps in: one statement alone, contiguous count-only effects in one ordered transport invocation, and contiguous single-entry inserts in one multi-row statement | [Execution](core/spec/m-execution.md) |
| Flush | The activity spanning one flush of a unit-of-work buffer, and of a predicate-selected write executing after it, from planning through every Database Call and affected-row enforcement | [Execution lifecycle](core/spec/m-execution-lifecycle.md) |
| Model Edition / Serving Model | Model evolution identity, which implies no placement or physical identity, and the published model holder | [Execution](core/spec/m-execution.md) |
| Conformance Slice | An exact corpus claim, not a package or implementation layer | [Slices](core/spec/slices.md) |
| Behavioral Module / Enforcement Scope / Artifact | Portable behavior, checked source boundary, and shipped package | [Modules](core/spec/modules.md) |

Use the owner's vocabulary when changing its surface. Introduce new terms there
instead of copying its detailed rules into this index.
