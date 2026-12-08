from __future__ import annotations

import pickle
from collections.abc import Iterable, Iterator, Mapping, Sequence
from typing import TYPE_CHECKING, Any, Final, Self, SupportsIndex, cast

from pydantic._internal._model_construction import ModelMetaclass

from parallax.core.internal.base import InternalError, UsageError
from parallax.core.internal.entity._construction_input import ABSENT
from parallax.core.internal.entity._declaration import (
    DECLARATION_MEMBER_NAMES as _DECLARATION_MEMBERS,
)
from parallax.core.internal.entity._declaration import (
    FRAMEWORK_MINT,
    LIFECYCLE_STATE_SLOT,
    DeclarationKind,
    EntityHeader,
    WireNames,
    build_class,
    declaration_of,
    member_validation,
    wire_names_of,
)
from parallax.core.internal.entity._edit import (
    Resolution,
    derive,
    unresolved_member_violation,
    use_edit,
)
from parallax.core.internal.entity._errors import (
    ENTITY_HEADER_UNKNOWN_OPTION,
    ENTITY_ROW_MALFORMED_PROVENANCE,
    ENTITY_ROW_MEMBER_MISSING,
    EditError,
    EditViolation,
)
from parallax.core.internal.entity._expressions import (
    AllPredicate,
    AuthoredConstant,
    AuthoredNarrow,
    AuthoredQuery,
    MemberValidator,
    Predicate,
    authored_predicate,
    conjoin,
    judged_edit_violation,
    member_location,
    require_bound_elements,
    subtype_selection,
)
from parallax.core.internal.entity._instance_state import (
    BackedModel,
    declared_values,
    named_state,
    plan_of,
)
from parallax.core.internal.entity._members import Attr, Document, IndexSpec, InheritanceRole
from parallax.core.internal.entity._pydantic_storage import attach_instance_state
from parallax.core.internal.metamodel import (
    AsOfAxisMetadata,
    AttributeMetadata,
    Columns,
    EntityIdentity,
    EntityLocation,
    IndexMetadata,
    KeySequence,
    MemberShape,
    MisplacedFamilyFact,
    PersistenceMode,
    PrimaryKey,
    RelationshipLocation,
    StorageContainer,
    StorageLayout,
    TemporalDimension,
    UnresolvedInheritance,
    UnresolvedRelationshipDeclaration,
    ValueObjectOccurrenceDeclaration,
)
from parallax.core.internal.object_query._fluent import ObjectQuery
from parallax.core.internal.predicate import (
    QUERY_CLAUSE_INVALID,
    QUERY_EXPRESSION_INVALID,
)

if TYPE_CHECKING:
    import datetime as _dt

    from pydantic import BaseModel

    from parallax.core.internal.base import TemporalBound
    from parallax.core.internal.entity._members import AbstractSubtype, ConcreteSubtype

__all__ = [
    "CHANGE_RECORD_SLOT",
    "Bitemporal",
    "ChangeRecord",
    "DetachedLifecycleState",
    "Entity",
    "TxTemporal",
    "attach_lifecycle_state",
]


class DetachedLifecycleState:
    """Lifecycle state that is no record of a read, and that a serialized copy
    of its value leaves behind.

    A lifecycle attaching such state to a value it did not materialize — an
    authority it granted the value in one live process, say — states nothing
    a pickle could misrepresent: the copy is the domain data it always was, and
    the state's meaning stays with the process that granted it.
    """

    __slots__ = ()


class _All:
    """The ``Entity.all`` descriptor: class access yields the explicitly
    unfiltered query over the accessing class's own position.

    It lives in ``Entity``'s class body rather than on ``EntityMeta``, and that
    placement is the whole point. A type checker resolving a member through
    ``type[...]`` reads the metaclass declaration itself and does not apply the
    descriptor protocol to it, so a metaclass spelling would answer correctly at
    a literal class reference and silently lose the Entity parameter the moment
    the class arrived through a type variable — which is exactly where a generic
    helper over Entity Classes needs it.

    Only class access is spelled: an instance is already the single row it is,
    so ``instance.all`` names nothing and the signature refuses it.
    """

    __slots__ = ()

    def __get__[E](self, obj: None, owner: type[E], /) -> AllPredicate[E]:
        return AllPredicate()


