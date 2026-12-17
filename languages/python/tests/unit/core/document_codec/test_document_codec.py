"""The portable document encoding, decoding, and patching contract.

The corpus witnesses the codec's decisions where a database can observe them —
the comparison split and the leaf spellings a predicate binds. What stays here is
what no case can reach: the encode/decode inverse over every value space, the
float shortest-round-trip rule with its even-digit tie-break, the presence
table's states, patching's unknown-key preservation, and the refusals that
keep a consumer from spelling a leaf of its own.
"""

from __future__ import annotations

import datetime as dt
import decimal
import sys
import uuid
from collections.abc import Iterable, Sequence
from typing import Any, cast

import pytest

from parallax.core.internal.base import (
    BOOLEAN,
    BYTES,
    DATE,
    FLOAT32,
    FLOAT64,
    INT32,
    INT64,
    JSON,
    STRING,
    TIME,
    TIMESTAMP,
    UUID,
    DocumentValue,
    FrozenMap,
    NeutralType,
    Numeric,
    StructuredDocument,
    UsageError,
)
from parallax.core.internal.document_codec import (
    MISSING,
    NULL,
    UNAVAILABLE,
    DecodedMember,
    DecodeOutput,
    DocumentFinding,
    DocumentPatch,
    MemberDecodePlan,
    MemberShape,
    OccurrenceCarrier,
    OccurrenceDefinition,
    Present,
    ScalarDefinition,
    SetScalar,
    SetValueObject,
    apply_prepared_patches,
    assigned_members,
    comparison_text,
    encode_candidate,
    encode_leaf,
    encode_occurrence,
    entity_member_plan,
    is_text_compared,
    locate_raw_entity_member,
    occurrence_shape,
    persisted_document_equal,
    prepare_patches,
    reduce_declared_members,
    removable_members,
)
from parallax.core.internal.document_codec._document import encode_managed_many
from parallax.core.internal.document_codec._leaf import LeafEncodingError
from parallax.core.internal.entity import Attr, DomainModel, Entity, ValueObject, attr
from parallax.core.internal.metamodel import (
    Multiplicity,
    NestedValueObjectOccurrenceDeclaration,
    ValueObjectAttributeDeclaration,
    ValueObjectShapeDeclaration,
    ValueObjectShapeKey,
)
from parallax.core.internal.wire import WireValue, decode_wire, loads
from tests._support.managed_documents import OMITTED, encoded_document

_INSTANT = dt.datetime(2026, 1, 15, 9, 30, tzinfo=dt.UTC)
_TOKEN = uuid.UUID("123e4567-e89b-12d3-a456-426614174000")

# One value per row of the encoding table, paired with the document spelling the
# table admits — the whole table in one place, so a row that loses its spelling
# fails here rather than in whichever consumer happens to store it first.
_TABLE: list[tuple[NeutralType, object, object]] = [
    (BOOLEAN, True, True),
    (INT32, -7, -7),
    (INT64, 2**40, 2**40),
    (FLOAT32, 1.5, 1.5),
    (FLOAT64, 2.25, 2.25),
    (STRING, "alpha", "alpha"),
    (Numeric(12, 2), decimal.Decimal("1.5"), "1.50"),
    (BYTES, b"\x0a\x1b", "0a1b"),
    (DATE, dt.date(2026, 1, 15), "2026-01-15"),
    (TIME, dt.time(9, 30), "09:30:00"),
    (TIMESTAMP, _INSTANT, "2026-01-15T09:30:00.000000Z"),
    (UUID, _TOKEN, "123e4567-e89b-12d3-a456-426614174000"),
    (JSON, {"free": [1, None]}, {"free": [1, None]}),
]

type _Reading = tuple[object, tuple[DocumentFinding, ...]]


def _read_member(shape: MemberShape, document: object, name: str) -> _Reading:
    """What a read answers for one direct member of a stored document, and its findings."""
    located = locate_raw_entity_member(document, name)
    return entity_member_plan(shape, name).value(located)


def _read_leaf(neutral_type: NeutralType, stored: object) -> _Reading:
    return _read_member(_one_leaf(neutral_type), {"leaf": stored}, "leaf")


def _undecodable(reading: _Reading) -> bool:
    value, findings = reading
    return value is UNAVAILABLE and [finding.code for finding in findings] == ["leaf-undecodable"]


def _decoded(shape: MemberShape, document: object) -> DecodedMember:
    """A whole stored document classified and reduced against ``shape``."""
    return MemberDecodePlan(OccurrenceDefinition("", Multiplicity.ONE, False, shape)).classified(
        StructuredDocument(cast("DocumentValue", document))
    )


@pytest.mark.parametrize(
    ("neutral_type", "value", "document"), _TABLE, ids=[str(row[0]) for row in _TABLE]
)
def test_every_neutral_type_has_exactly_one_document_spelling(
    neutral_type: NeutralType, value: object, document: object
) -> None:
    assert encode_leaf(neutral_type, value) == document


@pytest.mark.parametrize(
    ("neutral_type", "value", "document"), _TABLE, ids=[str(row[0]) for row in _TABLE]
)
def test_decoding_an_encoding_yields_an_equal_value(
    neutral_type: NeutralType, value: object, document: object
) -> None:
    assert _read_leaf(neutral_type, document) == (value, ())


def test_a_value_outside_its_declared_space_has_no_spelling() -> None:
    # Refused rather than encoded: the table is total over the type algebra but says
    # nothing about a value outside a declared value space, and inventing a spelling
    # for one is what leaves two writers disagreeing.
    #
    # The `timestamp` row is the one where a carrier of the right Python type is
    # still outside the space: an aware `datetime` at the representational edge
    # names an instant this table's four-digit-year UTC spelling cannot write, so
    # it is refused HERE rather than overflowing inside the conversion.
    with pytest.raises(LeafEncodingError):
        encode_leaf(DATE, "2026-01-15")
    with pytest.raises(LeafEncodingError):
        encode_leaf(Numeric(4, 2), decimal.Decimal("1.005"))
    with pytest.raises(LeafEncodingError):
        encode_leaf(TIMESTAMP, dt.datetime.min.replace(tzinfo=dt.timezone(dt.timedelta(hours=14))))


def test_an_exact_decimal_pads_to_its_declared_scale_and_signs_only_below_zero() -> None:
    assert encode_leaf(Numeric(12, 2), decimal.Decimal("-0.5")) == "-0.50"
    assert encode_leaf(Numeric(12, 2), decimal.Decimal("-0.00")) == "0.00"
    assert encode_leaf(Numeric(12, 0), decimal.Decimal("7")) == "7"
    assert encode_leaf(Numeric(12, 2), decimal.Decimal("0.05")) == "0.05"
    # Exactness beyond any rounding context's default precision: 38 significant
    # digits, rescaled by construction rather than by `quantize`.
    wide = decimal.Decimal("0.12345678901234567890123456789012345678")
    assert encode_leaf(Numeric(38, 38), wide) == "0.12345678901234567890123456789012345678"


def test_a_float_encodes_as_the_shortest_number_that_decodes_back_to_it() -> None:
    assert encode_leaf(FLOAT64, 0.1) == 0.1
    assert encode_leaf(FLOAT64, 20.0) == 20.0
    assert encode_leaf(FLOAT64, 1e300) == 1e300


def test_equally_short_and_equally_near_floats_break_the_tie_to_an_even_last_digit() -> None:
    # Both witnesses the contract states. Binary64 562949953421312.25 is decoded from
    # 562949953421312.2 AND .3 — sixteen significant digits each, 0.05 from the value
    # each — so "fewest digits, then nearest" alone still admits two numbers, and two
    # numbers are two documents.
    assert encode_leaf(FLOAT64, 562949953421312.25) == 562949953421312.2
    assert encode_leaf(FLOAT32, 1048576.25) == 1048576.2


