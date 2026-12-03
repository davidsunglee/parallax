# Compiled prototype findings for a Rust binding

Gathered 2026-12-03 with `rustc 1.100.1` (stable, `aarch64-apple-darwin`),
edition 2024. A throwaway two-crate workspace stood in for the real thing: a
framework crate holding signatures only, and an application crate holding
user-written structs plus the code a derive macro would emit, expanded by hand.
No procedural macro and no database were involved. Query building was real, so
query documents could be printed; every operation that would reach a database
was a pending future. The two-crate split matters: it puts the coherence and
orphan rules between "framework" and "application" where they will really fall.

These findings are evidence about what the compiler accepts. They decide no API.

## Surface that compiled

Every item below type-checked in the application crate, and every `async`
sample was additionally proven `Send`.

- Model composition and start-up: `DomainModel::builder().entity::<T>()…build()`,
  a connect call, and a scope per database login or per principal.
- Queries built by closures over generated tokens: comparison methods, string
  operators, `is_in`, `is_null` on optional members only, `and` / `or`, the
  `&` / `|` / `!` operators on predicates, ordering by a tuple of terms,
  `limit`, quantifiers over to-many relationships, value-object member paths,
  and predicates assembled with ordinary `if` and `let`.
- `include` and `is_loaded` closures over relationship-only tokens, including a
  path through a to-one relationship.
- Optional settings chained before `.await` through `IntoFuture`
  (`.sharing(..)`, `.offset(..)`, `.page_size(..)`, `.valid_from(..)`,
  `.until(..)`).
- A stream type implementing `futures_core::Stream`, consumed with `try_next`,
  both standalone and inside a transaction whose loop also writes.
- Temporal selections per axis, with a type-state that makes a bitemporal query
  unusable until its Valid Time is stated.
- Relationship accessors supplied by a generated extension trait implemented
  for the framework's node handle.
- Writes whose availability depends on marker traits: `insert` for concrete
  entities, `terminate` for temporal ones, `delete` for non-temporal ones,
  `until` for bitemporal ones.

## Inputs the compiler rejects

Each line is code a user might plausibly type. All were rejected, or warned
about, by the compiler with no custom lint.

| Input | Outcome |
|---|---|
| `Order::filter(\|o\| o.total > minimum)` | error: `>` cannot be applied to a token |
| `Order::filter(\|o\| true)` | error: mismatched types |
| `o.status.to_uppercase().eq("OPEN")` in a predicate | error: no such method on a token |
| `is_null()` on a required member | error: no such method |
| `o.status.ge(5)` | error: `String: From<{integer}>` not satisfied |
| `c.orders().total.ge(m)` (to-many without a quantifier) | error: no such field |
| outer-scope token used inside a quantifier body | error: mismatched types |
| bitemporal query run without Valid Time | error, custom message: "a bitemporal read must state its Valid Time" |
| `valid_time` or `tx_time` on a non-temporal query | error: no such method, or bounds not satisfied |
| `insert` of an abstract family position | error, custom message: "is an abstract entity" |
| `delete` of a temporal entity, `terminate` of a non-temporal one | error: trait bound not satisfied |
| `until` on a write to a non-bitemporal entity | error: bounds not satisfied |
| `include(\|o\| o.total)` | error: no such field on the relationship tokens |
| `narrow::<T>()` to a type outside the family | error: trait bound not satisfied |
| non-exhaustive `match` over a family's variants | error E0004, naming the missing variant |
| leaf struct literal without its inherited part | error E0063: missing field |
| `customer.orders().len()` (result not handled) | error: no such method on `Result` |
| `for order in customer.orders() { .. }` | warning: for loop over a `Result` |
| a read or write never awaited | warning: unused value that must be used |

The custom messages come from `#[diagnostic::on_unimplemented]`, which is
stable.

One case type-checks and stays well defined: a token smuggled out of a nested
quantifier over the *same* entity type still names a path relative to its
scope, so it builds a valid predicate about the enclosing element.

## Inheritance: one struct per position with the parent embedded

Tested on a two-level family and on a three-level chain (abstract root,
abstract subtype, concrete leaf), with each derive expansion using only its own
struct and its parent's type name.

