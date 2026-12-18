use std::fmt;
use std::str::FromStr;

use super::civil::{FIRST_DAY, LAST_DAY, civil_from_days, days_from_civil, days_in_month};
use super::error::ConversionError;
use super::spelling::{Refusal, decimal, two_digits};

/// A timezone-naive proleptic-Gregorian calendar date from 0001-01-01 through
/// 9999-12-31.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Date(i32);

impl Date {
    pub const MIN: Self = Self(FIRST_DAY);
    pub const MAX: Self = Self(LAST_DAY);

    /// The date `days` after 1970-01-01, or `None` outside the range.
    #[must_use]
    pub const fn from_unix_days(days: i32) -> Option<Self> {
        if FIRST_DAY <= days && days <= LAST_DAY {
            Some(Self(days))
        } else {
            None
        }
    }

    /// Days from 1970-01-01 to this date, negative before it.
    #[must_use]
    pub const fn unix_days(self) -> i32 {
        self.0
    }

    /// The date of a year from 1 to 9999, or `None` when no such date exists.
    #[must_use]
    pub fn from_ymd(year: i32, month: u8, day: u8) -> Option<Self> {
        ((1..=9999).contains(&year)
            && (1..=12).contains(&month)
            && (1..=days_in_month(year, month)).contains(&day))
        .then(|| Self(days_from_civil(year, month, day)))
    }

    #[must_use]
    pub fn year(self) -> i32 {
        civil_from_days(self.0).0
    }

    #[must_use]
    pub fn month(self) -> u8 {
        civil_from_days(self.0).1
    }

    #[must_use]
    pub fn day(self) -> u8 {
        civil_from_days(self.0).2
    }

    /// The date `YYYY-MM-DD` spells.
    pub(crate) fn parse(text: &[u8]) -> Result<Self, Refusal> {
        let &[y1, y2, y3, y4, b'-', m1, m2, b'-', d1, d2] = text else {
            return Err(Refusal::Malformed);
        };
        let year = decimal(&[y1, y2, y3, y4])?.cast_signed();
        Self::from_ymd(year, two_digits([m1, m2])?, two_digits([d1, d2])?)
            .ok_or(Refusal::Impossible)
    }
}

impl fmt::Display for Date {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (year, month, day) = civil_from_days(self.0);
        write!(formatter, "{year:04}-{month:02}-{day:02}")
    }
}

impl FromStr for Date {
    type Err = ConversionError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        Self::parse(text.as_bytes()).map_err(|refusal| {
            let reason = match refusal {
                Refusal::Malformed => "expected `YYYY-MM-DD`",
                Refusal::Impossible => "no such date in the years 0001 to 9999",
            };
            ConversionError::spelling("Date", text, reason)
        })
    }
}

#[cfg(feature = "jiff")]
impl From<Date> for jiff::civil::Date {
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_possible_wrap,
        reason = "a year from 1 to 9999, a month and a day fit jiff's narrower integers"
    )]
    fn from(date: Date) -> Self {
        let (year, month, day) = civil_from_days(date.0);
        Self::constant(year as i16, month as i8, day as i8)
    }
}

#[cfg(feature = "jiff")]
impl TryFrom<jiff::civil::Date> for Date {
    type Error = ConversionError;

    fn try_from(date: jiff::civil::Date) -> Result<Self, Self::Error> {
        Self::from_ymd(
            i32::from(date.year()),
            date.month().cast_unsigned(),
            date.day().cast_unsigned(),
        )
        .ok_or_else(|| {
            ConversionError::new(format!(
                "jiff date {date} is outside a Parallax Date's years 0001 to 9999"
            ))
        })
    }
}
