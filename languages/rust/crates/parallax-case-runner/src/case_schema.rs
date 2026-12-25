//! The codes the case schema
//! (`core/schemas/compatibility-case.schema.json`) admits.

use std::collections::BTreeSet;
use std::sync::LazyLock;

use parallax_yaml_json::{JsonValue, from_value, parse_json};

static CASE_SCHEMA: LazyLock<Result<JsonValue, String>> = LazyLock::new(|| {
    parse_json(include_str!(
        "../../../../../core/schemas/compatibility-case.schema.json"
    ))
    .map_err(|error| error.to_string())
});

/// Every code a case names a raised error by: the values the case schema
/// admits for a `rejectedRule` or an `expectError`.
static RAISED_CODES: LazyLock<Result<BTreeSet<String>, String>> = LazyLock::new(|| {
    let schema = CASE_SCHEMA.as_ref().map_err(Clone::clone)?;
    Ok(raised_codes(schema, member(schema, "$defs")))
});

fn member<'v>(value: &'v JsonValue, key: &str) -> Option<&'v JsonValue> {
    match value {
        JsonValue::Mapping(fields) => fields.get(key),
        _ => None,
    }
}

fn raised_codes(node: &JsonValue, definitions: Option<&JsonValue>) -> BTreeSet<String> {
    match node {
        JsonValue::Mapping(fields) => fields
            .iter()
            .flat_map(|(key, value)| {
                let raised = matches!(key, "rejectedRule" | "expectError");
                let mut codes = raised_codes(value, definitions);
                codes.extend(
                    raised
                        .then(|| admitted(value, definitions))
                        .into_iter()
                        .flatten(),
                );
                codes
            })
            .collect(),
        JsonValue::Sequence(items) => items
            .iter()
            .flat_map(|item| raised_codes(item, definitions))
            .collect(),
        _ => BTreeSet::new(),
    }
}

/// The strings the schema `node` admits, itself or through the definition it
/// refers to.
fn admitted(node: &JsonValue, definitions: Option<&JsonValue>) -> Vec<String> {
    let referred = match member(node, "$ref") {
        Some(JsonValue::String(reference)) => reference
            .strip_prefix("#/$defs/")
            .and_then(|name| member(definitions?, name)),
        _ => None,
    };
    let node = referred.unwrap_or(node);
    let values = match member(node, "enum") {
        Some(JsonValue::Sequence(values)) => values.iter().collect(),
        _ => member(node, "const").into_iter().collect::<Vec<_>>(),
    };
    values
        .into_iter()
        .filter_map(|value| match value {
            JsonValue::String(code) => Some(code.clone()),
            _ => None,
        })
        .collect()
}

/// Whether core authors `code` to name a raised error, which any other code
/// names in this binding alone.
///
/// # Errors
///
/// The case schema does not read as JSON.
pub(crate) fn names_a_raised_error(code: &str) -> Result<bool, String> {
    let codes = RAISED_CODES.as_ref().map_err(Clone::clone)?;
    Ok(codes.contains(code))
}

static ISSUE_CODES: LazyLock<Result<Vec<String>, String>> = LazyLock::new(|| {
    let schema = CASE_SCHEMA.as_ref().map_err(Clone::clone)?;
    let codes = [
        "$defs",
        "rejectedIssues",
        "items",
        "properties",
        "code",
        "enum",
    ]
    .into_iter()
    .try_fold(schema, member)
    .ok_or("missing rejectedIssues vocabulary in the case schema")?;
    from_value(codes).map_err(|error| error.to_string())
});

/// Whether a case can state a formation issue by `code`: the values the case
/// schema admits for the `code` of a `rejectedIssues` record.
///
/// # Errors
///
/// The case schema does not read as JSON, or holds no such vocabulary.
pub fn names_an_issue(code: &str) -> Result<bool, String> {
    let codes = ISSUE_CODES.as_ref().map_err(Clone::clone)?;
    Ok(codes.iter().any(|admitted| admitted == code))
}
