# m-read-delivery — Read Delivery

Under `m-execution`'s adopted model, options, authority, connection
and activity, read delivery decides shared locks, executes statements,
judges stored data and assembles a representation-independent **Page**
of Entity States. It passes one Page or a bounded sequence of Pages
to the lifecycle's **Publication**.

## Publication

A **Publication** is the lifecycle behavior delivery invokes to turn a Page's
judged states into published values. An eager or paged read uses one Publication
once, and
a stream reuses one across every Page it reads until the delivery ends, on
exhaustion, failure, or early close alike. Publication runs inside the enclosing
Read or Stream activity, and no Page outlives that activity. Only a writable
transaction attempt's read retains state observations for a Page's fetched rows
(`m-execution`): a standalone delivery and a read-only transaction's delivery,
eager or streamed, retain no write evidence, and their values keep only the
publication provenance `m-unit-work` *Write value provenance* names.

## Invalid stored data

Read delivery owns the one public stored-data issue vocabulary. Detecting modules
report facts in their own local terms; this module translates those facts without
re-judging them, and the Publication that publishes the affected result root
classifies it (`m-snapshot-read` *Classified roots*). The initial vocabulary is
closed:

```text
stored-data-required-member-absent
stored-data-required-member-null
stored-data-one-wrong-kind
stored-data-many-wrong-kind
stored-data-leaf-undecodable
stored-data-attribute-null
stored-data-family-tag-unknown
stored-data-primary-key-null
stored-data-primary-key-undecodable
```

A non-object Entity document counts as missing at each requested
document-resident member (`m-document-codec`). The physical carrier
adds no issue.

The hydration rule is equally closed:

| Stored state | Root hydration |
|---|---|
| non-nullable, non-`Many` document member absent | hydrate with the normative absence collapse |
| non-nullable, non-`Many` document member JSON null | hydrate with the normative null collapse |
| non-null wrong-kind `One` occurrence | hydrate with the normative occurrence collapse |
| non-null wrong-kind `Many` occurrence, including an array with a non-object element | hydrate with the normative whole-occurrence collapse |
| non-null undecodable document leaf | unavailable |
| non-nullable top-level Entity Attribute absent or null in a document | unavailable |
| family tag matching no concrete subtype | unavailable |
| host-checked null primary key | unavailable |
| host-checked undecodable primary key | unavailable |

Classification never repairs, defaults, substitutes, or fabricates. A root is
hydrated only when every requested value can be produced by an already-normative
collapse; otherwise its data is unavailable.

Delivery may trust a native scalar Column exactly as the database provider
normalized it. Its installed SQL type and constraints are then the admission
boundary: the host neither decodes it through the Neutral Wire Codec nor re-judges
its type, nullability, range, precision, or key status, and a value that could
exist only after those database guarantees were bypassed is outside this read
contract. A host whose representation cannot hold such a value may check the
Column instead, and reports what it finds in this vocabulary: a null as
`stored-data-attribute-null`, and a value the Attribute does not admit or a cell
the provider cannot read as the declared type as `stored-data-leaf-undecodable`.
At a primary-key Attribute these are `stored-data-primary-key-null` and
`stored-data-primary-key-undecodable`. Both hosts conform, so no portable case
states a value that bypassed the database guarantees.

A **host-checked position** is one whose installed SQL type and constraints do not
by themselves establish the managed value. The set comprises an unconstrained
inheritance discriminator, a refinement not expressed by the installed SQL type
or constraint, a temporal end whose native infinity is admitted only as an open
upper bound, an encoded Column whose selected cell is canonical Wire, and every
document occurrence.

Under `Document` translate an absent or JSON-null non-nullable
top-level Entity Attribute to `stored-data-attribute-null`, retaining
the local required-member finding as evidence. Under `Columns` the
database constraint owns the same invariant, which a host trusts or
checks as it does any native scalar Column.

