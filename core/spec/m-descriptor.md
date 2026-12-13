# m-descriptor — Domain Model & Metamodel

A [model descriptor](../schemas/metamodel.schema.json) serializes a domain.
Adapters normalize valid documents to the Unresolved Metamodel
(`m-metamodel`) and export accepted Metamodels in canonical form.

## Naming conventions

- Element-type and property **names** are `camelCase`.
- Neutral data-type **names** are lowercase (e.g. `int64`, `string`,
  `numeric(p,s)`).
- Enumerated string **values** are `kebab-case`, lowercase (e.g.
  `read-only`, `table-per-hierarchy`).
- Booleans are `true` / `false`.

An Attribute name or Value Object occurrence name is a schema-valid canonical
member identifier: it begins with a lowercase ASCII letter and continues with
ASCII lowercase letters, uppercase letters, digits, or underscores. The
portable default for an entity-level member's physical column is the following
operation over those code points:

```text
defaultColumn(name)
  = replace each ASCII uppercase letter C with "_" + lowercase(C)
    and preserve every other code point unchanged

effectiveColumn(name, suppliedColumn)
  = suppliedColumn when present
  = defaultColumn(name) otherwise
```

The operation does not group uppercase runs or infer acronym boundaries. Its
authoritative vectors are:

| Canonical member name | `defaultColumn(name)` |
|---|---|
| `id` | `id` |
| `personId` | `person_id` |
| `taxID` | `tax_i_d` |
| `line2Item` | `line2_item` |
| `already_snake` | `already_snake` |
| `legacy_ID` | `legacy__i_d` |

Use an explicit Column to map `taxID` to `tax_id` or retain `personId` verbatim.

## Type spellings

The adapter maps each spelling to a structured `NeutralType` (`m-core`).
Entity and Value Object Attributes accept only `$defs/scalarType`, which
excludes the derived storage type `json`. Behavioral modules consume the
structured type and never parse these spellings.

| `NeutralType` variant (`m-core`) | `type` spelling |
|---|---|
| `Boolean` | `boolean` |
| `Int32` | `int32` |
| `Int64` | `int64` |
| `Float32` | `float32` |
| `Float64` | `float64` |
| `Numeric(precision, scale)` | `numeric(<precision>,<scale>)` |
| `String` | `string` |
| `Bytes` | `bytes` |
| `Date` | `date` |
| `Time` | `time` |
| `Timestamp` | `timestamp` |
| `Uuid` | `uuid` |
| `Json` | `json` |

Only `numeric` takes parameters. Both are REQUIRED, without whitespace,
signs or leading zeros, and MUST satisfy `precision >= 1` and
`0 <= scale <= precision`. The schema accepts digit strings. Phase 3
rejects noncanonical or out-of-bounds parameters. In-bounds spellings
round-trip through `Numeric(precision, scale)`.

Descriptors carry no `NeutralValue` or per-attribute `timezoneConversion`.
`m-core` governs UTC normalization.

## One or many entities per descriptor

Implementations MUST accept either a top-level `entity` or an `entities`
array, never both. A single Entity is equivalent to a one-element array.

## `entity` — the unit of mapping

| Property | Values / meaning |
|---|---|
| `name` | entity (domain class) name (REQUIRED) |
| `namespace` | logical namespace (language-neutral; replaces Java-style "package") |
| `table` | physical table name (**conditionally** required — see below) |
| `persistence` | `read-write` (default for standalone/root) \| `read-only`; descendants omit and inherit |
| `layout` | the root-owned Storage Layout: omitted for conventional Columns storage, or `{document: {column: <name>}}` for Relational Document Layout; descendants omit and inherit |
| `temporality` | the root-owned Temporality Profile: `nontemporal` (default) \| `transaction-time` \| `bitemporal`; descendants omit and inherit |
| children | `attributes` (**conditionally** required, non-empty); `relationships`, `indices`, `valueObjects`, `inheritance` (optional) |

A frontend supplying a conventional Structured Column name resolves it
before export. The descriptor requires that name for Document layout.
Columns layout has no explicit spelling. Document Paths are derived.

Descendants MUST omit `layout` even when repeating the root's value.
Formation reports `inheritance-layout-not-root-owned` after schema validation.

A document-resident Attribute or top-level Value Object may restate
`defaultColumn(name)`. A different `column` passes schema validation but fails
formation as `storage-layout-document-member-column-override`
([`m-storage-layout`](m-storage-layout.md)).

