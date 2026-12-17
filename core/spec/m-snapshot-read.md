# m-snapshot-read — Snapshot Publication

Snapshot publication produces a closed, identity-resolved value graph
pinned at one set of as-of coordinates. It is never live.

## Publishing a snapshot graph

A snapshot read runs through `m-execution` and is delivered, whole or streamed,
by `m-read-delivery`; Snapshot is the Publication that delivery invokes. It
builds Typed and Wire values from a Page's judged Entity States — choosing each
root's reachable fetched rows through its Root View, checking them for
consistency, classifying the root, recording each value's publication
provenance, and attaching Read Evidence to the eligible values a writable
transaction attempt's read publishes (`m-unit-work` *Write value provenance*) —
and composes the eager result envelope from those roots. A page-scope read may
resolve a Page's roots together instead (*Node sharing*). Stored-data
judgement and its vocabulary, the Page, whole-result atomicity, the Continuation
Order, page bounds, and the connection a delivery holds are `m-read-delivery`'s
and apply to every snapshot read unchanged; the Snapshot surface names its
streamed delivery a **Snapshot Stream**. Publication opens no lifecycle activity
of its own: it runs inside the Read or Stream activity execution and delivery
open (`m-execution-lifecycle`), and a published graph or stream value retains no
observation record.

## Classified roots

The stored-data issue vocabulary is `m-read-delivery`'s (*Invalid stored data*);
Snapshot attributes the issues a root reaches to that root.

An issue anywhere in a root's requested include tree classifies that result root.
Shared affected nodes repeat the issue for every result root that reaches them,
while duplicate diagnoses within one root collapse. Classification preserves the
root's result position; it never silently drops the root or publishes a
node-level invalid union. The public result and accessor shapes that
carry this classification are language-surface concerns built over this contract.

A classified root publishes its issues, its result position and the locators that
decoded for it — its Object Key, observed version or milestone edge — and no node.
Nothing it reached is published through it, so it carries no Read Evidence and
grants no write authority. Entity State sharing does not extend the
classification: when a valid root and an invalid root reach one Entity State, the
valid root's node is a stored value and may carry its ordinary Read Evidence.

## What a materialized value carries

Build values from judged Entity State (`m-read-delivery`). Within a
Value Object a conforming declared member has a value or none under
either Storage Layout: a missing key and JSON null alike have none
(`m-document-codec` *Presence*), and how a Typed or Wire value reports
one follows below. Values discard undeclared keys; only a write's retained state keeps them
(`m-planned-step` *Predecessor Row*).

- Always carry `Many`. Omission, JSON null and `[]` share one empty
  ordered collection, re-encoded as `[]`.
- Classify the root of a wrong-kind `Many` (`ManyWrongKind`) or `One`
  (`OneWrongKind`), of an omitted non-nullable `One`
  (`stored-data-required-member-absent`), and of an undecodable non-null
  leaf. A classified root carries no value (*Classified roots*).

A Typed value reports every declared member, null where it has no
value. A Wire Value Object reports only the members with a value: one
with no value has no key, and a `Many` or scalar collection is always
reported, as `[]` when empty. A Wire Entity node still reports an
Attribute or Value Object occurrence of its own with no value as null,
and an included relationship that reached nothing as null or `[]`. A
member no model declares is not reported.

## Root View

A **Root View** is the fetched rows one root reaches on a Page and the union of
the relationship views its paths loaded. It does not outlive publication of that
root.

Within a Root View, unequal stored values of one logical row are refused rather
than chosen between:

- Fetched rows of one logical row with unequal stored values reached by the same
  root are a **Snapshot Fetched Row Conflict**. Unequal stored values reached
  only by separate roots coexist in the Page (`m-read-delivery`) and neither root
  conflicts. A conflicting Root View refuses with the logical Object Key and
  lowered coordinates, the member identities at every differing stored-value
  position, and the two fetched row positions (level and ordinal) where those
  rows were physically fetched, but with no raw stored value. The selected
  fetched row pair, Object Key Entity, and differing-member sequence are
  canonical, so reversing row arrival or Include Path order cannot change those
  facts. The physical fetched row positions may change when provider rows are
  reordered.
- A concrete-Entity disagreement is a stored-values disagreement even where all
  member cells compare equal. It is reported with the same conflict family and
  an empty differing-member sequence where no shared member position names it.

Within a Root View each row key identifies one node independent of
projection. Combine every fetched Attribute of its concrete Entity,
excluding siblings' members. Use hard pointers, preserving diamonds
and cycles through back references. Domain Snapshot serialization
owns JSON safety. A Value Object is an identity-free nested value
materialized with its owner.