class EntityMeta(ModelMetaclass):
    """The Entity metaclass: typed class-header keywords over the shared engine.

    The positionals are ``cls_name``/``bases``/``ns`` and positional-only,
    because ``name=`` and ``namespace=`` are header keywords and a parameter
    cannot be spelled twice. Nothing is forwarded to Pydantic, so a Pydantic
    configuration keyword such as ``frozen=True`` is rejected as an unknown
    header option rather than silently accepted; the engine sets ``frozen=True``
    itself.

    The ten annotations below are the ``UnresolvedEntityDeclaration`` surface,
    published on the class object so an Entity Class needs no adapter. They
    declare types without binding values: the hidden ``__getattr__`` serves each
    read from the class's own eagerly built declaration, and instances stay
    unaffected because the members live on the metaclass. Declaring them rather
    than writing ten properties is what makes ``type[SomeEntity]`` *statically*
    satisfy the protocol — a type checker resolving a member through
    ``type[...]`` reads the metaclass declaration itself and does not apply the
    descriptor protocol to a metaclass ``property``.
    """

    identity: EntityIdentity
    """This Entity's canonical model-wide identity."""
    container: StorageContainer | None
    """This Entity's declared physical container, if it declares one."""
    persistence: PersistenceMode | None
    """The Persistence Mode this Entity itself declares, if any."""
    layout: StorageLayout | None
    """The Storage Layout this Entity itself declares, if any."""
    attributes: Sequence[AttributeMetadata]
    """This Entity's own scalar Attributes, in declaration order."""
    relationships: Sequence[UnresolvedRelationshipDeclaration]
    """This Entity's own relationship declarations, in declaration order."""
    value_objects: Sequence[ValueObjectOccurrenceDeclaration]
    """This Entity's own top-level Value Object occurrences."""
    as_of_axes: Sequence[AsOfAxisMetadata]
    """The temporal axes this Entity itself owns; empty below a family root."""
    inheritance: UnresolvedInheritance | None
    """This Entity's inheritance position, or ``None`` when standalone."""
    misplaced_family_facts: Sequence[MisplacedFamilyFact]
    """Always empty: a class has nowhere to state a family fact the algebra has
    no place for."""
    declared_primary_key_index: IndexMetadata | None
    authored_indices: Sequence[IndexMetadata]
    indices: Sequence[IndexMetadata]
    """This Entity's own local indices; indices are never inherited."""

    if not TYPE_CHECKING:
        # Hidden from type checkers on Pydantic's own reasoning for the same
        # construct: a visible catch-all would legalize arbitrary attribute
        # access on every Entity Class and silence real typos. A class carrying
        # no declaration — a framework root — is refused by `declaration_of`.

        def __getattr__(cls, name):
            if name in _DECLARATION_MEMBERS:
                return getattr(declaration_of(cls), name)
            return super().__getattr__(name)

    def __new__(
        mcs,
        cls_name: str,
        bases: tuple[type, ...],
        ns: dict[str, Any],
        /,
        *,
        table: str | None = None,
        name: str | None = None,
        namespace: str | None = None,
        persistence: PersistenceMode | None = None,
        layout: StorageLayout | type[Document] | type[Columns] | None = None,
        inheritance: InheritanceRole | type[AbstractSubtype] | type[ConcreteSubtype] | None = None,
        indices: tuple[IndexSpec, ...] = (),
        _mint: object | None = None,
        _axes: tuple[TemporalDimension, ...] = (),
        **unknown: object,
    ) -> type:
        if unknown:
            raise UsageError(
                ENTITY_HEADER_UNKNOWN_OPTION,
                f"{cls_name}: unknown class-header option(s) {', '.join(sorted(unknown))}",
            )
        return build_class(
            mcs,
            cls_name,
            bases,
            cast("dict[str, object]", ns),
            kind=DeclarationKind.ENTITY,
            mint=_mint,
            axes=_axes,
            header=EntityHeader(table, name, namespace, persistence, layout, inheritance, indices),
            # `Entity.all` is a class-body descriptor, which Pydantic's own
            # namespace inspection would otherwise refuse as an unannotated
            # field the moment `Entity` itself is created.
            ignored_types=(_All,),
        )


def _family_axes(cls: type) -> tuple[AsOfAxisMetadata, ...]:
    """The temporal axes governing ``cls``.

    Temporality is family-wide and root-owned, so a descendant reads its root's
    axes: the nearest ancestor that declares any.
    """
    for ancestor in cls.__mro__:
        if "__parallax_declaration__" not in ancestor.__dict__:
            continue
        axes = declaration_of(ancestor).as_of_axes
        if axes:
            return axes
    return ()