`persistence` describes whether Parallax accepts persistence writes. It does
not describe object mutability, security access, transaction demarcation, or a
temporal dimension. The spellings `mutability`, `transactional`, and a default
of `read-only` are invalid.

### Conditional `table` / `attributes` requirements (inheritance)

A standalone Entity requires `table` and a nonempty `attributes` array.
Within a family, declare `table` on each mapping owner and nowhere else
(the TPH root or each TPCS concrete subtype). Abstract positions own no
rows. A family member declares only its own Attributes and may omit
`attributes` when it introduces none.

Every Entity MUST have exactly one primary key, possibly inherited.
Structural inspection MAY expose the absence of a descendant's local
profile. All other consumers MUST use the root's effective temporal
classification. A separate `temporal` property is invalid.

## `attribute` — a typed, mapped scalar field

| Property | Values / meaning |
|---|---|
| `name` | attribute name (REQUIRED) |
| `type` | neutral **scalar** type spelling (REQUIRED; see "Type spellings" — every spelling except `json`); `numeric(p,s)` carries precision/scale |
| `column` | override for direct Columns only, default `defaultColumn(name)` |
| `primaryKey` | bool, default `false` |
| `nullable` | bool, default `false` |
| `maxLength` | for `string` (⇒ `varchar(n)`) |
| `readOnly` | bool, default `false` — immutable after insert |
| `optimisticLocking` | bool, default `false` — marks the version attribute (`m-concurrency`) |
| `pkGeneration` | optional `application-assigned` \| key-sequence object; legal only when `primaryKey: true`, omission on a primary key means application-assigned |
| `multiplicity` | `one` (default) \| `many` — `many` declares a scalar collection whose elements are `type` (`m-metamodel`); it admits no `nullable: true`, `primaryKey: true`, `maxLength`, `optimisticLocking: true`, or `pkGeneration` |

A [key sequence](../compatibility/models/pk-key-sequence.yaml) requires
`name`. Populate omitted `batchSize`, `initialValue` and `incrementSize`
from the schema defaults ([`m-pk-gen`](m-pk-gen.md)). The spellings
`pkGenerator`, `none` and `sequenceName` are invalid.

An UPDATE MUST NOT assign a `readOnly` Attribute. An Entity may declare
at most one explicit version, an integer marked `optimisticLocking`.
Only a family root may declare it within a family. A temporal Entity
uses its Transaction-Time start instead and forbids an explicit version.
[`m-concurrency`](m-concurrency.md) governs version advancement on every
update and when to gate on the version.

## `relationship` — a navigable association

A relationship is exactly one branch of a closed defining/reverse union. One
defining declaration owns the association facts; an optional reverse
declaration names it without repeating those facts.

The defining form is:

| Property | Values / meaning |
|---|---|
| `name` | local relationship name (REQUIRED) |
| `cardinality` | `one-to-one` \| `many-to-one` \| `one-to-many` (REQUIRED) |
| `join` | `{ source: <local attribute>, target: { entity: <entity reference>, attribute: <target-local attribute> } }` (REQUIRED) |
| `dependent` | bool, default `false` — target is owned by the source; relationship metadata that model evolution compares |
| `orderBy` | optional target-attribute ordering for a to-many direction; each item is `{ attribute, direction?, nulls? }` |

The reverse form is:

| Property | Values / meaning |
|---|---|
| `name` | local relationship name (REQUIRED) |
| `reverseOf` | `<entity-reference>.<relationship-name>` (REQUIRED) |
| `orderBy` | optional target-attribute ordering for this direction |

The forms are exclusive. A reverse declaration MUST NOT repeat `cardinality`,
`join`, `dependent`, or a separate target. A defining declaration MUST NOT
carry `reverseOf`. The retired `relatedEntity`, `reverseName`, and `foreignKey`
properties are invalid. Direct many-to-many is invalid; use an explicit
association Entity.

For `join.target.entity`, `inheritance.parent` and the Entity part of
`reverseOf`, resolve bare names in the declaring Entity's namespace
and qualified names exactly. Split `reverseOf` at its final dot.
Export the resolved Entity Identity with its namespace whenever present,
even for a reference within that namespace. A namespaced Entity cannot
reference an ownerless one (`m-metamodel`).

