use std::cmp::Ordering;
use std::fmt;

/// An integer as written, of any size, ordered by value.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Integer(Magnitude);

/// One spelling per value: an integer `i64` holds is never `Beyond`.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum Magnitude {
    Within(i64),
    /// Decimal digits without leading zeros.
    Beyond {
        negative: bool,
        digits: Box<str>,
    },
}

impl Integer {
    #[must_use]
    pub fn as_i64(&self) -> Option<i64> {
        match self.0 {
            Magnitude::Within(value) => Some(value),
            Magnitude::Beyond { .. } => None,
        }
    }

    /// The integer `digits` spell in `radix`, negated when `negative`; `None`
    /// unless `digits` is a nonempty run of that radix's digits.
    pub(crate) fn from_digits(negative: bool, digits: &str, radix: u32) -> Option<Self> {
        if digits.is_empty() || !digits.chars().all(|digit| digit.is_digit(radix)) {
            return None;
        }
        let signed = if negative {
            format!("-{digits}")
        } else {
            digits.to_owned()
        };
        Some(i64::from_str_radix(&signed, radix).map_or_else(
            |_| match radix {
                10 => Self::beyond(negative, digits),
                _ => Self::beyond(negative, &decimal_digits(digits, radix)),
            },
            |value| Self(Magnitude::Within(value)),
        ))
    }

    /// The bytes of digits the integer owns beyond its fixed size.
    pub(crate) fn owned_bytes(&self) -> usize {
        match &self.0 {
            Magnitude::Within(_) => 0,
            Magnitude::Beyond { digits, .. } => digits.len(),
        }
    }

    /// The integer a finite float with no fractional part equals exactly.
    fn from_integral(value: f64) -> Option<Self> {
        let written = format!("{value:.0}");
        let (negative, digits) = written
            .strip_prefix('-')
            .map_or((false, written.as_str()), |digits| (true, digits));
        Self::from_digits(negative, digits, 10)
    }

    fn beyond(negative: bool, digits: &str) -> Self {
        let digits = digits.trim_start_matches('0');
        Self(Magnitude::Beyond {
            negative,
            digits: digits.into(),
        })
    }

    /// Compares by value with a float, exactly; `None` against NaN.
    pub(crate) fn cmp_float(&self, float: f64) -> Option<Ordering> {
        if float.is_nan() {
            None
        } else if float.is_infinite() {
            Some(if float > 0.0 {
                Ordering::Less
            } else {
                Ordering::Greater
            })
        } else if float.fract() == 0.0 {
            Self::from_integral(float).map(|exact| self.cmp(&exact))
        } else {
            // A fractional float is below 2^52 in magnitude, so rounding the
            // integer to a float never carries it across the float.
            self.to_string()
                .parse::<f64>()
                .ok()
                .and_then(|rounded| rounded.partial_cmp(&float))
        }
    }
}

/// The decimal digits of `digits` read in `radix`, most significant first.
fn decimal_digits(digits: &str, radix: u32) -> String {
    digits
        .chars()
        .filter_map(|digit| digit.to_digit(radix))
        .fold(Vec::new(), |mut places, digit| {
            times_plus(&mut places, radix, digit);
            places
        })
        .iter()
        .rev()
        .filter_map(|place| char::from_digit(*place, 10))
        .collect()
}

/// Sets `places`, decimal digits least significant first, to `places` times
/// `factor` plus `addend`.
fn times_plus(places: &mut Vec<u32>, factor: u32, addend: u32) {
    let carry = places.iter_mut().fold(addend, |carry, place| {
        let value = *place * factor + carry;
        *place = value % 10;
        value / 10
    });
    places.extend(
        std::iter::successors(Some(carry), |rest| Some(rest / 10))
            .take_while(|rest| *rest > 0)
            .map(|rest| rest % 10),
    );
}

impl From<i64> for Integer {
    fn from(value: i64) -> Self {
        Self(Magnitude::Within(value))
    }
}

impl Ord for Integer {
    fn cmp(&self, other: &Self) -> Ordering {
        let sign = |magnitude: &Magnitude| match magnitude {
            Magnitude::Beyond { negative: true, .. } => 0,
            Magnitude::Within(_) => 1,
            Magnitude::Beyond {
                negative: false, ..
            } => 2,
        };
        match (&self.0, &other.0) {
            (Magnitude::Within(left), Magnitude::Within(right)) => left.cmp(right),
            (
                Magnitude::Beyond {
                    negative,
                    digits: left,
                },
                Magnitude::Beyond {
                    negative: other_negative,
                    digits: right,
                },
            ) if negative == other_negative => {
                let by_magnitude = left.len().cmp(&right.len()).then_with(|| left.cmp(right));
                if *negative {
                    by_magnitude.reverse()
                } else {
                    by_magnitude
                }
            }
            (left, right) => sign(left).cmp(&sign(right)),
        }
    }
}

impl PartialOrd for Integer {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl fmt::Display for Integer {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.0 {
            Magnitude::Within(value) => value.fmt(formatter),
            Magnitude::Beyond {
                negative: true,
                digits,
            } => write!(formatter, "-{digits}"),
            Magnitude::Beyond { digits, .. } => formatter.write_str(digits),
        }
    }
}