def build_object_query(
    target: EntityIdentity,
    predicates: tuple[Predicate[Any] | AllPredicate[Any], ...],
    *,
    as_of_axes: tuple[AsOfAxisMetadata, ...] = (),
) -> ObjectQuery[Any, Any]:
    """Build the :class:`ObjectQuery` conjoining ``predicates`` — ``Entity.where``'s
    whole body, kept beside the value it constructs.

    At least one predicate is required: an accidentally empty argument list is a
    mistake rather than a find-all, which ``Entity.all`` spells explicitly. That
    unfiltered spelling is the WHOLE filter or none of it, so it never combines
    with another term.

    A whole filter that is itself one class-scoped ``is_a`` is WHOLE-RESULT
    narrowing and fills the query's ``narrowTo`` clause rather than its
    predicate: narrowing the entire selection to a subtype decides which objects
    come back, which is observable in the result the read returns. A subtype
    test reached through any Boolean combination, or one of a related target,
    is a filter and stays in the predicate.

    A collection element is read only inside the quantifier over its own
    collection, so one read at the queried position is refused here.
    """
    if not predicates:
        raise UsageError(
            QUERY_CLAUSE_INVALID,
            "where() requires at least one predicate; spell an explicitly unfiltered "
            "query as where(Entity.all)",
        )
    if len(predicates) > 1 and any(isinstance(p, AllPredicate) for p in predicates):
        raise UsageError(
            QUERY_EXPRESSION_INVALID,
            "Entity.all is legal only as the sole where() argument; an unfiltered query "
            "is the whole filter or it is not the filter at all",
        )
    predicate = conjoin(predicates)
    assert predicate is not None  # the empty argument list is refused above
    require_bound_elements(predicate, "at the queried position")
    narrow_to = None
    if isinstance(predicate, AuthoredNarrow) and predicate.target is None:
        narrow_to = predicate.to
        predicate = AuthoredConstant(True) if predicate.operand is None else predicate.operand
    return ObjectQuery(
        _query=AuthoredQuery(target, predicate, narrow_to=narrow_to), _as_of_axes=as_of_axes
    )


class ChangeRecord(dict[str, object]):
    """The carrier an Edited Copy's Change Record is stored as.

    Being this type is what makes a mapping a Change Record. :meth:`Entity.edit`
    is the only site that constructs one and both readers accept nothing else, so
    a value's slot holds provenance exactly when the framework put it there —
    whichever door built the value, and whatever reached its state afterwards.
    The slot's own name is reserved from every class body, so what a caller
    reaching the storage underneath can leave there is a mapping of the right
    shape, and a Change Record is not a shape.
    """

    __slots__ = ()


CHANGE_RECORD_SLOT: Final = "__parallax_changes__"
"""The one private instance slot an Edited Copy's Change Record lives in.

Only :meth:`Entity.edit` ever writes it, and what it writes is a
:class:`ChangeRecord`. Two readers interpret what the slot holds: the edit
surface reads the record an edit extends (:func:`_change_record`), and the Typed
write source derives an Edited Copy's sparse row from it and reports anything else
under the slot as corruption of private first-party state. It lives in
``__dict__`` rather than in a declared field so it stays outside
``model_fields_set``, outside canonical serialization, and outside the declared
model — which is also why every inherited copy door that shallow-copies that
dictionary is refused."""

_EDIT_RESOLUTION_SLOT: Final = "__parallax_entity_edit_resolution__"


def _change_record(value: BaseModel) -> ChangeRecord | None:
    """``value``'s Change Record, or ``None`` when it carries none.

    The edit surface's own reader: it needs only the record it will extend, and
    an unedited value extends an empty one. Anything else under the slot was
    written by no edit and so names no original to preserve; reporting it as the
    corruption it is belongs to the Typed write source, not here.
    """
    record = named_state(value).get(CHANGE_RECORD_SLOT)
    return record if isinstance(record, ChangeRecord) else None


