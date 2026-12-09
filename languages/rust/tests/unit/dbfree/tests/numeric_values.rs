//! `Numeric`: exact decimal values of any size, compared by value, spelled as
//! m-wire spells them, and converted exactly with `rust_decimal`.

use std::cmp::Ordering;
use std::hash::{BuildHasher, RandomState};

use parallax_core::Numeric;
use proptest::prelude::*;
use rust_decimal::Decimal;

fn numeric(text: &str) -> Numeric {
    text.parse().unwrap()
}

fn hashes_alike(left: &Numeric, right: &Numeric) -> bool {
    let state = RandomState::new();
    state.hash_one(left) == state.hash_one(right)
}

#[test]
fn a_numeric_prints_every_digit_at_its_own_scale() {
    for &(coefficient, scale, text) in &[
        (1050, 2, "10.50"),
        (-5, 1, "-0.5"),
        (0, 2, "0.00"),
        (5, 3, "0.005"),
        (12, 0, "12"),
        (0, 0, "0"),
        (-120, 0, "-120"),
    ] {
        let value = Numeric::from_i128(coefficient, scale);
        assert_eq!(value.to_string(), text);
        assert_eq!(numeric(text).scale(), scale);
        assert_eq!(numeric(text).coefficient_i128(), Some(coefficient));
    }
}

#[test]
fn a_numeric_reads_only_plain_decimal_text() {
    assert_eq!(
        "-0".parse::<Numeric>().unwrap_err().to_string(),
        "`-0` is no Numeric: a zero has no sign"
    );
    assert!(
        "-0.00"
            .parse::<Numeric>()
            .unwrap_err()
            .to_string()
            .contains("a zero has no sign")
    );
    for text in [
        "1e5", "+1", "01", "00.5", "1.", ".5", "", "-", "1.2.3", "--1", " 1", "1_000", "\u{661}",
    ] {
        assert!(
            text.parse::<Numeric>()
                .unwrap_err()
                .to_string()
                .contains("expected plain decimal text"),
            "{text}"
        );
    }
    assert_eq!(numeric("0.00"), Numeric::from(0));
    assert!(numeric("-0.5").is_negative());
    assert!(!numeric("0.5").is_negative());
    assert!(!numeric("0.00").is_negative());
}

#[test]
fn a_numeric_holds_any_number_of_digits() {
    let text = "-1234567890123456789012345678901234567890.123456789";
    let value = numeric(text);
    assert_eq!(value.to_string(), text);
    assert_eq!(value.coefficient_i128(), None);
    assert_eq!(value.precision(), 49);
    assert_eq!(value.scale(), 9);
    assert!(value.is_negative());
    assert_eq!(value.digits().len(), 49);
    assert_eq!(value.digits()[..3], [1, 2, 3]);
    assert_eq!(value.clone(), value);
}

#[test]
fn a_coefficient_is_held_inline_exactly_when_it_fits_an_i128() {
    let largest = numeric("170141183460469231731687303715884105727");
    assert_eq!(largest.coefficient_i128(), Some(i128::MAX));
    assert_eq!(largest.precision(), 39);
    let beyond = numeric("170141183460469231731687303715884105728");
    assert_eq!(beyond.coefficient_i128(), None);
    assert_eq!(beyond.precision(), 39);
    let smallest = numeric("-170141183460469231731687303715884105728");
    assert_eq!(smallest.coefficient_i128(), Some(i128::MIN));
    assert!(largest < beyond);
    assert!(smallest < largest);
    assert_eq!(
        Numeric::from_i128(i128::MIN, 0).digits().as_ref(),
        beyond.digits().as_ref()
    );
}

