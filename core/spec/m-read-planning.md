# m-read-planning — Read Planning

Read planning resolves inheritance position, temporal visibility, projection
and include fetches for flat and graph reads, including target and coverage
reads requested by writes. Write execution decides the evidence required.
Planning performs no I/O or publication. `m-sql` lowers the plan and
`m-read-delivery` executes it.

## Include planning and deep fetch

Reject Value Object segments in an [Include Path](m-object-query.md#include-path-grammar).
A Value Object materializes in its owner's read.

## Deep fetch: one query per non-empty fetch

Plan the canonical Include Paths as an **include tree**. Below the root,
each **include position** is identified by its parent position, relationship
and view. Each distinct **navigation** into it (one relationship step per
resolved source set) has one **fetch**, except back references. Materialize
all prefixes and fetch shared prefixes once.

The SQL statement count is **at most `1 + L`** for `L` distinct navigations.
After the root read, for each navigation:

1. For a **back reference** (a to-one reversing the arriving navigation),
   attach the already-fetched object the arriving navigation started from.
   This requires no fetch.
2. Otherwise gather distinct correlation keys from the admitted parent
   rows. An empty key set or a target with no concrete subtype issues no
   SQL. Load the view as empty (to-many) or null (to-one) on each admitted
   parent. Descendants see no parents.
3. Every other fetch issues exactly one child statement constrained to the
   gathered keys, including for polymorphic targets
   ([deep-fetch SQL](m-sql.md#deep-fetch--one-statement-per-navigation)).
   Fan the results back in memory as a list or a single object or null.

A back reference ends its path. A path continuing past one, such as
`Order.items`, `OrderItem.order`, `Order.items`, **MUST** be rejected before any
SQL with `deep-fetch-past-back-reference` (`m-case-format`).

### The 1 → N → N proof

Two successive nonempty to-many fetches take three statements including
the root, independent of fan-out.

### Ordered to-many children

Every child query for a relationship declaring `orderBy` must render its
keys in sequence with their direction and Null Placement (defaults `asc`,
`last`) and preserve that order in each assembled list. Without `orderBy`
the order is unspecified.

## Polymorphic and narrowed deep fetch

A deep-fetch navigation whose relationship target is a **polymorphic position**
(`m-inheritance` — an abstract root or abstract subtype) eagerly fetches concrete
instances across the family. `m-object-query` owns the segment's optional
`narrowTo` grammar; this planner resolves that shared Subtype Selection and
fetches only the resolved subset of the relationship target. A selection escaping
that target is `narrow-outside-relationship-target` (`m-inheritance`).

**A narrowed navigation populates a distinct narrowed relationship view**, keyed
by a **derived** name rather than the ordinary relationship name:

```text
<relationshipName>[<ConcreteSubtype>,<ConcreteSubtype>]
```

- the **local** relationship name (never the qualified `Class.rel` ref);
- the **effective concrete-subtype set**, in the family's canonical **Entity
  Identity order** (`m-inheritance`; never abstract names, never a `tagValue`), rendered
  with each concrete's family variant spelling and comma-joined with **no
  spaces**. A family-unique local name stays bare; duplicate local concrete names
  use their canonical qualified Entity spellings.

So `Person.pets` narrowed to `[Pet]` (or, equivalently, `[Cat, Dog]`) both derive
`pets[Cat,Dog]`. A narrowed include populates that view **only**; it does **not**
mark the broad relationship loaded, and a **broad** navigation keeps the ordinary
relationship key. A view's child objects carry `_type` as every inheritance
participant's nodes do (`m-inheritance`), a single-concrete narrowed view's included.

A back reference fills a narrowed view without a read, under either
inheritance strategy: the narrow selects among the already-fetched objects by
concrete type.

Deduplicate by relationship, whether `narrowTo` was authored, and
effective concrete set. Equivalent narrowed selections share one fetch.
Even a narrowing covering every concrete remains distinct from broad.

### Path-root guards

`appliesTo` restricts the source roots that supply the first fetch's keys.
It creates no view. Unselected roots remain unloaded on that path.
A segment's `narrowTo` still determines the view on selected roots.
Descendant fetches follow their own branch's parents.

At a shared include position, deduplicate fetches only for equal resolved
source sets, including a guard equivalent to broad. Disjoint, overlapping
or strictly contained sets keep separate fetches. Overlap between paths
is legal even though alternatives within one Subtype Selection must be
disjoint. Each overlapping root receives the same view from both fetches.

## As-of propagation

A deep fetch as of an instant yields a **point-in-time-consistent object
graph**. The per-navigation as-of propagation rule (matched by axis, defaulting
unpinned axes to latest) is owned by `m-navigate` and applies inside each
fetch's child query.

## Child reads over gathered keys

An include position's fetch is built from already-resolved metadata and the managed key
values gathered from materialized parents, so it raises no authored-name,
type-inference, or literal failure of its own (`m-object-query`). Every gathered key
satisfies the correlation Attribute's neutral type; a key that does not is an
internal framework error, never a `neutral-literal-*` rejection.

## What the harness verifies

Deep-fetch cases check `then.databaseCalls`, keyed statements and binds,
omitted fetches and `then.graph`. For ordered to-many positions the harness
independently checks returned order against the declared keys.