def _edit_violations(
    entity: EntityIdentity,
    cls_name: str,
    names: WireNames,
    validate: MemberValidator,
    changes: Mapping[str, object],
) -> tuple[EditViolation, ...]:
    """Every rule the authored ``changes`` break, one per named member.

    The split is by what each half can know. Resolving a Python name to a member
    is a class-shaped question and is answered here: a relationship member, a
    dotted path, and an undeclared name never reach a member at all, and each
    contributes its resolution violation instead of a judgement — the last two
    through the refusal both edit surfaces share
    (:func:`~parallax.core.internal.entity._edit.unresolved_member_violation`).
    Everything a resolved member
    then decides — primary-key, read-only, and framework-owned targets, in that
    order, plus declared-type and nullability conformance — is
    :func:`~parallax.core.internal.metamodel.judge_assignment`'s single verdict, the SAME
    one ``Attr.set(...)`` and the serialized write boundary reach, so an edited
    value and a write can never disagree about what may be assigned.

    Every named member is examined and contributes at most one violation, so a
    caller correcting several mistakes learns all of them at once rather than one
    round trip at a time.

    A resolved member locates at the Identity its own declaration built, so an
    inherited member reports where it was declared rather than at the subtype the
    name was searched through; ``entity`` locates only the name that resolved to
    no member at all, which no declaration can name.

    A Value Object value is rendered to its canonical document before it is
    judged, exactly as ``.set(...)`` renders it, so both paths judge one shape;
    the edit itself still merges the caller's own live value.
    """
    violations: list[EditViolation] = []
    for py_name, value in changes.items():
        relationship = names.relationship_identities.get(py_name)
        if relationship is not None:
            violations.append(
                EditViolation(
                    code="edit-relationship-member",
                    location=RelationshipLocation(relationship),
                    member_name=relationship.name,
                    message=(
                        f"{cls_name}.{py_name}: relationship members are not assignable via "
                        "edit(...) (no cascade or association-mutation semantics to lower it to)"
                    ),
                )
            )
            continue
        member = names.members.get(py_name)
        if member is None:
            violations.append(
                unresolved_member_violation(
                    py_name, owner=cls_name, location=EntityLocation(entity)
                )
            )
            continue
        violation = judged_edit_violation(
            member,
            value,
            owner=entity.canonical,
            location=member_location(member),
            validate=validate,
        )
        if violation is not None:
            violations.append(violation)
    return tuple(violations)


def _resolution_of(cls: type) -> Resolution:
    """The Entity-specific name resolution used by the shared derivation."""
    cached = cls.__dict__.get(_EDIT_RESOLUTION_SLOT)
    if isinstance(cached, Resolution):
        return cached

    names = wire_names_of(cls)
    entity = declaration_of(cls).identity
    validate = member_validation(cls)
    resolution = Resolution(
        declared=frozenset(names.py_to_name),
        framework_owned=names.framework_owned_py,
        restores_presence=False,
        violations=lambda changes: _edit_violations(entity, cls.__name__, names, validate, changes),
        caller_omittable=frozenset(
            py_name
            for py_name, member in names.members.items()
            if isinstance(member, AttributeMetadata)
            and isinstance(key := member.primary_key, PrimaryKey)
            and isinstance(key.generation, KeySequence)
        ),
    )
    type.__setattr__(cls, _EDIT_RESOLUTION_SLOT, resolution)
    return resolution


def _use_edit(cls: type, door: str) -> EditError:
    """The refusal of an inherited copy path, located at the copied Entity."""
    return use_edit(
        cls.__name__,
        door,
        location=EntityLocation(declaration_of(cls).identity),
        remedy=(
            "derive an edited copy with `value.edit(**changes)`, the one door that judges "
            "every assignment and records what it touched"
        ),
    )


