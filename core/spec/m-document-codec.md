# m-document-codec — Portable Document Encoding

`m-document-codec` builds, reads and patches portable documents in
memory. The codec is pure and driver-free. `m-wire` owns canonical leaf
spellings, `m-dialect` SQL expressions and `m-db-port` adapter binds.

## One owner for two document kinds

- a **Value Object document** — one top-level Value Object occurrence in its own
  Structured Column, under conventional Columns layout (`m-value-object`); and
- an **Entity document** — the shared Structured Column of a Relational Document
  Layout, whose root object holds every document-resident member of the row
  (`m-storage-layout`).

Both take the same operations over their applicable shape.

## Shapes, documents, and values

```text
Document                                  # a portable JSON value

Presence =
    Present(value: MemberValue)
  | Absent                # no value: a missing key and a JSON null alike

MemberValue =
    NeutralValue     # a `One` ScalarDefinition member's value, in the member's
                     # declared type
  | ScalarSequence   # a `Many` ScalarDefinition member's value: an ordered
                     # sequence of non-null NeutralValues of the member's
                     # declared type
  | Document         # an OccurrenceDefinition member's own document: one
                     # object for `One`, an ordered array of objects for `Many`
```

A `MemberShape` is the `m-metamodel` value naming only members applicable to
the document being encoded or decoded. It carries no physical fact: no Column,
dialect, or path string. `MemberName` is the canonical declared name, the same
spelling a materialized result uses.

Every Entity is a **Logical Judging Root** over its applicable top-level members,
and every top-level Value Object occurrence is one over its direct members. The
roots are identical under `Columns` and `Document`; a Column, a Structured Column,
and a `DocumentPath` cannot create or remove one. A nested occurrence supplies no
root: a position inside it is a **Logical Judging Cursor** within its top-level
root, and its findings are located by logical path (`m-read-delivery` *Evidence a
public issue carries*). A `One` has one such position, a `Many` one per visited
element object, and reaching one judges no sibling.

A scalar collection is a `ScalarDefinition` with `Many` multiplicity, never a
synthetic occurrence: its stored form is one JSON array whose elements are, in
order, the canonical leaf spellings below of its declared Neutral Type. Every
operation below that encodes, decodes, patches, reduces, or compares a leaf
applies the same rule to each element of a scalar collection and composes the
ordered array around them.

A `Document` is `m-core`'s portable `DocumentValue` — object, array, string,
number, boolean, or null — and nothing else. Its object and array nodes may be
fresh parsed containers or recognized recursively immutable owned carriers. It
is not an arbitrary mapping, a driver value, rendered text, or provider-native
document handle.

An Entity document's root is a JSON object. Every Document Table constrains its
shared Structured Column to one (`m-storage-layout` *Document root constraint*), so
no operation here reads or writes any other root.

Classify `Presence` per declared member. Preserve scalar sequence
duplicates. For occurrences use only documents produced by `encode`
or `encodeMany`, recursively encoding every leaf through `m-wire`.

## Operations

The operations named below identify what this module answers. Their parameter
lists, result carriers, and spellings are not a binding contract; the documents,
presence states, findings, and patch effects they produce are.

`encode` builds one complete document in shape order from one
presence-classified value per applicable member. Use this for inserts,
fresh Value Object column values and fixtures. `encodeMany` returns
the ordered array of each element's `encode` under the occurrence's
shape, including `[]` for an empty sequence.

`decode` returns the presence of one known path. Resolve member names
against the shape. An unknown path is a caller error. Decode scalar
content by declared type. For an occurrence return its document
including unknown keys. Decode a `Many`'s elements individually in
order against its shape. Paths contain names only, never array indices.

A requested document-valued Entity member reads as SQL null, absent, or a present
document. SQL null has an absent key's presence. A Structured Column of its own
holding a whole JSON null reads as SQL null at the database boundary (`m-core`).
Inside a document a JSON null is `Absent`, exactly as a missing key is, and every
other document kind is preserved for classification.

