# Python declarations

This document owns Python authoring choices beyond the portable
[Metamodel](../../../core/spec/m-metamodel.md),
[Model Formation](../../../core/spec/m-model-formation.md), and
[Wire](../../../core/spec/m-wire.md) contracts. Public signatures and their
types are defined in the exported Python modules; executable examples live in
the [API suite](../tests/api/).

## Classes and names

Applications declare Pydantic-based `Entity`, `TxTemporal`, `Bitemporal`, and
`ValueObject` classes. An Entity has exactly one Parallax base; unrelated mixins
and multiple Parallax bases are refused. Domain Entity inheritance requires an
explicit `inheritance=` role. Class creation validates Python declaration shape;
`DomainModel` construction judges model-wide relationships and formation rules.
There is no global model registry and no generated class surface.

Entity `name=` overrides the class name verbatim. `namespace=` is local to each
class and is never inherited from a base or module. Entity tables are explicit.
The class header uses exceptional `persistence=READ_ONLY` and
`layout=Document(column=...)`; omission means Read Write and Columns, and
`layout=Columns()` states that default explicitly. Descendants
cannot redeclare a family's persistence or layout. A Read Only family takes no
writes ([Unit of Work](../../../core/spec/m-unit-work.md#writes-to-a-readonly-family)).
Inheritance uses `AbstractRoot(strategy)`, `AbstractSubtype`, and
`ConcreteSubtype`; a TPH concrete subtype supplies `tag_value=`, while a TPCS
concrete subtype supplies its table.

`Document`'s column defaults to `payload` at authoring; accepted metadata and
descriptor output always contain that resolved name, and reading a layout back
answers the same `Document` class an author writes. `Document` and
`Document()` are equivalent, as are other all-optional variant classes and
their zero-argument instances. Required-argument variants must be instantiated.

Python member names become canonical names by removing each underscore and
capitalizing the following character. `attr(name=...)` and `rel(name=...)`
override that conversion; collisions are rejected at class creation. Storage
selection follows identity selection: explicit `column=` wins, otherwise the
portable `default_column_name` is applied to the resolved canonical name.
Descriptor input already uses canonical names and is never reverse-converted.
Strings in `join`, `reverse_of`, `order_by`, and `index` use Python declaration
names, not canonical spellings.

Mapped names cannot shadow framework query, inspection, edit, serialization,
Pydantic state, or object-layout members, nor any operation a member expression
answers itself (`any`, `all`, `none`, `element`, `exists`, `is_a`, the scalar
operation methods, and the like): such a member keeps its canonical name under a
free Python name through explicit renaming. `model_*` and `__parallax_*` names are
reserved, including unannotated class-body bindings. Framework temporal members
cannot be redeclared. The exact rejected spellings are pinned by declaration
tests and the frontend's reserved-name checks.

`TxTemporal` supplies `tx_start` / `tx_end`, stored in `in_z` / `out_z`;
`Bitemporal` also supplies `valid_start` / `valid_end`, stored in
`from_z` / `thru_z`. Each start is an `Attr[datetime]`; each end is an
`Attr[datetime | TemporalBound]`, whose open value is `TemporalBound.INFINITY`,
the [temporal infinity](../../../core/spec/m-core.md#temporal-infinity) that is
distinct from every finite instant and from `None`. They use ordinary
member-name conversion and are framework-owned: direct construction and edits
cannot author them. There is no public temporal-axis declaration or column
override.

## Attributes and relationships

`Attr[T]` is the member annotation for scalars and Value Objects. Its assignment
slot may contain `attr(...)`, never a bare default value. Nullability comes only
from the annotation (`T | None`); there is no `nullable=` option. `int` means
Int64 and `float` means Float64; `type=Int32` and `type=Float32` narrow those
families. Numeric requires both `precision=` and `scale=`. `parallax.core`
publishes each Neutral Type as the class an attribute's metadata reads back, named
as the core names it. `primary_key=True` means application-assigned;
`KeySequence(name, *, batch_size=100, initial_value=1, increment_size=1)` implies
an integer primary key, and `PkGeneration` names the two generations. A `KeySequence` key defaults to
unset: constructing an instance without it reads `None` and leaves it out of
`model_fields_set`, an explicit `None` fails the key's own `int` validation, and
an explicit `0` is a supplied key. `edit` keeps an unset key unset. No free-form
JSON member annotation exists.

Ineligible key types and incompatible generation fail at class creation with `UsageError` and code `entity-option-context-invalid`, before a `DomainModel` can be constructed. Eligibility belongs to the [Metamodel](../../../core/spec/m-metamodel.md#attributes-and-primary-keys). Public descriptor inputs reject serialized key-policy violations in the schema phase instead.

`Rel[T]` requires `rel(...)`. Its defining form names `cardinality`, `join`,
optional `dependent`, `order_by`, and `name`; its reverse form names
`reverse_of`, optional `order_by`, and `name`. Mixing the forms is refused.
A class or qualified string reference is exact; a bare string is relative to
the declaring namespace. Resolution uses the Domain Model's candidates, never
module globals or `eval`.

`Rel[T]` and `Rel[T | None]` are to-one; `Rel[tuple[T, ...]]` is to-many and
never nullable. Annotation optionality must exactly match the model's
loaded-null possibility. Mismatches are reported together at model construction
as `entity-relationship-annotation-mismatch`. Unloaded is never `None`.
Relationship ordering uses target-local names, with `asc` / `desc` for direction
and optional single-shot null placement. A bare name is ascending; omitted null
placement is last in either direction.

`Attr[tuple[T, ...]]` over a scalar `T` declares a scalar collection: its
element type is `T` after the ordinary type-shaping options (`type=`,
`precision=`, `scale=`), which apply to each element. It defaults to `()`, is
never nullable, and accepts exactly a `tuple`, as a Value Object Many does;
`max_length`, `primary_key`, and `optimistic_locking` are refused, while
`column` and `read_only` keep their Entity meaning. Value Object scalars use the
same spelling. Its whole value is assigned through `edit(...)` or `.set(...)`, and
a scalar comparison, membership, range, string, null-check, or ordering
expression over it is refused at authoring.

`ValueObject` classes are frozen and discovered through Entity occurrences;
they are not registered as model candidates. `Attr[VO]`, `Attr[VO | None]`, and
`Attr[tuple[VO, ...]]` spell One, nullable One, and Many. A Many is never nullable
and uses `()` when empty. Value Object scalars accept naming and scalar-shaping
options, but no Entity storage, key, locking, generation, or length options.
Only an Entity-level occurrence may name its storage column.

Constructing an instance checks it before any write can take it. A missing
required member, an application-assigned primary key included, a Value Object
position holding anything but an instance of its class, and an authored
framework-owned member are refused there. The instance keeps its declared members
alone: a keyword naming none of them, such as a sibling subtype's attribute or
its family's tag, is ignored, and an assignment naming another class's member is
refused. So no Typed write states a member its Entity does not declare.

## Python scalar carriers

These are developer-input choices; serialized literals follow core Wire rules.
Every Typed value or operand a write or query carries is one of these carriers,
never a literal's spelling. Where another carrier is refused depends on where it
is given:

- An operand of a member reached without crossing a relationship, and a value
  given to `edit(...)` or `.set(...)`, are refused as the expression or
  assignment is built.
- Constructing an instance validates an ordinary scalar as Pydantic does: input
  Pydantic converts to the declared type, such as `"7"` for an Integer, becomes
  the carrier, and other input is refused.
- An operand of a member reached past a relationship is refused when an operation
  [binds the query](queries-and-results.md#authoring), before I/O.

A value outside the declared type's range is refused at the latest by the write.
Each refusal follows a native rule rather than a literal's.

| Neutral value | Python carrier and input policy |
|---|---|
| Boolean | `bool` only |
| Integer | `int` within the declared width; `bool` is rejected |
| Float | finite `float`; integral input only when exactly representable at the declared width |
| String / bytes | `str` / `bytes` |
| Numeric | `decimal.Decimal` or `int`, never `float`; declared precision and scale apply |
| Date / time | `datetime.date` / timezone-free `datetime.time` |
| Timestamp | timezone-aware `datetime`, normalized to UTC at microsecond precision; the UTC instant must be representable |
| UUID | `uuid.UUID` or canonical UUID string |
| Value Object | an instance of the declared class, never a raw dictionary |
| Scalar collection | a `tuple` of the element type's carriers; a read publishes an immutable `tuple` |

Float32 reads use Python's binary64 carrier widened from the actual binary32
value. A Python `float` written to a Float32 member, as a Typed value or as a
Wire number, names the number its shortest round-trip spelling (`repr`) names,
which is the number JSON serialization writes for it, and that number rounds
once to binary32. So fractional input may round, both APIs store the same value
for the same `float`, and a published Float32 value writes back as itself. A
Wire number parsed from JSON text keeps its authored digits and rounds from
those instead. Integer input cannot lose precision. Direct construction runs
application Pydantic validators. Database materialization does not run those
validators or authored constructors.

Constructing a scalar collection checks that each element has a carrier this
table admits for the element type, then validates each element as Pydantic
validates an ordinary scalar of that type. The carrier check refuses input
Pydantic would otherwise convert: a `bool` for an Integer, a `float` or a string
for a Numeric, an integer the declared float width does not represent exactly,
or a non-canonical UUID string. The element's value space — the declared width,
precision and scale, finiteness, Float32 exactness, UTF-8 encodability, a time
zone, and a representable UTC instant — is judged where an ordinary scalar's is:
by the write, which refuses an element outside it with
`write-value-type-mismatch` at its position, and by an `edit(...)` or
`.set(...)` that assigns the collection. Construction still refuses what
Pydantic refuses for that ordinary scalar, such as a non-finite `decimal.Decimal`. An
edit carrying an unchanged collection checks only its carriers.

## Editing, presence, and serialization

`edit(**changes)` is the copying operation for Entity and Value Object values.
It validates authored changes and returns a frozen copy; `model_copy`, legacy
`copy`, `copy.copy`, and `copy.deepcopy` refuse with `EditError(edit-use-edit)`.
An empty edit is legal and preserves an existing Change Record. Entity edits
carry read provenance and already-loaded relationship objects, including a view
of the old target when the edit changes a join endpoint.

Application state outside declared members is shallow-carried by writing the
copy's instance state rather than assigning its attributes, so a read-only
property cannot refuse the carry and a property setter neither runs nor alters
the carried value. Every `functools.cached_property` cache is dropped on every
edit, including an empty edit. A manually seeded cache has no such declaration
and is carried. A nullable Value Object field left out at construction means
what one given `None` means, no value, through nested hydration, edits, and writes
([`m-document-codec`](../../../core/spec/m-document-codec.md#presence)).

Materialized Entity values, including their edited copies, refuse pickling with
`pickle.PicklingError`; ordinary constructed Entity values and Value Objects
retain their ordinary data serialization. Serialization does not transfer write
authority. Public sentinels such as `LATEST`, `UNLOADED`, and
`MISSING_STORED_VALUE` preserve identity through construction, copying, and
pickling, and use their exported names in `repr`. Zero-field algebra values such
as `ApplicationAssigned()` have equality semantics, not singleton identity semantics.

## Descriptor and metadata boundary

`parallax.descriptor` accepts documents, JSON, or YAML and exports canonical
descriptors. Text decoding failures are `DescriptorError` with
`descriptor-invalid-syntax`; document input starts at schema validation. A descriptor-backed model has no Entity Classes
and supports Wire execution without Typed materialization.

`model.entity(...)` accepts a composed Entity Class, canonical identity
spelling, or `EntityIdentity`, and `model.entities` enumerates the same objects
in canonical Entity order. Each is a resolved, read-only `EntityMetadata` from
`parallax.core.introspection`, built once when the model is sealed: its
`declared` `EntityProfile` holds what the Entity itself declares, and its
`effective` profile what is in force on it, including members inherited along
its ancestry. Both profiles answer paired relationship directions as
`RelationshipMetadata`, and the effective members are the declared profiles'
own objects. Indices are local. `inheritance` reads back the role as the author
spelled it, with `parent` the resolved parent Entity. Invalid spelling and
unknown identity raise `UsageError` with `metamodel-invalid-entity-reference`
and `metamodel-entity-not-found`, respectively. The underlying class-free
lookup protocol continues to answer absence. Python spells the core's local
declaration view of Entity Metadata `CompiledEntity`, a first-party type.
