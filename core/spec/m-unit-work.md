# m-unit-work — Transactions & Unit of Work

The **unit of work** admits writes, coordinates their evidence, finalizes
them into Planned Steps and enforces affected rows. Its planner owns collapse
without an injected batching strategy. `m-execution` supplies step execution,
flush and row acquisition. See [the module graph](modules.md) for dependencies.

## The unit of work

One writable transaction attempt has one unit of work. The attempt owns
the native transaction and its lifetime, including rollback-only status
and first cause. The unit of work consults and can doom that lifetime.
Read-only attempts have no unit of work. Bindings choose boundary syntax.

Buffer writes until one of exactly three **flush triggers**. Every flush
finalizes all pending work, which keeps its authored order (*Authored write
order*), and settles it in one or more stages of that one flush (*Flush
stages*).

- **Read dependency** — flush before serving a dependent read, which MUST
  observe the attempt's own writes.
- **Predicate write** — execute the nonempty readless write at its call,
  after all earlier buffered writes in the same flush (`m-predicate-write`).
  The predicate write itself never enters the buffer.
- **Pre-commit** — flush at the outer boundary. Joins share its buffer and
  add no trigger.

Where the implementation owns connections, acquire one per attempt after
it begins and before opening the boundary. All participating work uses it.
Release it before the attempt finishes, even on retry. Failed acquisition
opens no boundary and runs no callback (`m-auto-retry`).

### No cross-read identity promise

The unit of work coordinates operations and their evidence. It makes no promise
that separate reads of one row return the same instance or distinct instances;
within each snapshot graph, identity resolution belongs to `m-snapshot-read`.

### Single owner

A unit of work has one owner. Sharing one across concurrent tasks is not a
supported access pattern; a Database Root may be shared, and a unit of work may
not.

## Abort

Commit makes writes durable. Abort MUST discard buffered writes unsent,
without a Flush, and roll back all executed writes, including those flushed
for reads. A dependent read before abort sees the writes. A subsequent find
after abort MUST re-resolve against the pre-transaction state. Abort and
failed commit both withhold the callback result.

A failure while a flush **plans or executes** its buffered writes — a refusal
settling any of its stages (*Flush stages*), a database error, an affected-row
shortfall, or a failure applying a completed settled write (*Write Groups*,
below) — **dooms** the attempt before it propagates, whichever operation
triggered the flush. A doomed attempt accepts no further reads, writes, or
flushes, refuses commit, withholds the callback's return value, and rolls back,
even when the callback caught the failure and returned normally; the first
cause is retained. A refusal raised while a write is prepared or admitted, at
its verb, precedes the flush and does not doom the attempt. Neither does a
refusal building or auditing a predicate-selected write's own statement after
its flush executed the writes buffered before it: it fails that flush and
returns none of those writes to the buffer, while a failure lowering,
executing, or enforcing that statement dooms the attempt as any execution
failure does.

## Write instruction vocabulary

Every buffered write is a neutral **write instruction**. The
[write instruction schema](../schemas/write-instruction.schema.json)
defines the three neutral forms.

- **Keyed** — an insert, or a source-authorized amendment, replacement,
  deletion or termination of one object.
- **Target** — a caller-conditioned mutation of one existing object
  (*Target writes*).
- **Predicate-selected** — a readless amendment, replacement or deletion
  (`m-predicate-write`). Only this form embeds an `m-predicate` node.

**How a write instruction spells the Entity it addresses.** Apply the
`m-metamodel` parse rule and `m-predicate` reference resolution to `entity`,
`target.entity` and the Entity prefix of `assignments[].attr`. Accept a
unique bare local name or the canonical spelling. Serialize all three
canonically. Each assignment appends one member name. Its owner must resolve
to the target by identity, so an ambiguous bare name is refused even if it
matches the target's local name.

Two structural rules apply:

- **The instant surface is dimension-explicit.** A Bitemporal write's authored
  Valid-Time lower bound is `validFrom`; bounded writes use `until` for the
  exclusive Valid-Time upper bound. Each authored bound is a finite instant: a
  serialized one is `m-wire`'s `timestamp`, decoded by that codec when the
  document is deserialized, and an unbounded write omits `until` rather than
  stating an infinite one. The Transaction-Time instant is *not* an
  instruction field — it is supplied at flush from the Clock Strategy (ADR 0010),
  so no caller-facing shape can smuggle one in. Compatibility-case `at` is harness
  clock context, not an alias or an instruction member.
- **Observations** attach per materialized row at flush. The instruction
  never carries them. Its rows forbid `observedVersion`, `observedTxStart`
  and `observedValidStart`. A gate's evidence remains framework-owned.

A conforming implementation **MUST** round-trip every canonical instruction
document losslessly (`serialize(deserialize(x)) == x`), the write-side of the
`m-predicate` serde contract. Deserialization judges the document's own grammar;
whether its bounds suit the target is judged when the write is prepared.

A Write Instruction is **buffered author intent** and stays that until flush. It
is never a Planned Step, and a Planned Step is never serialized back into one.

### Serialized write elaboration

A serialized keyed, target, or predicate-selected row, or a
predicate-selected assignment, is structural input, not a planned value. After resolving the exact target Entity and member identity, the
write frontend decodes each non-null authored leaf with
`m-wire.decodeWire(member.neutralType, literal)`. Null is handled by the member's nullability
rule and is never passed to the Neutral Wire Codec. Recursive Value Object
members are traversed by declared structure; opaque Json content is converted as
one `Json` value and is not recursively inferred as neutral leaf types.

Wire failures map to `neutral-literal-type-mismatch`,
`neutral-literal-noncanonical`, or `neutral-literal-out-of-space`, with the
canonical member identity and document path. Structural errors retain
their own rules. Resolved scalar Wire failures do not use `write-value-type-mismatch`.