Classified decoding judges a single requested direct member of an
Entity root or Logical Judging Cursor. Give conforming inputs their
`decode` presence without a finding. For contradictions return
`StoredShapeFinding` values and the collapse or `Unavailable` specified
under [Invalid stored data](#invalid-stored-data). Never raise for a
stored shape contradiction.

When a requested path continues through an occurrence, classified decoding first
classifies that occurrence. A conforming `One` object advances to
one cursor and a conforming `Many` array advances to one cursor per element, in
stored order. A `Many` is conforming only when every element is an object
document. A non-array value or an array containing a non-object element is one
`ManyWrongKind` at the occurrence position; it collapses the whole occurrence to
the empty array and creates no element cursor. A wrong-kind `One` likewise
creates no cursor. The requested descendant therefore never reaches strict
`decode` after a malformed ancestor.

Judge each requested position once. Consumers only construct the final
carrier. Inspect no unrequested sibling or descendant. SQL predicate
extraction creates no cursor or codec judgment.

`comparisonText` takes a Neutral Type and value and returns the
unquoted, unescaped characters of the canonical encoding. It exists
only for `string`, `bytes`, `date`, `time`, `timestamp` and `uuid`.
Numeric and boolean comparisons bind managed values (`m-dialect`).

`encodeCandidate` builds a containment probe with exactly the
constrained paths. Each must reach a `ScalarDefinition`. Place the
`m-wire.encodeWire` leaf at its declared position, nesting through
`One` occurrences. Unconstrained members contribute no key, even
for `Many`. Over a scalar collection's element the probe is that element's
leaf encoding. Callers must supply exactly one value per path. Never store,
patch, decode or structurally compare the probe.

`preparePatches` resolves and encodes assignments as specified under
[Patching](#patching-unknown-keys-and-occurrence-assignments).
`applyPreparedPatches` applies them in memory and must agree with
`m-dialect`'s database expression.

Every operation is a pure function of its arguments. None mutates its input
document, and a returned document shares no mutable state with one passed in.

## Portable leaf encodings

A document leaf stores exactly its `m-wire` canonical Wire Value.
A type without a Wire Value is unstorable. `json` is never a declared
leaf. For text-compared types the spelling must preserve equality
and, for ordered types, value order. Coordinate any change with
`m-dialect`, adding a cast where needed.

**Reading a value and validating a stored document are two questions.** Public
serialized ingress calls `decodeWire`; a stored leaf calls
`decodeCanonicalWire`. The latter performs the same admitted conversion exactly
once and additionally compares the supplied representation with `encodeWire`'s
variant-aware canonical output. The document codec maps every Wire failure reason
to its existing `LeafUndecodable` finding at the Logical Judging Cursor; it does
not expose `neutral-literal-*` rules for corrupt stored state.

Stored canonical decoding receives number provenance from `m-wire.loads`
when the provider supplies JSON text. A provider-native parsed document that has
already erased distinguishable numeric spelling cannot recover it and validates
the remaining value semantics; this does not weaken the obligation on writers.

## Presence

A declared member has a value or none. Encoding writes exactly these canonical
forms, in a document of either kind and at every depth:

| Member | Document form |
|---|---|
| a nullable leaf or `One` with no value | the key is absent |
| a member with a value | the key is present with its non-null valid encoding |
| a member not applicable to this row's concrete subtype | the key is absent |
| an empty `Many` occurrence or scalar collection | the key is present with `[]` |

Encoding never writes JSON null for a declared member. Decoding reads a missing
key and a JSON null alike as `Absent` for a leaf or a `One`, and as `Present([])`
for a scalar collection or a `Many`. A scalar collection in its own Structured
Column also accepts SQL null. Elements are never null.

Unknown keys are valid. They never become members of results. A write keeps every
unknown key outside the occurrences it assigns, under either Storage Layout
(*Patching*).

## Patching, unknown keys, and occurrence assignments

Patching is two operations. `preparePatches` resolves each patch's path against
the shape and encodes it once: a `SetScalar`'s value by its declared leaf type,
and a `SetValueObject`'s document retained as immutable content. Preparing a patch
is independent of any document, and its encoded values are the ones a path-patching
statement binds (`m-write-payload`); nothing encodes them again.

Preparation refuses a path the shape does not declare, and refuses a patch whose
kind contradicts the member it names. The pairing is exclusive both ways and
whatever the patch carries: a whole occurrence is written only through
`SetValueObject` — its JSON null included — and a leaf only through `SetScalar`, so a
`SetScalar` naming an occurrence is refused even when its presence is
`ExplicitNull` or `Missing`. What a patch *carries* stays the caller's: removing
a required member's key, writing JSON null over it, or assigning an occurrence a
document of some other shape all produce a document the same shape then reads
back as invalid stored data, and nothing here refuses them.

Patching preserves all keys outside assigned positions, including unknown keys.

- `SetScalar` writes one scalar member's path and leaves every other key
  untouched. The names describe member kind, not multiplicity: its value is a
  `One` leaf's presence — a `NeutralValue` or `Absent` — or a scalar collection's
  whole `ScalarSequence`, which it writes as one encoded array. Writing `Absent`
  removes a `One` leaf's key and stores `[]` for a scalar collection. A whole
  occurrence is stated only through `SetValueObject`.
- `SetValueObject` **replaces** the occurrence at its path with the complete document
  it carries — the object a `one` holds, the ordered array a `many` holds — or
  removes its key when that document is `Null`. Nothing in the old subtree
  survives, including unknown keys.

The **declared-member reduction** recursively decodes leaves by
declared type, processes arrays element-wise in order and excludes
unknown keys. It returns one entry per declared member at every depth,
null for an `Absent` one; absent and null `Many` occurrences and scalar
collections contribute their empty collection. `m-snapshot-read` fixes
which members a materialized value carries.

Patches apply in the order given, left to right, each over the result of the
last. `m-storage-layout` fixes that order for a Parallax write: canonical logical
placement order. Top-level assignments name disjoint subtrees, and a `SetValueObject`
reaches no further than the one path it names, so no dependency sort exists
between them.

A temporal successor keeps every unknown key its predecessor held outside the
occurrences its executed assignments replace, under either Storage Layout
(`m-planned-step` *Predecessor Row*). How is the binding's: it may patch a retained
document at the executed assignments' paths, or encode the declared members from
their values and add the retained unknown keys back where they were. Both read
back alike, because an unassigned declared member keeps its value either way and
at most changes to its canonical spelling (*Presence*).

## Authored managed document preparation

An authored document becomes managed state under the same rules whatever frontend
supplied it: occurrence recursion, required nested members, `many` normalization,
canonical member order, and finding paths do not vary by source. An explicit null
is a stated member; an omitted member is not. Managed state shares no mutable
container with its authored source, so changing that source afterwards changes
nothing prepared from it. Write composition judges Typed and Wire authored
documents by these rules before buffering them.

A complete document is judged in `MemberShape` order: a missing required member
and an inadmissible value are found in the one pass, and the first one met is
the document's finding. A partial document — only the top-level members its
author states — is judged in the order they are stated, and its stated members
take `MemberShape` order all the same.

Validating a member reports its first finding, carrying its path relative to that
member.

A scalar collection's non-sequence carrier fails at the collection, and an element
refused as a leaf — a null element included — fails at its index. A null
collection is never a stated collection, so a row stating one is refused there, and
an omitted one is filled with the empty collection wherever an omitted `many`
occurrence is.

## Managed documents and the effective change set

A **managed document** is one whose leaves are already the host carriers of their
declared Neutral Types rather than the portable encodings above: what an
assignment states and what a classified decode answers. Two operations read one,
and neither decodes a leaf and neither refuses.

`canonicalManagedDocument` applies the declared-member reduction
above to managed values without decoding. Keep each scalar collection
ordered and compare it element by element.

`classifyEffectiveChange` alone decides whether an assignment changes
a declared value. Compare only explicitly assigned declared members
against observations of the same names, by declared content: at every
depth a missing original and a null are one `Absent` value, and a missing,
null or empty `Many` or scalar collection is one empty collection. Unknown
keys take no part.

Both operations are total. Use only composition (declared members,
leaf, `one` or `many`). Never inspect a leaf as a container or judge
its Neutral Type or nullability. Preserve a composition contradiction
as itself, unequal to any well-formed value. An undecodable stored
leaf is `Unavailable` and never enters comparison as a managed value.

Return only the disjoint sets `effective` and `restored` partitioning
all explicitly assigned declared names. Consumers select already
prepared values by name, without rewriting payloads.

## Determinism and comparison

Construct documents deterministically in shape, sequence and patch
order respectively. Compare structurally, ignoring object-key order
and insignificant whitespace. Arrays require equal length and equal
elements in order.

**Persisted document equality** (`persistedDocumentEqual`) answers whether two
stored documents of one shape hold the same persisted content. Every key
participates, keys no shape declares included. A declared member compares by
*Presence*: a missing key equals a JSON null, and a missing or null `Many` or
scalar collection equals `[]`. An undeclared key compares as stored: present on
one side and missing on the other differs, and below it a missing key and a JSON
null differ. Object-member order does not matter; array order does. JSON kinds
stay distinct, so `true` is not `1` and `"1"` is not `1`. Numbers compare by the
exact numeric meaning `m-wire` stores them with, so `1` equals `1.0` while a
retained `0.10000000000000001` is not `0.1`. The shape only tells declared keys
from undeclared ones: no leaf is decoded and nothing is serialized. A document
of no shape, such as a `json` member, declares no key and compares wholly as
stored. It is not the effective-change classification: that one decides whether
an assignment changes a declared value, and ignores the unknown keys and leaf
spellings this one compares.

## Invalid stored data

A stored document whose content contradicts its shape is **invalid stored data**.
At a judged member position, the verdict is closed over the five
`StoredShapeFinding` values:

| Stored state | Verdict | Classified decoding |
|---|---|---|
| non-nullable, non-`Many` member key absent | `RequiredMemberAbsent` | retain the normative absence collapse |
| non-nullable, non-`Many` member key present with JSON null | `RequiredMemberNull` | retain the normative null collapse |
| `One` occurrence present with a non-null, non-object value | `OneWrongKind` | collapse the occurrence to absent |
| `Many` occurrence present with a non-null value that is not an array of object documents | `ManyWrongKind` | collapse the whole occurrence to the empty array |
| non-null leaf value not decodable as its declared Neutral Type | `LeafUndecodable` | `Unavailable` |
| scalar collection present with a non-null value that is not an array | `LeafUndecodable` at the collection | the whole collection `Unavailable` |
| scalar collection element — JSON null included — not decodable as the declared Neutral Type | `LeafUndecodable` at the collection path plus the element index, one per failing element in element order | the whole collection `Unavailable` |

All other conforming states follow *Presence*.

A scalar collection is judged in one traversal of its array: every failing element
is reported, and no decoded element is published from a collection with any
failure, so a collection is never shortened, reordered, or repaired into the
elements that happened to decode. An absent enclosing occurrence is not entered,
so a collection below it is neither judged nor invented. The `ManyWrongKind`
collapse belongs to Value Object occurrences alone and never applies to a scalar
collection.

Never repair or default a contradiction. A collapse only decides what
classified decoding traverses; a root carrying any verdict publishes no
value (`m-read-delivery`). Predicate absence collapse (`m-predicate`)
and database cast failures do not change these verdicts. Cross-dialect
corruption error normalization is outside this contract.
