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
- **A subtype where a parent is expected.** A function taking the parent
  struct by reference accepts a reference to a subtype struct, to a subtype's
  node handle, and to the parent's node handle, with no conversion written.
  A function taking the parent's node handle rejects a subtype's handle
  (mismatched types) and accepts it after `widen()`. A function written over
  `&Node<impl IsA<Parent>>`, or over a slice of `Node<T>` with `T: IsA<Parent>`,
  accepts both; inside it, inherited members are reached through
  `as_ancestor()`. A parent taken by value rejects a subtype, and a slice of
  subtype handles is rejected where a slice of parent handles is expected.

## Transaction closures and `Send`

A handler future must be `Send` to run on a multi-threaded runtime. The
signature of the retrying transaction call decides whether it is.

| Signature of the work closure | Call site | Borrowing a local or a `&str` argument | Owned captures |
|---|---|---|---|
| `AsyncFnMut(&Tx) -> Result<R>` | `async move \|tx\| { .. }` | compiles, future is **not** `Send` | `Send` |
| `AsyncFnMut(&mut Tx) -> Result<R>` | `async move \|tx\| { .. }` | does not compile once `Send` is required | `Send` |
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
  transaction and writes through it compiles, and so do two reads held in
  flight at once. With `&mut Tx` and methods taking `&mut self`, two operations
  held at once are rejected (E0499).
- The `&mut Tx` borrowing failure reads "borrowed data escapes outside of
  function", with a demand that the borrow outlive `'static`.

## Write and transaction shapes

A second throwaway workspace, same toolchain, covered the write side.

- **Edit as a closure over a draft.** `node.edit(|o| o.total.set(x))` compiles
  with a generated draft whose members are assignable cells and an `edit`
  taking `FnOnce(&mut Draft)`. A block body takes several assignments and
  ordinary `if`. A subtype's draft that dereferences mutably to its parent's
  draft exposes inherited members flat.
