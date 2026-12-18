use std::fmt;
use std::str::FromStr;

use super::error::ConversionError;

/// Where the hyphens of a UUID's text stand.
const HYPHENS: [usize; 4] = [8, 13, 18, 23];

/// A 128-bit UUID value.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Uuid([u8; 16]);

impl Uuid {
    #[must_use]
    pub const fn from_bytes(bytes: [u8; 16]) -> Self {
        Self(bytes)
    }

    #[must_use]
    pub const fn as_bytes(&self) -> &[u8; 16] {
        &self.0
    }
}

impl fmt::Display for Uuid {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.iter().enumerate().try_for_each(|(index, byte)| {
            let hyphen = if matches!(index, 4 | 6 | 8 | 10) {
                "-"
            } else {
                ""
            };
            write!(formatter, "{hyphen}{byte:02x}")
        })
    }
}

impl FromStr for Uuid {
    type Err = ConversionError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let bytes = text.as_bytes();
        let hyphenated = bytes.len() == 36 && HYPHENS.iter().all(|&index| bytes[index] == b'-');
        let nibbles = bytes
            .iter()
            .enumerate()
            .filter(|(index, _)| !HYPHENS.contains(index))
            .map(|(_, &digit)| lowercase_hex(digit))
            .collect::<Option<Vec<u8>>>()
            .filter(|_| hyphenated);
        nibbles
            .and_then(|nibbles| {
                let (pairs, _) = nibbles.as_chunks::<2>();
                let octets = pairs.iter().map(|&[high, low]| high << 4 | low);
                <[u8; 16]>::try_from(octets.collect::<Vec<u8>>()).ok()
            })
            .map(Self)
            .ok_or_else(|| {
                ConversionError::spelling(
                    "Uuid",
                    text,
                    "expected lowercase hyphenated `xxxxxxxx-xxxx-xxxx-xxxx-xxxxxxxxxxxx`",
                )
            })
    }
}

fn lowercase_hex(digit: u8) -> Option<u8> {
    match digit {
        b'0'..=b'9' => Some(digit - b'0'),
        b'a'..=b'f' => Some(digit - b'a' + 10),
        _ => None,
    }
}

#[cfg(feature = "uuid")]
impl From<Uuid> for ::uuid::Uuid {
    fn from(value: Uuid) -> Self {
        Self::from_bytes(value.0)
    }
}

#[cfg(feature = "uuid")]
impl From<::uuid::Uuid> for Uuid {
    fn from(value: ::uuid::Uuid) -> Self {
        Self(value.into_bytes())
    }
}
