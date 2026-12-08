from __future__ import annotations

import enum
from collections.abc import Iterable
from dataclasses import dataclass, field, replace
from typing import TYPE_CHECKING, Final

from parallax.core.internal.base import (
    INT64,
    Int32,
    Int64,
    NeutralType,
    String,
    Uuid,
    integer_bounds,
)
from parallax.core.internal.metamodel._identities import (
    AttributeIdentity,
    AttributeReference,
    EntityIdentity,
    EntityReference,
    IndexIdentity,
    RelationshipIdentity,
    RelationshipReference,
)

if TYPE_CHECKING:
    from parallax.core.internal.metamodel._shape import (
        MemberShape,
        OccurrenceDefinition,
        ScalarDefinition,
    )

__all__ = [
    "APPLICATION_ASSIGNED",
    "NOT_PRIMARY_KEY",
    "TABLE_PER_CONCRETE_SUBTYPE",
    "AbstractRoot",
    "AbstractSubtype",
    "ApplicationAssigned",
    "AsOfAxisMetadata",
    "AssignmentRestriction",
    "AttributeMetadata",
    "AttributePrimaryKey",
    "AttributeWriteCapability",
    "Cardinality",
    "Column",
    "Columns",
    "ConcreteSubtype",
    "DefiningRelationshipDeclaration",
    "Document",
    "IndexMetadata",
    "Inheritance",
    "InheritanceMetadata",
    "InheritanceStrategy",
    "LocalIndices",
    "MisplacedFamilyFact",
    "Multiplicity",
    "NestedValueObjectOccurrenceDeclaration",
    "NotPrimaryKey",
    "NullPlacement",
    "PersistenceMode",
    "PkGeneration",
    "PrimaryKey",
    "RelationshipDeclaration",
    "RelationshipJoin",
    "RelationshipOrder",
    "ReverseRelationshipDeclaration",
    "SortDirection",
    "StorageContainer",
    "StorageLayout",
    "StorageLocation",
    "Table",
    "TablePerConcreteSubtype",
    "TablePerHierarchy",
    "TemporalDimension",
    "UnresolvedDefiningRelationshipDeclaration",
    "UnresolvedInheritance",
    "UnresolvedRelationshipDeclaration",
    "UnresolvedRelationshipJoin",
    "UnresolvedRelationshipOrder",
    "UnresolvedReverseRelationshipDeclaration",
    "ValueObjectAttributeDeclaration",
    "ValueObjectOccurrenceDeclaration",
    "ValueObjectShapeDeclaration",
    "ValueObjectShapeKey",
    "designate_framework_owned",
    "inheritance_parent",
]


class PersistenceMode(enum.Enum):
    """Whether Parallax accepts persistence writes for an Entity family.

    Unrelated to in-memory mutation, security policy, Transaction Time, or
    Unit-of-Work demarcation. ``READ_WRITE`` is the standalone and root default.
    """

    READ_WRITE = enum.auto()
    READ_ONLY = enum.auto()


class Multiplicity(enum.Enum):
    """One or many: the multiplicity of a relationship side or Value Object."""

    ONE = enum.auto()
    MANY = enum.auto()


class SortDirection(enum.Enum):
    """Ascending or descending, for relationship ordering and query sorts."""

    ASCENDING = enum.auto()
    DESCENDING = enum.auto()


class NullPlacement(enum.Enum):
    """Where NULLs sort on one ordering key, independent of its Sort Direction.

    NULLS_LAST is the canonical placement in either direction, so an authoring
    frontend that omits placement normalizes to it. The two members denote an
    observable order only on a nullable Attribute.
    """

    NULLS_FIRST = enum.auto()
    NULLS_LAST = enum.auto()


class TemporalDimension(enum.Enum):
    """The temporal axes: Valid Time and Transaction Time.

    Member values are the canonical axis rank — Valid Time precedes Transaction
    Time wherever axes are ordered, including canonical issue ordering.
    """

    VALID_TIME = 0
    TRANSACTION_TIME = 1