class Entity(BackedModel, metaclass=EntityMeta, _mint=FRAMEWORK_MINT):
    """Base class for every Entity class.

    Every question about what a value physically holds is answered one level
    down, by :class:`~parallax.core.internal.entity._instance_state.BackedModel` — which
    is what leaves Pydantic's own equality, hashing, repr, and compiled
    serializer in place over both backings rather than restated here.

    The one thing this root adds to that layout is the lifecycle slot, because
    only an Entity is ever materialized by a lifecycle. A published node holds no
    instance storage at all, so state produced after its row is attached has
    nowhere else to go; a Value Object pays no pointer for a slot it could never
    fill. Declaring it opaque is what has a derived copy take the state as it
    stands rather than shallow-copy it: what that state means belongs entirely to
    the lifecycle that produced it, so a copy of it is not it.
    """

    __slots__ = (LIFECYCLE_STATE_SLOT,)
    __parallax_opaque_slots__ = (LIFECYCLE_STATE_SLOT,)

    if TYPE_CHECKING:
        # Declared for type checkers alone, and bound by nobody: Pydantic installs
        # a hash over each frozen class's own declared members at class creation,
        # which a checker cannot see, while `BaseModel` defining `__eq__` without
        # one is what would otherwise make every declared class statically
        # unhashable.

        def __hash__(self) -> int: ...

    all = _All()
    """The explicitly unfiltered query over this Entity (``Animal.all``).

    A distinct type from a Predicate, carrying no boolean operators: an
    unfiltered query is the whole filter or it is not the filter at all.
    """

    @classmethod
    def where[E: Entity](
        cls: type[E], first: Predicate[E] | AllPredicate[E], /, *rest: Predicate[E]
    ) -> ObjectQuery[E, E]:
        """Build a side-effect-free Object Query conjoining its predicates.

        At least one predicate is required, so an accidentally empty argument
        list is a mistake rather than a find-all; ``where(Entity.all)`` is the
        explicitly unfiltered spelling. The unfiltered value is the whole filter
        or none of it: only the first parameter admits it, and combining it with
        a term is refused whichever position it is written in.

        Each predicate is measured against the queried position twice. The
        parameter measures it before anything runs — a Predicate is
        contravariant, so an ancestor's predicate addresses this position and a
        descendant's does not — and the model-aware validator measures it again
        at execution preflight, which is what covers the wire path and any
        untyped caller.

        Authoring reaches no model, so a class composed into no model at all is
        as queryable as any other: the query simply has no connected model to be
        executed against yet, and a Database refuses one whose target it does not
        declare.

        An inheritance participant's temporal axes resolve through its family
        root, so a concrete subtype accepts its inherited axis spelling even
        though its own declaration carries no axis.
        """
        return build_object_query(cls.identity, (first, *rest), as_of_axes=_family_axes(cls))

    @classmethod
    def is_a[E: Entity, S: Entity](
        cls: type[E], *subtypes: type[S], where: Predicate[S] | None = None
    ) -> Predicate[E]:
        """Whether the current object belongs to ``subtypes`` and, with
        ``where``, makes it true there: a Predicate, composed like any other.

        Passed to ``where()`` as the WHOLE filter, it states the query's result
        narrowing rather than one of its filters and fills ``narrowTo``
        (:func:`build_object_query`) — which is also what makes it the spelling
        a checker agrees with for a predicate over the narrowed subtype.

        ``where=`` binds against the selected subtypes, so it is the one place a
        descendant's member legitimately lands in an ancestor's predicate. An
        unselected object is false; a selected one keeps ``where``'s unknown.
        The predicate binds against the current object scope, whose position
        must admit this class.

        ``S`` is solved from the named subtypes and is what the scoped predicate
        is measured against. Whether the named classes are subtypes of this
        position at all is NOT stated here: a type parameter's bound may not
        itself be generic, so ``S`` cannot be bounded by ``E``, and a class
        outside the position keeps only its preflight rejection
        (``narrow-outside-position``).
        """
        return authored_predicate(
            AuthoredNarrow(
                subtype_selection(
                    tuple(declaration_of(subtype).identity.canonical for subtype in subtypes)
                ),
                None if where is None else where.authored,
                receiver=cls.identity,
            )
        )

    def edit(self, **changes: object) -> Self:
        """The one door to an Edited Copy.

        The result carries a Change Record mapping each touched member to its
        earliest original across edit chains. ``changes`` is validated: every
        named member is resolved and judged by the SAME assignment rules
        ``Attr.set(...)`` and the serialized write boundary apply
        (:func:`_edit_violations`), every violation is reported in one
        :class:`EditError` raised before anything is built, and the merged
        instance then goes back through the ordinary constructor for the input
        policies — whose own ``ValidationError`` propagates unchanged, because a
        value the judgement accepted and the annotation refused is a judgement
        coverage defect rather than a developer-input refusal.

        An edit replaces declared member state and preserves everything it
        neither replaces nor invalidates
        (:func:`~parallax.core.internal.entity._edit.derive`), whichever branch builds the
        result. A materialized node's relationship views and its lifecycle state
        therefore reach the copy intact, so the copy answers a relationship and
        the lifecycle's own inspection surface exactly as the node did — and
        carries that node's as-of pin, which is what makes a view pinned in the
        Transaction-Time past read-only through an edit as well as directly.

        A carried view keeps describing what the read observed, which is all an
        edit can leave it describing: a relationship keyword is refused outright,
        so no edit changes a relationship member, and a view can only come from a
        read, so nothing here re-resolves one offline. A copy that authors a join
        endpoint therefore carries a view describing the pre-edit target, and a
        view of the new one is obtained by reading.

        An edit with no changes is legal and builds nothing new to validate,
        because nothing was authored: the result is this value's own state and
        its own record, whose effective change set is empty either way.

        A framework-owned member is carried forward without re-validation: its
        value was never authored, so re-running it through the constructor would
        submit stored state as a caller assignment — which that constructor
        refuses — and a materialized current milestone's endpoint there is the
        framework's open-interval sentinel, which the wrapping construction never
        validated either. ``changes`` cannot name one: the shared judgement
        refuses it before any merge.
        """
        record = ChangeRecord(_change_record(self) or {})
        copied = derive(self, changes, _resolution_of(type(self)))
        for py_name in changes:
            if py_name not in record:
                record[py_name] = getattr(self, py_name)
        attach_instance_state(copied, CHANGE_RECORD_SLOT, record)
        return copied

    # The Typed write source: what a value answers the write it is handed to,
    # through names the framework reserves from every class body, so a caller
    # holding no Entity internals reads the value as a Value Object is read.
    # `shape` is the member shape of the Entity the write resolved, `entity` its
    # identity and `key` its primary key's position there; each answer is in
    # `shape`'s member order, with `ABSENT` where the value holds nothing.

    def __parallax_member_values__(self) -> Iterator[object]:
        """Every member this value's class declares, in that class's own
        member order."""
        return declared_values(self)

    def __parallax_row_values__(
        self, shape: MemberShape, entity: EntityIdentity, /
    ) -> tuple[object, ...]:
        """Every member this value populated, read by name.

        A populated member ``shape`` does not declare is refused rather than
        dropped, since dropping a value the caller authored would signal
        nothing.
        """
        names = wire_names_of(type(self))
        held = {
            names.py_to_name[py_name]: value
            for py_name, value in zip(
                plan_of(type(self)).py_names, declared_values(self), strict=True
            )
            if value is not ABSENT
        }
        _require_declared(shape, entity, held, "full_row")
        return tuple(held.get(member.name, ABSENT) for member in shape.members)

    def __parallax_identity_pairs__(
        self, shape: MemberShape, entity: EntityIdentity, key: int, /
    ) -> tuple[tuple[int, object], ...]:
        """The key this value names its object by, as one ``(position,
        value)`` pair."""
        names = wire_names_of(type(self))
        return ((key, _supplied_value(self, names, shape, entity, (key,), "identity_row")[0]),)

    def __parallax_authored_pairs__(
        self, shape: MemberShape, entity: EntityIdentity, key: int, /
    ) -> tuple[tuple[int, object], ...] | None:
        """Every member this value's edit chain touched, then the key that
        addresses its object, at the value each now holds, as ``(position,
        value)`` pairs in that order — or ``None`` where the chain touched
        nothing.

        Effectiveness is weighed nowhere here: a member set back to its
        original is still touched. The whole selection is judged before any
        value is read, so one this value could not answer is refused whether
        or not the chain touched anything.
        """
        names = wire_names_of(type(self))
        touched = {
            names.py_to_name.get(py_name, py_name) for py_name in _recorded_changes(self, entity)
        }
        _require_declared(shape, entity, touched, "authored_row")
        _require_supplied(names, entity, (shape.members[key].name,), "authored_row")
        positions = tuple(
            sorted(
                position
                for position in map(shape.position, touched)
                if position is not None and position != key
            )
        )
        _require_supplied(
            names, entity, tuple(shape.members[p].name for p in positions), "authored_row"
        )
        if not touched:
            return None
        selected = (*positions, key)
        values = _supplied_value(self, names, shape, entity, selected, "authored_row")
        return tuple(zip(selected, values, strict=True))

    def __parallax_edit_history__(self) -> bool:
        """Whether this value's edit chain touched any member at all.

        A member set back to its original is still history, while an empty
        ``edit()`` adds none.
        """
        return bool(_recorded_changes(self, declaration_of(type(self)).identity))

    def model_copy(self, *, update: Mapping[str, Any] | None = None, deep: bool = False) -> Self:
        """Refused: ``edit(**changes)`` is the object-copy verb.

        Pydantic's own signature has no place to put an edit's contract —
        ``deep=True`` on a frozen value carrying a Change Record has no defined
        meaning — and the name promises Pydantic semantics this class does not
        keep. Refused with or without ``update=``, before any argument is
        examined.
        """
        del update, deep
        raise _use_edit(type(self), "model_copy") from None

    def copy(self, **kwargs: object) -> Self:
        """Refused: the deprecated Pydantic v1 shim reaches neither the
        framework's name resolution nor its judgement, so a primary key or a
        framework-owned member could be set through it."""
        del kwargs
        raise _use_edit(type(self), "copy") from None

    def __copy__(self) -> Self:
        """Refused: a shallow copy of the instance dictionary carries the Change
         Record living in it, so the result would claim provenance it did not earn
         and lower to a sparse row built from originals that were never its own
        ."""
        raise _use_edit(type(self), "__copy__") from None

    def __deepcopy__(self, memo: dict[int, Any] | None = None) -> Self:
        """Refused for :meth:`__copy__`'s reason, plus deep-copied originals."""
        del memo
        raise _use_edit(type(self), "__deepcopy__") from None

    def __reduce_ex__(self, protocol: SupportsIndex) -> str | tuple[Any, ...]:
        """Refused while a read's lifecycle state is attached: a materialized
        node does not pickle. A :class:`DetachedLifecycleState` is left behind
        instead, since it records no read.

        That state is one lifecycle's private record of a value IT materialized —
        the views it loaded, the coordinates it read at, and the private hint a
        keyed write reads its evidence off — and every one of those facts is
        about a live read in a live process. Neither answer a pickle could give
        is truthful. Carrying it would hand a caller a value that answers a
        lifecycle's inspection surface, and claims a stored row's write evidence,
        on the strength of nothing but a byte string. Dropping it silently would
        answer a request to preserve a value with one that lost what a caller
        never learned it had, and whose write the keyed verbs then refuse for
        provenance it appeared to carry. So the refusal is at the door, and the
        remedy travels in the message: move domain data, and read the row again
        where a write is meant to settle.

        The guard sits on ``__reduce_ex__`` because that is the name ``pickle``'s
        own dispatch asks a value for; ``__reduce__`` and ``__getstate__`` are
        what ``object.__reduce_ex__`` consults afterwards, so an authored one of
        those runs downstream of a guard that has already passed rather than in
        place of it, which is what the class body's matching name reservation
        keeps true. That reservation judges one namespace at one moment
        rather than holding the attribute for the life of the class: assigning
        the name onto the class afterwards, or binding a descriptor whose
        ``__set_name__`` installs it once the body has been judged, puts another
        reducer where ``pickle`` looks. Nor can a reservation on this name reach a
        caller who answers for the name instead of the value: one supplying a
        reducer through ``copyreg``, a ``Pickler.dispatch_table``, or
        ``reducer_override``, and one authoring ``__getattribute__``, which the
        attribute lookup for this entry point goes through. None of those enters
        here. None of them can carry the state either: it rides a slot of its own
        rather than the instance state a reduction collects, so a reduction that
        reaches ``object.__reduce_ex__`` without passing this guard — an authored
        ``__reduce__``, an authored ``__getstate__``, a supplied reducer — answers
        with the value's declared domain data and nothing of the read that
        published it.

        The slot is read through its own descriptor rather than through any name
        lookup, which is also how a read attaches it and an edit carries it
        forward, so no authored ``__getattr__``, ``__getattribute__``, or class
        attribute at the slot's own name makes a lifecycle-free value answer as a
        materialized one or hides the state of one that is.
        """
        state = lifecycle_state(self)
        if state is not None and not isinstance(state, DetachedLifecycleState):
            raise pickle.PicklingError(
                f"{type(self).__name__} carries the lifecycle state of the read that published "
                "it, which describes a live read in a live process and cannot be reconstructed "
                "elsewhere; serialize ordinary domain data with `value.model_dump()` or a Wire "
                "read, and read the row again where a write is meant to settle"
            )
        return super().__reduce_ex__(protocol)


