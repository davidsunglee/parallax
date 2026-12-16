# m-navigate — Relationship Navigation

`m-navigate` owns relationship joins and as-of propagation. Consume
`m-relationship`'s symmetric Relationship Facet without reparsing or
pairing reverse declarations. `m-sql` owns SQL emission and
`m-read-planning` owns deep fetch.

## Navigation → join semantics

Derive correlation columns and cardinality mechanically from the
resolved Attribute-to-Attribute join and Relationship Metadata.
`one-to-one` and `many-to-one` are to-one, `one-to-many` is to-many.

A **to-many** relationship is reached only through a quantifier (`m-predicate`
`any` / `all` / `none`), which lowers to a **correlated `EXISTS` sub-select**
(`m-sql`): it filters the queried entity by the related rows that satisfy (or,
for `all`, contradict) the quantifier's `where` without joining the related
columns into the projection, so a to-many traversal **MUST NOT** multiply the
queried entity's rows. A **to-one** relationship is reached by single-valued
traversal — a dotted path or a target-local `narrow` — which lowers to a
correlated **scalar subquery** over the target's candidates (`m-sql`): zero
candidates supply no value, one supplies the result, and more than one fail the
statement where it is evaluated. Where the target's physical keys — or its
logical key at one temporal perspective per axis, below — prove at most one
candidate, the traversal may instead read a shared `left join` (`m-sql` *Shared
to-one joins*), which supplies no value for a missing target and cannot multiply
the queried entity's rows over valid storage; an unproven navigation always
keeps its scalar subquery. A presence test of the relationship itself is not a
value dereference: it lowers to a correlated `EXISTS`, or reads a join another
demand already shares, and asserts nothing about cardinality. A relationship
match (`m-predicate` `exists` / `notExists` with `where`) is the same
existential test with its complete operand evaluated in each candidate's own
scope, so several candidates are inputs to match rather than a failure; a dotted
prefix before the matched relationship, or a dotted path inside the operand, is
still single-valued traversal. No form fetches the related object or marks a
relationship loaded.

Address Value Object fields through their owner. Reject Value Object
segments in Includes (`m-read-planning`).

## As-of propagation across relationships

Propagate the root's pinned coordinates automatically through every
relationship predicate and Include step, matched by axis. Non-temporal
entities carry no term and never interrupt propagation. A target axis
absent at the root selects Latest. Apply each target's own `m-temporal-read`
predicate inside the navigation or fetch after the correlation or
gathered keys, binding Valid Time before Transaction Time.

Count only candidates visible at the navigation's coordinates. A logical
key and one coordinate per axis select at most one milestone because
milestones of one object never overlap (`m-temporal-write`).

The rule extends from the query algebra to **object graphs**: every included
relationship inside a snapshot graph (`m-snapshot-read`) resolves the target
timeline **at the graph's pinned coordinates**, matched by axis.
A graph's pointers cannot silently cross temporal contexts, and a view
materialized from a `history` read (standing at its milestone pin,
`m-temporal-read`) dereferences at its own edge.

A reached relationship's **temporal perspective** is, for each axis its target's
family declares, **latest** or **at** one propagated instant, and no axis for a
non-temporal target. Propagated coordinates are managed Timestamp values, so
propagation raises no literal failure.

## Polymorphic navigation

A relationship target (`RelationshipMetadata.join.target.entity`) may be a
**polymorphic position** in an inheritance family (`m-inheritance`): an
**abstract root** (reaching any concrete subtype in the family), an **abstract
subtype** (reaching only its concrete descendants), or a **concrete subtype**
(monomorphic). A quantifier over the relationship resolves the target to its
**effective concrete-subtype set** and constrains the correlated sub-select to
exactly that set — the same effective-set derivation a top-level read uses,
applied at the relationship target. A to-one navigation evaluates **every**
declared candidate in that set, so no subtype condition can hide a second
candidate.

`narrow` (`m-predicate`) MAY appear in a quantifier's `where` to test the related
element, or carry a `path` to test a reached to-one target. Context supplies the
target's polymorphic position, and `narrow.to` is `m-inheritance`'s shared Subtype
Selection. A narrow whose resolved concrete set is **not a subset** of the
relationship target's effective concrete set is rejected
(`narrow-outside-relationship-target`, `m-case-format`) — narrowing to a concrete
outside the reachable set, even a **sibling** sharing the family root, is invalid.

Apply the [polymorphic quantifier rules](m-sql.md#polymorphic-relationship-quantifiers).
Propagate as-of values to every temporal concrete branch after its
correlation predicate.

## Dependent and reverse relationships

- A **reverse** Relationship Metadata value is the same association navigated
  from the target Entity back to the defining source. `m-relationship` has
  already swapped its join and inverted its cardinality; navigation and deep
  fetch therefore consume either direction identically.
- A **dependent** relationship (`dependent: true`) is relationship metadata
  ([`m-relationship` *Reference direction*](m-relationship.md#reference-direction))
  and does not change read-side navigation or deep fetch.

## What the harness verifies

Read cases compare golden results with `then.rows` and independent
`referenceSql` (`m-case-format`). Check a multi-candidate scalar
navigation against the provider's native error.
