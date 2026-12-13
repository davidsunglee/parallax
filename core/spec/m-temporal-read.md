# m-temporal-read — As-Of Temporal Reads

`m-temporal-read` owns temporal coordinates and injected as-of predicates.
`m-object-query` owns Temporal Selection and `m-sql` owns emission.

## Canonical terminology

The portable names below are normative. Each binding owns its API spellings.

| Surface | Valid Time | Transaction Time |
|---|---|---|
| Meaning | When a fact is true in the modeled world | When a fact is present in the database |
| Core dimension | `ValidTime` | `TransactionTime` |
| Core shape variant | declared by `Bitemporal` | declared by `TransactionTimeOnly` and `Bitemporal` |
| Descriptor `temporality` deriving it | `bitemporal` | `transaction-time` and `bitemporal` |
| Temporal Selection key | `valid-time` | `transaction-time` |
| Derived start Attribute | `validStart` | `txStart` |
| Derived end Attribute | `validEnd` | `txEnd` |
| Framework-fixed start column | `from_z` | `in_z` |
| Framework-fixed end column | `thru_z` | `out_z` |
| Compatibility Pin key | `valid-time` | `transaction-time` |
| Relationship propagation coordinate | root Valid-Time coordinate | root Transaction-Time coordinate |
| Write lower-bound argument | `validFrom` | transaction clock supplied by the Database Root |
| Bitemporal bounded-write upper bound | `until` (a Valid-Time bound) | not caller-authored |
| Optimistic temporal observation | not a version | observed `txStart` / physical `in_z` |
| Finite-pin mutation error | writable retroactive correction | `transaction-time-pin-read-only` |

The retired business/processing vocabulary is not an alias. Physical column
names remain stable but never identify a dimension. Neither the Attribute names
nor the columns are authored: a descriptor spells the `temporality` profile and
`m-descriptor` derives both. A public `AsOfAxis`
authoring abstraction does not exist; the core metadata value is
`AsOfAxisMetadata(dimension, start_attribute, end_attribute)`.

## Interval and metadata model

Every axis is `[start, end)`. An axis is current when `end = infinity`. Axis
Metadata contains no query default, inclusivity option, name, kind, or physical
column. Both referenced Attributes are distinct local Timestamp Attributes of
the containing Entity.

Transaction-Time-Only declares Transaction Time. Bitemporal declares Valid
Time followed by Transaction Time. Under inheritance, only the root declares
axes and every descendant receives the same effective set through the Temporal
Facet.

## The Temporal Facet

The Model Compiler consumes the Inheritance Facet and produces the immutable
`TemporalFacet`. The module contributes no Rule Set or Issue Codes — malformed
axes are rejected by `m-metamodel`'s foundational rules and axis root ownership
by `m-inheritance` before any compiler runs.

The facet answers an Entity's **Temporal Shape** and its axis for one Temporal
Dimension:

```text
TemporalShape =
    NonTemporal
  | TransactionTimeOnly(transaction_time: AsOfAxisMetadata)
  | Bitemporal(valid_time: AsOfAxisMetadata,
               transaction_time: AsOfAxisMetadata)
```

Both lookups are total and nonthrowing. Return no shape for an unknown
identity and no axis for an unknown identity or undeclared dimension.
Every accepted Entity derives its shape from its membership's
[as_of_axes](m-metamodel.md#entity-metadata), retaining the declaring
root's Attribute Identities. A standalone Entity is its own root.
Valid-Time-Only is unsupported.

## Latest and Now

Only omitted Transaction Time defaults to Latest, before canonical
serialization. Bitemporal queries require explicit Valid Time. A current
clock instant is an ordinary finite coordinate. Neither descriptor nor
query serde accepts `now`.

| Coordinate | Injected predicate | Binds |
|---|---|---|
| Latest | `end = ?` | `[infinity]` |
| finite `d` | `start <= ? and end > ?` | `[d, d]` |

The injected temporal terms follow the user predicate in canonical bind order.
For Bitemporal reads, Valid-Time terms precede Transaction-Time terms.

A finite coordinate is already a managed UTC Timestamp and `Latest` is the
`m-core` infinity sentinel, so injection raises no literal failure. A public
query's authored temporal strings are decoded once while `m-object-query`
validates the query, before this injection step.

## Selections

Apply [one selection per dimension](m-object-query.md#temporal--temporal-selection-per-dimension)
independently. `asOf` pins one dimension, `asOfRange` scans milestones
overlapping `[start, end)` and `history` scans the full chain without a
predicate on that dimension.

## Pinning, edges, and relationships

A Pin contains every selected dimension that is pinned rather than scanned; its
coordinates may be Latest or finite. An Edge contains one finite start instant
for every declared dimension of a materialized milestone. History and range
results use the milestone's own start as their Edge coordinate. A **milestone
pin** is the Pin of one history or range root: it holds that root's own Edge
instants, so each root of the result stands at its own.

Propagate normalized coordinates by dimension across relationships
as specified in [`m-navigate`](m-navigate.md#as-of-propagation-across-relationships).

## Writes

The Database Root's clock supplies the Transaction-Time instant. A
Transaction-Time-Only write has no Valid-Time argument. For Bitemporal
writes [`m-temporal-write`](m-temporal-write.md) determines `validFrom`
from the write form and its source. A bounded write requires `validFrom < until`.

## Verification

See the [half-open boundary case](../compatibility/cases/m-temporal-read-008-as-of-boundary-half-open.yaml)
for a read at the instant one milestone replaces another.
