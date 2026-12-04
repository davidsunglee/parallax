# Rust landscape research for a Rust binding

Gathered 2026-12-03 from primary sources: crate documentation, release notes,
RFCs, tracking issues, and project guidelines. These files describe how the
Rust ecosystem solves the problems a Parallax binding faces; the last two
record what throwaway prototypes showed, one compiled only and one run against
a database. They are evidence for design
decisions, not contracts, and they decide nothing by themselves.
Crate versions, stabilization status, and maintenance status go stale; check
the cited source before relying on a dated claim.

Open only the file a question needs. Each one is self-contained, cites its
sources inline, and lists what it could not verify.

| File | Question it answers |
|---|---|
| [Declaring a domain model](01-model-declaration.md) | How Rust libraries declare a model: derive and attribute macros, generated code, external schema files, designs with two sources, runtime-defined models beside compiled types, and what a procedural macro cannot do |
| [Query and read APIs](02-query-and-read-apis.md) | Query-builder styles, typed field paths, operator spellings, loading related objects, eager, paged and streamed delivery, polymorphic and temporal reads, and serializable query documents |
| [Immutable graphs, edit, and dynamic peer APIs](03-immutable-graph-edit-and-dynamic-apis.md) | Change tracking and partial updates, deriving a new value from an immutable one, read-only object graphs, dynamic value types beside typed ones, unforgeable provenance, and how each fits the borrow checker |
| [Transactions, infrastructure, and coding standards](04-transactions-infrastructure-and-standards.md) | PostgreSQL drivers, async-only and blocking APIs, pooling, transaction and retry idioms, primary and replica routing hooks, request-scoped principals, error design, and published coding standards and tooling |
| [Mapping an entity inheritance family](05-entity-inheritance-mapping.md) | How Rust libraries map a class hierarchy without struct inheritance: inherited member access, upcasts and checked downcasts, `Deref` guidance and practice, what a subtype's macro can learn about its parent, enum and serde shapes, Protocol Buffers, and inheritance support in ORMs |
| [Columnar and in-memory layout](06-columnar-and-in-memory-layout.md) | Whether Apache Arrow or another columnar layout fits as the in-memory form of query results, how PostgreSQL values map to Arrow types, compact row-oriented building blocks and their sizes, and Arrow as an optional delivery format |
| [Compiled prototype findings](07-compiled-prototype-findings.md) | What the compiler accepted and rejected in a throwaway sketch of the API: the sample-call surface, invalid inputs, the inheritance mapping, transaction-closure signatures and `Send`, and measured type sizes |
| [Database-backed prototype findings](08-database-prototype-findings.md) | What two driver and pool stacks did against a real PostgreSQL server: dropped futures, statement cancellation, retriable failures, a retrying transaction runner, per-connection hooks, and decoding of awkward values |

## Findings that shaped the options

- **Derive macros on hand-written structs are the norm.** One project dropped
  its schema file for derives after user feedback, and a generated-client
  project was archived. Libraries with two declaration sources always make one
  authoritative.
- **No mainstream library surveyed offers temporal reads or entity
  inheritance.** Families of related shapes map to enums wherever one was
  found. One newcomer ORM embeds the parent struct by value and returns mixed
  reads as a hand-written enum.
- **`Deref` chains for inherited members appear only on wrappers of foreign
  handles.** Projects that hold a parent by value use an explicit hop, and the
  written guidance on `Deref` outside smart pointers is split.
- **A columnar store cannot hand out a reference to a plain struct.**
  Navigational access to whole records sits on the row side of the layout
  literature, and PostgreSQL `numeric` does not fit Arrow's decimal types.
  Arrow appears in ORMs only as an optional, feature-gated output.
- **No surveyed library derives a new immutable entity that records which
  members were assigned.** Plain field assignment cannot be intercepted, and
  comparing values cannot tell an equal-value assignment from none, so the
  record needs generated setters or field tokens.
- **Every retrying transaction API takes a re-invocable closure.** No
  PostgreSQL driver or ORM surveyed retries serialization failures or
  deadlocks itself, and nested transactions mean savepoints everywhere; none
  joins an outer transaction.
- **Neither driver tried cancels a statement when its future is dropped.**
  The server runs it to the end unless a cancel request is sent, which only
  one of the two stacks can do, and `COMMIT` on an aborted transaction reports
  success on both.
- **No AWS-maintained failover-aware PostgreSQL wrapper exists for Rust.**
  Routing and credential hooks are connection factories, pool callbacks, and
  credential-provider traits.
- **The compiler enforces dependency direction only at crate boundaries.** No
  surveyed tool declares allowed directions between modules of one crate.