Every ingress crosses one admissibility judgment. It resolves the target first
and judges whether it admits the write. A target whose
family is ReadOnly admits none, and that refusal precedes every judgment below
(*Writes to a ReadOnly family*). A
predicate-selected write then refuses a versioned or temporal target
(`set-based-write-target-unsupported`, `m-predicate-write`) before anything else is
judged. A keyed or target write is judged for applicability: a temporal
target refuses `delete`; the window must be stated as the verb's form requires,
admitted by the target's temporal profile, and ordered; a non-temporal target
refuses a milestone verb. Only then is the payload judged — a keyed payload's
subtype shape, members, and values, or a predicate-selected write's predicate,
family refusal, and payload: an amendment's every assignment member resolved, in
authored order, before any value is judged, and a replacement's payload naming
declared members only, then completed and judged as every replacement is
(*Source-authorized replacement*). Within a payload its member names — its
subtype shape, then an authored framework-owned or an undeclared member — are
judged before any of its values. A keyed amendment's named
members are assignments, including in its `amendUntil` form. Assigning a
[framework-owned member](m-metamodel.md#attributes-and-primary-keys) — the optimistic-lock
version or an As-Of Axis endpoint — **MUST** be refused during preparation as
`framework-owned-member-assigned`, regardless of its value. This does not
refuse framework-computed values carried by internal Planned Rows or treat
`validFrom`, `until`, or target revision arguments as row assignments.
A name that resolves to no member the target declares or inherits is refused
as `write-name-undeclared`. Assigning the primary key or a read-only Attribute
is refused as `write-attribute-not-assignable`, regardless of its value: the key
addresses the object a write changes, and a read-only Attribute is immutable
once inserted (`m-descriptor`).
A payload is the members one write states, and preparation judges it into the
managed row the write carries. A keyed or target payload's primary key
addresses the object it writes, and is the first of its values judged, before
any other member's value. A complete payload — an opening's (`insert`,
`insertUntil`) or a replacement's, keyed, target, or predicate-selected — then
has its other values judged in declaration order, a missing required member and
an inadmissible value found in one pass and the first one met refused; an
opening's key is content its Entity may allocate rather than an address, so an
opening is judged in declaration order throughout. A partial payload — an
amendment's assignments, or the identity a destructive write addresses — has its
other values judged in the order its author states them, each assigned member's
assignment rule before its value. A destructive payload states its key alone,
and any other member it states is refused. A payload is judged in that order on
every ingress, whatever order it states its members in.
Serialized input is decoded as above; typed input applies
`m-core.coerceNeutralInput` followed by managed membership and retains
developer-facing mismatch errors. The policy follows from the ingress, never from
the runtime carrier a value arrives in.

A target instruction is judged in its own fixed order: its target,
verb, and window first, as above, except that a key it omits or states as null
names no object and is refused — omitted as `write-key-absent`, null as
`write-required-attribute-missing` (`m-pk-gen`) — once the target is admitted
and before its verb is weighed; then its revision
arguments against the target's revision kind — an unversioned Non-Temporal
target, which has no revision kind, is refused before any argument is weighed,
and otherwise stating both is refused first, then a misstated kind, then a
missing one, then a value of the wrong type; and only then its payload, whose
key names the object. An amendment's every other member is judged as an assignment, and a
replacement additionally states every writable member: an omitted required one
is refused, an omitted nullable one is written empty, and an omitted `many` the
empty collection. A deletion or termination names the key alone, and any other
member it states is refused. A missing revision is therefore heard before an
undeclared member, and an inadmissible window before both.

A prepared write retains no authored scalar literal or unresolved instruction
field, and omission and nullable assignment stay distinct. A write keeps what its
verb received: mutating an authored input after the verb returns changes nothing
the write stores or selects. Whether a target write assigns, replaces, or
destroys follows from its mutation, never from its row.

### Writes to a ReadOnly family

After resolving the target, refuse any write to an effectively ReadOnly
family as `read-only-write-target` before judging anything else. This
includes empty amendments and all mutations at every family position.
Use the root's mode (`m-inheritance`). Earlier ingress checks of arguments,
source shape, provenance and pins, and target resolution failures keep their
order.

This preparation refusal admits no evidence, buffers or flushes nothing,
issues no SQL and leaves the attempt usable. Reads are unaffected. Stored
state for these families is established outside modeled execution.

### Write value provenance

Provenance decides which keyed verbs accept a value. Edits determine
what it assigns. One **framework-managed source** comprises a managed value
lifecycle over one store, across its connections, scopes and transactions.

**Publication provenance** records the concrete Entity, source Pin and
result root's conformance at publication. It identifies values a source
published from valid Entity State, including standalone and read-only
results. It is independent of write authorization.

**Read Evidence** is the opaque record a read of a **writable transaction
attempt** attaches beside that provenance, by which a later write finds what that
read observed. Read Evidence is an implementation-private selector for evidence;
it is not itself a State Observation, a lock, a database gate, or write authority,
and a value carrying it must still satisfy the Effective Concurrency Strategy's
evidence rule. A standalone read and a read-only transaction attach none: they
collect no observation, participation, predecessor row, or raw document for a
write *Current-attempt source admission* would refuse anyway, and a value they
published is refused there for having no Read Evidence of the writing attempt.

Publication of diagnostic data is not source admission. A hydratable node
exposed inside a classified result root (`m-snapshot-read`) is treated as
**NotStored** by keyed amendment and replacement verbs: no valid managed read
source produced it for writing. This applies to every node in the classified
root's graph, including a node whose Entity State is also reached by
a separate valid root. The separate root-local node is a stored value and may
carry its own Read Evidence; the classified root's node may borrow neither.

Before deriving any row, distinguish values produced by this source, another
managed source or no valid managed read. The closed neutral refusal set is

```text
WriteValueRefusal = NotStored | AlreadyStored | ForeignLifecycle
```

- **NotStored** (`write-value-not-stored`) — an `amend` / `amendUntil` /
  `replace` / `replaceUntil` verb was
  handed a value **no valid** managed read admitted as a keyed source. No source
  provenance establishes a stored row for it to address, so the refusal names the
  `insert` verb as the one that accepts it —
  **unless the value carries the authority of an insertion still standing in the
  writing unit of work** (*Insertion authority*), in which case it is accepted
  and revises what that insertion opened.
- **AlreadyStored** (`write-value-already-stored`) — an `insert` / `insertUntil`
  verb was handed a value produced by a read through **the very source this verb
  writes through**. That value already denotes a row that source stores, so the
  refusal names the `amend` verb.
- **ForeignLifecycle** (`write-value-foreign-lifecycle`) — the value was produced
  by a read through some **other** framework-managed source than the one this verb
  writes through. Both families refuse it, including when that other lifecycle
  reads the same store: a value's stored counterpart is only the one the writing
  source itself produced, and no verb may treat another source's value as its own.

How a source retains provenance is implementation-defined. Refusal stops
before row derivation, buffering, planning or database access. An insertion
does not change provenance. Check its authority on the value itself before
deriving a row, never by matching keys. Without authority a value no read
produced remains NotStored even if it cannot supply a row (*Keyless drafts*
has its own earlier check).

An unchanged source is still eligible for amendment. Once admitted, an
amendment assigning nothing claims and buffers nothing, issues no statement
and raises nothing.

The `delete`, `terminate`, and `terminateUntil` verbs derive an identity row alone
and take no position on provenance; nor do target write verbs, which address
their object by key (*Target writes*).

### Insertion authority

An **insertion-authorized write** is a write of an object this unit of work
inserted, authorized by that insertion rather than by a read. Successful
admission of an insertion grants an **authority** that belongs to the source the
insertion was stated through — the value a typed insert answered and every value
derived from it afterwards, or the node a document insert answered —
and is compared by identity alone: an equal key, physical address, or Transaction
Instant never stands for it. A value derived before the admission, a value built
independently with the same key, and a plain or serialized copy of a source carry
none; a refused admission grants none. The authority is private to its source and
outside its members, so no data conversion can manufacture it. A value a read
produced keeps that read's own evidence whatever this unit of work inserted.

An insert answers its source at the call, as an immutable keyed value of the
inserted Entity, while its row stays buffered. A typed insert of a supplied key
answers the value it took; one whose key it allocated (*Keyless drafts*) answers
a new value holding exactly the row it opened, its key included. No flush writes into an answered
value: a version or temporal endpoint the flush stores stays absent on it, and an
ordinary participating read observes the stored state. An edit of an answered
value derives a new value and leaves the answered one as it was; neither carries
Read Evidence for what the edit wrote.

The authority survives flushes and joined scopes, and ends with the attempt:
commit, rollback, and every retry end it, so a source carrying an earlier
attempt's authority licenses nothing. Within an attempt it ends when everything
the insertion opened has been removed (*Rows the attempt opened*), and a later
admitted insertion of the same object grants a fresh authority that no earlier
source shares. Completing a write it licensed spends nothing of it.

Every write the authority licenses on a Bitemporal object starts at the
insertion's own authored Valid-Time start — its **anchor** — however its
coverage has been edited since; a bounded write states only its exclusive end,
which must follow the anchor. The write requires current coverage at the anchor
and never shifts it: a write over an anchor a pending write of the object already
destroyed is a resurrection, refused at the verb, and a stored anchor that no
current row covers when the write executes fails it as a missing target, which
dooms the attempt.

While the insert is pending, the writes it licenses compose over the coverage it
opens wherever their authored order lets them combine (*Same-transaction write
coalescing*). Once a flush has executed it — or an earlier stage of the same
flush, for a write kept apart from it (*Where a combined write stands*) — the
same writes transform the stored rows: the object's current coverage from the
anchor is read inside the flush — under the shared row lock where the
Entity's Effective Concurrency Strategy is Locking — and every row the attempt
opened is revised or removed in place (*Rows the attempt opened*). A versioned
Non-Temporal row advances from the version the attempt's own writes left it at,
which needs no read. Such writes compose with observed writes of the same object
in authored order — over unequal windows on a temporal object, and at one claim
scope on a Non-Temporal one — each keeping its own anchor or source condition;
completion treats the observed sources as *Observation ownership and lifetime*
states, and spends nothing of the insertion's authority.

A further insertion of an object is a repeat, refused as **AlreadyStored**,
while anything an admitted insertion of it opened is pending, or is stored and
not removed in full by the writes pending beside it. Once everything those
admissions opened has been removed — or the pending writes remove all of it — a
fresh insertion is admitted. Removing only part of the coverage, or an interior
gap, removes nothing in this sense.

A row stored before the attempt may likewise be removed and its key inserted
again, on a Non-Temporal, Transaction-Time-Only or Bitemporal Entity alike. An
insertion is a **reinsertion** while a pending write removes any of its object
under its Inheritance Family's primary key: a deletion or termination of a
stored row, a removal of what an earlier insertion opened, or, on a Bitemporal
object, a termination of any of its coverage, whatever that write's window and
the insertion's. A reinsertion follows that removal as every write of one
object follows an earlier one (*Authored write order*), so the removal precedes
it whatever the batching. A failed removal or reinsertion dooms the attempt. A
temporal removal and its reinsertion share the attempt's Transaction Instant, so
the milestone closed and the one opened meet. A versioned reinsertion starts
again at the first version (`m-concurrency` *Version arithmetic*).

### Keyless drafts

A value whose `key-sequence` key was never set is a **keyless draft**
(`m-pk-gen`). It names no object, so only an insert accepts one. The insert
prepares the row in full first, then allocates the key and states it in the
row, then admits the row under the object that key names: a row preparation
refuses spends no key, and an allocation that fails buffers nothing and grants
no authority. The answered value carries the allocated key and the insertion's
authority; the draft is left as it was and carries none, so each insert of it
allocates afresh.

Every other keyed verb refuses a keyless draft as `write-key-absent` before
anything else about it is judged — its provenance, its verb and window, and its
payload — so no refusal of it spends a key. A target write refuses one as it
refuses any key it omits, once its target admits the write (*Serialized write
elaboration*). A predicate-selected write states no value and names no object,
so it never allocates.

### Current-attempt source admission

After provenance checks, source mutations (amendment, replacement,
deletion or termination) require the current writable attempt's Read
Evidence or standing insertion authority under either strategy.
Joins share the attempt.

- Refuse a standalone, read-only or earlier attempt's read at the verb as
  `write-evidence-unavailable` before buffering or database access. Replay
  never refreshes a captured value. A caller may state an earlier revision
  through a target write.
- Participating reads must also establish the lock or observation required
  by `m-concurrency`. Evidence reaching no state the attempt still protects
  fails with `write-evidence-consumed` (*Observation ownership and lifetime*).

Check admission even for an empty amendment, then drop it. Nonempty
mutations buffer and return no value. Only inserts answer a keyed value.
Read explicitly for saved state.

### Version values are framework-owned

A versioned `UPDATE` or `DELETE` requires the starting version licensed
by its authority:

- For a read source, use the version this attempt observed or the one
  its completed writes advanced that observation to.
- For an insertion source after flush, use the version the attempt's
  own writes left on that row.
- For a target write, use the caller's stated `ifVersion` precondition
  (*Target writes*).

Never accept an assigned or reconstructed version in the row. An
observation-requiring write without authentic evidence fails at
settlement before DML as a **read-before-write** error. Under Optimistic
gate on the starting version. Under Locking use the required participation.
Advance on update under both strategies (`m-concurrency` *Version arithmetic*).

### What licenses a Locking write

Observation-requiring writes need the same observation under either
strategy. Under Locking the shared lock taken by the observing read
licenses the ungated write. The observation itself supplies the address
of the locked milestone. No separate license or read identity is needed.
Different as-of coordinates selecting one milestone supply equivalent
evidence. A finite Transaction-Time pin is refused before planning
(`m-temporal-write`).

### What a locking read observes

Every observation a locking read returns **MUST** describe the physical row
state protected by its lock: payload, revision evidence, and continuation
coordinates remain coherent even when the locking read waits behind an updater.
This requirement also holds at Read Committed; safe observed writes do not
require a stable transaction snapshot. Read Committed may change result
membership between statements or streaming batches. A row that ceases to qualify
may be excluded, including a temporal milestone whose concurrent close changes
its physical key, without discovering its successor in the same statement.
Repeatable Read provides a stable transaction snapshot; a conflicting
modification follows the serialization-failure and whole-attempt retry rules
(`m-auto-retry`).

### What one temporal observation locks

Each selected milestone locks exactly its physical row. This grants no
protection over the rest of the key, chain, edge or Provenance Lineage.
Observe every rectangle a mutation can change. Read any additional ones
inside the flush, taking the shared lock on each under Locking
(`m-temporal-write` *Observed writes span their requested extent*).

A historical Transaction-Time read locks the historical row it selects,
which no current close addresses. A finite Valid-Time pin can still select
a writable current Transaction-Time row.

### Source-authorized replacement

A keyed `replace` / `replaceUntil` states the complete writable state of the
object its source addresses, under exactly the authority an amendment of that
source would have: the source's current-attempt read evidence, or the standing
authority of an insertion it carries (*Current-attempt source admission*), and
on a Bitemporal object the start that source names. Provenance, pins, evidence, continuation, and
invalidation follow the amendment's rules unchanged; the write takes no
condition or start of its own.

Every replacement, source-authorized, target, or predicate-selected,
states the same **completed writable state**. Each writable member it omits is completed rather
than carried forward: an omitted required scalar or single value object is
refused, an omitted nullable one is written null, and an omitted collection is
written empty. Nothing is filled from the source's evidence or any predecessor;
the state excludes framework-owned revision and temporal members, read-only
members other than the primary key, derived inheritance metadata, and
relationships, whose loadedness never changes it. The key addresses the object
and is never assigned; a predicate-selected replacement's predicate selects its
rows, so a key its row states addresses nothing and is never written. A replacement whose completed state equals what a
milestone holds keeps that milestone exactly as an equal amendment does
(`m-temporal-write` *Unchanged milestones*).

The replacement intent belongs to the verb, so it survives every admitted write
and composition a write travels through — an observed, insertion-authorized, or
target write, and the composition of a pending insertion — whatever
authorized it. On a Bitemporal object a replacement establishes its state over
its whole window: rows it reaches take the completed state, and every part of
the window no current row covers opens with it (`m-temporal-write` *Observed
writes span their requested extent*). Authority comes first: a source whose
evidence or insertion authority fails opens nothing, so a replacement is never
an upsert, and existing-row proofs still do not coordinate concurrent creation
inside a gap: storage refuses an overlap where the table carries the exclusion,
and elsewhere it can be left as invalid overlapping coverage (`m-temporal-write`
*Concurrent creation in gaps*).

### Target writes

A **target write** addresses one existing object by key under a starting
revision from an earlier query, stated independently of payload and Read
Evidence. Source-authorized writes state no condition.
A versioned row requires `ifVersion` and a temporal one `ifTxStart`.
A replay restates the same revision. Neither a later read nor source authority
can replace the condition. An unversioned Non-Temporal object has no revision
and admits no target write. Selection by predicate remains predicate-selected
even if it identifies a single key.

Amendments assign only named members. Replacements use *Source-authorized
replacement*'s completion rules. Deletion removes a Non-Temporal object and
termination ends temporal coverage. None creates an object. Each buffers and
returns no value.

Only an amendment naming nothing beside the key is empty. Drop it after
validation without checking existence or revision, accessing the database
or affecting pending work. A nonempty amendment or replacement carries
**revision intent** through composition. Advance a versioned row even on
equal assignment. Keep unchanged temporal milestones under the required
guard or lock (`m-temporal-write` *Unchanged milestones*).

A Transaction-Time-Only write has no Valid-Time window. Under Optimistic
it settles at planning without reading if it needs only the key and stated
start, as for termination. A Bitemporal write states `validFrom` and
optionally exclusive `until`. The stated revision applies only at
`validFrom`, which may be inside a rectangle. Read missing coverage at
flush and refuse a missing or revised starting row as a failed precondition
before executing any step of that write. Amendment spans existing coverage and
replacement also fills gaps
(`m-temporal-write` *Target writes span their requested extent*).

Submission follows the target Entity's Effective Concurrency Strategy:

- **Optimistic** — nothing is read. The stated version becomes the write's gate,
  and a shortfall against it is a **failed precondition**. A temporal write's
  stated start gates its starting row, and only that row's shortfall is the
  failed precondition; a later row's gate binds its own Transaction-Time start,
  and its shortfall is an ordinary conflict.
- **Locking** — after the write is judged compatible with the object's pending
  writes, the participation it needs comes from a pending write of the same
  stated state, else from a live read of exactly that state this attempt holds
  under its shared lock and no completed write of it has changed since, else
  from one **acquisition**: a point
  read of the stored row under the shared lock (*Row acquisition*) that executes no
  pending write and publishes nothing. The stated revision is compared with the
  row that acquisition holds; a row standing at another revision, or no row, is
  a failed precondition refused at the call, leaving the pending writes as they
  were, and more than one row is Cardinality Corruption. The write itself is
  ungated. A temporal target's state is the milestone its stated start and its
  `validFrom` name, so a live read hits only where `validFrom` is that
  milestone's own Valid-Time start; a pending write of the object over exactly
  the same window, which admission required to start from the same state,
  always stands in, while one over a disjoint window starts elsewhere and does
  not. A live read is a stand-in an implementation **MAY** use and need not:
  where none stands in, whether its values are gone or the implementation
  acquires regardless, the acquisition runs, so a Locking target write's Database
  Call count can vary with whether a source is still live.

  The acquisition's cardinality is decided before any row it returned is
  judged. Once its read has executed and its rows are assembled, more than one
  row is Cardinality Corruption naming the exact count, raised after the read
  completes and without judging any of those rows' stored data, so an invalid
  row among them is never what the caller observes instead. No row needs no
  judgement either. Only a unique row is judged — invalid stored data in it is
  refused as any read refuses it (`m-read-delivery` *Invalid stored data*) —
  and its stored revision then decides the precondition. A failure executing the
  read or assembling its rows still precedes the count.

  A Non-Temporal target's acquisition judges no Value Object occurrence: what it
  establishes is the row's presence and revision.

  A temporal target's acquisition reads its row **whole**, every Value Object
  occurrence and the raw Structured Column included, so the write's range can
  reuse that row as coverage (*Retained starting rows*). The call still judges
  only what a read of the row alone judges — its Attributes; each occurrence is
  judged at the write's execution turn, if the row is reused at all. The wider
  read is the one place a failure can move earlier: a database or driver failure
  producing an occurrence's column is the acquisition's, at the call.

A failed precondition is the caller's: re-running the transaction re-states the
same revision, so it is **never retried**, and no diagnostic read distinguishes
a deleted row from a revised one. A failure at
flush dooms the attempt like any other execution failure.

An object this attempt **admitted an insertion** of is refused to every
nonempty target write, before and after a flush, whatever became of
the insertion, as a write-evidence failure tagged **`write-evidence-inserted`**:
until commit, it is written through its insertion's source or a fresh read. The
attempt keeps that admission for its whole life for this reason alone (*Rows the
attempt opened*). An object the attempt only rewrote is no
insertion, and a later transaction addresses a committed insertion like any
other row.

### Retained starting rows

A temporal target's Locking acquisition keeps the row it read with the write as
**pending data**, not evidence: its Attributes judged, its Value Object
occurrences pending, its raw Structured Column beside them. The row names the
exact milestone it is, by its own coordinates rather than the caller's
`validFrom`, and the attempt's count of completed changes when the read ran. It
grants no authority — the condition the call proved stays the caller's — and it
is no observation: no write is admitted on it.

When the write's range reaches its turn — or its acquisition span's first
write's turn (*Shared coverage acquisition*) — the row is **current** if no settled
write completed since its read has changed that exact milestone (*Write Groups
complete before later work runs*) — even one that kept its address and
revision. A write that kept the milestone unchanged, or changed other states, does
not make it stale. A current row
is **completed** — each pending occurrence judged as an ordinary read judges it,
with no statement, Database Call, or activity, and a finding refusing the write
at that turn — and joins the range's coverage exactly as a row its coverage read
returned would. A row no longer current is discarded without being judged and
the coverage it held is read instead; the caller's condition is still judged,
against the rows the range binds. Under Optimistic nothing is retained, since
no acquisition runs. A retained row is released once its range has reused or
discarded it, and with its write wherever the write itself is dropped.

### Row acquisition

A write that must read existing rows before it can be settled reads them through
one **row acquisition** port this module declares; the execution runtime
implements it (`m-execution` *Row acquisition*):

| Request | What it reads | When |
|---|---|---|
| **Target** | the one row a Locking target write addresses, at `validFrom` for a Bitemporal target, when no pending write proves it and no live read stands in; a temporal one whole, retained with the write | when the write is buffered, with no force-flush |
| **Coverage** | the current milestones of one or several objects overlapping the parts of each object's window no row it holds covers, in statements naming a bounded number of object/part terms each | when the flush reaches the deferred settled write, inside that flush; within an acquisition span, between the span's first write's turn and each write's own (*Shared coverage acquisition*) |
| **Completion** | nothing: the retained rows of a deferred settled write that are still current, each occurrence the target read left pending judged as a read judges it | when the flush reaches that write, or the first write of its acquisition span, before any of the span's coverage is read |

Where a write reads nothing, it acquires nothing: a predicate write is readless
(`m-predicate-write`).

A target read exists only under Locking and always takes the lock. A coverage
read takes it exactly when its range is ungated, the other half of the gate
decision settlement made for that range.

## Write finalization

### The Write Planner

One **Write Planner** turns a flush's buffered intent into finalized semantic
steps, for one accepted Metamodel. Planning issues no statement and reads no row,
and reaches the clock only through the attempt's lazy Transaction Instant.

**Attempt Ownership** is what the attempt's own successful settled writes opened
(*Rows the attempt opened*) and left for its temporal sources (*Observation
ownership and lifetime*). Planning reads it to decide what a temporal mutation
does to its predecessor and which of its sources continue; it never changes it.

Planning places a flush's writes in Write Batches and cuts them into stages
before it settles any (*Authored write order*), then settles each stage once
every earlier one has completed, under the Attempt Ownership they left (*Flush
stages*). Each stage's resulting **Write Plan** is execution-ordered, and its settled writes carry
the source evidence of **every** write admitted against
existing state — a write coalesced into another, superseded, or overwritten by a
later composed assignment included (*Observed-State Coalescing*). A write keeps
its source condition whatever happens to its values, so a settled write whose
surviving assignment came from one source still carries every source composed
into it, even when it emits no statement, and each such source stays live until
that settled write completes. Work that stated nothing against existing state —
folded into a pending insert, cancelled against one, or an amendment assigning
no member — carries no source.

A predicate-selected write is planned apart, as the one Planned Step its readless
statement executes as — unversioned, expecting any count, an update decorated once
by the configured audit — and publishes no settled write, completion, or Write
Group.

A buffered write against existing state settles against the observation resolved
from the value it was authored from; planning never searches for one.

Every flush of a unit of work plans under the accepted Metamodel that unit opened
with, and a joining invocation plans under the unit it joined. A re-executed
attempt opens a fresh unit of work and may adopt another accepted Metamodel.

The term **step** is reserved for one logical Planned Step.

### The planning pipeline

How planning is organized is private. Coalescing happens as each write is admitted
(*Same-transaction write coalescing*). **Write Settlement** is the part of
planning that turns the ordered surviving writes into Planned Steps, validating
each write's observation as it settles that write. These orderings are normative:

- **Coalescing and no-op elimination precede time.** Work that cancels or nets to
  zero never consults the Clock Strategy.
- **Observation validation precedes gate rendering.** A required observation that
  a surviving write lacks is a planning error, never a value that reaches
  lowering. A gate binds evidence about the row its write addresses, never about
  another.
- **Temporal expansion follows placement.** A surviving temporal mutation stays one
  indivisible write through placement and collapse and expands at its
  already-decided position (ADR 0045), so its own steps hold its closes ahead of
  its successors. In a Write Group of several settled writes, other objects' steps
  may also come between them.
- **Audit follows topology and precedes realization and lowering.** Audit
  reads each produced row's Row Origin and each close's Close Cause and adds
  ordinary planned values; it changes no topology, target, gate, or affected-row
  policy, and emits no SQL. Every row a write produces — a new lineage's
  opening, or a successor carried or changed from its predecessor — is
  **finalized once**, before
  settlement chooses whether it is inserted or revises a row the attempt owns,
  and every value finalization adds is an executed assignment of the row
  (`m-planned-step` *Write Rows*). Each Non-Temporal update, keyed or readless, and
  each emitted close is **decorated once**; neither needs a complete row. A
  guard, a removal, a delete, and a milestone kept unchanged store no
  represented value and are not audited. The audit-neutral default answers each
  input itself without resolving the Transaction Instant (ADR 0071, superseding
  ADR 0037).

### Write Plan and Planned Steps

A **Write Plan** is the execution-ordered result of planning one stage of a
flush (*Flush stages*): its Write Groups, its deferred settled writes, and every Planned Step that survives
coalescing, cancellation, and known no-op elimination, with temporal topology and
correctness semantics already decided. Complete cancellation or no-op elimination
leaves nothing to execute.

A **deferred settled write** is the one exception to fully expanded topology. A
temporal object's observed writes whose requested Valid-Time range reaches
current coverage no planning input observed (`m-temporal-write` *Observed writes
span their requested extent*) finalize to their meaning — the composed
assignments over that range, the source conditions, and the resolved instant —
together with the one coverage read that range needs. Such a settled write
carries no planned step. By the time the flush reaches
it, the unit of work has acquired the object's current rows over the range not
already covered (*Row acquisition*) — at that turn, or earlier through its
acquisition span's shared reads (*Shared coverage acquisition*), inside the
flush either way and under the shared lock when the effective
strategy is Locking — and at its group's turn it binds those rows, or the
absence of any, with the observed ones into the write's physical steps, before
any step of the Write Group it runs in executes. Temporal meaning,
concurrency, and gates are fixed when planning returns, and binding never
recaptures the instant or consults the model: only the physical enumeration
waits, for the rows read and for the Attempt Ownership and source continuation
every earlier Write Group published.
Binding audits each row it produces and each close it emits once, as audit
does for a write settled at planning, changing no topology or gate. A range
whose observed rows already cover it
settles at planning like any other write. A target temporal write is
such a range whatever it composes with, unless observed rows of its
composition cover its window, or it needs nothing of its current row but the
milestone its caller states (*Target writes*), when it settles at planning
from that milestone; its meaning also carries the caller's starting
condition, which binding judges against the rows read before any step exists,
and a replacement's extent, whose uncovered parts binding opens. Its meaning
carries, too, the starting rows its callers' Locking acquisitions retained
(*Retained starting rows*): one still current when its coverage is prepared is
completed and reused as coverage, a stale one is discarded unjudged, and only the parts
of the window neither those rows, the observed originals, nor the current rows
the attempt holds for a continuing source (*Write Groups complete before later
work runs*) hold are read; a
part that read finds nothing in is a gap, read once, and a rectangle created
concurrently inside a held row's interval is not reached (`m-temporal-write`
*Concurrent creation in gaps*). Each caller's start holds
only where a current row stands at the stated start, literally, or continues
through a row an earlier stage of the same flush changed (*Flush stages*); any
other caller's start is a failed precondition.