- **What the edit closure returns.** The closure and `set` both return the
  unit type. Naming a member without `.set` is rejected ("expected `()`, found
  `Assign<i64>`"), and an edit that no verb takes draws the `must_use` warning.
- **Options derived on the scope.** `db.isolation(..).locking().transact(..)`
  compiles and the resulting future is `Send`.
- **Composition.** A helper taking `&Tx`, called inside the work closure,
  compiles and stays `Send`. A helper that takes the scope and opens its own
  boundary can be called inside the closure only after the scope is cloned into
  it; borrowing the scope fails the `Send` check ("implementation of
  `AsyncFnMut` is not general enough").
- **Bitemporal insert without its Valid Time start.** A type-state on the
  insert operation rejects the `.await`. The message is the standard library's:
  "`Insert<'_, Price, NeedsValidFrom>` is not a future". A custom
  `#[diagnostic::on_unimplemented]` message on the helper trait is not shown,
  so the state type's name carries the hint.

Two signatures were tried for errors raised inside the work closure.

| Closure error type | Case | Outcome |
|---|---|---|
| fixed framework error | body returns an application error | error: mismatched types |
| any `E: From<framework error>` | body states an application error somewhere | compiles, `Send` |
| any `E: From<framework error>` | body uses only `?`, call is the function's tail expression | compiles, `Send` |
| any `E: From<framework error>` | body uses only `?`, call is followed by `?`, enclosing function returns the framework error | compiles: only one conversion applies |
| any `E: From<framework error>` | body uses only `?`, call is followed by `?`, enclosing function returns another error type | error E0283: type annotations needed, for an application enum and for `anyhow` alike |
| any `E: From<framework error>` | the same, with the result bound to a typed variable, or the body ending in `Ok::<_, AppError>(())` | compiles |
| any `E: From<framework error>` | the same, with the closure annotated `async move \|tx\| -> Result<(), AppError> { .. }` | compiles, `Send` |
| any `E: From<framework error>` | body ends in a framework call whose error is not converted | error: mismatched types |

With the generic signature the retry decision can read what the transaction
recorded, so it does not depend on the error value the closure returns.

A third workspace sketched a write to an object the transaction has not read,
stated by key and an expected version or Transaction Time start. Two shapes
were tried, and both compile for amend, replace, delete and terminate.

- **A stated target as a source for the ordinary verbs.** A generated
  `Order::if_version(key, version)` returns a target that `delete` and
  `terminate` take directly, that `.edit(..)` turns into an amendment, and
  that `.state(order)` turns into a replacement. An entity with neither a
  version nor Transaction Time has no such function, so the call does not
  resolve.
- **Separate verbs.** `tx.amend_if::<Order>(key, version, |o| ..)` needs the
  entity named explicitly, because neither the key nor the closure identifies
  it. `tx.replace_if(order, version)` infers it. An entity that takes no such
  write fails a trait bound.
- **A bitemporal target without its Valid Time start.** As a source, the
  target has no `edit` until `.valid_from(..)` is called ("no method named
  `edit` found for struct `Target<Price, NeedsValidFrom>`"). As a separate
  verb, the `.await` is rejected as it is for an insert.
- **Valid Time arguments all chained after the verb.** A variant of the
  first shape lets the source decide what the verb still needs: a stated
  target on a bitemporal entity leaves the write unawaitable until
  `.valid_from(..)`, exactly as an insert does, and a read object offers no
  `valid_from` at all ("no method named `valid_from` found for struct
  `Write<'_, Price, Ready>`"). `until` is offered only after the start is
  known and only on a bitemporal entity.
- **Key and version swapped.** With the version as its own type, both shapes
  reject the swap ("expected `i64`, found `Version`"). With both as plain
  integers the swap would compile.
- **A payload moved into a retried closure.** Handing an owned struct to a
  verb inside the work closure is rejected ("cannot move out of `body`, a
  captured variable in an `AsyncFnMut` closure"), because the closure may run
  again. Cloning it per attempt compiles.

The same workspace sketched choosing who the work runs as. A root type with no
read or write methods, and two methods that each return a scope, compiles with
the calling user passed as two values and as a trait implemented on the
application's user type. Calling a read on the root is rejected ("no method
named `all` found for struct `Database`"). One function taking the scope ran
under both kinds of scope.

## Call-site checks

Single-file checks compiled on 2026-12-04 with the same toolchain, each a
stand-in for one call-site shape.

- **The error type of a transaction closure.** With
  `transact<R, E, F>(..) where F: AsyncFnMut(&Tx) -> Result<R, E>, E: From<Error>`,
  a closure that only uses `?` and ends in `Ok(..)`, called as
  `db.transact(..).await?`, is rejected: E0283, "cannot infer type of the type
  parameter `E`". The compiler's suggested fix names the closure's unnameable
  type. It compiles when the call is the function's tail expression, when the
  closure names the application's error, when the closure carries a return
  type, and when it ends in `Ok::<_, AppError>(..)`. Declaring the method as
  `transact<E, R>(&self, work: impl AsyncFnMut(&Tx) -> Result<R, E>)` allows
  `db.transact::<AppError, _>(..)`. A scope carrying the error type as a
  defaulted type parameter needs no hint at any call.
- **Awaiting a builder that is not a future.** The error reads "is not a
  future" and suggests removing the `.await`. A builder whose own `.await`
  yields every result, with `.one()` refining it, compiles.
- **One helper for every reader.** A trait implemented by the scope, the
  transaction and the read-only transaction lets one
  `async fn load(db: &impl Reads)` serve all three, and its future is `Send`.
- **Literal operands.** With operands bound by `impl Into<FieldType>`,
  `qty.eq(5)` on an `i16` member is rejected (`i16: From<i32>` not satisfied)
  and `note.set("gift")` on an `Option<String>` member is rejected. A
  framework-owned operand trait accepts both, accepts `set(None)`, and lets a
  wrong type report a custom message.
- **Temporal selections.** A sealed selection trait implemented for
  `AsOf<T>`, `Range<T>`, `RangeFrom<T>` and two unit structs compiles. A
  local variable named `range` is passed directly. `a..=b` is rejected.
- **A credential trait.** A trait method returning
  `impl Future<Output = ..> + Send` is implemented with a plain `async fn` and
  stored behind `Box<dyn ..>` through a private adapter trait.
- **Method names on the handle.** A method on a handle that dereferences to
  the user's struct takes precedence over the struct's own method of the same
  name.
- **Mutable borrows through the inheritance chain.** Borrowing an inherited
  field and an own field mutably at once is rejected through `DerefMut`
  (E0499) and accepted through the explicit path to the embedded parent.
  Generic code over `AsRef<Parent>` compiles with no `Deref` involved.
- **A key taken at the insert call.** `insert_with(|id| Order { id, .. })`,
  bounded by a trait that only sequence-keyed entities implement, compiles for
  a plain entity, for a subtype whose embedded parent holds the key, and for a
  bitemporal entity followed by `.valid_from(..)`; its future is `Send`. On an
  entity with no key sequence it is rejected with a custom message.

## A task-local active transaction

A runnable demo on tokio's multi-threaded runtime kept the active transaction
in a `tokio::task_local!` and made a boundary call join it when visible.

| Where the nested boundary call runs | Outcome |
|---|---|
| awaited inline | joins |
| two calls under `join!` | both join the same transaction and interleave |
| under `tokio::time::timeout` | joins |
| on a task started with `tokio::spawn` | begins a second transaction |
| on a `spawn_blocking` thread | begins a second transaction |
| a future created inside and awaited after the outer one ended | begins its own transaction |

The outer future stays `Send`.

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
- Key allocation and the value an insert returns were not sketched.