class Cardinality(enum.Enum):
    """Direct relationship cardinality as source and target Multiplicity.

    Direct many-to-many is absent by construction; that model shape is an
    explicit association Entity with two relationships.
    """

    ONE_TO_ONE = enum.auto()
    MANY_TO_ONE = enum.auto()
    ONE_TO_MANY = enum.auto()

    @property
    def source(self) -> Multiplicity:
        """The declaring side's Multiplicity."""
        return Multiplicity.MANY if self is Cardinality.MANY_TO_ONE else Multiplicity.ONE

    @property
    def target(self) -> Multiplicity:
        """The referenced side's Multiplicity."""
        return Multiplicity.MANY if self is Cardinality.ONE_TO_MANY else Multiplicity.ONE


@dataclass(frozen=True, slots=True)
class Table:
    """An Entity's physical table.

    An empty name raises :class:`ValueError`.
    """

    name: str

    def __post_init__(self) -> None:
        if not self.name:
            raise ValueError("a Table name is nonempty")


type StorageContainer = Table
"""The Entity-wide physical container. The reserved ``DocumentCollection``
variant is not constructible in this contract."""


@dataclass(frozen=True, slots=True)
class Column:
    """A member's physical column.

    An empty name raises :class:`ValueError`.
    """

    name: str

    def __post_init__(self) -> None:
        if not self.name:
            raise ValueError("a Column name is nonempty")


type StorageLocation = Column
"""A mapped top-level member's physical placement. It never repeats the
container, and the reserved ``ContainerDocument`` variant is not constructible.

A Document Path is not a Storage Location: it is derived by
``m-storage-layout`` from the accepted model rather than declared, so no member
carries one here under any layout."""


@dataclass(frozen=True, slots=True)
class Columns:
    """Storage layout that gives each attribute its own column; the default.

    Conventional layout: each mapped Attribute owns its own Column and each
    top-level Value Object occurrence its own Structured Column.
    """


DEFAULT_STRUCTURED_COLUMN: Final = "payload"
"""The Structured Column name a ``Document`` layout carries when its author
names none."""

MAX_LENGTH_LIMIT: Final = 2_147_483_647
"""The largest Attribute maximum length, the largest 32-bit signed integer."""


@dataclass(frozen=True, slots=True)
class Document:
    """Storage layout that keeps document members in one shared JSON column.

    Relational Document Layout: one shared Structured Column, named
    ``column``, carries every document-resident member of the governed rows.

    One class serves authoring and reading back, so ``layout=Document`` and
    ``layout=Document()`` declare the conventional column, and a declared name
    reads back unchanged.
    """

    column: str = DEFAULT_STRUCTURED_COLUMN


type StorageLayout = Columns | Document
"""The root-owned physical mapping policy of one independent mapping owner.

Only a standalone Entity or a family root declares it, and a descendant's
declaration is a family-invariant rejection rather than an override. Declaring
``Columns()`` states the default that declaring nothing selects."""


@dataclass(frozen=True, slots=True)
class ApplicationAssigned:
    """Key generation where the application supplies each primary-key value."""


# The shared instance of the nullary variant above. Variants are frozen value
# objects, so this is an allocation convenience rather than an identity: a fresh
# ``ApplicationAssigned()`` equals it and matches the same patterns.
APPLICATION_ASSIGNED: Final[ApplicationAssigned] = ApplicationAssigned()


_INT64_MIN, _INT64_MAX = integer_bounds(INT64)


