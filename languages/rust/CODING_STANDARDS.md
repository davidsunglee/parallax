# Rust coding standards

The [root standards](../../CODING_STANDARDS.md) hold here. This file adds the
Rust rules that take judgment. The [workspace manifest](Cargo.toml) and
[clippy.toml](clippy.toml) own every rule a lint enforces, and the
[binding](spec/rust.md) owns the public spellings.

## Baselines

- The [Rust API Guidelines checklist](https://rust-lang.github.io/api-guidelines/checklist.html),
  with the two [exceptions](#guideline-exceptions) below.
- Clippy's `pedantic` group. The workspace manifest states how an exception
  is written.

## Rules

- **Compile error over run-time refusal.** Carry a rule in a type wherever the
  compiler's message stays readable to someone who has not read the
  implementation. The binding
  [lists the refusals](spec/rust.md#compile-time-refusals) made this way.
- **Generated code reads when expanded.** Write a derive so that its
  `cargo expand` output is code a maintainer would accept by hand, and so that
  it registers nothing at link time or start-up.
- **A public future is `Send` wherever what the caller gives it is**, and
  each operation states what dropping its future does. The binding
  [records both](spec/rust.md#what-every-public-type-promises).
- **Third-party types stay out of the public API**, except where the binding
  [names them](spec/rust.md#what-every-public-type-promises).
- **The prelude exports only names that are Parallax's alone.** A name that
  the standard library, tokio, axum, serde or a supported type crate also
  exports is written with its path, and the prelude defines no `Result` alias.
- **A published spelling stands.** Where a spelling the
  [binding](spec/rust.md) fixes differs from Rust habit, review leaves it as
  published.

### Transformations over mutation

Write computation as expressions over immutable data: iterator chains, `match`
and `if` as values, `Option` and `Result` combinators, and functions that take
data and return data. Keep `mut` local and short-lived, and move a value
instead of cloning it. A `for` loop stays the right form for side effects, for
a body that awaits, and where a chain would need nested closures to express an
early exit.

The same default holds in a hot path. Keep the chain cheap first: collect
once, pass `impl Iterator`, and avoid boxed iterators and closures. Replace
the functional form only when a measurement on the real path shows material
degradation, and state that measurement where the replacement is written.

## Trait names

A trait is named for what it says about its implementor.

| The trait says its implementor | Form | Examples |
|---|---|---|
| offers a capability that several handle types share | `-able` | `Readable` |
| is a kind of thing | noun | `Entity`, `ValueObject` |
| is classified by a fact of the model | core's word for the fact | the entity's temporality or key generation |
| supplies something | noun | `CredentialSource` |
| stands in a relation to another type | predicate | `IsA<Parent>` |

- **`-able` means a shared capability and nothing else.** A marker trait that
  decides which verbs an entity takes is named for the model fact, never for
  the verb: `Deletable` would make `-able` mean "is acted on" and would state
  one fact once per verb.
- **A capability trait has two implementors.** With one, take the concrete
  type as the parameter.

## Type names

A type's name says what the type is to a reader who meets it without its doc
comment: in a signature, a compiler message or another module.

| The type | Form | Examples |
|---|---|---|
| stands for a core concept | core's term | `DatabaseBinding`, `ModelEdition`, `BoundScope` |
| is a request not yet awaited | the call chain that produces it | `Find`, `FindChecked`, `Insert` |
| marks a state in a type parameter | the state | `NoEntities`, `NeedsValidFrom`, `ValidTimeSelected` |

- **Core's term keeps the word that tells it apart.** `Binding` alone is also
  a language binding and a placeholder's bind, and `Bound` is a trait bound.
  A shorter form is right only when the word that remains means nothing else
  in Rust or in the crate. [`GLOSSARY.md`](GLOSSARY.md) records each Rust
  word that differs from core's.
- **A request ends in `Request` where its method names what it returns.**
  `page` returns a page, so its requests are `PageRequest` and
  `PageCheckedRequest`. A verb needs no suffix: no one takes `Find` for a
  result.
- **A state marker in a public signature is exported.** The compiler then
  prints `TypedModelBuilder<NoEntities>`, where it prints an unexported
  marker with its private module path.
- **A name says what the value holds, not where it is used or what it becomes.**
  Read the fields before naming. A type that holds a key, indices or a result
  set says so: `LogicalRowKey`, `DeliveredRowIndices`, `FetchedResultSet`.
- **The public names use one word for one meaning.** An enum that says which
  kind of thing a value is ends in `Kind`, a transaction is written out, and
  what a stream reads is a page: `DatabaseErrorKind`, `TransactionContext`,
  `StreamPageStarted`. This outranks core's term, and the glossary records
  the difference.

## Guideline exceptions

Each holds only within the bounds listed under it.

**Inherited fields through `Deref`
([C-DEREF](https://rust-lang.github.io/api-guidelines/predictability.html#c-deref)).**
The guideline keeps `Deref` for smart pointers. A subtype struct dereferences
to its embedded parent, so inherited fields read flat on structs, field
tokens and drafts at any depth. `web-sys` and `objc2` make the same exception
for single-inheritance worlds. What keeps it sound:

- The chain is generated from a declared `#[parallax(parent)]` field and
  written nowhere else.
- Generic code bounds on `IsA<Parent>` or `AsRef<Ancestor>`. `Deref` is for
  reading fields, never for a bound or a conversion.
- Entities are data. A method on a parent is callable on a subtype and
  nothing overrides it.
- The parent is a public field, so the explicit path always works, and is the
  form for two simultaneous mutable borrows.

**Methods on a handle that dereferences
([C-SMART-PTR](https://rust-lang.github.io/api-guidelines/predictability.html#c-smart-ptr)).**
`Node<T>` and `Inserted<T>` dereference to the application's struct and have
methods of their own, as `sqlx::Transaction` does. A handle method can hide a
struct method of the same name, so the set is closed:

- The binding publishes the
  [reserved method names](spec/rust.md#what-every-public-type-promises), and
  the derive refuses a relationship that takes one.
- An operation added to `Node<T>` after 1.0 is an associated function,
  `Node::op(&node)`.
