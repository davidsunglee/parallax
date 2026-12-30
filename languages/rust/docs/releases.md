# Release notes

## Unreleased

Some public names said too little on their own, so they have new ones. The old names are gone: replace each use with the name beside it. Only the Rust names change. Your queries, writes and stored data behave as before. The rows from `Location` on name what only `parallax-core` exports, so you need them only if you write an adapter.

| 0.1.0 | Now |
|---|---|
| `Page` | `PageRequest` |
| `PageChecked` | `PageCheckedRequest` |
| `Bound` | `BoundScope` |
| `Scope` | `RelationshipScope` |
| `Empty` | `NoEntities` |
| `Composed` | `HasEntities` |
| `Ready` | `ValidFromStated` |
| `ValidTimeUnselected` | `NeedsValidTime` |
| `Direct` | `TopLevelField` |
| `Inner` | `NestedField` |
| `Binding` | `DatabaseBinding` |
| `Edition` | `ModelEdition` |
| `RootModel` | `DatabaseModel` |
| `ModelLocation` | `ModelElement` |
| `Cardinality` | `RelationshipCardinality` |
| `Document` | `DocumentValue` |
| `PathStep` | `StoredValuePathStep` |
| `TxnContext` | `TransactionContext` |
| `ReadOnlyTxnContext` | `ReadOnlyTransactionContext` |
| `TxnOptions` | `TransactionOptions` |
| `ReadOnlyTxnOptions` | `ReadOnlyTransactionOptions` |
| `Category` | `DatabaseErrorKind` |
| `StreamBatchStarted` | `StreamPageStarted` |
| `StreamBatchFinished` | `StreamPageFinished` |
| `StreamBatchOutcome` | `StreamPageOutcome` |
| `AcquisitionStarted` | `ConnectionAcquisitionStarted` |
| `AcquisitionFinished` | `ConnectionAcquisitionFinished` |
| `AcquisitionOutcome` | `ConnectionAcquisitionOutcome` |
| `AcquisitionFailure` | `ConnectionAcquisitionFailure` |
| `AcquisitionReason` | `ConnectionAcquisitionReason` |
| `ReleaseStarted` | `ConnectionReleaseStarted` |
| `ReleaseFinished` | `ConnectionReleaseFinished` |
| `ReleaseOutcome` | `ConnectionReleaseOutcome` |
| `ReleaseDisposition` | `ConnectionReleaseDisposition` |
| `HandlerError` | `LifecycleHandlerError` |
| `PoolMeasurements` | `PoolMetrics` |
| `ModelIssue::location` | `ModelIssue::element` |
| `DatabaseError::category` | `DatabaseError::kind` |
| `DatabaseFailureDiagnostic::category` | `DatabaseFailureDiagnostic::kind` |
| `StreamStarted::batch_size` | `StreamStarted::page_size` |
| `ExecutionEvent::StreamBatchStarted` | `ExecutionEvent::StreamPageStarted` |
| `ExecutionEvent::StreamBatchFinished` | `ExecutionEvent::StreamPageFinished` |
| `ExecutionEvent::AcquisitionStarted` | `ExecutionEvent::ConnectionAcquisitionStarted` |
| `ExecutionEvent::AcquisitionFinished` | `ExecutionEvent::ConnectionAcquisitionFinished` |
| `ExecutionEvent::ReleaseStarted` | `ExecutionEvent::ConnectionReleaseStarted` |
| `ExecutionEvent::ReleaseFinished` | `ExecutionEvent::ConnectionReleaseFinished` |
| `Location` | `DatabaseLocation` |
| `Path` | `FieldPath` |
| `NodeKind` | `PredicateNodeKind` |
| `Runtime` | `DatabaseRuntime` |
| `ScopedRuntime` | `ScopedDatabaseRuntime` |
| `TxnAttempt` | `TransactionAttempt` |
| `TxnMode` | `TransactionMode` |
| `TxnOpening` | `TransactionOpening` |
| `Opening` | `AdmittedInsertion` |
| `Source` | `WriteSource` |
| `Origin` | `ObjectOrigin` |
| `AcquisitionError` | `ConnectionAcquisitionError` |
| `AcquisitionFuture` | `ConnectionAcquisitionFuture` |
| `FailedAcquisition` | `RoutedConnectionFailure` |
| `ReleaseSettlement` | `ConnectionReleaseSettlement` |
| `PendingRelease` | `PendingConnectionRelease` |
| `StartupError` | `DatabaseStartupError` |
| `StartupPhase` | `DatabaseStartupPhase` |
| `CredentialError` | `CredentialResolutionError` |
| `ScopedRuntime::run_txn` | `ScopedDatabaseRuntime::run_transaction` |
| `Origin::ReadOnlyTxn` | `ObjectOrigin::ReadOnlyTransaction` |
| `Origin::TxnAttempt` | `ObjectOrigin::TransactionAttempt` |
| `is_entity_spelling` | `is_entity_name` |

## 0.1.0

The first release of Parallax for Rust.

Parallax is a library for asynchronous Rust services that keep their data in PostgreSQL. You declare your domain as plain structs, and Parallax reads and writes them:

