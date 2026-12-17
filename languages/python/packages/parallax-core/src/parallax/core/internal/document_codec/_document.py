from __future__ import annotations

from collections.abc import Callable, Iterable, Mapping, Sequence
from dataclasses import dataclass
from typing import Any, ClassVar, Final, Literal, Self, TypeGuard, cast

from parallax.core.internal.base import (
    DocumentValue,
    FrozenMap,
    ManagedValue,
    NeutralType,
    StructuredDocument,
    UsageError,
    adopt_frozen_map,
    frozen_map_json_backing,
    retain_document_value,
)
from parallax.core.internal.document_codec._leaf import (
    LeafEncodingError,
    decode_leaf,
    encode_leaf,
    encode_managed_leaf,
    encode_managed_scalar_many,
    encode_scalar_many,
    is_text_compared,
)
from parallax.core.internal.document_codec._shape import (
    MISSING,
    NULL,
    ExplicitNull,
    MemberDefinition,
    MemberShape,
    Missing,
    OccurrenceDefinition,
    Presence,
    Present,
    ScalarDefinition,
    resolve,
)
from parallax.core.internal.metamodel import Multiplicity
from parallax.core.internal.wire import WireValue, decode_canonical_wire
from parallax.core.internal.wire._json import same_json_number

__all__ = [
    "MAPPING_OUTPUT",
    "UNAVAILABLE",
    "DecodeOutput",
    "DecodedMember",
    "DocumentFinding",
    "DocumentFindingCode",
    "DocumentPatch",
    "DocumentPathSegment",
    "MemberDecodePlan",
    "PreparedPatch",
    "SetScalar",
    "SetValueObject",
    "apply_prepared_patches",
    "assigned_members",
    "comparison_text",
    "encode_managed_document",
    "encode_managed_many",
    "entity_member_plan",
    "locate_raw_entity_member",
    "located_occurrence",
    "persisted_document_equal",
    "prepare_managed_patches",
    "prepare_patches",
    "reduce_declared_members",
    "removable_members",
]


type DocumentFindingCode = Literal[
    "required-member-absent",
    "required-member-null",
    "one-wrong-kind",
    "many-wrong-kind",
    "leaf-undecodable",
]
"""The closed document-codec-local stored-shape finding vocabulary."""

type DocumentPathSegment = str | int
"""A declared member name or an array position in a classified document path."""


@dataclass(frozen=True, slots=True)
class DocumentFinding:
    """One stored-shape contradiction at a logical document member path.

    ``stored_value`` is the internal value the contradiction was judged about,
    captured before the classification collapses it: the codec's :data:`MISSING`
    marker where the member was genuinely absent from a traversable object, and
    the rejected value itself otherwise.
    """

    code: DocumentFindingCode
    path: tuple[DocumentPathSegment, ...]
    stored_value: object


class Unavailable:
    """A classified member for which hydration would require invention.

    Sameness is identity: :data:`UNAVAILABLE` is the one instance, construction
    answers it rather than making a second, and it stays that one instance
    through a copy, a deep copy, and a pickle round trip.
    """

    __slots__ = ()
    _instance: ClassVar[Unavailable | None] = None

    def __new__(cls) -> Unavailable:
        if Unavailable._instance is None:
            Unavailable._instance = super().__new__(cls)
        return Unavailable._instance

    def __init_subclass__(cls) -> None:
        raise TypeError("Unavailable admits one instance and therefore no subclass")

    def __repr__(self) -> str:
        return "UNAVAILABLE"

    def __copy__(self) -> Self:
        return self

    def __deepcopy__(self, _memo: dict[int, object]) -> Self:
        return self

    def __reduce__(self) -> str:
        return "UNAVAILABLE"


UNAVAILABLE: Final[Unavailable] = Unavailable()


@dataclass(frozen=True, slots=True)
class DecodedMember:
    """One classified member presence and its codec-local findings."""

    presence: Presence | Unavailable
    findings: tuple[DocumentFinding, ...] = ()


type RawLocatedMemberInput = Missing | StructuredDocument | DocumentValue
"""An allocation-free direct-member witness: :data:`MISSING` for a missing key,
a JSON null's Document Read for a key holding one, and the stored value
otherwise."""

type StoredMember = RawLocatedMemberInput | StructuredDocument | None
"""What a :class:`MemberDecodePlan` classifies: a direct member located in its
Entity's document, or the Document Read of a Structured Column of its own, where
``None`` is no document."""


def _is_document_object(value: object) -> TypeGuard[Mapping[str, object]]:
    return type(value) in (dict, FrozenMap)


def _is_document_array(value: object) -> TypeGuard[Sequence[object]]:
    return type(value) in (list, tuple)


def _adopt_document_builder(value: object) -> object:
    if isinstance(value, dict):
        builder = cast("dict[str, object]", value)
        for key, nested in builder.items():
            builder[key] = _adopt_document_builder(nested)
        return adopt_frozen_map(builder)
    return retain_document_value(value)


