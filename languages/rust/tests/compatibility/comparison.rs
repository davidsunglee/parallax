//! Comparisons shared by the database and database-free compatibility sweeps.

use parallax_yaml_json::{Float, JsonValue, Mapping};

/// `value` as a comparison reads it: every mapping's entries in key order,
/// since a mapping's equality ignores the order its keys are written in,
/// and every integral float but negative zero as its integer, since a
/// float position's canonical comparison reads `8` and `8.0` alike, tells
/// `-0.0` from `0` and observes a float's exact authored number.
pub fn canonical(value: &JsonValue) -> JsonValue {
    match value {
        JsonValue::Mapping(mapping) => {
            let mut entries: Vec<(String, JsonValue)> = mapping
                .iter()
                .map(|(key, value)| (key.to_owned(), canonical(value)))
                .collect();
            entries.sort_by(|(left, _), (right, _)| left.cmp(right));
            JsonValue::Mapping(Mapping::from_entries(entries).unwrap())
        }
        JsonValue::Sequence(items) => JsonValue::Sequence(items.iter().map(canonical).collect()),
        JsonValue::Float(float) => integral(float).map_or_else(
            || value.clone(),
            |integer| JsonValue::Integer(integer.into()),
        ),
        other => other.clone(),
    }
}

/// The integer `float` is, where it is one other than negative zero: its
/// spelling, the shortest of its binary64 or the number written where that
/// binary64 could misread it, spells an integer.
fn integral(float: &Float) -> Option<i64> {
    let integer: i64 = float.to_string().parse().ok()?;
    (integer != 0 || float.to_f64().is_sign_positive()).then_some(integer)
}

pub fn rejection(value: &JsonValue) -> Option<(&'static str, JsonValue)> {
    let JsonValue::Mapping(fields) = value else {
        return None;
    };
    match (fields.get("rejectedRule"), fields.get("rejectedIssues")) {
        (Some(rule @ JsonValue::String(_)), None) => Some(("rejectedRule", rule.clone())),
        (None, Some(issues @ JsonValue::Sequence(records))) if records.len() >= 2 => {
            Some(("rejectedIssues", canonical(issues)))
        }
        _ => None,
    }
}

pub fn refused(
    then: &JsonValue,
    observations: Option<&JsonValue>,
    emissions: Option<&JsonValue>,
) -> bool {
    let Some(observed @ JsonValue::Mapping(fields)) = observations else {
        return false;
    };
    matches!(emissions, Some(JsonValue::Sequence(items)) if items.is_empty())
        && matches!(fields.get("databaseCalls"), Some(JsonValue::Integer(calls)) if calls.as_i64() == Some(0))
        && rejection(then).is_some_and(|expected| Some(expected) == rejection(observed))
}
