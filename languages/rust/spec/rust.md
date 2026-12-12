# Rust binding

Rust names the canonical slice below and lists what it has not built as
`unclaimed`. [slices.md](../../../core/spec/slices.md#adopting-a-slice) owns
the claim and how that list narrows it, and core owns portable behavior. This
binding records the public choices core leaves to Rust, and the dependency and
artifact topology Rust declares for the whole slice, whatever it leaves
unclaimed.

```language-binding
{
  "slice": "slice-snapshot-1",
  "unclaimed": [
    "m-api-conformance", "m-case-format", "m-conformance-adapter", "m-core",
    "m-document-codec", "m-execution-authority", "m-execution-lifecycle",
    "m-inheritance", "m-model-evolution", "m-predicate-write",
    "m-schema-delta", "m-storage-layout",
    "m-temporal-read", "m-temporal-write", "m-value-object", "m-wire",
    "bitemporal", "binding-document-shape", "inheritance", "temporal"
  ]
}
```

## Public contracts

- [Declarations](declarations.md): the derives and their grammar, model
  composition and publication, relationships, inheritance, keys, temporal
  entities, scalar types, and JSON.
- [Queries and results](queries-and-results.md): query closures, delivery, the
  snapshot types and `Node<T>`, temporal selection, and Wire.
- [Execution](execution.md): connecting, identity, transactions, the write
  verbs, and errors.

The [core module index](../../../core/spec/modules.md) routes portable
semantics. These pages fix the spellings and the behavior choices of the public
API, for what the manifest above leaves unclaimed as for what it claims; an
example on them illustrates the spelling it fixes. Public signatures and types
live in their defining crates, and private implementation structure needs no
change here.

The binding is asynchronous only and runs on tokio. It is a native peer of the
Python binding, and the shared descriptor is the contract between them
([ADR 0001](../docs/adr/0001-rust-is-a-native-peer-and-the-descriptor-is-the-contract-between-bindings.md)).

## What every public type promises

| Promise | Statement |
|---|---|
| Shareable handles | `Database`, `ScopedDatabase`, `Node<T>` and `NodeList<T>` are cheap to clone, safe to share between tasks (`Clone + Send + Sync`), and print for debugging (`Debug`). A database and a scope can be stored in axum state. |
| Futures | The future of an operation Parallax runs alone is `Send`. A transaction's future also runs the application's closure, and [Execution](execution.md#transactions) states when it is `Send`. Dropping a future is safe, and [Execution](execution.md#dropping-and-deadlines) states what dropping one before it completes does to a transaction and to a single operation. |
| Errors | `parallax::Error`, `Unloaded` and `InvalidRoot` are standard errors (`std::error::Error + Send + Sync + 'static`), and `Unloaded` and `InvalidRoot` convert into `Error`. The driver's own error is not reachable; database detail comes through Parallax's accessors. `ErrorKind` may gain kinds without a breaking release. |
| Small types | Parallax's own value types, such as `Timestamp`, `Numeric` and `Version`, compare, order, hash, print and parse, and serialize behind a `serde` feature. |
| Conversions | A stored value converts into the type of the field that declares it, because the compiler refuses a field type too small for its declaration ([Declarations](declarations.md#scalar-types)), with one exception: `jiff::Timestamp` ends before Parallax's last instant, so a read into such a field of a stored instant past `jiff::Timestamp::MAX` fails as `field-value-out-of-range`, while a `parallax::Timestamp` field and a Wire node hold the same value. The other direction can fail only where the field holds a value finer or wider than Parallax stores, and that failure arrives at the awaited call as `field-value-unstorable`, or `operand-invalid` for a query's operand. Outside a declaration, a conversion between a Parallax value type and a community type fails where the destination cannot represent the value. |
| Community crate majors | A new major version of a supported type crate arrives as a second Cargo feature beside the first. |
| Operands | Comparison and assignment accept what the member's type accepts through a Parallax trait: `qty.eq(5)` works for every integer width and `note.set("gift")` for an optional string, and a wrong type gets a message that names the member's type. |
| Who may implement what | `CredentialSource` is open to applications. `Entity`, `IsA` and the write-target traits are implemented only by the derives, and `Readable` only by Parallax. |
| Secrets | `Password` never prints its content. |
| Third-party types | The third-party items in the public API are the scalar types an application chose for its fields, `futures_core::Stream` and `futures_core::FusedStream`, which a stream implements, and serde's traits behind the `serde` feature. No driver or TLS type appears. |
| Imports | `parallax::prelude` brings in what a call site needs, less every name that the standard library, tokio, axum, serde or a supported type crate also exports. Those are written with their path: `parallax::Error`, `parallax::Query`, `parallax::Timestamp`, `parallax::Date`, `parallax::Time`, `parallax::Uuid` and `parallax::Version`. The prelude defines no `Result` alias. |
| Generated names | A derive generates two tiers of item. An item an application writes is public API and stands beside the struct, named for the entity and one word for what it holds: `OrderFields`, `OrderPaths`, `OrderDraft`, `OrderRelationships`, `PaymentVariant`. `OrderRelationships` is a trait, so a module that calls a relationship accessor imports it beside the struct ([Declarations](declarations.md#relationships)). A helper an application never writes goes inside `const _: () = { .. };` when no item outside it names it, and otherwise stands beside the struct, `#[doc(hidden)]` and named `__<Entity><Word>`. `__OrderTypes` is the one such name a derived struct has. A derive adds no associated item to the struct itself: a concrete entity's `if_version` comes from the prelude's `StatedTargets` trait ([Execution](execution.md#stated-targets)). Both tiers' names are reserved beside each derived struct. Generated paths are absolute and start at `::parallax::`, so an application imports the crate under that name. Generated names and documentation pass the lints an application may deny or forbid, such as `missing_docs` and `non_camel_case_types`, and generated items carry no `#[allow]` or `#[expect]`, which a crate-level `forbid` refuses. |
| Reserved names | `Node<T>` reserves the method names `version`, `edit`, `to_wire`, `variant`, `view`, `valid_start` and `valid_end`. A method added to `Node<T>` before 1.0 joins the list, and `Inserted<T>` has no method outside it. `Node<Wire>`'s own `one` and `many` reserve no name, since a Wire row has no application method to hide. A relationship's token has the methods `exists`, `not_exists`, `exists_where`, `not_exists_where`, `any`, `all`, `none`, `is_empty`, `not_empty` and `narrow`, and an inheritance family member's tokens `is_a` and `is_a_where`, which would hide a relationship of the entity they reach, so those names are reserved too. A derive refuses a relationship of a reserved name. The version's accessor is `version()` whatever name its header declares ([Declarations](declarations.md#keys-and-versions)), so that name is not checked against this list. A method on the application's struct is hidden when called through a handle that has a method of the same name, and stays reachable on the struct. An operation added to `Node<T>` after 1.0 is an associated function, `Node::op(&node)`, so it hides no application method. |

## Compile-time refusals

Where a type can carry a rule, Rust refuses at compile time what core defines,
and Python reports, as a run-time refusal. Each row names the API boundary at
which the code fails to compile. What an entity has, its key sequence, its
[explicit version](../../../core/spec/m-concurrency.md#version-sources) and its
temporality, is what its
[Inheritance Family](../../../core/spec/m-inheritance.md#inherited-members)
gives it, declared on its own struct or on an ancestor's.

| Does not compile | Boundary |
|---|---|
| A read or write on `Database` | The root has no modeled verb. `using_principal` and `using_database_login` return the `ScopedDatabase` that has them. |
| A write in a read-only transaction | `ReadOnlyTxnContext` has no write verb. |
| A stream that outlives its transaction | `tx.stream(..)` borrows the context it was called on. |
| An operator the member's type lacks, or an operand that type does not accept | The field tokens a query closure receives, and `.set` on a draft. |
| `is_null` or `is_not_null` on a member that is not optional | The field token of a member whose field is no `Option`. |
| A predicate that crosses a to-many relationship without a quantifier | The relationship method of a to-many relationship, which offers the target's attributes only inside a quantifier's closure. |
| A predicate inside a relationship's closure that reads a token of another scope | The closure, whose parameter builds predicates of a scope it alone binds ([Queries and results](queries-and-results.md#scope-errors)). |
| A read of a bitemporal entity that selects no Valid Time | `find`, `page` and `stream`, which take such an entity's query only after `valid_time(..)`. |
| `valid_time(..)` on an entity that is not bitemporal, or `tx_time(..)` on one that is not temporal | The entity's `TypedQuery<T>`. |
| `AsOf(Latest)`, and any range but `start..end` | The selection argument of `valid_time` and `tx_time`. |
| `terminate` of a non-temporal object, or `delete` of a temporal one | `tx.terminate` and `tx.delete`. |
| `next_key` for an entity whose key has no key sequence | `tx.next_key`, which takes only an entity whose key has one. |
| An insert of a read or inserted object, whichever database read it | `insert`, which takes a struct or a Wire row and no `Node` or `Inserted`. |
| An amendment of a struct or Wire row that no read or insertion answered | `edit(..)`, which only `Node<T>`, `Inserted<T>` and a stated target offer, and `amend`, which takes only the `Edit` it returns. |
| An assignment of a key or read-only field | The generated draft, which has no field for either. |
| A version read from a node of an entity without an explicit version | `Node<T>::version()`, which only an entity whose header declares `optimistic_locking(..)` satisfies. A Wire node reads its version as a member, by the name its entity declares. |
| A version or a milestone read from an inserted object | `Inserted<T>`, which `insert` returns, has no `version()` and no milestone accessor. A call of such a name reaches only a method the application wrote on its struct. |
| `if_version` on an abstract entity, or on one whose family declares no explicit version, or `if_tx_start` on one that is not temporal | `StatedTargets::if_version`, which only a concrete entity has and only an explicit version satisfies, and the entity's associated functions. An unversioned non-temporal entity takes no stated target. |
| An insertion or a replacement of an abstract root or abstract subtype | `insert` and a stated target's `with`, which take a struct only of a concrete entity, and `replace`, which takes the `Edit` of one. Wire input names an abstract position and meets `abstract-write-target`. |
| A concrete subtype its abstract parent's `variants(..)` omits, or an entry there that is not a concrete subtype at or below that position | The derive, whose generated checks require the parent to list each concrete subtype and each entry to be one ([Declarations](declarations.md#inheritance)). An abstract subtype's entries must be listed by its parent too. |
| A key and a version exchanged | The arguments of `if_version`, a key and then a `Version`: `Order::if_version(seen, id)` is a type error. |
| `valid_from` on a write that a read or inserted object backs | The write request, which offers `valid_from` only for an insert or a stated target. |
| A bitemporal insert or stated-target write without `valid_from` | The request the verb returns, which can be awaited only once `.valid_from(..)` is given. The compiler's message names the missing Valid Time start. |
| An endpoint that does not say how it authenticates | `PostgresEndpoint::new`, whose second argument is required. |
| A relationship named like a reserved `Node<T>` method or a relationship token's method | The derive, against the [reserved names](#what-every-public-type-promises). |
| A field type Parallax does not support, `Option<Vec<T>>` of a value object among them | The derive, whose generated declaration needs the field's type to implement `FieldType`. |
| A numeric field without `numeric(precision, scale)`, a `numeric(..)` outside core's bounds or wider than the field's type holds, or `numeric(..)` on a field that is not numeric | The derive, which computes the field's Neutral Type in a constant by core's one constructor. |
| A primary key, key sequence or version of a type core does not admit for it | The derive, whose generated declaration bounds the field's or the version's type by the role. |
| Two members with one canonical name | The derive. |
| A family key the struct's role does not take, a table its role must or must not declare, or a standalone struct without members | The derive, against the descriptor schema's rules for one entity ([Declarations](declarations.md#inheritance)). |
| A parent field whose type is not an entity | The derive, whose generated declaration bounds the parent's type by `Entity`. |
| A member that `join`, `order_by`, `attributes` or `reverse_of` names and the struct it belongs to lacks | The field tokens of that struct, through which the derive names the member. |
| A struct with generic parameters, lifetimes and const parameters among them, deriving `Entity` or `ValueObject` | The derive. An entity is one Entity Identity and a value object one shape, and a generic struct is a type per instantiation. |
| A value object struct without fields | `#[derive(ValueObject)]`. |
| A key on a value object, or on a value object's field, that only an entity or a scalar attribute takes: a header, `column`, `primary_key`, `key_sequence`, `read_only`, `max_length` or `parent` | `#[derive(ValueObject)]` ([Declarations](declarations.md#value-objects)). |
| `primary_key`, `read_only` or `max_length` on an entity field whose type is a value object | The derive, whose generated declaration bounds a field carrying a scalar key by the scalar field types. |

A row that rests on an entity's generated types does not reach Wire input,
which has none, so core's run-time refusals apply to it unchanged. Every other
row holds whatever the representation. A rule a type cannot carry stays a
run-time refusal on the Typed surface too: a model issue, a range whose start
is not before its end, an instant finer than a microsecond, a nested
transaction, and a write backed by a value another attempt read or inserted.

### Refusals of composition

A rule that spans structs, which no one derive sees, is refused by
`TypedModelBuilder::build` once formation accepts the model, as
`BuildError::Registration` with one issue per offending struct in registration
order.

| Code | Refuses |
|---|---|
| `entity-type-parent-mismatch` | A registered subtype whose parent field holds a struct other than the one registered for the parent entity formation resolved, which two structs of one Entity Identity allow. |

## Where Rust differs from core and from Python

- **Rust names the whole slice and lists what it has not built**, in the
  manifest above. Python claims the slice whole.
- **There is no ambient transaction.** A Rust function joins a transaction
  by taking its context, the explicit value core's
  [Join authority](../../../core/spec/m-execution-authority.md#join-authority)
  admits: the context carries the transaction's own actor, access mode and
  options, so no join compares them, and its rollback-only refusal stands. A
  nested `transact` or `read_only` on the same task is refused at run time
  ([Execution](execution.md#transactions)).
- **A closure that catches a conflict still runs again.** The attempt, not
  the closure's error, says what doomed it, since `transact` returns the
  application's own error type
  ([Execution](execution.md#transactions)). A closure that turns an
  optimistic lock conflict into an error of its own runs again; Python
  classifies the exception that escapes, so there it does not.
- **A struct always holds its key, and a sequence key is allocated by its own
  call.** The Typed API has no keyless draft
  ([Keyless drafts](../../../core/spec/m-unit-work.md#keyless-drafts)): a
  struct exists only with its key. `next_key` allocates a key ahead of the
  insert, which core lets a binding offer
  ([Native key sequences](../../../core/spec/m-pk-gen.md#native-key-sequences)),
  and `insert` takes it as a supplied key ([Execution](execution.md#insert)).
- **A stated target is a value the write verbs take, not a verb of its
  own.** Python's `amend_if`, `replace_if` and `delete_if` are `amend`,
  `replace` and `delete` of `Order::if_version(key, version)` in Rust
  ([Execution](execution.md#stated-targets)).
- **A read has no Sharing Scope option.** A node is a handle to a row of
  its snapshot's one store, and a handle has no identity to compare, so
  whether two roots reach one node is not observable
  ([Node sharing](../../../core/spec/m-snapshot-read.md#node-sharing)).
  Python's `sharing_scope` has no Rust counterpart.
- **JSON is explicit.** `Node<T>` has no JSON form of its own, where a Python
  Wire node serializes directly; `to_wire()` gives the canonical Wire value
  ([Declarations](declarations.md#json)).
- **Compile errors replace run-time refusals**, as the section above lists.
- **Descriptor YAML is read as YAML 1.2.** A plain scalar is typed by the
  YAML 1.2 core schema, which
  [m-case-format](../../../core/spec/m-case-format.md) fixes for corpus
  documents. Python reads descriptor YAML as YAML 1.1, so a hand-written
  `nullable: yes` is a boolean to Python and a schema violation to Rust, and
  `batchSize: 010` is 8 to Python and 10 to Rust. No corpus document reads
  differently under the two.
- **A repeated key is a syntax error**, in a YAML or a JSON descriptor. Core
  does not say, and Python keeps the last value.

## 7. Source-enforcement topology

An enforcement scope is a crate, named as Rust source imports it. The
[core template](../../../core/spec/language-spec-template.md) fixes the four
relations below and the form of their cells; `(none)` spells the empty grant.

The first table maps every module of the canonical claim, and `m-db-port`, the
one prerequisite outside it, to the scope that owns it. `parallax_test_api` is
the API test surface: the test packages under `tests/api/`, whose crate names
share that prefix. A scope that owns modules, all of them unclaimed, may name a
crate, test package or child module the workspace does not hold yet.

| Behavioral module | Enforcement scope |
|---|---|
| `m-api-conformance` | `parallax_test_api` |
| `m-auto-retry` | `parallax_core::auto_retry` |
| `m-case-format` | `parallax_conformance` |
| `m-concurrency` | `parallax_core::concurrency` |
| `m-conformance-adapter` | `parallax_conformance` |
| `m-core` | `parallax_core` |
| `m-database-binding` | `parallax_core::database_binding` |
| `m-db-error` | `parallax_core::db_error` |
| `m-db-port` | `parallax_core` |
| `m-descriptor` | `parallax_descriptor` |
| `m-dialect` | `parallax_core::dialect` |
| `m-document-codec` | `parallax_core` |
| `m-edit` | `parallax_core::edit` |
| `m-execution` | `parallax_core::execution` |
| `m-execution-authority` | `parallax_core` |
| `m-execution-lifecycle` | `parallax_core` |
| `m-inheritance` | `parallax_core::inheritance` |
| `m-metamodel` | `parallax_core::model` |
| `m-model-evolution` | `parallax_evolution` |
| `m-model-formation` | `parallax_core::formation` |
| `m-navigate` | `parallax_core::navigate` |
| `m-object-query` | `parallax_core::object_query` |
| `m-pk-gen` | `parallax_core::pk_gen` |
| `m-planned-step` | `parallax_core::planned_step` |
| `m-predicate` | `parallax_core::predicate` |
| `m-predicate-write` | `parallax_core` |
| `m-read-delivery` | `parallax_core::read_delivery` |
| `m-read-planning` | `parallax_core::read_planning` |
| `m-relationship` | `parallax_core::relationship` |
| `m-schema-delta` | `parallax_evolution` |
| `m-snapshot-read` | `parallax` |
| `m-sql` | `parallax_core::sql` |
| `m-storage-layout` | `parallax_core::storage_layout` |
| `m-temporal-read` | `parallax_core` |
| `m-temporal-write` | `parallax_core` |
| `m-unit-work` | `parallax_core::unit_work` |
| `m-value-object` | `parallax_core` |
| `m-wire` | `parallax_core` |
| `m-write-payload` | `parallax_core::write_payload` |

The second table declares only the edges no module tag carries. A scope the
first table gives no module has no edge in
[`modules.md`](../../../core/spec/modules.md), so its row is everything it is
allowed. Every other row is the Rust supplement to its modules' edges there,
which are not restated. A scope's allowed direct first-party dependencies are
the scopes its row names and the scopes that own the targets of its modules'
edges. Every scope has a row, `(none)` where it adds nothing. The allowance is
direct only: reaching a crate through another permits nothing, since Rust
source can name only the crates its own manifest declares.
A manifest may declare fewer than it is allowed, and
[§8](#8-deployable-artifact-topology) lists what each artifact's manifest
declares.

| Enforcement scope | Allowed direct first-party dependencies |
|---|---|
| `parallax` | `parallax_macros` |
| `parallax_conformance` | `parallax`, `parallax_core`, `parallax_descriptor`, `parallax_fixture_db`, `parallax_postgres`, `parallax_yaml_json` |
| `parallax_core` | (none) |
| `parallax_core::auto_retry` | `parallax_core`, `parallax_core::dialect` |
| `parallax_core::concurrency` | (none) |
| `parallax_core::database_binding` | `parallax_core` |
| `parallax_core::db_error` | (none) |
| `parallax_core::dialect` | (none) |
| `parallax_core::edit` | `parallax_core` |
| `parallax_core::execution` | `parallax_core::concurrency`, `parallax_core::db_error`, `parallax_core::dialect`, `parallax_core::model` |
| `parallax_core::formation` | (none) |
| `parallax_core::formation_profile` | `parallax_core`, `parallax_core::concurrency`, `parallax_core::formation`, `parallax_core::inheritance`, `parallax_core::model`, `parallax_core::pk_gen`, `parallax_core::relationship`, `parallax_core::storage_layout` |
| `parallax_core::inheritance` | `parallax_core` |
| `parallax_core::model` | (none) |
| `parallax_core::navigate` | `parallax_core::model` |
| `parallax_core::object_query` | (none) |
| `parallax_core::pk_gen` | `parallax_core` |
| `parallax_core::planned_step` | (none) |
| `parallax_core::predicate` | (none) |
| `parallax_core::read_delivery` | `parallax_core::database_binding`, `parallax_core::model` |
| `parallax_core::read_planning` | `parallax_core::model` |
| `parallax_core::relationship` | (none) |
| `parallax_core::sql` | (none) |
| `parallax_core::storage_layout` | `parallax_core` |
| `parallax_core::unit_work` | `parallax_core::inheritance`, `parallax_core::model` |
| `parallax_core::write_payload` | (none) |
| `parallax_descriptor` | `parallax_yaml_json` |
| `parallax_evolution` | (none) |
| `parallax_fixture_db` | `parallax_core`, `parallax_postgres` |
| `parallax_macros` | (none) |
| `parallax_postgres` | `parallax_core` |
| `parallax_test_api` | `parallax`, `parallax_descriptor`, `parallax_fixture_db`, `parallax_postgres` |
| `parallax_test_compatibility` | `parallax_conformance`, `parallax_core`, `parallax_descriptor`, `parallax_fixture_db`, `parallax_postgres`, `parallax_yaml_json` |
| `parallax_test_dialect` | `parallax_core`, `parallax_postgres` |
| `parallax_test_provider_contract` | `parallax_core`, `parallax_fixture_db`, `parallax_postgres` |
| `parallax_test_unit` | `parallax_core`, `parallax_yaml_json` |
| `parallax_yaml_json` | (none) |
| `xtask` | (none) |

The rows of `parallax_core`'s child scopes grant only what core's graph
already implies: a scope its module reaches through another module's edge,
which a direct-only allowance would otherwise refuse, or the crate root,
where `Value` and the port's types live.

The third table names the database driver by its import name; its Cargo package
is `tokio-postgres`. A grant names a crate, the grain at which a manifest
declares the package. It permits the dependency; a manifest declares it only
once its crate uses the driver.

| Restricted external package | Granted enforcement scopes |
|---|---|
| `tokio_postgres` | `parallax_fixture_db`, `parallax_postgres` |

The fourth table declares the module-path scopes nested in a crate's scope.
`parallax_core::formation_profile` owns no module: it holds the fixed
composition of the Model Formation contributors, which belongs to neither
`m-model-formation` nor any contributor. The import-policy vocabulary is one word, `ordinary`: every
`crate::` path in the child's files names the child itself or one of its
allowed dependencies, each path counted as the most specific declared scope
holding it, so a nested scope is never allowed through its parent. The check
reads source tokens and grades that spelling alone. It finds a child's files by
Rust's default module layout, `<path>.rs` or `<path>/mod.rs` under `src/`, and
not a module declared inline or through `#[path]`. A path spelled through
`self::` or `super::`, or built by a macro, can name a sibling module ungraded:
the edge is as forbidden as before, and only review holds it. A boundary that
must hold against those spellings is drawn in types, by item visibility or by a
crate of its own.

| Child enforcement scope | Parent enforcement scope | Import policy |
|---|---|---|
| `parallax_core::auto_retry` | `parallax_core` | ordinary |
| `parallax_core::concurrency` | `parallax_core` | ordinary |
| `parallax_core::database_binding` | `parallax_core` | ordinary |
| `parallax_core::db_error` | `parallax_core` | ordinary |
| `parallax_core::dialect` | `parallax_core` | ordinary |
| `parallax_core::edit` | `parallax_core` | ordinary |
| `parallax_core::execution` | `parallax_core` | ordinary |
| `parallax_core::formation` | `parallax_core` | ordinary |
| `parallax_core::formation_profile` | `parallax_core` | ordinary |
| `parallax_core::inheritance` | `parallax_core` | ordinary |
| `parallax_core::model` | `parallax_core` | ordinary |
| `parallax_core::navigate` | `parallax_core` | ordinary |
| `parallax_core::object_query` | `parallax_core` | ordinary |
| `parallax_core::pk_gen` | `parallax_core` | ordinary |
| `parallax_core::planned_step` | `parallax_core` | ordinary |
| `parallax_core::predicate` | `parallax_core` | ordinary |
| `parallax_core::read_delivery` | `parallax_core` | ordinary |
| `parallax_core::read_planning` | `parallax_core` | ordinary |
| `parallax_core::relationship` | `parallax_core` | ordinary |
| `parallax_core::sql` | `parallax_core` | ordinary |
| `parallax_core::storage_layout` | `parallax_core` | ordinary |
| `parallax_core::unit_work` | `parallax_core` | ordinary |
| `parallax_core::write_payload` | `parallax_core` | ordinary |

- **Dependency-analysis tool.** Cargo. A scope declares its dependencies in its
  own `Cargo.toml`, the [workspace manifest](../Cargo.toml) holds their shared
  paths and versions, and `Cargo.lock` commits the resolution. A crate can name
  only the crates its manifest declares, and Cargo refuses a cycle, so a
  forbidden direction, an illegal non-edge between two crates, and an import of
  a restricted package by a crate without that dependency each fail
  compilation in every command that builds the workspace. Cargo cannot tell
  whether the manifests still match these tables, or the tables `modules.md`.
  That comparison is an independent check in the workspace's `xtask` crate,
  `just rust-check-topology`, which `just rust-check-static` runs locally and
  in CI. It reads Cargo's own metadata, these four tables, §8, the
  `dependency-graph` fence of `modules.md` and the slice's claim in
  [`slices.md`](../../../core/spec/slices.md), and shares no code with the
  reference harness. A manifest declares crates, so the check compares at that
  grain and counts a child scope as the crate it is nested in: each manifest's
  first-party dependencies fall within the allowed ones of its scope and of
  that scope's children, each artifact's §8 row lists exactly its first-party
  non-development dependencies under *Depends on artifacts* and the external
  packages of its `[dependencies]` table under *External runtime
  dependencies*, and a restricted package is a dependency only of the scopes
  granted it. Every workspace package is a scope: a fixture crate under
  `tests/_support/` is the scope its library name gives, and a surface's test
  packages share `parallax_test_<surface>`, so the first comparison bounds
  them too, and only a scope whose row names a fixture crate may depend on
  one. The check holds the test root to rules of its own: a test package
  depends on the fixture crates of the class its directory names and on no
  others, no package depends on a test package, and each class's nextest
  filter selects its packages by name, as
  [TESTING.md](../TESTING.md#placement) places them.
- **Scopes sharing one artifact.** None do: each scope is one crate, or one
  surface's test packages, and Cargo's graph separates them. What a crate can
  blur is two modules inside it, and two rules over the declared scopes, which
  the topology check holds, keep them apart. A scope owns at most one claimed
  module. In a crate with a child scope, every claimed module is owned by a
  child scope. No two claimed modules then share a boundary, and none stays in
  the crate-wide scope, whose files `ordinary` does not grade.
- **Database seam scopes.** The pure dialect strategy, the abstract
  `m-db-port`, and error classification belong to `parallax_core`, which is
  granted no driver. `parallax_postgres` is the concrete adapter, and
  `parallax_fixture_db`, which provisions test databases and reads them over
  a control connection, is the only other scope granted the driver. The
  composition root is application or test code that depends on `parallax` and
  on `parallax_postgres`. Only development scopes are granted the adapter to
  compose it that way: `parallax_conformance` to harness it, the fixture crate
  to issue its endpoints, and test surfaces to test it. No production scope is
  granted the adapter, and none may depend on `parallax_conformance` or a
  fixture crate.

## 8. Deployable artifact topology

A Cargo workspace under `languages/rust/`, one crate per artifact. No crate is
published to crates.io: an application depends on each crate it uses as a Git
dependency on this repository at a release tag `rust-v<version>`, and Cargo
finds the crate there by name
([ADR 0002](../docs/adr/0002-crates-keep-the-parallax-names-and-ship-by-release-tag.md)).
Test packages under the test root are workspace members and no artifact.

| Artifact/package | Production or development-only | Included source scopes | External runtime dependencies | Depends on artifacts | Public exports/entry points |
|---|---|---|---|---|---|
| `parallax-core` (the common runtime) | production | `parallax_core` | `jiff`, `rust_decimal`, `serde`, `uuid` | (none) | `parallax_core`: the engine the other crates build on |
| `parallax` (snapshot lifecycle extension) | production | `parallax` | `futures-core`, `jiff`, `rust_decimal`, `serde`, `uuid` | `parallax-core`, `parallax-macros` | `parallax`: the API an application calls, and the derives it re-exports |
| `parallax-macros` (derive macros) | production, compile-time only | `parallax_macros` | `prettyplease`, `proc-macro2`, `quote`, `syn` | (none) | the derive macros, which an application reaches through `parallax` |
| `parallax-descriptor` (descriptor interchange) | production, optional | `parallax_descriptor` | `regex` | `parallax-core`, `parallax-yaml-json` | `parallax_descriptor`: descriptor ingestion and export |
| `parallax-yaml-json` (document reading and writing) | production, optional | `parallax_yaml_json` | `saphyr-parser`, `serde`, `serde_json` | (none) | `parallax_yaml_json`: the YAML and JSON reader and writer of the crates that read documents |
| `parallax-postgres` (Postgres database adapter) | production | `parallax_postgres` | `bytes`, `tokio`, `tokio-postgres` | `parallax-core` | `parallax_postgres`: the adapter an application constructs |
| `parallax-conformance` | development-only | `parallax_conformance` | `tokio` | `parallax`, `parallax-core`, `parallax-descriptor`, `parallax-postgres`, `parallax-yaml-json` | the compatibility corpus adapter |
| `xtask` | development-only | `xtask` | `proc-macro2`, `serde`, `serde_json`, `toml` | (none) | `cargo xtask`, the workspace's own automation |

- **Common runtime manifest proof.** `parallax-core`'s manifest declares no
  first-party crate and no driver, which is all §7 allows it: its row is
  empty, no edge of its modules leaves the scope, and the restricted table
  does not name it. Its external dependencies are the optional type and serde
  crates the table lists for it. Cargo builds a crate against only the
  packages its manifest declares, so the manifest is the proof.
- **Lifecycle extension manifest proof.** `parallax` declares `parallax-core`
  and `parallax-macros` and nothing else first-party. No sibling lifecycle
  crate exists, and §7 grants it neither an adapter nor the driver.
- **Adapter manifest proof.** `parallax-postgres` is the only production
  artifact §7 grants the driver, so it is the only production manifest that
  may declare it. The driver-free dialect strategy ships in `parallax-core`.
- **Composition root.** An application's own manifest names `parallax` and
  `parallax-postgres` side by side. No umbrella crate depends on both, and
  neither depends on the other.
- **Clean-install and runtime-load checks.** The only packages Cargo builds
  into a program are those in the dependency closure it resolves from
  manifests, so that closure is the production graph of an installation. Each
  required topology is therefore a property of one closure: `parallax-core`
  alone; with `parallax`; and with `parallax` and `parallax-postgres`. A
  proc-macro crate in a closure, as `parallax-macros` is in the second and
  third, runs in the compiler and is linked into no program. The checks that
  resolve each closure from the packaged crates and prove absent from it
  everything the
  [required artifact topology](../../../core/spec/modules.md#required-production-artifact-topology)
  keeps out of that installation belong to the `distribution` test surface.

## Development configuration

[TESTING.md](../TESTING.md) routes verification, and
[CODING_STANDARDS.md](../CODING_STANDARDS.md) holds the rules no tool
enforces. The workspace and crate manifests,
[`rust-toolchain.toml`](../rust-toolchain.toml),
[`clippy.toml`](../clippy.toml), [`deny.toml`](../deny.toml),
[`.config/nextest.toml`](../.config/nextest.toml), and the root justfile own
tool versions, dependencies, settings, and commands.

The workspace manifest's `rust-version` is the lowest supported compiler, and
every gate builds on a release of it. It is lowered when a user needs an older
compiler and the gates pass there, and it rises only in a release that says
so.
