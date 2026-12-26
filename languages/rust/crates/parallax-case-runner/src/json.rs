//! Reading the trees a case states and building the trees a run observes.

use std::time::Duration;

use parallax_yaml_json::{Integer, JsonValue, Mapping};

/// The member `key` of `value`, where it is a mapping holding one.
pub(crate) fn member<'v>(value: &'v JsonValue, key: &str) -> Option<&'v JsonValue> {
    match value {
        JsonValue::Mapping(fields) => fields.get(key),
        _ => None,
    }
}

/// What `stated` says of Postgres: its entry there where it is keyed by dialect,
/// and otherwise itself, which holds on every dialect.
pub(crate) fn on_postgres(stated: &JsonValue) -> Option<&JsonValue> {
    match stated {
        JsonValue::Mapping(dialects) => dialects.get("postgres"),
        stated => Some(stated),
    }
}

/// The members `keys` of `value`, where it is a mapping holding those and no
/// other.
pub(crate) fn record<'v, const N: usize>(
    value: &'v JsonValue,
    keys: [&str; N],
) -> Option<[&'v JsonValue; N]> {
    let JsonValue::Mapping(fields) = value else {
        return None;
    };
    let members: Vec<_> = keys
        .iter()
        .map(|key| fields.get(key))
        .collect::<Option<_>>()?;
    members.try_into().ok().filter(|_| fields.len() == N)
}

/// Refuses `stated`, what a case states at `place`, where it holds a member
/// beside those `read`, which would otherwise pass unread.
pub(crate) fn only(stated: &Mapping, read: &[&str], place: &str) -> Result<(), String> {
    match stated.iter().find(|(name, _)| !read.contains(name)) {
        Some((name, _)) => Err(format!("{place} states {name}, which nothing reads")),
        None => Ok(()),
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

/// The index or count `value` states, where it states one.
pub(crate) fn index(value: Option<&JsonValue>) -> Option<usize> {
    match value {
        Some(JsonValue::Integer(index)) => index.as_i64().and_then(|at| usize::try_from(at).ok()),
        _ => None,
    }
}

/// `delay` in seconds, as the binary64 its decimal spelling reads as.
/// [`Duration::as_secs_f64`] rounds the fraction before it adds the whole, which
/// makes 1.14 s `1.1400000000000001`.
pub(crate) fn seconds(delay: Duration) -> f64 {
    delay.div_duration_f64(Duration::from_secs(1))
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