def _mapping_object(shape: MemberShape, values: list[object]) -> dict[str, object]:
    output: dict[str, object] = {}
    for member, value in zip(shape.members, values, strict=True):
        if value is not MISSING:
            output[member.name] = value
    return output


@dataclass(frozen=True, slots=True, eq=False)
class DecodeOutput:
    """The construction a :class:`MemberDecodePlan` builds each occurrence value with.

    ``build_object`` receives one stored object's member values in canonical
    shape order, ``missing`` standing for a member the object does not hold and
    ``unavailable`` for one no value of its declared type can be read from;
    ``build_many`` receives a Many's built elements in stored order. Each is
    called once per object or Many, innermost first, while the one traversal
    runs. A construction chooses only the output: classification, decoding, and
    finding paths are the plan's.
    """

    build_object: Callable[[MemberShape, list[object]], object]
    build_many: Callable[[list[object]], object]
    missing: object = MISSING
    unavailable: object = UNAVAILABLE


MAPPING_OUTPUT: Final = DecodeOutput(_mapping_object, list)
"""Each object a ``dict`` of the members it holds, each Many a ``list``."""


_LOCATED_JSON_NULL: Final = StructuredDocument(None)


def locate_raw_entity_member(document: object, member: str) -> RawLocatedMemberInput:
    """Locate one direct member of an Entity document's object root:
    :data:`MISSING` for a missing key or a root that is no object, and a key
    holding JSON null as that null's Document Read, which classification reads
    as no value yet reports apart from a missing key."""
    if not _is_document_object(document):
        return MISSING
    value = document.get(member, MISSING)
    return _LOCATED_JSON_NULL if value is None else cast("RawLocatedMemberInput", value)


def located_occurrence(located: object) -> StructuredDocument | None:
    """The Document Read an occurrence :func:`locate_raw_entity_member`
    ``located`` is classified from as though stored in a Column of its own: no
    document where the member is missing or its whole document (``None``) has
    no value, the present document otherwise, whose contents are not examined
    here."""
    if located is None or isinstance(located, Missing):
        return None
    if isinstance(located, StructuredDocument):
        return located
    return StructuredDocument(cast("DocumentValue", located))


_LEAF: Final = 0
_ONE: Final = 1
_MANY: Final = 2
_SCALAR_MANY: Final = 3


def _member_kind(member: MemberDefinition) -> int:
    many = member.multiplicity is Multiplicity.MANY
    if isinstance(member, ScalarDefinition):
        return _SCALAR_MANY if many else _LEAF
    return _MANY if many else _ONE


