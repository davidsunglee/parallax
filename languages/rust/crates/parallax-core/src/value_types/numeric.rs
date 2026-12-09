use std::borrow::Cow;
use std::cmp::Ordering;
use std::fmt;
use std::hash::{Hash, Hasher};
use std::iter;
use std::str::FromStr;

use super::error::ConversionError;

/// An exact decimal value, `coefficient × 10^-scale`, of any number of digits.
///
/// Equality, ordering and hashing compare the values denoted, so `10.5`
/// equals `10.50`; the scale is what the value prints at.
#[derive(Debug, Clone)]
pub struct Numeric {
    coefficient: Coefficient,
    scale: u32,
}

/// A coefficient, held `Wide` only when it does not fit an `i128`, so each
/// coefficient has one representation.
#[derive(Debug, Clone)]
enum Coefficient {
    Inline(i128),
    /// Decimal digits, most significant first, with no leading zero.
    Wide {
        negative: bool,
        digits: Box<[u8]>,
    },
}

impl Numeric {
    #[must_use]
    pub fn from_i128(coefficient: i128, scale: u32) -> Self {
        Self {
            coefficient: Coefficient::Inline(coefficient),
            scale,
        }
    }

    /// The value of a sign, the coefficient's decimal digits (each `0..=9`,
    /// most significant first, leading zeros allowed) and a scale, or `None`
    /// when a digit is above 9. A zero is never negative.
    #[must_use]
    pub fn from_digits(negative: bool, digits: &[u8], scale: u32) -> Option<Self> {
        digits
            .iter()
            .all(|&digit| digit <= 9)
            .then(|| Self::from_magnitude(negative, digits, scale))
    }

    fn from_magnitude(negative: bool, digits: &[u8], scale: u32) -> Self {
        let leading_zeros = digits.iter().take_while(|&&digit| digit == 0).count();
        let significant = &digits[leading_zeros..];
        let negated = significant.iter().try_fold(0_i128, |sum, &digit| {
            sum.checked_mul(10)?.checked_sub(i128::from(digit))
        });
        let inline = negated.and_then(|negated| {
            if negative {
                Some(negated)
            } else {
                negated.checked_neg()
            }
        });
        let coefficient = inline.map_or_else(
            || Coefficient::Wide {
                negative,
                digits: significant.into(),
            },
            Coefficient::Inline,
        );
        Self { coefficient, scale }
    }

    #[must_use]
    pub fn scale(&self) -> u32 {
        self.scale
    }

    /// Whether the value is below zero; a zero never is.
    #[must_use]
    pub fn is_negative(&self) -> bool {
        match &self.coefficient {
            Coefficient::Inline(coefficient) => *coefficient < 0,
            Coefficient::Wide { negative, .. } => *negative,
        }
    }

    /// The coefficient, when it fits an `i128`.
    #[must_use]
    pub fn coefficient_i128(&self) -> Option<i128> {
        match self.coefficient {
            Coefficient::Inline(coefficient) => Some(coefficient),
            Coefficient::Wide { .. } => None,
        }
    }