- **Is-a at any depth.** A framework trait `IsA<A>` with one reflexive impl per
  entity and one forwarding impl per subtype
  (`impl<A: Entity> IsA<A> for Leaf where Parent: IsA<A>`) resolves
  `Leaf: IsA<Root>` across two hops. The two impls do not conflict, although the
  trait is foreign to the application crate.
- **Flat reads.** A generated `Deref` from each subtype struct to its parent
  makes inherited members read as plain fields on the struct and through the
  node handle, two levels up. A leaf reference is accepted where a root
  reference is expected.
- **Inherited query tokens and draft members.** Generated token structs and
  draft structs that mirror the chain with `Deref` / `DerefMut` expose
  inherited members flat as well.
- **Narrowing and variants.** `narrow::<Leaf>()` changes a query's result type;
  a generated enum of a position's direct subtypes gives an exhaustive `match`.
- **Where nesting remains.** Struct literals and destructuring patterns show
  the embedded parent, one level per ancestor.

## Transaction closures and `Send`

A handler future must be `Send` to run on a multi-threaded runtime. The
signature of the retrying transaction call decides whether it is.

| Signature of the work closure | Call site | Borrowing a local or a `&str` argument | Owned captures |
|---|---|---|---|
| `AsyncFnMut(&Tx) -> Result<R>` | `async move \|tx\| { .. }` | compiles, future is **not** `Send` | `Send` |
| `AsyncFnMut(&mut Tx) -> Result<R>` | `async move \|tx\| { .. }` | not tested | `Send` |
| `AsyncFnMut(Handle) -> Result<R>` | `async move \|tx\| { .. }` | compiles, future is **not** `Send` | `Send` |
| `FnMut(Handle) -> Fut`, `Fut: Send` | `\|tx\| async move { .. }` | `Send` | `Send`, after a manual clone per attempt |
| `FnMut(&Tx) -> BoxFuture<'_, Result<R>>` | `\|tx\| Box::pin(async move { .. })` | does not compile | `Send`, after a manual clone per attempt |

- Borrowing was tested with a plain `async |tx|` closure for the async-closure
  signatures, and for the first one also with `async move` capturing a `&str`
  argument. A plain `async |tx|` closure that captures an owned `String` by
  reference fails the same way; `async move` is what makes the owned case pass.
- The failures read "implementation of `Send` is not general enough" or
  "implementation of `AsyncFnMut` is not general enough", and they surface at
  the point that demands `Send`, not at the closure.
- Return-type notation, which could state the bound in the signature, is still
  experimental on this toolchain (`F(..): Send` is rejected).
- With `&Tx` and methods taking `&self`, a loop that streams from the
  transaction and writes through it compiles.

## Sizes on a 64-bit target

Measured with `size_of`, crate versions as resolved on the day.

| Type | Bytes |
|---|---|
| `String`, `Option<String>`, `compact_str::CompactString`, `smol_str::SmolStr` | 24 |
| `Box<str>`, `Option<Box<str>>`, `Arc<str>` | 16 |
| `rust_decimal::Decimal` 1.43 / `Option` of it | 16 / 20 |
| `bigdecimal::BigDecimal` 0.4 | 40 |
| `jiff::Timestamp` 1.1 / `Option` of it | 16 / 24 |
| `chrono::DateTime<Utc>` 0.4 / `Option` of it | 12 / 12 |
| `time::OffsetDateTime` / `time::UtcDateTime` 0.3 | 16 / 12 |
| `i64` / `Option<i64>` | 8 / 16 |
| `serde_json::Value` | 32 |
| a handle of one shared pointer and a `u32` index | 16 |
| a six-member entity struct (two `i64`, timestamp, decimal, `String`, `Option<String>`) | 96 |

## Not verified

- No procedural macro was written; the hand expansion shows what a derive must
  emit, not that it is pleasant to write.
- Nothing ran against a database, so retry, cancellation, and connection
  handling are untested.
- Compile times and the quality of rust-analyzer completion inside the query
  closures were not measured.
- Borrowed captures were not tested with the `&mut Tx` signature.
