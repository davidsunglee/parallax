from __future__ import annotations

import datetime as dt
from collections.abc import Callable, Mapping, Sequence
from dataclasses import dataclass, replace
from types import MappingProxyType
from typing import Final, cast, overload

from parallax.conformance._case_literal import normalize_case_bound, normalize_case_literal
from parallax.core._execution._unit_work.instructions import (
    INSERT_MUTATIONS,
    REPLACE_MUTATIONS,
    WriteInstruction,
)
from parallax.core._execution._unit_work.preparation import (
    WIRE,
    CompletePayload,
    EntityPreparation,
    PartialPayload,
    PreparedKeyedInstruction,
    PreparedPredicateInstruction,
    PreparedTargetInstruction,
    TargetRevisionArguments,
    WritePreparation,
    prepare_insert,
    prepare_keyed_write,
    prepare_predicate_write,
    prepare_target_write,
    resolve_target,
)
from parallax.core.internal import inheritance, predicate, relationship, temporal_read
from parallax.core.internal.base import (
    INFINITY,
    INFINITY_LITERAL,
    NeutralType,
    ScalarConverter,
    Timestamp,
    UsageError,
    adopt_frozen_map,
    coerce_neutral_input,
    matches_neutral_type,
    retain_document_value,
)
from parallax.core.internal.document_codec._plan import AuthoringPlan, AuthoringRefusal
from parallax.core.internal.metamodel import (
    AttributeMetadata,
    CompiledEntity,
    MemberDefinition,
    MemberShape,
    Multiplicity,
    OccurrenceDefinition,
    OccurrenceMetadata,
    ScalarDefinition,
    TemporalDimension,
    ValueObjectAttributeMetadata,
    ValueObjectMetadata,
    entity_by_name,
    split_reference,
)
from parallax.core.internal.metamodel import Metamodel as AcceptedMetamodel
from parallax.core.internal.object_query import AsOf, AsOfRange, ObjectQueryNode, TemporalSelection
from parallax.core.internal.planned_step.columns import freeze_retained_value
from parallax.core.internal.unit_work import (
    KeyedWriteInstruction,
    PredicateSelection,
    PredicateWriteInstruction,
    TargetWriteInstruction,
    WriteAssignment,
)
from parallax.core.internal.wire import WireValue, decode_wire, is_decoding_refusal, located_refusal

__all__ = [
    "decode_case_row",
    "normalize_case_query",
    "normalize_case_write",
    "prepare_case_write",
]

type _ScalarMember = AttributeMetadata | ValueObjectAttributeMetadata


@overload
def prepare_case_write(
    instruction: TargetWriteInstruction, preparation: WritePreparation
) -> PreparedTargetInstruction: ...
@overload
def prepare_case_write(
    instruction: KeyedWriteInstruction, preparation: WritePreparation
) -> PreparedKeyedInstruction: ...
@overload
def prepare_case_write(
    instruction: PredicateWriteInstruction, preparation: WritePreparation
) -> PreparedPredicateInstruction: ...
@overload
def prepare_case_write(
    instruction: WriteInstruction, preparation: WritePreparation
) -> PreparedKeyedInstruction | PreparedPredicateInstruction | PreparedTargetInstruction: ...
def prepare_case_write(
    instruction: WriteInstruction, preparation: WritePreparation
) -> PreparedKeyedInstruction | PreparedPredicateInstruction | PreparedTargetInstruction:
    """Prepare one normalized case-format instruction as a Wire caller does:
    its Entity resolved, its row built into the payload of its family's
    preparation, and that preparation judging everything else."""
    meta = preparation.meta
    if isinstance(instruction, PredicateWriteInstruction):
        selection = instruction.target
        target = resolve_target(meta, selection.entity)
        row = instruction.row
        return prepare_predicate_write(
            preparation,
            WIRE,
            instruction.mutation,
            target,
            selection.predicate,
            None
            if row is None
            else preparation.entity(target.identity).complete_payload_from_names(row),
            assignments=instruction.assignments,
        )
    target = resolve_target(meta, instruction.entity)
    payload = _case_payload(
        preparation.entity(target.identity), instruction.mutation, instruction.row
    )
    if isinstance(instruction, TargetWriteInstruction):
        return prepare_target_write(
            preparation,
            WIRE,
            instruction.mutation,
            target,
            payload,
            revision=_case_revision(instruction),
            valid_from=instruction.valid_from,
            until=instruction.until,
        )
    if instruction.mutation in INSERT_MUTATIONS:
        return prepare_insert(
            preparation,
            WIRE,
            instruction.mutation,
            target,
            cast("CompletePayload", payload),
            valid_from=instruction.valid_from,
            until=instruction.until,
        )
    return prepare_keyed_write(
        preparation,
        WIRE,
        instruction.mutation,
        target,
        payload,
        valid_from=instruction.valid_from,
        until=instruction.until,
    )