    /// The coefficient's absolute decimal digits, most significant first,
    /// without leading zeros; a zero coefficient is the one digit `[0]`.
    #[must_use]
    pub fn digits(&self) -> Cow<'_, [u8]> {
        match &self.coefficient {
            Coefficient::Inline(coefficient) => Cow::Owned(
                coefficient
                    .unsigned_abs()
                    .to_string()
                    .bytes()
                    .map(|digit| digit - b'0')
                    .collect(),
            ),
            Coefficient::Wide { digits, .. } => Cow::Borrowed(digits),
        }
    }

    /// How many digits the coefficient has; a zero coefficient has one.
    #[must_use]
    pub fn precision(&self) -> u32 {
        match &self.coefficient {
            Coefficient::Inline(coefficient) => coefficient
                .unsigned_abs()
                .checked_ilog10()
                .map_or(1, |exponent| exponent + 1),
            Coefficient::Wide { digits, .. } => u32::try_from(digits.len()).unwrap_or(u32::MAX),
        }
    }

    /// The same value at `scale`, or `None` when it would drop a nonzero
    /// digit.
    #[must_use]
    pub fn rescaled(&self, scale: u32) -> Option<Self> {
        let Coefficient::Inline(coefficient) = self.coefficient else {
            return self.rescaled_digits(scale);
        };
        if coefficient == 0 {
            return Some(Self::from_i128(0, scale));
        }
        let inline = if scale >= self.scale {
            10_i128
                .checked_pow(scale - self.scale)
                .and_then(|factor| coefficient.checked_mul(factor))
                .map(Some)
        } else {
            10_i128
                .checked_pow(self.scale - scale)
                .map(|factor| (coefficient % factor == 0).then(|| coefficient / factor))
        };
        inline.map_or_else(
            || self.rescaled_digits(scale),
            |coefficient| coefficient.map(|coefficient| Self::from_i128(coefficient, scale)),
        )
    }

    fn rescaled_digits(&self, scale: u32) -> Option<Self> {
        let digits = self.digits();
        if scale >= self.scale {
            let zeros = iter::repeat_n(0, (scale - self.scale) as usize);
            let widened: Vec<u8> = digits.iter().copied().chain(zeros).collect();
            Some(Self::from_magnitude(self.is_negative(), &widened, scale))
        } else {
            let kept = digits.len().saturating_sub((self.scale - scale) as usize);
            let (kept_digits, dropped_digits) = digits.split_at(kept);
            dropped_digits
                .iter()
                .all(|&digit| digit == 0)
                .then(|| Self::from_magnitude(self.is_negative(), kept_digits, scale))
        }
    }

    /// The value at the smallest scale that holds it exactly.
    #[cfg(feature = "rust_decimal")]
    fn trimmed(&self) -> Self {
        let trailing_zeros = self
            .digits()
            .iter()
            .rev()
            .take_while(|&&digit| digit == 0)
            .count();
        let scale = self
            .scale
            .saturating_sub(u32::try_from(trailing_zeros).unwrap_or(u32::MAX));
        self.rescaled(scale).unwrap_or_else(|| self.clone())
    }

    /// The value's sign, then for a nonzero value the power of ten of its
    /// leading digit and its digits without trailing zeros: one triple per
    /// value, whatever its scale or representation.
    fn canonical(&self) -> (Ordering, i64, Vec<u8>) {
        let digits = self.digits();
        let significant =
            digits.len() - digits.iter().rev().take_while(|&&digit| digit == 0).count();
        if significant == 0 {
            (Ordering::Equal, 0, Vec::new())
        } else {
            let sign = if self.is_negative() {
                Ordering::Less
            } else {
                Ordering::Greater
            };
            let exponent = i64::try_from(digits.len()).unwrap_or(i64::MAX) - i64::from(self.scale);
            (sign, exponent, digits[..significant].to_vec())
        }
    }
}

/// How two inline values compare, when one rescales to the other's scale
/// within an `i128`.
fn compare_inline(left: i128, left_scale: u32, right: i128, right_scale: u32) -> Option<Ordering> {
    match left_scale.cmp(&right_scale) {
        Ordering::Equal => Some(left.cmp(&right)),
        Ordering::Less => 10_i128
            .checked_pow(right_scale - left_scale)
            .and_then(|factor| left.checked_mul(factor))
            .map(|left| left.cmp(&right)),
        Ordering::Greater => 10_i128
            .checked_pow(left_scale - right_scale)
            .and_then(|factor| right.checked_mul(factor))
            .map(|right| left.cmp(&right)),
    }
}

