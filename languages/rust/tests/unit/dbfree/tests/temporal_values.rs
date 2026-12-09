//! `Timestamp`, `Date` and `Time`: their ranges, their m-wire spellings and
//! their conversions with jiff.

use std::str::FromStr;

use parallax_core::{ConversionError, Date, Time, Timestamp};
use proptest::prelude::*;

const MICROSECONDS_PER_DAY: i64 = 86_400_000_000;

fn refusal<T: FromStr<Err = ConversionError> + std::fmt::Debug>(text: &str) -> String {
    text.parse::<T>().unwrap_err().to_string()
}

#[test]
fn a_timestamp_spans_the_years_its_canonical_spelling_carries() {
    assert_eq!(Timestamp::MIN.to_string(), "0001-01-01T00:00:00.000000Z");
    assert_eq!(Timestamp::MAX.to_string(), "9999-12-31T23:59:59.999999Z");
    assert_eq!(
        Timestamp::from_unix_microseconds(Timestamp::MIN.unix_microseconds()),
        Some(Timestamp::MIN)
    );
    assert_eq!(
        Timestamp::from_unix_microseconds(Timestamp::MAX.unix_microseconds()),
        Some(Timestamp::MAX)
    );
    assert_eq!(
        Timestamp::from_unix_microseconds(Timestamp::MIN.unix_microseconds() - 1),
        None
    );
    assert_eq!(
        Timestamp::from_unix_microseconds(Timestamp::MAX.unix_microseconds() + 1),
        None
    );
    assert_eq!(
        "0001-01-01T00:00:00Z".parse::<Timestamp>().unwrap(),
        Timestamp::MIN
    );
    assert_eq!(
        "9999-12-31T23:59:59.999999Z".parse::<Timestamp>().unwrap(),
        Timestamp::MAX
    );
    assert_eq!(
        refusal::<Timestamp>("0000-12-31T23:59:59.999999Z"),
        "`0000-12-31T23:59:59.999999Z` is no Timestamp: no such instant in the years 0001 to 9999"
    );
    assert!(refusal::<Timestamp>("10000-01-01T00:00:00Z").contains("expected UTC text"));
    assert_eq!(
        Timestamp::from_unix_microseconds(0).unwrap().to_string(),
        "1970-01-01T00:00:00.000000Z"
    );
}

#[test]
fn a_timestamp_reads_utc_text_with_no_three_or_six_fraction_digits() {
    let admitted = [
        ("2026-01-15T09:30:00Z", "2026-01-15T09:30:00.000000Z"),
        ("2026-01-15T09:30:00.123Z", "2026-01-15T09:30:00.123000Z"),
        ("2026-01-15T09:30:00.123456Z", "2026-01-15T09:30:00.123456Z"),
        ("1969-12-31T23:59:59.999999Z", "1969-12-31T23:59:59.999999Z"),
    ];
    for &(text, canonical) in &admitted {
        assert_eq!(text.parse::<Timestamp>().unwrap().to_string(), canonical);
    }
    let malformed = [
        "2026-01-15T09:30:00+00:00",
        "2026-01-15T09:30:00.000+00:00",
        "2026-01-15T09:30:00z",
        "2026-01-15 09:30:00Z",
        "2026-01-15T09:30:00.1234Z",
        "2026-01-15T09:30:00.1Z",
        "2026-01-15T09:30Z",
        "2026-1-15T09:30:00Z",
        "2026-02-30T9:30:00Z",
        "",
    ];
    for text in &malformed {
        assert!(
            refusal::<Timestamp>(text).contains("expected UTC text"),
            "{text}"
        );
    }
    let impossible = [
        "2026-02-30T09:30:00Z",
        "2026-01-15T24:00:00Z",
        "2026-01-15T23:59:60Z",
    ];
    for text in &impossible {
        assert!(
            refusal::<Timestamp>(text).contains("no such instant"),
            "{text}"
        );
    }
}

#[test]
fn now_is_a_whole_microsecond_instant_after_the_clock_was_last_read() {
    let before = Timestamp::now();
    let now = Timestamp::now();
    assert!(before <= now);
    assert!(now > "2026-01-01T00:00:00Z".parse().unwrap());
}

#[test]
fn a_date_is_a_proleptic_gregorian_day_of_the_years_0001_to_9999() {
    assert_eq!(Date::MIN.to_string(), "0001-01-01");
    assert_eq!(Date::MAX.to_string(), "9999-12-31");
    assert_eq!(Date::from_ymd(1, 1, 1), Some(Date::MIN));
    assert_eq!(Date::from_ymd(9999, 12, 31), Some(Date::MAX));
    assert_eq!(Date::from_unix_days(Date::MIN.unix_days() - 1), None);
    assert_eq!(Date::from_unix_days(Date::MAX.unix_days() + 1), None);
    assert_eq!(Date::from_unix_days(0), Date::from_ymd(1970, 1, 1));
    assert!(Date::from_ymd(2024, 2, 29).is_some());
    assert!(Date::from_ymd(2000, 2, 29).is_some());
    for (year, month, day) in [
        (2023, 2, 29),
        (1900, 2, 29),
        (2026, 4, 31),
        (2026, 13, 1),
        (2026, 0, 1),
        (2026, 1, 0),
        (2026, 1, 32),
        (0, 12, 31),
        (10_000, 1, 1),
    ] {
        assert_eq!(
            Date::from_ymd(year, month, day),
            None,
            "{year}-{month}-{day}"
        );
    }
    let date = Date::from_ymd(2026, 2, 28).unwrap();
    assert_eq!((date.year(), date.month(), date.day()), (2026, 2, 28));
}

