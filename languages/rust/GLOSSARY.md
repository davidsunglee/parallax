# Rust terminology

Rust-specific spelling and public semantics live in the
[binding documents](spec/rust.md). Portable terms are indexed in the
[root glossary](../../GLOSSARY.md). This index holds the terms where a Rust
word and a core word could be taken for each other.

| Term | Meaning | Binding |
|---|---|---|
| Rust attribute / Attribute | A Rust attribute is the `#[parallax(..)]` syntax on a struct or a field. An Attribute is core's scalar member of an entity, which a struct field declares | [Declarations](spec/declarations.md#the-declaration-grammar) |
| Field tokens | The generated `OrderFields` a query closure receives: one token per member, named as the struct's fields are | [Queries and results](spec/queries-and-results.md#authoring) |
| `all` | `Order::all()` starts the unfiltered query and takes no argument. `.all(..)` on a to-many path is core's universal quantifier and takes a predicate | [Queries and results](spec/queries-and-results.md#authoring) |
| Node | `Node<T>`, the handle to one entry of a read's snapshot, which dereferences to the entry's object. Core also says node of a predicate tree, an inheritance tree and a dependency graph, and none of those is this type | [Queries and results](spec/queries-and-results.md#what-a-read-returns) |
| Variant | `PaymentVariant`, the enum of the concrete subtypes an abstract position lists in `variants(..)`, each holding a `Node` of its struct, and `variant()`, which returns a node of an abstract position as one of them. Core's concrete variant is the concrete subtype a returned row resolves to, which the enum's variant holding that subtype's node stands for | [Declarations](spec/declarations.md#inheritance) |
| View | What an include of a narrowed navigation fills and `node.view(..)` reads: the targets of one relationship its narrowing selects, identified by their concretes and published apart from the relationship's broad targets. Core says narrowed Include view | [Queries and results](spec/queries-and-results.md#narrowing) |
| Invalid root | `InvalidRoot`, what a checked read delivers in place of a node for a root core classifies and does not hydrate: core's classified root, carrying its stored-data issues | [Queries and results](spec/queries-and-results.md#delivery) |
| Inserted | `Inserted<T>`, the handle to an object this transaction inserted. It is no Node: no read published it, so it has no version and no milestone | [Execution](spec/execution.md#insert) |
| Snapshot | The frozen values a read published, held as `Snapshot<T>` or `SnapshotPage<T>` and delivered page by page by `SnapshotStream<T>`: each object once in its concrete entity's Object Arena, and the entries of each Tree Position. Never a database snapshot | [Queries and results](spec/queries-and-results.md#what-a-read-returns) |
| Tree Position / fetch | A Tree Position is one view of a read's include tree, numbered from the root at 0: core's include position, named apart from core's broader position, a place in a query naming an entity. Paths of different guards filling one view share its Tree Position. A fetch is one statement, or none, filling a Tree Position for one resolved source set, from the parent entries that set's path reached | [Read planning](../../core/spec/m-read-planning.md#deep-fetch-one-query-per-non-empty-fetch) |
| Relationship Navigation | One relationship taken from one of its ends, core's navigation. It replaces the word hop | [Navigation](../../core/spec/m-navigate.md) |
| Snapshot Object / Object Arena | What a snapshot holds for one decoded row: a struct with its framework-owned values, or a Wire `EntityRow`. An Object Arena holds one concrete entity's snapshot objects. Row stays the word for a database row, and table for a database table | [Queries and results](spec/queries-and-results.md#what-a-read-returns) |
| Entry | One place in a Tree Position, which locates an object in an arena. An object is stored once, and a Tree Position has an entry for it for each set of its fetches that delivered it along one path, so an entry's loaded relationships never depend on another root's path. A relationship is loaded at an entry where some fetch of the position it reaches read keys from that entry | [Queries and results](spec/queries-and-results.md#what-a-read-returns) |
| Row Location / Object Location | Where a fetched row is before it is decoded, a fetch and a row of it, and where its object is after, an arena and an index in it | [Read delivery](../../core/spec/m-read-delivery.md) |
| Table / Column / Entity Mapping | `Table` is core's Table Layout: the physical shape of the table a mapping owner's declaration supplies, its `Column`s in table order, each with a name, data type, nullability and tier. Core's Table is only the declared storage name. An `EntityMapping` places each member of one row-owning entity on its column of that table, the only statement of which column stores which member | [Storage layout](../../core/spec/m-storage-layout.md#layout-values) |
| `Latest` | The selection value written alone, Rust's authoring form of core's `asOf(Latest)`. In core, Latest stays a coordinate of `asOf` | [Queries and results](spec/queries-and-results.md#temporal-selection) |
| `TemporalPin` | Core's [Pin](../../GLOSSARY.md): where a read stood. Unrelated to `std::pin::Pin` | [Queries and results](spec/queries-and-results.md#temporal-selection) |
| `TemporalCoordinate` | Where a `TemporalPin` stood on one dimension, `Latest` or `At(instant)`: inspected, never a selection argument | [Queries and results](spec/queries-and-results.md#temporal-selection) |
| Database / Scoped Database | `Database` and `ScopedDatabase`, Rust's facades over a Database Root and an authority-selected Execution Scope ([m-execution](../../core/spec/m-execution.md)) | [Execution](spec/execution.md#identity-and-options) |
| `Clock` | Core's Clock Strategy, which a root's attempts read their Transaction Instant from; `Timestamp::now` unless the builder supplies another | [Execution](spec/execution.md#connecting) |
| `tx` | By convention the transaction context a closure receives. In `tx_time` and `tx_start` it abbreviates Transaction Time | [Execution](spec/execution.md#transactions) |
| Edit / draft | An edit is the write input `node.edit(..)` derives, and its closure assigns members of a generated draft such as `OrderDraft`. Core's keyless draft is a value with no key yet, which a Rust struct never is: its key is always a field | [Execution](spec/execution.md#edit) |
| Stated target | Core's [Target Write](../../GLOSSARY.md), addressed by `if_version` or `if_tx_start` | [Execution](spec/execution.md#stated-targets) |

Private implementation names belong in their defining code, not this glossary.