Detection is demand-driven over `m-document-codec` Logical Judging Roots, which
are the same under both layouts. A direct `SqlNull` remains distinct from
`StructuredDocument(document: JSON null)`. Each requested occurrence yields one
logical verdict, a requested descendant is judged only after its carrier conforms,
and deeper wrong-kind or undecodable stored state returns a finding rather than a
strict-decoding failure. Nothing judges an unrequested sibling or descendant, so
layout parity fixes *where* a requested logical member is judged without turning
classification into whole-subtree validation.

Fetched rows of one logical row that a root reaches are compared before any of
their payload is judged, so a root that conflicts (`m-snapshot-read` *Root View*)
refuses as that conflict and reports no stored-data issue. One requested logical
structured value yields one set of findings however many fetched rows carried it.
Equal stored values share that one judgment and its retained evidence (*Evidence a
public issue carries*). Value construction and Wire publication add no stored-data
finding and reject no value judgment accepted.

A write's acquisition can read a row whole while deferring its occurrences
(`m-unit-work` *Retained starting rows*). It judges the row's Attributes as a
read projecting no occurrence judges them, and locates and tags each occurrence
— SQL null, present JSON null, or present content — without examining its
content. Judging those inputs later, from the retained row alone, applies exactly
the classification, construction, findings, and paths an ordinary read gives the
same stored occurrences; only their findings follow the Attributes' in time.

### Evidence a public issue carries

Every issue names the value that was judged, where the provider read one, and
the place it was found. The **rejected stored value** is the provider-normalized
logical value the detecting module judged, captured where that verdict was formed
— before any collapse reduces it — and translated once on the way out:

| Stored shape | Evidence |
|---|---|
| immutable scalar | preserved as it was judged |
| array | an immutable sequence |
| object | a detached read-only mapping |
| stored SQL or JSON null | the ordinary null value |
| a member genuinely absent from a traversable object | the missing-value marker |
| wrong-kind, undecodable, or unknown family tag | the actual rejected value |
| a cell the provider cannot read as its declared type | no rejected value |

The missing-value marker is distinct from a stored null and from every value a
member could hold. A wrong-kind parent container yields one causal issue at that
parent's own place, and its declared descendants acquire none: the container is
what contradicts the model, and no stored state was ever seen for what it would
have held.

The **place** is the entity-relative logical path of that occurrence, keeping
declared member names distinct from array positions. It is empty where the
issue's member already locates the occurrence exactly — a single-valued direct
Entity Attribute under either Storage Layout, an unresolved family tag, and a
whole stored document read in a kind it cannot be read as — and otherwise names
the member sequence, with an array position for each element step, that reaches
the occurrence from the Entity. A scalar collection's issue keeps its own path
under either Storage Layout: the collection's member sequence for a stored value
that is not an array, extended by the failing element's position for an
undecodable element — `("tags",)` and `("tags", 2)` at the top level,
`("lines", 1, "tags", 2)` inside a `many` occurrence. Its member is the
collection's own Attribute or Value Object Attribute, and every failing element
is one issue. Neither a physical Column nor a document name enters the path.

The value and the place are part of an issue's identity: repeated reach to one
occurrence collapses within a root as before, while the same code at another
place, or a different rejected value at one place, remains a distinct diagnosis.
Comparison of structured evidence is structural and insensitive to object member
order.

The rejected value is diagnosis and grants nothing. It is reachable by explicitly
asking an issue for it, and is excluded from default renderings, exception
messages, lifecycle events, SQL emissions, default logging, and automatic
formatting. The place carries no stored state and is outside that exclusion: it
locates the diagnosis exactly as the issue's other locators do. The value never
becomes a cursor, a managed value, a predicate literal, a repair token, or a
storage capability, and passing it to an ordinary write is an ordinary validated
write. The lower wire-codec rejection reason stays unpublished: the
issue codes above remain the whole public classification.

A rejected value is retained for as long as the diagnosis is. Every report of one
judged occurrence, across the roots that reach it and the seams that report it,
shares one retained value.

