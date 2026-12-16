# Write Groups run every effect before any insert

A flush executes its Write Plan as Write Groups: runs of at most 64 consecutive
settled writes of one mutation phase over distinct objects, each executing as
one sequence of Planned Steps and completing together. A group lays out every
settled write's effects first and every settled write's inserts after them,
each write's own order kept (`m-unit-work` *Write Group formation*). This
supersedes the part of ADR 0045 that kept a temporal close adjacent to its
successors with no unrelated step between them. A temporal mutation still
expands in place, at its ordered position, and its own steps still keep its
closes ahead of its successors; the steps grouping adds between them are only
other objects'.

Executing writes one at a time cost at least one call per object, because
execution batches only contiguous steps. Laying a group out effects-first makes
the effects contiguous for ordered transport and the inserts contiguous for a
grouped insert, so a keyed loop over many objects costs a few calls per group
rather than one or two per object. The layout is chosen once, at settlement,
from the mutation phases ordering already formed, so nothing reads
relationships or recomputes keys at execution. It moves only successors, and
only past other objects' steps: an insert-phase write produces only inserts, so
no plain insert moves behind an effect, and an effect never moves past another
effect. A group spans one mutation phase of one region, so barriers and
removal-dependent reinsertions keep their positions.

The bound limits what a failing insert wastes. Every insert of a group waits
behind every effect of the group, which has already executed and taken its
locks, so the bound keeps that work to the effects of 64 settled writes rather
than to every settled write of the flush. A batch is one settled write, so the
bound does not cap the rows a group's effects cover. It is the planner's own
constant, separate from execution's per-call statement and row caps, and
correctness does not depend on it: the attempt is doomed either way.

The accepted cost is failure precedence. Where two objects of one group would
each fail, the one presented first is reported, so a later object's effect
shortfall can precede an earlier object's insert violation, and the two can
differ in retry eligibility. A grouped insert across objects reports its
statement's own error, which can name another violation than its earliest
failing row would alone. Both extend departures `m-execution` already accepted
for ordered transport and grouped temporal openings.

Three alternatives were rejected. Keeping each object's close next to its
successors would leave effects and inserts interleaved, so neither call shape
could batch across objects. Sorting a group by key would order nothing across
groups or transactions, and under Locking it would not prevent the deadlock on
the shared lock's upgrade; a cross-transaction lock-order protocol is separate
work. An unbounded group would let a failing insert waste work, and hold
locks, in proportion to the whole flush.

*Superseded in part (2026-10, [ADR 0080](0080-write-groups-hold-up-to-1024-settled-writes.md)):*
a group now holds at most 1,024 settled writes, because each effect shape of a
group executes as one statement, and its effects run shape by shape, so an
effect may move past another object's effect and fail ahead of it. Effects
still run before inserts, each write's own steps keep their order, and the
bound's purpose stands.

*Superseded in part (2026-12, [ADR 0105](0105-a-flush-keeps-authored-order-and-moves-a-write-only-to-batch-it.md)):*
mutation phases and regions are gone. A flush keeps authored order and places
each write in a Write Batch; a group may span consecutive batches, takes no
write of existing state once it holds an insertion, and merges effects only
within their batch. Effects still run before inserts within a group, each
write's own steps keep their order, and the reasons for bounding a group stand.