#[test]
fn from_digits_normalizes_and_refuses_a_digit_above_nine() {
    assert_eq!(Numeric::from_digits(false, &[1, 10], 0), None);
    let padded = Numeric::from_digits(true, &[0, 0, 1, 2, 5], 2).unwrap();
    assert_eq!(padded.to_string(), "-1.25");
    assert_eq!(padded.coefficient_i128(), Some(-125));
    assert_eq!(padded.digits().as_ref(), [1, 2, 5]);
    let zero = Numeric::from_digits(true, &[0, 0], 2).unwrap();
    assert!(!zero.is_negative());
    assert_eq!(zero.to_string(), "0.00");
    assert_eq!(zero.digits().as_ref(), [0]);
    assert_eq!(zero.precision(), 1);
    assert_eq!(
        Numeric::from_digits(false, &[], 0).unwrap(),
        Numeric::from(0)
    );
    assert_eq!(Numeric::from(999).precision(), 3);
    assert_eq!(Numeric::from(-7_i64).to_string(), "-7");
    assert_eq!(
        Numeric::from(i64::MAX).coefficient_i128(),
        Some(i128::from(i64::MAX))
    );
}

#[test]
fn rescaling_keeps_the_value_or_refuses() {
    assert_eq!(numeric("10.50").rescaled(1).unwrap().to_string(), "10.5");
    assert_eq!(numeric("10.55").rescaled(1), None);
    assert_eq!(numeric("10.5").rescaled(1).unwrap().to_string(), "10.5");
    assert_eq!(numeric("10.5").rescaled(3).unwrap().to_string(), "10.500");
    assert_eq!(numeric("0").rescaled(1000).unwrap().scale(), 1000);
    assert_eq!(numeric("0.000").rescaled(0).unwrap().to_string(), "0");
}

#[test]
fn rescaling_crosses_between_inline_and_wide_coefficients() {
    let widened = numeric("1").rescaled(50).unwrap();
    assert_eq!(widened.coefficient_i128(), None);
    assert_eq!(widened.precision(), 51);
    assert_eq!(widened, numeric("1"));
    assert!(hashes_alike(&widened, &numeric("1")));
    let narrowed = widened.rescaled(2).unwrap();
    assert_eq!(narrowed.coefficient_i128(), Some(100));
    assert_eq!(
        narrowed.rescaled(60).unwrap().rescaled(60).unwrap().scale(),
        60
    );
    let wide_fraction = numeric("1.00000000000000000000000000000000000000000000000001");
    assert_eq!(wide_fraction.rescaled(2), None);
    assert_eq!(Numeric::from_i128(5, 40).rescaled(0), None);
    assert_eq!(
        Numeric::from_i128(i128::MAX, 0)
            .rescaled(1)
            .unwrap()
            .to_string(),
        "170141183460469231731687303715884105727.0"
    );
}

#[test]
fn numerics_compare_by_value_across_scales_and_sizes() {
    let ascending = [
        "-100000000000000000000000000000000000000000",
        "-99999999999999999999999999999999999999999.5",
        "-170141183460469231731687303715884105728",
        "-1.5",
        "-1",
        "-0.000000000000000000000000000000000000000001",
        "0",
        "0.000000000000000000000000000000000000000001",
        "0.5",
        "1",
        "1.000000000000000000000000000000000000000000001",
        "170141183460469231731687303715884105727",
        "170141183460469231731687303715884105728",
        "1000000000000000000000000000000000000000000",
    ]
    .map(numeric);
    for pair in ascending.windows(2) {
        assert_eq!(
            pair[0].cmp(&pair[1]),
            Ordering::Less,
            "{} < {}",
            pair[0],
            pair[1]
        );
        assert_eq!(pair[1].partial_cmp(&pair[0]), Some(Ordering::Greater));
        assert_ne!(pair[0], pair[1]);
    }
    let equal = [
        "10.5",
        "10.50",
        "10.500000000000000000000000000000000000000000",
    ]
    .map(numeric);
    for value in &equal {
        assert_eq!(value, &equal[0]);
        assert!(hashes_alike(value, &equal[0]));
    }
    assert_eq!(
        numeric("-1").cmp(&numeric("-1.00000000000000000000000000000000000000000")),
        Ordering::Equal
    );
}