## Entity State and the Page

An **Entity State** is the judged state of one logical Entity at one lowered
coordinate, together with the findings that judgment produced. It is independent
of any result root and of any published representation. Relationship loadedness
is not Entity State: it belongs to whatever publishes a root, because two roots
may have reached the same row through different requested paths. A published value
retains only the member state and private write-origin state its lifecycle
requires; it retains no Page, Root View, raw provider row, unused stored values, or
other root's relationship view. A node a page-scope read shares across roots
(`m-snapshot-read` *Node sharing*) may hold relationships another root loaded, and
it still retains no Page, Root View, or raw provider row.

Each **fetched row** — one database row as one statement returned it, for one
include position's fetch — has a **row identity**: its resolved concrete
Entity, its family-normalized row key, and the fetch and row ordinal where it
was fetched.
The **row key** is **(entity family, primary key, lowered as-of coordinate per
declared axis)**, degrading to (family, primary key) for a non-temporal entity.
Every fetched row on a Page with one row key forms one **logical row**. An
unreadable host-checked primary key makes the fetched row keyless: it shares
with nothing and is classified at its own result position. A native
primary-key Column is trusted as provider-normalized identity after the
database type and constraint boundary.

The remainder of the fetched row is its exact **stored values**: the resolved
concrete Entity plus the provider-normalized values selected for the Entity's
members, before judgment. Stored-values equality is exact structural equality,
member by member, including stored-document structure and presence. It is
independent of arrival order and Include Path order.

A Publication judging one root compares only the fetched rows that root reaches
(`m-snapshot-read` *Root View*), so one root's reach never extends another's:
unequal stored values reached only by separate roots coexist in the Page. Equal
stored values on a Page establish one Entity State wherever they are reached, and
its findings classify only the roots that reach it. A page-scope read also compares
the fetched rows of the whole Page to decide whether its roots may share nodes;
that comparison refuses nothing, and unequal stored values still coexist across
the roots of a Page that does not share.

A **Page** is the bounded result of one eager read, one paged read, or one
streamed batch. Eager delivery uses one Page for its whole database-ordered result,
and paged delivery one Page for the slice it delivers. A stream drops each
Page before it reads the next. Identity and correlation are judged for every
fetched row; every other member's payload is judged only where a root requests it.

## The shared-lock decision

Delivery decides whether the root's fetch and each fetch at an include position
take the shared row lock before it executes the read's first statement, and
hands `m-sql` that request. A fetch takes the lock exactly when its read carries
a Concurrency Preference and that position's Entity resolves to Locking
(`m-concurrency`), so one read may lock an unversioned position's rows beside a
versioned one's. A read no writable unit of work owns carries no preference and
takes no lock (`m-execution`).

## Whole-result delivery

An eager read has one whole-result publication boundary. It reads and prepares
every result root before any published value or classified root crosses that
boundary. A failure while judging or publishing any later root — including a
Publication's own refusal, such as a Snapshot Fetched Row Conflict
(`m-snapshot-read`), or a lifecycle-state construction failure — therefore
publishes no root. Successfully classified `InvalidData` is a
result root rather than such a failure: a checked eager result contains every
valid and invalid root in result order, and a default accessor reports every
invalid root from that same fully prepared sequence.

Paged delivery publishes its one Page with this same atomicity (*Paged
delivery*). A stream retains the root-local publication boundary stated below: once one root has crossed it, a later root's
failure cannot recall the published prefix. A Shared Graph's roots
(`m-snapshot-read` *Node sharing*) are built together, and each still crosses its
own delivery boundary.

## Streamed delivery

A **stream** is scope-bound, single-pass and forward-only. Deliver
one root at a time with no whole-result accessor. Support streaming
in every representation of the corresponding read.

