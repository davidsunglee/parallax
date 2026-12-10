use std::fmt;
use std::str::FromStr;
use std::time::{Duration, SystemTime};

use super::civil::{FIRST_DAY, LAST_DAY};
use super::date::Date;
use super::error::ConversionError;
use super::spelling::Refusal;
use super::time::Time;

const MICROSECONDS_PER_DAY: i64 = 86_400_000_000;

/// An absolute UTC instant at microsecond precision, from
/// `0001-01-01T00:00:00.000000Z` through `9999-12-31T23:59:59.999999Z`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Timestamp(i64);

impl Timestamp {
    pub const MIN: Self = Self(FIRST_DAY as i64 * MICROSECONDS_PER_DAY);
    pub const MAX: Self = Self((LAST_DAY as i64 + 1) * MICROSECONDS_PER_DAY - 1);

    /// The instant `microseconds` after 1970-01-01T00:00:00Z, or `None`
    /// outside the range.
    #[must_use]
    pub const fn from_unix_microseconds(microseconds: i64) -> Option<Self> {
        if Self::MIN.0 <= microseconds && microseconds <= Self::MAX.0 {
            Some(Self(microseconds))
        } else {
            None
        }
    }

    /// Microseconds from 1970-01-01T00:00:00Z to this instant, negative before
    /// it.
    #[must_use]
    pub const fn unix_microseconds(self) -> i64 {
        self.0
    }

    /// The system clock's current instant, truncated to whole microseconds.
    #[must_use]
    pub fn now() -> Self {
        let microseconds =
            |elapsed: Duration| i64::try_from(elapsed.as_micros()).unwrap_or(i64::MAX);
        let since_epoch = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH);
        let signed =
            since_epoch.map_or_else(|before| -microseconds(before.duration()), microseconds);
        Self(signed.clamp(Self::MIN.0, Self::MAX.0))
    }

    #[expect(
        clippy::cast_possible_truncation,
        reason = "an in-range instant's day count fits an i32"
    )]
    fn date_and_time(self) -> (Date, Time) {
        let day = Date::from_unix_days(self.0.div_euclid(MICROSECONDS_PER_DAY) as i32);
        let time =
            Time::from_microseconds_since_midnight(self.0.rem_euclid(MICROSECONDS_PER_DAY) as u64);
        (day.unwrap_or(Date::MIN), time.unwrap_or(Time::MIN))
    }
}

impl fmt::Display for Timestamp {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (date, time) = self.date_and_time();
        write!(formatter, "{date}T")?;
        time.write_clock(formatter)?;
        write!(formatter, ".{:06}Z", time.subsecond_microseconds())
    }
}

impl FromStr for Timestamp {
    type Err = ConversionError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        Self::parse(text.as_bytes()).map_err(|refusal| {
            let reason = match refusal {
                Refusal::Malformed => {
                    "expected UTC text `YYYY-MM-DDThh:mm:ssZ`, with no fraction or a fraction of three or six digits before the `Z`"
                }
                Refusal::Impossible => "no such instant in the years 0001 to 9999",
            };
            ConversionError::spelling("Timestamp", text, reason)
        })
    }
}

impl Timestamp {
    /// The instant UTC text `YYYY-MM-DDThh:mm:ssZ` spells, with no fraction
    /// or a fraction of three or six digits.
    pub(crate) fn parse(text: &[u8]) -> Result<Self, Refusal> {
        let Some((date, [b'T', time @ .., b'Z'])) = text.split_at_checked(10) else {
            return Err(Refusal::Malformed);
        };
        let date = Date::parse(date);
        let time = Time::parse(time);
        // A malformed part outranks an impossible one, whichever part it is in.
        let (date, time) = match (date, time) {
            (Err(Refusal::Malformed), _) | (_, Err(Refusal::Malformed)) => Err(Refusal::Malformed),
            (date, time) => date.and_then(|date| time.map(|time| (date, time))),
        }?;
        let microseconds = i64::from(date.unix_days()) * MICROSECONDS_PER_DAY
            + time.microseconds_since_midnight().cast_signed();
        Ok(Timestamp(microseconds))
    }
}

#[cfg(feature = "jiff")]
impl TryFrom<Timestamp> for jiff::Timestamp {
    type Error = ConversionError;

    fn try_from(timestamp: Timestamp) -> Result<Self, Self::Error> {
        Self::from_microsecond(timestamp.0).map_err(|_| {
            ConversionError::new(format!(
                "{timestamp} is outside the range of a jiff::Timestamp"
            ))
        })
    }
}

#[cfg(feature = "jiff")]
impl TryFrom<jiff::Timestamp> for Timestamp {
    type Error = ConversionError;

    fn try_from(timestamp: jiff::Timestamp) -> Result<Self, Self::Error> {
        let refusal =
            |reason: &str| ConversionError::new(format!("jiff timestamp {timestamp} {reason}"));
        if timestamp.subsec_nanosecond() % 1000 == 0 {
            Self::from_unix_microseconds(timestamp.as_microsecond())
                .ok_or_else(|| refusal("is outside the years 0001 to 9999"))
        } else {
            Err(refusal("is finer than a Parallax Timestamp's microsecond"))
        }
    }
}
