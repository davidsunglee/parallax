//! The derive evaluates these functions in constants, where a coverage run
//! never sees them; these calls run them.

use parallax_core::{Multiplicity, NeutralType};

use super::{Kind, Scalar, ScalarAttribute, scalar};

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
