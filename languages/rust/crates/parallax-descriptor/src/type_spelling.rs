//! The spelling of a Neutral Type, read and written in one place.

use parallax_core::NeutralType;
use parallax_yaml_json::JsonValue;

use crate::element::{Element, ElementResult};

const SCALARS: [(NeutralType, &str); 11] = [
    (NeutralType::Boolean, "boolean"),
    (NeutralType::Int32, "int32"),
    (NeutralType::Int64, "int64"),
    (NeutralType::Float32, "float32"),
    (NeutralType::Float64, "float64"),
    (NeutralType::String, "string"),
    (NeutralType::Bytes, "bytes"),
    (NeutralType::Date, "date"),
    (NeutralType::Time, "time"),
    (NeutralType::Timestamp, "timestamp"),
    (NeutralType::Uuid, "uuid"),
];

pub(crate) fn read(element: &Element<'_>) -> ElementResult<NeutralType> {
    let spelling = element.as_text()?;
    SCALARS
        .iter()
        .find_map(|&(neutral_type, scalar)| (scalar == spelling).then_some(neutral_type))
        .or_else(|| numeric(spelling))
        .ok_or_else(|| {
            element.value_violation(
                "type-spelling-invalid",
                format!("{spelling} denotes no Neutral Type"),
            )
        })
}

/// `numeric(<precision>,<scale>)` with canonical digits inside core's bounds.
fn numeric(spelling: &str) -> Option<NeutralType> {
    let (precision, scale) = spelling
        .strip_prefix("numeric(")?
        .strip_suffix(')')?
        .split_once(',')?;
    NeutralType::numeric(canonical_digits(precision)?, canonical_digits(scale)?)
}

fn canonical_digits(digits: &str) -> Option<u32> {
    let canonical = digits == "0" || !digits.starts_with('0');
    canonical
        .then(|| digits.parse().ok())
        .flatten()
        .filter(|_| digits.bytes().all(|byte| byte.is_ascii_digit()))
}

pub(crate) fn write(neutral_type: NeutralType) -> JsonValue {
    let spelling = match neutral_type {
        NeutralType::Numeric(numeric) => {
            format!("numeric({},{})", numeric.precision(), numeric.scale())
        }
        scalar => SCALARS
            .iter()
            .find_map(|&(candidate, spelling)| (candidate == scalar).then_some(spelling))
            .unwrap_or_default()
            .to_owned(),
    };
    JsonValue::String(spelling)
}

#[cfg(test)]
mod tests;
