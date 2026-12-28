# Python binding

Python implements the canonical slice below. Core owns its capability claim and
portable behavior; this binding records only Python-specific public choices and
the independently checked dependency/artifact topology.

```language-binding
{
  "slice": "slice-snapshot-1",
  "differences": {
    "a-path-guard-names-one-class": "queries-and-results.md#authoring",
    "assignments-are-checked-as-written": "queries-and-results.md#authoring",
    "instances-are-checked-when-constructed": "declarations.md#attributes-and-relationships",
    "keys-are-allocated-on-insert": "execution.md#transactions-and-failure-boundaries",
    "members-name-their-entity": "queries-and-results.md#authoring",
    "no-typed-constant-is-false": "queries-and-results.md#authoring",
    "queries-are-checked-as-written": "queries-and-results.md#authoring",
    "sort-keys-state-their-direction": "queries-and-results.md#authoring",
    "target-writes-require-their-key": "execution.md#transactions-and-failure-boundaries",
    "typed-operands-are-native-values": "declarations.md#python-scalar-carriers",
    "typed-writes-state-declared-members": "declarations.md#attributes-and-relationships",
    "wire-values-are-not-edited": "queries-and-results.md#wire-results-and-projection",
    "wire-values-have-one-source": "queries-and-results.md#wire-results-and-projection"
  }
}
```