`join.source` is local to the declaring Entity. `join.target.attribute` and
each `orderBy.attribute` are local to the target Entity. Omitted ordering
direction normalizes to `asc` and omitted `orderBy.nulls` to `last` — the
canonical Null Placement in either direction (`m-relationship`); ordering is
valid only for a direction whose target multiplicity is Many. Both SQL
correlation and deep-fetch keys derive from the resolved structured join.
Behavioral consumers never parse descriptor strings or infer a foreign key.

## `valueObject` — an embedded composite

A top-level Value Object occurrence has this exact authoring shape:

| Property | Values / meaning |
|---|---|
| `name` | local occurrence name (REQUIRED) |
| `column` | override under `Columns` layout only, default `defaultColumn(name)` |
| `multiplicity` | `one` (default) \| `many` |
| `nullable` | bool, default `false`; valid only with `one` |
| `attributes` | ordered typed scalar members |
| `valueObjects` | ordered nested Value Object occurrences |

A nested occurrence has the same shape except that it MUST NOT carry `column`.
All descendants live in the top-level occurrence's document. There is no
`mapping` discriminator. `m-storage-layout` determines whether the occurrence
has its own Column or shares one with the Entity's other document members.

Every occurrence is nonempty across `attributes` and `valueObjects`. A `many`
occurrence is a non-null ordered collection that may be empty. A `one`
occurrence is one composite and may be nullable. Inner scalar attributes carry
only `name`, `type`, optional `nullable`, and optional `multiplicity` (`one` by
default; `many` declares a non-null scalar collection and admits no
`nullable: true`); they have no column, generation, locking, or Entity identity
facts. Full recursive semantics belong to `m-value-object`.

## `index` — a (possibly unique) index

| Property | Values / meaning |
|---|---|
| `name` | index name, a member identifier (REQUIRED) |
| `attributes` | ordered attribute-name list (REQUIRED, non-empty) |
| `unique` | bool, default `false` |

Indices are metadata: they declare the storage indices an implementation
**SHOULD** create and the **unique** keys a storage consumer may exploit. An
authored index is a secondary index — a genuine business key or a lookup path.
The primary-key index is not authored. A component naming an As-Of Axis
endpoint the Entity's `temporality` derives resolves to that endpoint, which
Model Formation refuses (`metamodel-index-temporal-attribute`, `m-metamodel`).