class MemberDecodePlan:
    """One member's stored-shape classification, compiled once for its
    definition, an output construction, and the path its findings are located at.

    The plan is this module's one read-side traversal. An occurrence's shape
    plan fixes each member's kind and recurses through the plans of its nested
    occurrences, and is compiled once, so classifying a conforming document
    resolves nothing and wraps nothing. A finding is built only where stored
    data contradicts the shape, at the path of the nested occurrence, ``Many``
    element, or scalar collection it was found in: the traversal extends that
    path on entering each, so no finding is relocated afterwards.

    A ``One`` occurrence classifies as no value — a missing key and a JSON null
    alike — a present object, or ``one-wrong-kind``; a ``Many`` as empty, a
    present array of objects, or ``many-wrong-kind``, which also refuses any
    non-object element; a single scalar as no value, its decoded value, or
    ``leaf-undecodable``.
    A scalar collection is the empty collection when absent or null, and is
    otherwise unavailable unless it is an array every element of which decodes.
    """

    __slots__ = ("_kind", "_member", "_output", "_path", "_shape_plan")

    def __init__(
        self,
        member: MemberDefinition,
        output: DecodeOutput = MAPPING_OUTPUT,
        *,
        path: tuple[DocumentPathSegment, ...] = (),
    ) -> None:
        self._member: Any = member
        self._kind = _member_kind(member)
        self._output = output
        self._shape_plan: _ShapeDecodePlan | None = None
        self._path = path

    def value(self, stored: StoredMember) -> tuple[object, tuple[DocumentFinding, ...]]:
        """``stored``'s value and the findings classifying it: ``None`` for a
        member that is absent, null, or a ``One`` stored as something other
        than an object, and :data:`UNAVAILABLE` for a scalar that does not
        decode."""
        findings: list[DocumentFinding] = []
        presence = self._presence(stored, findings, None)
        value = None if presence is MISSING or presence is NULL else presence
        return value, tuple(findings) if findings else ()

    def retained_value(
        self, stored: StoredMember
    ) -> tuple[object, tuple[DocumentFinding, ...], object | None]:
        """:meth:`value` and, where some object of the stored occurrence holds a
        key its shape does not declare, the stored document itself, which a
        temporal successor carries rather than re-encoding the value; ``None``
        otherwise. The keys are found by the one classifying traversal."""
        findings: list[DocumentFinding] = []
        undeclared: list[None] = []
        presence = self._presence(stored, findings, undeclared)
        value = None if presence is MISSING or presence is NULL else presence
        retained = _raw_member(stored) if undeclared else None
        return value, tuple(findings) if findings else (), retained

    def undeclared_document(self, stored: StoredMember) -> object | None:
        """The stored occurrence document where some object of it holds a key
        its shape does not declare, read without classifying it; ``None``
        otherwise, and for anything but an occurrence."""
        raw: Any = _raw_member(stored)
        kind = self._kind
        if kind == _ONE:
            held = _is_document_object(raw) and self._compiled_shape_plan().holds_undeclared(raw)
        elif kind == _MANY:
            held = self._compiled_shape_plan().any_holds_undeclared(raw)
        else:
            held = False
        return raw if held else None

    def classified(self, stored: StoredMember) -> DecodedMember:
        """``stored``'s presence and the findings classifying it."""
        findings: list[DocumentFinding] = []
        presence = self._presence(stored, findings, None)
        found = tuple(findings) if findings else ()
        if presence is MISSING or presence is NULL or presence is UNAVAILABLE:
            return DecodedMember(cast("Missing | ExplicitNull | Unavailable", presence), found)
        return DecodedMember(Present(presence), found)

    def _presence(
        self,
        stored: StoredMember,
        findings: list[DocumentFinding],
        undeclared: list[None] | None,
    ) -> object:
        """The member's presence — :data:`MISSING`, :data:`NULL`,
        :data:`UNAVAILABLE`, or its present value unwrapped — with an entry
        added to ``undeclared``, where given, for each object holding a key its
        shape does not declare."""
        raw: Any = _raw_member(stored)
        kind = self._kind
        path = self._path
        if kind == _MANY:
            return self._compiled_shape_plan().many_value(raw, path, findings, undeclared)
        if kind == _SCALAR_MANY:
            value, found = _interpreted_scalar_many(self._member, raw, path)
            findings.extend(found)
            return value
        if raw is MISSING or raw is None:
            if not self._member.nullable:
                findings.append(_required_member_finding(raw, path))
            return MISSING if raw is MISSING else NULL
        if kind == _ONE:
            if _is_document_object(raw):
                return self._compiled_shape_plan().single_value(raw, path, findings, undeclared)
            findings.append(DocumentFinding("one-wrong-kind", path, raw))
            return MISSING
        try:
            return decode_canonical_wire(self._member.type, raw)
        except UsageError:
            findings.append(DocumentFinding("leaf-undecodable", path, raw))
            return UNAVAILABLE

    def _compiled_shape_plan(self) -> _ShapeDecodePlan:
        """The occurrence's shape plan, compiled on first request: a read binds
        a plan for every occurrence it may classify, and compiling each tree
        then would retain it for every compiled read, decoded or not."""
        plan = self._shape_plan
        if plan is None:
            plan = self._shape_plan = _ShapeDecodePlan(self._member.shape, self._output)
        return plan


def entity_member_plan(
    shape: MemberShape, member_name: str, output: DecodeOutput = MAPPING_OUTPUT
) -> MemberDecodePlan:
    """The plan classifying the direct member ``member_name`` of an Entity
    document of ``shape``, its findings located under that name.

    A name the shape does not declare is a caller error rather than an absence.
    """
    member = shape.member(member_name)
    if member is None:
        raise KeyError(f"{member_name!r} names no member of the shape")
    return MemberDecodePlan(member, output, path=(member_name,))