def test_a_float_encoding_decodes_back_at_the_width_that_chose_it() -> None:
    # The shortest number is the shortest one that decodes back to the value AT THE
    # DECLARED WIDTH, so the width has to be on both legs: 1048576.2 is a `float32`
    # encoding of 1048576.25 and a binary64 number in its own right, and reading it
    # back at binary64 would answer a value no `float32` holds.
    assert decode_wire(FLOAT32, cast("WireValue", encode_leaf(FLOAT32, 1048576.25))) == 1048576.25
    assert decode_wire(FLOAT64, 1048576.2) == 1048576.2
    for binary32_value in (1048576.25, 1.5, -2.5, 0.0, 3.4028234663852886e38):
        assert (
            decode_wire(FLOAT32, cast("WireValue", encode_leaf(FLOAT32, binary32_value)))
            == binary32_value
        )
    # A magnitude that rounds past binary32's finite range is refused by Wire
    # decoding instead of producing an infinite carrier.
    with pytest.raises(UsageError):
        decode_wire(FLOAT32, 3.5e38)


def test_a_canonical_float32_number_need_not_be_exactly_a_binary32_value() -> None:
    # Why literal membership cannot be an exactness test (`m-document-codec`, "What
    # nearest-value decoding gives up"): the shortest number that decodes back to a
    # binary32 value is routinely not that value, so a rule refusing every inexact
    # number would refuse spellings this table itself produces.
    binary32_value = decode_wire(FLOAT32, 1e30)
    assert binary32_value == 1.0000000150474662e30
    assert encode_leaf(FLOAT32, binary32_value) == 1e30


def test_decode_reads_a_float32_leaf_at_its_declared_width() -> None:
    shape = MemberShape(members=(ScalarDefinition(name="ratio", type=FLOAT32, nullable=True),))
    stored = encoded_document(shape, {"ratio": 1048576.25})
    assert stored == {"ratio": 1048576.2}
    assert _read_member(shape, stored, "ratio") == (1048576.25, ())


def test_a_stored_float_that_is_not_the_shortest_number_is_invalid_stored_data() -> None:
    # The refusal a float's canonicality needs the AUTHORED DIGITS to make: two
    # JSON numbers name one binary float, so a parse that discards the digits
    # leaves `0.1` and `0.10000000000000001` indistinguishable and the second
    # readable as the first. Strict Wire loading preserves the authored number
    # until the document codec resolves the declared leaf type.
    assert _read_leaf(FLOAT64, loads("0.1")) == (0.1, ())
    # The number, not its rendering: `20` and `20.0` are one JSON number.
    assert _read_leaf(FLOAT64, loads("20.0")) == (20.0, ())
    assert _undecodable(_read_leaf(FLOAT64, loads("0.10000000000000001")))
    # At `float32` the canonical number is the shortest one that decodes back AT
    # THAT WIDTH, so the exact binary32 value is itself a second spelling of it.
    assert _read_leaf(FLOAT32, loads("1048576.2")) == (1048576.25, ())
    assert _undecodable(_read_leaf(FLOAT32, loads("1048576.25")))


def test_a_float_carrier_with_no_authored_digits_is_the_number_it_names() -> None:
    # A runtime caller's own `float` is a carrier it chose rather than a spelling
    # some writer produced, so there is no second spelling to distinguish it
    # from: it reads back as the value it names.
    assert _read_leaf(FLOAT64, 0.1) == (0.1, ())


def test_an_integer_stored_leaf_spells_the_same_number_a_float_carrier_would() -> None:
    # A JSON number is a number, so the carrier a parser answered with settles
    # nothing: `1e30` is the canonical `float64` spelling, and the integer naming
    # that same number IS that spelling — though the binary float carrying either
    # holds 1000000000000000019884624838656 and equals neither rendering, which is
    # what host equality would compare and refuse the integer by.
    assert _read_leaf(FLOAT64, 10**30) == (1e30, ())
    # A number the width holds and the table does not spell stays refused: this one
    # rounds to the same binary64 and is still a second number.
    assert _undecodable(_read_leaf(FLOAT64, 10**30 + 2**40))
    # At `float32` the canonical number is routinely not the value itself, so an
    # integer spelling one reads back as the binary32 value it names.
    assert _read_leaf(FLOAT32, 10**30) == (1.0000000150474662e30, ())


def _one_leaf(neutral_type: NeutralType) -> MemberShape:
    return MemberShape(members=(ScalarDefinition(name="leaf", type=neutral_type, nullable=True),))


def test_classified_member_variants_report_each_detection_without_inventing_values() -> None:
    nested = MemberShape(members=(ScalarDefinition("required", INT32, False),))
    shape = MemberShape(
        members=(
            ScalarDefinition("leaf", INT32, False),
            OccurrenceDefinition("one", Multiplicity.ONE, False, nested),
            OccurrenceDefinition("many", Multiplicity.MANY, False, nested),
        )
    )
    leaf = entity_member_plan(shape, "leaf").value
    assert leaf(None) == (
        None,
        (DocumentFinding("required-member-absent", ("leaf",), MISSING),),
    )
    assert _read_member(shape, {"leaf": None}, "leaf") == (
        None,
        (DocumentFinding("required-member-null", ("leaf",), None),),
    )
    assert _read_member(shape, {"one": []}, "one")[1][0].code == "one-wrong-kind"
    assert _read_member(shape, {"many": {}}, "many") == (
        [],
        (DocumentFinding("many-wrong-kind", ("many",), {}),),
    )
    assert _undecodable(_read_member(shape, {"leaf": "wrong"}, "leaf"))

    with pytest.raises(KeyError, match="names no member"):
        entity_member_plan(shape, "unknown")


def test_raw_member_location_reads_a_json_null_as_no_value_reported_apart() -> None:
    classify = entity_member_plan(
        MemberShape(members=(ScalarDefinition("leaf", INT32, False),)), "leaf"
    ).value

    assert locate_raw_entity_member([], "leaf") is MISSING
    assert locate_raw_entity_member({}, "leaf") is MISSING
    assert classify(locate_raw_entity_member({}, "leaf")) == (
        None,
        (DocumentFinding("required-member-absent", ("leaf",), MISSING),),
    )
    assert classify(locate_raw_entity_member({"leaf": None}, "leaf")) == (
        None,
        (DocumentFinding("required-member-null", ("leaf",), None),),
    )
    assert classify(locate_raw_entity_member({"leaf": 7}, "leaf")) == (7, ())


def test_classified_paths_cover_non_object_and_nested_occurrence_states() -> None:
    nested = MemberShape(members=(ScalarDefinition("required", INT32, False),))
    shape = MemberShape(
        members=(
            OccurrenceDefinition("one", Multiplicity.ONE, True, nested),
            OccurrenceDefinition("many", Multiplicity.MANY, False, nested),
        )
    )

    assert _read_member(shape, [], "one") == (None, ())
    assert _read_member(shape, {}, "one") == (None, ())
    assert _read_member(shape, {"one": None}, "one") == (None, ())
    assert _read_member(shape, {"one": {"required": 7}}, "one") == ({"required": 7}, ())
    raw_element: dict[str, DocumentValue] = {"required": 7}
    many, _findings = _read_member(shape, {"many": (raw_element,)}, "many")
    raw_element["required"] = 8
    assert cast("list[dict[str, object]]", many)[0]["required"] == 7

    non_object = _decoded(shape, "not-an-object")
    assert non_object.presence is MISSING
    assert [finding.code for finding in non_object.findings] == ["one-wrong-kind"]


def test_classified_reduction_preserves_member_names_and_integer_array_positions() -> None:
    shape = MemberShape(
        members=(
            ScalarDefinition("0", INT32, True),
            OccurrenceDefinition(
                "many",
                Multiplicity.MANY,
                False,
                MemberShape(members=(ScalarDefinition("12", INT32, False),)),
            ),
        )
    )
    decoded = _decoded(shape, {"0": "wrong", "many": [{"12": "wrong"}]})
    assert cast("dict[str, object]", cast("Present", decoded.presence).value)["0"] is UNAVAILABLE
    assert [finding.path for finding in decoded.findings] == [("0",), ("many", 0, "12")]