Storage Layout appends the temporal ends to the authored components
([Physical indices](m-storage-layout.md#physical-indices)). A unique
index rejects equality across **all** stored components, with nulls
distinct. Different ends can admit overlapping intervals, so uniqueness
does not imply a single match at a finite instant on either axis.

### The derived primary-key index

Every Entity that declares a primary key derives one unique index, placed before
its authored indices. Its components are that Entity's own primary-key
Attributes in declaration order, followed by each declared axis's **end**
Attribute, the Transaction-Time end first (`m-storage-layout` *Physical primary
key*). Its name is a stem — the Entity's `table` when it declares one, and
otherwise its `name` — with its first character lowercased and then folded by
`defaultColumn`, suffixed `_pk`: a table `products` derives `products_pk`, a
table `OrderLines` derives `order_lines_pk`, and a tableless
`table-per-concrete-subtype` root named `Rate` derives `rate_pk`.

Derive locally on the key's declaring Entity. Indices are never inherited.
Storage Layout maps the derived index onto every Table carrying the key,
including concrete tables under a tableless TPCS root.

An authored index with the derived name fails formation even when its
components match (`metamodel-index-identity-duplicate`). An Entity with
no local key reserves no name. Export omits the derived index.

## `temporality` — the temporal profile

`temporality` is the only temporal fact a descriptor spells. It names the
Entity family's profile from a closed vocabulary, and every As-Of Axis, both
endpoint Attributes of each axis, and their physical columns are derived from
it:

| Profile | Derived As-Of Axes |
|---|---|
| `nontemporal` (default) | none |
| `transaction-time` | `transaction-time` |
| `bitemporal` | `valid-time`, then `transaction-time` |

Each axis is a fixed half-open interval `[start, end)`. Authors cannot
configure axes, endpoints, bounds or defaults. Valid-Time-Only and
`asOfAxes` are invalid. Query defaults belong to `m-temporal-read`.

The Attribute and physical-column mappings each profile derives are normative:

| Dimension | Start Attribute / column | End Attribute / column |
|---|---|---|
| `valid-time` | `validStart` / `from_z` | `validEnd` / `thru_z` |
| `transaction-time` | `txStart` / `in_z` | `txEnd` / `out_z` |

Endpoints are non-null Timestamps with fixed Columns. A declaration
naming an endpoint the profile derives fails in phase 3
(`temporal-attribute-declared`). The derived Attributes follow authored
ones, Valid Time first. The [primary-key index](#the-derived-primary-key-index)
uses the ends in Transaction-Time-first order.

Descendants MUST omit `temporality`, even when repeating the root's
profile. Formation reports `inheritance-temporality-not-root-owned`.

## Metamodel serde (protocol seam)

For every accepted document `d`, `canonicalize(d) = export(import(d))`.
Canonicalization is idempotent. Explicit defaults import to the same
model as omitted defaults. Export depends only on the accepted Metamodel.
A canonical input round-trips structurally, disregarding comments and
formatting. In particular, canonical export MUST match each corpus model
structurally. See [Canonical export](#canonical-export) for JSON and YAML
byte determinism.

### Canonical form: the omission set

Omit exactly these properties on canonical export.

| Omitted property | When |
|---|---|
| `column` | equal to `defaultColumn(name)` (an Attribute or a top-level Value Object occurrence) |
| `persistence` | on a standalone Entity or family root whose normalized mode is Read Write (a descendant never spells `persistence` at all) |
| `layout` | the normalized Storage Layout is Columns (a descendant never spells `layout` at all) |
| `temporality` | the normalized profile is `nontemporal` (a descendant never spells `temporality` at all) |
| an Attribute a `temporality` profile derives | always — both endpoints of every derived axis are re-derived on import |
| the derived primary-key `index` | always — it is derived from the declared key and the profile's axes |
| `pkGeneration` | on a `primaryKey: true` Attribute whose normalized generation is Application Assigned |
| key-sequence `batchSize` / `initialValue` / `incrementSize` | equal to the semantic defaults (`100` / `1` / `1`) |
| `primaryKey`, `nullable`, `readOnly`, `optimisticLocking`, `dependent`, `unique` | equal to the schema-declared default `false` |
| `multiplicity` | equal to the default `one` |
| an `orderBy` entry's `direction` | equal to the default `asc` |
| an `orderBy` entry's `nulls` | equal to the default `last` |

A one-Entity model's canonical spelling is the single-`entity` form;
`entities` is canonical exactly for a multi-Entity model.

## Descriptor ingestion

Descriptor ingestion is a fixed three-phase contract. Each phase either passes
the document forward or fails with that phase's Descriptor Error; no phase
reports another phase's failures, no failing phase produces an Unresolved
Metamodel, and only a document every phase accepts becomes an Unresolved
Metamodel for semantic formation.

| Phase | Judged against | Failure code |
|---|---|---|
| 1 — syntax | the format's grammar (JSON or YAML text) | `descriptor-invalid-syntax` |
| 2 — schema | [`metamodel.schema.json`](../schemas/metamodel.schema.json) (JSON Schema Draft 2020-12) | `descriptor-schema-invalid` |
| 3 — value | normalization, type spellings and derived endpoint names | `descriptor-value-invalid` |

Model Formation is beyond ingestion: every failure past the Unresolved seam
is a representation-independent `MetamodelValidationError`
(`m-model-formation`), never a Descriptor Error.

A Descriptor Error reports its phase's code and that phase's facts:

```text
syntax   code = "descriptor-invalid-syntax"
         format: json | yaml
         line, column: one-based source coordinates | absent
         cause: the parser failure, preserved
schema   code = "descriptor-schema-invalid"
         violations: nonempty immutable canonically ordered
                     sequence<Descriptor Violation>
value    code = "descriptor-value-invalid"
         violations: nonempty immutable canonically ordered
                     sequence<Descriptor Violation>

Descriptor Violation(path, rule, message)
```

**Phase 1 — syntax.** Preserve the parser failure object with native
exception chaining where the host permits. A conforming adapter MAY
omit parser-dependent coordinates.

**Phase 2 — schema.** The decoded document is validated against the complete
canonical schema. A conforming adapter evaluates the whole document rather
than stopping at the first failure and fails once with
`descriptor-schema-invalid`, reporting every violation. A schema-phase
Descriptor Violation is exactly:

- `path` — the document path from the document root to the value the failed
  keyword applied to: a sequence of object member names and array indices. The
  document root is the empty path.
- `rule` — the failing JSON-Schema keyword (`required`, `enum`, `pattern`,
  `additionalProperties`, `oneOf`, …). The schema is the sole rule vocabulary;
  no second spec-owned rule name set exists.
- `message` — explanatory text, excluded from equality and ordering.

Branching keywords collapse: a failed `oneOf`, `anyOf`, or `not` is exactly
one violation at the location the keyword applies to, with that keyword as its
`rule`. Per-branch sub-failures are not reported — raw per-branch output is
validator-dependent, and the branch set is the schema's concern, not the
document's. Every other applicator (`allOf`, `if`/`then`/`else`, `properties`,
`items`, `prefixItems`, `$ref`) is transparent: its component failures report
at their own document locations under their own failing keywords.

Violation equality is `(path, rule)`, and the violation sequence is
duplicate-free: violations equal under `(path, rule)` are one violation (e.g.
several required members missing from one object are one `required` violation
there). Canonical ordering is `(path, rule)`:

- a strict path prefix orders before its extensions;
- paths differing at a segment order by the first differing segment — member
  names compare by codepoint, array indices numerically. The two differing
  segments always address the same document node, so they are always the same
  kind;
- equal paths order by `rule`, codepoint order.

Frontend, validator, and emission order never participate. The schema's
one-or-many-entities requirement makes an empty document a phase-2 failure:
Model Formation never receives an empty Unresolved Metamodel from this
adapter. Every failing phase is pinned by the canonical descriptor-error
fixtures below.

**Phase 3 — value.** Normalize schema-valid documents to the Unresolved
Metamodel. Resolve omitted Columns and Sequence defaults. Derive temporal
endpoints and axes from a standalone or root profile and derive the
primary-key index on the key's declaring Entity. Preserve the presence
of a descendant's profile for formation to reject, without deriving
local axes or endpoints from it.

Report all representation errors together as `descriptor-value-invalid`.
Use the schema phase's path and message conventions with these rule names.

| Rule | Meaning |
|---|---|
| `type-spelling-invalid` | a `type` spelling whose parameters break the `m-core` bounds or carry non-canonical digits — e.g. `numeric(0,9)`, `numeric(2,5)`, `numeric(09,2)` |
| `temporal-attribute-declared` | an authored `attribute` bearing the canonical name of an endpoint its Entity's `temporality` derives |

Report `temporal-attribute-declared` once per offending Attribute at its
`name` path, even when the author also specified a Column.

The vocabulary grows only with a rejection named in this specification. A
conforming adapter evaluates the whole document, and violation equality,
deduplication, and canonical ordering are the schema phase's `(path, rule)`
rules unchanged. Beyond the Unresolved seam, failures are
representation-independent `MetamodelIssue` / `MetamodelValidationError`
values: a descriptor document path never appears in a `MetamodelIssue` or
`ModelLocation`. A frontend MAY map semantic locations back to source
coordinates separately.

### Descriptor-error fixtures

The reference harness asserts both failing phases against the canonical
invalid-descriptor fixtures under `core/compatibility/descriptor-errors/`.
A fixture pairs one raw document with one expectation sidecar by stem; each
stem has exactly one document, judged by its own format's parser:

```text
<stem>.json | <stem>.yaml   the raw invalid document
<stem>.expected.yaml        the expectation sidecar
```

A sidecar is a mapping carrying exactly the keys its phase admits — no
others:

| Key | Requirement |
|---|---|
| `phase` | the closed phase vocabulary: `syntax`, `schema`, or `value` |
| `code` | the phase's code: `descriptor-invalid-syntax` for `syntax`, `descriptor-schema-invalid` for `schema`, `descriptor-value-invalid` for `value` |
| `violations` | required for `schema` and `value` sidecars; absent for `syntax` sidecars |

`violations` is the nonempty, duplicate-free expected violation list in the
canonical `(path, rule)` order defined above. Each entry carries exactly
`path` — the sequence of object member names and array indices from the
document root, empty for the root itself — and `rule` — the failing
JSON-Schema keyword for a `schema` sidecar, the named value rule for a
`value` sidecar. `message` is explanatory text excluded from violation
identity, so sidecars never carry it.

## Canonical export

Export an accepted Metamodel without validation or mutation. Return the
complete result or fail without partial output. Repeated document exports
are structurally equal. Repeated exports in the same format (JSON or YAML)
are byte-identical.
An unexpected conversion or serialization defect fails with an export defect
that reports:

```text
code = "descriptor-export-failed"
target: document | json | yaml
cause: the original defect, preserved
```

Export failure is an adapter defect. Never translate it to an ingestion
Descriptor Error. The harness checks deterministic exports for every
corpus model.
