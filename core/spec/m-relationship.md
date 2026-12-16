# m-relationship — Relationship Formation

The resolver preserves defining and reverse declarations. The Relationship
Rule Set checks them and the compiler pairs their directions.

## Formation contribution

The module contributes the required `m-relationship` Rule Set and one Model
Compiler, which requires no other facet. Its complete Issue Code set is:

| Code | Rule |
|---|---|
| `relationship-join-source-invalid` | A defining join's source Attribute is neither declared on nor inherited by the declaring Entity. |
| `relationship-join-target-invalid` | A defining join's target Attribute does not belong to the target Entity established by the declaration reference. |
| `relationship-join-type-mismatch` | Resolved defining join endpoints have unequal declared neutral types or multiplicities. |
| `relationship-cardinality-join-mismatch` | Cardinality and join orientation cannot identify the required one/many sides. |
| `relationship-reverse-cycle` | Following the reverse chain revisits a declaration. |
| `relationship-reverse-not-defining` | A reverse names a reverse whose chain reaches a defining declaration. |
| `relationship-reverse-inconsistent` | A reverse declaration's source/target orientation is inconsistent with the defining direction. |
| `relationship-defining-duplicate` | More than one reverse declaration claims the same defining declaration. |
| `relationship-order-on-to-one` | Ordering is declared for a direction whose target multiplicity is One. |
| `relationship-order-attribute-invalid` | An ordering term does not name an Attribute declared on or inherited by the target Entity, or names a scalar collection. |

For both reverse-chain failures, report each offending Relationship at its
own declaration and relate only its immediate peer, including for a self-cycle.

Reference absence is a foundational `m-metamodel` issue, not a second
relationship-owned missing-reference code.

Every defining join MUST have exactly equal declared neutral scalar types at its resolved source and target, including inherited Attributes. Int32 differs from Int64, and String differs from Uuid; input coercion, Wire spelling, physical layout, and database casts do not establish equality. Both endpoints MUST also have equal multiplicity; because a primary key is never a scalar collection (`m-metamodel`), an endpoint that is a scalar collection always fails this rule or the cardinality rule. Existing ownership, key orientation, cardinality, ordering, and nullability rules still apply.

A type mismatch is reported only when both endpoints resolve. Its location is the defining Relationship Declaration, its related locations are the join-addressed source and target Attributes in that order, and its message identifies both addressed endpoints and declared types. An inherited Attribute supplies its ancestor's declared type without replacing the descendant-addressed diagnostic location. Type, cardinality, and ordering defects aggregate independently after foundational resolution succeeds. Reverse declarations derive the same validated join and emit no second type-mismatch issue.

## Validation-time join-endpoint projection

Before facets exist, Storage Layout needs the Attributes that have a
direct role through a join. Project from the Candidate Metamodel without
emitting issues or relying on another Rule Set's result.
[`m-model-formation`](m-model-formation.md#invocation-and-ordering)
governs invocation and issue order.

For each defining relationship resolve the source on its declaring Entity
and the target on its referenced Entity, including inherited Attributes.
If both resolve, contribute both Attributes' declaring Identities. Otherwise
contribute neither. Reverse declarations add no endpoints. An excluded
endpoint can still incur an independent Storage Layout issue.

## Facet

The Relationship Facet answers one **Relationship Metadata**
(`RelationshipMetadata`) value per accepted declaration, by its Relationship
Identity and as a per-Entity enumeration. A value
states its direction: its identity, cardinality, `join` from `source` to `target`
Attribute Identity, the local name of its `reverse` when it has one, whether it is
`dependent`, and its ordering.

Exact lookup is total and nonthrowing. Per-Entity enumeration returns absence for
an unknown Entity, empty for a known Entity with none, and otherwise preserves
local declaration order.

The compiler returns one directional value for every accepted declaration,
swapping join sides and inverting cardinality for reverse directions. The target
is `join.target.entity`.

The facet also answers, per Entity, the **references** its rows hold: each a
holding Attribute and the Entity whose primary key it holds. An Entity's
references include those an ancestor holds and those formed by a relationship
declared on either side, whatever the target's temporal shape (*Reference
direction*).

`RelationshipOrder` contains one target Attribute Identity, Ascending or
Descending Sort Direction, and NullsFirst or NullsLast Null Placement. An
omitted authored direction normalizes to Ascending and an omitted authored
placement to NullsLast, which is the canonical placement in either direction.
Placement is independent of direction and is observable only on a nullable
Attribute (`m-dialect`). A term orders by one scalar value, so it never names a
scalar collection, which has no whole-collection ordering. Direct many-to-many
is invalid; applications use an explicit association Entity.

### Reference direction

Every accepted relationship joins a side its cardinality calls One on that
side's primary key (`relationship-cardinality-join-mismatch`), so every reference
names a primary key. A defining declaration forms the references of its
association, and a reverse declaration adds none:

| Relationship | The side that holds the reference |
| -- | -- |
| many-to-one or one-to-many | the many side |
| one-to-one, one side joined on its primary key | the side joined on another Attribute |
| one-to-one, both joined on their primary keys, `dependent` | the owned side, the target |
| one-to-one, both joined on their primary keys, not `dependent` | both sides, each holding the other |

A `dependent` relationship marks its target as **owned** by its source; between
two primary keys that also says which side holds the reference. A database
whose foreign key points from the owner to the owned side does not match a
`dependent` declaration.
