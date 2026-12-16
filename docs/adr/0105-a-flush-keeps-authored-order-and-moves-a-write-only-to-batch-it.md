# A flush keeps authored order and moves a write only to batch it

A flush used to impose an order of its own: every insert, then every update,
then every delete, parents inserted before their children and deleted after
them, with only a reinsertion kept after everything authored before it. That
order repaired code that inserted a child before its parent, and broke code that
was already valid:

```text
delete Taxpayer 1 (tax ID A)       sent: INSERT Taxpayer 2   fails on the unique index
insert Taxpayer 2 (tax ID A)             DELETE Taxpayer 1
```

A flush now keeps the authored order. A write may move earlier only to join a
Write Batch of like writes, and never ahead of a write it follows: one of the same
object, an insertion of a Non-Temporal row it references, a removal of a
reference to a Non-Temporal row it deletes, or a write that may release a unique
value it may take
([`m-unit-work` *Authored write order*](../../core/spec/m-unit-work.md#authored-write-order)).
Every reason is read from the model and the members a write assigns, never from
comparing row values. This supersedes the mutation-phase ordering of
[ADR 0076](0076-write-groups-run-every-effect-before-any-insert.md) and the
special place [ADR 0077](0077-predicate-writes-execute-at-the-call-and-sources-continue-across-flushes.md)
kept for a removal-dependent insertion. A reinsertion needs no rule of its own:
it follows the removal of its object as any second write of an object does.

This is a breaking change. A child authored before its parent, or a parent
deleted before its child, is no longer reordered, and fails wherever the
database enforces the reference. Batching can still send some longer sequences
in an order the database accepts, but nothing promises it.

## Core fixes the batch a write joins

[ADR 0086](0086-write-plans-are-meanings-and-write-groups-promise-outcomes.md)
left which writes share a group, and so a flush's statement order, to each
binding. That discretion is narrowed. Each write joins the earliest batch of its
Entity and kind that runs no earlier than any write it follows and does not
already write its object, so one buffer forms the same batches in the same
order in every binding, and a case can grade them. Group and span bounds, and
how unlike writes of one batch lay out, stay each binding's, as ADR 0086
decided.

Without phases, a Write Group that runs its effects before its inserts could run
an update ahead of the insert it references. A group therefore takes no write of
existing state once it holds an insertion, and effects merge only within their
batch (`m-unit-work` *Write Group formation*). The effects-before-inserts layout
and its bounded failure cost from ADR 0076 stand.

## References to temporal Entities are not ordered

Reference ordering exists to satisfy foreign keys, and a temporal Entity's
physical key includes its As-Of Axis ends
([ADR 0051](0051-temporal-physical-key-uses-axis-end-columns.md)), so its object
key alone is not unique. Against a table keyed by `(id, out_z)`:

| | PostgreSQL 18.7 | MariaDB 11.4 and 12.3 |
| -- | -- | -- |
| Foreign key to `id` alone | refused | accepted |
| Child inserted before its parent | not applicable | fails |
| Closing the parent's current row | not applicable | works |
| Deleting one of the parent's two rows | not applicable | fails while a child references it |

PostgreSQL accepts a composite foreign key to `(id, out_z)`, but closing the
parent's row then fails unless the check is deferred, and a deferred check does
not need the order. On PostgreSQL the order would protect nothing, yet it would
split batches and keep writes apart, and temporal Entities are the common case.

On MariaDB, ordering references to temporal targets would protect a foreign key
someone adds by hand. That is given up. Parallax creates no foreign keys and has
no MariaDB adapter, and such a key also refuses some of Parallax's own writes,
since ending a row the transaction itself opened deletes it. The core limit
names the case: a reference to a temporal Entity is not considered even where
the database can enforce it. References held by temporal Entities to
Non-Temporal ones, object identity, and unique values still order temporal
writes.

## Two writes of one object stay separate rather than being refused

A second write of an object combines at the first write's place, else at its
own, else both stay separate pending writes and the flush settles them in
successive stages under one Transaction Instant
([`m-unit-work` *Where a combined write stands*](../../core/spec/m-unit-work.md#where-a-combined-write-stands),
[*Flush stages*](../../core/spec/m-unit-work.md#flush-stages)). Refusing the
second write at its call, with an error pointing to a read, would be simpler: no
stages, and a restriction that could be lifted later without breaking a caller.
It was rejected because the rules are deliberately conservative, saying that a
write *may* release what another takes:

- **Refusal rejects valid code.** Both of these need two separate writes:

  ```text
  insert(order)                         swap two SKUs through a spare value
  insert(item, order)                     amend(product 1, sku=9)
  amend(order, current_item=item)         amend(product 2, sku=1)
                                          amend(product 1, sku=2)
  ```

  So does `amend(old); insert(new); amend(old)` on one Bitemporal key, which
  core accepted before.
- **A false alarm costs a statement instead of an error.** In a simplified model
  without Bitemporal splits, 590 of 20,000 random valid programs needed both
  places, and in 500 of those a single place would have given the same result.
- **The error would depend on data.** The first sequence above passes when
  `item` is null and fails when it is not.

A flush-at-the-call fallback was rejected too: core keeps exactly three flush
triggers, and the execution lifecycle exposes them.

## Any failure planning a flush ends the attempt

Stages made a refusal while settling a later stage follow the execution of an
earlier one, so that refusal had to doom the attempt. A refusal settling the
first stage had instead left every write buffered in a usable attempt. Now any
failure planning or running a flush's buffered writes dooms the attempt, in
every stage
([`m-unit-work` *Abort*](../../core/spec/m-unit-work.md#abort)). A refusal at a
write verb still leaves the attempt usable, and so does a refusal building or
auditing a predicate-selected write's own statement.

- **One rule for both bindings.** Python left the buffer intact after a
  first-stage refusal; Rust drained it before settling, and doomed the attempt
  only on a Temporal Conflict, so a caught refusal of another kind could commit
  without the refused writes. Keeping the buffer would have meant settling
  Rust's first stage from borrowed or cloned writes; dooming needs no state to
  survive a refusal.
- **Almost nothing could recover.** A Temporal Conflict refused while planning
  could never be planned again at the attempt's fixed Transaction Instant, so
  every later flush, the commit's included, refused it again. The one recovery
  given up is superseding an update refused as `version-exhausted` with a
  deletion or an empty amendment of the same object in the same attempt; a new
  attempt can still write either.

This supersedes the recovery after a planning Temporal Conflict that
[ADR 0096](0096-transaction-time-only-writes-share-coverage-reads-and-an-optimistic-termination-reads-nothing.md)
described.

## Alternatives

- **Strict authored order, batching only neighbouring writes.** A parent/child
  loop would send a statement per write instead of two.
- **Sorting the buffer by dependencies.** It still needs a fallback for cycles,
  and it reorders valid programs as the phases did.
- **Keeping authored order between Entities with no declared relationship.**
  `amend(order); insert(audit)` in a loop would send a statement per write.

The accepted cost is loops whose rows can reference each other both ways —
deletions alternating between mutually referencing Non-Temporal Entities, a
self-referencing Non-Temporal family, a one-to-one shared-key pair that is not
`dependent`, Bitemporal terminations alternating with amendments of one unique
key — which send a batch per write. Finishing one Entity, or one kind of write,
before the next sends two. The relationship facet states which side holds each
reference once, for both bindings
([`m-relationship` *Reference direction*](../../core/spec/m-relationship.md#reference-direction)).

**Prior art.** Reladomo also keeps authored order and moves an operation only by
merging it into another's slot, within a bounded lookahead that foreign-key
metadata restricts; it ignores unique indexes and never records temporal parents
([Reladomo transactions and locking](../research/reladomo/09-transactions-locking.md)).
Parallax adopts the authored order and the merge-only movement, replaces the
fixed window with placement over every earlier batch of the write's kind, and
adds unique values and object identity as dependencies.
