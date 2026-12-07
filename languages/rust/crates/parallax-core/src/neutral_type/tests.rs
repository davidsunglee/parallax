use super::{NeutralType, Numeric};

#[test]
fn numeric_holds_core_bounds() {
    let numeric = Numeric {
        precision: 18,
        scale: 2,
    };
    assert_eq!(
        NeutralType::numeric(18, 2),
        Some(NeutralType::Numeric(numeric))
    );
    assert_eq!((numeric.precision(), numeric.scale()), (18, 2));
    assert!(NeutralType::numeric(1, 1).is_some());
    assert_eq!(NeutralType::numeric(0, 0), None);
    assert_eq!(NeutralType::numeric(2, 5), None);
}
