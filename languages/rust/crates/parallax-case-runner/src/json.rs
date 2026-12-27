//! Reading the trees a case states and building the trees a run observes.

use std::time::Duration;

use parallax_yaml_json::{Float, Integer, JsonValue, Mapping};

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

/// The index or count a run observed as `value`, which it reports as an
/// integer.
pub(crate) fn index(value: Option<&JsonValue>) -> Option<usize> {
    match value {
        Some(JsonValue::Integer(index)) => index.as_i64().and_then(|at| usize::try_from(at).ok()),
        _ => None,
    }
}

/// The index, count, size or offset a case states as `value`, in any spelling
/// its schema reads as an integer.
pub(crate) fn stated_index(value: Option<&JsonValue>) -> Option<usize> {
    match value? {
        JsonValue::Integer(integer) => integer.to_string().parse().ok(),
        value => stated_integer(value).and_then(|at| usize::try_from(at).ok()),
    }
}

/// The integer a case states as `value`, in any spelling its schema reads as
/// one: `2` or `2.0`.
pub(crate) fn stated_integer(value: &JsonValue) -> Option<i64> {
    match value {
        JsonValue::Integer(integer) => integer.as_i64(),
        JsonValue::Float(float) => integral(float),
        _ => None,
    }
}

/// The integer `float` is, where it is one other than negative zero: its
/// spelling, the shortest of its binary64 or the number written where that
/// binary64 could misread it, read exactly as a decimal is an integer.
pub(crate) fn integral(float: &Float) -> Option<i64> {
    let spelling = float.to_string();
    let (negative, unsigned) = spelling
        .strip_prefix('-')
        .map_or((false, spelling.as_str()), |unsigned| (true, unsigned));
    let (mantissa, exponent) = unsigned.split_once(['e', 'E']).unwrap_or((unsigned, "0"));
    let (whole, fraction) = mantissa.split_once('.').unwrap_or((mantissa, ""));
    let digits = format!("{whole}{fraction}");
    let significant = digits.trim_end_matches('0');
    if significant.trim_start_matches('0').is_empty() {
        return (!negative).then_some(0);
    }
    let count = |text: &str| i64::try_from(text.len()).ok();
    let scale =
        exponent.parse::<i64>().ok()? - count(fraction)? + count(&digits)? - count(significant)?;
    let magnitude = significant
        .parse::<i128>()
        .ok()?
        .checked_mul(10_i128.checked_pow(u32::try_from(scale).ok()?)?)?;
    i64::try_from(if negative { -magnitude } else { magnitude }).ok()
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
