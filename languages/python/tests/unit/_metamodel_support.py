"""Hand-built Unresolved Metamodel views for the ``m-metamodel`` suites.

The formation seam is enumeration-only, so a frontend needs nothing but a
read-only object per Entity; these two frozen records are that, and they exist
to prove the protocols require no record graph of their own. Shared by the
resolver and compiler suites.

Exported names carry no leading underscore: importing an underscored name
across modules is a ``reportPrivateUsage`` error under pyright strict, so
privacy is carried by this MODULE's underscore. Never imported by production
code.
"""

from __future__ import annotations

from dataclasses import dataclass, field
from typing import Final

from parallax.core.internal.base import INT64, TIMESTAMP, NeutralType
from parallax.core.internal.metamodel import (
    APPLICATION_ASSIGNED,
    NOT_PRIMARY_KEY,
    AsOfAxisMetadata,
    AttributeIdentity,
    AttributeMetadata,
    AttributePrimaryKey,
    CandidateMetamodel,
    Column,
    EntityIdentity,
    IndexMetadata,
    IssueCode,
    MetamodelIssue,
    MisplacedFamilyFact,
    PersistenceMode,
    PkGeneration,
    PrimaryKey,
    Rejected,
    Resolved,
    StorageContainer,
    StorageLayout,
    UnresolvedEntityDeclaration,
    UnresolvedInheritance,
    UnresolvedRelationshipDeclaration,
    ValueObjectOccurrenceDeclaration,
    default_column_name,
    derive_primary_key_index,
    designate_framework_owned,
    resolve,
)

NAMESPACE: Final[str] = "parallax.test"


@dataclass(frozen=True, slots=True)
class Declaration:
    """One Entity exactly as a frontend would hand it to formation.

    Including the derived ``framework_owned`` designation, which every frontend
    computes while assembling an Entity's declarations — so a hand-built
    declaration reaches formation carrying what a real one carries.
    """

    identity: EntityIdentity
    container: StorageContainer | None = None
    persistence: PersistenceMode | None = None
    layout: StorageLayout | None = None
    attributes: tuple[AttributeMetadata, ...] = ()
    relationships: tuple[UnresolvedRelationshipDeclaration, ...] = ()
    value_objects: tuple[ValueObjectOccurrenceDeclaration, ...] = ()
    as_of_axes: tuple[AsOfAxisMetadata, ...] = ()
    inheritance: UnresolvedInheritance | None = None
    authored_indices: tuple[IndexMetadata, ...] = ()
    declared_primary_key_index: IndexMetadata | None = None
    derive_primary_index: bool = True
    indices: tuple[IndexMetadata, ...] = field(init=False)

    def __post_init__(self) -> None:
        object.__setattr__(
            self, "attributes", designate_framework_owned(self.attributes, self.as_of_axes)
        )
        primary = self.declared_primary_key_index
        if primary is None and self.derive_primary_index:
            primary = derive_primary_key_index(
                entity=self.identity,
                container=self.container,
                attributes=self.attributes,
                as_of_axes=self.as_of_axes,
            )
            object.__setattr__(self, "declared_primary_key_index", primary)
        object.__setattr__(
            self,
            "indices",
            self.authored_indices if primary is None else (primary, *self.authored_indices),
        )


@dataclass(frozen=True, slots=True)
class Source:
    """An Unresolved Metamodel over hand-built declarations."""

    entities: tuple[UnresolvedEntityDeclaration, ...]

    def misplaced_family_facts(
        self, declaration: UnresolvedEntityDeclaration
    ) -> tuple[MisplacedFamilyFact, ...]:
        return ()


def identity(name: str, namespace: str | None = NAMESPACE) -> EntityIdentity:
    """An Entity Identity in the suites' default namespace."""
    return EntityIdentity(namespace, name)


def attribute(
    entity: EntityIdentity,
    name: str,
    *,
    type: NeutralType = INT64,
    primary_key: AttributePrimaryKey = NOT_PRIMARY_KEY,
    column: str | None = None,
) -> AttributeMetadata:
    """An Attribute of ``entity`` whose column uses the portable default."""
    return AttributeMetadata(
        identity=AttributeIdentity(entity, name),
        type=type,
        storage=Column(default_column_name(name) if column is None else column),
        primary_key=primary_key,
    )


def key(
    entity: EntityIdentity, name: str = "id", *, generation: PkGeneration = APPLICATION_ASSIGNED
) -> AttributeMetadata:
    """A primary-key Attribute of ``entity``."""
    return attribute(entity, name, primary_key=PrimaryKey(generation))


def instant(entity: EntityIdentity, name: str) -> AttributeMetadata:
    """A Timestamp Attribute of ``entity``, suitable as an axis endpoint."""
    columns = {"validStart": "from_z", "validEnd": "thru_z", "txStart": "in_z", "txEnd": "out_z"}
    return attribute(entity, name, type=TIMESTAMP, column=columns.get(name))


def source(*declarations: UnresolvedEntityDeclaration) -> Source:
    """An Unresolved Metamodel over ``declarations`` in frontend order."""
    return Source(declarations)


def accepted(model: Source) -> CandidateMetamodel:
    """The candidate ``model`` resolves to; fails the test when it is rejected."""
    result = resolve(model)
    if isinstance(result, Rejected):
        raise AssertionError(
            f"unexpected resolution issues: {[issue.code for issue in result.issues]}"
        )
    return result.candidate


def rejection(model: Source) -> tuple[MetamodelIssue, ...]:
    """The canonically ordered issues ``model`` is rejected with."""
    result = resolve(model)
    if isinstance(result, Resolved):
        raise AssertionError("expected resolution to reject the model")
    return result.issues


def codes(model: Source) -> tuple[IssueCode, ...]:
    """The Issue Codes ``model`` is rejected with, in canonical order."""
    return tuple(issue.code for issue in rejection(model))