A Typed or Wire run that one of these differences rules out is `unreachable` in
[the suite's partition](../api-conformance-partition.yaml).

## Public contracts

- [Declarations](declarations.md): class authoring, names, scalar carriers,
  editing, and descriptor/metadata boundaries.
- [Queries and results](queries-and-results.md): Python expressions, temporal
  spelling, result access, Wire projection, and stream lifetime.
- [Execution](execution.md): model publication, root/scope composition,
  transaction options, Python failure boundaries, and observation spelling.

The [core module index](../../../core/spec/modules.md) routes portable semantics;
[slices](../../../core/spec/slices.md) owns the canonical claim. Public Python
signatures and types live in their defining modules. The [API suite](../tests/api/)
owns executable usage examples and the generated guide. Private implementation
structure does not require a public binding specification change.

## Dependency and artifact contracts

The following two sections are independent specification inputs to dependency
enforcement. Changing a source boundary, an external-package grant, or a deployable artifact
requires updating and validating these contracts together with implementation.

## 7. Source-enforcement topology

Use the [core topology rules](../../../core/spec/language-spec-template.md#7-source-enforcement-topology).
The four tables declare scopes and permissions independently of the code.
[check_dag_sync.py](../tools/check_dag_sync.py) compares them with
`MODULE_SCOPE` plus `PYTEST_BOUNDED_SCOPES`, `PYTHON_FIRST_PARTY_GRANTS`,
`RESTRICTED_EXTERNAL_GRANTS` and `CHILD_SCOPES`, respectively. Duplicate or
malformed rows and disagreements fail before generation, even with `--write`.

Each behavioral module, including every transitive prerequisite, has one
scope. The [core graph](../../../core/spec/modules.md) supplies its behavioral
dependencies. Pytest collection enforces the `tests.api` boundary.

| Behavioral module | Enforcement scope |
|---|---|
| `m-api-conformance` | `tests.api` |
| `m-auto-retry` | `parallax.core.internal.auto_retry` |
| `m-predicate-write` | `parallax.core.internal.predicate_write` |
| `m-case-format` | `parallax.conformance.case_format` |
| `m-concurrency` | `parallax.core.internal.concurrency` |
| `m-conformance-adapter` | `parallax.conformance.cli` |
| `m-core` | `parallax.core.internal.base` |
| `m-database-binding` | `parallax.core.internal.database_binding` |
| `m-db-error` | `parallax.core.internal.db_error` |
| `m-db-port` | `parallax.core.internal.db_port` |
| `m-read-planning` | `parallax.core.internal.read_planning` |
| `m-descriptor` | `parallax.descriptor` |
| `m-dialect` | `parallax.core.internal.dialect` |
| `m-document-codec` | `parallax.core.internal.document_codec` |
| `m-edit` | `parallax.core.internal.entity._edit` |
| `m-execution` | `parallax.core._execution` |
| `m-execution-authority` | `parallax.core.internal.execution_authority` |
| `m-execution-lifecycle` | `parallax.core.execution_lifecycle` |
| `m-inheritance` | `parallax.core.internal.inheritance` |
| `m-metamodel` | `parallax.core.internal.metamodel` |
| `m-model-evolution` | `parallax.evolution.internal.model_evolution` |
| `m-model-formation` | `parallax.core.internal.model_formation` |
| `m-navigate` | `parallax.core.internal.navigate` |
| `m-object-query` | `parallax.core.internal.object_query` |
| `m-pk-gen` | `parallax.core.internal.pk_gen` |
| `m-predicate` | `parallax.core.internal.predicate` |
| `m-read-delivery` | `parallax.core.internal.read_delivery` |
| `m-relationship` | `parallax.core.internal.relationship` |
| `m-schema-delta` | `parallax.evolution.internal.schema_delta` |
| `m-snapshot-read` | `parallax.snapshot` |
| `m-sql` | `parallax.core.internal.sql_gen` |
| `m-storage-layout` | `parallax.core.internal.storage_layout` |
| `m-temporal-read` | `parallax.core.internal.temporal_read` |
| `m-temporal-write` | `parallax.core.internal.temporal_write` |
| `m-unit-work` | `parallax.core._execution._unit_work` |
| `m-value-object` | `parallax.core.internal.value_object` |
| `m-wire` | `parallax.core.internal.wire` |
| `m-write-payload` | `parallax.core.internal.write_payload` |
| `m-planned-step` | `parallax.core.internal.planned_step` |

A support scope declares all its direct first-party grants here. A behavioral
scope adds only Python-specific grants. Each grant names a module tag or a
declared scope. A scope appears once, individually or in a group sharing one
boundary. Use `(none)` alone to enforce an empty grant.

A grant covers the scope's private modules, subject to the child policies
and exact private imports below. Several boundaries keep those grants narrow.

- `_formation_profile` composes the formation runner with the rule sets and
  compilers in the Formation Manifest. Only the descriptor Hub and evolution
  Domain Model adapter in their respective distributions reach the Entity
  frontend to construct or inspect the common `DomainModel`.
- The Typed `_fluent` layer needs Entity descriptors. The canonical query
  package interface must remain usable without importing that layer.
  `_read_query` validates queries independently of the Entity frontend and
  the database port. The Entity expression layer uses the document codec only
  to validate a retained member shape against an authored Value Object.
- The sealed unit of work owns buffered collapse. The separate predicate
  policy must remain independent of the unit of work. Snapshot inspection and
  publication may carry evidence without importing the runtime that judges it.
- The Page and Snapshot publication boundaries separate judged values from
  SQL generation, database access and lifecycle observation. Stored-data
  errors live below delivery so write lowering can report them independently.
- Production code imports the defining owners behind the execution, unit of
  work, introspection and evolution operations facades.

| Enforcement scope | Allowed direct first-party dependencies |
|---|---|
| `parallax.aws` | `m-db-port` |
| `parallax.aws.postgres` | `m-db-port`, `parallax.postgres` |
| `parallax.core._execution` | `parallax.core.internal.entity` |
| `parallax.core._execution._family`, `parallax.core._execution._write_lowering` | `parallax.core._stored_data`, `m-core`, `m-wire`, `m-metamodel`, `m-inheritance`, `m-storage-layout`, `m-document-codec`, `m-temporal-read`, `m-dialect`, `m-db-port`, `m-sql`, `m-planned-step`, `m-database-binding` |
| `parallax.core._execution._keyed_writes` | `parallax.core.internal.entity`, `m-metamodel`, `m-document-codec`, `m-temporal-read`, `m-unit-work`, `m-planned-step`, `m-execution-lifecycle` |
| `parallax.core._execution._publication` | `parallax.core.internal.entity`, `m-read-planning`, `m-unit-work`, `m-database-binding` |
| `parallax.core._execution._read_pipeline` | `parallax.core.internal.entity`, `m-read-delivery`, `m-object-query`, `m-temporal-read`, `m-db-port`, `m-unit-work`, `m-execution-authority`, `m-execution-lifecycle` |
| `parallax.core._execution._read_query` | `m-metamodel`, `m-predicate`, `m-object-query` |
| `parallax.core._execution._retention` | `parallax.core.internal.entity._construction_input`, `parallax.core.internal.entity._layout`, `m-core`, `m-metamodel`, `m-inheritance`, `m-temporal-read`, `m-unit-work`, `m-planned-step` |
| `parallax.core._execution._unit_work.evidence` | `m-metamodel`, `m-temporal-read`, `m-planned-step` |
| `parallax.core._formation_profile` | `m-metamodel`, `m-model-formation`, `m-pk-gen`, `m-inheritance`, `m-storage-layout`, `m-value-object`, `m-relationship`, `m-temporal-read`, `m-concurrency` |
| `parallax.core._stored_data` | `m-core`, `m-metamodel`, `m-temporal-read`, `m-planned-step` |
| `parallax.core.internal.continuation` | `m-metamodel`, `m-inheritance`, `m-predicate`, `m-object-query`, `m-temporal-read`, `m-wire` |
| `parallax.core.internal.db_port` | `parallax.core.internal.diagnostics` |
| `parallax.core.internal.diagnostics` | (none) |
| `parallax.core.internal.entity` | `m-core`, `m-metamodel`, `m-inheritance`, `m-relationship`, `m-predicate`, `m-object-query`, `m-temporal-read`, `m-document-codec`, `m-database-binding`, `parallax.core._formation_profile` |
| `parallax.core.internal.entity._construction_input` | (none) |
| `parallax.core.internal.entity._expressions` | `m-core`, `m-wire`, `m-metamodel`, `m-predicate`, `m-object-query`, `m-document-codec` |
| `parallax.core.internal.entity._instance_state` | `parallax.core.internal.entity._construction_input`, `parallax.core.internal.entity._pydantic_storage` |
| `parallax.core.internal.entity._layout` | `m-metamodel`, `m-inheritance`, `m-relationship`, `m-database-binding` |
| `parallax.core.internal.entity._pydantic_storage` | (none) |
| `parallax.core.internal.execution` | `m-execution` |
| `parallax.core.execution_lifecycle` | `parallax.core.internal.diagnostics` |
| `parallax.core.introspection` | `parallax.core.internal.entity`, `m-metamodel`, `m-relationship`, `m-database-binding` |
| `parallax.core.internal.object_query._fluent` | `m-core`, `m-metamodel`, `m-predicate`, `parallax.core.internal.entity` |
| `parallax.core.internal.read_delivery` | `parallax.core.internal.continuation`, `parallax.core._stored_data`, `parallax.core.internal.entity._construction_input`, `parallax.core.internal.entity._layout` |
| `parallax.core.internal.read_delivery._page` | `parallax.core._stored_data`, `parallax.core.internal.entity._construction_input`, `parallax.core.internal.entity._layout`, `m-core`, `m-metamodel`, `m-read-planning`, `m-concurrency`, `m-document-codec`, `m-temporal-read`, `m-planned-step` |
| `parallax.core.internal.unit_work` | `m-unit-work` |
| `parallax.descriptor._hub` | `parallax.core.internal.entity` |
| `parallax.evolution._domain_models` | `parallax.core.internal.entity`, `m-model-evolution`, `m-database-binding` |
| `parallax.evolution.operations` | `m-model-evolution` |
| `parallax.postgres` | `m-core`, `m-wire`, `m-metamodel`, `m-db-port`, `m-db-error`, `m-dialect`, `m-database-binding` |
| `parallax.snapshot` | `parallax.core.internal.entity` |
| `parallax.snapshot._inspection` | `parallax.core.internal.entity`, `parallax.core._execution._unit_work.evidence`, `m-metamodel`, `m-inheritance`, `m-read-planning`, `m-relationship`, `m-temporal-read`, `m-database-binding` |
| `parallax.snapshot._publication` | `parallax.core.internal.entity`, `parallax.core.internal.entity._construction_input`, `parallax.core.internal.entity._layout`, `parallax.core.internal.read_delivery._page`, `parallax.snapshot._inspection`, `parallax.core._execution._unit_work.evidence`, `m-read-planning`, `m-concurrency`, `m-document-codec`, `m-metamodel`, `m-inheritance`, `m-relationship`, `m-temporal-read`, `m-wire` |

Restricted grants allow **direct** imports of a top-level package and its
submodules. Each importing scope needs its own grant, independent of its
parent, first-party closure and distribution manifest. A blocked ancestor
delegates to a granted child only if the child is a leaf, so no other
declared scope inherits the exception. Ungranted production scopes and
unowned package interfaces are checked, the latter as exact modules.

Conformance grants document the native Pydantic fixtures and driver control
sessions. They participate in the table comparison only.

| Restricted external package | Granted enforcement scopes |
|---|---|
| `pydantic` | `parallax.core.internal.entity`, `parallax.core.internal.entity._edit`, `parallax.core.internal.entity._instance_state`, `parallax.core.internal.entity._pydantic_storage`, `parallax.conformance` |
| `pydantic_core` | `parallax.core.internal.entity._instance_state` |
| `psycopg` | `parallax.postgres`, `parallax.aws.postgres`, `parallax.conformance` |
| `psycopg_pool` | `parallax.postgres` |
| `botocore` | `parallax.aws`, `parallax.aws.postgres` |

A child scope narrows its parent's permissions or confines an additional
grant to a particular module. Its parent must be a declared enclosing scope.
Each child has a generated contract. The import policy determines which
additional checks apply where package boundaries overlap.

- **ordinary** uses the generated contract alone.
- **isolated** prohibits imports of the child from other production scopes,
  even those granted its parent. The ownership checker covers imports from
  ancestors that import-linter cannot forbid.
- **sealed** also checks the child's imports inside its parent package against
  its grants. This makes a narrow boundary hold even when a sibling imports
  nothing outside the child's closure.

| Child enforcement scope | Parent enforcement scope | Import policy |
|---|---|---|
| `parallax.aws.postgres` | `parallax.aws` | isolated |
| `parallax.core._execution._family` | `parallax.core._execution` | ordinary |
| `parallax.core._execution._keyed_writes` | `parallax.core._execution` | ordinary |
| `parallax.core._execution._publication` | `parallax.core._execution` | sealed |
| `parallax.core._execution._read_pipeline` | `parallax.core._execution` | ordinary |
| `parallax.core._execution._read_query` | `parallax.core._execution` | ordinary |
| `parallax.core._execution._retention` | `parallax.core._execution` | sealed |
| `parallax.core._execution._unit_work` | `parallax.core._execution` | sealed |
| `parallax.core._execution._unit_work.evidence` | `parallax.core._execution._unit_work` | sealed |
| `parallax.core._execution._write_lowering` | `parallax.core._execution` | ordinary |
| `parallax.core.internal.entity._construction_input` | `parallax.core.internal.entity` | sealed |
| `parallax.core.internal.entity._edit` | `parallax.core.internal.entity` | ordinary |
| `parallax.core.internal.entity._expressions` | `parallax.core.internal.entity` | ordinary |
| `parallax.core.internal.entity._instance_state` | `parallax.core.internal.entity` | sealed |
| `parallax.core.internal.entity._layout` | `parallax.core.internal.entity` | sealed |
| `parallax.core.internal.entity._pydantic_storage` | `parallax.core.internal.entity` | sealed |
| `parallax.core.internal.object_query._fluent` | `parallax.core.internal.object_query` | ordinary |
| `parallax.core.internal.read_delivery._page` | `parallax.core.internal.read_delivery` | sealed |
| `parallax.descriptor._hub` | `parallax.descriptor` | ordinary |
| `parallax.snapshot._inspection` | `parallax.snapshot` | sealed |
| `parallax.snapshot._publication` | `parallax.snapshot` | sealed |

Import-linter enforces the generated `[tool.importlinter]` section of
[pyproject.toml](../pyproject.toml). Locally and in blocking CI,
`uv run python tools/check_dag_sync.py` rejects configuration drift and
`uv run lint-imports` rejects forbidden imports. Each production scope forbids
imports outside the transitive closure of its core edges and first-party
grants, including indirect violations and unrelated modules in the same
wheel. A scope needing to exclude a dependency must keep it out of that
closure. Conformance may import the artifacts it tests. No production scope
may import conformance. Restricted packages have separate direct-only checks.
New restricted packages require positive and negative import canaries.

- **Carrier-neutral private compiler reaches.** The defining leaves, imported
  names, and authorized importing modules are exact. A second importer or name is
  a new topology decision, not an incidental use of an existing scope grant.

  ```carrier-neutral-private-reaches
  parallax.core.internal.sql_gen._compile | CompiledRead, CompiledTemplate, compile_read, compile_template | parallax.core.internal.read_delivery._read_plan
  parallax.core.internal.sql_gen._compile | CompiledRead | parallax.core.internal.read_delivery._fetch; parallax.core.internal.read_delivery._page_reader
  parallax.core.internal.sql_gen._context | SQL_GENERATION_FAILED | parallax.core._execution._write_lowering; parallax.core.internal.read_delivery._page_reader; parallax.core.internal.read_delivery._row_decoding
  parallax.core.internal.sql_gen._inheritance | ReadResultContract | parallax.core.internal.read_delivery._row_converter
  parallax.core.internal.sql_gen._inheritance | EMPTY_READ, EmptyRead | parallax.core.internal.read_delivery._read_plan
  parallax.core.internal.sql_gen._inheritance | FixedRowIdentity, LiteralRowIdentity, ReadResultContract, TaggedRowIdentity | parallax.core.internal.read_delivery._row_decoding
  parallax.core.internal.sql_gen._predicate | affix_needs_escape | parallax.core.internal.read_delivery._read_plan
  parallax.core.internal.sql_gen._seek | continuation_pattern | parallax.core.internal.read_delivery._read_plan
  parallax.core.internal.sql_gen._write | GroupedEffectBuilder, InsertStatementBuilder, StepPayload, compile_write_step, non_insert_parameter_ceiling | parallax.core._execution._write_lowering
  ```

  Read delivery's and execution's imports are first-party private
  implementation reaches; conformance imports are development-only adapter
  reaches. No defining leaf is exported from `parallax.core.internal.sql_gen`, and no
  other consumer imports these names. The topology contract test pins this
  block independently of the broader generated scope graph. The source
  exact-set inventories MUST read every production import from outside
  `parallax.core.internal.sql_gen`, and every conformance import, from a private
  `parallax.core.internal.sql_gen` module as exactly this importer/name set, so an
  implementation cannot widen either set silently. The same holds for the
  execution lifecycle's private modules: only the `parallax.core` interface,
  which publishes the application seams from their defining modules, execution,
  read delivery, and Snapshot reach them — the activity and pool-observation
  implementations, the Provider protocol Snapshot composes, and the event module
  for the read representation the application vocabulary does not publish — and
  the topology test holds that importer/module set exactly.
- **The conformance family's accepted private reaches.** The enforcement unit is
  the scope, so the importing-side exemption above already reaches a granted
  scope's private modules; what the exemption does not decide is *which* of them
  the adapter may read. The adapter drives production through supported entry
  points, and the residue is an enumerated set rather than a habit, one that
  **reaches the common runtime and one prepared selection's projection**:
  `parallax.core.internal.entity._model.model_of` in its corpus-model loader, and — in its
  second-frontend fixture — `parallax.core._execution._publication.read_projection`
  and two exact imports of `parallax.core.internal.entity._authored_resolver`.
  `parallax.conformance.foreign_lifecycle_source` binds `object_query_node` to drive the
  second frontend with a typed query's canonical export under its serving model;
  `parallax.conformance.workloads` binds the same name so a catalog entry can
  retain the typed query and compare its normalized node with a class-backed
  consumer before handing either to production read-query resolution. These
  reaches are **rebutted rather than exempted**: `model_of` and the export are accepted
  private seams of production's own composition root and Typed resolution — the
  export judges and spells a typed query through the resolver a read of it runs —
  and both are reached by naming the module that owns them. `model_of` exists precisely so a separately
  distributed frontend can read the accepted model out of a Domain Model
  (*Canonical descriptor input*), which is what the adapter is doing.
  `read_projection` is accepted for the same reason the second frontend needs
  it: a source that drives the production find executor takes the prepared
  selection's read projection — the accepted model, the layout catalog paired
  with it, and the graph construction derived over both — exactly as the source
  under test holds them, rather than reading any half separately or deriving a
  second catalog beside the selection's. A second managed value lifecycle merges and constructs for
  itself — that is what makes it second — but its node-indexed graph is neither:
  its Root View crosses `publish` as production's does, read against the same
  model-owned member layout Entity Graph Construction fills from, so the fixture
  hands a graph over the one way production hands one over and no rule is
  restated in a second place.
  The adapter engine's model-facts mechanism and the second-source fixture also
  import execution's private `resolve_read_query` operation so compile-only and
  alternate-source reads consume the same validated execution token as
  production. The second-source fixture then drives read delivery's eager
  `find` over that token and publishes the sealed `Page` it returns through
  Snapshot's own `publish_roots`, `GraphView`, and `require_publishable`, so the
  delivery and stored-data refusal it grades are production's. The scenario and
  snapshot lanes drive the production write planner through `build_write_planner`
  and judge every case write against the production write preparation through
  `build_write_preparation`;
  Wire submission and the snapshot lane check source pins through `validate_source_pin`,
  read from the execution modules that define them. The scenario lane runs each simulated transaction through
  an ordinary unit of work over the attempt's own lifetime implementation,
  `parallax.core._execution._transaction._lifetime.TxnAttemptLifetime`, rather
  than a second lifetime of its own. Wire submission reads each published Wire value's Read Evidence
  through `parallax.snapshot._publication._wire.read_evidence_of`, and the
  insertion authority a Wire insert's node carries through `wire_insertion_of`, the
  readers the Wire write verbs use, so the claims and keys it settles are the
  ones a real write settles against; both are implementation-private, so no
  exported name reaches them. Conformance support's simulated step execution
  lowers each step sequence a unit of work hands it without a database through
  execution's `stream_physical`, rather than
  reaching the `m-sql` write-step compiler. The case loader's `wire._json.authored_number` reach is the production YAML
  token-preservation seam. Compatibility inputs use canonical Wire literals, so
  case ingress needs no private token-inspection reach. Case ingress does reach
  `parallax.core.internal.document_codec._plan` for exactly `AuthoringPlan` and
  `AuthoringRefusal`: a stored-state row a case states is decoded through the
  codec's one authored-document traversal, the compiled plan Unit Work and Entity
  editing share, rather than through a second decoder, and the canonical
  `ScalarDefinition` the plan chooses a converter by is what identifies a declared
  axis end. The
  traversal stays out of `parallax.core.internal.document_codec`'s package interface, since
  no developer-facing surface needs it. The case lanes build instructions through the unit of work's implementation
  leaves under `parallax.core._execution._unit_work`, which the
  `parallax.core.internal.unit_work` facade deliberately does not export. Each remaining
  reach stays
  keyed by its exact importing module and imported names in the source inventory.
  Widening
  `parallax.core.internal.entity`'s shipped surface to serve a development-only consumer
  of a documented first-party seam would be the wrong repair.

  One further reach is the harness's own driver sessions:
  `parallax.conformance._postgres_control` imports
  `parallax.postgres._connection.initialize_connection`,
  `parallax.postgres._connection.PostgresConnection`, and
  `parallax.postgres._connection.DirectLease`.
  The harness opens sessions
  an application never would — the per-case schema reset, a peer holding its own
  transaction, a case's verbatim golden SQL, and the dedicated session an
  interleaved choreography may destroy — and every statement it runs on one must
  be decoded, classified and demarcated exactly as an application's own would be.
  The alternative is a second implementation of the codecs, the error
  translation and the transaction outcomes inside the harness, which would grade
  the adapter against a database nobody runs. What is deliberately NOT reached is
  the runtime: a session the harness may cancel, close, or tear down at the
  socket must be one nothing else can be handed, so the controlled adapter beside
  this reach is the harness's own and the shipped `PostgresAdapter` serves every
  other lane.

  The `m-descriptor` record graph is **not** in the set: corpus models
  reach the adapter through the public `domain_model_from_*` doors and are read
  through the accepted model's own vocabulary, so no `parallax.descriptor`
  private module is imported at all. Each reach is keyed by the module that
  makes it, so a second importer of an accepted name is a new decision here.
  `tests/unit/test_source_enforcement_topology.py` holds the exact set for this
  family, and for production's SQL, Entity, and execution-lifecycle reaches, as
  inventories that fail when they drift.
- **Child contracts.** Package-wide checks omit overlapping ancestor targets
  and ancestors of granted children. Indirect paths to forbidden dependencies
  remain checked. A zero-grant row also forbids its declared siblings. Other
  child targets are covered by their package unless isolated.
  An additional grant outside the parent package excepts the child's direct
  import of that scope or its submodules in the ancestor contract. Ignoring
  that first hop also excludes paths through it. Withdrawing the grant removes
  both generated patterns.
- **Filesystem ownership.** [check_scope_ownership.py](../tools/check_scope_ownership.py)
  requires each production Python file to have one most-specific owner and
  only declared ancestors, or an exact package-interface exemption. Exemptions
  must match the interfaces derived from the scope roots. In a package with a
  zero-grant child, every other module except the package interface must be
  covered by a declared child or have a first-party import. Sealed and isolated
  checks resolve relative imports and imported names that can name submodules.
- **Database seams.** `parallax.core.internal.dialect` is driver-free,
  `parallax.core.internal.db_port` owns the port and shared pooled runtime,
  and `parallax.core.internal.db_error` classifies errors. Application or test
  code selects `parallax.postgres` at composition. The isolated
  `parallax.aws.postgres` composer can also import the adapter under the
  optional extra. The port has no application dependency.

## 8. Deployable artifact topology

uv workspace under `languages/python/`; PEP 420 namespace `parallax.*` shared
by separately installable distributions (the dormant PyPI `parallax` SSH tool
would collide only if co-installed; documented, accepted). A release is tagged
`python-v<version>`, in the
[scheme every binding shares](../../../core/spec/language-spec-template.md#8-deployable-artifact-topology),
and [Releasing Parallax](../docs/releasing.md) owns its procedure.

| Artifact/package | Production or development-only | Included source scopes | External runtime dependencies | Depends on artifacts | Public exports/entry points |
|---|---|---|---|---|---|
| `parallax-core` (the common runtime) | production | all `parallax.core.*` scopes of §7 (behavioral modules, Entity/Object Query frontend, driver-free postgres dialect strategy) | `pydantic`, `pydantic-core` | (none) | `parallax.core`: the `Entity`/`TxTemporal`/`Bitemporal`/`ValueObject` bases, `Attr`, `Rel`, `attr`, `rel`, `index`, `desc`, `asc`, the thirteen column types — `Boolean`, `Int32`, `Int64`, `Float32`, `Float64`, `Numeric`, `String`, `Bytes`, `Date`, `Time`, `Timestamp`, `Uuid`, `Json` —, the key generations `ApplicationAssigned` and `KeySequence` with their union `PkGeneration`, the `Document` and `Columns` layouts, the cardinality, persistence, inheritance role and strategy values, `DomainModel`, `prepare_model()`, `ServingModel`, `ModelSelection`, the transaction configuration — `TxnOptions`, `ReadOnlyTxnOptions`, `RetryPolicy`, `AdaptiveBackoff`, `Principal` —, the credential declarations — `Password`, `CredentialSource`, and the declaration that the driver settles authentication itself —, `POSTGRES`, the lifecycle seams — `ExecutionLifecycleProvider`, `ExecutionLifecycleHandler`, `ExecutionLifecycleHandlerError`, `RootExecution`, `LoggingLifecycleProvider`, `FanoutLifecycleProvider`, `PoolMetricsObserver`, `PoolObservation` —, the pool-sample contract an observer annotates and matches — `PoolMetricsSource`, `PoolSample`, `PoolAvailable`, `PoolUnavailable`, `PoolDetached` —, `InvalidData` with the `StoredDataIssue` and `MISSING_STORED_VALUE` it reports, `MetamodelIssue`, `Category`, `PhysicalIndexName`, the refusal codes `QUERY_TARGET_NOT_IN_MODEL`, `PRINCIPAL_INVALID`, `PUBLICATION_BREAKING_CHANGE_REFUSED`, `LIFECYCLE_PROVIDER_FAILED` and `LIFECYCLE_REENTERED`, the Object Query authoring vocabulary — `ObjectQuery`, `IncludePath`, `Predicate`, `AllPredicate`, `SortKey` — `LATEST`, `VALID_TIME`, `TX_TIME`, `Pin`, `Edge`, `TemporalBound`, and the error classes an application catches, all rooted in `ParallaxError` — `UsageError` where the request contradicts Parallax's semantics, `InvalidValueError` where a stated value does not fit its declared member, `UnsupportedError` where a reasonable request is one this version of Parallax or the selected Dialect cannot serve, `EditError`, `MetamodelValidationError` for a rejected model, `BindingError` for a refused database binding, with the `BindingIssue` values it reports, `UnloadedRelationshipError`, `NoResultFound`, `TooManyResultsFound`, `InvalidDataError`, `ConflictError`, `WritePreconditionError`, `PublicationConflictError`, `DatabaseError`, `ConnectionAcquisitionError`, `DatabaseStartupError`, `CredentialResolutionError`, `TransactionRollbackError`, and `InternalError` ([ADR 0015](../docs/adr/0015-parallax-errors-share-one-root-and-carry-a-code.md)); `parallax.core.introspection`: `EntityMetadata`, `EntityProfile`, and the read-only metadata values they are stated in; `parallax.core.execution_lifecycle`: the portable event family — `ExecutionEvent`, its transitions, their outcomes, and the failure attributions and diagnostics they carry |
| `parallax-descriptor` (descriptor interchange) | production, optional | `parallax.descriptor` (`m-descriptor` plus its private Hub orchestration) | `pyyaml`, `jsonschema` | `parallax-core` | `parallax.descriptor`: `domain_model_from_document`, `domain_model_from_json`, `domain_model_from_yaml`, `export_document`, `export_json`, `export_yaml`, `diagnose_document`, `DescriptorError`, whose `code` names the failing ingestion phase, and `DescriptorViolation` |
| `parallax-evolution` (model evolution and schema deltas) | production, optional | `parallax.evolution.*` (`_domain_models`, `operations`, `internal.model_evolution`, `internal.schema_delta`) | (none beyond core) | `parallax-core` | `parallax.evolution`: `evolve`, `ABSENT`, `Absent`, `Evolution`, `UnilateralEvolution`, `CoordinatedEvolution`, `CoordinationRequirement`, `CoordinationReason`; `schema_delta`, `SchemaDelta`, `CreatedIndex`, `UnsupportedSchemaEvolutionError`, the `UnsupportedError` a Dialect that cannot render an operation raises, `UnsupportedSchemaOperation`, and `SchemaTarget`; `coordinated_migration`, `CoordinatedMigration`, `MigrationStatement`, `ManualStep`, and `ManualAction`; `parallax.evolution.operations`: the closed Evolution Operation (including `TableRelocated` and `SequenceRelocated`), field-delta, Behavioral Impact, and fact vocabularies an evolution's results carry |
| `parallax-snapshot` (snapshot lifecycle extension) | production | `parallax.snapshot` (with its `_publication` and `_inspection` children) | (none beyond core) | `parallax-core` | `parallax.snapshot`: `connect()`, `Database`, `ScopedDatabase`, `TxnContext`, `ReadOnlyTxnContext`, `Snapshot[T]`, `CheckedSnapshot[T]`, `SharingScope`, `WireEntity`, `WireValue`, `WireDatabaseView`, `WireTransactionView`, `WireQuery`, `WireChanges`, `WirePredicateTarget`, `is_view_loaded`, `view`, `pin_of`, and `edge_of` |
| `parallax-postgres` (Postgres database adapter) | production | `parallax.postgres.*` (concrete adapter composing the shared runtime: native pool, driver, failure classification, and scoped execution over psycopg) | `psycopg[binary]`, `psycopg-pool`, `pyyaml` | `parallax-core` | `parallax.postgres`: `PostgresAdapter`, `PostgresEndpoint`, `PostgresRole`, `PoolOptions`, `OnDemandOptions`, `isolation_spelling`, and the database binding values `PostgresBinding`, `PostgresLocation`, `PostgresTable`, `PostgresSequence` |
| `parallax-aws` (AWS credential providers) | production, optional | `parallax.aws` (the RDS IAM Credential Source), `parallax.aws.postgres` (its engine-specific slice, behind the `postgres` extra) | `botocore` (sole declarer); `psycopg` under the `postgres` extra | `parallax-core`; `parallax-postgres` under the `postgres` extra | `parallax.aws`: `RdsIamCredentials`; `parallax.aws.postgres`: `rds_endpoint` |
| `parallax-conformance` | development-only | `parallax.conformance.*` (CLI, case format, corpus loading, provider harness) | `pydantic`, `psycopg`, `pyyaml`, `testcontainers`, `jsonschema` | `parallax-core`, `parallax-descriptor`, `parallax-evolution`, `parallax-snapshot`, `parallax-postgres` | `parallax-conformance` console script (`describe` / `compile` / `run`) |

- **Error surface.** Every exception class a public module exports is one of the
  error classes the rows above name, all rooted in `ParallaxError`. A core-named
  error surfaces as one of them plus a `code`; facts beyond `ConflictError`'s
  `entity` and `key` and a kept class's own fields travel in the message
  ([ADR 0015](../docs/adr/0015-parallax-errors-share-one-root-and-carry-a-code.md)).
  `tests/api/test_public_api.py` enforces the surface. An application's decision
  is answerable from a class or a typed field; a code serves logs and people, so
  the core root publishes a code constant only where neither answers it.
  `InvalidValueError` is the `UsageError` a stated value that does not fit its
  declared member raises, on the Typed and Wire lanes and for reads and writes
  alike: the `neutral-literal-*` decoding refusals, `write-value-type-mismatch`,
  `write-required-attribute-missing`, `write-required-value-object-missing`, and
  `write-assignment-value-type-mismatch`, the assignment judgement's verdict on a
  value assigned beside the key, and the `query-expression-invalid` a Typed query
  operand its member's declared type does not admit raises. An undeclared member,
  a query path, a `None` query operand, and every other structural rule stay
  plain `UsageError`. A
  `UsageError(transaction-rollback-only)` is transient exactly when the failure
  that doomed the transaction, its `__cause__`, is a transient `ParallaxError`.
- **Direct dependencies.** Each distribution declares exactly the sibling
  and third-party distributions it imports, even when installed transitively.
  Imports confined to an extra are declared there. Source permissions remain
  independent of manifests.
- **Descriptor schema.** The wheel and sdist include a byte-for-byte copy
  of [the schema](../../../core/schemas/metamodel.schema.json), checked at
  build and read with `importlib.resources` without repository access.
- **Postgres driver.** Only the adapter brings the driver into a base production
  install. Its binary extra bundles libpq. The C build against system libpq
  is also supported. A pure Python driver raises `ImportError` naming the
  selected implementation at adapter import. Siblings using psycopg beside the
  adapter declare the plain driver.
- **Native adapter.** Platform wheels carry a private loader compiled for
  each accepted psycopg build. The sdist includes the Cython sources.
  The private loader ABI requires review for a new psycopg minor release.
  [Native source checks](../tools/check_native_sources.py) confine Cython
  to `parallax.postgres` under its owning scope and enforce the named
  diff-coverage exemption. Static analysis reads typed stubs.
- **Composition.** Applications and tests pass the selected adapter to
  `parallax.snapshot.connect`. There is no umbrella artifact.
- **Installation proof.** [Wheel](../tests/distribution/test_wheels.py) and
  [clean-install](../tests/distribution/test_clean_install.py) checks verify the
  table against installed distributions and imports. Core alone, optional
  descriptor, evolution, lifecycle and credential-provider installs, and
  lifecycle plus adapter with or without the provider extra must exclude
  unselected artifacts and their dependencies, including drivers, parsers,
  harnesses, benchmarks and containers. The descriptor check also exercises
  the packaged schema through JSON and YAML round trips.

## Development configuration

[TESTING.md](../TESTING.md) routes verification. Tool versions, quality thresholds,
package dependencies, and execution commands are owned by the workspace
configuration, package manifests, and root justfile. Quantitative contracts are
the structured files beside this document, including
[memory gates](memory-gates.yaml); their schemas and consumers define their form.
Open work is tracked in the [deferred ledger](../docs/deferred-ledger.md).