class _ShapeDecodePlan:
    """One occurrence shape's members, walked over each stored object of it.

    The plan reads each member's name, type, and nullability from the shape's
    own definitions and adds one kind byte per member and the plans of its
    nested occurrences in member order, so what it retains beside the shape
    grows with the occurrences it nests rather than with its width.
    """

    __slots__ = (
        "_build_many",
        "_build_object",
        "_kinds",
        "_members",
        "_missing",
        "_names",
        "_nested",
        "_occurrences",
        "_unavailable",
        "_width",
        "shape",
    )

    def __init__(self, shape: MemberShape, output: DecodeOutput) -> None:
        self.shape = shape
        self._members: tuple[Any, ...] = shape.members
        self._width = len(shape.members)
        self._kinds = bytes(_member_kind(member) for member in shape.members)
        self._nested = tuple(
            _ShapeDecodePlan(member.shape, output)
            for member in shape.members
            if isinstance(member, OccurrenceDefinition)
        )
        self._names = frozenset(member.name for member in shape.members)
        self._occurrences = tuple(
            (member.name, member.multiplicity is Multiplicity.MANY, plan)
            for member, plan in zip(
                (member for member in shape.members if isinstance(member, OccurrenceDefinition)),
                self._nested,
                strict=True,
            )
        )
        self._build_object = output.build_object
        self._build_many = output.build_many
        self._missing = output.missing
        self._unavailable = output.unavailable

    # One loop per stored object is the whole traversal: a call per member would
    # be paid by every member of every decoded object. Members and stored values
    # are typed ``Any`` so it calls no ``cast`` per member either.
    def single_value(  # noqa: C901
        self,
        document: Mapping[str, Any],
        path: tuple[DocumentPathSegment, ...],
        findings: list[DocumentFinding],
        undeclared: list[None] | None,
    ) -> object:
        """One stored object's value, each declared member classified in shape
        order and each finding appended at its path below ``path``.

        Counting the declared members the object lacks is what finds an
        undeclared key without a second walk: the object holds one exactly
        where it has more keys than the declared members it holds."""
        missing = self._missing
        nested = self._nested
        occurrence = 0
        lacking = 0
        values: list[object] = []
        append = values.append
        for member, kind in zip(self._members, self._kinds, strict=True):
            name = member.name
            raw = document.get(name, MISSING)
            if kind == _LEAF:
                if raw is MISSING or raw is None:
                    if raw is MISSING:
                        lacking += 1
                    if not member.nullable:
                        findings.append(_required_member_finding(raw, (*path, name)))
                    append(missing)
                    continue
                try:
                    append(decode_canonical_wire(member.type, raw))
                except UsageError:
                    findings.append(DocumentFinding("leaf-undecodable", (*path, name), raw))
                    append(self._unavailable)
            elif kind == _ONE:
                plan = nested[occurrence]
                occurrence += 1
                if raw is MISSING or raw is None:
                    if raw is MISSING:
                        lacking += 1
                    if member.nullable:
                        append(missing)
                        continue
                    findings.append(_required_member_finding(raw, (*path, name)))
                    append(None)
                    continue
                if _is_document_object(raw):
                    append(plan.single_value(raw, (*path, name), findings, undeclared))
                else:
                    findings.append(DocumentFinding("one-wrong-kind", (*path, name), raw))
                    append(None)
            elif kind == _MANY:
                if raw is MISSING:
                    lacking += 1
                append(nested[occurrence].many_value(raw, (*path, name), findings, undeclared))
                occurrence += 1
            else:
                if raw is MISSING:
                    lacking += 1
                value, found = _interpreted_scalar_many(member, raw, (*path, name))
                if found:
                    findings.extend(found)
                    value = self._unavailable
                append(value)
        if undeclared is not None and len(document) + lacking != self._width:
            undeclared.append(None)
        return self._build_object(self.shape, values)

    def holds_undeclared(self, document: Mapping[str, Any]) -> bool:
        """Whether the stored object, or an object nested in it, holds a key
        its shape does not declare."""
        if not document.keys() <= self._names:
            return True
        for name, many, plan in self._occurrences:
            raw = document.get(name)
            if many:
                if plan.any_holds_undeclared(raw):
                    return True
            elif _is_document_object(raw) and plan.holds_undeclared(raw):
                return True
        return False

    def any_holds_undeclared(self, raw: object) -> bool:
        """Whether an object element of the stored array ``raw`` holds a key its
        shape does not declare."""
        return _is_document_array(raw) and any(
            _is_document_object(element) and self.holds_undeclared(element) for element in raw
        )

    def many_value(
        self,
        raw: object,
        path: tuple[DocumentPathSegment, ...],
        findings: list[DocumentFinding],
        undeclared: list[None] | None,
    ) -> object:
        """A Many's value: its stored objects built in stored order, or no
        element where it is absent, null, or anything but an array of objects."""
        if raw is MISSING or raw is None:
            return self._build_many([])
        carrier = type(raw)
        if carrier is list or carrier is tuple:
            documents = cast("Sequence[object]", raw)
            for document in documents:
                if type(document) is not dict and type(document) is not FrozenMap:
                    break
            else:
                objects = cast("Sequence[Mapping[str, object]]", documents)
                return self._build_many(
                    [
                        self.single_value(document, (*path, index), findings, undeclared)
                        for index, document in enumerate(objects)
                    ]
                )
        findings.append(DocumentFinding("many-wrong-kind", path, raw))
        return self._build_many([])


def _raw_member(stored: object) -> object:
    """The stored value a member's classification reads: :data:`MISSING` for
    no document and a missing key alike, ``None`` for a JSON null Document
    Read."""
    if isinstance(stored, StructuredDocument):
        return stored.document
    if stored is None or stored is MISSING:
        return MISSING
    return stored


def _required_member_finding(raw: object, path: tuple[DocumentPathSegment, ...]) -> DocumentFinding:
    """The finding a required member earns for being absent or null."""
    if raw is MISSING:
        return DocumentFinding("required-member-absent", path, raw)
    return DocumentFinding("required-member-null", path, raw)