def _case_payload(
    prepared: EntityPreparation, mutation: str, row: Mapping[str, object]
) -> CompletePayload | PartialPayload:
    if mutation in INSERT_MUTATIONS or mutation in REPLACE_MUTATIONS:
        return prepared.complete_payload_from_names(row)
    return prepared.partial_payload_from_names(row)


def _case_revision(instruction: TargetWriteInstruction) -> TargetRevisionArguments:
    """The revision a case's target instruction states: each condition its
    document carries."""
    stated: tuple[str, ...] = ()
    if instruction.if_version is not None:
        stated += ("version",)
    if instruction.if_tx_start is not None:
        stated += ("tx_start",)
    return TargetRevisionArguments(instruction.if_version, instruction.if_tx_start, stated)


def decode_case_row(
    row: Mapping[str, object], model: AcceptedMetamodel, entity: CompiledEntity
) -> Mapping[str, object]:
    """One case-format row of ``entity`` state as managed members, judging
    nothing.

    For state a case states rather than a write it authors — seeded fixtures,
    and the members an edit assigns its copy. A stored row holds the open bound
    in its axis ends, so a declared Transaction-Time or Valid-Time end spelled
    ``infinity`` is the managed :data:`~parallax.core.internal.base.INFINITY`; every other
    Timestamp leaf stays finite-only. A literal that does not decode is refused
    with its decoding code, located as Wire preparation locates it.

    A logical member name the family-effective selection does not declare is
    refused rather than dropped: the row is the whole persisted state a later
    write carries forward. Keys inside a Structured Column value are the
    document's own and are not judged here.
    """
    position = inheritance.inheritance_facet_of(model).entity(entity.identity)
    assert position is not None  # the facet covers every accepted Entity
    shape = position.member_selection.shape
    undeclared = sorted(name for name in row if shape.position(name) is None)
    if undeclared:
        raise ValueError(
            f"{entity.identity.canonical}: a case row names {undeclared!r}, which the "
            "Entity's family declares no member of"
        )
    reading = _StateReading(
        AuthoringPlan.compile(
            shape,
            _case_converter,
            absent=_ABSENT,
            definition_converter=_axis_end_converter(_temporal_ends(model, entity)),
        )
    )
    return reading.document(row, entity.identity.canonical)


_ABSENT: Final = object()


@dataclass(frozen=True, slots=True)
class _StateReading:
    """A stated document read member by member through ``plan``.

    Stated state is weighed by nothing, so a member the plan refuses for its
    structure is read where it can be and kept as stated where it cannot: a
    document member by member, a ``many`` member element by element, and
    anything else as the value it is. Only a value its declared type cannot
    decode is refused.
    """

    plan: AuthoringPlan

    def document(self, source: Mapping[str, object], path: str) -> Mapping[str, object]:
        shape = self.plan.shape
        read: dict[str, object] = {}
        for name, value in source.items():
            position = shape.position(name)
            if position is not None:
                read[name] = self._member(position, value, f"{path}.{name}")
        return adopt_frozen_map(read)

    def _member(self, position: int, value: object, path: str) -> object:
        member = self.plan.shape.members[position]
        try:
            authored = self.plan.partial_row(((position, value),), lane=0)
        except AuthoringRefusal as refusal:
            cause = refusal.cause
            if is_decoding_refusal(cause):
                raise located_refusal(cause, _joined(path, refusal.violation.path)) from cause
            return self._kept(member, value, path)
        (cell,) = authored.cells
        return _named_member(member, cell)

    def _kept(self, member: MemberDefinition, value: object, path: str) -> object:
        read: Callable[[object, str], object]
        if isinstance(member, OccurrenceDefinition):
            nested = _StateReading(
                AuthoringPlan.compile(member.shape, _case_converter, absent=_ABSENT)
            )
            if member.multiplicity is Multiplicity.ONE:
                return nested._document_or_kept(value, path)
            read = nested._document_or_kept
        else:
            # A single scalar is refused only for its literal; a scalar
            # collection for its carrier or a null element.
            read = _ElementReading(_case_converter(member.type)).read
        elements = _sequence(value)
        if elements is None:
            return retain_document_value(value)
        return tuple(read(element, f"{path}[{index}]") for index, element in enumerate(elements))

    def _document_or_kept(self, value: object, path: str) -> object:
        if isinstance(value, Mapping):
            return self.document(cast("Mapping[str, object]", value), path)
        return retain_document_value(value)


