# m-wire — Neutral Wire Codec

`m-wire` owns the complete serialized typed-literal boundary: strict JSON source
loading, admitted literal decoding, canonical stored decoding, the **one
canonical output spelling** of every managed value, and the JSON text a
structured document is stored as. It depends on `m-core`
alone. It knows no model, shape, path, layout, predicate, query, SQL, dialect,
driver, continuation, transaction, or conformance case.

The module is **pure**. It performs no I/O, holds no connection, imports no
driver, and emits no SQL. A consumer supplies a declared `NeutralType`; this
module never guesses one from a carrier.

## Operations and failures

The Neutral Wire Codec exposes five operations:

```text
loads(jsonTextOrBytes) -> WireValue
decodeWire(declaredType, admittedWireValue) -> ManagedValue
decodeCanonicalWire(declaredType, canonicalWireValue) -> ManagedValue
encodeWire(declaredType, managedValue) -> WireValue
dumpDocument(document) -> jsonText
```

`WireValue` is the recursive JSON data model: null, boolean, integer, finite
number, string, array, or string-keyed object. Private numeric provenance used
between `loads` and typed decoding is not part of that interface. `encodeWire`
returns only ordinary built-in JSON carriers and recursively ordinary
containers.

Decoding raises one classified failure:

```text
WireDecodingReason = TypeMismatch | Noncanonical | OutOfSpace
```

- **TypeMismatch** means the JSON carrier or its semantics cannot denote the
  declared type, such as a string for Int32, `1.5` for Int32, or malformed Date
  text.
- **Noncanonical** means the literal denotes an in-space value but violates an
  admitted representation rule, such as uppercase bytes, a Timestamp offset,
  or the wrong Numeric scale.
- **OutOfSpace** means the literal has the declared type's shape but denotes no
  managed member, such as integer overflow, an impossible date, float overflow,
  or a recursive Json number outside the finite host JSON space.

Public serialized ingress maps those reasons to
`neutral-literal-type-mismatch`, `neutral-literal-noncanonical`, and
`neutral-literal-out-of-space`, adding its own member or path location. Stored
canonical decoding maps every failure to the document codec's existing
`LeafUndecodable` verdict. `encodeWire` instead raises a framework/developer
encoding error when its input is not already a managed member; it performs no
developer coercion.

## Strict JSON source loading

`loads` accepts any valid JSON root from text or bytes. It rejects duplicate
object member names at every depth and the non-JSON constants `NaN`, `Infinity`,
and `-Infinity` as JSON parse failures before structural or model-aware
validation. Duplicate diagnostics identify the repeated key; exact source
offset accuracy is not required.

Every authored JSON number retains its exact token privately until a declared
type is known. Integral and fractional/exponent tokens are both retained,
including signed zero and values outside the host float range. Untouched
pass-through preserves that meaning; replacing or numerically modifying the leaf
makes the resulting programmatic carrier authoritative. Callers never import,
construct, inspect, or test the concrete provenance representation.

Parser allocation and work are proportional to source characters and parsed
members. Duplicate detection uses a hash-based seen-name set per object. Numeric
token handling applies the bounded `m-core` float projection precheck before any
power-of-ten expansion.

JSON text or bytes entering a public Wire read or write MUST pass through this
operation before framework or model resolution. Wire verbs continue to accept
structured mappings and values rather than each adding raw-body overloads. A
deliberately constructed mapping passes directly. Output Parallax publishes is
ordinary JSON data and serializes through an ordinary JSON encoder; generic
reserialization of an unconsumed `loads` result is valid JSON but is not promised
to preserve authored number tokens. Storage does not reserialize generically: it
writes through `dumpDocument` below.

## Structured-document storage text

`dumpDocument` writes the JSON text a structured document is stored as. It reads
the portable document carriers `m-core` admits, recursively immutable ones
included, in place. Every number keeps its exact numeric meaning: the meaning of
its retained token when it came through `loads`, otherwise its value. So a stored
document read, carried forward unassigned, and written again stores the numbers
it held (`m-document-codec`), never a host-float projection of them.

Meaning, not spelling, is what is kept. `1` and `1.0` are one number and either
may be written; a retained `0.10000000000000001` is another number than `0.1`
and is never written as it; a number outside the host float range keeps its
value. JSON kinds stay distinct, so `true` is never written as `1`. Whitespace,
exponent spelling, and object-member order are not preserved. Callers supply no
encoding choice and never see the provenance it reads.