impl Ord for Numeric {
    fn cmp(&self, other: &Self) -> Ordering {
        let inline = match (&self.coefficient, &other.coefficient) {
            (Coefficient::Inline(left), Coefficient::Inline(right)) => {
                compare_inline(*left, self.scale, *right, other.scale)
            }
            _ => None,
        };
        inline.unwrap_or_else(|| {
            let (left_sign, left_exponent, left_digits) = self.canonical();
            let (right_sign, right_exponent, right_digits) = other.canonical();
            left_sign.cmp(&right_sign).then_with(|| {
                let magnitude = (left_exponent, left_digits).cmp(&(right_exponent, right_digits));
                if left_sign == Ordering::Less {
                    magnitude.reverse()
                } else {
                    magnitude
                }
            })
        })
    }
}

impl PartialOrd for Numeric {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl PartialEq for Numeric {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other) == Ordering::Equal
    }
}

impl Eq for Numeric {}

impl Hash for Numeric {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.canonical().hash(state);
    }
}

impl From<i32> for Numeric {
    fn from(value: i32) -> Self {
        Self::from_i128(i128::from(value), 0)
    }
}

impl From<i64> for Numeric {
    fn from(value: i64) -> Self {
        Self::from_i128(i128::from(value), 0)
    }
}

impl fmt::Display for Numeric {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let scale = self.scale as usize;
        let digits: String = self
            .digits()
            .iter()
            .map(|&digit| char::from(b'0' + digit))
            .collect();
        let padded = format!("{digits:0>width$}", width = scale + 1);
        let (integer, fraction) = padded.split_at(padded.len() - scale);
        let sign = if self.is_negative() { "-" } else { "" };
        let point = if scale == 0 { "" } else { "." };
        write!(formatter, "{sign}{integer}{point}{fraction}")
    }
}

impl FromStr for Numeric {
    type Err = ConversionError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let refuse = |reason| ConversionError::spelling("Numeric", text, reason);
        let (negative, unsigned) = text
            .strip_prefix('-')
            .map_or((false, text), |rest| (true, rest));
        let (integer, fraction) = unsigned
            .split_once('.')
            .map_or((unsigned, None), |(integer, fraction)| {
                (integer, Some(fraction))
            });
        let all_digits =
            |part: &str| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit());
        let well_formed = all_digits(integer)
            && (integer == "0" || !integer.starts_with('0'))
            && fraction.is_none_or(all_digits);
        if !well_formed {
            return Err(refuse(
                "expected plain decimal text such as `-12.50`, with no exponent, plus sign or unnecessary leading zero",
            ));
        }
        let fraction = fraction.unwrap_or_default();
        let digits: Vec<u8> = integer
            .bytes()
            .chain(fraction.bytes())
            .map(|byte| byte - b'0')
            .collect();
        if negative && digits.iter().all(|&digit| digit == 0) {
            return Err(refuse("a zero has no sign"));
        }
        let scale =
            u32::try_from(fraction.len()).map_err(|_| refuse("too many fraction digits"))?;
        Ok(Self::from_magnitude(negative, &digits, scale))
    }
}

#[cfg(feature = "rust_decimal")]
impl From<rust_decimal::Decimal> for Numeric {
    fn from(decimal: rust_decimal::Decimal) -> Self {
        Self::from_i128(decimal.mantissa(), decimal.scale())
    }
}

/// Keeps the value's scale where a `Decimal` can, and otherwise takes the
/// smallest scale that holds the value exactly; never rounds.
#[cfg(feature = "rust_decimal")]
impl TryFrom<Numeric> for rust_decimal::Decimal {
    type Error = ConversionError;

    fn try_from(value: Numeric) -> Result<Self, Self::Error> {
        let exact = |numeric: &Numeric| {
            numeric.coefficient_i128().and_then(|coefficient| {
                Self::try_from_i128_with_scale(coefficient, numeric.scale).ok()
            })
        };
        value
            .rescaled(value.scale.min(Self::MAX_SCALE))
            .as_ref()
            .and_then(exact)
            .or_else(|| exact(&value.trimmed()))
            .ok_or_else(|| {
                ConversionError::new(format!("{value} has no exact rust_decimal::Decimal"))
            })
    }
}