def test_classified_decoding_constructs_positional_output_during_the_shared_walk() -> None:
    unavailable = object()
    element = MemberShape(members=(ScalarDefinition("required", INT32, False),))
    shape = MemberShape(
        members=(
            ScalarDefinition("omitted", INT32, True),
            ScalarDefinition("bad", INT32, True),
            OccurrenceDefinition("one", Multiplicity.ONE, False, element),
            OccurrenceDefinition("many", Multiplicity.MANY, False, element),
        )
    )
    stored: DocumentValue = {
        "bad": "wrong",
        "one": {},
        "many": [{"required": 7}, {}],
    }

    def positional_object(
        member_shape: MemberShape, values: Iterable[object]
    ) -> tuple[object, ...]:
        return tuple(
            unavailable if value is MISSING or value is UNAVAILABLE else value
            for _member, value in zip(member_shape.members, values, strict=True)
        )

    decoded = MemberDecodePlan(
        OccurrenceDefinition("", Multiplicity.ONE, False, shape),
        DecodeOutput(positional_object, lambda values: tuple(values)),
    ).classified(StructuredDocument(stored))

    assert decoded.presence == Present(
        (unavailable, unavailable, (unavailable,), ((7,), (unavailable,)))
    )
    expected_paths = [
        ("bad",),
        ("one", "required"),
        ("many", 1, "required"),
    ]
    assert [finding.path for finding in decoded.findings] == expected_paths

    mapping = _decoded(shape, stored)
    assert mapping.presence == Present(
        {
            "bad": UNAVAILABLE,
            "one": {},
            "many": [{"required": 7}, {}],
        }
    )
    assert [finding.path for finding in mapping.findings] == expected_paths


def test_every_member_state_reaches_the_builders_as_one_stream_with_one_finding_order() -> None:
    element = MemberShape(
        members=(
            ScalarDefinition("required", INT32, False),
            ScalarDefinition("optional", INT32, True),
        )
    )
    shape = MemberShape(
        members=(
            ScalarDefinition("omittedNullable", INT32, True),
            ScalarDefinition("omittedRequired", INT32, False),
            ScalarDefinition("nullNullable", INT32, True),
            ScalarDefinition("nullRequired", INT32, False),
            ScalarDefinition("undecodable", INT32, True),
            ScalarDefinition("decoded", INT32, False),
            OccurrenceDefinition("omittedNullableOne", Multiplicity.ONE, True, element),
            OccurrenceDefinition("omittedRequiredOne", Multiplicity.ONE, False, element),
            OccurrenceDefinition("nullNullableOne", Multiplicity.ONE, True, element),
            OccurrenceDefinition("nullRequiredOne", Multiplicity.ONE, False, element),
            OccurrenceDefinition("wrongKindOne", Multiplicity.ONE, True, element),
            OccurrenceDefinition("presentOne", Multiplicity.ONE, False, element),
            OccurrenceDefinition("emptyMany", Multiplicity.MANY, False, element),
            OccurrenceDefinition("omittedMany", Multiplicity.MANY, False, element),
            OccurrenceDefinition("nullMany", Multiplicity.MANY, False, element),
            OccurrenceDefinition("wrongKindMany", Multiplicity.MANY, False, element),
            OccurrenceDefinition("presentMany", Multiplicity.MANY, False, element),
        )
    )
    stored: DocumentValue = {
        "nullNullable": None,
        "nullRequired": None,
        "undecodable": "wrong",
        "decoded": 7,
        "nullNullableOne": None,
        "nullRequiredOne": None,
        "wrongKindOne": [1],
        "presentOne": {"required": None},
        "emptyMany": [],
        "nullMany": None,
        "wrongKindMany": {"x": 1},
        "presentMany": [{"required": 1, "optional": 2}, {}],
    }
    objects: list[tuple[MemberShape, tuple[object, ...]]] = []
    manys: list[tuple[object, ...]] = []

    def record_object(member_shape: MemberShape, values: Iterable[object]) -> object:
        objects.append((member_shape, tuple(values)))
        return ("object", len(objects) - 1)

    def record_many(values: Iterable[object]) -> object:
        manys.append(tuple(values))
        return ("many", len(manys) - 1)

    recorded = MemberDecodePlan(
        OccurrenceDefinition("", Multiplicity.ONE, False, shape),
        DecodeOutput(record_object, record_many),
    ).classified(StructuredDocument(stored))
    mapping = _decoded(shape, stored)

    assert recorded.presence == Present(("object", 3))
    assert objects[0] == (element, (MISSING, MISSING))
    assert objects[1] == (element, (1, 2))
    assert objects[2] == (element, (MISSING, MISSING))
    # A leaf with no value, and a nullable `one` with none, reach the builder as
    # the missing marker whether the key is missing or JSON null; a required
    # `one` with no value reaches it as None.
    assert objects[3] == (
        shape,
        (
            MISSING,
            MISSING,
            MISSING,
            MISSING,
            UNAVAILABLE,
            7,
            MISSING,
            None,
            MISSING,
            None,
            None,
            ("object", 0),
            ("many", 0),
            ("many", 1),
            ("many", 2),
            ("many", 3),
            ("many", 4),
        ),
    )
    assert manys == [(), (), (), (), (("object", 1), ("object", 2))]
    assert recorded.findings == (
        DocumentFinding("required-member-absent", ("omittedRequired",), MISSING),
        DocumentFinding("required-member-null", ("nullRequired",), None),
        DocumentFinding("leaf-undecodable", ("undecodable",), "wrong"),
        DocumentFinding("required-member-absent", ("omittedRequiredOne",), MISSING),
        DocumentFinding("required-member-null", ("nullRequiredOne",), None),
        DocumentFinding("one-wrong-kind", ("wrongKindOne",), [1]),
        DocumentFinding("required-member-null", ("presentOne", "required"), None),
        DocumentFinding("many-wrong-kind", ("wrongKindMany",), {"x": 1}),
        DocumentFinding("required-member-absent", ("presentMany", 1, "required"), MISSING),
    )
    assert mapping.findings == recorded.findings
    assert mapping.presence == Present(
        {
            "undecodable": UNAVAILABLE,
            "decoded": 7,
            "omittedRequiredOne": None,
            "nullRequiredOne": None,
            "wrongKindOne": None,
            "presentOne": {},
            "emptyMany": [],
            "omittedMany": [],
            "nullMany": [],
            "wrongKindMany": [],
            "presentMany": [{"required": 1, "optional": 2}, {}],
        }
    )


@pytest.mark.parametrize(
    ("multiplicity", "stored"),
    [
        (Multiplicity.ONE, {"flag": True, "unknown": 1}),
        (Multiplicity.ONE, {"origin": {"city": "Oslo", "unknown": 2}}),
        (Multiplicity.MANY, [{"flag": True}, {"entries": [{"kind": "a", "unknown": 3}]}]),
    ],
    ids=["top", "nested-one", "many-element"],
)
def test_a_retained_value_carries_the_stored_document_holding_an_undeclared_key(
    multiplicity: Multiplicity, stored: DocumentValue
) -> None:
    plan = MemberDecodePlan(OccurrenceDefinition("profile", multiplicity, True, _SHAPE))
    value, findings, retained = plan.retained_value(StructuredDocument(stored))
    assert (value, findings) == plan.value(StructuredDocument(stored))
    assert retained == stored


def test_a_retained_value_carries_nothing_where_every_key_is_declared() -> None:
    plan = MemberDecodePlan(OccurrenceDefinition("profile", Multiplicity.ONE, True, _SHAPE))
    stored: DocumentValue = {"flag": None, "origin": {"city": "Oslo"}, "entries": [{"kind": "a"}]}
    assert plan.retained_value(StructuredDocument(stored)) == (
        {"origin": {"city": "Oslo"}, "entries": [{"kind": "a"}]},
        (),
        None,
    )
    assert plan.retained_value(None) == (None, (), None)


@pytest.mark.parametrize(
    ("multiplicity", "stored", "holds_undeclared"),
    [
        (Multiplicity.ONE, {"entries": [{"kind": "a"}, {"kind": "b", "unknown": 3}]}, True),
        (Multiplicity.ONE, {"origin": "not an object", "entries": "not an array"}, False),
        (Multiplicity.ONE, [{"unknown": 1}], False),
        (Multiplicity.MANY, [{"flag": True}, "not an object"], False),
        (Multiplicity.MANY, {"unknown": 1}, False),
    ],
    ids=["nested-many", "wrong-kind-members", "wrong-kind-one", "declared-many", "wrong-kind-many"],
)
def test_a_retained_value_finds_undeclared_keys_only_in_objects_its_shape_reads(
    multiplicity: Multiplicity, stored: DocumentValue, holds_undeclared: bool
) -> None:
    plan = MemberDecodePlan(OccurrenceDefinition("profile", multiplicity, True, _SHAPE))
    _value, _findings, retained = plan.retained_value(StructuredDocument(stored))
    assert retained == (stored if holds_undeclared else None)