The same meaning decides whether two stored numbers are one: two numbers are
equal exactly when `dumpDocument` stores the same numeric meaning for both. This
module answers that comparison itself, so a consumer comparing stored documents
(`m-document-codec` *Determinism and comparison*) never inspects the provenance
either.

## One spelling, two consumers

Two seams write neutral values out, and both write the same characters:

- **Structured-document storage.** A leaf inside a Value Object document or an
  Entity document is stored as its canonical Wire Value (`m-document-codec`).
- **Wire transport.** A Wire Snapshot's leaves — Entity Attributes and Value
  Object fields alike — are rendered as their canonical Wire Values
  (`m-snapshot-read`).

Having one owner is what makes the two agree by construction. A value read back
out of a document and the same value delivered through a Wire read are the same
characters, so a consumer that stores what it read stores what was there, and a
`then.tableState` fixture and a `then.graph` fixture spell one value one way.

**Changing a spelling in this module is a storage-format migration.** Stored
documents carry these characters, and SQL compares several of the types by
comparing the extracted text directly (`m-dialect`, `m-document-codec`), so a
changed spelling changes stored bytes, predicate results, and ordering results
together. It is never a presentation preference.

**Each spelling has one JSON kind.** Every canonical spelling of a type is a JSON
boolean (`boolean`), a JSON number (the integer and float types), or a JSON string
(`numeric(p,s)` and the text-encoded types); only `json` has no single kind. That
kind is part of this module's matrix rather than a second table, and a scalar
collection element is compared only when its stored kind is the one its declared
type encodes as (`m-predicate`, `m-dialect`).

## Neutral Wire Codec matrix

The matrix is exhaustive over the closed `NeutralType` algebra. “Alternative”
means admitted by `decodeWire` but rejected by `decodeCanonicalWire` after the
same one-pass conversion. A dash means that reason has no distinct representative
for that type under this grammar.

| Declared type | Admitted JSON carrier and grammar | Managed conversion | Canonical output | Admitted alternatives | Type mismatch | Noncanonical | Out of space |
|---|---|---|---|---|---|---|---|
| `boolean` | boolean | same truth value | boolean | none | `"true"` | — | — |
| `int32` | finite JSON number with an exact integral value | exact integer, signed 32-bit range | integral JSON number | none distinguishable under JSON-value equality | `1.5` | — | `2147483648` |
| `int64` | finite JSON number with an exact integral value | exact integer, signed 64-bit range | integral JSON number | none distinguishable under JSON-value equality | `"1"` or `1.5` | — | `9223372036854775808` |
| `float32` | finite JSON number | nearest binary32, ties even, widened to host float; zero is positive | shortest binary32 round trip | any other spelling rounding to the same value | `"1.0"` | `-0.0` | `1e39` |
| `float64` | finite JSON number | nearest binary64, ties even; zero is positive | shortest binary64 round trip | any other spelling rounding to the same value | `"1.0"` | `0.10000000000000001` | `1e309` |
| `numeric(p,s)` | plain JSON string with exactly `s` fractional digits; no exponent, plus, unnecessary leading zero, or negative zero | exact fixed-scale Numeric, with no rounding or binary intermediate | same declared-scale string | none | JSON number `10.25` | `"10.2"`, `"-0.00"` | coefficient exceeds precision `p` |
| `string` | JSON string of Unicode scalar text | same text | same JSON string | none | `42` | — | unpaired surrogate |
| `bytes` | JSON string of lowercase hexadecimal, two digits per byte | octet sequence | same lowercase hex | none | `42` or odd digit count | `"0A1B"` | — |
| `date` | JSON string `YYYY-MM-DD` | proleptic-Gregorian date | same fixed-width string | none | `20260101` | `"2026-1-1"` | `"2026-02-30"` |
| `time` | JSON string `hh:mm:ss`, or fraction of exactly three or six digits; no zone | wall-clock time at microsecond precision | omit zero fraction; otherwise six digits | zero fraction written explicitly; nonzero millisecond written with three digits | `42` | `"09:30:00.000"` | `"24:00:00"` |
| `timestamp` | JSON string in UTC `Z`, with no fraction or exactly three or six digits | UTC instant at microsecond precision | exactly six fraction digits plus `Z` | no fraction or three-digit fraction | `42` | `"2026-01-15T09:30:00Z"` | impossible date or year outside 0001–9999 |
| `uuid` | lowercase hyphenated 8-4-4-4-12 JSON string | 128-bit UUID | same lowercase hyphenated string | none | `42` or malformed hex groups | uppercase or hyphenless text | — |
| `json` | recursively valid JSON except bare top-level null; numbers fit the finite host JSON space | fresh ordinary recursive JSON structure; numeric provenance erased | recursively ordinary JSON | none distinguishable under JSON-value equality | top-level `null` or non-JSON host object | — | nested number outside finite host JSON space |

