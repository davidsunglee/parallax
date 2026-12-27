//! How values, rows and tables compare (`m-case-format`).

use parallax_yaml_json::JsonValue;

use crate::json::{index, integral, member, object, record, sequence, stated_index};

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

/// `value` as [`canonical`] reads it, a list's items in one order whichever
/// they are written in. Not a list otherwise.
fn unordered(value: &JsonValue) -> Option<Vec<String>> {
    let JsonValue::Sequence(items) = value else {
        return None;
    };
    let mut items: Vec<String> = items
        .iter()
        .map(|item| format!("{:?}", canonical(item)))
        .collect();
    items.sort();
    Some(items)
}

/// Whether `observed` lists the rows `stated` lists, in any order.
pub(super) fn same_rows(observed: Option<&JsonValue>, stated: &JsonValue) -> bool {
    let expected = unordered(stated);
    expected.is_some() && observed.and_then(unordered) == expected
}

/// Whether `observed` lists the rows `stated` lists, each row at a position
/// `issues`, the case's `storedDataIssues`, classifies in its own place and the
/// others in any order.
pub(super) fn same_classified_rows(
    observed: Option<&JsonValue>,
    stated: &JsonValue,
    issues: Option<&JsonValue>,
) -> bool {
    same_rows(observed, stated)
        && sequence(issues).iter().all(|entry| {
            let at = stated_index(member(entry, "ordinal"));
            let row = |rows| at.and_then(|at| sequence(rows).get(at)).map(canonical);
            let stated = row(Some(stated));
            stated.is_some() && row(observed) == stated
        })
}

/// Whether `observed` classifies the positions `stated` does, in result order,
/// each with the same set of issues.
pub(super) fn same_stored_data_issues(observed: Option<&JsonValue>, stated: &JsonValue) -> bool {
    let entry = |entry| record(entry, ["ordinal", "issues"]);
    let (JsonValue::Sequence(stated), Some(JsonValue::Sequence(observed))) = (stated, observed)
    else {
        return false;
    };
    stated.len() == observed.len()
        && stated.iter().zip(observed).all(|(stated, observed)| {
            let (Some([at, issues]), Some([observed_at, observed_issues])) =
                (entry(stated), entry(observed))
            else {
                return false;
            };
            let at = stated_index(Some(at));
            at.is_some()
                && index(Some(observed_at)) == at
                && same_rows(Some(observed_issues), issues)
        })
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
