//! The derive evaluates these functions in constants, where a coverage run
//! never sees them; these calls run them.

use parallax_core::{ConversionError, DocumentValue, FieldValue, Multiplicity, NeutralType, Value};

use parallax_core::ValueObjectDeclaration;

use super::{
    Declared, FieldKind, FieldType, Kind, Scalar, ScalarAttribute, attribute_count, declared, many,
    occurrence, one, optional, scalar,
};
use crate::ValueObject;
use crate::entity::{TokenPath, Tokens};
use crate::value_object::{DocumentReader, DocumentWriter};

fn facts(scalar: ScalarAttribute) -> (NeutralType, bool, Multiplicity) {
    (scalar.neutral_type, scalar.nullable, scalar.multiplicity)
}

#[test]
fn a_field_type_declares_its_scalar_facts() {
    assert_eq!(
        facts(scalar::<Option<i64>>()),
        (NeutralType::Int64, true, Multiplicity::One)
    );
    assert_eq!(
        facts(scalar::<Vec<Vec<u8>>>()),
        (NeutralType::Bytes, false, Multiplicity::Many)
    );
}

#[test]
fn each_scalar_shape_states_its_nullability_and_multiplicity() {
    let fixed = || Kind::Fixed(NeutralType::Int32);
    let shape = |scalar: Scalar| (scalar.nullable, scalar.multiplicity);
    assert_eq!(shape(Scalar::one(fixed())), (false, Multiplicity::One));
    assert_eq!(shape(Scalar::nullable(fixed())), (true, Multiplicity::One));
    assert_eq!(shape(Scalar::many(fixed())), (false, Multiplicity::Many));
}

#[cfg(feature = "rust_decimal")]
mod numeric {
    use rust_decimal::Decimal;

    use super::super::{numeric, scalar};
    use super::facts;
    use parallax_core::{Multiplicity, NeutralType};

    #[test]
    fn numeric_declares_the_precision_and_scale_its_type_holds() {
        assert_eq!(
            facts(numeric::<Option<Decimal>>(28, 2)),
            (
                NeutralType::numeric(28, 2).unwrap(),
                true,
                Multiplicity::One
            )
        );
    }

    #[test]
    #[should_panic(expected = "declares its `numeric(precision, scale)`")]
    fn a_numeric_field_without_its_declaration_panics() {
        let _ = scalar::<Decimal>();
    }

    #[test]
    #[should_panic(expected = "needs more digits than the field's type holds")]
    fn a_numeric_wider_than_its_type_panics() {
        let _ = numeric::<Decimal>(29, 0);
    }

    #[test]
    #[should_panic(expected = "a scale of at most the precision")]
    fn a_numeric_outside_core_bounds_panics() {
        let _ = numeric::<Decimal>(2, 5);
    }
}

struct Probe;

struct ProbeFields;

impl Tokens for ProbeFields {
    const SCOPE: Self = Self;

    fn under(_: &TokenPath) -> Self {
        Self
    }
}

impl ValueObject for Probe {
    type Fields<S> = ProbeFields;

    const ATTRIBUTES: usize = 0;

    fn declaration() -> ValueObjectDeclaration {
        ValueObjectDeclaration::default()
    }

    fn decode(_: &mut DocumentReader) -> Result<Self, Option<ConversionError>> {
        Ok(Self)
    }

    fn encode(&self, _: &mut DocumentWriter) {}
}

fn occurrence_facts(declared: Declared) -> Option<(bool, Multiplicity)> {
    match declared {
        Declared::ValueObject(occurrence) => Some((occurrence.nullable, occurrence.multiplicity)),
        Declared::Attribute(_) => None,
    }
}

#[test]
fn a_value_object_field_type_declares_its_occurrence() {
    assert_eq!(
        occurrence_facts(declared::<Probe>()),
        Some((false, Multiplicity::One))
    );
    assert_eq!(
        occurrence_facts(declared::<Option<Probe>>()),
        Some((true, Multiplicity::One))
    );
    assert_eq!(
        occurrence_facts(declared::<Vec<Probe>>()),
        Some((false, Multiplicity::Many))
    );
    assert!(matches!(
        declared::<Option<i32>>(),
        Declared::Attribute(attribute) if facts(attribute) == (NeutralType::Int32, true, Multiplicity::One)
    ));
}