Each settled write — one keyed write with its expanded temporal topology, or
one collapsed write (*Collapse is a membership decision*) — retains its own completion facts, produced values like its steps,
and executes in exactly one Write Group: the plan's group holding it, or, for a
deferred settled write, the group its binding forms.

### Write Group formation

A **Write Group** is a run of settled writes that execute and complete together.
A stage's Write Plan holds its Write Batches in order (*Write batches*), and
consecutive batches may share a group. Which writes share one is the
implementation's, within these rules:

- A group holds settled writes of consecutive batches, in batch order, and never
  two writes of one object under its Inheritance Family's primary key, so a
  later write of an object observes the completion of the earlier. A stage
  writes each object once (*Flush stages*), so its groups meet this rule by
  construction.
- Within a group every effect — each step that is not an insert — precedes every
  insert, and each write's own steps keep their order. Once a group holds a write
  that inserts rows of its own, it therefore takes no further write of existing
  state, so no effect runs ahead of an insertion it may follow. A Bitemporal
  opening whose composed writes reach stored coverage past its window
  (*Same-transaction write coalescing*) counts as both. A successor that a write
  of existing state opens is no insertion here: no later write of the group
  depends on it.
- A deferred settled write joins no planned group. A run of deferred writes of
  one batch forms acquisition spans between groups (*Shared coverage
  acquisition*).
