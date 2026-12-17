# m-write-payload — Persisted Write Payloads

Use one payload preparer per accepted model, supplied to the Write
Planner by execution. It assembles stored values and compares persisted
state without choosing authority, preservation, topology or coalescing
eligibility. `m-sql` renders and binds the prepared payload.

## Preparation

Preparation is pure. What a row or assignment persists depends only on the write
and the accepted model. Whether two effects share a grouped effect is decided
from the effects themselves, before any payload exists, so it never varies with
anything an implementation caches.

## Row assembly

A row stores every member it names at the slot the model's Storage Layout gives
it. A Value Object occurrence or a scalar collection with a Column of its own
stores its whole encoded document there — a collection's encoded array — and an
unnamed `many` of either kind stores `[]` (`m-value-object`, `m-document-codec`). Every
document-resident member collapses into the Table's one shared Structured
Column, which every row stores, the empty object included (`m-storage-layout`).
A table-per-hierarchy row stores its concrete subtype's discriminator.

A stored document — the shared Structured Column, or a Value Object occurrence's
own Column — depends on where the row's state came from:

- A **new lineage** composes each document from the row's own complete member
  set through the codec.
- A **carried or changed** row writes its declared members' values and every key
  no member declares that its predecessor retained (`m-planned-step` *Predecessor
  Row*), outside the occurrences its **executed** members (`m-planned-step`
  *Write Rows*) replace. A binding may patch the retained document at the
  executed members, in canonical placement order, or encode the declared members
  and add the retained undeclared keys back: an unassigned declared member keeps
  its stored spelling or takes its canonical one (`m-document-codec` *Presence*),
  which read back alike. An executed member is written whatever value it
  assigns: an executed occurrence replaces its stored subtree whole even where
  its declared members equal what is stored, and the undeclared keys inside it
  are gone.

## Assignment assembly

A revising step writes only what it assigns. A directly stored member takes its
own slot; a scalar collection there takes its whole encoded array. The shared
Structured Column takes the ordered patches of its assigned paths, prepared once
by the codec (`m-document-codec` *Patching*): an assigned leaf's encoded value,
an assigned scalar collection's encoded array, and an assigned occurrence's
complete encoded document, while an assigned nullable member with no value
removes its key. Every key the step does not name survives.

## Comparing persisted state

Two prepared rows have **equal persisted state** where they persist identical
cells outside their temporal interval. Scalars compare as stored at their Neutral
Type; documents — the shared Structured Column, Value Object columns, scalar
collection columns, and `json` members — compare by the codec's persisted
equality, so declared members compare by value while unknown keys, array order,
JSON kinds, and exact numeric meaning all participate. A
row that leaves some Column to the database's default establishes no known
state and equals nothing. Object identity and Transaction-Time bounds are the
caller's eligibility questions, not this one.