#[test]
fn a_decimal_converts_exactly_or_not_at_all() {
    let decimal = Decimal::try_from(numeric("10.50")).unwrap();
    assert_eq!((decimal.mantissa(), decimal.scale()), (1050, 2));
    let one = Decimal::try_from(numeric("1").rescaled(40).unwrap()).unwrap();
    assert_eq!((one.mantissa(), one.scale()), (1, 0));
    let zero = Decimal::try_from(Numeric::from_i128(0, 40)).unwrap();
    assert_eq!((zero.mantissa(), zero.scale()), (0, 0));
    let ten = Decimal::try_from(Numeric::from_i128(10_i128.pow(29), 28)).unwrap();
    assert_eq!((ten.mantissa(), ten.scale()), (10, 0));
    assert_eq!(
        Decimal::try_from(numeric("0.00000000000000000000000000001"))
            .unwrap_err()
            .to_string(),
        "0.00000000000000000000000000001 has no exact rust_decimal::Decimal"
    );
    assert!(Decimal::try_from(numeric("1234567890123456789012345678901234567890")).is_err());
    assert_eq!(
        Numeric::from(Decimal::MAX).to_string(),
        Decimal::MAX.to_string()
    );
    assert_eq!(
        Decimal::try_from(Numeric::from(Decimal::MIN)).unwrap(),
        Decimal::MIN
    );
}

fn numerics() -> impl Strategy<Value = Numeric> {
    (
        any::<bool>(),
        proptest::collection::vec(0..=9_u8, 0..60),
        0..60_u32,
    )
        .prop_map(|(negative, digits, scale)| {
            Numeric::from_digits(negative, &digits, scale).unwrap()
        })
}

fn decimals() -> impl Strategy<Value = Decimal> {
    let bound = (1_i128 << 96) - 1;
    (-bound..=bound, 0..=28_u32)
        .prop_map(|(mantissa, scale)| Decimal::from_i128_with_scale(mantissa, scale))
}

proptest! {
    #[test]
    fn a_numeric_round_trips_its_text(value in numerics()) {
        let text = value.to_string();
        let read = text.parse::<Numeric>().unwrap();
        prop_assert_eq!(read.to_string(), text);
        prop_assert_eq!(read.scale(), value.scale());
        prop_assert_eq!(read.digits(), value.digits());
        prop_assert_eq!(read.is_negative(), value.is_negative());
        prop_assert_eq!(read, value);
    }

    #[test]
    fn a_rescaled_numeric_is_the_same_value(value in numerics(), added in 0..60_u32) {
        let widened = value.rescaled(value.scale() + added).unwrap();
        prop_assert_eq!(&widened, &value);
        prop_assert!(hashes_alike(&widened, &value));
        prop_assert_eq!(widened.precision() - value.precision(), if value.digits().as_ref() == [0] { 0 } else { added });
        let restored = widened.rescaled(value.scale()).unwrap();
        prop_assert_eq!(restored.to_string(), value.to_string());
        prop_assert_eq!(restored.coefficient_i128(), value.coefficient_i128());
    }

    #[test]
    fn numerics_order_as_decimals_do_at_any_scale(
        left in decimals(),
        right in decimals(),
        left_padding in 0..40_u32,
        right_padding in 0..40_u32,
    ) {
        let expected = left.cmp(&right);
        let (left_value, right_value) = (Numeric::from(left), Numeric::from(right));
        prop_assert_eq!(left_value.cmp(&right_value), expected);
        let left_padded = left_value.rescaled(left_value.scale() + left_padding).unwrap();
        let right_padded = right_value.rescaled(right_value.scale() + right_padding).unwrap();
        prop_assert_eq!(left_padded.cmp(&right_padded), expected);
        prop_assert_eq!(left_padded == right_padded, expected == Ordering::Equal);
        if expected == Ordering::Equal {
            prop_assert!(hashes_alike(&left_padded, &right_padded));
        }
    }

    #[test]
    fn a_decimal_round_trips_through_numeric(decimal in decimals()) {
        let value = Numeric::from(decimal);
        prop_assert_eq!(value.to_string(), decimal.to_string());
        let back = Decimal::try_from(value).unwrap();
        prop_assert_eq!(back, decimal);
        prop_assert_eq!(back.scale(), decimal.scale());
    }
}
