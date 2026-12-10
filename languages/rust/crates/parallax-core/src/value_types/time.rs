use std::fmt;
use std::str::FromStr;

use super::error::ConversionError;
use super::spelling::{Refusal, decimal, two_digits};

const MICROSECONDS_PER_SECOND: u64 = 1_000_000;
const MICROSECONDS_PER_DAY: u64 = 86_400 * MICROSECONDS_PER_SECOND;

/// A timezone-naive wall-clock time of day at microsecond precision, from
/// `00:00:00` through `23:59:59.999999`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Time(u64);

impl Time {
    pub const MIN: Self = Self(0);
    pub const MAX: Self = Self(MICROSECONDS_PER_DAY - 1);

    /// The time `microseconds` after midnight, or `None` from `24:00:00` on.
    #[must_use]
    pub const fn from_microseconds_since_midnight(microseconds: u64) -> Option<Self> {
        if microseconds < MICROSECONDS_PER_DAY {
            Some(Self(microseconds))
        } else {
            None
        }
    }

    #[must_use]
    pub const fn microseconds_since_midnight(self) -> u64 {
        self.0
    }

    /// The time of a clock reading, or `None` when a part is out of its range;
    /// a leap second is no Parallax time.
    #[must_use]
    pub fn from_hms_micro(hour: u8, minute: u8, second: u8, microsecond: u32) -> Option<Self> {
        (hour < 24 && minute < 60 && second < 60 && microsecond < 1_000_000).then(|| {
            let seconds = (u64::from(hour) * 60 + u64::from(minute)) * 60 + u64::from(second);
            Self(seconds * MICROSECONDS_PER_SECOND + u64::from(microsecond))
        })
    }

    /// The time `hh:mm:ss` spells, with no fraction or a fraction of three or
    /// six digits.
    pub(crate) fn parse(text: &[u8]) -> Result<Self, Refusal> {
        let &[h1, h2, b':', m1, m2, b':', s1, s2, ref fraction @ ..] = text else {
            return Err(Refusal::Malformed);
        };
        let microsecond = match fraction {
            [] => 0,
            [b'.', digits @ ..] if digits.len() == 3 => decimal(digits)? * 1000,
            [b'.', digits @ ..] if digits.len() == 6 => decimal(digits)?,
            _ => return Err(Refusal::Malformed),
        };
        let [hour, minute, second] = [[h1, h2], [m1, m2], [s1, s2]].map(two_digits);
        Self::from_hms_micro(hour?, minute?, second?, microsecond).ok_or(Refusal::Impossible)
    }

    /// Writes `hh:mm:ss`, leaving out the fraction.
    pub(super) fn write_clock(self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let seconds = self.0 / MICROSECONDS_PER_SECOND;
        write!(
            formatter,
            "{:02}:{:02}:{:02}",
            seconds / 3600,
            seconds / 60 % 60,
            seconds % 60
        )
    }

    pub(super) const fn subsecond_microseconds(self) -> u64 {
        self.0 % MICROSECONDS_PER_SECOND
    }
}

impl fmt::Display for Time {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.write_clock(formatter)?;
        match self.subsecond_microseconds() {
            0 => Ok(()),
            microsecond => write!(formatter, ".{microsecond:06}"),
        }
    }
}

impl FromStr for Time {
    type Err = ConversionError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        Self::parse(text.as_bytes()).map_err(|refusal| {
            let reason = match refusal {
                Refusal::Malformed => {
                    "expected `hh:mm:ss`, with no fraction or a fraction of three or six digits"
                }
                Refusal::Impossible => "no such time of day",
            };
            ConversionError::spelling("Time", text, reason)
        })
    }
}

#[cfg(feature = "jiff")]
impl From<Time> for jiff::civil::Time {
    #[expect(
        clippy::cast_possible_truncation,
        reason = "each part of a time of day fits jiff's narrower integers"
    )]
    fn from(time: Time) -> Self {
        let seconds = time.0 / MICROSECONDS_PER_SECOND;
        Self::constant(
            (seconds / 3600) as i8,
            (seconds / 60 % 60) as i8,
            (seconds % 60) as i8,
            (time.subsecond_microseconds() * 1000) as i32,
        )
    }
}

#[cfg(feature = "jiff")]
impl TryFrom<jiff::civil::Time> for Time {
    type Error = ConversionError;

    fn try_from(time: jiff::civil::Time) -> Result<Self, Self::Error> {
        let nanosecond = time.subsec_nanosecond().cast_unsigned();
        nanosecond
            .is_multiple_of(1000)
            .then(|| {
                Self::from_hms_micro(
                    time.hour().cast_unsigned(),
                    time.minute().cast_unsigned(),
                    time.second().cast_unsigned(),
                    nanosecond / 1000,
                )
            })
            .flatten()
            .ok_or_else(|| {
                ConversionError::new(format!(
                    "jiff time {time} is finer than a Parallax Time's microsecond"
                ))
            })
    }
}