@dataclass(frozen=True, slots=True)
class _ElementReading:
    """A scalar collection's element read through ``convert``, a null one kept
    as stated."""

    convert: ScalarConverter

    def read(self, element: object, path: str) -> object:
        if element is None:
            return None
        try:
            return self.convert(element)
        except UsageError as error:
            raise located_refusal(error, path) from error


def _sequence(value: object) -> Sequence[object] | None:
    if not isinstance(value, Sequence) or isinstance(value, str | bytes | bytearray | memoryview):
        return None
    return cast("Sequence[object]", value)


def _named_member(member: MemberDefinition, cell: object) -> object:
    if not isinstance(member, OccurrenceDefinition) or cell is None:
        return cell
    if member.multiplicity is Multiplicity.MANY:
        return tuple(
            _named_document(member.shape, element) for element in cast("tuple[object, ...]", cell)
        )
    return _named_document(member.shape, cell)


def _named_document(shape: MemberShape, cells: object) -> Mapping[str, object]:
    """One occurrence's cells by member name, as it would read back: a
    collection with no value is empty, and any other member with none has no
    key."""
    named: dict[str, object] = {}
    for member, cell in zip(shape.members, cast("tuple[object, ...]", cells), strict=True):
        if cell is not _ABSENT and cell is not None:
            named[member.name] = _named_member(member, cell)
        elif member.multiplicity is Multiplicity.MANY:
            named[member.name] = ()
    return adopt_frozen_map(named)


def _joined(base: str, path: str) -> str:
    if not path:
        return base
    return f"{base}{path}" if path.startswith("[") else f"{base}.{path}"


def _temporal_ends(
    model: AcceptedMetamodel, entity: CompiledEntity
) -> tuple[ScalarDefinition, ...]:
    """The canonical definitions of ``entity``'s declared axis ends.

    Each end is resolved on the Entity that declares it, so a leaf of the
    family-effective member shape is an axis end exactly when it IS one of these
    definitions: inheritance selections reuse the declaration-owned objects
    (`m-inheritance`), while a nested leaf merely named or typed like one is a
    different object.
    """
    temporal = temporal_read.temporal_facet_of(model)
    ends: list[ScalarDefinition] = []
    for dimension in TemporalDimension:
        axis = temporal.axis(entity.identity, dimension)
        if axis is None:
            continue
        identity = axis.end_attribute
        declaring = model.entity(identity.entity)
        attribute = None if declaring is None else declaring.attribute(identity.name)
        if attribute is None:  # pragma: no cover - an accepted axis names a declared end
            raise ValueError(f"{identity.entity.canonical}: no declared axis end {identity.name}")
        ends.append(attribute.definition)
    return tuple(ends)


def _case_converter(declared: NeutralType) -> ScalarConverter:
    """A case's stored scalar of ``declared``: a native Timestamp naming an
    instant taken to UTC, and anything else decoded from its case spelling."""

    def converted(value: object) -> object:
        if isinstance(declared, Timestamp) and isinstance(value, dt.datetime):
            managed = coerce_neutral_input(value, declared)
            if matches_neutral_type(managed, declared):
                return managed
        decoded = decode_wire(declared, cast("WireValue", normalize_case_literal(declared, value)))
        return freeze_retained_value(decoded)

    return converted


def _axis_end_converter(
    ends: tuple[ScalarDefinition, ...],
) -> Callable[[ScalarDefinition], ScalarConverter | None]:
    """The converter of a declared axis end, which also holds the open bound,
    recognized by definition identity; ``None`` for every other definition."""

    def converter_of(member: ScalarDefinition) -> ScalarConverter | None:
        if not any(member is end for end in ends):
            return None
        finite = _case_converter(member.type)

        def converted(value: object) -> object:
            if value is INFINITY or value == INFINITY_LITERAL:
                return INFINITY
            return finite(value)

        return converted

    return converter_of


def normalize_case_query(query: ObjectQueryNode, model: AcceptedMetamodel) -> ObjectQueryNode:
    """Normalize case-format carriers without performing query validation.

    Synthetic conformance queries may carry managed Python values, such as
    ``datetime`` temporal bounds, where canonical Wire has a string. This ingress
    encodes only those, by declared type; authored JSON values pass through
    unchanged. Core read-query resolution still owns model-aware validation,
    classification, and lowering of the returned canonical query.
    """
    temporal = {
        dimension: _normalize_temporal_selection(selection)
        for dimension, selection in query.temporal.items()
    }
    return replace(
        query,
        predicate=_normalize_predicate(query.predicate, model),
        temporal=MappingProxyType(temporal),
    )


