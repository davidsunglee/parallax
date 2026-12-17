# m-core — Core Conventions

Core owns neutral types, managed values, input coercion and temporal
conventions. [Wire](m-wire.md) owns serialized literals and parser provenance.

## JSON container ownership

- `detachJsonContainer(value)` recursively copies mappings and sequences
  into plain objects and arrays, sharing no containers. Preserve scalar
  values and spellings without consulting model shape or path.
- `retainDocumentValue(value)` preserves iteration order and returns
  recursively immutable objects and arrays. Reuse already owned subtrees.
  A read-only wrapper over mutable external storage does not suffice.
  Trusted producers MAY transfer private object storage once every
  descendant is safe and no mutable alias survives. Expose no public
  trust flag or backing storage.

The document codec judges shape, leaf validity and encoding independently
of ownership. A read may consume transferred containers directly unless
a longer-lived owner requires immutable retention.

## Provider-neutral documents

A `DocumentValue` is any value in the JSON data model, including a bare JSON
null. It is a portable tree of object, array, string, number, boolean, and null
values, never rendered JSON text, a driver object, or a provider-native document
handle. Object and array nodes may be freshly parsed mutable containers or the
implementation's recognized recursively immutable owned carriers; arbitrary
mapping and sequence implementations do not enter this closed algebra merely by
presenting a read-only interface. This carrier space is deliberately wider than the conforming `Json`
`NeutralValue` below: reads must preserve invalid stored JSON kinds so the
document codec can classify them instead of losing them at the database seam.

A structured-document result cell crosses that seam as this closed value:

```text
DocumentRead =
    NoDocument
  | StructuredDocument(document: DocumentValue | JSON text)
```

SQL NULL and a cell whose whole value is JSON null both read as `NoDocument`,
so a driver may return one null for both. A binding may spell `NoDocument` as
its language's null. Preserve every other stored kind in `StructuredDocument`,
either parsed as a `DocumentValue` or as the cell's JSON text, as the binding
chooses. Only `m-document-codec` reads that text. Mark document binds
explicitly (`m-db-port`). These transport values fall outside the
`NeutralValue` no-wrapper rule.

## The `NeutralType` algebra

`NeutralType` is the closed structured type algebra every typed model fact
uses. Metadata (`m-metamodel` attribute and Value Object Attribute types),
predicate literals and assignments (`m-predicate`), and neutral rows all reuse
these variants; no module defines a parallel type vocabulary.

```text
NeutralType =
    Boolean | Int32 | Int64 | Float32 | Float64
  | Numeric(precision: int, scale: int)   # both REQUIRED
  | String | Bytes | Date | Time | Timestamp | Uuid | Json
```

Both `Numeric` parameters are REQUIRED integers with no defaults.
Construction requires `precision >= 1` and `0 <= scale <= precision`.

Descriptor type spellings belong to `m-descriptor` alone (`m-descriptor`
"Type spellings"): a structured `NeutralType` value carries no spelling, and
no behavioral module parses a type string.

An implementation **MUST** support the full variant set and **MUST** map each
variant to an equivalent concrete column type through the dialect seam
(`m-dialect`). The column mapping below is informative dialect prose
(Postgres shown), not part of the algebra:

| Variant | Description | Postgres type | Notes |
|---|---|---|---|
| `Boolean` | true / false | `boolean` | |
| `Int32` | 32-bit signed integer | `integer` | |
| `Int64` | 64-bit signed integer | `bigint` | |
| `Float32` | 32-bit IEEE-754 | `real` | |
| `Float64` | 64-bit IEEE-754 | `double precision` | |
| `Numeric(precision, scale)` | exact fixed-point | `numeric(p,s)` | money / exact math |
| `String` | variable-length text | `text` / `varchar(n)` | optional `maxLength` ⇒ `varchar(n)`; UTF-8 |
| `Bytes` | binary blob | `bytea` | |
| `Date` | calendar date, no time | `date` | timezone-naive (wall-clock) |
| `Time` | time of day, no date | `time` | timezone-naive (wall-clock) |
| `Timestamp` | absolute instant | `timestamptz` | UTC-normalized, microsecond precision (see below) |
| `Uuid` | 128-bit UUID | `uuid` | in core (Postgres-native) |
| `Json` | structured document | `jsonb` | derived for storage, never declared on a member |