_LifecycleState: Final = cast("Any", Entity).__dict__[LIFECYCLE_STATE_SLOT]
"""The lifecycle slot's own descriptor, so the framework's reads and writes of a
value's private state reach the slot itself rather than a name a class answers
for."""


_NO_RECORD: Final = object()


def _recorded_changes(value: Entity, entity: EntityIdentity) -> Mapping[str, object]:
    """``value``'s accepted Change Record, empty where it carries none.

    An absent slot and an empty record both say an edit chain touched nothing.
    A slot holding anything but a :class:`ChangeRecord` reports corruption of
    private first-party state: only :meth:`Entity.edit` constructs one, so a
    well-shaped mapping left there some other way names no touched member.
    """
    record = named_state(value).get(CHANGE_RECORD_SLOT, _NO_RECORD)
    if record is _NO_RECORD:
        return {}
    if not isinstance(record, ChangeRecord):
        raise InternalError(
            ENTITY_ROW_MALFORMED_PROVENANCE,
            f"this {entity.canonical} value's Change Record slot holds a "
            f"{type(record).__name__} no edit wrote, so it names no touched member",
        )
    return record


def _require_declared(
    shape: MemberShape, entity: EntityIdentity, selected: Iterable[str], operation: str
) -> None:
    """Refuse a selection naming a member the resolved Entity does not declare."""
    undeclared = sorted(name for name in selected if shape.position(name) is None)
    if not undeclared:
        return
    named = ", ".join(repr(name) for name in undeclared)
    raise UsageError(
        ENTITY_ROW_MEMBER_MISSING,
        f"{operation} selects {named}, which {entity.canonical} does not "
        "declare: no canonical key names it, and dropping a value the caller authored "
        "would signal nothing",
    )