- Effects keep the order of their batches. On a dialect with array parameters,
  keyed effects of distinct objects of one batch that share a step kind, Entity,
  key, assigned members, gate kind, and As-Of Axis ends apply as one grouped
  effect (`m-sql` *Grouped effects*), each enforced against its own count,
  unless a write's own step order or an effect keeping its authored place
  separates them. Effects of different batches never share one.
- An update assigning a member of a declared unique key other than the primary
  key (*Unique values a write takes and releases*) keeps its authored place among
  the effects of its batch, since a unique value one object hands another must
  be released in authored order.
- Inserts keep the order of their writes. Adjacent inserts of one Entity may
  join one statement whichever batches they come from, so successors and new
  rows can share an `INSERT`.

A group's size is bounded, and no smaller than an acquisition span's bound
(*Shared coverage acquisition*), so a group's inserts wait behind the non-insert
steps of a bounded number of settled writes, however many the flush holds. Within
that bound, writes of distinct objects adjacent in one batch, or separated only by
writes with no step, share a group wherever that lets their effects apply as one
grouped effect or their inserts join one statement
(`m-sql` *Batched insert / update*). Writes that another write's steps separate
need not share one, so the statement count of a flush interleaving unlike writes
within a batch is the implementation's. Above the bound, like effects split
across groups, so a flush's statement count there is the implementation's too.

Beyond these rules, the order of effects of distinct objects of one batch is not
promised.

### Write Groups complete before later work runs

Execute the Write Plan in order. Bind every deferred write of a Write
Group before executing any of its steps. Hand the steps to the
step-execution port as one sequence and enforce each effect. After all
succeed (immediately for a group with no steps), complete the group's
writes synchronously in order before binding or executing later groups.
Every later read and write sees the resulting observation invalidations,
source continuations, advances and endings, and row ownership. Within an
acquisition span a later coverage read can precede an earlier group's
completion (*Shared coverage acquisition*).