@dataclass(frozen=True, slots=True)
class KeySequence:
    """Key generation that hands out keys from blocks a native database sequence reserves.

    ``name`` is the model-wide logical allocator the binding places. Each
    reservation advances the sequence by ``batch_size * increment_size`` and
    hands its keys out ``increment_size`` apart; ``initial_value`` is where a
    newly created sequence starts. An empty name, a nonpositive batch or
    increment size, or a term outside the 64-bit signed range raises
    :class:`ValueError`.
    """

    name: str
    batch_size: int = 100
    initial_value: int = 1
    increment_size: int = 1

    def __post_init__(self) -> None:
        if not self.name:
            raise ValueError("a KeySequence name is nonempty")
        for label, value in (
            ("batch size", self.batch_size),
            ("increment size", self.increment_size),
        ):
            if type(value) is not int or not 1 <= value <= _INT64_MAX:
                raise ValueError(
                    f"a KeySequence {label} is an integer from 1 to {_INT64_MAX}, got {value!r}"
                )
        if (
            type(self.initial_value) is not int
            or not _INT64_MIN <= self.initial_value <= _INT64_MAX
        ):
            raise ValueError(
                f"a KeySequence initial value is an integer from {_INT64_MIN} to {_INT64_MAX}, "
                f"got {self.initial_value!r}"
            )


type PkGeneration = ApplicationAssigned | KeySequence
"""How a primary key gets its values: supplied by the application or handed out
by a KeySequence."""


@dataclass(frozen=True, slots=True)
class NotPrimaryKey:
    """The Attribute is not part of its Entity's primary key."""


# The shared :class:`NotPrimaryKey` instance, on the same value-object terms.
NOT_PRIMARY_KEY: Final[NotPrimaryKey] = NotPrimaryKey()


@dataclass(frozen=True, slots=True)
class PrimaryKey:
    """The Attribute is the Entity's primary key, with its generation."""

    generation: PkGeneration = APPLICATION_ASSIGNED


type AttributePrimaryKey = NotPrimaryKey | PrimaryKey
"""An Attribute's primary-key state. Generation lives only on the key branch,
so a non-key Attribute cannot carry a meaningless generation value."""


@dataclass(frozen=True, slots=True)
class TablePerHierarchy:
    """Inheritance strategy that stores a whole family in one table with a tag column.

    The tag column is a plain physical name rather than a Storage Location: it
    holds no mapped model member, so nothing addresses it by member identity.
    An empty name raises :class:`ValueError`.
    """

    tag_column: str

    def __post_init__(self) -> None:
        if not self.tag_column:
            raise ValueError("a table-per-hierarchy tag column is nonempty")


@dataclass(frozen=True, slots=True)
class TablePerConcreteSubtype:
    """One table per concrete subtype; abstract positions are tableless."""


# The shared :class:`TablePerConcreteSubtype` instance, on the same
# value-object terms.
TABLE_PER_CONCRETE_SUBTYPE: Final[TablePerConcreteSubtype] = TablePerConcreteSubtype()
"""Inheritance strategy that gives each concrete subtype its own table."""

type InheritanceStrategy = TablePerHierarchy | TablePerConcreteSubtype
"""The root-owned physical mapping strategy for an inheritance family."""


@dataclass(frozen=True, slots=True)
class AbstractRoot:
    """Inheritance role for the abstract root of an Entity family.

    The rowless root of a closed family; it alone declares the strategy.
    """

    strategy: InheritanceStrategy


@dataclass(frozen=True, slots=True)
class AbstractSubtype[Parent]:
    """A rowless intermediate position under ``parent``."""

    parent: Parent


@dataclass(frozen=True, slots=True)
class ConcreteSubtype[Parent]:
    """A row-bearing position under ``parent``, tagged under a hierarchy strategy.

    A tag value is either absent or nonempty, so the two spellings of "no tag"
    cannot both exist; an empty tag value raises :class:`ValueError`. Whether
    absence is legal depends on the root's strategy, which a family-wide rule
    decides rather than this variant.
    """

    parent: Parent
    tag_value: str | None = None

    def __post_init__(self) -> None:
        if self.tag_value is not None and not self.tag_value:
            raise ValueError("a Concrete Subtype tag value is either absent or nonempty")


type Inheritance[Parent] = AbstractRoot | AbstractSubtype[Parent] | ConcreteSubtype[Parent]
"""The parent-parameterized inheritance algebra; the variant is the role, so no
parallel role field exists and no descendant copies the root strategy."""