def _require_supplied(
    names: WireNames, entity: EntityIdentity, selected: Iterable[str], operation: str
) -> None:
    """Refuse a selection naming a member the value's class carries no
    attribute for.

    The resolved Entity decides what a member is and the value's class what
    can be read for one; a value of another model's class declaring the same
    identity is free to name its members otherwise.
    """
    unsupplied = sorted(name for name in selected if name not in names.name_to_py)
    if not unsupplied:
        return
    named = ", ".join(repr(name) for name in unsupplied)
    raise UsageError(
        ENTITY_ROW_MEMBER_MISSING,
        f"{operation} selects {named}, which this {entity.canonical} value's "
        "class does not carry: its own declaration of that Entity names those members "
        "otherwise, and a row short of what its selection claims would signal nothing",
    )


def _supplied_value(
    value: Entity,
    names: WireNames,
    shape: MemberShape,
    entity: EntityIdentity,
    positions: tuple[int, ...],
    operation: str,
) -> tuple[object, ...]:
    selected = tuple(shape.members[position].name for position in positions)
    _require_supplied(names, entity, selected, operation)
    return tuple(getattr(value, names.name_to_py[name]) for name in selected)


def attach_lifecycle_state(value: BaseModel, state: object) -> None:
    """Attach the opaque lifecycle state a construction's lifecycle answered.

    The one write of that slot there is, made only after the lifecycle has
    answered a state for every node of the construction, so a node either
    carries the state its whole graph earned or carries none.
    """
    _LifecycleState.__set__(value, state)


