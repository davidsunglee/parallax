//! Reading the trees a case states and building the trees a run observes.

use parallax_yaml_json::{Integer, JsonValue, Mapping};

/// The member `key` of `value`, where it is a mapping holding one.
pub(crate) fn member<'v>(value: &'v JsonValue, key: &str) -> Option<&'v JsonValue> {
    match value {
        JsonValue::Mapping(fields) => fields.get(key),
        _ => None,
    }
}

/// The items of `value`, none where it is no list.
pub(crate) fn sequence(value: Option<&JsonValue>) -> &[JsonValue] {
    match value {
        Some(JsonValue::Sequence(items)) => items,
        _ => &[],
    }
}

/// The text of `value`, empty where it is no string.
pub(crate) fn text(value: Option<&JsonValue>) -> &str {
    match value {
        Some(JsonValue::String(text)) => text,
        _ => "",
    }
}

/// The index `value` states, where it states one.
pub(crate) fn index(value: Option<&JsonValue>) -> Option<usize> {
    match value {
        Some(JsonValue::Integer(index)) => index.as_i64().and_then(|at| usize::try_from(at).ok()),
        _ => None,
    }
}

pub(crate) fn string(text: impl Into<String>) -> JsonValue {
    JsonValue::String(text.into())
}

pub(crate) fn count(counted: impl TryInto<i64>) -> JsonValue {
    JsonValue::Integer(Integer::from(counted.try_into().unwrap_or(i64::MAX)))
}

pub(crate) fn object<K: Into<String>>(
    entries: impl IntoIterator<Item = (K, JsonValue)>,
) -> JsonValue {
    JsonValue::Mapping(mapping(entries))
}

#[expect(
    clippy::expect_used,
    reason = "every object built here is written with distinct keys"
)]
pub(crate) fn mapping<K: Into<String>>(
    entries: impl IntoIterator<Item = (K, JsonValue)>,
) -> Mapping {
    Mapping::from_entries(entries.into_iter().map(|(key, value)| (key.into(), value)))
        .expect("an object's keys are distinct")
}
