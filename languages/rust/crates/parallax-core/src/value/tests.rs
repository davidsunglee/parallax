use std::cmp::Ordering;

use super::{MemberMask, Value};
use crate::model::MemberPosition;
use crate::value_types::{Date, Numeric, Time, Timestamp, Uuid};

#[test]
fn a_value_orders_against_another_of_its_type_and_no_other() {
    let ascending = [
        (Value::Boolean(false), Value::Boolean(true)),
        (Value::Int32(-1), Value::Int32(1)),
        (Value::Int64(1), Value::Int64(2)),
        (Value::Float32(0.5), Value::Float32(1.5)),
        (Value::Float64(-0.5), Value::Float64(0.25)),
        (
            Value::Numeric(Numeric::from_i128(150, 2)),
            Value::Numeric(Numeric::from_i128(2, 0)),
        ),
        (Value::from("ada"), Value::from("grace")),
        (Value::Bytes(vec![1]), Value::Bytes(vec![1, 0])),
        (
            Value::Date(Date::from_ymd(2024, 1, 2).unwrap()),
            Value::Date(Date::from_ymd(2024, 2, 1).unwrap()),
        ),
        (
            Value::Time(Time::from_hms_micro(9, 0, 0, 0).unwrap()),
            Value::Time(Time::from_hms_micro(9, 0, 0, 1).unwrap()),
        ),
        (
            Value::Timestamp(Timestamp::from_unix_microseconds(-1).unwrap()),
            Value::Timestamp(Timestamp::from_unix_microseconds(0).unwrap()),
        ),
        (
            Value::Uuid(Uuid::from_bytes([0; 16])),
            Value::Uuid(Uuid::from_bytes([1; 16])),
        ),
    ];
    for (low, high) in ascending {
        assert_eq!(low.ordering(&high), Some(Ordering::Less), "{low:?}");
        assert_eq!(high.ordering(&low), Some(Ordering::Greater), "{high:?}");
        assert_eq!(low.ordering(&low), Some(Ordering::Equal), "{low:?}");
    }
    assert_eq!(Value::Int32(1).ordering(&Value::Int64(1)), None);
    assert_eq!(Value::Null.ordering(&Value::Null), None);
    assert_eq!(
        Value::Float64(f64::NAN).ordering(&Value::Float64(0.0)),
        None
    );
}

#[test]
fn a_member_mask_ranks_and_unites_members_across_words() {
    let members = |positions: &[usize]| -> MemberMask {
        positions.iter().copied().map(MemberPosition::new).collect()
    };
    let wide = members(&[70, 1, 64]);
    assert_eq!(
        wide.members()
            .map(MemberPosition::index)
            .collect::<Vec<_>>(),
        [1, 64, 70]
    );
    assert_eq!(wide.rank(MemberPosition::new(70)), Some(2));
    assert_eq!(wide.rank(MemberPosition::new(2)), None);
    assert!(!wide.contains(MemberPosition::new(200)));
    let united = members(&[3]).union(&wide);
    assert_eq!(united, members(&[1, 3, 64, 70]));
    assert_eq!(united, wide.union(&members(&[3])));
}