A deferred settled write's changed states, removals, and openings are those its
binding produced. A milestone a settled write kept unchanged (`m-temporal-write`
*Unchanged milestones*) is
no changed state, even where a guard executed for it, and derives nothing a
later settled write relies on: it still stands. A Non-Temporal update or
deletion changes the state it addresses — a versioned row's observed state, or
an unversioned row's object, which observes no state — whether or not its
values equal what was stored; an update of a versioned row advances that state
to the version it writes, and a keyed deletion destroys every object it
addresses, all of a collapsed write's included (*Observation ownership and lifetime*).
A predicate-selected write is no settled write: it identifies no object and
publishes none of these.
A row removed and reopened at one physical address remains owned, and an insertion
whose last tagged row the settled write removed still stands when a row the
settled write opened is tagged with it. A failed group, or a group one of whose
writes did not bind, dooms the attempt (*Abort*).

A completed temporal settled write also records, for each predecessor it
transformed that a temporal source still reaches — an observed state some live
source value or pending or planned write still shares, or a row an earlier such
record reaches — the current rows it derived from that predecessor and the part
of each the predecessor's sources reach: the whole row, or only their own part
of a row merged from several predecessors' successors (`m-temporal-write`
*Merging produced successors*). A row a later settled write derives from such a
row carries each of the same sources over the part of it that came from their
part, and none over the rest, however many unobserved rows lie between it and
the state a source observed; a target-addressed write carries them like any
other, though it starts none of its own. A merged row may carry several
sources, each over its own part. Its guarded effect, or the shared lock it
held, protects what it derived: no other writer can have changed a row the
attempt opened. The same completion holds the complete stored state of each
current row such a part reaches, exactly as its execution persisted it, until
a later completed write derives from, removes, or replaces that row, or until
no part it holds describes a live observation, whichever of that observation's
sources still continue. Reading a row holds nothing, and neither does a
write no source's continuation needs. A later write through a continuing
source binds to those rows without reading them again or taking another lock;
coverage no held row covers is read as any range reads it (*Row acquisition*).
These records serve every later submission of the attempt, whatever flush it
reaches; nothing releases them at the end of a flush, and the attempt's end
releases them all.

### Shared coverage acquisition

An **acquisition span** is a bounded run of one or more consecutive deferred
settled writes of the plan, each naming its one complete Object Key, whatever
its Entity's temporal shape or the verb that wrote it. Its writes belong to one
Write Batch (*Write batches*), so they target one concrete Entity — one key
attribute and one member selection — and each names an object no earlier write
of the span names under its Inheritance Family's primary key; either all take
the shared lock their coverage read takes under Locking or none do. A span
never skips a write: any Write Group, a deferred write of another lock
requirement, the end of its batch, or the bound, which is the implementation's,
ends it, and the next deferred write starts another.

Whenever the first remaining write is ready, bind, execute and complete
the maximal ready prefix as one Write Group before reading another
statement. Never delay a ready group to enlarge it or read coverage of
an object before an earlier write of that object completes.

When the flush reaches a span's first write, the unit of work, before binding
any write of the span or reading any of its coverage, completes every
still-current retained starting row of every write in the span and discards the
stale ones (*Retained starting rows*), then determines each write's uncovered
parts once. A Bitemporal write's uncovered parts are the Valid-Time intervals of
its window no row it holds covers; a Transaction-Time-Only write has one part,
its current row, uncovered unless a row the unit holds — retained or observed —
is it. It reads those parts in shared coverage statements (`m-sql` *Requested
ranges*), packed in the span's write order, a Bitemporal write's in Valid-Time
order. A write is **ready** once every statement naming its parts has
succeeded, whatever those statements returned; a write with no uncovered part
needs no statement, takes no lock, and is ready at once. Before reading each
statement, the flush binds every leading write of the span that is ready as one
group, then executes and completes it; a ready write never passes a write
before it that is not. A statement is read only while the span's next write is
not ready, and no statement is read once every write of the span is.

That timing deliberately qualifies acquisition at each write's own turn:

- **Observation.** Under Read Committed, each shared statement observes the
  database as of its own execution, which can be earlier than a later write's
  turn; under Repeatable Read, it observes the transaction's snapshot and the
  attempt's own writes as any read does (*The Isolation Level beside it*).
- **Locks.** Under Locking, the shared lock is taken on the physical rows each
  statement selects, nothing wider (*What one temporal observation locks*), when
  that statement runs.
  No order of lock acquisition across objects or transactions is promised.
- **Failures.** The failure actually encountered first propagates, and no
  failure is collected, deferred, ranked, or replayed to reproduce acquisition
  at each write's turn. A refusal completing any write's retained rows precedes
  the span's first statement and every binding, even that of a write ready at
  once. A statement's failure, or an invalid stored row it returns, precedes the
  binding and execution of every write still waiting for that statement, an
  earlier write's included; which of several invalid rows one statement returns
  is reported is not promised. Every write of a ready group binds and audits
  before any of the group's steps executes, so a later write's binding failure
  precedes an earlier write's statement failure, and the group's non-insert
  steps precede its inserts, so a later write's affected-row shortfall can
  precede an earlier write's insert violation (`m-execution` *Flush
  execution*). A ready group's binding or execution failure completes none of
  its writes and precedes every statement the span would read after it. No
  waiting write binds or executes after any failure. Classification, retry eligibility, and rollback are the
  encountered failure's own (`m-db-error`, `m-auto-retry`); because which of two
  independent failures is encountered can differ from acquisition, binding, and
  execution at each write's own turn, so can they.

Each shared statement is one read Database Call of the enclosing flush; the
flush adds no activity, call, or record per span, per group, or per write for
it (`m-execution-lifecycle`).

## Planned Steps and State Observations

`m-planned-step` owns what a Planned Step means — Row Origin and Close Cause,
planned rows and assignments, the Write Target, the Write Gate and its
concurrency decision, and the Affected Rows Policy — and the State Observation
vocabulary: the Object Key and Object State Key that address evidence, and
the Predecessor Row a Temporal Observation retains. This module settles
buffered writes into those steps, carries each observation to the write it
settles, and owns how long that evidence stays eligible.

### Observation ownership and lifetime

A retained observation belongs to the **source values that observed it**, not to
the transaction that ran the read. Only a value a read of the writing attempt
produced is eligible at all (*Current-attempt source admission*); among those,
eligibility follows the rules below.

These rules follow, and an implementation **MUST** exhibit all of them:

- **Eligibility follows the value.** An observation stays eligible while a live
  source value or a buffered write reaches it. Evidence no such value reaches is
  reclaimable before the attempt ends, on the runtime's own schedule rather than
  at a source-code boundary, so an attempt's retained evidence follows what its
  caller still holds.
- **States coexist.** Several observed states of one object are distinct
  retained observations reached from distinct values, so rereading a row never
  upgrades or overwrites the evidence an older live value carries. Two reads that
  resolve to **one** observed state within a transaction share **one** retained
  observation, exactly as two graph positions reaching one node do.
- **Own writes continue temporal sources.** A temporal source's authority
  follows what this attempt's completed writes left of the state it observed,
  and its values and observation never change. Until a completed write changes
  that state it settles against the state itself. Once one does — through this
  source, another source, a caller's stated start, or an insertion's authority
  — it reaches the current rows those writes derived from it, through any
  number of further completed writes and unobserved rows, without another
  read, while some part they hold of the state it observed covers its
  Valid-Time pin, or, read without a finite one, while any part survives. Its
  write settles against those rows as against any row the attempt opened
  (*Rows the attempt opened*), under either strategy. A
  milestone a completed write kept unchanged (`m-temporal-write` *Unchanged
  milestones*) changes no state, so its sources settle against it as before.
  Survival is judged per pin, so sources sharing one observation can part: one
  whose pin a bounded destruction removed is ended while one whose pin
  survived continues. A pin the attempt's later writes cover again reaches
  nothing it observed, so an ended source never revives, however the object
  is written or reinserted since. A write through an ended source is refused
  at the verb as `write-evidence-consumed`. Lineage serves sources, never
  conditions: a caller's stated start is judged literally against the current
  rows, whatever an earlier flush of this attempt wrote. Within one flush, a
  later stage's write continues its caller's condition only through what an
  earlier stage of it changed (*Flush stages*). A failed flush dooms the
  attempt, so nothing needs restoring.
- **Own writes continue Non-Temporal sources.** A Non-Temporal source's
  authority follows the protected state it reaches, and its values and
  observation never change. A versioned source reaches the state it observed
  until a settled write of this attempt completes an update of that state —
  through this source, another source, a caller's stated revision, or an
  insertion's authority — and from then on the version that update wrote,
  through any number of such updates, without another read. Its write settles
  against that state, gated on it under Optimistic and protected by the lock
  the attempt's own write holds under Locking. An unversioned source's shared
  lock covers every state of its object, so its own completed updates leave it
  standing. A completed keyed deletion of an object ends every source of it
  for good: an insertion admitted at the same key later grants a fresh
  authority, which no earlier source shares. A write through an ended source is
  refused at the verb as `write-evidence-consumed`. A readless predicate write
  ends nothing and advances nothing, since it identifies no row (*Readless
  writes identify no target*).
- **A source publishes as fresh as its read.** Evidence published from rows a
  read acquired before a settled write of this attempt completed a change of
  what it observed — a versioned or temporal row's observed state, or an
  unversioned row's object — licenses no write, however long after that change
  it is published, whatever source the change came through, and even once its
  object was reinserted; a write through it is refused as
  `write-evidence-consumed`. A read after the change publishes fresh evidence.
  The judgment is made once, when the evidence is published, so a later change
  never makes an already published source stale: that source follows the
  continuation rules above.
- **An own change invalidates.** When a settled write successfully revises,
  closes, or removes an observed state, every observation of that state the
  attempt's reads produced no longer describes the stored row, even one no
  write used and even when the changed row keeps its address and revision
  token, so no later read reuses it and a source tied to it settles only
  through the continuation rules above. The rule is judged against the state
  the rows had **when the read acquired them**: evidence built later from an
  earlier read's rows is ineligible. A read after the change observes fresh,
  eligible evidence. Invalidation is per Observed State — an unaffected
  rectangle of the same object stays as it was — and it moves one way and
  survives the attempt.