class MisplacedFamilyFact(enum.Enum):
    """A family fact a descriptor states where the closed inheritance algebra
    has no place for it. The Inheritance Rule Set refuses each, so no accepted
    model holds one."""

    SUBTYPE_STRATEGY = "subtype-strategy"
    """A subtype declares the family strategy, which only its root declares."""

    TABLE_PER_CONCRETE_SUBTYPE_TAG = "table-per-concrete-subtype-tag"
    """A table-per-concrete-subtype root declares a tag column, which only a
    shared table has."""

    SUBTYPE_TEMPORALITY = "subtype-temporality"
    """A subtype declares a Temporality Profile, ``nontemporal`` included. The
    profile is its root's, so the declaration derives no As-Of Axes."""


type InheritanceMetadata = Inheritance[EntityIdentity]
"""Inheritance whose parent reference has been resolved."""

type UnresolvedInheritance = Inheritance[EntityReference]
"""Inheritance as a frontend declares it."""


def inheritance_parent[Parent](inheritance: Inheritance[Parent] | None) -> Parent | None:
    """The parent reference this inheritance position extends, or ``None``.

    An absent inheritance (a standalone Entity) and an :class:`AbstractRoot`
    extend nothing; an :class:`AbstractSubtype` and a :class:`ConcreteSubtype`
    extend the parent they carry. The variant is the role, so the parent reads
    off the algebra without a separate role field. Resolved and unresolved
    inheritance share the walk, so ``Parent`` is an ``EntityIdentity`` or an
    ``EntityReference`` respectively.
    """
    match inheritance:
        case None | AbstractRoot():
            return None
        case AbstractSubtype(parent) | ConcreteSubtype(parent, _):
            return parent


class AssignmentRestriction(enum.Enum):
    PRIMARY_KEY = enum.auto()
    READ_ONLY = enum.auto()
    FRAMEWORK_OWNED = enum.auto()


@dataclass(frozen=True, slots=True)
class AttributeWriteCapability:
    caller_insert: bool
    caller_update: bool
    assignment_restriction: AssignmentRestriction | None


@dataclass(frozen=True, slots=True)
class AttributeMetadata:
    """Resolved metadata for one scalar Attribute.

    Reference-free, so a frontend supplies it unchanged at the Unresolved seam
    and accepted Metadata reuses it. It duplicates neither its own name nor its
    Entity's container. A maximum length bounds text width, so it is either
    absent or a positive length on a String Attribute; a nonpositive length, or
    one on any other type, raises :class:`ValueError`. Ineligible primary-key
    types and incompatible generation also raise :class:`ValueError` before
    the Unresolved seam.

    ``framework_owned`` answers who supplies the value — the framework, never
    the caller — and is derived rather than authored, by
    :func:`designate_framework_owned`. It carries no local invariant, because
    the fact is a function of the Entity as well as the Attribute and so cannot
    be checked from here.

    ``type`` is the scalar element type under either multiplicity. A ``MANY``
    Attribute is a scalar collection: it is never nullable, bounds no length,
    and cannot be a primary key or an optimistic-lock version, each of which
    raises :class:`ValueError`.
    """

    identity: AttributeIdentity
    type: NeutralType
    storage: StorageLocation
    primary_key: AttributePrimaryKey = NOT_PRIMARY_KEY
    nullable: bool = False
    max_length: int | None = None
    read_only: bool = False
    optimistic_locking: bool = False
    framework_owned: bool = False
    multiplicity: Multiplicity = Multiplicity.ONE
    definition: ScalarDefinition = field(init=False, repr=False, compare=False)
    write_capability: AttributeWriteCapability = field(init=False)

    def __post_init__(self) -> None:
        from parallax.core.internal.metamodel._shape import ScalarDefinition

        if self.multiplicity is Multiplicity.MANY:
            _check_collection_attribute(self)
        restriction = (
            AssignmentRestriction.PRIMARY_KEY
            if isinstance(self.primary_key, PrimaryKey)
            else AssignmentRestriction.READ_ONLY
            if self.read_only
            else AssignmentRestriction.FRAMEWORK_OWNED
            if self.framework_owned
            else None
        )
        object.__setattr__(
            self,
            "write_capability",
            AttributeWriteCapability(
                caller_insert=not self.framework_owned,
                caller_update=restriction is None,
                assignment_restriction=restriction,
            ),
        )
        object.__setattr__(
            self,
            "definition",
            ScalarDefinition(
                name=self.identity.name,
                type=self.type,
                nullable=self.nullable,
                multiplicity=self.multiplicity,
            ),
        )
        if isinstance(self.primary_key, PrimaryKey):
            if isinstance(self.primary_key.generation, KeySequence):
                if not isinstance(self.type, Int32 | Int64):
                    raise ValueError(
                        f"{self.identity.entity.canonical}.{self.identity.name}: "
                        "KeySequence generation requires Int32 or Int64, "
                        f"not {self.type}"
                    )
            elif not isinstance(self.type, Int32 | Int64 | String | Uuid):
                raise ValueError(
                    f"{self.identity.entity.canonical}.{self.identity.name}: "
                    "an application-assigned primary key requires "
                    f"Int32, Int64, String, or Uuid, not {self.type}"
                )
        if self.max_length is None:
            return
        if not 1 <= self.max_length <= MAX_LENGTH_LIMIT:
            raise ValueError(
                f"an Attribute maximum length is from 1 to {MAX_LENGTH_LIMIT}, "
                f"got {self.max_length}"
            )
        if not isinstance(self.type, String):
            raise ValueError(f"only a String Attribute bounds its length, not {self.type}")