def _normalize_temporal_selection(selection: TemporalSelection) -> TemporalSelection:
    if isinstance(selection, AsOf) and selection.coordinate != "latest":
        return replace(selection, coordinate=normalize_case_bound(selection.coordinate))
    if isinstance(selection, AsOfRange):
        return replace(
            selection,
            start=normalize_case_bound(selection.start),
            end=normalize_case_bound(selection.end),
        )
    return selection


@overload
def normalize_case_write(
    instruction: PredicateWriteInstruction, model: AcceptedMetamodel
) -> PredicateWriteInstruction: ...
@overload
def normalize_case_write(
    instruction: WriteInstruction, model: AcceptedMetamodel
) -> WriteInstruction: ...
def normalize_case_write(
    instruction: WriteInstruction, model: AcceptedMetamodel
) -> WriteInstruction:
    """``instruction`` with each managed carrier value a synthetic case states
    in its canonical Wire spelling, by declared member type, and nothing judged.

    Authored JSON values, and everything naming no declared member, pass
    through unchanged, so what a public Wire verb is handed is the case's own
    authored write.
    """
    target_name = (
        instruction.target.entity
        if isinstance(instruction, PredicateWriteInstruction)
        else instruction.entity
    )
    entity = entity_by_name(model, target_name)
    if entity is None:
        return instruction
    members = _entity_members(model, entity)
    if isinstance(instruction, TargetWriteInstruction):
        return replace(instruction, row=_normalize_row(members, instruction.row))
    if isinstance(instruction, KeyedWriteInstruction):
        return replace(instruction, row=_normalize_row(members, instruction.row))
    assignments = tuple(
        WriteAssignment(
            assignment.attr,
            _normalize_member(member, assignment.value)
            if (member := members.get(assignment.attr.rpartition(".")[2])) is not None
            else assignment.value,
        )
        for assignment in instruction.assignments
    )
    predicate_node = instruction.target.predicate
    assert isinstance(predicate_node, predicate.PredicateNode)  # a case states canonical input
    selection = PredicateSelection(
        instruction.target.entity,
        _normalize_predicate(predicate_node, model),
    )
    return PredicateWriteInstruction(
        instruction.mutation,
        selection,
        assignments,
        None if instruction.row is None else _normalize_row(members, instruction.row),
    )


def _normalize_row(
    members: Mapping[str, AttributeMetadata | ValueObjectMetadata], row: Mapping[str, object]
) -> dict[str, object]:
    return {
        name: _normalize_member(members[name], value) if name in members else value
        for name, value in row.items()
    }


def _entity_members(
    model: AcceptedMetamodel, entity: CompiledEntity
) -> dict[str, AttributeMetadata | ValueObjectMetadata]:
    position = inheritance.inheritance_facet_of(model).entity(entity.identity)
    assert position is not None  # the facet covers every accepted Entity
    return {
        **{member.identity.name: member for member in position.applicable_attributes},
        **{member.identity.path[-1]: member for member in position.applicable_value_objects},
    }


def _normalize_member(member: AttributeMetadata | ValueObjectMetadata, value: object) -> object:
    if value is None:
        return None
    if isinstance(member, AttributeMetadata):
        return normalize_case_literal(member.type, value)
    return _normalize_occurrence(member, value)


def _normalize_occurrence(occurrence: OccurrenceMetadata, value: object) -> object:
    if occurrence.multiplicity is Multiplicity.MANY:
        if not isinstance(value, Sequence) or isinstance(value, str | bytes):
            return value
        return [_normalize_document(occurrence, item) for item in cast("Sequence[object]", value)]
    return _normalize_document(occurrence, value)


def _normalize_document(container: OccurrenceMetadata, value: object) -> object:
    if not isinstance(value, Mapping):
        return value
    attributes = {member.identity.name: member for member in container.attributes}
    occurrences = {member.identity.path[-1]: member for member in container.value_objects}
    return {
        name: (
            normalize_case_literal(attribute.type, nested)
            if nested is not None and (attribute := attributes.get(name)) is not None
            else _normalize_occurrence(occurrence, nested)
            if nested is not None and (occurrence := occurrences.get(name)) is not None
            else nested
        )
        for name, nested in cast("Mapping[str, object]", value).items()
    }


@dataclass(frozen=True, slots=True)
class _Field:
    """A scalar member a path reaches; its element type, for a collection."""

    neutral_type: NeutralType


@dataclass(frozen=True, slots=True)
class _Container:
    """A Value Object occurrence a path reaches, or the element it binds."""

    occurrence: OccurrenceMetadata


