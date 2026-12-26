//! How values, rows and tables compare (`m-case-format`).

use parallax_yaml_json::{Float, JsonValue};

use crate::json::object;

/// `value` as a comparison reads it: every mapping's entries in key order,
/// since a mapping's equality ignores the order its keys are written in,
/// and every integral float but negative zero as its integer, since a
/// float position's canonical comparison reads `8` and `8.0` alike, tells
/// `-0.0` from `0` and observes a float's exact authored number.
#[must_use]
pub fn canonical(value: &JsonValue) -> JsonValue {
    match value {
        JsonValue::Mapping(mapping) => {
            let mut entries: Vec<(String, JsonValue)> = mapping
                .iter()
                .map(|(key, value)| (key.to_owned(), canonical(value)))
                .collect();
            entries.sort_by(|(left, _), (right, _)| left.cmp(right));
            object(entries)
        }
        JsonValue::Sequence(items) => JsonValue::Sequence(items.iter().map(canonical).collect()),
        JsonValue::Float(float) => integral(float).map_or_else(
            || value.clone(),
            |integer| JsonValue::Integer(integer.into()),
        ),
        other => other.clone(),
    }
}

/// `value` less each null member of a value object, which a Wire value omits.
pub(crate) fn present(value: &JsonValue) -> JsonValue {
    match value {
        JsonValue::Mapping(members) => object(
            members
                .iter()
                .filter(|(_, member)| !matches!(member, JsonValue::Null))
                .map(|(name, member)| (name, present(member))),
        ),
        JsonValue::Sequence(items) => JsonValue::Sequence(items.iter().map(present).collect()),
        scalar => scalar.clone(),
    }
}

/// The integer `float` is, where it is one other than negative zero: its
/// spelling, the shortest of its binary64 or the number written where that
/// binary64 could misread it, read exactly as a decimal is an integer.
fn integral(float: &Float) -> Option<i64> {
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

/// Whether `observed` lists the rows `stated` lists, in any order.
pub(super) fn same_rows(observed: Option<&JsonValue>, stated: &JsonValue) -> bool {
    let unordered = |rows: &JsonValue| match rows {
        JsonValue::Sequence(rows) => {
            let mut rows: Vec<String> = rows
                .iter()
                .map(|row| format!("{:?}", canonical(row)))
                .collect();
            rows.sort();
            Some(rows)
        }
        _ => None,
    };
    let expected = unordered(stated);
    expected.is_some() && observed.and_then(unordered) == expected
}

/// Whether `observed` holds the tables `stated` states and no other, each
/// with its rows in any order.
pub(super) fn same_table_state(observed: Option<&JsonValue>, stated: &JsonValue) -> bool {
    let same_tables = |observed: Option<&JsonValue>, stated: &JsonValue| {
        same_members(observed, stated, |observed, stated| {
            same_rows(Some(observed), stated)
        })
    };
    same_members(observed, stated, |observed, stated| {
        same_tables(Some(observed), stated)
    })
}

/// Whether two mappings hold the same keys, each pair of values agreeing.
fn same_members(
    observed: Option<&JsonValue>,
    stated: &JsonValue,
    agree: impl Fn(&JsonValue, &JsonValue) -> bool,
) -> bool {
    let (Some(JsonValue::Mapping(observed)), JsonValue::Mapping(stated)) = (observed, stated)
    else {
        return false;
    };
    observed.len() == stated.len()
        && stated.iter().all(|(key, stated)| {
            observed
                .get(key)
                .is_some_and(|observed| agree(observed, stated))
        })
}