def _check_collection_attribute(attribute: AttributeMetadata) -> None:
    where = f"{attribute.identity.entity.canonical}.{attribute.identity.name}"
    if attribute.nullable:
        raise ValueError(f"{where}: a many Attribute is never nullable")
    if isinstance(attribute.primary_key, PrimaryKey):
        raise ValueError(f"{where}: a many Attribute cannot be a primary key")
    if attribute.optimistic_locking:
        raise ValueError(f"{where}: a many Attribute cannot be an optimistic-lock version")
    if attribute.max_length is not None:
        raise ValueError(f"{where}: a many Attribute bounds no length")


@dataclass(frozen=True, slots=True)
class AsOfAxisMetadata:
    """One temporal dimension over a half-open ``[start, end)`` Attribute pair.

    The dimension identifies the axis; there is no separate axis name, kind, or
    query default, and the axis repeats no physical column.
    """

    dimension: TemporalDimension
    start_attribute: AttributeIdentity
    end_attribute: AttributeIdentity


def designate_framework_owned(
    attributes: Iterable[AttributeMetadata], as_of_axes: Iterable[AsOfAxisMetadata]
) -> tuple[AttributeMetadata, ...]:
    """One Entity's declared Attributes with ``framework_owned`` derived.

    The designation is true of the optimistic-lock version Attribute and of
    every As-Of Axis endpoint, so it is a function of two levels: a flag on the
    Attribute, and axis membership knowable only from the Entity. A frontend
    calls this while assembling an Entity's declarations, which is what lets a
    surface holding one declared member and no model state the same verdict as
    one holding the whole model.

    Total rather than additive: the designation each Attribute leaves with is
    derived from these arguments alone, whatever it arrived carrying.
    """
    endpoints = {
        identity for axis in as_of_axes for identity in (axis.start_attribute, axis.end_attribute)
    }
    return tuple(
        attribute
        if attribute.framework_owned == (owned := _is_framework_owned(attribute, endpoints))
        else replace(attribute, framework_owned=owned)
        for attribute in attributes
    )


def _is_framework_owned(attribute: AttributeMetadata, endpoints: set[AttributeIdentity]) -> bool:
    return attribute.optimistic_locking or attribute.identity in endpoints


@dataclass(frozen=True, slots=True)
class IndexMetadata:
    """One local Index over an ordered Attribute Identity sequence.

    Indices are never inherited and repeat no column names; storage consumers
    resolve those through Attribute Metadata. An empty component sequence stays
    constructible so foundational resolution can locate and report it.
    """

    identity: IndexIdentity
    attributes: tuple[AttributeIdentity, ...]
    unique: bool = False


