# m-planned-step — Planned Steps and State Observations

`m-unit-work` settles writes into Planned Steps using State Observations.
`m-write-payload` prepares their persisted values. `m-sql` lowers them.

## Planned Steps

A **Planned Step** settles one stored effect before SQL lowering:
its Write Target, assignments or openings, concurrency condition and
expected effect. State it in Attribute and Value Object identities,
never columns, property names or SQL order. Distinguish the following
kinds regardless of representation or shared statement (`m-execution`).

| Step | Meaning | Expected effect |
|---|---|---|
| Planned Insert | opens one or more rows of one member set | none |
| Planned Update | revises existing Non-Temporal rows in place, uniformly | as *Affected Rows Policy* states |
| Planned Delete | physically removes Non-Temporal rows | as *Affected Rows Policy* states |
| Planned Close | closes one current temporal milestone | exactly one row |
| Planned Temporal Revision | revises in place a current milestone the attempt opened | exactly one row |
| Planned Temporal Removal | removes a current milestone the attempt opened | exactly one row |
| Planned Temporal Guard | proves a pre-attempt milestone still stands as observed, changing nothing | exactly one row |

### Write Rows, Row Origin, and Close Cause

A **Write Row** represents state before settlement chooses opening or
in-place revision, including carried state. Planned Insert entries
are Write Rows.

Its **executed assignments** are authored assignments plus audit values
added by finalization, each with the row's value. Other members come from
the predecessor. Infer nothing from equality or object identity. Rows
reached by the same assignments share one executed set. New lineages
write every member they hold and need no such set.

**Row Origin** says how a Write Row came to be, and each row has its own, so a
multi-row insert whose rows have different origins keeps that distinction:
`NewLineage` begins a new Provenance Lineage; `CarriedFrom` carries represented
state unchanged from its predecessor; `ChangedFrom` changes it. **Close Cause**
says why a close ended a milestone: an update verb produces `Superseded`; a
terminate verb produces `Terminated` even when Bitemporal head or tail successors
survive — those survivors are independently `CarriedFrom`. Audit reads both
(`m-unit-work` *The planning pipeline*).

A row merged from several adjacent produced rows of identical persisted state
(`m-temporal-write` *Merging produced successors*) is one Write Row over the
merged Valid Time. Its origin is the origin of the produced row whose prepared
state it stores, which describes how that state is assembled, not which
predecessors it covers: every merged row's contributions, each a predecessor
over the part of the row it contributed, belong to the completion its settled write publishes
(`m-unit-work` *Write Groups complete before later work runs*), never to a
second origin or a list of predecessors on the row.

### Planned rows and assignments

A **Planned Row** is the immutable, duplicate-free complete semantic contents of
one Write Row, including framework-owned version, temporal, and audit
attributes the planner derived. **Planned Assignments** is nonempty, immutable,
and duplicate-free, and unlike a Planned Row it names only the members its step
changes. Entity Layout continues to decide physical `SET` and bind order
(`m-sql`).

### Write Target

A **Write Target** is the semantic row selection of a Planned Step. It is
distinct from observed predecessor state and from any concurrency condition, and
it is one of three meanings:

- A **Key Target** addresses rows by complete primary-key values. One key and
  several keys are cardinalities of one target, not two.
- A **Resolved Mutation Selection** addresses the rows a resolved Predicate
  selects, for a predicate-selected write (`m-predicate-write`).
- A **Milestone Target** addresses one current milestone by its complete physical
  address (`m-temporal-write` *The close addresses a Milestone Target*).

### Write Gate and the concurrency decision

A **Write Gate** adds an equality condition. A **Version Gate** compares
a row's version with the write's starting version (`m-unit-work` *Version
values are framework-owned*). A **Temporal Gate** compares a milestone's
Transaction-Time start. Record **Ungated** explicitly when neither applies.
`m-concurrency` governs gate presence uniformly across verbs.

### Affected Rows Policy

Resolve each non-insert step's Affected Rows Policy before lowering.
The target expects any count for predicate selection, the key count
for a keyed step and one for a milestone. The concurrency decision
classifies shortfalls:

