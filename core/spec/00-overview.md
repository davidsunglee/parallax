# Core Specification — Overview

The core defines portable ORM behavior. Bindings inherit that behavior and
record additional public language choices. Code owns types and signatures.

## How to read this spec

Find capability modules, their status, coverage and normative dependency
graph in [`modules.md`](modules.md). Each `m-<slug>.md` defines one behavioral
module. Implementations MAY group modules in source trees or artifacts
while preserving the graph and required deployable boundaries.
[`slices.md`](slices.md) defines the named compatibility claims.

## Normative vs. non-normative boundary

Implementations MUST conform to the following contracts.

- Observable behavior includes query results, normalized dialect SQL,
  deep-fetch Database Call counts, temporal semantics, transactions and
  optimistic locks. Preserve explicit discretion over the order or number
  of flush statements.
- Protocols cover metamodel introspection and serialization (excluding
  owner facets), Predicate algebra and serialization, the canonical
  descriptor schema, dialect outputs and database port behavior.
- [Dependency directions and production artifact boundaries](modules.md)
  apply regardless of artifact count.

Within those boundaries, languages MAY choose their public API, configuration,
internal decomposition, code generation and metaprogramming techniques.
The reference architecture is illustrative.

### Representation spelling

Implementations MUST emit corpus tokens, schema enums, canonical names,
descriptor fields and Wire fields verbatim. They MUST NOT rename, recase
or alias them, or derive them by transforming runtime spellings.

Runtime-only classifications SHOULD follow language conventions. Translate
explicitly at the projection boundary. Pass through opaque values such
as native database error codes and driver text unchanged.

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