def test_top_level_occurrence_classification_uses_the_sql_null_aware_carrier() -> None:
    shape = MemberShape(members=(ScalarDefinition("required", INT32, False),))
    absent = MemberDecodePlan(OccurrenceDefinition("", Multiplicity.ONE, False, shape)).classified(
        None
    )
    wrong_many = MemberDecodePlan(
        OccurrenceDefinition("", Multiplicity.MANY, False, shape)
    ).classified(StructuredDocument([{"required": 1}, "wrong"]))
    assert absent.findings[0].code == "required-member-absent"
    assert wrong_many.findings[0].code == "many-wrong-kind"
    assert cast("Present", wrong_many.presence).value == []


def test_document_classification_rejects_container_subclasses() -> None:
    shape = MemberShape(members=(ScalarDefinition("required", INT32, False),))
    tuple_subclass = type("TupleSubclass", (tuple,), {})
    dict_subclass = type("DictSubclass", (dict,), {})

    wrong_many = MemberDecodePlan(
        OccurrenceDefinition("", Multiplicity.MANY, False, shape)
    ).classified(StructuredDocument(tuple_subclass(({"required": 1},))))
    wrong_one = MemberDecodePlan(
        OccurrenceDefinition("", Multiplicity.ONE, False, shape)
    ).classified(StructuredDocument(dict_subclass(required=1)))

    assert wrong_many.findings[0].code == "many-wrong-kind"
    assert wrong_one.findings[0].code == "one-wrong-kind"
    assert wrong_one.presence is MISSING


@pytest.mark.parametrize(
    ("neutral_type", "stored"),
    [
        (Numeric(12, 2), "1.5"),
        (Numeric(12, 2), 1.5),
        (Numeric(12, 2), "01.50"),
        (BYTES, "0A1B"),
        (DATE, "20260115"),
        (TIME, "09:30"),
        (TIMESTAMP, "2026-01-15T11:30:00+02:00"),
        (TIMESTAMP, "2026-01-15T09:30:00Z"),
        (TIMESTAMP, "0001-01-01T00:00:00.000000+14:00"),
        (UUID, "123E4567-E89B-12D3-A456-426614174000"),
        (UUID, "123e4567e89b12d3a456426614174000"),
        (FLOAT32, 1048576.3),
        (FLOAT32, 16777217),
    ],
    ids=lambda param: repr(param),
)
def test_a_stored_leaf_that_is_not_the_tables_own_spelling_is_refused(
    neutral_type: NeutralType, stored: object
) -> None:
    # Every type has exactly ONE document spelling, and it is what a predicate binds
    # and an ordering compares for the six text-compared types. Almost every row here
    # decodes cleanly into its declared value space and is still a DIFFERENT document
    # from the one a writer of the same value stores, so decoding it would answer with
    # a value whose own row no comparison against that member finds. The offset
    # `timestamp` at the range edge is the one row that is no spelling of any value:
    # its instant is outside what the table can write, and it earns the same
    # invalid-stored-data verdict rather than overflowing inside the decode.
    assert _undecodable(_read_leaf(neutral_type, stored))


def test_an_integral_float_number_answers_the_same_whichever_rendering_carries_it() -> None:
    # `20` and `20.0` are one JSON number, so validity cannot turn on which of them a
    # parser handed back as an `int` and which as a `float`. `2**24 + 1` names a value
    # binary32 does not hold in either rendering, so both are invalid stored data
    # rather than the silently rounded `16777216.0` a narrow-first reader answers.
    for rendering in (2**24 + 1, float(2**24 + 1)):
        assert _undecodable(_read_leaf(FLOAT32, rendering))
    assert _read_leaf(FLOAT32, 20) == (20.0, ())
    assert _read_leaf(FLOAT32, 20.0) == (20.0, ())


def test_only_the_six_text_compared_types_have_a_comparison_text() -> None:
    assert comparison_text(BYTES, b"\x0a\x1b") == "0a1b"
    assert comparison_text(UUID, _TOKEN) == "123e4567-e89b-12d3-a456-426614174000"
    assert comparison_text(TIMESTAMP, _INSTANT) == "2026-01-15T09:30:00.000000Z"
    for text_compared in (STRING, BYTES, DATE, TIME, TIMESTAMP, UUID):
        assert is_text_compared(text_compared)
    # `numeric(p, s)`'s document form is a JSON string too and it is deliberately
    # absent: the domain is fixed by how a type COMPARES, and a decimal casts.
    for cast_compared in (BOOLEAN, INT32, INT64, FLOAT32, FLOAT64, Numeric(12, 2)):
        assert not is_text_compared(cast_compared)
        with pytest.raises(ValueError, match="no comparison text"):
            comparison_text(cast_compared, 1)


# --------------------------------------------------------------------------- #
# Shapes, presence, and composition                                            #
# --------------------------------------------------------------------------- #

_ENTRY = ValueObjectShapeDeclaration(
    key=ValueObjectShapeKey(),
    attributes=(
        ValueObjectAttributeDeclaration(name="kind", type=STRING, nullable=True),
        ValueObjectAttributeDeclaration(name="price", type=Numeric(12, 2), nullable=True),
    ),
)
_ORIGIN = ValueObjectShapeDeclaration(
    key=ValueObjectShapeKey(),
    attributes=(ValueObjectAttributeDeclaration(name="city", type=STRING, nullable=True),),
)
_PROFILE = ValueObjectShapeDeclaration(
    key=ValueObjectShapeKey(),
    attributes=(
        ValueObjectAttributeDeclaration(name="flag", type=BOOLEAN, nullable=True),
        ValueObjectAttributeDeclaration(name="day", type=DATE, nullable=True),
    ),
    value_objects=(
        NestedValueObjectOccurrenceDeclaration(
            name="origin", shape=_ORIGIN, multiplicity=Multiplicity.ONE, nullable=True
        ),
        NestedValueObjectOccurrenceDeclaration(
            name="entries", shape=_ENTRY, multiplicity=Multiplicity.MANY
        ),
    ),
)


def _patched(
    shape: MemberShape, document: object, patches: Sequence[DocumentPatch]
) -> FrozenMap[str, object]:
    """``patches`` prepared against ``shape`` and applied to ``document``."""
    return apply_prepared_patches(document, prepare_patches(shape, patches))


_SHAPE = _PROFILE.member_shape

_NESTED_MANY_SHAPE = (
    ValueObjectShapeDeclaration(
        key=ValueObjectShapeKey(),
        value_objects=(
            NestedValueObjectOccurrenceDeclaration(
                name="address",
                shape=ValueObjectShapeDeclaration(
                    key=ValueObjectShapeKey(),
                    attributes=(
                        ValueObjectAttributeDeclaration(name="city", type=STRING, nullable=True),
                    ),
                    value_objects=(
                        NestedValueObjectOccurrenceDeclaration(
                            name="phones", shape=_ENTRY, multiplicity=Multiplicity.MANY
                        ),
                    ),
                ),
                multiplicity=Multiplicity.ONE,
                nullable=True,
            ),
        ),
    )
).member_shape
"""A `many` under a nested `one`, which is where a reduction's own recursion
decides whether a member's presence rule holds at depth."""


def test_a_declared_shape_names_leaves_then_occurrences_in_declaration_order() -> None:
    assert [member.name for member in _SHAPE.members] == ["flag", "day", "origin", "entries"]
    assert _SHAPE.member("flag") == ScalarDefinition(name="flag", type=BOOLEAN, nullable=True)
    assert _SHAPE.member("absent") is None
    entries = _SHAPE.member("entries")
    assert isinstance(entries, OccurrenceDefinition)
    assert entries.multiplicity is Multiplicity.MANY


def test_encode_stores_no_key_for_a_member_without_a_value() -> None:
    document = encoded_document(_SHAPE, {"flag": None, "day": dt.date(2026, 1, 15)})
    # A member's encoding, a null and an omitted member that both store no key,
    # and a `many` given nothing at all — which still stores `[]`, its sole
    # zero-element representation.
    assert document == {"day": "2026-01-15", "entries": []}