- a **gated** shortfall is `OptimisticConflict`, or `FailedPrecondition` where
  the gate binds a caller's stated revision rather than an observation;
- an **ungated observation-requiring** shortfall is `StaleWrite`; and
- an **observation-free keyed** shortfall is `MissingTarget`.

An **excess** over any exact count is always Cardinality Corruption. It is an
invariant failure rather than a concurrency outcome, so it is not one of the
shortfall tags. A Planned Insert carries no Affected Rows Policy.

The tags are **neutral**: the plan names an outcome class, never a language's
exception type.

## State Observation

```text
StateObservation =
    VersionObservation(observed_version)
  | TemporalObservation(predecessor)
```

A **State Observation** is the database evidence a surviving write against
existing state retains. Transaction-Time-Only and Bitemporal entities have
**identical** observation requirements; the accepted Temporal Facet — not a
separate observation variant per temporal flavor — decides which topology
applies.

### Object State Key

An observation is evidence about **one exact observed state**, and that state is
what addresses it:

```text
ObjectStateKey =
    VersionedObjectStateKey(object, version)
  | TemporalObjectStateKey(object, milestone)
```

An **Object Key** combines Entity Identity and ordered primary-key
values across states for coalescing, cancellation and buffered-insert
recognition. An **Object State Key** identifies one observed state for
eligibility and claims. Always derive its coordinate from the observation's
own evidence. Never address observations by identity alone.

Inserts and unversioned Non-Temporal writes have no Object State Key.
Only the latter claim the stored object's Object Key under a shared
lock (`m-unit-work` *Observed-State Coalescing*).

Unlike a snapshot resolution key (`m-snapshot-read`), a temporal state
key uses the observed milestone, so distinct query pins resolving to one
milestone give one piece of evidence.

### Predecessor Row

A **Predecessor Row** is the complete, immutable persisted state a Temporal
Observation retains: every applicable scalar Attribute value, every complete
Value Object occurrence, the complete primary key, every temporal bound, and
every audit value. Completeness is required
because temporal expansion carries members the authored mutation never mentioned,
and because audit finalization must distinguish `m-edit`'s carried state from its
authored assignments without a second read (ADR 0042).

The state is immutable: nothing a caller does to a value after a read changes
what a successor stores, and no consumer hands retained state to a caller that
could change it.

A Predecessor Row additionally retains every **undeclared key** its documents
hold, at every depth and under either Storage Layout: the keys no member declares
in the shared Structured Column under Relational Document Layout, and in each
Value Object occurrence, whether it is stored in that column or in a Column of its
own. The form is the binding's: the raw document, the undeclared keys alone, or a
document kept only where it holds one. Retained state is read-only, and it is no
member: it never surfaces as a result field or an Entity member.

Retention costs no additional query. A temporal write already materializes its
predecessor to obtain the key, milestone bounds, and complete state; the read
that observed it projects every Structured Column for that observation anyway,
and this rule says only that the observation path carries the undeclared keys
forward instead of discarding them once known members are decoded.

A successor writes the retained undeclared keys outside its executed
assignments (`m-write-payload`). Replace an assigned occurrence's entire subtree
at either cardinality even for equal values: omitted members and undeclared keys
inside that subtree disappear. An assigned nullable member with no value has no
key. Everything else keeps its value.

## Write payloads

A Planned Step states what a write means; what it **persists** is its payload:
the cells a row stores and the values a revising step assigns, in Table Layout
slot order. Each cell is identified by model identity — a member, the Table's
shared Structured Column, or the table-per-hierarchy discriminator — never a
physical column. A value is a planned scalar, a
complete encoded document, the discriminator's tag, or, for a revising step's
shared Structured Column, the ordered patches it applies. `m-write-payload` owns
how a payload is assembled. Settlement and lowering reach preparation through an
interface this module declares, so no Planned Step depends on storage placement.
No SQL, dialect object, or driver value enters a payload or a plan.
