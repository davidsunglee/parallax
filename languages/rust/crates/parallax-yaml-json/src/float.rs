use std::fmt;

/// A float as its document wrote it: a binary64, or the written number when
/// its binary64 alone could misread it.
///
/// A float compares by its binary64. One written beyond `f64` reads as an
/// infinity here, while the number it writes stays available to whatever
/// reads its digits.
#[derive(Debug, Clone)]
pub struct Float(Spelling);

#[derive(Debug, Clone)]
enum Spelling {
    Binary(f64),
    /// JSON number text, kept where the binary64 is not exactly the number
    /// written or the text is too long to rule out a misreading at binary32.
    Written(Box<str>),
}

/// A token of at most this many characters holds at most sixteen digits, and
/// no two such decimals that a binary64 holds exactly name one binary32.
const LONGEST_UNAMBIGUOUS_TOKEN: usize = 16;

impl Float {
    /// The float `token` writes in the YAML core schema's float grammar,
    /// which holds JSON's.
    pub(crate) fn written(token: &str) -> Self {
        match token.parse::<f64>() {
            Ok(value)
                if value.is_finite()
                    && token.len() <= LONGEST_UNAMBIGUOUS_TOKEN
                    && is_exact(token) =>
            {
                Self(Spelling::Binary(value))
            }
            _ => Self(Spelling::Written(json_spelling(token).into())),
        }
    }

    /// The binary64 nearest the float, an infinity for a number beyond `f64`.
    #[must_use]
    pub fn to_f64(&self) -> f64 {
        match &self.0 {
            Spelling::Binary(value) => *value,
            Spelling::Written(token) => token.parse().unwrap_or(f64::NAN),
        }
    }

    /// The JSON number text the float keeps, if it keeps any.
    pub(crate) fn token(&self) -> Option<&str> {
        match &self.0 {
            Spelling::Binary(_) => None,
            Spelling::Written(token) => Some(token),
        }
    }
}

impl From<f64> for Float {
    fn from(value: f64) -> Self {
        Self(Spelling::Binary(value))
    }
}

impl PartialEq for Float {
    fn eq(&self, other: &Self) -> bool {
        self.to_f64() == other.to_f64()
    }
}

impl fmt::Display for Float {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.0 {
            Spelling::Binary(value) => value.fmt(formatter),
            Spelling::Written(token) => formatter.write_str(token),
        }
    }
}

/// Whether the decimal a short `token` writes is exactly a binary64. Its at
/// most sixteen digits fit a `u64`, and only a power of ten within 10^±22
/// can leave the odd part of a nonzero coefficient below 2^53, every such
/// value a normal binary64.
fn is_exact(token: &str) -> bool {
    let unsigned = token.trim_start_matches(['-', '+']);
    let (mantissa, exponent) = unsigned.split_once(['e', 'E']).unwrap_or((unsigned, "0"));
    let (whole, fraction) = mantissa.split_once('.').unwrap_or((mantissa, ""));
    let digits = format!("{whole}{fraction}");
    let significant = digits.trim_end_matches('0');
    let count = |text: &str| i64::try_from(text.len()).unwrap_or(i64::MAX);
    let coefficient: u128 = significant.parse().unwrap_or(0);
    let scale = exponent
        .parse::<i64>()
        .unwrap_or(i64::MAX)
        .saturating_sub(count(fraction))
        .saturating_add(count(&digits) - count(significant));
    let odd_below_2_53 = |value: u128| value >> value.trailing_zeros() < 1 << 53;
    match u32::try_from(scale.unsigned_abs()) {
        _ if coefficient == 0 => true,
        Ok(power @ 0..=22) if scale >= 0 => odd_below_2_53(coefficient * 5_u128.pow(power)),
        Ok(power @ 1..=22) => {
            coefficient.is_multiple_of(5_u128.pow(power))
                && odd_below_2_53(coefficient / 5_u128.pow(power))
        }
        _ => false,
    }
}

/// `token` in JSON's number grammar: no plus sign, no leading zero in the
/// whole part, and a digit on each side of a point.
fn json_spelling(token: &str) -> String {
    let (sign, unsigned) = match token.strip_prefix('-') {
        Some(unsigned) => ("-", unsigned),
        None => ("", token.strip_prefix('+').unwrap_or(token)),
    };
    let (mantissa, exponent) = unsigned
        .find(['e', 'E'])
        .map_or((unsigned, ""), |at| unsigned.split_at(at));
    let (whole, fraction) = mantissa
        .split_once('.')
        .map_or((mantissa, None), |(whole, fraction)| {
            (whole, Some(fraction))
        });
    let whole = match whole.trim_start_matches('0') {
        "" => "0",
        whole => whole,
    };
    let fraction = match fraction {
        None => String::new(),
        Some("") => ".0".to_owned(),
        Some(fraction) => format!(".{fraction}"),
    };
    format!("{sign}{whole}{fraction}{exponent}")
}
