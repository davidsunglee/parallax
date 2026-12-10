use std::error::Error;
use std::fmt;

use serde::Serialize;

use crate::{JsonValue, parse_json};

/// The tree `value` serializes to, built from the JSON `serde_json` writes
/// for it.
///
/// A `f32` therefore becomes the float its shortest round trip spells, not
/// its exact widening, so `0.1_f32` is the tree's `0.1`; an integer of any
/// width keeps every digit; a unit is null; and an enum variant is written as
/// `serde_json` writes it.
///
/// # Errors
///
/// [`ToValueError`] when `value` refuses to serialize, writes a map key
/// `serde_json` cannot spell as a string, or writes one key twice.
pub fn to_value<T: Serialize + ?Sized>(value: &T) -> Result<JsonValue, ToValueError> {
    let text = serde_json::to_string(value).map_err(ToValueError::new)?;
    parse_json(&text).map_err(ToValueError::new)
}

/// Why a value builds no tree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToValueError {
    message: String,
}

impl ToValueError {
    fn new(cause: impl fmt::Display) -> Self {
        Self {
            message: cause.to_string(),
        }
    }
}

impl fmt::Display for ToValueError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl Error for ToValueError {}