Absence is **structural**:

- inserts have no observation;
- unversioned Non-Temporal writes have no observation;
- versioned Non-Temporal updates and deletes require a Version Observation; and
- every temporal close requires a Temporal Observation.

A required observation that is missing is a **planning error**. No mode lets an
observation-requiring write proceed unobserved, under either Effective Concurrency
Strategy (`m-concurrency`).

### Comparing an assigned member with its persisted value

A **keyed** write's assignments are **literal**. The members its author
expressed — a Typed edit's cumulative touched members, a Wire change document's
keys — are assigned whatever the source published for them, so an assignment
equal to the stored value is still written: it advances a version, and for a
temporal entity it is applied like any other assignment. A keyed temporal
write's changed successor overlays every member the write assigns and carries
every other member's persisted state. Only an amendment expressing **no**
member is empty; it buffers nothing and claims nothing. A replacement is never
empty: its completed state assigns every writable member.

A temporal milestone such a write leaves exactly as it was is kept rather than
closed and chained wherever that is proven (`m-temporal-write` *Unchanged
milestones*).

A predicate-selected write's assignments are literal too: its one readless
statement writes every row its predicate matches, whatever that row already
holds. An amendment of it expressing no member is empty as well, and so is a
replacement of an Entity whose only writable member is its key, since the
key is never written; each answers zero once judged, running nothing
(`m-predicate-write`).

### Empty updates issue no DML

An empty write issues **no DML** — zero Database Calls — under both strategies,
while a nonempty keyed amendment issues its `UPDATE` and advances the version
even when every value it writes equals the observed one. Neither an empty write
nor a temporal milestone kept unchanged needs to advance a version: a concurrent
editor that races it advances the version itself, so nothing slips through.

## Authored write order

A flush sends its writes in the order they were authored, except that a write
may move earlier to join a batch of like writes (*Write batches*). It never
moves ahead of a write it **follows**. A later write follows an earlier one
when:

1. both write one object under its Inheritance Family's primary key;
2. the earlier one inserts a row of a Non-Temporal Inheritance Family, and the
   later one gives a reference to that family a value other than null;
3. the earlier one removes a reference to a row of a Non-Temporal Inheritance
   Family, and the later one deletes a row of that family; or
4. the earlier one may release a value of a declared unique key that the later
   one may take (*Unique values a write takes and releases*).

Each reason is read from the model and from the members a write assigns: the
object it writes, the references its Entity holds (`m-relationship` *Reference
direction*), the unique keys it declares, and whether an assigned reference is
null. No reason compares one row's values with another's. A reference to an
Entity of an Inheritance Family is a reference to the family, since the row it
names may belong to any of the family's concrete Entities.

- An **insertion** gives each reference its row states a value. Every reference
  names a primary key (`m-relationship`), so only an insertion creates a row a
  reference can name.
- An **update or amendment** removes each reference it assigns, whatever value
  it assigns, null included, and gives it a value unless that value is null. A
  replacement assigns every reference.
- A **deletion or termination** states no row, so it removes every reference its
  Entity holds.

A write composed of several writes — a temporal composition, or a pending
Bitemporal opening with the writes its insertion authorized — performs and
follows what each part of what it writes does: its insertion, and each window
its composed writes leave changed. A value one write assigned and a later one
overwrote never reaches the database, so nothing counts for it. A reinsertion
follows the removal of its object by the first reason alone.

References to a temporal Entity are not ordered, since its object key alone is
not the physical key of its rows (`m-storage-layout` *Physical primary key*). A
reference a temporal Entity holds to a Non-Temporal one still counts, and the
first and fourth reasons hold for every temporal shape.

These reasons cover what the model declares: object identity, relationships and
unique keys. A constraint, trigger, or cascade that only the database knows is
not considered, so moving a write past one can make it fail or change its
effect. Declare a relationship to a Non-Temporal Entity to have its order kept;
a reference to a temporal Entity is not considered, even where the database can
enforce it. An application relies on no other order between distinct objects.
In particular, a child inserted before its parent, or a parent deleted before
its child, reaches the database in the order authored and fails wherever the
database enforces the reference. Batching can send some longer such sequences in
an order the database accepts; that is incidental, and nothing promises it.

No batch crosses a predicate-selected write, which flushes all preceding work at
its call (`m-predicate-write`).

### Unique values a write takes and releases

The fourth reason applies between writes of one declared unique key: a unique
Index the Entity or one of its ancestors authors, other than its primary key,
with its authored components alone. The As-Of Axis ends storage appends to a
temporal Table's unique indexes (`m-storage-layout` *Physical indices*) belong to
no declared key.

| Write | May release a value of the key | May take a value of the key |
| -- | -- | -- |
| insertion | no | yes, unless it states a member of the key null |
| update or amendment assigning a member of the key | yes | yes, unless a member it assigns is null |
| deletion or termination | yes | no |
| any other write | no | no |

A null takes no unique value, since unique indexes treat nulls as distinct.
Every write of a Bitemporal Entity may also take a value of each of its keys,
whatever it assigns: splitting coverage writes the value its row holds at a new
Valid-Time end, which another object's row may still hold until a write releases
it. An amendment merging two periods of a Bitemporal object frees the end
between them uncounted; another object can need that end only where both hold
the value over overlapping periods afterwards.

### Write batches

A **Write Batch** holds writes of one concrete Entity and one kind — insertions,
updates, or deletions — in authored order, writing each object under its
Inheritance Family's primary key at most once. An insertion or a pending
Bitemporal opening is an insertion; an amendment or replacement, and a temporal
composition that still assigns somewhere, is an update; any other write is a
deletion.

At a flush, after known no-op work is removed, each write in authored order joins
the earliest batch of its Entity and kind that comes no earlier than the last
batch holding a write it follows and does not already write its object; with
none, it opens a new batch after every other. Joining a batch runs a write after
everything already in it, so no write runs before one it follows. This module
fixes the placement, so one buffer forms the same batches in the same order in
every implementation; how unlike writes of one batch are laid out, and the
bounds of groups and spans, are each implementation's (*Write Group formation*).

```text
amend Order 1 (status)               batch 1  amend Orders 1, 3
insert Customer 9                    batch 2  insert Customer 9
amend Order 2 (customer_id = 9)      batch 3  amend Order 2
amend Order 3 (status)
```

### Flush stages

A **Flush Stage** is a run of consecutive batches that writes each object at most
once. A stage ends before the batch that would write an object it already
writes, so a flush has more than one stage only where two writes of one object
stay separate (*Where a combined write stands*). Each stage settles once every
earlier stage of the flush has completed, from the coverage, revisions, Attempt
Ownership, and sources they left, and executes as its own Write Plan (*Write
Groups complete before later work runs*). A later stage's write binds the
current rows earlier stages left wherever the attempt holds them and reads only
coverage none holds, so cutting stages adds no statement and no coverage read of
its own: no Write Group holds two writes of one object in any case.

The stages of one flush are one Flush (`m-execution-lifecycle`) under one
trigger and the attempt's one Transaction Instant, so a temporal object written
in two stages still gains one milestone: the later stage revises or removes in
place what the earlier one opened (*Rows the attempt opened*). A
predicate-selected write still executes after every stage of the writes buffered
before it.

Settling a later stage differs from settling a later flush in where revisions
continue from. Every write of a flush was admitted against the state that stood
before it. A versioned write takes the version it starts from when its stage
settles: the version an earlier stage's update advanced its state to, or the
one it was admitted with. A caller's stated revision continues likewise through
a predecessor an earlier stage of the flush advanced or replaced, as a source
does (*Observation ownership and lifetime*); a predecessor no earlier stage
touched is still judged literally against the stated revision, with the same
refusals and classification (*Target writes*).

### Collapse is a membership decision

The planner combines compatible inserts in one Planned Insert and uniform
keyed updates or deletes in one Planned Update or Planned Delete with a
multi-key Key Target and one aggregate expectation. Incompatible writes,
including per-row gated writes, remain separate logical steps even when
transmitted together. Write Groups govern execution and completion. Two
settled writes in one group never share a step.

### Set-based flush

For eligible runs of one Entity:

- Collapse inserts stating the same member set into one multi-row `INSERT`.
- Collapse unversioned deletes, and updates assigning uniform values to
  the same columns, into one statement over the target keys. Bind one
  array per key Column on array dialects, one placeholder per key value
  otherwise (`m-sql` *Batched insert / update*).
- Keep separate steps for versioned deletes and nonuniform updates. Apply
  the deletes or updates of one member set as one grouped effect on array
  dialects (`m-sql` *Grouped effects*), one statement per key otherwise.

The planner decides eligibility, statement identity, member-presence shape,
and whole-run value uniformity together, using the admitted writes and their
prepared rows. It removes known no-op writes first. Only adjacent compatible
single-row inserts and writes of unversioned objects of one Write Batch may
collapse; observed-state writes, insertion-authorized writes, and
caller-conditioned writes end a run. A same-shape update run with differing values
stays decomposed as a whole, without smaller uniform sub-runs. A collapsed
write retains row order, each addressed object, and every distinct source
evidence in first-occurrence order.

Temporal inserts remain separate; an insert whose `key-sequence` key was
allocated at its call states that key like a supplied one, and collapses like
one. Insert rows state their applicable member set before collapse;
updates compare present assigned values excluding the addressing key. Deletes
compare no non-key payload shape. Document presence remains a member-level
shape even when several members share one physical document column.

### Readless writes identify no target

Never read back, re-evaluate or record which rows a predicate write
matched. Its completion publishes no observation change or source
continuation. Existing unversioned sources retain their locks and remain
admissible. A later amendment overwrites only assigned members, a
replacement the whole writable state. After predicate deletion a keyed
write still reaches affected-row enforcement. Keyed deletion instead
ends the source.