- The compiler checks your queries. A comparison with a value of the wrong type does not build.
- A read returns your own structs. You name the related objects you want, and they are loaded with it. Nothing goes to the database behind your back later.
- Writes happen in a transaction. If someone else changed the same row first, Parallax runs the work again, or tells you.
- An entity can keep its history, so you can ask what was true, or what was on record, at an earlier time.
- Each request can run under a PostgreSQL role of its own, so the permissions and row policies of the database apply to it.
- Reads can go to a replica.
- Queries, results and changes can also travel as JSON.

The [guide](https://github.com/davidsunglee/parallax/blob/rust-v0.1.0/languages/rust/docs/guide/README.md) starts from an empty database and builds a small service with all of this.

### What you need

- Rust 1.100 or newer, and a C compiler for the TLS library.
- A service that runs on tokio. There is no blocking API.
- PostgreSQL 18.6 up to, but not including, 19. This release is tested on PostgreSQL 18.6 only. Parallax does not check the version of your server, so test on yours if it is another one.

### Install

The crates are not on crates.io. **Do not run `cargo add parallax`**, which installs an unrelated framework. Name this release's tag in `Cargo.toml`:

```toml
[dependencies]
parallax = { git = "https://github.com/davidsunglee/parallax", tag = "rust-v0.1.0" }
parallax-postgres = { git = "https://github.com/davidsunglee/parallax", tag = "rust-v0.1.0" }
tokio = { version = "1", features = ["macros", "rt-multi-thread"] }
```

Two more crates are optional. `parallax-telemetry` writes logs, spans and metrics, and `parallax-descriptor` reads and writes a model as YAML or JSON, for example to share it with a Python service.

### Before you start

**Parallax does not create or change your tables.** You create them and migrate them with a tool of your choice. When the service starts, Parallax checks your structs against each other, but not against the tables. A difference shows only when a read or a write runs into it. If a text column is too short, for example, reads still work, and a write fails only when someone saves a longer text. So a first read that works does not prove that your tables fit.

**A replica may be down when your service starts.** This matters only if you add a reader:

- `Database::connect` always needs the writer. If the reader cannot be reached, the service starts without it and tries it again when a read asks for it.
- Adding a reader sends the reads outside `transact` to it, unless you choose otherwise. They fail while it is away. With `ReadPolicy::ReaderPreferred`, reads can go to the writer instead.
- A mistyped address looks just like a replica that is down. Nothing tells you at startup unless you install telemetry, which logs a warning.
- The reader must log in as the same user as the writer. If it is reached at startup and logs in as another user, `Database::connect` fails. If that shows only later, Parallax refuses the reader until you restart, and reads do not move to the writer.
- To make a missing reader stop the start, build the adapter with `.reader_startup(ReaderStartup::Required)`.

[Operations](https://github.com/davidsunglee/parallax/blob/rust-v0.1.0/languages/rust/docs/guide/08-operations.md) explains the choice and shows how to watch the reader.

**A running service can change its model.** Most services do not need this: they pass one model to `Database::connect` and get a new one with each deployment. A service that has to switch without a restart gives each model a name, its **edition**, and publishes the next one through a `ServingModel`:

- A read or a transaction keeps the edition it started with until it ends. Work that starts later uses the new one. A transaction that runs again takes the edition of that moment.
- To see which edition was used, call `edition()` on what `find`, `page` or `stream` gives you, or on the context of a transaction. A single object, as `.one()` returns it, does not say. An error from Parallax does, unless the work failed before it had an edition.
- Publishing changes no table. Until the last work on the old edition ends, the tables have to fit both. The same is true while old and new versions of your service run side by side.
- Parallax refuses a new edition that moves something both editions have: the table of an entity, or a key sequence. It also refuses one that changes how such a sequence hands out keys. For these changes, stop the service, change the database, and start again with the new model. An entity or a sequence that only one of the editions has is no reason to refuse.

[Composition and publication](https://github.com/davidsunglee/parallax/blob/rust-v0.1.0/languages/rust/spec/declarations.md#composition-and-publication) has the exact rules.

### Not in this release

Parallax for Rust cannot yet

- tell you what a change of your model means for your tables, or write the SQL for it.
- change or delete all rows that match a condition in one statement. Read the objects first and write each of them.
- close a `Database` by a call: there is no `close()`. Its connections close when the last thing that holds it is gone: the `Database` and its clones, every `ScopedDatabase` made from it, and every stream that has not ended.

### Upgrading

A tag is an exact version. `cargo update` never moves you to a later release. To upgrade, read the notes of each release in between, then change the tag of every Parallax crate at once. Cargo treats the crates of two tags as different packages, and their types do not fit together.

Until 1.0, a new minor version, such as 0.2.0, may break your code, and its notes say how. A new patch version, such as 0.1.1, does not. Two things to expect:

- Most public enums are complete lists, so that the compiler can check that your `match` covers every case. A minor version may add a case, and your `match` then needs a new arm. `ErrorKind` and `BuildError` may grow in any release, so a `match` on them always needs a `_` arm.
- A minor version may need a newer Rust. The notes say when it does.