def _interpreted_scalar_many(
    member: ScalarDefinition, raw: object, path: tuple[DocumentPathSegment, ...]
) -> tuple[object, tuple[DocumentFinding, ...]]:
    """The one interpretation of a reachable stored scalar collection.

    An absent carrier and JSON null are the empty collection. Any other
    non-array carrier, and any element that is not the canonical encoding of the
    declared element type, leaves the whole collection unavailable: every
    failing element is reported in element order, and no shortened collection is
    ever answered.
    """
    if raw is None or raw is MISSING:
        return (), ()
    if not _is_document_array(raw):
        return UNAVAILABLE, (DocumentFinding("leaf-undecodable", path, raw),)
    element_type = member.type
    values: list[object] = []
    findings: list[DocumentFinding] | None = None
    for index, element in enumerate(raw):
        try:
            values.append(decode_canonical_wire(element_type, cast("WireValue", element)))
        except UsageError:
            if findings is None:
                findings = []
            findings.append(DocumentFinding("leaf-undecodable", (*path, index), element))
    if findings is not None:
        return UNAVAILABLE, tuple(findings)
    return tuple(values), ()


@dataclass(frozen=True, slots=True)
class SetScalar:
    """Write one scalar member's path and leave every other key untouched.

    ``value`` is the member's managed presence: a single scalar's
    ``NeutralValue``, or a scalar collection's whole ordered tuple. Writing a
    :class:`~parallax.core.internal.document_codec.Present` stores that value's encoding,
    while :data:`~parallax.core.internal.document_codec.NULL` and
    :data:`~parallax.core.internal.document_codec.MISSING` both remove the key — a
    collection, which is always stored, takes the empty array instead. The encoding is
    this module's to spell, which is why :func:`prepare_patches` resolves the path
    against a shape rather than taking an already-spelled document value.
    """

    path: tuple[str, ...]
    value: Presence


@dataclass(frozen=True, slots=True)
class SetValueObject:
    """Replace the Value Object occurrence at ``path`` with ``document``, whole.

    ``document`` is that occurrence's complete stored document — the object a ``one``
    holds, the ordered array a ``many`` holds — or ``None``, which removes a ``one``'s
    key and stores a ``many`` empty.
    Nothing inside the replaced subtree survives: an omitted declared member is absent
    afterwards and an undeclared key is gone. Cardinality selects no case here, because
    an author who states an occurrence has stated a complete value either way.
    """

    path: tuple[str, ...]
    document: object


type DocumentPatch = SetScalar | SetValueObject
"""The closed patch algebra, named by member kind rather than multiplicity, and
the pairing is exclusive both ways: an occurrence is replaced through
:class:`SetValueObject` and never written through :class:`SetScalar`, and a
scalar leaf of either multiplicity is written through :class:`SetScalar` and
never through :class:`SetValueObject`. Either mismatch is refused rather than
applied, because applying one produces a document whose own shape would read it
back as invalid stored data."""


def encode_managed_document(
    shape: MemberShape, cells: Sequence[object], absent: object
) -> FrozenMap[str, object]:
    """Encode one managed occurrence's positional cells directly into
    recursively immutable storage.

    ``cells`` aligns with ``shape``'s members, ``absent`` marking an omitted
    one, and every nested occurrence keeps the same positional form. A member
    with no value, omitted or ``None``, stores no key, except a ``many``, which
    stores the empty array. Every value was already admitted under its declared
    type, so nothing here judges one again.
    """
    document: dict[str, object] = {}
    for member, value in zip(shape.members, cells, strict=True):
        if value is absent:
            if member.multiplicity is Multiplicity.MANY:
                document[member.name] = ()
            continue
        if value is None:
            if _is_many(member):
                document[member.name] = ()
        elif isinstance(member, ScalarDefinition):
            document[member.name] = (
                encode_managed_scalar_many(member.type, cast("Iterable[ManagedValue]", value))
                if member.multiplicity is Multiplicity.MANY
                else encode_managed_leaf(member.type, value)
            )
        elif member.multiplicity is Multiplicity.MANY:
            document[member.name] = encode_managed_many(
                member.shape, cast("Sequence[Sequence[object]]", value), absent
            )
        else:
            document[member.name] = encode_managed_document(
                member.shape, cast("Sequence[object]", value), absent
            )
    return adopt_frozen_map(document)


def encode_managed_many(
    shape: MemberShape, elements: Sequence[Sequence[object]], absent: object
) -> tuple[FrozenMap[str, object], ...]:
    """Encode managed Many elements once, preserving their semantic order."""
    return tuple(encode_managed_document(shape, element, absent) for element in elements)


def comparison_text(neutral_type: NeutralType, value: object) -> str:
    """The exact characters a dialect's text extraction returns for ``value``'s
    encoding — the literal SQL binds where the member's declared type compares as
    extracted text rather than through a cast (`m-dialect`, `m-sql`).

    Defined for exactly the six text-compared types — ``string``, ``bytes``, ``date``,
    ``time``, ``timestamp``, and ``uuid`` — and for each it is that string's own
    characters, unquoted and unescaped, so a consumer binds ``0a1b`` rather than the
    JSON text ``"0a1b"`` that carries it. The domain is fixed by how a type
    **compares**, not by its document form: ``numeric(p, s)``'s document form is a JSON
    string too and is deliberately not here, because it casts.
    """
    if not is_text_compared(neutral_type):
        raise ValueError(
            f"{neutral_type!r} has no comparison text: it is compared inside the engine's "
            "own type system through a dialect cast, which binds the managed value"
        )
    return cast("str", encode_leaf(neutral_type, value))