## Same-transaction write coalescing

Coalesce pending writes to one object before flush, at the place their authored
order allows (*Where a combined write stands*).

- **Insert-then-amend coalesces.** An amendment or replacement covering a
  pending insertion writes only the final state. Emit a single insert for
  Non-Temporal and Transaction-Time-Only rows and for a Bitemporal opening
  edited as a whole. Never fabricate an intermediate milestone. An edit that no
  place allows to combine stands apart and emits separately (below).
- **A pending Bitemporal opening takes each edit over its own coverage.** An edit
  of a still-pending opening is a temporal edit, composed with the opening as
  observed writes compose over stored coverage (*Observed-State Coalescing*): an
  edit bounded inside the opening splits it at its bound, one bounded at or beyond
  the opening's end changes all of it, and no amendment extends the opening past
  its own window. Every edit starts at the insertion's anchor (*Insertion
  authority*). The flush opens only the pieces that survive, each at the one
  Transaction Instant, carrying the opening's values with the edits' assignments
  overlaid; adjacent pieces of identical stored state open as one row
  (`m-temporal-write` *Merging produced successors*). A replacement reaching past the opening establishes its complete
  state over its whole window there too, as it would once the insertion had
  executed: still without a flush at the call or an intermediate insertion, the
  opening settles as one settled write at the normal flush that reads the stored coverage
  past its window inside the flush, transforms each row the composed
  writes reach under its own proof, opens the surviving pieces, and opens the
  replacement's remaining extent (`m-temporal-write` *Observed writes span their
  requested extent*). Every other composed edit reaches past the opening's window
  only as far as such a replacement does, the stored coverage there included. The
  opening's window counts as coverage, so nothing an earlier composed destruction
  removed from it reopens. Only a write the opening's own insertion authorized is
  an edit of it. A write that a read of the object's stored coverage authorized
  never composes with a pending opening of the same object: it changes the
  coverage that read observed, under that read's observation and evidence, as
  *Observed-State Coalescing* composes it, and the opening keeps its own
  coverage and edits. Nothing reconciles such a write with an opening whose
  coverage it reaches.
- **Insert-then-delete cancels.** A destruction of a pending Non-Temporal or
  Transaction-Time-Only insertion cancels the pair wherever it was authored, and
  every edit of it standing apart goes with it; emit no DML for any of them. It
  cancels nothing when a write authored since the insertion follows it for a
  reason other than writing its object (*Authored write order*): every write
  stays, and the destruction joins the object's latest pending write as a write
  of the row the insertion opens (*Where a combined write stands*). A termination of a pending Bitemporal
  opening combines with it as any of its edits does, and a bounded one removes
  only its window. Open what survives.
- **Only a write the insertion authorized joins a pending Non-Temporal or
  Transaction-Time-Only insertion.** A write a read authorized — an amendment,
  replacement, deletion or termination, whether or not a pending write already
  removes the row that read observed, a repeated removal included — is refused
  at the verb while an insertion of its key under the object's Inheritance
  Family's primary key is pending, under either Effective Concurrency Strategy.
  It names the object in `write-evidence-already-claimed` and leaves the buffer
  and its claims as it found them, since the opening is no row that read observed.
  A Bitemporal object's read-authorized write stands beside its opening instead
  (above).

A flush, including a predicate write's, ends coalescing with a pending
insertion. Later edits revise or remove what it opened (*Insertion
authority*). Across committed transactions apply `m-temporal-write`.

### Where a combined write stands

Only an object's latest pending write can combine with a new write of it, since
the new one follows every other (*Authored write order*); the new write is still
judged compatible with every pending write of its object, as the coalescing rules
state. Where the two combine, the result takes the first of these places
the authored order allows:

1. **The earlier write's place**, when the new write follows no write authored
   since the earlier one.
2. **The new write's place**, when no write authored since the earlier one
   follows the earlier one.
3. **Both places.** The two stay separate pending writes, and the later starts
   from what the earlier leaves (*Flush stages*).

```text
first place     amend(order, status); insert(audit); amend(order, note)
                → UPDATE order; INSERT audit

second place    amend(order, status); delete(item); delete(order)
                → DELETE item; DELETE order

both places     amend(old, slot=B); insert(Step 2, slot=A); amend(old, next=2)
                → UPDATE old; INSERT Step 2; UPDATE old
```

The combined write performs and follows what it writes, as a composed write
does (*Authored write order*). A repeated
destruction adds nothing and keeps the first's place. Two writes kept separate
advance a versioned row once each, and a temporal object still gains one
milestone (*Flush stages*).

An edit an insertion authorized that stands apart from its pending insertion
keeps that insertion's authority and the claim scope of the row it opens. It
emits after the insertion, as a write of what the insertion opened (*Insertion
authority*): an update after a Non-Temporal or Transaction-Time-Only insert, a
revision of the rows a Bitemporal opening opened. An amendment or termination
standing apart from the opening reaches past its window only as far as a
replacement the insertion authorized does, whether composed with the opening or
standing apart, alone or beside writes a read authorized, the stored coverage
there included. Cancelling the insertion removes every such edit with it
(*Insert-then-delete cancels*, above), except that what a composed replacement
reaching past a Bitemporal opening's window does to stored coverage still
settles.

### Observed-State Coalescing

The rules above combine writes of one **object** whose first write OPENED it. The
rule below combines writes against an object that already existed, at the **claim
scope** each of them takes.

Claim scope is a **total derivation over the write kind**, from two declared
facts: what the target Entity's family settles against (`m-concurrency`) and the
write's own mutation. It answers for a write addressing **one** object, which is every write
a keyed verb authors. It has exactly three arms:

- an **insert** claims nothing: it opens a row rather than writing against one, so
  there is no prior row for a second intent to conflict over. A pending
  Non-Temporal or Transaction-Time-Only insertion still refuses a read-authorized
  write of its key, by its own rule rather than by a claim
  (*Same-transaction write coalescing*);
- a **versioned or temporal** existing-row write is claimed at its **Observed
  State Key**, because what such writes share is the evidence they settle against
  and two writes of one key that observed two different states are two independent
  intents. A versioned Non-Temporal source's write is claimed at the protected
  state its authority reaches (*Observation ownership and lifetime*): sources
  that observed different states share one claim once this attempt's own
  completed writes carried them to the same current state, while equal keys or
  versions never relate two sources by themselves; and
- an **unversioned Non-Temporal** existing-row write is claimed at its **Object
  Key**, because the shared row lock its evidence rule demands is held on the
  object and covers every state the row can be in. Two such writes can never have
  observed two different states, so the state-keyed arm's own reason does not
  apply and the object is the correct grain.

The refusal of an arriving intent the buffer's existing claim cannot absorb is
made **before** the write is buffered, leaving the claim ledger and the buffer as
it found them. An implementation **MUST NOT** record a write's claim before the
write has passed the admitted-form judgments that precede buffering: a caller
that catches such a refusal and continues in the same unit of work would otherwise
hold a claim for a write nothing buffered, and a later legal write of that scope
would be refused, deduplicated, coalesced, or superseded against it. A refusal a
buffered write earns later — when the buffer is planned or the write is settled —
needs no such guarantee, because a failed flush aborts the unit of work.

Each buffered write against existing state carries a **Write Intent** — what it
does (an **assignment** that writes member values against a surviving row, or a
**destruction** that removes the row or closes the milestone) over which **temporal
region** (the authored Valid-Time bounds, absent on both ends for a non-temporal or
Transaction-Time-Only write). One closed rule decides what an arriving intent
becomes against the intent a buffer already holds at that exact scope, and both the
arriving verb and the flush read it, so a synchronous refusal can never disagree
with what the flush would have done:

| Held | Arriving | Outcome |
| -- | -- | -- |
| nothing | any | the arriving intent is admitted |
| assignment | assignment, same region | **coalesce** — the sparse assignments merge in authored order, the later value winning a repeated member, into one surviving write |
| assignment | destruction, same region | **supersede** — the destruction replaces the assignments buffered before it, so an amendment then a delete at one scope is one delete |
| destruction | destruction, same region | **deduplicate** — the second says what the first said and adds nothing |
| destruction | assignment | **incompatible** — no write means to resurrect a row that is going away |
| any | any, different region | **incompatible** for a non-temporal write; a temporal object's observed writes compose instead (below) |

Merged assignments are literal: the merge keeps the caller's last word on each
member, and a member set back to the value its source observed is still
assigned. A superseded or coalesced write's source condition is kept by the
survivor, which claims the same scope.

A versioned Non-Temporal **target write** claims the state named by
its stated version. While one is pending every write of that object must
share its scope. Refuse a target write if any other pending write of the
object stands at another scope, and vice versa. Apply the table above.
Replacement supersedes earlier assignments and takes later overlays.
Through every composition, including destruction, retain the caller's
condition, revision intent and every admitted source. A shortfall against
the resulting gate is the caller's failed precondition.

A target write of a **temporal** object joins that object's
composition (next paragraph), judged against every write of the object still
pending — overwritten ones included — and not only the latest. In each pair,
at least one write is a target write:

- over **exactly the same window**, the two are one operation and start from
  one state: the caller's stated Transaction-Time start and the observed
  rectangle's agree, and no assignment follows a destruction;
- over **disjoint windows** — half-open, so adjacent windows are disjoint — the
  two are **separate operations**, each keeping its own condition, scope, and
  revision intent, even where both starts lie inside one stored rectangle;
  they are refused only where an observed rectangle holds the caller's start at
  another Transaction-Time start, a condition no current coverage can meet;
- over any **other overlapping** window, they are refused. An unbounded window
  overlaps every window after its start, whatever rectangle holds either start.