def test_occurrence_encoding_gives_an_absent_many_its_zero_value() -> None:
    absent = object()
    shape = MemberShape((OccurrenceDefinition("many", Multiplicity.MANY, False, MemberShape(())),))
    carrier = OccurrenceCarrier(
        absent,
        lambda _record, _shape: (absent,),
        lambda _value: (),
    )

    encoded = encode_occurrence(
        {},
        shape,
        Multiplicity.ONE,
        carrier,
        encode_leaf=lambda _type, value: value,
        build_object=lambda entries: dict(entries),
        build_array=lambda elements: list(elements),
    )

    assert encoded == {"many": []}


@pytest.mark.parametrize(
    ("shape", "value", "expected"),
    [
        (
            _SHAPE,
            {"flag": None, "entries": [{"kind": "home", "price": None}]},
            {"entries": [{"kind": "home"}]},
        ),
        (_NESTED_MANY_SHAPE, {"address": {"city": None}}, {"address": {"phones": []}}),
    ],
    ids=["leaves-and-collection-elements", "nested-occurrence"],
)
def test_occurrence_encoding_gives_a_member_without_a_value_no_key(
    shape: MemberShape, value: dict[str, object], expected: dict[str, object]
) -> None:
    absent = object()
    carrier = OccurrenceCarrier(
        absent,
        lambda record, shape: (
            cast("dict[str, object]", record).get(member.name, absent) for member in shape.members
        ),
        lambda elements: cast("list[object]", elements),
    )

    encoded = encode_occurrence(
        value,
        shape,
        Multiplicity.ONE,
        carrier,
        encode_leaf=lambda _type, leaf: leaf,
        build_object=lambda entries: dict(entries),
        build_array=lambda elements: list(elements),
    )

    assert encoded == expected


def test_a_many_member_stores_the_empty_array_for_every_zero_state() -> None:
    zero_states: list[dict[str, object]] = [{}, {"entries": None}, {"entries": []}]
    for zero in zero_states:
        assert encoded_document(_SHAPE, zero)["entries"] == ()
    assert encode_managed_many(_ENTRY.member_shape, [], OMITTED) == ()


def test_nesting_composes_from_the_leaves_up() -> None:
    document = encoded_document(
        _SHAPE,
        {
            "origin": {"city": "Oslo"},
            "entries": [
                {"kind": "home", "price": decimal.Decimal("19.99")},
                {"kind": "work"},
            ],
        },
    )
    assert document == {
        "origin": {"city": "Oslo"},
        "entries": [{"kind": "home", "price": "19.99"}, {"kind": "work"}],
    }


def test_managed_encoding_builds_an_immutable_document() -> None:
    managed = {
        "origin": {"city": "Oslo"},
        "entries": ({"kind": "home", "price": decimal.Decimal("19.99")},),
    }
    encoded = encoded_document(_SHAPE, managed)

    assert encoded == {
        "origin": {"city": "Oslo"},
        "entries": [{"kind": "home", "price": "19.99"}],
    }
    with pytest.raises(TypeError):
        cast("dict[str, object]", encoded["origin"])["city"] = "Bergen"

    zero_many = encoded_document(_SHAPE, {"origin": None})
    assert zero_many == {"entries": ()}


def test_decode_answers_by_declared_type_and_never_by_inspecting_the_value() -> None:
    document = {
        "flag": True,
        "day": "2026-01-15",
        "origin": {"city": "Oslo"},
        "entries": [{"price": "19.99"}],
    }
    assert _read_member(_SHAPE, document, "day") == (dt.date(2026, 1, 15), ())
    # The declared type comes from the member being decoded, at any depth and in
    # every element of a `many`.
    assert _read_member(_SHAPE, document, "origin") == ({"city": "Oslo"}, ())
    assert _read_member(_SHAPE, document, "entries") == (
        [{"price": decimal.Decimal("19.99")}],
        (),
    )


def test_decode_reads_absent_and_null_alike_and_collapses_a_many() -> None:
    assert _decoded(_SHAPE, {}) == DecodedMember(Present({"entries": []}))
    assert _decoded(_SHAPE, {"day": None}) == DecodedMember(Present({"entries": []}))
    # An absent nullable occurrence carries its whole subtree with it, so nothing
    # below one is judged — including a REQUIRED leaf there, whose requiredness says
    # nothing about a subtree the row never wrote.
    required_city = MemberShape(
        members=(
            OccurrenceDefinition(
                name="origin",
                multiplicity=Multiplicity.ONE,
                nullable=True,
                shape=MemberShape(
                    members=(ScalarDefinition(name="city", type=STRING, nullable=False),)
                ),
            ),
        )
    )
    assert _decoded(required_city, {}) == DecodedMember(Present({}))
    assert _decoded(required_city, {"origin": None}) == DecodedMember(Present({}))
    zero_states: list[dict[str, object]] = [{}, {"entries": None}, {"entries": []}]
    for zero in zero_states:
        assert _read_member(_SHAPE, zero, "entries") == ([], ())


def test_a_member_naming_nothing_in_the_shape_is_a_caller_error_rather_than_an_absence() -> None:
    with pytest.raises(KeyError):
        entity_member_plan(_SHAPE, "absent")


def test_stored_data_that_contradicts_its_shape_is_classified_and_never_answered() -> None:
    # Every case of invalid stored data: a value that does not decode into its
    # declared type, a nested structure that is not the declared kind, and a
    # required member that is absent or JSON null. None of them answers with a
    # value, because inventing one turns corrupt storage into a plausible row.
    required = MemberShape(
        members=(
            ScalarDefinition(name="label", type=STRING, nullable=False),
            OccurrenceDefinition(
                name="entries",
                multiplicity=Multiplicity.MANY,
                nullable=False,
                shape=_ENTRY.member_shape,
            ),
        )
    )
    assert _undecodable(_read_member(_SHAPE, {"day": "not-a-date"}, "day"))
    assert _read_member(_SHAPE, {"origin": "unknown"}, "origin") == (
        None,
        (DocumentFinding("one-wrong-kind", ("origin",), "unknown"),),
    )
    assert _read_member(_SHAPE, {"entries": 7}, "entries") == (
        [],
        (DocumentFinding("many-wrong-kind", ("entries",), 7),),
    )
    assert _read_member(required, {}, "label") == (
        None,
        (DocumentFinding("required-member-absent", ("label",), MISSING),),
    )
    assert _read_member(required, {"label": None}, "label") == (
        None,
        (DocumentFinding("required-member-null", ("label",), None),),
    )
    # A document that is not an object at all carries no member, and answering
    # "absent" for one would report a corrupt cell as an ordinary empty row.
    assert _decoded(_SHAPE, "not-a-document") == DecodedMember(
        MISSING, (DocumentFinding("one-wrong-kind", (), "not-a-document"),)
    )


def test_a_required_intermediate_occurrence_is_a_missing_required_member() -> None:
    # The tolerance above belongs to a NULLABLE ancestor: its absence is a state the
    # shape names, so the subtree under it is legitimately not there. A required
    # occurrence has no such state, so its absence or JSON null IS the missing
    # required member, reported at the ancestor's own depth rather than as the leaf
    # below it being absent.
    shape = MemberShape(
        members=(
            OccurrenceDefinition(
                name="origin",
                multiplicity=Multiplicity.ONE,
                nullable=False,
                shape=_ORIGIN.member_shape,
            ),
        )
    )
    assert _decoded(shape, {}).findings == (
        DocumentFinding("required-member-absent", ("origin",), MISSING),
    )
    assert _decoded(shape, {"origin": None}).findings == (
        DocumentFinding("required-member-null", ("origin",), None),
    )


def test_an_unknown_key_never_becomes_a_member_value() -> None:
    document = {"unknown": 1, "origin": {"city": "Oslo", "unknown": 2}}
    assert _decoded(_SHAPE, document) == DecodedMember(
        Present({"origin": {"city": "Oslo"}, "entries": []})
    )


# --------------------------------------------------------------------------- #
# Patching                                                                     #
# --------------------------------------------------------------------------- #


def test_patch_preserves_every_key_it_is_not_told_to_change() -> None:
    stored = {"flag": True, "unknown": "from a newer writer", "entries": [{"kind": "home"}]}
    patched = _patched(_SHAPE, stored, [SetScalar(("day",), Present(dt.date(2026, 1, 15)))])
    assert patched == {
        "flag": True,
        "unknown": "from a newer writer",
        "entries": [{"kind": "home"}],
        "day": "2026-01-15",
    }
    assert stored == {
        "flag": True,
        "unknown": "from a newer writer",
        "entries": [{"kind": "home"}],
    }