def encode_candidate(
    leaves: Iterable[tuple[tuple[str, ...], NeutralType, object]],
) -> DocumentValue:
    """The containment probe carrying exactly ``leaves``, each a path, the
    declared type of the scalar it reaches, and the value constrained there:
    each value's leaf encoding at its path, nesting through objects, or the
    one leaf itself where its path is empty. Every path occurs once."""
    probe: dict[str, DocumentValue] = {}
    for path, neutral_type, value in leaves:
        encoded = cast("DocumentValue", encode_leaf(neutral_type, value))
        if not path:
            return encoded
        *steps, last = path
        node = probe
        for step in steps:
            node = cast("dict[str, DocumentValue]", node.setdefault(step, {}))
        node[last] = encoded
    return probe


@dataclass(frozen=True, slots=True)
class PreparedPatch:
    """One patch resolved against its shape and encoded, ready to apply anywhere.

    ``value`` is the recursively immutable encoded content the path receives: a
    single scalar's spelling, an occurrence's complete document, or a scalar
    collection's encoded array. ``removes`` marks a patch that deletes the key
    instead, the stored form of no value. ``nullable`` marks a patch at a member
    that may hold no value, whose key a merging statement removes before merging
    (:func:`removable_members`).
    """

    path: tuple[str, ...]
    value: object
    removes: bool = False
    nullable: bool = False


def prepare_patches(
    shape: MemberShape, patches: Sequence[DocumentPatch]
) -> tuple[PreparedPatch, ...]:
    """``patches`` resolved against ``shape`` and encoded once, in order.

    The preparation is independent of any predecessor document, so one prepared
    sequence applies to every document of that shape
    (:func:`apply_prepared_patches`) and supplies the same encoded values to a
    merging statement (:func:`assigned_members`). A path the shape does not
    declare is refused, and so is a patch whose kind contradicts the member it
    names — a :class:`SetScalar` at an occurrence, whatever presence it carries,
    or a :class:`SetValueObject` at a leaf. What a patch *carries* stays the
    caller's: removing a required member's key or assigning an occurrence a
    document of some other shape both produce a document this same shape then
    reads back as invalid stored data, and nothing here refuses them.
    """
    return _prepared_patches(
        shape, patches, _validated_leaf, encode_scalar_many, retain_document_value
    )


def prepare_managed_patches(
    shape: MemberShape, patches: Sequence[DocumentPatch]
) -> tuple[PreparedPatch, ...]:
    """:func:`prepare_patches` for patches whose every value was already
    admitted under its declared type, which nothing here judges again, and
    whose every occurrence document is already encoded and owned."""
    return _prepared_patches(
        shape,
        patches,
        encode_managed_leaf,
        cast("_ManyEncoder", encode_managed_scalar_many),
        _owned,
    )


def _validated_leaf(neutral_type: NeutralType, value: object) -> object:
    return retain_document_value(encode_leaf(neutral_type, value))


def _owned(document: object) -> object:
    return document


type _ManyEncoder = Callable[[NeutralType, Iterable[object]], tuple[object, ...]]


def _prepared_patches(
    shape: MemberShape,
    patches: Sequence[DocumentPatch],
    leaf: Callable[[NeutralType, object], object],
    many: _ManyEncoder,
    document: Callable[[object], object],
) -> tuple[PreparedPatch, ...]:
    if not patches:
        raise ValueError("a patch sequence is nonempty")
    prepared: list[PreparedPatch] = []
    for patch in patches:
        member = resolve(shape, patch.path)
        dotted = ".".join(patch.path)
        if isinstance(patch, SetValueObject):
            if not isinstance(member, OccurrenceDefinition):
                raise ValueError(f"{dotted!r} names a leaf; use SetScalar")
            if _is_many(member):
                stored = () if patch.document is None else document(patch.document)
                prepared.append(PreparedPatch(patch.path, stored))
            elif patch.document is None:
                prepared.append(PreparedPatch(patch.path, None, removes=True, nullable=True))
            else:
                prepared.append(
                    PreparedPatch(patch.path, document(patch.document), nullable=member.nullable)
                )
            continue
        if not isinstance(member, ScalarDefinition):
            raise ValueError(f"{dotted!r} names an occurrence; use SetValueObject")
        presence = patch.value
        if member.multiplicity is Multiplicity.MANY:
            elements = (
                ()
                if not isinstance(presence, Present) or presence.value is None
                else cast("Iterable[object]", presence.value)
            )
            prepared.append(PreparedPatch(patch.path, many(member.type, elements)))
        elif not isinstance(presence, Present) or presence.value is None:
            prepared.append(PreparedPatch(patch.path, None, removes=True, nullable=True))
        else:
            encoded = leaf(member.type, presence.value)
            prepared.append(PreparedPatch(patch.path, encoded, nullable=member.nullable))
    return tuple(prepared)


