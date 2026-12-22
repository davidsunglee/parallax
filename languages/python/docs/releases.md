# Release notes

## Unreleased

A new `page(query, *, size, offset=0)` verb on `db`, `rtx`, `tx`, and each `.wire` reads one
page of a query's results: `size` roots, starting `offset` roots in, in the same order a
stream delivers them. It returns a `SnapshotPage`, which has `results()`, `checked()`,
`wire()`, `pin`, `edition`, and `has_next`, whether another root follows the page, but no
`result()` or `result_or_none()`. A declared `limit` caps the whole result, so a page at
or past it is empty and issues no statement. Inside a transaction a page is an ordinary
read. In a writable attempt it flushes pending writes first. Page roots follow the
[same write eligibility rules as other read results](guide/03-reading.md#where-a-read-runs).
A locking page takes shared locks on the
delivered roots and any lookahead root. A bad `size` or `offset` raises `ValueError`
before anything runs. A page reports the ordinary Read lifecycle events, which gain no
size or offset field, and `has_next` is not a total count or a continuation to resume
from.

`stream`'s `batch_size` keyword is now `page_size`, on every context and `.wire`, with
the same default of 1024; `batch_size` is no longer accepted, so rename it at each call.
A bad `page_size` is now refused before the query is judged, as `page`'s arguments are.
`StreamStarted.batch_size` and the `batch_size` log field keep their names and report the
stream's `page_size`; `KeySequence`'s `batch_size` is unrelated and unchanged.

`tx.insert(instance)` now returns a value typed as the entity class you passed, instead
of `None`, carrying the insertion's licence, so `customer = tx.insert(Customer(...))`
reads the same as Wire's `node = tx.wire.insert(...)`. An insert of an instance that
states its key returns that instance; one that leaves a generated key unset returns a new
value holding the key, as described below. Nothing is written into the returned value at
flush: a version or Transaction-Time start the database stores stays absent on it, and an
ordinary `find` returns the stored values. Code that ignored the result is unaffected; a type annotation
or check that expected `None` needs updating.

A key can now come from a native PostgreSQL sequence: declare
`attr(primary_key=KeySequence("order_ids"))` (descriptor
`pkGeneration: {strategy: key-sequence, name: order_ids}`), and an insert of an instance or
Wire payload that leaves the key unset takes the next key at the call. The insert answers
a new value holding that key; the draft you passed is left unset, carries no licence, and
takes another key if you insert it again. A key you set, `0` included, is used as given.
Each `Database` reserves `batch_size` keys (100 by default) at a time on one extra writer
connection, opened at the first reservation and logged in as the database login, so the
login needs `USAGE` on the sequence and your application roles don't; plan for one more
connection per process. Every root now opens that reservation pool, and its two
maintenance threads, at `connect`, even when its model generates no key. `schema_delta`
creates each new allocator's sequence where the binding places it. Every verb but
`insert` refuses an unset key with `UsageError` code `write-key-absent`; a reservation
that finds no sequence, a sequence whose definition differs, or no keys left fails the
insert with `key-sequence-missing`, `key-sequence-mismatch` or `key-sequence-exhausted`,
and a binding that can't hold a declaration's settings is refused with
`binding-sequence-unrepresentable`. [Keys the database
generates](guide/02-modeling.md#keys-the-database-generates) and [Let the database choose
the key](guide/04-writing.md#let-the-database-choose-the-key) teach it.

`KeySequence` is now the only generated key: `MAX` and `Sequence(...)` are gone from
`parallax.core`, and so are the descriptor's `pkGeneration: max` and
`{strategy: sequence, ...}`, which the schema now refuses. `parallax.core` exports the
two-member `PkGeneration` union, `ApplicationAssigned | KeySequence`. Two declarations of
one allocator that disagree are reported as `pk-gen-key-sequence-conflict`, which replaces
`pk-gen-sequence-conflict`, and a subtype declaring a generator of its own as
`pk-gen-key-sequence-subtype-override`. To migrate, replace a `MAX` or registry `Sequence`
key with `KeySequence(name, ...)` — its `batch_size` defaults to 100 where `Sequence`'s was
1 — or with an application-assigned key. Nothing created a native sequence for either old
strategy, so treat the entity as moving from application-assigned to generated keys. The
descriptor you kept as deployed still spells the old strategy, which
`domain_model_from_yaml` now refuses, so first rewrite it as the application-assigned
model its stored rows amount to: drop each such key's `pkGeneration`, and drop any
`sequences` entry the deployed binding holds for a registry allocator. `evolve` from that
rewritten model to the release then reports each move, `coordinated_migration`, below,
creates each sequence and positions it past every stored key, and a registry table that
only counted keys can then be dropped. A Wire value spelling `{"increment": n}` or
`{"computed": "maxPlusOne"}` at a scalar member is no longer read as a database-computed
marker: it is refused like any other value of the wrong type, with `InvalidValueError`
code `neutral-literal-type-mismatch`. Leave a key that sent `{"computed": "maxPlusOne"}`
unset under a `KeySequence` declaration instead; any other member that sent it
now needs a value your code computes and sends as an ordinary value. Replace an
`{"increment": n}` advance of any member with a read of the row inside the transaction
and an amend stating the advanced value.

`ServingModel.publish` now refuses a candidate that changes a surviving allocator's batch
size, increment size, or key range, as it refuses a relocation, and both refusals use the
renamed code `PUBLICATION_BREAKING_CHANGE_REFUSED` (`publication-breaking-change-refused`),
which replaces `PUBLICATION_RELOCATION_REFUSED`. Code matching the old constant or string
needs the new one. Such a release is served from replacement roots once its migration has
drained the old ones. `evolve` reports the change as the new `AllocatorSettingsChanged`
operation, so code matching every evolution operation needs a case for it. A key moving
from application-assigned to generated is now coordinated with `DatabaseMigrationRequired`
alone, since callers lose nothing, and one moving back with
`AuthoringSurfaceChangeRequired` alone; a generated key is no longer framework-owned, so
neither move reports a `WriteCapabilityChanged` impact.

`schema_delta` now raises `TypeError` when handed a `CoordinatedEvolution` rather than
rendering an incomplete delta, naming the new `coordinated_migration`, which turns every
`CoordinatedEvolution` into a `CoordinatedMigration`: ordered `MigrationStatement`s and
`ManualStep`s (`ManualAction` `DRAIN_EARLIER_ROOTS`, `TRANSFORM_STORED_DATA`, `RELOCATE`,
or `UPDATE_AUTHORING_SURFACE`), each naming the operations that asked for it. It creates,
alters, positions, and drops native sequences — moving an existing entity onto generated
keys positions its sequence past every stored key — and leaves draining, relocating,
transforming stored data, and updating code to you. A release check that refused every
coordinated change can now list its steps instead, as [Coordinated
migrations](guide/07-model-evolution.md#coordinated-migrations) shows. A pool metrics
source now names its `purpose`, `"application"` or `"reservation"`; an observer watching
only application pools can decline the reservation pool's source.

A Bitemporal table's primary key now ends with `out_z` before `thru_z`, and so does every
index you declare on a Bitemporal entity: `price` is keyed `(sku, out_z, thru_z)` rather
than `(sku, thru_z, out_z)`. On PostgreSQL 18 the old order made the planner skip the key
for reads at the present Transaction Time — every read a Bitemporal write depends on —
and scan the table's temporal exclusion index instead, at several times the cost.
[Indices on temporal entities](guide/02-modeling.md#indices-on-temporal-entities) explains
the ending and what it costs reads at a past Transaction Time. Transaction-Time-Only
tables, the statements Parallax runs, and what a unique index refuses are unchanged.

`schema_delta` creates new tables in the new order but never changes a table that already
exists, so an existing Bitemporal table keeps working, at the old read cost, until you
migrate it. The key's name and each index's name are derived from their columns in
order, so both change; the exclusion's name doesn't. Take the target names from a fresh
provisioning of the same model under the same binding: the `create table` statement of
`schema_delta(evolve(ABSENT, model, later_binding=binding))` names the key, and its
`created_indices` name the indices. Then, per Bitemporal table, rebuild the key while
holding the exclusive lock only briefly, and rebuild each index you declared:

```sql
create unique index concurrently <new_pk_name> on <schema>.price (sku, out_z, thru_z);
alter table <schema>.price
  drop constraint <old_pk_name>,
  add constraint <new_pk_name> primary key using index <new_pk_name>;
-- per declared index on the table
create index concurrently <new_index_name> on <schema>.price (supplier_id, out_z, thru_z);
drop index concurrently <schema>.<old_index_name>;
```

Write `create unique index` for a unique index. A table-per-concrete-subtype family holds
the key and each index on every concrete table, each under its own name, so repeat the
steps on each.

An index can no longer name a time-tracking attribute. A class such as
`index("price_end", "valid_end")` on a temporal entity used to be accepted and created an
index over the end columns; `DomainModel` now raises `MetamodelValidationError` with the
issue `metamodel-index-temporal-attribute`. A descriptor naming one fails the same way,
rather than with `DescriptorError` code `descriptor-value-invalid` and rule
`index-temporal-attribute`. Remove the attribute from the index. A model edition that
declared one no longer forms, so `evolve` can't drop the index it created: drop it
yourself, or rename it outside the `pxi_` prefix to keep it as one of your own.

A target write that states its key as `None`, Typed `key=None` or a Wire document such as
`{"id": None}`, is now refused at the call with `InvalidValueError` code
`write-required-attribute-missing`, the code a Wire `insert` raises for one, and buffers
nothing. It used to be accepted and fail later, once Parallax read or wrote the object,
with a plain `ValueError`; an amendment stating nothing beside such a key was dropped
without an error.
[Target writes](guide/04-writing.md#target-writes) describes it.

`parallax.descriptor.validate_inheritance_families` is gone. `diagnose_document(document)`
replaces it and judges every model rule, not only family ones. It returns the one
`MetamodelIssue` that refuses the document, or `None` when the document forms, where the
old door raised `UsageError` with the violated rule as its code. It raises `DescriptorError`
for a document ingestion refuses, unless the only schema violation is a family shape such
as a subtype that declares the strategy. Formation then answers that shape with its issue.
When formation reports several issues, it raises `MetamodelValidationError`. To migrate,
import `diagnose_document` and read the returned issue's `code` in place of catching
`UsageError`. An unknown parent is now reported as `metamodel-unresolved-entity-reference`,
in place of `inheritance-unknown-parent`.

An Entity Class with a `namespace` can no longer name an Entity without one as its parent,
relationship target or reverse peer. `DomainModel` raises `MetamodelValidationError` with
the issue `metamodel-entity-reference-not-expressible`. Such a model used to form, but its
descriptor export wrote a bare reference, which reloads as the Entity of that name in the
referring Entity's own namespace. Give both Entities a namespace, or neither.

**Breaking:** a transaction's writes now reach the database in the order you made them.
A flush used to send every insert, then every update, then every delete, with parents
inserted before their children and deleted after them, and so it repaired code that
inserted a child before its parent. It no longer does: a child inserted before its
parent, or a parent deleted before one of its children, is sent in that order and fails
wherever the database has the foreign key. Batching can still happen to send some
longer sequences in an order the database accepts, but nothing promises it, so insert
each parent before its children and delete children first. Similar writes are still
batched: a write joins an earlier statement of its kind unless something authored in
between must run first, such as writing the same object, inserting a row of a
non-temporal entity it references, removing a reference to a row it deletes, or freeing
a unique value it takes. So deleting a row and then inserting one that takes its unique
value now works, and a loop inserting each order and then its items still sends one
insert per entity. One-to-one relationships now count too, and references to temporal
entities never do. Loops whose rows reference each other both
ways, such as deleting an item and then its order where `Order` also references its
current item, send a statement per write; finish one entity before starting the next.
[Modeling](guide/02-modeling.md#relationships) says which relationships keep their
order.

**Breaking:** an error raised while a flush plans your writes now ends the transaction
even when you catch it, as an error sending them already did: an update whose version can
no longer advance (`version-exhausted`), or a close the transaction's instant cannot
follow (`temporal-conflict`). Every later read or write raises `UsageError` with code
`"transaction-rollback-only"`, and the transaction rolls back. An error a write verb
raises at its call still leaves the transaction usable.

`in_([])` now matches nothing and `not_in([])` matches every value that isn't null. Both
used to send SQL that PostgreSQL refused. A serialized query may now state an empty
`values` list, which used to be refused with `predicate-document-invalid`.

A value object or scalar collection stored in a column of its own now reads the same
whether that column holds SQL `NULL` or a JSON `null`: both are no value. A required
value object holding a JSON `null` is now reported as `required-member-absent`, where it
used to be `required-member-null`. Filters and sorts on value-object fields now spell
their PostgreSQL path in the SQL text (`address ->> 'city'`) instead of binding it, so an
expression index on that path can serve them, and an `any` or `none` whose `where` holds
only equalities tests the array with `@>`, which a GIN index on it can serve.

A `bytes` field's column is now read as itself (`t0.payload`) rather than as
`encode(t0.payload, ?) payload_hex` with a `hex` bind, so its value arrives as its bytes
instead of as hexadecimal text twice that size. Logged SQL shows the plain column and one
bind fewer per `bytes` column read.

**Breaking:** inside a stored document, a nullable field with no value now has no key,
whether you left it out or set it to `None`; Parallax never writes a JSON `null` for a
declared field, and a list is always stored, as `[]` when empty. A JSON `null` that other
software wrote reads as no value, like a missing key. Setting such a field to `None`
removes its key. A Wire value object leaves out every field with no value, so a JSON
`null` stored inside one, which used to appear as `None`, now has no key: read such a field
with `.get()`. Lists still appear, as `[]` when empty, an entity's own fields and included
relationships still show `None`, and keys no model declares are still left out. Whether a write changes a value object ignores the difference between a missing key
and a `null`, so an edit that only swaps one for the other writes nothing. Keys a newer
model wrote survive a temporal update that doesn't assign the value object holding them
under `Columns` too, not only under `Document`; assigning a value object still replaces it
whole. A Document Table's shared document must be a JSON object, as the check constraint
`schema_delta` creates for it requires: a row in an older table that holds any other root
is no longer read as missing every field, so give such a table that constraint.

**Breaking:** an `InvalidData` record no longer carries a value. It has no `data` field
and no type parameter, so write `InvalidData` where you wrote `InvalidData[Product]`.
Before, a record whose only problems were a missing required field or a value object or
list of the wrong shape carried the rest of the row; now every record carries only its
`issues` and where its result stands: `object_key`, `version`, `edge` and `ordinal`.
Each issue still names the entity, key, field and stored value a repair needs.
Projecting a record to Wire returns the same record, and `pin_of` refuses it as before;
read a temporal record's milestone from its `edge`.

**Breaking:** a value object may nest at most 32 levels deep, counting a top-level field as
level 1. A model that nests one deeper no longer forms: `DomainModel` and a descriptor load
raise `MetamodelValidationError` with code `value-object-nesting-too-deep` at the first
occurrence past the limit on each path. The limit keeps every model that forms readable
from its exported descriptor by each binding.

The statements a read sends to PostgreSQL in one pipeline, such as those of two sibling
includes, now report the pipeline's one duration instead of a duration each. Every such
call's `DatabaseCallFinished` carries that `duration_ns` and the same `shared_timing_id`,
so count the time once per identity rather than adding it up. `LoggingLifecycleProvider`
does, so its `total_database_duration_ns` is lower than before for these reads. The calls
also finish in the order they started, where they used to finish in reverse.

## 0.2.0

You now have to tell Parallax where your tables live. `connect(adapter, model)`,
`prepare_model(model, edition=...)` and `evolve(...)` each take a database binding, and
without one they raise `UsageError` with code `binding-required`. In 0.1.0 your tables
were found through the connection's `search_path`, usually in `public`. To keep them
where they are, bind that schema and pass the binding everywhere:

```python
from parallax.postgres import PostgresBinding, PostgresLocation

binding = PostgresBinding(default=PostgresLocation(schema="public"))

connect(adapter, model, binding=binding)
prepare_model(model, binding=binding, edition="2026-11")
evolve(earlier, later, earlier_binding=binding, later_binding=binding)
evolve(ABSENT, model, later_binding=binding)
```

`connect` with a `ServingModel` takes no binding, because its selections already carry
one. A binding can also put some tables in other schemas or under other names, and can
be read from YAML or JSON; [Database bindings](guide/02-modeling.md#database-bindings)
shows how.

`schema_delta` no longer takes a Dialect. It renders for the later binding's backend, so
`schema_delta(evolution, POSTGRES)` becomes `schema_delta(evolution)`. Every statement
Parallax generates or runs now names its table with the schema, such as
`"public"."orders"`, so if you compare generated migrations against saved ones, expect
that diff once.

Moving a table or sequence by changing its binding shows up in `evolve` as a new
`TableRelocated` or `SequenceRelocated` operation, and `ServingModel.publish` refuses a
selection that moves one with `UsageError` code `publication-relocation-refused`. Code
that matches every evolution operation needs cases for the two new ones.
[Changing a binding](guide/07-model-evolution.md#changing-a-binding) covers this.

Parallax no longer supports Intel macOS or musl Linux, including Alpine, and publishes
no `parallax-postgres` wheels for them. The 0.1.0 wheels stay on PyPI. Move Intel Mac
deployments to a supported host and Alpine deployments to a glibc-based Linux image.
Building from source on those platforms doesn't make them supported.

Applications now import from a few fixed modules. Each distribution's root module has
everything an application calls, configures, declares or catches. Three more modules
hold types you match on or read: `parallax.core.introspection`,
`parallax.core.execution_lifecycle` and `parallax.evolution.operations`.
`parallax.aws.postgres` stays separate because it needs the `parallax-aws[postgres]`
extra. Everything else moved under `parallax.core.internal` or
`parallax.evolution.internal`, which can change in any release. The
[API snapshot](../tests/api/public_api.json) lists every public name, and each name
lives in exactly one module. Update your imports:

| 0.1.0 import | Import from now |
| -- | -- |
| `parallax.core.base`, `parallax.core.entity`, `parallax.core.execution`, `parallax.core.db_error` or `parallax.core.read_delivery` | `parallax.core` |
| `parallax.core.db_port`: credentials, pool metrics, `ConnectionAcquisitionError` and `DatabaseStartupError` | `parallax.core` |
| `parallax.core.execution_lifecycle`: Providers, Handlers, `RootExecution`, pool observers and the two lifecycle codes | `parallax.core` |
| `parallax.core.metamodel`: inheritance roles and strategies, key generation, `Document`, `Columns` and `MetamodelIssue` | `parallax.core` |
| `parallax.snapshot`: `NoResultFound` and `TooManyResultsFound` | `parallax.core` |
| `parallax.core.metamodel`: identities and read-only metadata | `parallax.core.introspection` |
| `parallax.evolution` or `parallax.evolution.model_evolution`: operation, detail, impact and fact types | `parallax.evolution.operations` |
| `parallax.evolution.model_evolution` or `parallax.evolution.schema_delta`: `evolve`, `schema_delta`, `ABSENT` and the result types | `parallax.evolution` |
| `parallax.postgres.adapter` | `parallax.postgres` |

Names an application only holds or passes along are now internal, with no public
replacement:

- `Metamodel`, `model_of`, `FacetKey` and `FailureDiagnostic`;
- the Wire codec functions, the document codec and the storage layout modules;
- the database port's adapter protocols and `JsonDocument`;
- the `Cardinality` and `PersistenceMode` classes, though their members stay public;
- the evolution `*Delta` unions, the `*_ORDER` constants and `canonical_operation_key`;
- the lifecycle outcome unions, `ActivityStarted`, `ActivityFinished`,
  `ActivityFailure`, `TransactionInvocation` and `Literal` aliases such as
  `RootExecutionKind`. Match lifecycle events on their concrete classes, and write the
  union out yourself if you need one.

`DomainModel.meta(key)` is now `DomainModel.entity(key)`. It takes the same keys and
raises the same errors, but returns resolved metadata, and `DomainModel.entities` lists
it for every Entity. `EntityMetadata`, imported from `parallax.core.introspection`, now
names this resolved type. Its `declared` profile is what the Entity declares itself, and
its `effective` profile adds the members, container, layout and primary key it inherits.
So `meta(X).declared_attributes` becomes `entity(X).declared.attributes`, and the same
goes for relationships, Value Objects, As-Of Axes, container, persistence and layout.
Also:

- A relationship is now a resolved `RelationshipMetadata` direction, not the declaration
  you wrote.
- `inheritance` gives the Entity's role (`AbstractRoot`, `AbstractSubtype` or
  `ConcreteSubtype`), and `parent` gives its resolved parent.
- There's no lookup of an index by name; search `indices` instead.

`evolve` now takes Domain Models, like `prepare_model` and descriptor export already
did. Replace `evolve(model_of(earlier), model_of(later))` with `evolve(earlier, later)`.
`ABSENT` still means starting from nothing, and anything else raises `TypeError`.

`AsOfAxisAltered` and its `StartAttributeChanged` and `EndAttributeChanged` details are
gone. No pair of valid models could produce them, because an axis always has the same
endpoint attributes. Delete any branch that handled them.

The column type `Decimal` is now `Numeric`, so it no longer clashes with Python's
`decimal.Decimal`, which is still its value type. Descriptors now spell it
`numeric(p,s)` instead of `decimal(p,s)`, and a descriptor using the old spelling no
longer loads. If you keep the deployed model as a descriptor for `evolve`, replace
`decimal(` with `numeric(` in it. Messages that print a declared type now say
`Numeric(precision=…, scale=…)`. Wire values are unchanged. `layout=Columns()` is now
accepted and means the same as leaving `layout` out.

Every error Parallax raises is now a `ParallaxError`. Each one has a `code`, such as
`query-path-invalid`, and an `is_transient` flag that says whether trying again later
could work. Most 0.1.0 error classes are gone: what used to be a class is now a code on
one of a few classes. [Errors](guide/08-errors.md) shows the whole tree and what each
class asks you to do.

Two things are easy to miss:

- Parallax errors are no longer `ValueError`, `TypeError`, `RuntimeError` or
  `LookupError`, so an `except ValueError:` that used to catch a bad query now lets it
  through. Catch the Parallax class instead. `UnloadedRelationshipError` is still an
  `AttributeError`, so `hasattr` behaves as before, and plain argument mistakes, such as
  `None` where an option belongs, still raise `TypeError` or `ValueError`.
- `ExecutionFailure` is gone. An error leaving a transaction or a standalone read now
  arrives as itself, with a note naming the model edition the work ran under. Replace
  `except ExecutionFailure as failure: handle(failure.cause)` with an `except` for the
  class you want. If you need the edition as data, read `tx.edition`.

Catch these instead of the removed classes:

| 0.1.0 class | Catch now |
| -- | -- |
| `EntityDefinitionError`, `MetamodelDefinitionError`, `MetamodelLookupError`, `QueryDefinitionError`, `QueryTargetError`, `ModelRejectedError`, `TemporalReadError`, `UndeclaredAxisError`, `StreamStateError`, `SnapshotConnectionError`, `SnapshotInspectionError`, `WireEncodingError`, `WriteAssignmentError`, `KeyedWriteValueError`, `InvalidAuthorizationError`, `InvalidPrincipalError`, `ExecutionLifecycleProviderError`, `ExecutionLifecycleReentryError` and every `Transaction*Error` | `UsageError` |
| `RollbackOnlyError`, `EscapedTransactionError`, `WriteEvidenceError`, `UnobservedVersionError`, `WriteInstructionError`, `InstructionRejectedError` and `WriteRejectedError` from the unit of work | `UsageError` |
| `WireDecodingError` | `InvalidValueError`, a `UsageError` |
| `DeferredFeatureError` | `UnsupportedError` |
| `StoredDataDecodingError`, `StreamContinuationError` and `SnapshotConsistencyError` | `InvalidDataError` |
| `OptimisticLockConflictError`, `TemporalConflictError`, `StaleWriteError` and `MissingTargetError` | `ConflictError` |
| `DescriptorSyntaxError`, `DescriptorSchemaError` and `DescriptorValueError` | `DescriptorError` |
| `GraphConstructionError`, `SnapshotMaterializationError`, `DescriptorExportError`, `PhysicalIndexNameCollisionError`, `WriteResultIntegrityError`, `WriteResultError` and `CardinalityCorruptionError` | `InternalError`, a bug in Parallax rather than something to handle |

Some classes stayed but changed:

- `EditError`, `MetamodelValidationError` and `DescriptorError` are now `UsageError`s.
  `InvalidDataError`, `TransactionRollbackError`, `NoResultFound` and
  `TooManyResultsFound` are no longer `RuntimeError`s.
- `WritePreconditionError` is now a `ConflictError`. Its `entity` is the canonical
  Entity name as a string instead of an `EntityIdentity`, and it also has `key`.
- `SnapshotConsistencyError`'s fields (`object_key`, `coordinates`, `members` and
  `fetched_rows`) have no replacement; the message carries those details.
- `DescriptorSchemaViolation` and `DescriptorValueViolation` are merged into
  `DescriptorViolation`.

`InvalidValueError` is a new `UsageError` for a value your code passed that doesn't fit
its member: the wrong type, out of range, or missing where the member needs one. It
covers the `neutral-literal-*` codes, `write-value-type-mismatch`,
`write-required-attribute-missing`, `write-required-value-object-missing`,
`write-assignment-value-type-mismatch` and a Typed query operand of the wrong type
(`query-expression-invalid`), for both Typed and Wire calls. Catch it around client
input and answer 422. A Wire assignment whose value doesn't fit now reports
`write-assignment-value-type-mismatch` instead of `write-instruction-invalid`.

Transactions now decide whether to retry from `is_transient` rather than from the error's
class. `DatabaseError.is_retriable` is gone; use `is_transient`. It is broader: it is
also true for a lock wait timeout, which Parallax itself doesn't retry. A `UsageError`
with code `transaction-rollback-only` takes `is_transient` from the failure that doomed
the transaction, so a transient conflict that outlasts the retries still reads as worth
trying later.

Nine code constants are gone from `parallax.core`: `WRITE_VALUE_NOT_STORED`,
`WRITE_VALUE_ALREADY_STORED`, `WRITE_VALUE_FOREIGN_LIFECYCLE`,
`TRANSACTION_ACCESS_MODE_MISMATCH`, `TRANSACTION_AUTHORITY_MISMATCH`,
`TRANSACTION_OPTION_CONFLICT`, `TRANSACTION_OWNER_MISMATCH`,
`TRANSACTION_TIME_PIN_READ_ONLY` and `EXECUTION_FEATURE_DEFERRED`. Branch on the error's
class and fields instead. If a log, alert or test needs a code, compare `code` with the
string. `QUERY_TARGET_NOT_IN_MODEL`, `PRINCIPAL_INVALID`, `LIFECYCLE_PROVIDER_FAILED`
and `LIFECYCLE_REENTERED` stay, and `StoredDataIssue` and `MISSING_STORED_VALUE` are new
there, next to `InvalidData`.

`read_rows` is gone from `ScopedDatabase`, `TxnContext` and `ReadOnlyTxnContext`, along
with `RowsResult` and `PublishedRow`. Use `find` for Typed results or `wire.find` for
Wire nodes. A few things differ from `read_rows`:

- Wire nodes are keyed by member name, not storage column: `node["payload"]`, not
  `row["payload_hex"]`.
- Values are canonical Wire spellings, not native Python values.
- Both reads decode the Entity's Value Objects, so a row whose Value Object holds bad
  stored data now comes back as `InvalidData`.
- Inside a transaction, either read can retain Read Evidence, which `read_rows` never
  did.

Typed include paths can now go as deep as the read engine supports, such as
`Ticket.parking.vehicle.dealer`. Each name after the first relationship is looked up on
the serving model's Entity Classes when the query runs. One- and two-hop includes on a
class-backed model need no changes. A path that goes past its first relationship now
needs a class-backed serving model, though: on a model built without Entity Classes,
passing one to `db.wire.find(...)` raises `UsageError` code `query-expression-invalid`.
Write those reads as canonical Wire queries, which name each step's owner. Single-hop
includes and canonical Wire input are unaffected.

A continuation that names no relationship of the class it reaches now raises `UsageError`
code `query-path-invalid` before anything is read, instead of a `ValueError` during the
read. Streams raise it when you start them.

`view` and `is_view_loaded` now look up a narrowed view by the key the read planned. A
path narrowed to an abstract Entity, or to a concrete that shares its local name with
another in its family, now finds the view its include loaded instead of reporting it
unloaded. A retained node answers under the Model Edition that published it.

A Wire node from an inheritance family now says its concrete type under `_type`, not
`familyVariant`, and the value is the Entity's canonical name. For an Entity in a
namespace that includes the namespace: `billing.CardPayment`, where 0.1.0 said
`CardPayment`. Read `node["_type"]` instead of `node["familyVariant"]`. Because `_type`
is now reserved, a model may no longer store an attribute, a Value Object or a
table-per-hierarchy tag in a column named `_type`. Rename such a column in the database
and declare the new name with `column=` or `TablePerHierarchy(tag_column=...)`.
`familyVariant` is now an ordinary name you can use.

The object member of `parallax.snapshot.WireValue` is now `Mapping[str, WireValue]`
instead of `dict[str, WireValue]`, so an immutable mapping type-checks as a
`WireValue`. Code that treats one as a `dict` needs a `Mapping` annotation or a
narrowing check to pass a type checker. Runtime values haven't changed.

`pin_of` now accepts a Wire node, as `edge_of` does. Any node a Wire read published,
directly or through a projection, returns the `Pin` its read kept, with no I/O and no
write authority. A non-temporal node raises `snapshot-pin-unavailable`, and anything a
read didn't publish raises `snapshot-node-required`.

Lifecycle events say why a read ran with `purpose` instead of `interface`.
`ReadStarted.purpose` is `"typed"`, `"wire"` or `"row-acquisition"` (0.1.0 said
`"rows"`), and `StreamStarted.purpose` is `"typed"` or `"wire"`. The structured log field
is renamed to `purpose` too, so update any log query or alert that filters on
`interface`.

## 0.1.0

First coordinated release for early adopters.

The release includes the common runtime, Snapshot application API, PostgreSQL
adapter, model evolution and schema deltas, descriptor interchange, and optional
AWS credential providers. The conformance distribution remains unpublished.
Install the packages your application needs using
[Getting started](guide/01-getting-started.md#install).

The public baseline includes immutable Typed and Wire query results, explicit
transactions, bounded conflict retries, optimistic and locking writes, temporal
history, model evolution and explicit database resource ownership. The
[Python binding](../spec/python.md) and executable guide define the supported
surface, including the implemented errors and temporal-bound interfaces.

The [compatibility and maintenance policy](releasing.md#compatibility-and-maintenance)
explains coordinated versions, backward-compatible patch releases, migration
guidance for breaking pre-1.0 minor changes and newest-minor-only maintenance.
Environment support is declared by the metadata and binding links in
[Getting started](guide/01-getting-started.md#install).

All production wheels and sdists carry the Apache-2.0 licence and attribution
notice. See the [repository licence](../../../LICENSE).