def test_a_leaf_patch_spells_its_value_through_the_encoding_table() -> None:
    assert _patched(_SHAPE, {}, [SetScalar(("origin", "city"), Present("Oslo"))]) == {
        "origin": {"city": "Oslo"}
    }
    assert _patched(_SHAPE, {"flag": True}, [SetScalar(("flag",), NULL)]) == {}
    assert _patched(_SHAPE, {"flag": True}, [SetScalar(("flag",), MISSING)]) == {}


def test_an_occurrence_patch_replaces_the_whole_subtree_it_names() -> None:
    stored = {"unknown": 1, "origin": {"city": "Oslo", "unknown": 2}}
    replaced = _patched(
        _SHAPE,
        stored,
        [SetValueObject(("origin",), encoded_document(_ORIGIN.member_shape, {}))],
    )
    assert replaced == {"unknown": 1, "origin": {}}


def test_both_cardinalities_replace_their_subtree_and_null_removes_a_one() -> None:
    stored = {
        "origin": {"city": "Oslo", "unknown": 2},
        "entries": [{"kind": "old", "unknown": 3}],
    }
    patched = _patched(
        _SHAPE,
        stored,
        [
            SetValueObject(("origin",), {"city": "Bergen"}),
            SetValueObject(("entries",), [{"kind": "new"}]),
        ],
    )
    assert patched == {
        "origin": {"city": "Bergen"},
        "entries": [{"kind": "new"}],
    }
    assert _patched(_SHAPE, stored, [SetValueObject(("origin",), None)]) == {
        "entries": [{"kind": "old", "unknown": 3}],
    }
    assert _patched(_SHAPE, stored, [SetValueObject(("entries",), None)]) == {
        "origin": {"city": "Oslo", "unknown": 2},
        "entries": [],
    }


def test_replacement_reaches_every_depth_of_the_subtree_it_names() -> None:
    wrapper = MemberShape(
        (
            OccurrenceDefinition(
                name="profile",
                shape=_SHAPE,
                multiplicity=Multiplicity.ONE,
                nullable=False,
            ),
        )
    )
    patched = _patched(
        wrapper,
        {
            "profile": {
                "origin": {"city": "Oslo", "unknown": 1},
                "entries": [{"kind": "old", "unknown": 2}],
            }
        },
        [
            SetValueObject(
                ("profile",),
                {"origin": {"city": "Bergen"}, "entries": [{"kind": "new"}]},
            )
        ],
    )
    assert patched == {
        "profile": {
            "origin": {"city": "Bergen"},
            "entries": [{"kind": "new"}],
        }
    }


def test_declared_member_reduction_is_recursive_and_drops_undeclared_keys() -> None:
    stored = {
        "flag": True,
        "day": "2026-01-15",
        "origin": {"city": "Oslo", "unknown": 1},
        "entries": [{"kind": "home", "unknown": 2}],
        "unknown": 3,
    }
    reduced = cast("dict[str, object]", reduce_declared_members(_SHAPE, stored))
    assert "unknown" not in reduced
    assert reduced["origin"] == {"city": "Oslo"}
    assert reduced["entries"] == [{"kind": "home", "price": None}]
    with pytest.raises(LeafEncodingError, match=r"origin\.city"):
        reduce_declared_members(_SHAPE, {"origin": {"city": 7}})
    with pytest.raises(LeafEncodingError, match=r"entries\.kind"):
        reduce_declared_members(_SHAPE, {"entries": [{"kind": 7}]})


def test_declared_member_reduction_answers_every_declared_member() -> None:
    # A member with no value reduces to None, a `many` to its empty collection,
    # at every depth, whether the source omits it or holds JSON null.
    stored: dict[str, object] = {
        "flag": None,
        "origin": {},
        "entries": [{"kind": "home"}],
        "unknown": 3,
    }
    assert reduce_declared_members(_SHAPE, stored) == {
        "flag": None,
        "day": None,
        "origin": {"city": None},
        "entries": [{"kind": "home", "price": None}],
    }
    assert reduce_declared_members(_SHAPE, {"entries": None}) == {
        "flag": None,
        "day": None,
        "origin": None,
        "entries": [],
    }
    assert reduce_declared_members(_NESTED_MANY_SHAPE, {"address": {"city": "Oslo"}}) == {
        "address": {"city": "Oslo", "phones": []}
    }


def test_declared_member_reduction_refuses_wrong_occurrence_kinds() -> None:
    # Invalid storage can never compare equal to a replacement value, so the
    # reduction refuses a wrong-kind occurrence instead of collapsing it.
    with pytest.raises(LeafEncodingError, match="expected object"):
        reduce_declared_members(_SHAPE, {"origin": "Oslo"})
    with pytest.raises(LeafEncodingError, match="expected array"):
        reduce_declared_members(_SHAPE, {"entries": {"kind": "home"}})


def test_patches_apply_left_to_right_each_over_the_result_of_the_last() -> None:
    patched = _patched(
        _SHAPE,
        {},
        [SetScalar(("flag",), Present(True)), SetScalar(("flag",), Present(False))],
    )
    assert patched == {"flag": False}
    with pytest.raises(ValueError, match="nonempty"):
        _patched(_SHAPE, {}, [])


def test_nested_and_overlapping_patches_reuse_the_latest_changed_ancestor() -> None:
    patched = _patched(
        _SHAPE,
        {"origin": {"city": "Oslo", "unknown": 1}},
        [
            SetValueObject(("origin",), {"city": "Bergen", "replacement": True}),
            SetScalar(("origin", "city"), Present("Tromso")),
        ],
    )
    assert patched == {"origin": {"city": "Tromso", "replacement": True}}

    replaced_last = _patched(
        _SHAPE,
        {"origin": {"city": "Oslo"}},
        [
            SetScalar(("origin", "city"), Present("Tromso")),
            SetValueObject(("origin",), {"city": "Alta"}),
        ],
    )
    assert replaced_last == {"origin": {"city": "Alta"}}

    built_in_order = _patched(
        _SHAPE,
        {},
        [
            SetScalar(("origin", "city"), Present("Oslo")),
            SetScalar(("origin", "city"), Present("Bergen")),
        ],
    )
    assert built_in_order == {"origin": {"city": "Bergen"}}


def test_patch_reuses_safe_untouched_subtrees_and_owns_aliased_replacements() -> None:
    predecessor = encoded_document(
        _SHAPE, {"origin": {"city": "Oslo"}, "entries": ({"kind": "home"},)}
    )
    replacement = {"city": "Bergen"}
    changed = _patched(_SHAPE, predecessor, [SetValueObject(("origin",), replacement)])

    replacement["city"] = "Alta"

    assert changed["entries"] is predecessor["entries"]
    assert changed["origin"] == {"city": "Bergen"}
    assert predecessor["origin"] == {"city": "Oslo"}


def test_patch_treats_a_non_object_intermediate_as_an_empty_object() -> None:
    assert _patched(
        _SHAPE,
        {"origin": "not-an-object"},
        [SetScalar(("origin", "city"), Present("Oslo"))],
    ) == {"origin": {"city": "Oslo"}}


def test_a_patch_whose_kind_contradicts_its_member_is_refused_both_ways() -> None:
    # The pairing is exclusive both ways. Applying either mismatch would build a
    # document the same shape reads back as invalid stored data — a leaf holding an
    # object, or an occurrence holding a scalar.
    with pytest.raises(ValueError, match="SetValueObject"):
        _patched(_SHAPE, {}, [SetScalar(("origin",), Present("Oslo"))])
    with pytest.raises(ValueError, match="SetScalar"):
        _patched(_SHAPE, {}, [SetValueObject(("day",), {})])


@pytest.mark.parametrize("presence", [NULL, MISSING], ids=["null", "missing"])
def test_a_leaf_patch_of_any_presence_at_an_occurrence_is_refused(presence: object) -> None:
    # Exclusive pairing holds whatever the leaf patch carries: JSON null and
    # removal at an occurrence's path are occurrence writes a SetValueObject states,
    # so neither is applied as if the path named a leaf.
    with pytest.raises(ValueError, match="names an occurrence; use SetValueObject"):
        prepare_patches(_SHAPE, [SetScalar(("origin",), cast("Any", presence))])


