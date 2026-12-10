/// Why text spells no value of a type.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Refusal {
    /// The text is not in the type's grammar.
    Malformed,
    /// The text is in the grammar but names no value, as `2026-02-30` does.
    Impossible,
}

/// The number that a few ASCII decimal digits spell.
pub(super) fn decimal(digits: &[u8]) -> Result<u32, Refusal> {
    if !digits.is_empty() && digits.iter().all(u8::is_ascii_digit) {
        Ok(digits
            .iter()
            .fold(0, |number, digit| number * 10 + u32::from(digit - b'0')))
    } else {
        Err(Refusal::Malformed)
    }
}

/// The number two ASCII decimal digits spell.
pub(super) fn two_digits(digits: [u8; 2]) -> Result<u8, Refusal> {
    decimal(&digits).and_then(|number| u8::try_from(number).map_err(|_| Refusal::Malformed))
}
