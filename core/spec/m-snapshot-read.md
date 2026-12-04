# m-snapshot-read — Snapshot Publication

`m-snapshot-read` specifies the **snapshot graph**: the typed plain value graph
a snapshot read returns — identity-resolved within the graph, connected by hard
pointers, pinned whole-graph at one set of as-of coordinates, and **closed
world**. Per the dependency graph, `m-snapshot-read` depends on `m-execution`
(a snapshot read runs under its adopted model, options, and connection policy),
`m-read-delivery` (whose judged Page a snapshot graph is published from),
`m-read-planning` (graph population is deep fetch; navigation and as-of
propagation are reached transitively), and `m-edit` (derivation carries a materialized
value's state by complement).

A snapshot read is **execute → value**: one explicit execution materializes the
whole graph, and nothing about the graph is live afterwards. Changes are
persisted through explicit writes (`m-unit-work`, `m-predicate-write`,
`m-temporal-write`), never by diffing a graph.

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

The stored-data issue vocabulary and its hydration rule are `m-read-delivery`'s
(*Invalid stored data*); Snapshot attributes the issues a root reaches to that
root.

An issue anywhere in a root's requested include tree classifies that result root.
Shared affected nodes repeat the issue for every result root that reaches them,
while duplicate diagnoses within one root collapse. Classification preserves the
root's result position; it never prunes the node, silently drops the root, or
publishes a node-level invalid union. The public result and accessor shapes that
carry this classification are language-surface concerns built over this contract.

Any finding suppresses write authority for the complete classified root. A
hydratable root may still publish its collapsed diagnostic data, but neither that
root nor any node reached only through it is a stored value of the source or
carries Read Evidence. Entity State sharing does not share this authority
decision: when a valid root and an invalid root reach one Entity State, their
root-local node graphs are distinct; the valid root's node is a
stored value and may carry its ordinary Read Evidence, and the invalid root's
corresponding node is neither. A diagnostic value is never a route around the
classification that produced it.

## What a materialized value carries

Three questions meet at a materialized Value Object occurrence — **which members
the value carries**, **what a member reads as**, and **which stored spellings are
one member's zero** — and this section answers all three. Every other statement of
them, in this specification or in any surface built over it, is a consequence of
what is stated here rather than an independent rule.

Each value is built from a judged Entity State (`m-read-delivery` *Entity State
and the Page*), and retains what that section allows.

For a **conforming** member, a materialized Value Object occurrence carries what
the stored document held: a member the document omits is absent from the
materialized value, and a member it stores as JSON null is carried, as null. That
is the presence distinction `m-document-codec` keeps inside a Value Object
subtree, and materialization neither collapses nor fills it. What is preserved is
each **declared** member's presence, not the source document: a read reduces its
occurrence to the members the shape declares (`m-document-codec`), so re-encoding
a materialized occurrence reproduces that document's declared members alone —
each conforming one in the presence it held, and a `Many` in the single canonical
`[]` its three stored spellings share. A key the shape does not declare never
becomes a member of any value, so no read carries it and no re-encoding restores
it; carrying one forward is what patching a retained document does
(`m-document-codec`), not what a read does. The same stored state answers the same
way under every Storage Layout.

Held and carried are nevertheless two different questions, and stored state the
hydration table collapses is where they part — in both directions. Two positions
are carried though the document held nothing there, and neither is a fill:

- A `Many` occurrence has no absent state. An omitted key, JSON null, and `[]` are
  its three stored spellings of one zero value (`m-document-codec`), so a `Many` is
  always carried, as the empty collection where the document supplied no elements.
  There is no fourth spelling: a non-null value that is not an array of object
  documents is `ManyWrongKind`, invalid stored data whose root is classified, and
  hydrating it through the empty collapse below does not make it an alias of the
  zero.
- A **non-nullable** `One` occurrence the document omits is the
  `stored-data-required-member-absent` state, whose normative absence collapse is
  what the hydration table above admits. That position is carried as null, and its
  root is classified.

One position runs the other way: a non-null **undecodable leaf** is unavailable,
so no value of its declared Neutral Type exists to put there, and the materialized
occurrence omits a key the document did hold, with its root classified. The
remaining collapses keep their key and lose their content — a wrong-kind `One` is
carried as its collapse, and a wrong-kind `Many` as the empty collection. None of
these four round trips, and none is meant to.

**What a member reads as and which members a value carries are two questions.** A
leaf or a `One` occurrence the document omits *reads* as not present, and both a
query's absence collapse (`m-predicate`) and a typed getter over the materialized
value answer null for it. A `Many` has no absent state to collapse, so it reads as
the empty ordered collection its zero value already is — never null. Neither
reading says anything about which keys a value carries, and a representation that
IS a document — a Wire Snapshot, whose leaves this module's member names key —
answers the second question rather than the first. A representation with getters
answers both, from one materialization: its getter answers the reading above, and
— at every position but the two carried ones — its document does not carry the
omitted member. So the two representations of one read observe one value, and
neither turns a stored absence into a stored null the other leaves absent.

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

Within **one Root View**, one row key is **one node**:

- Two include paths that reach the same row — the diamond — materialize a
  **single** node referenced from both positions, never two equal copies. The
  resolution key is the row key (`m-read-delivery` *Entity State and the Page*).
- Resolution is **projection-independent**: the key alone decides which node a
  path reaches, never the attribute set the level fetched. Levels that reach one
  node with *different* fetched attribute sets still produce **one** node, and
  every attribute any reaching level fetched has a well-defined value (all
  levels read the same pinned row — the whole-graph pin below). That node carries
  its own concrete's members, never a sibling's, whichever level reached it
  (`m-inheritance` *Abstract-position reads*).
- References between nodes are **hard pointers** (the language's plain object
  reference). Diamonds are expected; a back-reference include path produces a
  true in-memory cycle, which is legal — JSON-safety is the job of serialization
  shapes producing **Domain Snapshots**, never a constraint on the graph.
- Resolution is **root-local**. Two result roots always publish distinct node
  objects even when they reach the same Entity State. No node is
  interned beyond its Root View, and eager and streamed delivery therefore make
  the same identity promise. A caller that needs to know two roots reached one
  logical row compares their identities. The one exception is a page-scope read,
  where compatible nodes may be shared across a Page's roots (*Node sharing*); a
  caller must not rely on whether they were.
- A **value object** (`m-value-object`) is not a node: it has no identity, adds
  no relationship hop, and materializes *with* its owning entity as a plain
  nested value carrying the members *What a materialized value carries* fixes
  above.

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

Compatibility is judged over every logical row the Page's roots reach, which is
broader than any one Root View, and it never reads the isolation level. A
**conflict** and **incompatible** are different outcomes: a Snapshot Fetched Row
Conflict is a failure within one Root View, and incompatible only means a Page
does not share. An incompatible Page publishes each root through its own Root
View, exactly as `root` does, which raises a real conflict and lets differences
across roots coexist. So does a Page whose attempt to share fails in any way
before its first root is delivered. Page scope therefore adds no read failure and
never chooses between two observations. Validity and conflicts are still decided
per Root View, even on a Page that shares.

A finding costs only the roots it classifies. A shared node can hold a relationship
a given root never reached, so each root is classified from its own Root View, and
one that reaches no finding stays valid beside one that does, even where both reach
one logical row. A classified root publishes its own diagnostic graph at its result
position, sharing no node with the Shared Graph or with another classified root.
The remaining valid roots still publish one Shared Graph when they overlap among
themselves, formed from them alone along their relationship views. If that graph
would still reach a finding, which a node merged from a row no single Root View
carried can lead to, the Page publishes each root through its own Root View.

One node may therefore hold the union of the relationships its positions loaded.
A Typed value publishes one instance per node, so it can gain a relationship
nobody requested at one of its positions, and a back-reference can close a true
cycle. A Wire value renders only what its own position requested, so a position
gains no key from a union, and a Typed-to-Wire projection renders through the
read's include shape in the same way. A node's members and `_type` follow from
its concrete, so a union cannot change them.

## The whole-graph pin

A snapshot graph is **point-consistent**: the root query's lowered as-of
coordinates propagate per hop, matched by axis, to every temporal entity in the
graph (`m-navigate` as-of propagation, applied inside each `m-read-planning` child
level). Every temporal node is pinned at the propagated coordinates; an axis
unpinned at the root defaults to latest; a non-temporal node carries no
coordinate. Hard pointers are safe *because* of this rule — every node in one
graph represents the same instant, so a reference can never silently cross
temporal contexts.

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

After materialization a snapshot graph **never issues SQL**:

- Navigating a relationship the read did not include finds it **absent**; how
  absence surfaces (a missing property, a typed empty marker, an error on
  access) is per-language, but issuing a load is **not** a legal surfacing.
  There is no lazy loading or deferred-load trigger.
- A snapshot graph is never enrolled in a unit of work: mutating a node is a
  plain in-memory change with no persistence meaning. Persisting a change means
  reformulating it as an explicit write.
- Wanting more data means issuing another read — including the batched
  second-query form (`find` with an `in` predicate over gathered keys), which
  costs one Database Call.

Every clause above survives **composition**. Deriving a node from a
materialized one, and persisting a write, are the two things that happen to a
graph after it exists, and neither reaches the view state the read paid for:

- A **derived copy's view state IS its source's**. Under `m-edit`'s complement
  rule, an authored edit carries the relationship views the node it derives from
  carries: an included relationship answers the **same objects** on the copy,
  and an un-included one is absent on both. A copy rebuilt from its declared
  members alone loses every view the read materialized and is not conforming.
- A **write changes nothing about a graph already materialized**. The write
  persists; the graph is a value taken at its pin, so it neither refreshes nor
  invalidates. Accessing an already-materialized relationship after a write
  still issues no SQL and still answers the objects the read produced, whatever
  the write did to the rows behind them — including deleting them. Observing
  the write means issuing another read.
- The **unloaded / loaded-empty distinction is preserved across both**. A
  relationship the read included and found empty stays loaded-and-empty; one
  the read did not include stays absent. Neither collapses into the other, and
  composition never turns absence into emptiness.

How absence surfaces is unchanged by all of this: it is the same per-language
surfacing the first bullet above leaves each language spec to fix, answered the
same way before and after. What composition fixes globally is the behavior —
same objects, no SQL, the distinction preserved — because otherwise one authored
program would answer differently per language.

## Database Calls

A snapshot graph's statements are its delivery's (`m-read-delivery` *Database
Calls*): at most `1 + L` statements for `L` distinct relationship hops.

## What the suite pins down

A `then.graph` fixture is a tree, so the diamond's shared node appears as equal
values at both positions, and diamond fixtures stay **projection-neutral** —
every path to a shared row fetches the identical attribute set, so no graph
expectation depends on which path materializes a node first; the
**reference-equality** half of identity resolution (one node, two pointers) is
asserted per-language by the API Conformance Suite (`m-api-conformance`), the
same division of labor as `sameObjectAs` scenarios.