@dataclass(frozen=True, slots=True, kw_only=True)
class LocalIndices:
    """Retained declaration-local Index provenance and its derived-first view."""

    declared_primary_key_index: IndexMetadata | None
    authored_indices: tuple[IndexMetadata, ...]
    indices: tuple[IndexMetadata, ...] = field(init=False)

    def __post_init__(self) -> None:
        primary = self.declared_primary_key_index
        object.__setattr__(
            self,
            "indices",
            self.authored_indices if primary is None else (primary, *self.authored_indices),
        )


@dataclass(frozen=True, slots=True)
class RelationshipJoin:
    """One source-to-target Attribute equality between two resolved positions."""

    source: AttributeIdentity
    target: AttributeIdentity


@dataclass(frozen=True, slots=True)
class UnresolvedRelationshipJoin:
    """A join whose target still names its Entity through a reference."""

    source: AttributeIdentity
    target: AttributeReference


@dataclass(frozen=True, slots=True)
class RelationshipOrder:
    """One resolved ordering term over a target-local Attribute."""

    attribute: AttributeIdentity
    direction: SortDirection = SortDirection.ASCENDING
    nulls: NullPlacement = NullPlacement.NULLS_LAST


@dataclass(frozen=True, slots=True)
class UnresolvedRelationshipOrder:
    """One ordering term naming a target-local Attribute.

    The name repeats no Entity Reference because the relationship's target
    supplies its scope. An empty name raises :class:`ValueError`.
    """

    attribute: str
    direction: SortDirection = SortDirection.ASCENDING
    nulls: NullPlacement = NullPlacement.NULLS_LAST

    def __post_init__(self) -> None:
        if not self.attribute:
            raise ValueError("a relationship ordering term names a nonempty Attribute")


@dataclass(frozen=True, slots=True)
class UnresolvedDefiningRelationshipDeclaration:
    """The declaration that owns one association's mapping facts.

    Its only target is ``join.target.entity``; there is no separate target,
    reverse name, or foreign-key hint.
    """

    identity: RelationshipIdentity
    cardinality: Cardinality
    join: UnresolvedRelationshipJoin
    dependent: bool = False
    order_by: tuple[UnresolvedRelationshipOrder, ...] = ()


@dataclass(frozen=True, slots=True)
class UnresolvedReverseRelationshipDeclaration:
    """The declaration that names, and never repeats, a defining declaration."""

    identity: RelationshipIdentity
    reverse_of: RelationshipReference
    order_by: tuple[UnresolvedRelationshipOrder, ...] = ()


type UnresolvedRelationshipDeclaration = (
    UnresolvedDefiningRelationshipDeclaration | UnresolvedReverseRelationshipDeclaration
)
"""Relationship authoring as a frontend supplies it."""


@dataclass(frozen=True, slots=True)
class DefiningRelationshipDeclaration:
    """A defining declaration whose references are canonical Identities."""

    identity: RelationshipIdentity
    cardinality: Cardinality
    join: RelationshipJoin
    dependent: bool = False
    order_by: tuple[RelationshipOrder, ...] = ()


@dataclass(frozen=True, slots=True)
class ReverseRelationshipDeclaration:
    """A reverse declaration whose peer is a canonical Relationship Identity."""

    identity: RelationshipIdentity
    reverse_of: RelationshipIdentity
    order_by: tuple[RelationshipOrder, ...] = ()


type RelationshipDeclaration = DefiningRelationshipDeclaration | ReverseRelationshipDeclaration
"""The identity-resolved declaration union accepted Entity Metadata preserves.
Pairing, join swapping, and cardinality inversion belong to ``m-relationship``."""


class ValueObjectShapeKey:
    """An opaque formation-local token denoting one reusable shape declaration.

    Equality and hashing are its entire contract, and they are reference-based:
    each occurrence of one declaration node carries the same key, while
    structurally equal distinct nodes carry distinct keys. A key has no
    spelling, order, serialization, cross-formation identity, Model Location, or
    accepted-Metadata representation.
    """

    __slots__ = ()