Each root has one atomic publication boundary. Its whole root-local graph and
classification are prepared before any value for that root reaches the consumer;
failure while preparing it publishes none of that root. Publication of one root does
not wait for a later root, however, so every failure preserves exactly the maximal
prefix already published. This applies whether the failure is a fetched row conflict,
a provider or continuation failure on a later page, invalid-data refusal in the
default view, or a lifecycle failure during publication. The checked view differs
only by publishing classified invalid data in band; both views judge the same root
sequence and retain the same prefix boundary.

A page-scope read completes a Page's Shared Graph before that Page's first root is
delivered, so that root waits for the Page's later roots, and nothing enriches a
root after it is delivered. Failure keeps the maximal prefix all the same. A conflict
or a failed attempt to share leaves the Page to its per-root publication, which
fails at the same root with the same prefix. A classified root publishes when the
delivery reaches it, so a default view builds no classified root past the one it
refuses, and the valid roots after that one are built and never delivered.

The **Continuation Order** is a delivery order over the result
position. Preserve the authored Sort Keys exactly, including omitted
direction and Null Placement. Append the single primary key ascending.
For a milestone-set read (`history` or `asOfRange`), then append every
axis start ascending in canonical rank, Valid Time first, even for
pinned axes. Skip any appended term already named by a Sort Key.

This is total over conforming storage (*Ending a delivery at a tie*).
Capture each ordering expression's database-evaluated coordinate
per root. After the first page, conjoin a seek with the query's own
predicate. Admit exactly roots after the previous page's last **kept**
coordinate, using the emitted NULL placement (`m-sql`).

A coordinate is physical pagination state. Never decode, revalidate,
publish or admit it as a managed value. Use its own equality. A
diagnostic copy is inert and no public constructor can restore it.
Coordinates and rejected-value evidence never substitute for each other.

Delivery is bounded by a **page size** counting root positions. It never bounds
included relationship rows, and over storage the model describes it is a performance
dial and nothing else: changing it changes neither the order roots arrive in, nor
which roots arrive, nor the members, loadedness, identity, or issues any of them
carries. A page-scope read is the one exception, because the Page is its sharing
boundary: page size can change which roots share a node and what a shared node
holds beyond what its position requested, and nothing a position requested.

Apply the `1 + L` statement ceiling per Page. Ask for one extra complete
**lookahead** root unless doing so would exceed the query's `limit`.
When at most one page remains within the limit, request exactly the
remainder, including for locks. Otherwise a full response signals
another page and a short one proves exhaustion.

Drop the lookahead without deep fetch, conversion, classification or
publication. Gather child keys only from kept roots. The next page
reads the lookahead again under its own database view. No terminal
probe is needed. With stable data, `N` roots and page size `B`, issue
`ceil(N / B)` root statements, one for an empty result and none when
the root position has no concrete subtype.

Apply the same capability checks at the same point as whole-result
delivery, including `snapshot-history-includes`.

### Where a stream diverges from a whole-result read

A stream applies the Continuation Order before `limit`. Even an
unordered limit therefore selects the first `n` roots of that order.
An ordinary eager query with no ordering may return an unspecified
subset.

For milestone sets both deliveries publish the same flat sequence
in Continuation Order at any positive page size over stable data.
Never regroup by milestone. Each root has its own milestone pin and
is read-only through every keyed verb. The delivery reports the empty
pin and retains no write evidence. An undecodable edge yields in-band
`InvalidData` without an edge at the database-arrival ordinal in
either checked view. The default view refuses it normally.

Invalid stored data alone never ends checked delivery, even in a sort
key, primary key or edge. Seek by the evaluated coordinate, including
any `NULL` under a dropped constraint (`m-sql` *Continuation coordinates*).
Missing coordinates after execution violate the `m-sql` / `m-db-port`
contract.

### Ending a delivery at a tie

Two roots with one evaluated Continuation Order coordinate indicate
a storage contradiction. Both views follow the same rule.

- **Publish the maximal strictly ordered prefix** of the affected page
  after all earlier pages, in order.