## Managed values and logical value spaces

A **managed value** is a host-language carrier belonging to the declared
`NeutralType`'s logical value space. `NeutralValue` is the language-neutral name
for that value; `ManagedValue` is the implementation vocabulary for its carrier.
Neither is a tagged wrapper. Every position carrying one is already typed by its
declaration, so a stored tag could carry no additional information. Runtime
membership against the accompanying `NeutralType` remains authoritative because
a host-language union alone cannot express integer width, float width, Numeric
precision/scale, top-level `Json` null exclusion, or temporal bounds.

How a managed value is written, and which serialized literals decode to one,
belongs exclusively to `m-wire`. A behavioral algorithm MUST NOT infer a neutral
type from a carrier or implement a parallel string/number conversion table.

| `NeutralType` | Logical value space | Equality / normalization laws |
|---|---|---|
| `Boolean` | the two truth values | — |
| `Int32` / `Int64` | signed integers in the 32-/64-bit two's-complement range | numeric equality |
| `Float32` / `Float64` | **finite** IEEE-754 binary32 / binary64 values — NaNs and the infinities are not members (see below) | IEEE numeric equality on finite values; the two IEEE zeros are one logical value: `-0.0` normalizes to `+0.0` at the framework boundary, so the sign of a zero carries no information |
| `Numeric(precision, scale)` | exact decimal values `unscaled × 10^-scale` with at most `precision` total digits | exact numeric equality at the declared scale; no rounding and no floating-point intermediate |
| `String` | Unicode text (UTF-8 encodable) | codepoint equality; no Unicode normalization is applied |
| `Bytes` | finite octet sequences | byte equality |
| `Date` | timezone-naive proleptic-Gregorian calendar dates | wall-clock; no timezone normalization (see below) |
| `Time` | timezone-naive wall-clock times of day at microsecond precision | wall-clock; no timezone normalization (see below) |
| `Timestamp` | absolute UTC instants at microsecond precision, within the range its canonical spelling carries (see below) | values normalize to UTC at the framework boundary; non-zero sub-microsecond precision and an out-of-range instant are rejected (see below) |
| `Uuid` | 128-bit UUID values | equality on the 128-bit value; text case carries no information |
| `Json` | structured content: any value of the JSON data model (boolean, number, string, array, object) except a bare top-level `null`; JSON `null` may appear only *inside* a value, as an array element or object member | structural equality |

`Json` is the only structured variant. A composite is modeled as a typed
Value Object, never as a tagged scalar or a free-form document.

The float value spaces are deliberately finite. NaN admits no total equality
law and the non-finite values have no portable serialized encoding
(the carrying serde seams encode a float value as a JSON number), so no
`NeutralValue`-carrying position — a literal, an assignment, a row
cell — can hold one. What a dialect column may physically store is the dialect
seam's concern, outside the neutral contract.

Null is not a member of any value space — `Json` included: JSON `null` is
ordinary structured content *inside* a `Json` value, never a value of the
space itself. A position admits null only through its own contract (a
`nullable` member), so a null at
such a position always denotes that contractual null rather than a value drawn
from any value space, and null equals only itself.

## Managed membership and developer-input coercion

`matchesNeutralType(value, declaredType)` asks one question: whether an existing
managed carrier belongs to the declared logical value space. It is total and
non-throwing. It performs no coercion, parsing, serialized-literal decoding, or
canonicalization. In particular, Float32 membership requires the host float to
be exactly the widened carrier of one finite IEEE-754 binary32 value; a wider
fractional carrier that would round to binary32 is not already a member.

`coerceNeutralInput(value, declaredType)` is the developer-facing runtime input
policy. It is total and non-throwing: it returns a managed value when the policy
admits the input and otherwise returns the original non-member for the caller's
own error adapter to reject. The policy is deliberately narrower than Wire
decoding:

- exact managed carriers are retained, with valid offset-aware timestamps
  normalized to UTC and float negative zero normalized to positive zero;
- an integer may widen to Numeric exactly;
- an integer may widen to Float32 or Float64 only when the target width carries
  it losslessly;
