use std::fmt::{Display, LowerExp};
use std::str::FromStr;

use super::LiteralRefusal::{self, Noncanonical, OutOfSpace, TypeMismatch};
use crate::value::{Numeric, NumericParameters};

/// A literal's number, as precisely as its deserializer handed it over.
#[derive(Debug, Clone, PartialEq)]
pub struct LiteralNumber(Carrier);

#[cfg_attr(
    not(feature = "serde"),
    allow(dead_code, reason = "only a deserializer builds a literal's number")
)]
#[derive(Debug, Clone, PartialEq)]
enum Carrier {
    Integer(i64),
    /// JSON number text, which each declared type reads once, from the
    /// digits.
    Digits(Box<str>),
    /// A float handed over as a binary64 alone, its written digits lost.
    Binary64(f64),
}

/// The smallest magnitude at which a binary64 stands for several integers.
const INEXACT_INTEGERS: f64 = 9_007_199_254_740_992.0;

#[cfg_attr(
    not(feature = "serde"),
    allow(dead_code, reason = "only a deserializer builds a literal's number")
)]
impl LiteralNumber {
    pub(crate) fn integer(value: i64) -> Self {
        Self(Carrier::Integer(value))
    }

    /// An integer of any width serde holds, by its digits beyond `i64`.
    pub(crate) fn whole<T: TryInto<i64> + ToString>(value: T) -> Self {
        let digits = value.to_string();
        value
            .try_into()
            .map_or_else(|_| Self(Carrier::Digits(digits.into())), Self::integer)
    }

    /// The number JSON number text `digits` writes; `None` when `digits` is
    /// no JSON number.
    pub(crate) fn digits(digits: String) -> Option<Self> {
        is_json_number(&digits).then(|| Self(Carrier::Digits(digits.into())))
    }

    pub(crate) fn binary64(value: f64) -> Self {
        Self(Carrier::Binary64(value))
    }
}

/// A number as every serde format writes one.
#[cfg(feature = "serde")]
pub(super) enum WrittenNumber {
    Signed(i64),
    Unsigned(u64),
    Binary64(f64),
}

#[cfg(feature = "serde")]
impl LiteralNumber {
    /// The number as every format writes it; none for digits that no 64-bit
    /// integer holds, however they are written, and no binary64 spells.
    pub(super) fn written(&self) -> Option<WrittenNumber> {
        match &self.0 {
            Carrier::Integer(integer) => Some(WrittenNumber::Signed(*integer)),
            Carrier::Binary64(float) => Some(WrittenNumber::Binary64(*float)),
            Carrier::Digits(digits) => digits
                .parse()
                .map(WrittenNumber::Signed)
                .or_else(|_| digits.parse().map(WrittenNumber::Unsigned))
                .ok()
                .or_else(|| {
                    let float = digits
                        .parse()
                        .ok()
                        .filter(|float: &f64| float.is_finite())?;
                    let mut spelled = String::new();
                    write_float(float, &mut spelled);
                    same_number(&spelled, digits).then_some(WrittenNumber::Binary64(float))
                })
                .or_else(|| {
                    let integer = integral(digits).ok()?;
                    let signed = i64::try_from(integer).map(WrittenNumber::Signed);
                    signed
                        .or_else(|_| u64::try_from(integer).map(WrittenNumber::Unsigned))
                        .ok()
                }),
        }
    }
}

impl LiteralNumber {
    /// The integer of type `T` the number is exactly. A binary64 of 2^53 or
    /// more stands for several integers, so it is out of space when it is
    /// beyond `T` and otherwise names no integer at all.
    pub(super) fn exact_integer<T: TryFrom<i128>>(self) -> Result<T, LiteralRefusal> {
        let within = |integer: i128| T::try_from(integer).map_err(|_| OutOfSpace);
        match self.0 {
            Carrier::Integer(integer) => within(integer.into()),
            Carrier::Digits(digits) => integral(&digits).and_then(within),
            Carrier::Binary64(float) if !float.is_finite() || float.fract() != 0.0 => {
                Err(TypeMismatch)
            }
            #[expect(
                clippy::cast_possible_truncation,
                reason = "an integral binary64 converts exactly, or saturates beyond every integer type"
            )]
            Carrier::Binary64(float) => within(float as i128).and_then(|integer| {
                if float.abs() < INEXACT_INTEGERS {
                    Ok(integer)
                } else {
                    Err(TypeMismatch)
                }
            }),
        }
    }

    /// The binary32 nearest the number.
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_precision_loss,
        reason = "a number at a float32 names the binary32 nearest it"
    )]
    pub(super) fn nearest_f32(self) -> Result<f32, LiteralRefusal> {
        Some(match self.0 {
            Carrier::Integer(integer) => integer as f32,
            Carrier::Digits(digits) => digits.parse().unwrap_or(f32::NAN),
            Carrier::Binary64(float) => float as f32,
        })
        .filter(|float| float.is_finite())
        .ok_or(OutOfSpace)
    }

    /// The binary64 nearest the number.
    #[expect(
        clippy::cast_precision_loss,
        reason = "a number at a float64 names the binary64 nearest it"
    )]
    pub(super) fn nearest_f64(self) -> Result<f64, LiteralRefusal> {
        Some(match self.0 {
            Carrier::Integer(integer) => integer as f64,
            Carrier::Digits(digits) => digits.parse().unwrap_or(f64::NAN),
            Carrier::Binary64(float) => float,
        })
        .filter(|float| float.is_finite())
        .ok_or(OutOfSpace)
    }
}

