//! The derive evaluates these functions in constants, where a coverage run
//! never sees them; these calls run them.

use parallax_core::{Multiplicity, NeutralType, Value};

use parallax_core::ValueObjectDeclaration;

use super::{
    Declared, FieldKind, Kind, Scalar, ScalarAttribute, declared, occurrence, one, optional, scalar,
};
use crate::ValueObject;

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

impl ValueObject for Probe {
    fn declaration() -> ValueObjectDeclaration {
        ValueObjectDeclaration::default()
    }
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
    assert_eq!(int.decode(Value::Int64(7)), Ok(7));
    assert_eq!(int.decode(Value::Boolean(true)), Err(None));
    assert_eq!(int.encode(&7), Ok(Value::Int64(7)));

    let text = optional::<String>();
    assert_eq!(text.decode(Value::Null), Ok(None));
    assert_eq!(text.decode(Value::Int32(1)), Err(None));
    assert_eq!(text.encode(&None), Ok(Value::Null));
    assert_eq!(
        text.encode(&Some("a".to_owned())),
        Ok(Value::String("a".to_owned()))
    );
}

#[cfg(feature = "jiff")]
#[test]
fn a_community_codec_decodes_only_values_of_the_type_it_converts_through() {
    let instant = one::<jiff::Timestamp>();
    assert_eq!(instant.decode(Value::Int64(7)), Err(None));
    let max = parallax_core::Timestamp::MAX;
    assert!(matches!(
        instant.decode(Value::Timestamp(max)),
        Err(Some(_))
    ));
}
