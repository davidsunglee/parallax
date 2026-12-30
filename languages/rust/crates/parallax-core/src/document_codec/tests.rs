use super::{
    DocumentValue, FieldValue, Finding, FindingKind, Refusal, RefusalKind, Rejected,
    StoredValuePathStep, same_json,
};
use crate::value::Value;
use crate::wire::LiteralRefusal;
use crate::{
    AttributeDeclaration, DomainModel, EntityDeclaration, EntityIdentity, FieldPosition,
    FieldShape, Multiplicity, NestedValueObjectOccurrence, NeutralType, Numeric,
    PrimaryKeyGeneration, ValueObjectAttributeDeclaration, ValueObjectDeclaration,
    ValueObjectOccurrence, ValueObjectSource, WireFieldInput, WireInputs, form_model,
};

fn leaf(
    name: &'static str,
    neutral_type: NeutralType,
    nullable: bool,
) -> ValueObjectAttributeDeclaration {
    ValueObjectAttributeDeclaration::new(name, neutral_type, nullable, Multiplicity::One)
}

fn inline(
    attributes: impl IntoIterator<Item = ValueObjectAttributeDeclaration>,
    nested: impl IntoIterator<Item = NestedValueObjectOccurrence>,
) -> ValueObjectSource {
    ValueObjectSource::Inline(Box::new(ValueObjectDeclaration::new(attributes, nested)))
}

/// `Address { street, unit?, price: numeric(9, 2)?, floor: i32?, geo:
/// Option<Geo { lat, lon }>, phones: Vec<Phone { kind?, number }> }`.
fn address() -> ValueObjectSource {
    let numeric = NeutralType::numeric(9, 2).unwrap();
    inline(
        [
            leaf("street", NeutralType::String, false),
            leaf("unit", NeutralType::String, true),
            leaf("price", numeric, true),
            leaf("floor", NeutralType::Int32, true),
        ],
        [
            NestedValueObjectOccurrence::new(
                "geo",
                Multiplicity::One,
                true,
                inline(
                    [
                        leaf("lat", NeutralType::Float64, false),
                        leaf("lon", NeutralType::Float64, false),
                    ],
                    [],
                ),
            ),
            NestedValueObjectOccurrence::new(
                "phones",
                Multiplicity::Many,
                false,
                inline(
                    [
                        leaf("kind", NeutralType::String, true),
                        leaf("number", NeutralType::String, false),
                    ],
                    [],
                ),
            ),
        ],
    )
}

fn model() -> DomainModel {
    form_model(vec![
        EntityDeclaration::new(EntityIdentity::new(None, "Customer"))
            .table(Some("customers"))
            .attributes([
                AttributeDeclaration::new("id", NeutralType::Int64, None)
                    .primary_key(Some(PrimaryKeyGeneration::ApplicationAssigned)),
                AttributeDeclaration::new("tags", NeutralType::Int32, None)
                    .multiplicity(Multiplicity::Many),
            ])
            .value_objects([
                ValueObjectOccurrence::new("address", None, Multiplicity::One, false, address()),
                ValueObjectOccurrence::new("billing", None, Multiplicity::One, true, address()),
            ]),
    ])
    .unwrap()
}

const ID: usize = 0;
const TAGS: usize = 1;
const ADDRESS: usize = 2;
const BILLING: usize = 3;

fn shape(model: &DomainModel, field: usize) -> &FieldShape {
    entity_shape(model, "Customer", field)
}

fn entity_shape<'m>(model: &'m DomainModel, entity: &'static str, field: usize) -> &'m FieldShape {
    model
        .entity(&EntityIdentity::new(None, entity))
        .unwrap()
        .mapping()
        .unwrap()
        .shape(FieldPosition::new(field))
}