def apply_prepared_patches(
    document: object, prepared: Sequence[PreparedPatch]
) -> FrozenMap[str, object]:
    """``prepared`` applied to ``document`` in order, left to right, each over the
    result of the last.

    Every key a patch is not told to change survives, unknown keys included. That is
    the whole point of patching rather than re-encoding: an application that rebuilt a
    document from the members it knows would silently drop the rest. The unit a patch
    does change is the position it names: an occurrence patch replaces its subtree
    whole, so the keys inside one it names do NOT survive, at any depth and whatever
    the occurrence's cardinality.

    The result is recursively immutable and holds each prepared value itself, so
    every document a sequence is applied to shares its encoded content. Mutable
    inputs are retained before sharing, while already-owned subtrees may be
    reused.
    """
    if not prepared:
        raise ValueError("a patch sequence is nonempty")
    if type(document) is FrozenMap:
        current = dict(cast("FrozenMap[str, object]", document).items())
    else:
        current = {
            key: retain_document_value(nested)
            for key, nested in cast("Mapping[str, object]", document).items()
        }
    for patch in prepared:
        target = current
        for name in patch.path[:-1]:
            child = target.get(name)
            if isinstance(child, dict):
                target = cast("dict[str, object]", child)
                continue
            replacement = (
                dict(cast("FrozenMap[str, object]", child).items())
                if type(child) is FrozenMap
                else {}
            )
            target[name] = replacement
            target = replacement
        if patch.removes:
            target.pop(patch.path[-1], None)
        else:
            target[patch.path[-1]] = patch.value
    return cast("FrozenMap[str, object]", _adopt_document_builder(current))


def assigned_members(prepared: Sequence[PreparedPatch]) -> dict[str, object]:
    """The top-level members ``prepared`` assigns a value, each mapped to its
    encoded value, in patch order.

    Over an object root, removing the keys :func:`removable_members` names and
    then merging this mapping's keys is :func:`apply_prepared_patches`. The
    mapping is fresh on every call and shares each encoded value. A patch that
    names a nested path has no merged form, so it is refused.
    """
    members: dict[str, object] = {}
    for patch in prepared:
        if len(patch.path) != 1:
            raise ValueError("assigned members are top-level")
        if not patch.removes:
            members[patch.path[0]] = patch.value
    return members


def removable_members(prepared: Sequence[PreparedPatch]) -> tuple[str, ...]:
    """The top-level members ``prepared`` assigns that may hold no value, in
    patch order: the keys a merging statement removes before it merges
    :func:`assigned_members`, whether or not this assignment gives each a
    value, so every row assigning the same members removes the same keys."""
    return tuple(patch.path[0] for patch in prepared if patch.nullable)


def persisted_document_equal(
    left: object, right: object, shape: MemberShape | OccurrenceDefinition | None = None
) -> bool:
    """Whether two stored documents hold the same persisted content.

    Under ``shape`` — the object shape of a shared Structured Column, or the
    occurrence a Column of its own stores — a declared member compares by
    value: a missing key and a JSON null are one value, and so are a missing
    ``many``, a null one and ``[]``. Every key no shape declares participates
    as stored, at every depth, and so does every member of a document with no
    shape. Object-member order does not matter and array order does. JSON kinds
    stay distinct — ``true`` is not ``1`` — and numbers compare by the exact
    meaning ``m-wire`` stores them with, so ``1`` equals ``1.0`` while a
    retained ``0.10000000000000001`` is not ``0.1``. Nothing is decoded or
    serialized.
    """
    if shape is None:
        return _stored_equal(left, right)
    if isinstance(shape, OccurrenceDefinition):
        return _occurrence_equal(shape, left, right)
    return _object_equal(shape, left, right)


def _object_equal(shape: MemberShape, left: object, right: object) -> bool:
    if not (_is_document_object(left) and _is_document_object(right)):
        return _stored_equal(left, right)
    for member in shape.members:
        if not _member_equal(member, left.get(member.name), right.get(member.name)):
            return False
    undeclared = 0
    for name, value in left.items():
        if shape.member(name) is not None:
            continue
        undeclared += 1
        other = right.get(name, _MISSING_MEMBER)
        if other is _MISSING_MEMBER or not _stored_equal(value, other):
            return False
    return undeclared == sum(1 for name in right if shape.member(name) is None)


def _member_equal(member: MemberDefinition, left: object, right: object) -> bool:
    if isinstance(member, OccurrenceDefinition):
        return _occurrence_equal(member, left, right)
    if member.multiplicity is Multiplicity.MANY:
        return _stored_equal(() if left is None else left, () if right is None else right)
    if left is None or right is None:
        return left is right
    return _stored_equal(left, right)