A Non-Temporal write has no window, and every Transaction-Time-Only write of
an object states the same one, so neither admits a separate operation. The
composition's transform records a replacement's window
as its **extent**: an assignment composed after it overlays its values and
keeps the extent, so the gaps it fills take the overlaid state, and a
destruction ends it, opening no gap only to destroy it. The condition every
caller stated stays its operation's starting condition through every overwrite
and destruction, and a replacement's extent never reaches another operation's
window.

**A temporal object's observed writes compose by object.** Writes of one temporal
object through observed sources — whichever states they observed and whatever
Valid-Time windows they request — form one pending composition, at the place
*Where a combined write stands* gives it, judged against every write of the
object still pending; where that rule keeps two of them apart, each is a
composition of its own:

- an **assignment** composes in authored order: where requested windows
  overlap, the later assignment's value wins member by member, and outside the
  overlap each keeps its own; an assignment after a destruction at the same
  scope or over an overlapping window is **incompatible**;
- a **destruction** composes only with writes it neither overlaps nor shares a
  scope with, or with writes of exactly its own window, which it supersedes or
  repeats; any other pairing is **incompatible**.

Composition keeps every admitted write's source condition and requested window,
whether or not any of its values survive, and finalizes the surviving
assignments into one ordered set of disjoint Valid-Time segments, each stating
the members assigned over it. That composition is the write's whole meaning:
binding it to coverage substitutes each current row's own unassigned values and
never revives a value a later write overwrote. Two writes of one observed state
over one window are an ordinary pair of the table above. Stale and current
observations of one object compose without a refusal of their own; their
conditions are validated when the composition executes (`m-temporal-write`).

Refuse incompatible intent synchronously at the verb before buffering
or database access, naming the object in `write-evidence-already-claimed`.
A participating read flushes pending claims and returns fresh state.

Predicate writes claim nothing and their flush ends all earlier claims.
Exercise coalescing from ordered buffered instructions (`m-case-format`),
never from golden SQL.

## The Transaction Instant

Each outer attempt owns one lazy **Transaction Instant**. Capture, normalize
and memoize it on first surviving work requiring a Transaction-Time boundary
or Audit Provenance timestamp. Share it across all flushes. Empty, cancelled,
coalesced-away and timestamp-free work consult the Clock Strategy zero
times. A retry starts uncaptured and obtains a fresh instant if needed.
The instant **MUST NOT** become a durable Write Instruction field.

### Rows the attempt opened

Record every current row a successful settled write opens by complete
physical address, including keyed inserts and temporal successors. Retire
rows when removed. Reads record nothing. Keep every insertion admission
even after cancellation or removal (*Target writes*). The attempt shares
these records across flushes and joins and discards them at commit or
rollback. A retry starts empty.

Tag rows opened by an insertion with that insertion. Carry the tag through
successors, merges and in-place revisions only over the surviving parts
that insertion contributed. Other coverage stays untagged. Removal is
complete when no tagged part remains (*Insertion authority*). Reinsertion
at the same address and instant takes only the new insertion's tag.

Temporal expansion disposes of each predecessor by this record: a row that
existed before the attempt is closed, and one the attempt opened is revised in
place or removed (`m-temporal-write` *Ownership disposal*). Ownership is the
attempt's record alone. A Transaction-Time start equal to the attempt's instant
**MUST NOT** be read as ownership — clocks may repeat an instant across attempts
— and a row an earlier attempt committed at that instant is refused rather than
closed (*Closes the instant cannot follow*, below).

### Closes the instant cannot follow

A close of a row the attempt did not open is legal only at an instant strictly
later than that row's stored Transaction-Time start (`m-temporal-write` *A close
follows its predecessor's start*). A clock that repeats an instant across
attempts, a clock behind another writer's, or an instant captured early — a
forced flush captures it, and another transaction then commits a later version
that the attempt reads and changes — would otherwise store an empty or inverted
interval. Temporal expansion refuses such a close with a **Temporal Conflict
Error**, raised with:

- the Entity Identity and the attempt's Transaction Instant, always;
- the object's key, by declared attribute name, where the refusing path knows
  it;
- the Transaction-Time start the instant failed to follow, where the refusal
  compared one: the stored start, which for a close no row was read for is the
  start its gate binds (`m-temporal-write` *A target write*).

It retains no statement, plan, row, or payload. It is not a Write Effect Error,
whose payload is counts, and it is not a Write Precondition Error, because what
it refuses is the instant, not a caller's start: a row standing at the start it
compares would be refused alike; it is their standalone sibling, owned by
`m-temporal-write` and exposed beside them.

The comparison uses the predecessor expansion already holds, so it consults the
Clock Strategy no more often than the expansion itself does and reads nothing
else. Where it runs follows *The planning pipeline* without an exception of its
own: a predecessor planning holds is refused while planning, and one a deferred
range binds inside the flush is refused while that flush executes. Either way
the refusal dooms the attempt as its first cause (*Abort*), so the attempt
cannot commit the refused write. The instant is never clamped or
replaced within an attempt: the Temporal Conflict Error is a recoverable
conflict. A replay under the resolved policy (`m-auto-retry`) starts a new
attempt with its own lazy instant and fresh reads.

This guard protects closes alone. A new lineage still opens at the attempt's
instant without reading the key's closed history. Where the table carries the
exclusion (`m-storage-layout` *Temporal history constraints*), storage refuses
an opening that would overlap stored history, and the refusal is a recoverable
conflict eligible for a fresh instant under the exclusion policy (`m-auto-retry`).
Elsewhere such an opening, or concurrent creation inside a gap, can still store
an overlap (`m-temporal-write` *Concurrent creation in gaps*).

## Actor Identity

An **Actor Identity** is the closed identity projection of the Execution Actor
captured by the invoking Execution Scope (`m-execution-authority`): either the
stable, nonempty, opaque application Subject Identity or the actual nonempty
Database Login Identity.

An **audit-neutral** plan makes no use of it: an Actor Identity leaves no trace,
and two flushes differing only in Actor Identity emit identical SQL and binds.

Scope-time capture, propagation across joined scopes and retries, and verbatim
comparison belong to Execution Authority, not to this module.

## Affected-row enforcement

Only the unit of work interprets affected-row counts. SQL lowering and
adapters report them. Inserts expect nothing. Enforcement owns four
**Write Effect Error** classifications:

```text
Missing Target | Stale Write
Optimistic Lock Conflict | Cardinality Corruption
```

Report only Entity Identity, Write Target and expected and actual counts.
Classify shortfalls by gate, never verb, subject to `FailedPrecondition`
below. A gated shortfall is an Optimistic Lock Conflict Error. An ungated
shortfall requiring prior observation (versioned keyed update or deletion,
milestone close) is a Stale Write Error.

A `FailedPrecondition` shortfall raises the **Write Precondition Error**
instead, carrying the Entity Identity, the object's key, and the revision the
caller stated — no count, because what failed is the caller's condition rather
than an effect (*Target writes*). It is the same error a Locking
submission raises when its acquisition finds the condition already false.

`m-auto-retry` owns retriability by classification. Temporal expansion
raises the Temporal Conflict Error owned by `m-temporal-write` and exposed
here alongside the Write Effect Errors. A recognized exclusion conflict
dooms the attempt and surfaces as the original database error.

### When several steps share a driver batch

Multiple `ExactCount` steps MAY share one driver batch **only** when the adapter
returns one affected-row count aligned with each logical step; the unit of work
then enforces each count against its own step. One **aggregate** count is
sufficient only for a single Planned Step whose own Key Target holds several
keys, because that one target owns the aggregate expectation. An aggregate-only
backend **MUST** execute distinct `ExactCount` steps separately; it MAY still
reuse statement preparation and stream bind rows. This is what preserves exact
attribution of a shortfall to the step that caused it.

A grouped effect (`m-execution`) is such a batch: the source ordinals it returns
give each of its steps its own count, a step whose ordinal is absent counting
zero.

Ordered write transport (`m-db-port`) is such a batch wherever its result
confirms a count for a step. A statement failure, confirmed non-execution, an
unconfirmed statement, and an interruption supply no count: the unit of work
interprets only confirmed counts, each against its own step and in step order,
and a failure or interruption propagates as itself (`m-execution`).

## Strategy selection — one preference, an effective strategy per Entity

Resolve the **Concurrency Preference** (`locking` or `optimistic`) per
`m-execution` *Option resolution*. Use the accepted model's Concurrency
Facet for each Entity materialized, independently at each deep-fetch
level, and for each keyed write's evidence. Never rederive the Effective
Concurrency Strategy (`m-concurrency`). A current attempt read supplies
Locking participation or Optimistic gate evidence (*Current-attempt
source admission*).

Admit a claim and buffer its write atomically using participation,
completed changes and pending claims. The Write Planner settles each
gate or explicit `Ungated` decision from the same strategy.

### The Isolation Level beside it — what the transaction READS

[Isolation Level](m-db-port.md#the-portable-isolation-vocabulary) governs
visibility throughout the boundary, independently of the locks and gates
selected per Entity. Its guarantees apply to every read, including shared
locking reads, deep-fetch levels and stream pages. Request the resolved
level on every attempt (`m-execution` *Option resolution*).

## What the suite pins down

Isolation scenarios declare `when.uow.isolation`, grade `reader` while
`writer` is live and finish with an ungrouped find of committed state.
Never require a permitted anomaly.

Check per-step `databaseCalls` against golden SQL directly from the fixture
and execute the golden SQL against a real database to confirm results. See
`m-case-format` for Flush attribution and state grading where grouping
admits no unique golden.

Each implementation proves clock access with a counting Clock Strategy
and audit neutrality by comparing SQL and binds for the same flush under
two Actor Identities.