- **Leave both tied roots untouched**. Neither is deep-fetched, converted, classified, or
  published, so the stored-data issues they might have carried never compete with the
  refusal for precedence.
- Then **refuse**, naming the Continuation Order it was measured against, an inert
  copy of the coordinate both roots stood at, and the ordinal — counted from the
  start of the delivery — of the first root it could not deliver.

Refusal follows publication in that order for both views. A throwing view's refusal
of invalid stored data is raised while the prefix is being published, so it arrives
FIRST where both apply; the tie refusal is raised only once the page's kept roots
have all been delivered. Sameness is the coordinate's own rule, over the carriers a
provider produced and normalized once at capture, and is deliberately narrow: under
storage that has lost a constraint a database may treat carriers as tied where this
comparison does not, and detecting that exhaustively is not attempted.

Check ties through the lookahead, including across a page boundary.
Never read beyond a declared `limit` to detect a tie.

### Stability under concurrent writing

Each page takes its own database view. Standalone delivery has no
isolation option. Participating delivery inherits its transaction's
Isolation Level (`m-db-port`). Repeatable Read prevents nonrepeatable
reads across pages but permits phantoms. Shared locks protect rows
already read without stabilizing later pages.

That shared lock is nevertheless mandatory authority for every root a
participating locking page DID read, including its lookahead. The lock is taken
by the statement that selects the page, in every `m-sql` page form, rather than
by an unlocked selection followed by a resolving lock read, so the unit of work
may retain pessimistic write authority from the row it published.

What per-page stability admits is stated against the delivery's **position** —
the Continuation Order coordinate the last delivered root stood at, which is
what the next page seeks from:

| Concurrent change | Effect on the delivery |
|---|---|
| a root inserted behind the position | never delivered — it did not exist when the delivery passed there |
| a root inserted ahead of the position | delivered |
| a root deleted ahead of the position | never delivered |
| a root moved from ahead of the position to behind it | skipped entirely |
| a root moved from behind the position to ahead of it | delivered twice |

Only mutable authored Sort Keys allow a write to move an existing
root across the position. Keyed writes leave primary keys and
milestone edges fixed. The same rules apply when the reader writes.
Never deduplicate across a delivery.

**Delivery is per attempt.** A retry starts a fresh delivery from the
beginning. Nothing waits for commit. Consumer effects must tolerate
the same retries as the surrounding closure.

### What a delivery costs

The implementation-owned working set must be `O(P_B + G_max)`, where
`P_B` is one converted page of size `B` including its fan-out and
`G_max` is the largest single root's published graph. The bound has
no term in total root count `N`.

The bound covers a page's fetched rows and their relationship fan-out, and the
current root's judgment, classification, and published graph with its cycle and
aliasing closure. What a delivery holds for a page does not survive that page, and
what it holds for a root does not survive the delivery's advance past it. A Shared
Graph holds at most one node per logical row on its Page, so it adds nothing beyond
`P_B`, and its values live with their Page rather than with one root: the delivery
holds them until it moves past that Page. Of a page's evaluated coordinates, only
the boundary the next page seeks from outlives it.

Exclude only consumer-retained values, the unit of work's buffered
writes and observations, and database or driver state (including
transaction state, cursors and result sets). Each participating page
still forces the write buffer out before reading.

Constants are language-specific (`m-perf-bench` *Measurement ownership*).
Each implementation must demonstrate independence from `N`.

### The connection a delivery holds

Where an implementation owns connection lifetimes (`m-db-port`), a standalone
delivery may lease one connection **per page**. The lease begins inside that page's
Stream Batch before its first statement and ends after the page's converted result is
ready, before any root from it is published. Every root and relationship statement in
one page therefore observes one connection, while no connection is promised or held
between pages or while caller code processes a published root.

Opening and closing without reading performs no acquisition or I/O.
Connection loss during a page fails it and preserves the published prefix.

