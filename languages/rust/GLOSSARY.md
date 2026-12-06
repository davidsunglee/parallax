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
| Node | `Node<T>`, the handle to one published object of a read. Core also says node of a predicate tree, an inheritance tree and a dependency graph, and none of those is this type | [Queries and results](spec/queries-and-results.md#what-a-read-returns) |
| Inserted | `Inserted<T>`, the handle to an object this transaction inserted. It is no Node: no read published it, so it has no version and no milestone | [Execution](spec/execution.md#insert) |
| Snapshot | The frozen values a read published, held as `Snapshot<T>` or `SnapshotPage<T>` and delivered page by page by `SnapshotStream<T>`. Never a database snapshot | [Queries and results](spec/queries-and-results.md#what-a-read-returns) |
| `Latest` | The selection value written alone, Rust's authoring form of core's `asOf(Latest)`. In core, Latest stays a coordinate of `asOf` | [Queries and results](spec/queries-and-results.md#temporal-selection) |
| `TemporalPin` / `TemporalEdge` | Core's [Pin and Edge](../../GLOSSARY.md): where a read stood, and where a node's own milestone starts. Unrelated to `std::pin::Pin` | [Queries and results](spec/queries-and-results.md#temporal-selection) |
| Database / Scoped Database | `Database` and `ScopedDatabase`, Rust's facades over a Database Root and an authority-selected Execution Scope ([m-execution](../../core/spec/m-execution.md)) | [Execution](spec/execution.md#identity-and-options) |
| `tx` | By convention the transaction context a closure receives. In `tx_time` and `tx_start` it abbreviates Transaction Time | [Execution](spec/execution.md#transactions) |
| Edit / draft | An edit is the write input `node.edit(..)` derives, and its closure assigns members of a generated draft such as `OrderDraft`. Core's keyless draft is a value with no key yet, which a Rust struct never is: its key is always a field | [Execution](spec/execution.md#edit) |
| Stated target | Core's [Target Write](../../GLOSSARY.md), addressed by `if_version` or `if_tx_start` | [Execution](spec/execution.md#stated-targets) |

Private implementation names belong in their defining code, not this glossary.