def test_one_prepared_patch_sequence_applies_to_every_document_and_shares_its_values() -> None:
    # Preparation resolves and encodes once, independently of any document, so
    # every document it applies to holds the very values it prepared, and every
    # key outside the patched paths — unknown ones included — stays as stored.
    replacement = {"city": "Bergen"}
    prepared = prepare_patches(
        _SHAPE,
        [
            SetScalar(("day",), Present(dt.date(2026, 1, 15))),
            SetValueObject(("origin",), replacement),
        ],
    )
    first = {"flag": True, "origin": {"city": "Oslo", "sealNumber": "S-1"}, "legacy": 1}
    second = {"origin": None, "entries": [{"kind": "home"}]}

    patched = [apply_prepared_patches(document, prepared) for document in (first, second)]

    assert patched[0] == {
        "flag": True,
        "origin": {"city": "Bergen"},
        "legacy": 1,
        "day": "2026-01-15",
    }
    assert patched[1] == {
        "origin": {"city": "Bergen"},
        "entries": [{"kind": "home"}],
        "day": "2026-01-15",
    }
    assert patched[0]["origin"] is patched[1]["origin"] is prepared[1].value
    assert patched[0]["day"] is prepared[0].value
    replacement["city"] = "Alta"
    assert prepared[1].value == {"city": "Bergen"}


def test_a_prepared_removal_deletes_only_its_own_key() -> None:
    (removal,) = prepare_patches(_SHAPE, [SetScalar(("flag",), MISSING)])
    assert removal.removes
    assert apply_prepared_patches({"flag": True, "legacy": 1}, (removal,)) == {"legacy": 1}


def test_assigned_members_map_each_top_level_patch_to_its_shared_value_in_patch_order() -> None:
    prepared = prepare_patches(
        _SHAPE,
        [
            SetValueObject(("origin",), {"city": "Bergen"}),
            SetScalar(("flag",), NULL),
            SetScalar(("day",), Present(dt.date(2026, 1, 15))),
        ],
    )
    members = assigned_members(prepared)
    assert list(members.items()) == [
        ("origin", {"city": "Bergen"}),
        ("day", "2026-01-15"),
    ]
    assert members["origin"] is prepared[0].value
    assert assigned_members(prepared) is not members


_MERGED_ROOTS: list[dict[str, object]] = [
    {},
    {"flag": True, "legacy": {"nested": [1]}, "entries": [{"kind": "home", "extra": 1}]},
    {"origin": {"city": "Oslo", "sealNumber": "S-1"}, "day": "2025-01-01", "newerKey": None},
]

_MERGED_PATCHES: list[list[DocumentPatch]] = [
    [SetScalar(("day",), Present(dt.date(2026, 1, 15)))],
    [SetScalar(("flag",), NULL), SetValueObject(("origin",), None)],
    [SetValueObject(("entries",), []), SetValueObject(("origin",), {"city": "Bergen"})],
    [
        SetScalar(("flag",), Present(False)),
        SetScalar(("day",), NULL),
        SetValueObject(("origin",), {}),
        SetValueObject(("entries",), [{"kind": "work"}]),
    ],
]


@pytest.mark.parametrize("patches", _MERGED_PATCHES)
@pytest.mark.parametrize("root", _MERGED_ROOTS)
def test_merging_assigned_members_into_an_object_root_applies_the_prepared_patches(
    root: dict[str, object], patches: list[DocumentPatch]
) -> None:
    prepared = prepare_patches(_SHAPE, patches)
    removed = removable_members(prepared)
    kept = {name: value for name, value in root.items() if name not in removed}
    assert {**kept, **assigned_members(prepared)} == apply_prepared_patches(root, prepared)


def test_assigned_members_refuse_a_nested_path() -> None:
    nested = prepare_patches(_SHAPE, [SetScalar(("origin", "city"), Present("Oslo"))])
    with pytest.raises(ValueError, match="assigned members are top-level"):
        assigned_members(nested)


def test_a_patch_giving_a_single_member_no_value_removes_its_key() -> None:
    prepared = prepare_patches(
        _SHAPE,
        [
            SetScalar(("flag",), NULL),
            SetScalar(("day",), MISSING),
            SetValueObject(("origin",), None),
            SetValueObject(("entries",), None),
        ],
    )
    assert [(patch.value, patch.removes, patch.nullable) for patch in prepared] == [
        (None, True, True),
        (None, True, True),
        (None, True, True),
        ((), False, False),
    ]
    assert assigned_members(prepared) == {"entries": ()}


def test_removable_members_name_every_nullable_single_member_assigned_in_patch_order() -> None:
    shape = MemberShape(
        members=(
            ScalarDefinition("required", INT32, False),
            ScalarDefinition("optional", INT32, True),
            ScalarDefinition("tags", STRING, False, Multiplicity.MANY),
            OccurrenceDefinition("origin", Multiplicity.ONE, True, _ORIGIN.member_shape),
        )
    )
    prepared = prepare_patches(
        shape,
        [
            SetValueObject(("origin",), {"city": "Oslo"}),
            SetScalar(("tags",), NULL),
            SetScalar(("required",), Present(1)),
            SetScalar(("optional",), Present(2)),
        ],
    )
    # A nullable member is removed before the merge whether or not this
    # assignment gives it a value, so every row assigning it removes alike.
    assert removable_members(prepared) == ("origin", "optional")
    assert removable_members(prepare_patches(shape, [SetScalar(("required",), Present(1))])) == ()


# --------------------------------------------------------------------------- #
# Persisted document equality                                                  #
# --------------------------------------------------------------------------- #
@pytest.mark.parametrize(
    ("left", "right"),
    [
        ({"a": 1, "b": [1, 2]}, {"b": [1, 2], "a": 1}),
        ({"x": 1}, {"x": 1.0}),
        ({"x": None}, {"x": None}),
        ([], ()),
        ({"x": {"unknown": "kept"}}, {"x": {"unknown": "kept"}}),
        ({"x": -0.0}, {"x": 0}),
    ],
    ids=["member-order", "integral-number", "null", "array-carriers", "unknown-keys", "zero"],
)
def test_documents_persisting_the_same_content_are_equal(left: object, right: object) -> None:
    assert persisted_document_equal(left, right)
    assert persisted_document_equal(FrozenMap({"doc": left}), {"doc": right})


@pytest.mark.parametrize(
    ("left", "right"),
    [
        ({}, {"x": None}),
        ([1, 2], [2, 1]),
        ({"x": True}, {"x": 1}),
        ({"x": "1"}, {"x": 1}),
        ({"x": {"city": "Oslo"}}, {"x": {"city": "Oslo", "sealNumber": "S-1"}}),
        ({"x": [{"label": "a"}]}, {"x": [{"label": "a"}, {"label": "a"}]}),
        ({"x": None}, {"x": []}),
        ({"a": 1}, {"b": 1}),
        (["a", "b"], ["a", "c"]),
        (["1"], [1]),
        ({"x": [True]}, {"x": [False]}),
        ({"x": []}, {"x": {}}),
    ],
    ids=[
        "presence",
        "array-order",
        "boolean-number",
        "string-number",
        "unknown-key",
        "array-length",
        "null-empty",
        "member-names",
        "array-strings",
        "array-string-number",
        "booleans",
        "array-object",
    ],
)
def test_documents_differing_in_any_persisted_content_are_unequal(
    left: object, right: object
) -> None:
    assert not persisted_document_equal(left, right)
    assert not persisted_document_equal(right, left)


@pytest.mark.parametrize(
    ("left", "right"),
    [
        ({"flag": None, "entries": []}, {}),
        ({"origin": {"city": None}}, {"origin": {}}),
        ({"entries": None}, {"entries": []}),
        ({"entries": [{"kind": "a", "price": None}]}, {"entries": [{"kind": "a"}]}),
        ({"unknown": {"x": None}}, {"unknown": {"x": None}}),
        ({"origin": "x", "entries": "y"}, {"origin": "x", "entries": "y"}),
    ],
    ids=[
        "null-missing",
        "nested-null-missing",
        "null-many",
        "element-null-missing",
        "undeclared",
        "wrong-kind",
    ],
)
def test_declared_members_compare_by_value_under_a_shape(left: object, right: object) -> None:
    assert persisted_document_equal(left, right, _SHAPE)
    assert persisted_document_equal(right, left, _SHAPE)