#[test]
fn a_date_reads_only_fixed_width_text() {
    assert_eq!(
        "2026-01-01".parse::<Date>().unwrap(),
        Date::from_ymd(2026, 1, 1).unwrap()
    );
    assert_eq!(
        refusal::<Date>("2026-02-30"),
        "`2026-02-30` is no Date: no such date in the years 0001 to 9999"
    );
    assert_eq!(
        refusal::<Date>("0000-01-01"),
        "`0000-01-01` is no Date: no such date in the years 0001 to 9999"
    );
    for text in [
        "2026-1-1",
        "20260101",
        "2026/01/01",
        "2026-01-0a",
        "+026-01-01",
    ] {
        assert_eq!(
            refusal::<Date>(text),
            format!("`{text}` is no Date: expected `YYYY-MM-DD`")
        );
    }
}

#[test]
fn a_time_of_day_ends_before_midnight() {
    assert_eq!(Time::MIN.to_string(), "00:00:00");
    assert_eq!(Time::MAX.to_string(), "23:59:59.999999");
    assert_eq!(
        Time::from_microseconds_since_midnight(86_399_999_999),
        Some(Time::MAX)
    );
    assert_eq!(Time::from_microseconds_since_midnight(86_400_000_000), None);
    assert_eq!(Time::from_hms_micro(23, 59, 59, 999_999), Some(Time::MAX));
    assert_eq!(
        Time::from_hms_micro(9, 30, 0, 0)
            .unwrap()
            .microseconds_since_midnight(),
        34_200_000_000
    );
    for (hour, minute, second, microsecond) in [
        (24, 0, 0, 0),
        (0, 60, 0, 0),
        (0, 0, 60, 0),
        (0, 0, 0, 1_000_000),
    ] {
        assert_eq!(
            Time::from_hms_micro(hour, minute, second, microsecond),
            None
        );
    }
}

#[test]
fn a_time_prints_its_fraction_only_when_nonzero() {
    let admitted = [
        ("09:30:00", "09:30:00"),
        ("09:30:00.000", "09:30:00"),
        ("09:30:00.000000", "09:30:00"),
        ("09:30:00.120", "09:30:00.120000"),
        ("09:30:00.000001", "09:30:00.000001"),
    ];
    for &(text, canonical) in &admitted {
        assert_eq!(text.parse::<Time>().unwrap().to_string(), canonical);
    }
    assert_eq!(
        refusal::<Time>("24:00:00"),
        "`24:00:00` is no Time: no such time of day"
    );
    assert_eq!(
        refusal::<Time>("23:59:60"),
        "`23:59:60` is no Time: no such time of day"
    );
    for text in [
        "9:30:00",
        "09:30",
        "09:30:00.1",
        "09:30:00.1234",
        "09:30:00Z",
        "09-30-00",
        "09:30:00.",
    ] {
        assert!(
            refusal::<Time>(text).contains("expected `hh:mm:ss`"),
            "{text}"
        );
    }
}

#[test]
fn jiff_conversions_refuse_what_a_parallax_value_cannot_hold() {
    assert!(jiff::Timestamp::try_from(Timestamp::MAX).is_err());
    assert_eq!(
        jiff::Timestamp::try_from(Timestamp::MAX)
            .unwrap_err()
            .to_string(),
        "9999-12-31T23:59:59.999999Z is outside the range of a jiff::Timestamp"
    );
    assert_eq!(
        Timestamp::try_from(jiff::Timestamp::try_from(Timestamp::MIN).unwrap()).unwrap(),
        Timestamp::MIN
    );
    let finer = jiff::Timestamp::new(0, 1).unwrap();
    assert!(
        Timestamp::try_from(finer)
            .unwrap_err()
            .to_string()
            .contains("finer than a Parallax Timestamp's microsecond")
    );
    assert!(
        Timestamp::try_from(jiff::Timestamp::MIN)
            .unwrap_err()
            .to_string()
            .contains("outside the years 0001 to 9999")
    );
    assert!(Time::try_from(jiff::civil::Time::constant(9, 30, 0, 1)).is_err());
    assert_eq!(
        Time::try_from(jiff::civil::Time::constant(9, 30, 0, 1_000)).unwrap(),
        Time::from_hms_micro(9, 30, 0, 1).unwrap()
    );
    assert!(
        Date::try_from(jiff::civil::Date::constant(0, 12, 31))
            .unwrap_err()
            .to_string()
            .contains("outside a Parallax Date's years")
    );
}

