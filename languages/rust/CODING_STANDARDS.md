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
- **Every public future is `Send`**, and each operation states what dropping
  its future does.
- **Third-party types stay out of the public API**, except where the binding
  [names them](spec/rust.md#what-every-public-type-promises).
- **The prelude exports only names that are Parallax's alone.** A name that
  the standard library, tokio, axum, serde or a supported type crate also
  exports is written with its path, and the prelude defines no `Result` alias.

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

## Guideline exceptions

Both are generated or bounded by the derive. A hand-written instance of
either is a finding.

**Inherited members through `Deref`
([C-DEREF](https://rust-lang.github.io/api-guidelines/predictability.html#c-deref)).**
The guideline keeps `Deref` for smart pointers. A subtype struct dereferences
to its embedded parent, so inherited members read flat on structs, field
tokens and drafts at any depth. `web-sys` and `objc2` make the same exception
for single-inheritance worlds. What keeps it sound:

- The chain is generated from a declared `#[parallax(parent)]` field and
  written nowhere else.
- Generic code bounds on `IsA<Parent>` or `AsRef<Ancestor>`. `Deref` is for
  reading members, never for a bound or a conversion.
- Entities are data. A method on a parent is callable on a subtype and
  nothing overrides it.
- The parent is a public field, so the explicit path always works, and is the
  form for two simultaneous mutable borrows.

**Methods on a handle that dereferences
([C-SMART-PTR](https://rust-lang.github.io/api-guidelines/predictability.html#c-smart-ptr)).**
`Node<T>` dereferences to the application's struct and has methods of its own,
as `sqlx::Transaction` does. A handle method can hide a struct method of the
same name, so the set is closed:

- `Node<T>` publishes its reserved method names, and the derive refuses a
  relationship or version that takes one.
- An operation added to `Node<T>` after 1.0 is an associated function,
  `Node::op(&node)`.

## Spellings that differ from Rust habit

The binding fixes these, and review leaves them as they are:

- `Order::if_version(..)` and `.with(..)` are not constructor-style names.
- A relationship header line reads `name: Type`, a small grammar of its own.
- `read_only(..)` runs a transaction, though it reads as a setting.
- `tx` names the transaction context and abbreviates Transaction Time, as in
  `tx_start`.
- Adapter types repeat their crate's name, as
  `parallax_postgres::PostgresEndpoint`. Call sites import them by short name,
  where the prefix is what tells two adapters apart.
