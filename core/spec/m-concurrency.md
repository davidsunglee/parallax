# m-concurrency — Concurrency Policy

Concurrency policy is an accepted-model fact. This module holds no
transaction state and neither plans nor executes writes.

## Model-formation contribution

The module's Rule Set judges the Candidate Metamodel, and its Model Compiler
consumes the Inheritance Facet and the Temporal Facet through
`m-model-formation`. The Rule Set owns exactly two Issue Codes:

- `concurrency-multiple-version-attributes` — a declaring position names more
  than one explicit version Attribute (`optimisticLocking: true`, `m-descriptor`);
- `concurrency-temporal-explicit-version` — a declaring position with a
  Transaction-Time As-Of Axis also declares an explicit version Attribute.

A version Attribute declared below its family root is refused by
`m-inheritance` (`inheritance-optimistic-locking-not-root-owned`), so a family
is versioned together or not at all.

## Per-Entity concurrency facts

The accepted model's Concurrency Facet answers, for each Entity, its Effective
Concurrency Strategy under a Concurrency Preference, its version source, and what
its existing-row writes settle against. Each answer is uniform across an
inheritance family, whose root decides it. A Concurrency Preference and an
Effective Concurrency Strategy are each `locking` or `optimistic`.

### Version sources

A family has exactly one version source: **explicit version**,
**Transaction-Time version**, or **Unversioned**.

- **Explicit version** names the family root's `optimisticLocking: true`
  Attribute, and every descendant reports the root's identity.
- **Transaction-Time version** applies to every Entity whose Temporal Shape
  declares Transaction Time and names that axis's start Attribute: the observed
  `txStart` (physical `in_z`) of a milestone is its version, and a fresh
  milestone's start is the advance. No column holds a version number.
- **Unversioned** is the remaining case: a Non-Temporal family with no version
  Attribute.

Every supported temporal formation contains Transaction Time.

## Strategy derivation

Combine the unit of work's single Concurrency Preference (`m-execution`
*Option resolution*) with each Entity's version source.

| Concurrency Preference | Version source | Effective Concurrency Strategy |
|---|---|---|
| `locking` | any | **Locking** |
| `optimistic` | explicit version | **Optimistic** — gates on the starting version |
| `optimistic` | Transaction-Time version | **Optimistic** — gates on the observed `txStart` |
| `optimistic` | Unversioned | **Locking** — the fallback |

Use the addressed Entity's strategy independently per read, deep-fetch
level and write. There are no per-Entity overrides.

## What each strategy promises

- **Locking.** A participating object find **MUST** take a shared row lock on
  what it reads, with no locking SQL from the caller, and holds it until the
  transaction ends, so a concurrent transaction cannot mutate the row out from
  under a read-then-write. An observation-requiring write is `Ungated`: the lock
  its required observation took is what makes it correct (`m-unit-work` *What
  licenses a Locking write*). A target write has no source, so its own
  acquisition takes that lock; a live read holding it may stand in, which
  `m-unit-work` *Target writes* permits and does not require.
- **Optimistic.** A participating object find takes no lock. An
  observation-requiring write gates on the version or `txStart` its observation
  carries, so the database detects an intervening write.
- **Both.** Observation-requiring writes retain their observations.
  See `m-unit-work` *Version values are framework-owned* for the
  starting versions licensed by each authority.

Which reads participate, and that standalone and read-only reads take no lock,
belongs to `m-unit-work` and `m-execution`. Whether a participating read takes
the lock is decided by its owner from this strategy: `m-read-delivery` for an
object find, `m-unit-work` for a write's acquisition read. Where and how a lock
attaches belongs to `m-dialect` and `m-sql`.

### Effective Concurrency Strategy determines the gate uniformly

The target's Effective Concurrency Strategy alone determines presence
of an observation-bound [Write Gate](m-planned-step.md#write-gate-and-the-concurrency-decision).
Apply it uniformly across verbs. Observation requirements do not change.

## What a write settles against

Under *Observed-State Coalescing* (`m-unit-work`), versioned and temporal
source writes claim the observed state. Distinct states of one key are
independent intents. Unversioned writes claim the object protected by
the shared row lock. Inserts settle against nothing.

## Version arithmetic

The framework sets an explicit version to **1** on insert. Refuse
authored version members regardless of value and overwrite internally
carried versions (`m-unit-work` *Serialized write elaboration*).
Every successful `UPDATE` stores the starting version **plus one**
under either strategy. At the declared `Int32` or `Int64` maximum,
refuse an advance as `version-exhausted` during flush planning, before
issuing any write in that flush, which dooms the attempt
([Abort](m-unit-work.md#abort)). Check only updates that survive coalescing
and no-op elimination.
This failure is terminal. Never wrap, widen or reuse the version.
An empty amendment and a deletion require no advance.

## What the suite pins down

The formation rules and every Facet answer are proven by each language's own
suite over the corpus models.
