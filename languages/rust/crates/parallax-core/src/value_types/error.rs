use std::fmt;

/// A refused conversion into or out of a Parallax value type: text that is no
/// accepted spelling of a value, or a value the destination type cannot
/// represent exactly.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConversionError {
    message: String,
}

impl ConversionError {
    pub(super) fn new(message: String) -> Self {
        Self { message }
    }

    /// Text that does not spell a value of `type_name`, and why.
    pub(super) fn spelling(type_name: &str, text: &str, reason: &str) -> Self {
        Self::new(format!("`{text}` is no {type_name}: {reason}"))
    }
}

impl fmt::Display for ConversionError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl std::error::Error for ConversionError {}
