//! `Uuid`, the serde form every value type shares, and `ConversionError`.

use std::fmt::Debug;

use parallax_core::{ConversionError, Date, Numeric, Time, Timestamp, Uuid, Value, Version};
use proptest::prelude::*;
use serde::Serialize;
use serde::de::DeserializeOwned;

#[test]
fn a_uuid_reads_only_lowercase_hyphenated_text() {
    let text = "0189a1b2-c3d4-7e5f-8a9b-0c1d2e3f4a5b";
    let value: Uuid = text.parse().unwrap();
    assert_eq!(value.to_string(), text);
    assert_eq!(value.as_bytes()[..2], [0x01, 0x89]);
    assert_eq!(Uuid::from_bytes(*value.as_bytes()), value);
    for text in [
        "0189A1B2-C3D4-7E5F-8A9B-0C1D2E3F4A5B",
        "0189a1b2c3d47e5f8a9b0c1d2e3f4a5b",
        "0189a1b2-c3d47-e5f-8a9b-0c1d2e3f4a5b",
        "0189a1b2-c3d4-7e5f-8a9b-0c1d2e3f4a5g",
        "{0189a1b2-c3d4-7e5f-8a9b-0c1d2e3f4a5b}",
        "",
    ] {
        assert_eq!(
            text.parse::<Uuid>().unwrap_err().to_string(),
            format!(
                "`{text}` is no Uuid: expected lowercase hyphenated `xxxxxxxx-xxxx-xxxx-xxxx-xxxxxxxxxxxx`"
            )
        );
    }
}

fn assert_text_serde<T>(value: &T, text: &str)
where
    T: Serialize + DeserializeOwned + PartialEq + Debug,
{
    let json = serde_json::to_string(value).unwrap();
    assert_eq!(json, format!("\"{text}\""));
    assert_eq!(&serde_json::from_str::<T>(&json).unwrap(), value);
    assert!(
        serde_json::from_str::<T>("42")
            .unwrap_err()
            .to_string()
            .contains("the text of a Parallax value")
    );
    assert!(
        serde_json::from_str::<T>("\"not a value\"")
            .unwrap_err()
            .to_string()
            .contains("`not a value` is no")
    );
}

#[test]
fn every_value_type_serializes_as_its_canonical_text() {
    let timestamp = "2026-01-15T09:30:00.123456Z";
    assert_text_serde(&timestamp.parse::<Timestamp>().unwrap(), timestamp);
    assert_text_serde(&"2026-01-15".parse::<Date>().unwrap(), "2026-01-15");
    assert_text_serde(
        &"09:30:00.500000".parse::<Time>().unwrap(),
        "09:30:00.500000",
    );
    assert_text_serde(&"-10.50".parse::<Numeric>().unwrap(), "-10.50");
    let uuid = "0189a1b2-c3d4-7e5f-8a9b-0c1d2e3f4a5b";
    assert_text_serde(&uuid.parse::<Uuid>().unwrap(), uuid);
}

#[test]
fn a_conversion_error_is_a_shareable_error() {
    fn shareable<E: std::error::Error + Send + Sync + Clone + PartialEq + 'static>(_: &E) {}
    let error: ConversionError = "nope".parse::<Date>().unwrap_err();
    shareable(&error);
    assert_eq!(error.clone(), error);
    assert_eq!(
        error.to_string(),
        "`nope` is no Date: expected `YYYY-MM-DD`"
    );
}

proptest! {
    #[test]
    fn a_uuid_spells_itself_as_the_uuid_crate_does(bytes in any::<[u8; 16]>()) {
        let value = Uuid::from_bytes(bytes);
        let community = uuid::Uuid::from(value);
        prop_assert_eq!(value.to_string(), community.to_string());
        prop_assert_eq!(value.to_string().parse::<Uuid>().unwrap(), value);
        prop_assert_eq!(Uuid::from(community), value);
        let uppercase = format!("{community:X}");
        let all_decimal = bytes.iter().all(|byte| byte & 0xf0 < 0xa0 && byte & 0x0f < 0x0a);
        prop_assert!(uppercase.parse::<Uuid>().is_err() || all_decimal);
    }
}

#[test]
fn a_version_is_an_integer_of_either_width_and_serializes_as_one() {
    assert_eq!(Version::of(&Value::Int32(3)), "3".parse().ok());
    assert_eq!(
        Version::of(&Value::Int64(1 << 40)).map(Version::get),
        Some(1 << 40)
    );
    assert_eq!(Version::of(&Value::String("3".to_owned())), None);
    let version: Version = "-7".parse().unwrap();
    assert_eq!(serde_json::to_string(&version).unwrap(), "-7");
    assert_eq!(serde_json::from_str::<Version>("-7").unwrap(), version);
    assert!(serde_json::from_str::<Version>("\"7\"").is_err());
}