#[test]
fn an_occurrence_field_carries_its_type_shape() {
    let FieldKind::ValueObject(field) = occurrence::<Probe>(false, Multiplicity::Many) else {
        panic!("a value object type declares an occurrence");
    };
    assert_eq!(
        (field.nullable, field.multiplicity),
        (false, Multiplicity::Many)
    );
    assert!(matches!(
        (field.source)(),
        parallax_core::ValueObjectSource::Type { key, .. } if key == std::any::TypeId::of::<Probe>()
    ));
}

#[test]
fn a_codec_decodes_only_values_of_its_own_type() {
    let int = one::<i64>();
    assert_eq!(int.decode_scalar(Value::Int64(7)), Ok(7));
    assert_eq!(int.decode_scalar(Value::Boolean(true)), Err(None));
    assert_eq!(int.encode_scalar(&7), Ok(Value::Int64(7)));
    assert_eq!(int.decode(FieldValue::Scalars(Box::new([]))), Err(None));

    let text = optional::<String>();
    assert_eq!(text.decode_scalar(Value::Null), Ok(None));
    assert_eq!(text.decode_scalar(Value::Int32(1)), Err(None));
    assert_eq!(text.encode_scalar(&None), Ok(Value::Null));
    assert_eq!(
        text.encode_scalar(&Some("a".to_owned())),
        Ok(Value::String("a".to_owned()))
    );
}

#[test]
fn a_collection_codec_decodes_every_element_or_none() {
    let tags = many::<i32>();
    let stored = FieldValue::Scalars(Box::new([Value::Int32(2), Value::Int32(1)]));
    assert_eq!(tags.decode(stored.clone()), Ok(vec![2, 1]));
    assert_eq!(tags.encode(&vec![2, 1]), Ok(stored));
    let mixed = FieldValue::Scalars(Box::new([Value::Int32(2), Value::Boolean(true)]));
    assert_eq!(tags.decode(mixed), Err(None));
    assert_eq!(tags.decode(FieldValue::Scalar(Value::Int32(2))), Err(None));
}

#[test]
fn a_value_object_codec_reads_its_occurrence_form() {
    let empty = || DocumentValue::new([]);
    assert!(
        Probe::CODEC
            .decode(FieldValue::Document(Some(empty())))
            .is_ok()
    );
    assert_eq!(
        Option::<Probe>::CODEC
            .decode(FieldValue::Document(None))
            .map(|probe| probe.is_none()),
        Ok(true)
    );
    assert_eq!(
        Vec::<Probe>::CODEC
            .decode(FieldValue::Documents(Box::new([empty(), empty()])))
            .map(|probes| probes.len()),
        Ok(2)
    );
    assert!(matches!(
        Probe::CODEC.decode(FieldValue::Document(None)),
        Err(None)
    ));
    let scalar = || FieldValue::Scalar(Value::Null);
    assert!(matches!(Option::<Probe>::CODEC.decode(scalar()), Err(None)));
    assert!(matches!(Vec::<Probe>::CODEC.decode(scalar()), Err(None)));
    assert!(matches!(
        Option::<i64>::CODEC.decode(FieldValue::Document(None)),
        Err(None)
    ));
    assert_eq!(
        (
            attribute_count::<Option<i64>>(),
            attribute_count::<Vec<Probe>>()
        ),
        (1, 0)
    );
    assert_eq!(
        Vec::<Probe>::CODEC.encode(&vec![Probe]),
        Ok(FieldValue::Documents(Box::new([empty()])))
    );
}

#[cfg(feature = "jiff")]
#[test]
fn a_community_codec_decodes_only_values_of_the_type_it_converts_through() {
    let instant = one::<jiff::Timestamp>();
    assert_eq!(instant.decode_scalar(Value::Int64(7)), Err(None));
    let max = parallax_core::Timestamp::MAX;
    assert!(matches!(
        instant.decode_scalar(Value::Timestamp(max)),
        Err(Some(_))
    ));
}