- a host float is projected immediately to the declared float width, rejecting
  overflow and non-finite values, and Float32 returns the widened host carrier of
  the actual binary32 result;
- a canonical UUID string may widen to a UUID carrier where a language's
  developer surface documents that convenience; and
- serialized spellings such as timestamp strings, byte hex, Numeric strings,
  and arbitrary Wire number alternatives are not developer-input coercions.

Which number a host float denotes, when the host language's float type is wider
than the declared float width, is decided by each language binding.

Developer adapters apply coercion and then managed membership before storage,
SQL lowering, or canonical encoding. Failures stay in the owning developer
surface's vocabulary. They never become `neutral-literal-*` failures and never
leak `m-wire` decoding errors.

`m-core` also owns one internal, token-free **Managed Value Exclusion**
contract for an ingress carrier whose ordinary host payload is needed for
transport but MUST NOT become authoritative managed state. The exclusion is
not a managed value and carries no source text, serialized grammar, failure
reason, or conversion behavior. A producing module owns its concrete private
carrier and every producer-specific fact it retains. Managed membership rejects
an exclusion before inspecting its host payload; developer coercion returns the
original excluded carrier unchanged; and projection, base-carrier extraction,
container dispatch, and object-member-name normalization MUST preserve or
reject the exclusion before they can materialize its payload as managed state.

## Float projection at a declared width

`nearestFloatAtWidth(value, declaredFloatType)` is the provenance-neutral
`m-core` operation shared by developer coercion and `m-wire`. Its input is an
exact integer, finite host float, or exact decimal value; its result is the
nearest finite value of the declared IEEE-754 width under round-to-nearest-even,
widened into the host float carrier, or absence when the value overflows that
space. It covers normals, subnormals, underflow to positive zero, both tie
directions, and positive-zero normalization. It never observes a source token or
serialized carrier subclass.

Work and allocation are bounded by the input coefficient digits plus the fixed
target width, not by the represented exponent. Before constructing an integer
ratio or a power of ten, an implementation MUST classify magnitudes provably
outside the target format's rounding neighborhood directly as overflow or
rounded zero. A fixed-size token such as `1e1000000000` therefore cannot trigger
exponent-sized allocation or work.

## The `Json` embedded-value type

Entity Attributes and Value Object fields **MUST NOT** declare `Json`.
It is a derived storage type. [`m-storage-layout`](m-storage-layout.md)
determines which Structured Columns hold complete Value Objects, scalar
collections, or shared Entity documents, and their physical nullability.

An implementation **MUST** read and filter inner fields through the paths
defined by `m-predicate`. `m-dialect` owns concrete storage types and
extraction functions.

## Timezone handling

The framework MUST normalize `Timestamp` values to UTC at the boundary for
every Attribute. Columns MUST preserve the instant using the dialect's
[timestamp mapping](m-dialect.md#mariadb-type-mapping-the-m-core-table-mariadb-column).
The framework MUST reject instants outside
`0001-01-01T00:00:00.000000Z` through `9999-12-31T23:59:59.999999Z`,
including those pushed out of range by an offset. Coercion MUST NOT
silently truncate or round nonzero sub-microsecond precision.
`m-wire` specifies accepted and canonical fractional widths.

`Date` and `Time` are timezone-naive wall-clock values. Never normalize
them for timezone.

## Temporal infinity

The open upper bound of an interval is infinity, never SQL NULL.
[`m-dialect`](m-dialect.md) maps the portable `infinity` literal to and
from native infinity where available (`'infinity'::timestamptz` on
PostgreSQL). Otherwise use a documented maximum sentinel, on MariaDB
`9999-12-31 23:59:59.999999` in `DATETIME(6)`. The sentinel must sort
above finite milestones.

[`m-temporal-read`](m-temporal-read.md) defines interval selection.
[`m-temporal-write`](m-temporal-write.md) defines milestone chaining
and preservation of the Transaction-Time past.

**Temporal coordinates are UTC `Timestamp` values.** Valid Time and Transaction
Time both use the `Timestamp` instant type, UTC-normalized like every other
instant, so interval math is uniform across dimensions. A date-granular Valid
Time coordinate is a `Timestamp` at UTC midnight by convention.