def lifecycle_state(value: BaseModel) -> object | None:
    """The opaque lifecycle state ``value`` holds, or ``None`` while it holds none."""
    try:
        return cast("object", _LifecycleState.__get__(value))
    except AttributeError:
        return None


class TxTemporal(Entity, _mint=FRAMEWORK_MINT, _axes=(TemporalDimension.TRANSACTION_TIME,)):
    """Base class for an Entity with Transaction Time history only.

    Extending it declares the Entity's temporal shape with no temporal
    boilerplate: the engine supplies the reserved ``tx_start``/``tx_end`` members
    over the stable ``in_z``/``out_z`` columns, plus the axis metadata. Temporal
    shape is family-wide and root-owned, so a descendant inherits it rather than
    extending this base again.
    """

    if TYPE_CHECKING:
        # The static mirror of the engine-supplied members: the runtime fields and
        # descriptors are installed on each shape owner, invisibly to a type
        # checker. Never executed, so the inert root itself declares nothing.
        tx_start: Attr[_dt.datetime]
        tx_end: Attr[_dt.datetime | TemporalBound]


class Bitemporal(
    Entity,
    _mint=FRAMEWORK_MINT,
    _axes=(TemporalDimension.VALID_TIME, TemporalDimension.TRANSACTION_TIME),
):
    """Base class for an Entity with both Valid Time and Transaction Time history.

    Extending it supplies ``valid_start``/``valid_end`` (``from_z``/``thru_z``)
    and ``tx_start``/``tx_end`` (``in_z``/``out_z``), Valid Time first, plus both
    axes' metadata.
    """

    if TYPE_CHECKING:
        # The static mirror of the engine-supplied members (see `TxTemporal`).
        valid_start: Attr[_dt.datetime]
        valid_end: Attr[_dt.datetime | TemporalBound]
        tx_start: Attr[_dt.datetime]
        tx_end: Attr[_dt.datetime | TemporalBound]