@dataclass(frozen=True, slots=True)
class ValueObjectAttributeDeclaration:
    """One scalar leaf of a Value Object shape; an empty name, or a nullable
    ``MANY`` leaf, raises :class:`ValueError`."""

    name: str
    type: NeutralType
    nullable: bool = False
    multiplicity: Multiplicity = Multiplicity.ONE
    definition: ScalarDefinition = field(init=False, repr=False, compare=False)

    def __post_init__(self) -> None:
        if not self.name:
            raise ValueError("a Value Object Attribute name is nonempty")
        if self.multiplicity is Multiplicity.MANY and self.nullable:
            raise ValueError(f"{self.name}: a many Value Object Attribute is never nullable")
        from parallax.core.internal.metamodel._shape import ScalarDefinition

        object.__setattr__(
            self,
            "definition",
            ScalarDefinition(
                name=self.name,
                type=self.type,
                nullable=self.nullable,
                multiplicity=self.multiplicity,
            ),
        )


@dataclass(frozen=True, slots=True)
class ValueObjectShapeDeclaration:
    """One reusable Value Object shape: its scalar leaves and nested occurrences.

    Shapes are storage-neutral; only a top-level occurrence owns a Storage
    Location.
    """

    key: ValueObjectShapeKey
    attributes: tuple[ValueObjectAttributeDeclaration, ...] = ()
    value_objects: tuple[NestedValueObjectOccurrenceDeclaration, ...] = ()
    member_shape: MemberShape = field(init=False, repr=False, compare=False)

    def __post_init__(self) -> None:
        from parallax.core.internal.metamodel._shape import MemberShape

        object.__setattr__(
            self,
            "member_shape",
            MemberShape(
                members=(
                    *(attribute.definition for attribute in self.attributes),
                    *(occurrence.definition for occurrence in self.value_objects),
                )
            ),
        )


@dataclass(frozen=True, slots=True)
class NestedValueObjectOccurrenceDeclaration:
    """One Value Object occurrence inside another shape.

    An empty name raises :class:`ValueError`. A ``MANY`` occurrence that is also
    nullable stays constructible here; rejecting it is a semantic rule.
    """

    name: str
    shape: ValueObjectShapeDeclaration
    multiplicity: Multiplicity = Multiplicity.ONE
    nullable: bool = False
    definition: OccurrenceDefinition = field(init=False, repr=False, compare=False)

    def __post_init__(self) -> None:
        if not self.name:
            raise ValueError("a nested Value Object occurrence name is nonempty")
        from parallax.core.internal.metamodel._shape import OccurrenceDefinition

        object.__setattr__(
            self,
            "definition",
            OccurrenceDefinition(
                name=self.name,
                multiplicity=self.multiplicity,
                nullable=self.nullable,
                shape=self.shape.member_shape,
            ),
        )


@dataclass(frozen=True, slots=True)
class ValueObjectOccurrenceDeclaration:
    """One top-level Value Object occurrence on an Entity.

    It owns the occurrence's Storage Location; structured-column storage under
    that location is intrinsic, so no mapping discriminator exists. An empty
    name raises :class:`ValueError`. A ``MANY`` occurrence that is also nullable
    stays constructible here; rejecting it is a semantic rule.
    """

    name: str
    storage: StorageLocation
    shape: ValueObjectShapeDeclaration
    multiplicity: Multiplicity = Multiplicity.ONE
    nullable: bool = False
    definition: OccurrenceDefinition = field(init=False, repr=False, compare=False)

    def __post_init__(self) -> None:
        if not self.name:
            raise ValueError("a Value Object occurrence name is nonempty")
        from parallax.core.internal.metamodel._shape import OccurrenceDefinition

        object.__setattr__(
            self,
            "definition",
            OccurrenceDefinition(
                name=self.name,
                multiplicity=self.multiplicity,
                nullable=self.nullable,
                shape=self.shape.member_shape,
            ),
        )