fn timestamps() -> impl Strategy<Value = Timestamp> {
    (Timestamp::MIN.unix_microseconds()..=Timestamp::MAX.unix_microseconds())
        .prop_map(|microseconds| Timestamp::from_unix_microseconds(microseconds).unwrap())
}

fn dates() -> impl Strategy<Value = Date> {
    (Date::MIN.unix_days()..=Date::MAX.unix_days())
        .prop_map(|days| Date::from_unix_days(days).unwrap())
}

fn times() -> impl Strategy<Value = Time> {
    (0..=Time::MAX.microseconds_since_midnight())
        .prop_map(|microseconds| Time::from_microseconds_since_midnight(microseconds).unwrap())
}

fn fraction_text(microsecond: i32) -> impl Strategy<Value = String> {
    let mut spellings = vec![Just(format!(".{microsecond:06}"))];
    if microsecond % 1000 == 0 {
        spellings.push(Just(format!(".{:03}", microsecond / 1000)));
    }
    if microsecond == 0 {
        spellings.push(Just(String::new()));
    }
    proptest::strategy::Union::new(spellings)
}

proptest! {
    #[test]
    fn a_timestamp_prints_the_utc_reading_jiff_computes(timestamp in timestamps()) {
        let text = timestamp.to_string();
        prop_assert_eq!(text.parse::<Timestamp>().unwrap(), timestamp);
        if let Ok(instant) = jiff::Timestamp::try_from(timestamp) {
            let reading = jiff::tz::Offset::UTC.to_datetime(instant);
            let expected = format!(
                "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}.{:06}Z",
                reading.year(),
                reading.month(),
                reading.day(),
                reading.hour(),
                reading.minute(),
                reading.second(),
                reading.subsec_nanosecond() / 1000,
            );
            prop_assert_eq!(&text, &expected);
            prop_assert_eq!(Timestamp::try_from(instant).unwrap(), timestamp);
        } else {
            prop_assert!(timestamp.unix_microseconds() > 253_402_000_000_000_000);
        }
    }

    #[test]
    fn a_timestamp_reads_every_admitted_fraction_width(
        (timestamp, fraction) in timestamps().prop_flat_map(|timestamp| {
            let microsecond = i32::try_from(timestamp.unix_microseconds().rem_euclid(1_000_000)).unwrap();
            (Just(timestamp), fraction_text(microsecond))
        })
    ) {
        let canonical = timestamp.to_string();
        let text = format!("{}{fraction}Z", &canonical[..19]);
        prop_assert_eq!(text.parse::<Timestamp>().unwrap(), timestamp);
    }

    #[test]
    fn a_date_is_the_day_jiff_counts_from_the_epoch(date in dates()) {
        let expected = jiff::civil::Date::constant(1970, 1, 1)
            .checked_add(jiff::Span::new().days(date.unix_days()))
            .unwrap();
        prop_assert_eq!(
            (date.year(), date.month(), date.day()),
            (i32::from(expected.year()), expected.month().cast_unsigned(), expected.day().cast_unsigned())
        );
        prop_assert_eq!(jiff::civil::Date::from(date), expected);
        prop_assert_eq!(Date::try_from(expected).unwrap(), date);
        prop_assert_eq!(Date::from_ymd(date.year(), date.month(), date.day()), Some(date));
        prop_assert_eq!(date.to_string().parse::<Date>().unwrap(), date);
        prop_assert_eq!(date.to_string(), expected.to_string());
    }

    #[test]
    fn a_time_round_trips_its_text_and_jiff(time in times()) {
        prop_assert_eq!(time.to_string().parse::<Time>().unwrap(), time);
        let reading = jiff::civil::Time::from(time);
        prop_assert_eq!(Time::try_from(reading).unwrap(), time);
        let microseconds = i64::from(reading.hour()) * 3_600_000_000
            + i64::from(reading.minute()) * 60_000_000
            + i64::from(reading.second()) * 1_000_000
            + i64::from(reading.subsec_nanosecond() / 1000);
        prop_assert_eq!(microseconds.cast_unsigned(), time.microseconds_since_midnight());
        prop_assert!(microseconds < MICROSECONDS_PER_DAY);
    }

    #[test]
    fn a_jiff_instant_converts_exactly_when_it_is_a_whole_microsecond(
        second in -62_135_596_800_i64..253_402_000_000,
        nanosecond in 0..1_000_000_000_i32,
    ) {
        let instant = jiff::Timestamp::new(second, nanosecond).unwrap();
        let converted = Timestamp::try_from(instant);
        if nanosecond % 1000 == 0 {
            prop_assert_eq!(converted.unwrap().unix_microseconds(), instant.as_microsecond());
        } else {
            prop_assert!(converted.is_err());
        }
    }
}