@dataclass(frozen=True, slots=True)
class _Related:
    """An Entity position: the queried one, or one a relationship reaches."""

    entity: CompiledEntity | None


type _Reached = _Field | _Container | _Related


def _normalize_predicate(
    node: predicate.PredicateNode, model: AcceptedMetamodel, scope: _Reached | None = None
) -> predicate.PredicateNode:
    """``node`` with each typed literal in its case-ingress canonical spelling,
    typed by the member its scope and path reach; a literal whose member does
    not resolve is left for validation to judge."""
    at: _Reached = _Related(None) if scope is None else scope
    match node:
        case predicate.Comparison() | predicate.Range() | predicate.Membership():
            return _normalize_literals(node, _subject_type(model, at, node.subject))
        case predicate.And(operands=operands) | predicate.Or(operands=operands):
            return replace(
                node, operands=tuple(_normalize_predicate(child, model, at) for child in operands)
            )
        case predicate.Not(operand=operand) | predicate.Group(operand=operand):
            return replace(node, operand=_normalize_predicate(operand, model, at))
        case predicate.Narrow(operand=operand, path=path):
            inner = at if path is None else _reach(model, at, path)
            return (
                node
                if inner is None
                else replace(node, operand=_normalize_predicate(operand, model, inner))
            )
        case (
            predicate.Quantifier(path=path, where=where)
            | predicate.Presence(path=path, where=where)
        ) if where is not None:
            inner = _reach(model, at, path)
            return (
                node
                if inner is None
                else replace(node, where=_normalize_predicate(where, model, inner))
            )
        case _:
            return node


type _LiteralNode = predicate.Comparison | predicate.Range | predicate.Membership


def _normalize_literals(node: _LiteralNode, neutral_type: NeutralType | None) -> _LiteralNode:
    if neutral_type is None:
        return node
    match node:
        case predicate.Comparison(value=value):
            return replace(node, value=normalize_case_literal(neutral_type, value))
        case predicate.Range(lower=lower, upper=upper):
            return replace(
                node,
                lower=normalize_case_literal(neutral_type, lower),
                upper=normalize_case_literal(neutral_type, upper),
            )
        case predicate.Membership(values=values):
            return replace(
                node,
                values=tuple(normalize_case_literal(neutral_type, value) for value in values),
            )


def _subject_type(
    model: AcceptedMetamodel, scope: _Reached, subject: predicate.ScalarSubject
) -> NeutralType | None:
    reached = (
        scope
        if isinstance(subject, predicate.CurrentScalarElement)
        else _reach(model, scope, subject.path)
    )
    return reached.neutral_type if isinstance(reached, _Field) else None


def _reach(model: AcceptedMetamodel, scope: _Reached, path: str) -> _Reached | None:
    """What ``path`` reaches from ``scope``, or ``None`` where it does not resolve."""
    entity_name, names = split_reference(path)
    current: _Reached | None = (
        scope if entity_name is None else _Related(entity_by_name(model, entity_name))
    )
    for name in names:
        current = None if current is None else _member(model, current, name)
    return current


def _member(model: AcceptedMetamodel, owner: _Reached, name: str) -> _Reached | None:
    match owner:
        case _Field():
            return None
        case _Container(occurrence=container):
            leaf = container.attribute(name)
            if leaf is not None:
                return _Field(leaf.type)
            nested = container.value_object(name)
            return None if nested is None else _Container(nested)
        case _Related(entity=entity):
            if entity is None:
                return None
            member = _family_members(model, entity).get(name)
            if isinstance(member, AttributeMetadata):
                return _Field(member.type)
            if member is not None:
                return _Container(member)
            for candidate in _family(model, entity):
                declaration = candidate.relationship(name)
                if declaration is not None:
                    metadata = relationship.relationship_facet_of(model).relationship(
                        declaration.identity
                    )
                    return _Related(
                        None if metadata is None else model.entity(metadata.join.target.entity)
                    )
            return None


def _family(model: AcceptedMetamodel, entity: CompiledEntity) -> list[CompiledEntity]:
    families = inheritance.inheritance_facet_of(model)
    view = families.entity(entity.identity)
    root = entity.identity if view is None else view.root
    return [
        candidate
        for candidate in model.entities
        if (candidate_view := families.entity(candidate.identity)) is not None
        and candidate_view.root == root
    ]


def _family_members(
    model: AcceptedMetamodel, entity: CompiledEntity
) -> dict[str, AttributeMetadata | ValueObjectMetadata]:
    members: dict[str, AttributeMetadata | ValueObjectMetadata] = {}
    for candidate in _family(model, entity):
        members.update(_entity_members(model, candidate))
    return members