def _occurrence_equal(member: OccurrenceDefinition, left: object, right: object) -> bool:
    if member.multiplicity is not Multiplicity.MANY:
        if left is None or right is None:
            return left is right
        return _object_equal(member.shape, left, right)
    left = () if left is None else left
    right = () if right is None else right
    if not (_is_document_array(left) and _is_document_array(right)):
        return _stored_equal(left, right)
    return len(left) == len(right) and all(
        _object_equal(member.shape, one, other) for one, other in zip(left, right, strict=True)
    )


# Strings and object members are compared inline in the per-node loop; a helper
# per node would add a call to every one.
def _stored_equal(left: object, right: object) -> bool:  # noqa: C901
    """Whether two stored documents hold the same content, every key as stored."""
    pending: list[tuple[object, object]] = [(left, right)]
    pop = pending.pop
    queue = pending.append
    while pending:
        first, second = pop()
        if first is second:
            continue
        kind = type(first)
        if kind is str:
            if not isinstance(second, str) or first != second:
                return False
        elif kind is FrozenMap or kind is dict:
            other_kind = type(second)
            if other_kind is not FrozenMap and other_kind is not dict:
                return False
            members = (
                frozen_map_json_backing(cast("FrozenMap[str, object]", first))
                if kind is FrozenMap
                else cast("dict[str, object]", first)
            )
            others = (
                frozen_map_json_backing(cast("FrozenMap[str, object]", second))
                if other_kind is FrozenMap
                else cast("dict[str, object]", second)
            )
            if len(members) != len(others):
                return False
            for name, value in members.items():
                other = others.get(name, _MISSING_MEMBER)
                if value is other:
                    continue
                if other is _MISSING_MEMBER:
                    return False
                if type(value) is str:
                    if not isinstance(other, str) or value != other:
                        return False
                else:
                    queue((value, other))
        elif not _alike(first, second, pending):
            return False
    return True


_MISSING_MEMBER: Final = object()
"""What :func:`_stored_equal` reads for a key one object lacks."""


def _alike(first: object, second: object, pending: list[tuple[object, object]]) -> bool:
    """Whether ``first``, which is neither a string nor an object, and
    ``second`` may still be equal, queuing the item pairs that decide it."""
    kind = _json_kind(first)
    if kind != _json_kind(second):
        return False
    if kind == "array":
        first_items = cast("Sequence[object]", first)
        second_items = cast("Sequence[object]", second)
        if len(first_items) != len(second_items):
            return False
        pending.extend(zip(first_items, second_items, strict=True))
        return True
    if kind == "number":
        return same_json_number(cast("int | float", first), cast("int | float", second))
    return first == second


def _json_kind(value: object) -> str:
    if value is None:
        return "null"
    if isinstance(value, bool):
        return "boolean"
    if isinstance(value, int | float):
        return "number"
    if isinstance(value, str):
        return "string"
    if type(value) in (dict, FrozenMap):
        return "object"
    if type(value) in (list, tuple):
        return "array"
    raise TypeError(f"{type(value).__name__} is not a stored document value")


def reduce_declared_members(shape: MemberShape, document: object) -> object:
    """Reduce stored content to one codec-owned view of the shape's declared members.

    A ``one`` is reduced recursively, a ``many`` element-wise in stored order, and
    absent or JSON-null members reduce to ``None`` — the empty collection for a
    ``many``. Undeclared keys never contribute.
    """
    if document is None:
        return None
    if not isinstance(document, Mapping):
        raise LeafEncodingError(f"expected object, got {type(document).__name__}")
    source = cast("Mapping[str, object]", document)
    reduced: dict[str, object] = {}
    for member in shape.members:
        try:
            reduced[member.name] = _reduced_member(member, source.get(member.name))
        except LeafEncodingError as exc:
            raise exc.under(member.name) from exc
    return reduced


def _reduced_member(member: ScalarDefinition | OccurrenceDefinition, raw: object) -> object:
    """``raw`` reduced as ``member`` declares it, failing relative to the member."""
    if isinstance(member, ScalarDefinition) and member.multiplicity is not Multiplicity.MANY:
        return None if raw is None else decode_leaf(member.type, raw)
    if member.multiplicity is not Multiplicity.MANY:
        return reduce_declared_members(cast("OccurrenceDefinition", member).shape, raw)
    if raw is None:
        values: Sequence[object] = ()
    elif isinstance(raw, (list, tuple)):
        values = cast("Sequence[object]", raw)
    else:
        raise LeafEncodingError(f"expected array, got {type(raw).__name__}")
    if isinstance(member, ScalarDefinition):
        return [decode_leaf(member.type, value) for value in values]
    return [reduce_declared_members(member.shape, value) for value in values]


def _is_many(member: ScalarDefinition | OccurrenceDefinition) -> bool:
    return member.multiplicity is Multiplicity.MANY