Each page's lease is a new acquisition under the delivery's Read Policy
(`m-execution` *Read routing*), so pages may land on different Routes and, on a
reader, observe different replay positions: rows a lagging reader has not yet
applied may be missing, and a delivery may appear exhausted early. Neither route
gives a standalone delivery one snapshot. A page whose acquisition fell back to the
writer did so before it ran any statement, and every later page of that delivery
requests the writer; a participating delivery inherits its attempt's route along
with its connection.

Release capacity for independent work between standalone pages,
including in a one-slot pool. A participating delivery never borrows
a second connection.

A read or page that issues no statement — because its position has no concrete
subtype, or because a paged read starts at or past its declared `limit` (*Paged
delivery*) — keeps every one of these obligations. A standalone one still takes and
returns its lease, and fails if acquisition does; a participating one still
forces out the writes its unit of work buffered before it reads. Issuing no
statement is not connection-free execution.

## Paged delivery

A counted **page** delivers `[offset, offset + size)` in Continuation
Order together with whether another root follows. Slice within the
query's `limit`. Count roots, including each milestone, never children.
Over stable data this is exactly the corresponding slice of a stream.

Apply the whole-result rules for capability checks, atomic publication,
connections, forced flush, lock decisions and write evidence. Authority
comes only from the rows the attempt's own statement reads. Milestone
sets keep their per-root pins, empty delivery pin and no write evidence.

**Lookahead and the next root.** A page asks for its size plus one **lookahead**
root, or, where the declared `limit` leaves no more than a page after the offset,
exactly that remainder, reading nothing the limit excludes. It delivers the first
`size` roots its statement returned, and another root follows it exactly where the
statement returned more than `size`, so a page the limit capped has none after it.
The lookahead root is decided on and dropped: it is not deep-fetched, converted,
classified, retained as evidence, or published. An offset past the end of an
unlimited result issues its statement and delivers no root. A page whose offset is
at or past the declared `limit` issues no statement, delivers no root, and has no
root after it, and so does a page of a position with no concrete subtype; neither
is connection-free (*The connection a delivery holds*).

**No tie rule.** A page captures no coordinate and seeks nothing, so where storage
has lost a constraint the order rests on, two tied roots are delivered in whatever
order the page's statement returned them, and may swap between two reads of the
same page. A page never refuses at a tie (*Ending a delivery at a tie*).

**Stability.** A page is stable within itself and promises nothing across pages.
No pin is held between them: a Latest query reads Latest at every page, and a
caller that needs pages to agree states a finite instant in the query it restates
for each. A root inserted or deleted before the offset shifts every later page, so
across pages a root may repeat or be missed even under primary-key order. A
standalone page adopts its own Model Edition and Read Policy route as any standalone
read does, so two pages may read under different editions, and a retried attempt
reads its page at the same position afresh.

**Locks.** A locking page locks the roots its statement selected — the delivered
roots and the lookahead — and none the offset skipped. The statement that selects
the page takes the lock, as every `m-sql` page form does (`m-sql` *Offset pages*).

**Cost.** At most `1 + L` statements per page. Database work grows with the
offset, since the database still walks the roots it skips. Size and offset are
execution values rather than plan structure, so one prepared read serves every
page of a query.

## Database Calls

Each Page costs at most `1 + L` statements for `L` distinct navigations.
[Deep fetch](m-read-planning.md#deep-fetch-one-query-per-non-empty-fetch)
defines the skipped levels. A root with no concrete subtype or an offset
at or beyond the declared `limit` yields an empty Page with no statements.
Only explicit execution touches the database.

When an Execution Lifecycle Provider accepts the Root Execution, the read
publishes one transient Read activity containing its Database Call children
(`m-execution-lifecycle`). A statement a read does not issue is no Database Call,
and nothing stands in for one. The delivered result retains no trace or lifecycle
record. The portable `then.databaseCalls` oracle and authored statements continue
to pin the `1 + L` ceiling independently of whether observation is installed.