/// The integer JSON number text names exactly: a type mismatch when it
/// names a fraction, and out of space beyond the 20 digits a 64-bit integer
/// takes at most.
fn integral(digits: &str) -> Result<i128, LiteralRefusal> {
    let Exact {
        negative,
        significant,
        scale,
    } = Exact::of(digits)?;
    if significant.is_empty() {
        return Ok(0);
    }
    let power = u32::try_from(scale).map_err(|_| TypeMismatch)?;
    let count = i64::try_from(significant.len()).unwrap_or(i64::MAX);
    if count.saturating_add(scale) > 20 {
        return Err(OutOfSpace);
    }
    let magnitude = significant.parse::<i128>().unwrap_or(0) * 10_i128.pow(power);
    Ok(if negative { -magnitude } else { magnitude })
}

/// The number JSON number text writes, whatever its spelling: its sign,
/// its significant digits, with no zero at either end and none at all for
/// a zero, and the power of ten the last of them stands for.
#[derive(Debug, PartialEq)]
struct Exact {
    negative: bool,
    significant: String,
    scale: i64,
}

impl Exact {
    /// The number `text` writes; for an exponent beyond `i64`, a type
    /// mismatch where it is negative, naming no integer, and else out of
    /// space.
    fn of(text: &str) -> Result<Self, LiteralRefusal> {
        let (negative, unsigned) = text
            .strip_prefix('-')
            .map_or((false, text), |unsigned| (true, unsigned));
        let (mantissa, exponent) = unsigned.split_once(['e', 'E']).unwrap_or((unsigned, "0"));
        let (whole, fraction) = mantissa.split_once('.').unwrap_or((mantissa, ""));
        let written = format!("{whole}{fraction}");
        let leading = written.trim_start_matches('0');
        let significant = leading.trim_end_matches('0');
        if significant.is_empty() {
            return Ok(Self {
                negative,
                significant: String::new(),
                scale: 0,
            });
        }
        let exponent = exponent.parse::<i64>().map_err(|_| {
            if exponent.starts_with('-') {
                TypeMismatch
            } else {
                OutOfSpace
            }
        })?;
        let count = |text: &str| i64::try_from(text.len()).unwrap_or(i64::MAX);
        Ok(Self {
            negative,
            significant: significant.to_owned(),
            scale: exponent
                .saturating_sub(count(fraction))
                .saturating_add(count(leading) - count(significant)),
        })
    }

    /// The number, which is no zero, written out in full, with no
    /// exponent.
    fn write(&self, text: &mut String) {
        if self.negative {
            text.push('-');
        }
        let digits = &self.significant;
        let point = i64::try_from(digits.len())
            .unwrap_or(i64::MAX)
            .saturating_add(self.scale);
        let zeros = |count: i64| std::iter::repeat_n('0', usize::try_from(count).unwrap_or(0));
        match usize::try_from(point) {
            Ok(point) if point >= digits.len() => {
                text.push_str(digits);
                text.extend(zeros(self.scale));
            }
            Ok(point) if point > 0 => {
                let (whole, fraction) = digits.split_at(point);
                text.push_str(whole);
                text.push('.');
                text.push_str(fraction);
            }
            _ => {
                text.push_str("0.");
                text.extend(zeros(-point));
                text.push_str(digits);
            }
        }
    }
}