Eager and streamed roots publish distinct nodes even for shared Entity
State, except for optional page-scope sharing below.

## Node sharing

**Node sharing** is published nodes reused across result roots, governed by a
read's **Sharing Scope**. Entity State sharing is unconditional and independent
of it, so `root` does not mean that nothing is shared. Under `root`, the default,
no node is shared beyond one Root View. Under `page`, a read may publish a
**Shared Graph**: the one graph a page-scope read publishes for a Page's valid
roots when they overlap and are compatible. Its nodes are one per logical row. It
does not outlive the Page's delivery.

The Page is the sharing boundary, so sharing never crosses a Page or a read. A
Page with no logical row reached from two roots has nothing to share, a diamond
within one root being no overlap. A milestone read never shares, because its
roots stand at their own pins. Sharing is opportunistic: two roots reaching one
logical row are not promised one object, so a caller must not rely on it.

Nodes are **compatible** when all of these hold:

| Part | Rule |
|---|---|
| Temporal coordinates | They are part of the row key, so differing coordinates are different logical rows and stay different nodes |
| Stored state | Every fetched row of the logical row holds equal stored values |
| Concrete Entity | Stored-values equality, which includes the resolved concrete |
| Relationship views | A view loaded at two positions names the same nodes in the same order. A view loaded at one position and unloaded at another is compatible. A back-reference naming several coordinate-distinct logical rows is not, because it resolves among what each root reached |
| Validity | A classified root never joins a Shared Graph, and no node of a Shared Graph reaches a finding |
| Publication provenance | One Page has one attempt and one pin, and a shared node reads its provenance and Read Evidence from one **node row**: the first of its logical row's fetched rows in the walk from the Shared Graph's roots. Stored rows decide the node, so nothing merges by comparing evidence |

Check compatibility across all logical rows reached by the Page's roots,
independently of isolation level. Decide validity and conflicts per Root
View. Publish each classified root separately at its result position.
Build a Shared Graph only from overlapping valid roots and their views.

If the Page is incompatible, the merged graph would reach a finding
or sharing fails before the first root is delivered, use root scope
for the Page. Differences across roots can coexist. Only conflicts
within one Root View fail the read.

One node may therefore hold the union of the relationships its positions loaded.
A Typed value publishes one instance per node, so it can gain a relationship
nobody requested at one of its positions, and a back-reference can close a true
cycle. A Wire value renders only what its own position requested, so a position
gains no key from a union, and a Typed-to-Wire projection renders through the
read's include shape in the same way. A node's members and `_type` follow from
its concrete, so a union cannot change them.

## The whole-graph pin

Pin every temporal node at the root's propagated coordinates
([as-of propagation](m-navigate.md#as-of-propagation-across-relationships)).
Pointers cannot cross temporal contexts.

A `history` / `asOfRange` read returns one flat root sequence in Continuation
Order (`m-read-delivery`), each root pinned at its **milestone pin** — the milestone's own from-instant
(`m-temporal-read`; for a half-open `[from, to)` interval the from-instant is the
one instant guaranteed to select exactly that milestone). A conformance oracle
may group that flat sequence by milestone pin to state `then.graphs`; the grouping is a
presentation of the result, not a materialization boundary. Combining a history
read with `includes` is
the **`snapshot-history-includes` feature** — carried on its own feature tag so
the conformance adapter's claimed capability set can include or defer it
independently. This is an implementation claim, not a database-provider
capability. It is a staged feature, **not a rejection**: no case may mandate
that history-with-includes be refused.

## Closed world

A materialized graph issues no SQL and never joins a unit of work.
An unloaded relationship stays absent. Each language determines how
access surfaces absence. More data requires another explicit read.
Persistence requires an explicit write.

- Under `m-edit` a derived copy retains its source's relationship views
  and the same referenced objects.
- Writes, including deletes, neither refresh nor invalidate a graph.
- Both operations preserve unloaded versus loaded-empty views.

## Database Calls

[Delivery](m-read-delivery.md#database-calls) bounds statements at
`1 + L` per Page for `L` distinct navigations.

## What the suite pins down

A `then.graph` fixture is a tree, so the diamond's shared node appears as equal
values at both positions, and diamond fixtures stay **projection-neutral** —
every path to a shared row fetches the identical attribute set, so no graph
expectation depends on which path materializes a node first; the
**reference-equality** half of identity resolution (one node, two pointers) is
asserted per-language by the API Conformance Suite (`m-api-conformance`), the
same division of labor as `sameObjectAs` scenarios.