@pytest.mark.parametrize(
    ("left", "right"),
    [
        ({"unknown": None}, {}),
        ({"origin": {"city": None, "unknown": 1}}, {"origin": {"city": None}}),
        ({"entries": [{"kind": "a", "x": 1}]}, {"entries": [{"kind": "a", "x": 2}]}),
        ({"origin": None}, {"origin": {}}),
        ({"flag": False}, {}),
        ({"origin": "x"}, {"origin": {}}),
        ({"entries": "x"}, {"entries": []}),
    ],
    ids=[
        "undeclared-presence",
        "nested-undeclared",
        "element-undeclared",
        "one-empty",
        "value",
        "one-wrong-kind",
        "many-wrong-kind",
    ],
)
def test_undeclared_keys_and_values_still_differ_under_a_shape(left: object, right: object) -> None:
    assert not persisted_document_equal(left, right, _SHAPE)
    assert not persisted_document_equal(right, left, _SHAPE)


def test_a_containment_candidate_nests_each_leaf_at_its_path() -> None:
    assert encode_candidate(
        [(("geo", "country"), STRING, "SE"), (("geo", "zone"), INT32, 2), (("kind",), STRING, "a")]
    ) == {"geo": {"country": "SE", "zone": 2}, "kind": "a"}
    assert encode_candidate([((), STRING, "a")]) == "a"


def test_an_occurrence_column_compares_under_its_occurrence() -> None:
    entries = _SHAPE.member("entries")
    assert isinstance(entries, OccurrenceDefinition)
    assert persisted_document_equal(None, [], entries)
    assert persisted_document_equal([{"kind": "a", "price": None}], [{"kind": "a"}], entries)
    assert not persisted_document_equal([{"kind": "a"}], [{"kind": "a"}, {}], entries)


def test_a_value_no_document_can_store_is_refused_rather_than_compared() -> None:
    with pytest.raises(TypeError, match="is not a stored document value"):
        persisted_document_equal({"x": object()}, {"x": 1})


def test_retained_numbers_compare_by_the_meaning_they_are_stored_with() -> None:
    retained = loads('{"x": 0.10000000000000001, "y": 1e999, "z": 0.25}')
    assert retained == {"x": 0.1, "y": 0.0, "z": 0.25}  # host projections agree
    assert not persisted_document_equal(retained, {"x": 0.1, "y": 0.0, "z": 0.25})
    assert persisted_document_equal(
        retained, loads('{"z": 0.250, "y": 1E+999, "x": 1.0000000000000001e-1}')
    )


def test_equality_walks_documents_deeper_than_the_interpreter_recursion_limit() -> None:
    depth = sys.getrecursionlimit() + 100
    left: object = 1
    right: object = 1.0
    for _ in range(depth):
        left, right = {"n": left}, [right]
    assert not persisted_document_equal(left, {"n": right})
    nested_left: object = "leaf"
    nested_right: object = "leaf"
    for _ in range(depth):
        nested_left, nested_right = {"n": nested_left}, {"n": nested_right}
    assert persisted_document_equal(nested_left, nested_right)


def test_a_returned_document_is_immutable_and_shares_no_mutable_input_state() -> None:
    stored: dict[str, object] = {"origin": {"city": "Oslo"}, "entries": [{"kind": "home"}]}
    patched = _patched(_SHAPE, stored, [SetScalar(("flag",), Present(False))])
    cast("dict[str, object]", stored["origin"])["city"] = "Bergen"
    cast("list[dict[str, object]]", stored["entries"])[0]["kind"] = "work"
    assert patched == {"origin": {"city": "Oslo"}, "entries": [{"kind": "home"}], "flag": False}
    with pytest.raises(TypeError):
        cast("dict[str, object]", patched)["flag"] = True
    with pytest.raises(TypeError):
        cast("dict[str, object]", patched["origin"])["city"] = "Tromso"

    origin = {"city": "Oslo"}
    encoded = encoded_document(_SHAPE, {"origin": origin})
    with pytest.raises(TypeError):
        cast("dict[str, object]", encoded["origin"])["city"] = "Bergen"
    assert origin == {"city": "Oslo"}
    answered, _findings = _read_member(_SHAPE, {"origin": origin}, "origin")
    cast("dict[str, object]", answered)["city"] = "Tromso"
    assert origin == {"city": "Oslo"}
    replaced = _patched(_SHAPE, {}, [SetValueObject(("origin",), origin)])
    origin["city"] = "Alta"
    assert replaced["origin"] == {"city": "Oslo"}
    assert origin == {"city": "Alta"}

    payload: list[object] = [{"value": 1}]
    encoded_payload = encoded_document(_one_leaf(JSON), {"leaf": payload})
    cast("dict[str, object]", payload[0])["value"] = 2
    assert encoded_payload == {"leaf": ({"value": 1},)}


def test_immutable_codec_outputs_compose_through_decode_compare_and_patch() -> None:
    encoded = encoded_document(
        _SHAPE,
        {"origin": {"city": "Oslo"}, "entries": ({"kind": "home"},)},
    )

    assert _read_member(_SHAPE, encoded, "origin") == ({"city": "Oslo"}, ())
    assert reduce_declared_members(_SHAPE, encoded) == {
        "flag": None,
        "day": None,
        "origin": {"city": "Oslo"},
        "entries": [{"kind": "home", "price": None}],
    }
    assert _decoded(_SHAPE, encoded) == DecodedMember(
        Present({"origin": {"city": "Oslo"}, "entries": [{"kind": "home"}]})
    )
    assert _patched(_SHAPE, encoded, [SetScalar(("flag",), Present(True))]) == {
        "flag": True,
        "origin": {"city": "Oslo"},
        "entries": [{"kind": "home"}],
    }


# --------------------------------------------------------------------------- #
# The Metadata-side shape                                                      #
# --------------------------------------------------------------------------- #


class Origin(ValueObject):
    city: Attr[str | None]


class Profile(ValueObject):
    flag: Attr[bool | None]
    origin: Attr[Origin | None]


class Holder(Entity, table="holder", namespace="parallax.test"):
    id: Attr[int] = attr(primary_key=True)
    profile: Attr[Profile | None]


def test_a_compiled_occurrence_yields_the_same_shape_as_its_declaration() -> None:
    # The two builders read the same declared facts through different vocabularies —
    # plain names on a declaration, identities on accepted Metadata — so the one place
    # that difference is unwound has to answer identically for both.
    (entity,) = DomainModel(Holder).entities
    (occurrence,) = entity.declared.value_objects
    assert occurrence_shape(occurrence) is occurrence.document_shape
    assert occurrence_shape(occurrence) == MemberShape(
        members=(
            ScalarDefinition(name="flag", type=BOOLEAN, nullable=True),
            OccurrenceDefinition(
                name="origin",
                multiplicity=Multiplicity.ONE,
                nullable=True,
                shape=MemberShape(
                    members=(ScalarDefinition(name="city", type=STRING, nullable=True),)
                ),
            ),
        )
    )
    assert (
        occurrence_shape(occurrence)
        == (
            ValueObjectShapeDeclaration(
                key=ValueObjectShapeKey(),
                attributes=(
                    ValueObjectAttributeDeclaration(name="flag", type=BOOLEAN, nullable=True),
                ),
                value_objects=(
                    NestedValueObjectOccurrenceDeclaration(
                        name="origin",
                        shape=ValueObjectShapeDeclaration(
                            key=ValueObjectShapeKey(),
                            attributes=(
                                ValueObjectAttributeDeclaration(
                                    name="city", type=STRING, nullable=True
                                ),
                            ),
                        ),
                        nullable=True,
                    ),
                ),
            )
        ).member_shape
    )


def test_a_shape_over_no_members_encodes_the_empty_document() -> None:
    # An Entity declaring the layout but no document-resident member still
    # carries a document: the Structured Column is NOT NULL and the empty object
    # is what a row with nothing inside it holds (m-storage-layout).
    assert encoded_document(MemberShape(members=()), {}) == {}