/// The Numeric of `declared` that decimal text writes: a type mismatch for
/// text that is no decimal number, out of space where `declared` holds the
/// number only by rounding or beyond its precision, and noncanonical for
/// any spelling but the plain one at the declared scale.
pub(super) fn fixed_point(
    text: &str,
    declared: NumericParameters,
) -> Result<Numeric, LiteralRefusal> {
    if !is_decimal(text) {
        return Err(TypeMismatch);
    }
    let Exact {
        negative,
        significant,
        scale,
    } = Exact::of(text.strip_prefix('+').unwrap_or(text)).map_err(|_| OutOfSpace)?;
    let count = i64::try_from(significant.len()).unwrap_or(i64::MAX);
    let zeros = scale.saturating_add(i64::from(declared.scale()));
    let fits = zeros >= 0 && count.saturating_add(zeros) <= i64::from(declared.precision());
    let zeros = usize::try_from(zeros)
        .ok()
        .filter(|_| fits)
        .ok_or(OutOfSpace)?;
    let digits: Vec<u8> = significant
        .bytes()
        .map(|digit| digit - b'0')
        .chain(std::iter::repeat_n(0, zeros))
        .collect();
    let numeric = Numeric::from_digits(negative, &digits, declared.scale()).ok_or(TypeMismatch)?;
    if numeric.to_string() == text {
        Ok(numeric)
    } else {
        Err(Noncanonical)
    }
}

/// `[+-]?([0-9]+(\.[0-9]*)?|\.[0-9]+)([eE][-+]?[0-9]+)?`
fn is_decimal(text: &str) -> bool {
    let digits = |part: &str| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit());
    let unsigned = text.strip_prefix(['-', '+']).unwrap_or(text);
    let (mantissa, exponent) = unsigned
        .split_once(['e', 'E'])
        .map_or((unsigned, None), |(mantissa, exponent)| {
            (mantissa, Some(exponent))
        });
    let well_formed = match mantissa.split_once('.') {
        Some((whole, fraction)) => {
            (digits(whole) && (fraction.is_empty() || digits(fraction)))
                || (whole.is_empty() && digits(fraction))
        }
        None => digits(mantissa),
    };
    well_formed
        && exponent
            .is_none_or(|exponent| digits(exponent.strip_prefix(['-', '+']).unwrap_or(exponent)))
}

/// Whether two JSON number texts write one number, a zero's sign included.
pub(crate) fn same_number(left: &str, right: &str) -> bool {
    Exact::of(left).is_ok_and(|left| Exact::of(right).is_ok_and(|right| left == right))
}

/// A finite float's canonical Wire number at its width, written in full:
/// the number of fewest significant digits that reads back as it, the
/// nearest such, and of two the one whose last digit is even.
pub(crate) fn write_float<F>(float: F, text: &mut String)
where
    F: Copy + Display + LowerExp + FromStr + PartialEq,
{
    let shortest = float.to_string();
    let digits = Exact::of(&shortest).map_or(0, |exact| exact.significant.len());
    let nearest = format!("{float:.*e}", digits.saturating_sub(1));
    let reads_back = nearest.parse::<F>().is_ok_and(|read| read == float);
    match Exact::of(&nearest) {
        Ok(nearest) if digits > 0 && reads_back => nearest.write(text),
        _ => text.push_str(&shortest),
    }
}

/// The binary64 nearest `float`'s canonical Wire number, whose digits every
/// serializer then writes: one that holds each float as a binary64 would
/// write the binary32's own expansion.
#[cfg(feature = "serde")]
pub(super) fn canonical_binary64(float: f32) -> f64 {
    let mut spelled = String::new();
    write_float(float, &mut spelled);
    spelled.parse().unwrap_or_else(|_| f64::from(float))
}

/// `-?(0|[1-9][0-9]*)(\.[0-9]+)?([eE][-+]?[0-9]+)?`
fn is_json_number(text: &str) -> bool {
    let digits = |part: &str| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit());
    let (mantissa, exponent) = text
        .split_once(['e', 'E'])
        .map_or((text, None), |(mantissa, exponent)| {
            (mantissa, Some(exponent))
        });
    let (whole, fraction) = mantissa
        .split_once('.')
        .map_or((mantissa, None), |(whole, fraction)| {
            (whole, Some(fraction))
        });
    let whole = whole.strip_prefix('-').unwrap_or(whole);
    (whole == "0" || digits(whole) && !whole.starts_with('0'))
        && fraction.is_none_or(digits)
        && exponent
            .is_none_or(|exponent| digits(exponent.strip_prefix(['-', '+']).unwrap_or(exponent)))
}