Well-formed but disallowed Bytes case, UUID case/hyphenation, Numeric spelling,
and Timestamp offset representations are deliberately not broad aliases. They
denote in-space values but fail public decoding as `Noncanonical`; they are not
repaired. Malformed hex or UUID text denotes no value and is `TypeMismatch` as
the matrix states. For Timestamp, a numeric offset including `+00:00` is
noncanonical rather than an admitted alternative. Numeric never admits a JSON
number.

Every public decoder dispatches explicitly over all thirteen variants with no
default or catch-all arm. The admitted conversion runs exactly once.

Seven rules make the table total rather than illustrative.

**Every type is here.** A member whose declared type has no row above has no
Wire Value at all. There is no fallback to a host language's default serializer,
and no consumer may invent a spelling for a type this table does not cover.

**`json` is not a leaf spelling.** `Json` is the one variant no member declares —
neither an Attribute nor a Value Object field may name it (`m-core`) — so no
declared leaf ever carries it. Its row keeps the table total over the type
algebra: `Json` is the storage type a whole occurrence maps to, and where such a
value is what is being written, its Wire Value is that value itself, whose
object-member order is the value's own and is not observable state.

Encode a finite float as the decimal number with the fewest significant
digits that decodes to the same value at its declared width. Among ties
choose the nearest number, then the one with an even last significant digit.
Thus binary64 `562949953421312.25` encodes as `562949953421312.2` and
binary32 `1048576.25` as `1048576.2`. This fixes the number. Equivalent
renderings such as `20` and `20.0` remain interchangeable.

Decode the authored number directly to binary32 or binary64 as declared,
rounding once to nearest, ties to even. Reject only magnitudes rounding
to infinity. Inexact inputs are valid, so `16777217` and `16777217.0`
MUST both give binary32 `16777216` regardless of parser carrier.
A parser using a wider carrier MUST preserve enough of the digits to
avoid double rounding. For example, `1.0000000596046448` rounds up
at binary32 but through binary64 would round down to `1.0`.

**The codec laws are exhaustive.** For every declared type and managed member:

```text
decodeCanonicalWire(t, encodeWire(t, managed)) == managed
encodeWire(t, decodeWire(t, admitted)) == canonical
decodeCanonicalWire(t, canonical) succeeds
decodeCanonicalWire(t, distinguishable admitted alternative) is Noncanonical
```

Canonical comparison is variant-aware rather than generic host equality. It
observes float zero sign, exact authored number meaning, temporal fraction width,
and string characters. Object member order remains unobservable for Json.

**The open upper bound is not a value of any space.** A temporal interval's open
upper bound is `m-core`'s infinity sentinel rather than a `timestamp` value, so
this table gives it no spelling; where a seam writes it out it carries `m-core`'s
own canonical `infinity` literal. A seam that hands the sentinel to this table is
asking for the spelling of a value that is not there, and is refused.

**Spelling is by declared type, never by inspection.** A JSON string is read as a
`uuid`, a `date`, or a `string` because the position declares which. This module
never guesses a type from a value's shape, so a `string` member holding
`"2026-01-01"` stays that string.

## Null and boundary ownership

Null is not a typed literal because it is not a member of any `NeutralType`.
Writes own member nullability, predicates use dedicated null-check nodes,
continuations generate those nodes, and document handling reads a missing key,
a JSON null, and SQL NULL alike as no value (`m-document-codec`). Nested null
remains ordinary content inside a managed Json value.

## What this module does not own

- Surface adapters resolve the position, invoke the codec and add location
  and surface-specific error codes. Schemas govern structural shape.
- `m-document-codec` owns document shape, presence, unknown keys and patches.
  `m-snapshot-read` owns graph keys. Never invent a Wire Value for a
  missing member. The Model Edition belongs on the result envelope.
- SQL extraction and cast decisions (`m-dialect`, `m-sql`) MUST stay
  consistent with these spellings and the codec's portable leaf encodings.
