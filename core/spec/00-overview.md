# Core Specification — Overview

The core defines portable ORM behavior. Bindings inherit that behavior and
record additional public language choices. Code owns types and signatures.

## How to read this spec

Find capability modules, their status, coverage and normative dependency
graph in [`modules.md`](modules.md). Each `m-<slug>.md` defines one behavioral
module. Implementations MAY group modules in source trees or artifacts
while preserving the graph and required deployable boundaries.
[`slices.md`](slices.md) defines the named compatibility claims.

## Normative vs. non-normative boundary (DQ3)

This spec separates **what an implementation must do** from **how it might do
it**. The distinction is load-bearing: it is what allows each language an
idiomatic developer experience while still guaranteeing parity.

**Normative** (an implementation MUST conform):

- **Observable behavior** — query results, the SQL emitted (per dialect, after
  normalization, except where a module says the order or count of a flush's
  statements is the implementation's), deep-fetch Database Call counts, temporal
  semantics, transaction / optimistic-lock rules.
- **Protocol seams** — the metamodel (introspection **and** serde, not owner
  facets), the Predicate algebra (**and** its serde), the canonical model-descriptor schema,
  and the database-dialect decision catalog, judged by the output each dialect's
  answers produce. The database port is a behavior contract each language spells
  in its own public port.
- **The module-dependency graph** — the *direction* of allowed dependencies
  between behavioral modules, enforced across language source scopes regardless
  of artifact count.
- **The production artifact topology** — the required common-runtime,
  lifecycle-extension, and concrete-database-adapter seams described in
  [`modules.md`](modules.md).

**Non-normative** (guidance only; a language MAY diverge):

- Internal class and source-module decomposition within the required enforcement
  and deployable boundaries. A "portal", a "manager", or any specific class need
  not exist.
- The developer-facing API surface, configuration ergonomics, and whether the
  implementation uses codegen, dynamic proxies, or metaprogramming.
- The suggested reference architecture mirroring Reladomo's decomposition.

### Representation spelling

The boundary above applies to the **spelling of a value**, not only to the
behavior it describes. A representation this spec authors — a corpus token, a
schema enum member, a canonical name, a descriptor or wire field — is normative
and MUST be reproduced verbatim wherever an implementation emits it. An
implementation MUST NOT rename, recase, or alias a core-authored representation,
and MUST NOT derive one by transforming a runtime value of its own.

A classification that exists only inside one implementation's runtime is
non-normative, and that language SHOULD spell it the way its own conventions
spell such a value. Where a runtime classification and a core-authored
representation describe the same distinction, the implementation translates
between them explicitly at the point that already projects to the core form. A
generic casing converter is not such a point: it makes every runtime spelling
load-bearing for a contract it does not state.

Opaque values a specification copies rather than authors — a database's native
error code, a driver's own text — are neither. They pass through unchanged
because reinterpreting them would lose information, not because this spec fixed
their spelling.

## Requirement levels (RFC 2119)

The key words **MUST**, **MUST NOT**, **REQUIRED**, **SHALL**, **SHALL NOT**,
**SHOULD**, **SHOULD NOT**, **RECOMMENDED**, **MAY**, and **OPTIONAL** in this
specification are to be interpreted as described in
[RFC 2119](https://www.rfc-editor.org/rfc/rfc2119) and
[RFC 8174](https://www.rfc-editor.org/rfc/rfc8174) — that is, the key words have
their RFC meaning **only** when in ALL CAPS. The same words in lower case carry
their ordinary English meaning and impose no requirement.

## How to read a compatibility case

Each [case](../compatibility/cases/) is a YAML document. Its `shape`
determines the action and oracles. For instance, a [flat read](../compatibility/cases/m-predicate-002-eq.yaml)
states golden SQL, expected rows and an independent reference query.
[`m-case-format`](m-case-format.md) owns the assertions, their applicability
and the division between the harness and the API Conformance Suite.

Concrete language implementations prove themselves through the
[`m-conformance-adapter.md`](m-conformance-adapter.md) seam: a
small `describe` / `compile` / `run` interface that accepts corpus
files and emits JSON validated by
[`../schemas/conformance-adapter.schema.json`](../schemas/conformance-adapter.schema.json).
Database support is tested in three reusable layers — pure dialect contract,
real-adapter smoke, and `m-case-format` provider/matrix profiles — recorded in
[`database-provider-test-contract.md`](database-provider-test-contract.md). That
document is placement guidance for implementation test suites; it does not
change the case format or the conformance-adapter wire contract. How every
implementation lays out its test root, classifies each test, and exposes its
verification commands is the normative contract in
[`language-testing.md`](language-testing.md).

The harness checks consistency against fixture data. SQL quality still
requires human review.

The reference harness's internals are non-normative and
MUST NOT be used as design input for a language implementation; the binding
inputs are the spec modules, `core/schemas/`, the compatibility corpus, and the
conformance-adapter contract.