/// A `Sample` holding one scalar collection of each of `SAMPLED`'s types,
/// in its order, after its key.
fn sampled() -> DomainModel {
    let key = AttributeDeclaration::new("id", NeutralType::Int64, None)
        .primary_key(Some(PrimaryKeyGeneration::ApplicationAssigned));
    let collections = SAMPLED
        .iter()
        .enumerate()
        .map(|(index, (neutral_type, _))| {
            AttributeDeclaration::new(format!("s{index}"), *neutral_type, None)
                .multiplicity(Multiplicity::Many)
        });
    form_model(vec![
        EntityDeclaration::new(EntityIdentity::new(None, "Sample"))
            .table(Some("samples"))
            .attributes(std::iter::once(key).chain(collections)),
    ])
    .unwrap()
}

/// Each Neutral Type with a collection of its values in their canonical
/// Wire spellings.
const SAMPLED: [(NeutralType, &str); 12] = [
    (NeutralType::Boolean, "[true,false]"),
    (NeutralType::Int32, "[1,-2]"),
    (NeutralType::Int64, "[9007199254740993]"),
    (NeutralType::Float32, "[1.5]"),
    (NeutralType::Float64, "[0.1,-2]"),
    (NeutralType::String, r#"["a\"\\\n\r\t\u0001é"]"#),
    (NeutralType::Bytes, r#"["0aff"]"#),
    (NeutralType::Date, r#"["2024-02-29"]"#),
    (NeutralType::Time, r#"["09:30:00"]"#),
    (NeutralType::Timestamp, r#"["2024-02-29T09:30:00.000000Z"]"#),
    (
        NeutralType::Uuid,
        r#"["123e4567-e89b-12d3-a456-426614174000"]"#,
    ),
    (NeutralType::String, "[]"),
];

fn text(value: &str) -> Value {
    Value::String(value.to_owned())
}

fn phone(kind: Option<&str>, number: &str) -> DocumentValue {
    DocumentValue::new([
        FieldValue::Scalar(kind.map_or(Value::Null, text)),
        FieldValue::Scalar(text(number)),
    ])
}

#[test]
fn a_missing_key_and_a_null_decode_alike_and_an_undeclared_key_is_kept_as_text() {
    let model = model();
    let stored = r#"{"floor": 3, "geo": null, "legacy": {"a": [1, "}"]}, "phones": [{"number": "555-0100", "x": true}], "street": "350 Fifth Ave", "unit": null}"#;
    let decoded = shape(&model, ADDRESS).decode(Some(stored)).unwrap();
    let FieldValue::Document(Some(address)) = &decoded else {
        panic!("{decoded:?}")
    };
    let declared = DocumentValue::new([
        FieldValue::Scalar(text("350 Fifth Ave")),
        FieldValue::Scalar(Value::Null),
        FieldValue::Scalar(Value::Null),
        FieldValue::Scalar(Value::Int32(3)),
        FieldValue::Document(None),
        FieldValue::Documents(Box::new([phone(None, "555-0100")])),
    ]);
    assert!(address.eq_ignoring_undeclared(&declared));
    assert_ne!(*address, declared);
    let encoded = shape(&model, ADDRESS).encode(&decoded).unwrap();
    assert_eq!(
        encoded,
        r#"{"street":"350 Fifth Ave","floor":3,"phones":[{"number":"555-0100","x":true}],"legacy":{"a": [1, "}"]}}"#
    );
    assert_eq!(
        shape(&model, ADDRESS).decode(Some(&encoded)).unwrap(),
        decoded
    );
}

#[test]
fn encoding_writes_each_field_with_a_value_in_shape_order_and_every_collection() {
    let model = model();
    let address = FieldValue::Document(Some(DocumentValue::new([
        FieldValue::Scalar(text("a \"quoted\"\n street")),
        FieldValue::Scalar(Value::Null),
        FieldValue::Scalar(Value::Numeric(Numeric::from_i128(700, 2))),
        FieldValue::Scalar(Value::Null),
        FieldValue::Document(Some(DocumentValue::new([
            FieldValue::Scalar(Value::Float64(51.5)),
            FieldValue::Scalar(Value::Float64(-0.1)),
        ]))),
        FieldValue::Documents(Box::new([])),
    ])));
    let encoded = shape(&model, ADDRESS).encode(&address).unwrap();
    assert_eq!(
        encoded,
        r#"{"street":"a \"quoted\"\n street","price":"7.00","geo":{"lat":51.5,"lon":-0.1},"phones":[]}"#
    );
    assert_eq!(shape(&model, ADDRESS).decode(Some(&encoded)), Ok(address));
    assert_eq!(
        shape(&model, BILLING).encode(&FieldValue::Document(None)),
        None
    );
    let tags = FieldValue::Scalars(Box::new([Value::Int32(2), Value::Int32(1)]));
    assert_eq!(shape(&model, TAGS).encode(&tags).as_deref(), Some("[2,1]"));
}

#[test]
fn a_column_with_no_document_holds_no_value_or_an_empty_collection() {
    let model = model();
    assert_eq!(
        shape(&model, BILLING).decode(None),
        Ok(FieldValue::Document(None))
    );
    assert_eq!(
        shape(&model, TAGS).decode(None),
        Ok(FieldValue::Scalars(Box::new([])))
    );
    assert_eq!(
        shape(&model, ADDRESS).decode(None),
        Err(vec![Finding {
            kind: FindingKind::RequiredMemberAbsent,
            path: Box::new([]),
            rejected: Rejected::Missing,
        }])
    );
}

fn at(kind: FindingKind, path: &[StoredValuePathStep], rejected: Rejected) -> Finding {
    Finding {
        kind,
        path: path.into(),
        rejected,
    }
}

fn field(name: &str) -> StoredValuePathStep {
    StoredValuePathStep::Field(name.into())
}

fn json(text: &str) -> Rejected {
    Rejected::Json(text.into())
}

#[test]
fn every_position_that_contradicts_the_shape_is_one_finding_at_its_path_in_shape_order() {
    let model = model();
    let stored = r#"{"phones": [{"kind": null}, {"number": null}], "geo": "51.5,-0.1", "floor": 7.5, "price": "7.0", "unit": 4}"#;
    assert_eq!(
        shape(&model, ADDRESS).decode(Some(stored)),
        Err(vec![
            at(
                FindingKind::RequiredMemberAbsent,
                &[field("street")],
                Rejected::Missing
            ),
            at(FindingKind::LeafUndecodable, &[field("unit")], json("4")),
            at(
                FindingKind::LeafUndecodable,
                &[field("price")],
                json("\"7.0\"")
            ),
            at(FindingKind::LeafUndecodable, &[field("floor")], json("7.5")),
            at(
                FindingKind::OneWrongKind,
                &[field("geo")],
                json("\"51.5,-0.1\"")
            ),
            at(
                FindingKind::RequiredMemberAbsent,
                &[
                    field("phones"),
                    StoredValuePathStep::Index(0),
                    field("number")
                ],
                Rejected::Missing
            ),
            at(
                FindingKind::RequiredMemberNull,
                &[
                    field("phones"),
                    StoredValuePathStep::Index(1),
                    field("number")
                ],
                Rejected::Null
            ),
        ])
    );
}

#[test]
fn a_collection_of_anything_but_objects_is_one_finding_and_no_element_is_judged() {
    let model = model();
    let stored = r#"{"street": "s", "phones": [{"number": 5}, 7]}"#;
    assert_eq!(
        shape(&model, ADDRESS).decode(Some(stored)),
        Err(vec![at(
            FindingKind::ManyWrongKind,
            &[field("phones")],
            json(r#"[{"number": 5}, 7]"#)
        )])
    );
    assert_eq!(
        shape(&model, ADDRESS).decode(Some("[]")),
        Err(vec![at(FindingKind::OneWrongKind, &[], json("[]"))])
    );
    assert_eq!(
        shape(&model, ADDRESS).decode(Some(r#"{"street": 5, "city" 1}"#)),
        Err(vec![at(
            FindingKind::OneWrongKind,
            &[],
            json(r#"{"street": 5, "city" 1}"#)
        )])
    );
}

#[test]
fn a_scalar_collection_reports_every_failing_element_and_publishes_none() {
    let model = model();
    assert_eq!(
        shape(&model, TAGS).decode(Some(r#"[1, "2", null, 4]"#)),
        Err(vec![
            at(
                FindingKind::LeafUndecodable,
                &[StoredValuePathStep::Index(1)],
                json("\"2\"")
            ),
            at(
                FindingKind::LeafUndecodable,
                &[StoredValuePathStep::Index(2)],
                Rejected::Null
            ),
        ])
    );
    assert_eq!(
        shape(&model, TAGS).decode(Some(r#"{"a": 1}"#)),
        Err(vec![at(
            FindingKind::LeafUndecodable,
            &[],
            json(r#"{"a": 1}"#)
        )])
    );
}

#[test]
fn escaped_text_and_undeclared_keys_survive_a_round_trip() {
    let model = model();
    let stored = r#"{"street": "\u00e9\ud83d\ude00\"\\", "phones": [], "k\"ey": "v\n"}"#;
    let decoded = shape(&model, ADDRESS).decode(Some(stored)).unwrap();
    let FieldValue::Document(Some(address)) = &decoded else {
        panic!("{decoded:?}")
    };
    assert_eq!(address.fields()[0], FieldValue::Scalar(text("é😀\"\\")));
    let encoded = shape(&model, ADDRESS).encode(&decoded).unwrap();
    assert_eq!(
        shape(&model, ADDRESS).decode(Some(&encoded)).unwrap(),
        decoded
    );
}

fn refused(path: &[StoredValuePathStep], kind: RefusalKind) -> Refusal {
    Refusal {
        path: path.into(),
        kind,
    }
}

/// Wire input as preparation judges it: its names, then its values.
fn wire(shape: &FieldShape, input: WireFieldInput) -> Result<FieldValue, Refusal> {
    shape
        .positioned(input)
        .and_then(|positioned| shape.authored(positioned))
}

#[test]
fn wire_input_is_judged_against_the_shape_names_before_values() {
    let model = model();
    let address = |fields: Vec<(&str, WireFieldInput)>| {
        WireFieldInput::ValueObject(
            fields
                .into_iter()
                .fold(WireInputs::default(), |inputs, (name, input)| {
                    inputs.set(name, input)
                }),
        )
    };
    assert_eq!(
        wire(
            shape(&model, ADDRESS),
            address(vec![
                ("street", "s".into()),
                ("phones", vec![address(vec![("number", "1".into())])].into()),
            ])
        ),
        Ok(FieldValue::Document(Some(DocumentValue::new([
            FieldValue::Scalar(text("s")),
            FieldValue::Scalar(Value::Null),
            FieldValue::Scalar(Value::Null),
            FieldValue::Scalar(Value::Null),
            FieldValue::Document(None),
            FieldValue::Documents(Box::new([phone(None, "1")])),
        ]))))
    );
    assert_eq!(
        wire(
            shape(&model, ADDRESS),
            address(vec![("floor", "x".into()), ("color", 1.into())])
        ),
        Err(refused(&[], RefusalKind::NameUndeclared("color".into())))
    );
    assert_eq!(
        wire(shape(&model, ADDRESS), address(vec![("unit", "u".into())])),
        Err(refused(
            &[field("street")],
            RefusalKind::RequiredAttributeMissing
        ))
    );
    assert_eq!(
        wire(shape(&model, ADDRESS), "New York".into()),
        Err(refused(&[], RefusalKind::ValueTypeMismatch))
    );
    assert_eq!(
        wire(shape(&model, ADDRESS), Value::Null.into()),
        Err(refused(&[], RefusalKind::RequiredValueObjectMissing))
    );
    assert_eq!(
        wire(shape(&model, BILLING), Value::Null.into()),
        Ok(FieldValue::Document(None))
    );
    assert_eq!(
        wire(
            shape(&model, TAGS),
            vec![WireFieldInput::from(1), Value::Null.into()].into()
        ),
        Err(refused(
            &[StoredValuePathStep::Index(1)],
            RefusalKind::RequiredAttributeMissing
        ))
    );
    assert_eq!(
        wire(
            shape(&model, ADDRESS),
            address(vec![("street", "s".into()), ("floor", "x".into())])
        ),
        Err(refused(
            &[field("floor")],
            RefusalKind::Inadmissible(NeutralType::Int32, LiteralRefusal::TypeMismatch)
        ))
    );
    assert_eq!(
        wire(
            shape(&model, ADDRESS),
            address(vec![("street", "s".into()), ("floor", address(vec![]))])
        ),
        Err(refused(
            &[field("floor")],
            RefusalKind::Inadmissible(NeutralType::Int32, LiteralRefusal::TypeMismatch)
        ))
    );
}

#[test]
fn a_typed_value_is_admitted_leaf_by_leaf() {
    let model = model();
    let tags = |float: f64| {
        FieldValue::Document(Some(DocumentValue::new([
            FieldValue::Scalar(text("s")),
            FieldValue::Scalar(Value::Null),
            FieldValue::Scalar(Value::Numeric(Numeric::from_i128(7, 0))),
            FieldValue::Scalar(Value::Null),
            FieldValue::Document(Some(DocumentValue::new([
                FieldValue::Scalar(Value::Float64(float)),
                FieldValue::Scalar(Value::Float64(0.0)),
            ]))),
            FieldValue::Documents(Box::new([])),
        ])))
    };
    let FieldValue::Document(Some(admitted)) = shape(&model, ADDRESS).admitted(tags(1.0)).unwrap()
    else {
        panic!()
    };
    assert_eq!(
        admitted.fields()[2],
        FieldValue::Scalar(Value::Numeric(Numeric::from_i128(700, 2)))
    );
    assert_eq!(
        shape(&model, ADDRESS).admitted(tags(f64::NAN)),
        Err(refused(
            &[field("geo"), field("lat")],
            RefusalKind::Inadmissible(NeutralType::Float64, LiteralRefusal::OutOfSpace)
        ))
    );
}

#[test]
fn every_neutral_type_decodes_from_its_canonical_spelling_and_encodes_to_it() {
    let model = sampled();
    for (index, (_, stored)) in SAMPLED.iter().enumerate() {
        let shape = entity_shape(&model, "Sample", index + 1);
        let decoded = shape.decode(Some(stored)).unwrap();
        assert_eq!(shape.encode(&decoded).as_deref(), Some(*stored));
    }
}

#[test]
fn a_leaf_spelled_otherwise_than_its_type_or_its_canonical_form_is_undecodable() {
    let model = sampled();
    let failing = |field: usize, stored: &str| {
        entity_shape(&model, "Sample", field)
            .decode(Some(stored))
            .unwrap_err()
    };
    let element = |rejected: &str| {
        vec![at(
            FindingKind::LeafUndecodable,
            &[StoredValuePathStep::Index(0)],
            json(rejected),
        )]
    };
    assert_eq!(failing(1, "[tru]"), element("tru"));
    assert_eq!(failing(1, "[fals]"), element("fals"));
    assert_eq!(failing(2, "[[1]]"), element("[1]"));
    assert_eq!(failing(2, "[01]"), element("01"));
    assert_eq!(failing(4, "[16777217]"), element("16777217"));
    assert_eq!(failing(4, "[1048576.3]"), element("1048576.3"));
    assert_eq!(
        failing(5, "[0.10000000000000001]"),
        element("0.10000000000000001")
    );
    assert_eq!(failing(5, "[-0.0]"), element("-0.0"));
    assert_eq!(failing(8, r#"["2024-2-29"]"#), element(r#""2024-2-29""#));
    assert_eq!(
        failing(2, "[1 2]"),
        vec![at(FindingKind::LeafUndecodable, &[], json("[1 2]"))]
    );
}

#[test]
fn a_leaf_decodes_from_every_spelling_of_its_canonical_value() {
    let model = sampled();
    let decoded = |field: usize, stored: &str| {
        entity_shape(&model, "Sample", field)
            .decode(Some(stored))
            .unwrap()
    };
    assert_eq!(
        decoded(3, "[1e3,1.0,-0]"),
        FieldValue::Scalars([Value::Int64(1000), Value::Int64(1), Value::Int64(0)].into())
    );
    assert_eq!(
        decoded(5, "[0.10,1E-1,2e1]"),
        FieldValue::Scalars(
            [
                Value::Float64(0.1),
                Value::Float64(0.1),
                Value::Float64(20.0)
            ]
            .into()
        )
    );
    assert_eq!(
        decoded(8, r#"["\u0032024-02-29"]"#),
        decoded(8, r#"["2024-02-29"]"#)
    );
}

/// Halfway between `1048576.2` and `1048576.3`, and exactly a binary32.
const BINARY32_TIE: f32 = 1_048_576.0 + 0.25;

/// Halfway between `562949953421312.2` and `562949953421312.3`, and exactly
/// a binary64.
const BINARY64_TIE: f64 = 562_949_953_421_312.0 + 0.25;

/// 2^-96, whose nearest number at its fewest digits, `1.2621774e-29`, reads
/// back as the binary32 below it: a power of two rounds from a narrower
/// interval below than above.
const BINARY32_POWER_OF_TWO: f32 = 1.262_177_5e-29;

/// 2^-24, whose nearest number at its fewest digits is a tie that the even
/// digit, `5.960464477539062e-8`, settles toward the binary64 below it.
const BINARY64_POWER_OF_TWO: f64 = 5.960_464_477_539_063e-8;

#[test]
fn a_float_encodes_as_its_fewest_digits_and_a_tie_between_two_as_the_even_one() {
    let model = sampled();
    let encoded = |field: usize, values: Vec<Value>| {
        entity_shape(&model, "Sample", field).encode(&FieldValue::Scalars(values.into()))
    };
    assert_eq!(
        encoded(
            4,
            [BINARY32_TIE, BINARY32_POWER_OF_TWO]
                .map(Value::Float32)
                .into()
        )
        .as_deref(),
        Some("[1048576.2,0.000000000000000000000000000012621775]")
    );
    assert_eq!(
        encoded(
            5,
            [BINARY64_TIE, 20.0, 1e-7, 0.0, -2.5, BINARY64_POWER_OF_TWO]
                .map(Value::Float64)
                .into()
        )
        .as_deref(),
        Some("[562949953421312.2,20,0.0000001,0,-2.5,0.00000005960464477539063]")
    );
    assert_eq!(
        entity_shape(&model, "Sample", 4)
            .decode(Some("[1048576.2,0.000000000000000000000000000012621775]")),
        Ok(FieldValue::Scalars(
            [BINARY32_TIE, BINARY32_POWER_OF_TWO]
                .map(Value::Float32)
                .into()
        ))
    );
    assert_eq!(
        entity_shape(&model, "Sample", 5).decode(Some("[5.960464477539063e-8]")),
        Ok(FieldValue::Scalars(
            [Value::Float64(BINARY64_POWER_OF_TWO)].into()
        ))
    );
}

#[test]
fn stored_json_is_the_same_by_structure_and_numeric_meaning() {
    for (left, right) in [
        (
            r#"{"a": 1.0, "b": [1, "x"]}"#,
            r#"{"b":[1e0,"\u0078"],"a":1}"#,
        ),
        (r#"{"a": 1, "a": 2}"#, r#"{"a": 2.00}"#),
        ("[1E+2, 0.5]", "[100,5e-1]"),
        ("[true, null]", "[ true,null ]"),
    ] {
        assert!(same_json(left, right), "{left} and {right}");
    }
    for (left, right) in [
        ("[true]", "[1]"),
        ("[null]", "[]"),
        (r#"{"a": 1}"#, r#"{"a": 1, "b": null}"#),
        (r#"{"a": "1"}"#, r#"{"a": 1}"#),
        ("[1, 2]", "[2, 1]"),
        ("[0.10000000000000001]", "[0.1]"),
        ("[1", "[1.0"),
        ("[1] x", "[1.0] x"),
        (r#"{"a": nope}"#, r#"{"a":  nope}"#),
        (r#"{"a": }"#, r#"{"a":}"#),
    ] {
        assert!(!same_json(left, right), "{left} and {right}");
    }
}

#[test]
fn malformed_text_is_one_finding_at_the_value_it_breaks() {
    let model = model();
    let address = |stored: &str| shape(&model, ADDRESS).decode(Some(stored)).unwrap_err();
    let whole = |stored: &str| vec![at(FindingKind::OneWrongKind, &[], json(stored))];
    let trailing = r#"{"street": "s", "phones": []} x"#;
    assert_eq!(
        address(trailing),
        vec![at(FindingKind::LeafUndecodable, &[], json(trailing))]
    );
    assert_eq!(
        address(r#"{"street": nope}"#),
        vec![at(
            FindingKind::LeafUndecodable,
            &[field("street")],
            json("nope")
        )]
    );
    assert_eq!(
        address(r#"{"street": "s", "price": "12345678.00"}"#),
        vec![at(
            FindingKind::LeafUndecodable,
            &[field("price")],
            json(r#""12345678.00""#)
        )]
    );
    let unseparated = r#"{"street": "s" "unit": "u"}"#;
    assert_eq!(address(unseparated), whole(unseparated));
    assert_eq!(address(r#"{"street": "s"#), whole(r#"{"street": "s"#));
    for escape in [
        r"\q",
        r"\ud83d x",
        r"\ud83d\u0041",
        r"\ud83d\ue000",
        r"\u00g1",
    ] {
        let stored = format!(r#"{{"street": "{escape}"}}"#);
        let rejected = json(&format!(r#""{escape}""#));
        assert_eq!(
            address(&stored),
            vec![at(
                FindingKind::LeafUndecodable,
                &[field("street")],
                rejected
            )],
            "{escape}"
        );
    }
    let unkeyed = r#"[{"number" 1}]"#;
    assert_eq!(
        address(&format!(r#"{{"street": "s", "phones": {unkeyed}}}"#)),
        vec![at(
            FindingKind::ManyWrongKind,
            &[field("phones")],
            json(unkeyed)
        )]
    );
    assert_eq!(
        address(r#"{"street": "s", "geo": {}}"#),
        vec![
            at(
                FindingKind::RequiredMemberAbsent,
                &[field("geo"), field("lat")],
                Rejected::Missing
            ),
            at(
                FindingKind::RequiredMemberAbsent,
                &[field("geo"), field("lon")],
                Rejected::Missing
            ),
        ]
    );
    let escaped = shape(&model, ADDRESS)
        .decode(Some(r#"{"street": "\/\b\f"}"#))
        .unwrap();
    assert_eq!(
        shape(&model, ADDRESS).encode(&escaped).as_deref(),
        Some(r#"{"street":"/\u0008\u000c","phones":[]}"#)
    );
}

#[test]
fn a_field_with_no_value_stores_sql_null() {
    let model = model();
    assert_eq!(
        shape(&model, ID).encode(&FieldValue::Scalar(Value::Null)),
        None
    );
    assert_eq!(
        shape(&model, ADDRESS).encode(&FieldValue::Scalar(Value::Int64(1))),
        Some("1".to_owned())
    );
}

#[test]
fn documents_compare_by_declared_content_alone() {
    let model = model();
    let stored = |text: &str| shape(&model, BILLING).decode(Some(text)).unwrap();
    let plain = stored(r#"{"street": "s"}"#);
    let tagged = stored(r#"{"street": "s", "legacy": 1}"#);
    let none = FieldValue::Document(None);
    assert!(plain.eq_ignoring_undeclared(&tagged));
    assert_ne!(plain, tagged);
    assert!(!plain.eq_ignoring_undeclared(&none));
    assert!(none.eq_ignoring_undeclared(&none));
    assert_eq!(plain.scalar(), None);
    assert_eq!(
        FieldValue::Scalar(Value::Int64(1)).scalar(),
        Some(&Value::Int64(1))
    );
}
