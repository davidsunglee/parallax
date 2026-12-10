//! Reading a schema-checked descriptor. An accessor that finds what the
//! schema refuses reports the descriptor as off-schema rather than panicking,
//! since the family diagnosis reads descriptors the schema refuses.

use parallax_yaml_json::{JsonValue, Mapping};

use crate::violation::{PathSegment, Violation, Violations};

/// A value of a schema-checked descriptor and the path that reaches it.
#[derive(Debug, Clone)]
pub(crate) struct Element<'d> {
    value: &'d JsonValue,
    path: Vec<PathSegment>,
}

/// Why a read failed: the descriptor has a shape the schema refuses, or it
/// breaks every value rule listed. Combining the errors of several reads
/// yields `OffSchema` when any of them is off-schema, and otherwise every
/// violation of every read.
#[derive(Debug)]
pub(crate) enum ElementError {
    OffSchema,
    Violations(Violation, Vec<Violation>),
}

pub(crate) type ElementResult<T> = Result<T, ElementError>;

/// A closed set of descriptor words, each naming one value of `Self`.
pub(crate) trait Vocabulary: Copy + 'static {
    const VALUES: &'static [Self];

    fn word(self) -> &'static str;
}

impl<'d> Element<'d> {
    pub(crate) fn root(value: &'d JsonValue) -> Self {
        Self {
            value,
            path: Vec::new(),
        }
    }

    fn child(&self, segment: PathSegment, value: &'d JsonValue) -> Self {
        Self {
            value,
            path: self.path.iter().cloned().chain([segment]).collect(),
        }
    }

    pub(crate) fn value_violation(&self, rule: &'static str, message: String) -> ElementError {
        ElementError::Violations(Violation::new(self.path.clone(), rule, message), Vec::new())
    }

    fn mapping(&self) -> ElementResult<&'d Mapping> {
        match self.value {
            JsonValue::Mapping(mapping) => Ok(mapping),
            _ => Err(ElementError::OffSchema),
        }
    }

    /// The member `key`, if present.
    pub(crate) fn optional_at(&self, key: &str) -> ElementResult<Option<Self>> {
        Ok(self
            .mapping()?
            .get(key)
            .map(|value| self.child(PathSegment::Name(key.to_owned()), value)))
    }

    pub(crate) fn at(&self, key: &str) -> ElementResult<Self> {
        self.optional_at(key)?.ok_or(ElementError::OffSchema)
    }

    pub(crate) fn as_text(&self) -> ElementResult<&'d str> {
        match self.value {
            JsonValue::String(text) => Ok(text),
            _ => Err(ElementError::OffSchema),
        }
    }

    pub(crate) fn text(&self, key: &str) -> ElementResult<&'d str> {
        self.at(key)?.as_text()
    }

    pub(crate) fn optional_text(&self, key: &str) -> ElementResult<Option<&'d str>> {
        self.optional_at(key)?
            .map(|element| element.as_text())
            .transpose()
    }

    /// The boolean member `key`, `false` when absent.
    pub(crate) fn flag(&self, key: &str) -> ElementResult<bool> {
        self.optional_at(key)?
            .map_or(Ok(false), |element| match element.value {
                JsonValue::Bool(flag) => Ok(*flag),
                _ => Err(ElementError::OffSchema),
            })
    }

    /// The length bound `key`, if present: an integer from one to the largest
    /// `i32`, the bounds the schema sets.
    pub(crate) fn optional_length(&self, key: &str) -> ElementResult<Option<u32>> {
        Ok(self
            .optional_integer(key, 1, i64::from(i32::MAX))?
            .and_then(|count| u32::try_from(count).ok()))
    }

    /// The integer member `key`, if present, within `minimum..=maximum`. A
    /// float with a zero fractional part is an integer, as Draft 2020-12 says.
    pub(crate) fn optional_integer(
        &self,
        key: &str,
        minimum: i64,
        maximum: i64,
    ) -> ElementResult<Option<i64>> {
        self.optional_at(key)?
            .map(|element| {
                match element.value {
                    JsonValue::Integer(value) => value.as_i64(),
                    JsonValue::Float(value) if value.to_f64().fract() == 0.0 => {
                        float_integer(value.to_f64())
                    }
                    _ => None,
                }
                .filter(|value| (minimum..=maximum).contains(value))
                .ok_or(ElementError::OffSchema)
            })
            .transpose()
    }

    /// The vocabulary word at `key`, if present.
    pub(crate) fn word<V: Vocabulary>(&self, key: &str) -> ElementResult<Option<V>> {
        self.optional_text(key)?
            .map(|text| {
                V::VALUES
                    .iter()
                    .copied()
                    .find(|value| value.word() == text)
                    .ok_or(ElementError::OffSchema)
            })
            .transpose()
    }

    /// Reads each item of the array at `key`, an absent one as empty,
    /// combining the errors of every item.
    pub(crate) fn each<T>(
        &self,
        key: &str,
        read: impl Fn(&Self) -> ElementResult<T>,
    ) -> ElementResult<Vec<T>> {
        let items = match self.optional_at(key)? {
            None => Vec::new(),
            Some(element) => element.items()?,
        };
        items.iter().map(read).fold(Ok(Vec::new()), gather)
    }

    fn items(&self) -> ElementResult<Vec<Self>> {
        match self.value {
            JsonValue::Sequence(items) => Ok(items
                .iter()
                .enumerate()
                .map(|(index, value)| self.child(PathSegment::Index(index), value))
                .collect()),
            _ => Err(ElementError::OffSchema),
        }
    }
}

/// The `i64` an integral float holds, if it is in range.
#[expect(
    clippy::cast_possible_truncation,
    reason = "the range check keeps the integral value within i64"
)]
fn float_integer(value: f64) -> Option<i64> {
    const BOUND: f64 = 9_223_372_036_854_775_808.0;
    (-BOUND..BOUND).contains(&value).then_some(value as i64)
}

/// The values read so far and one more read, combining their errors.
fn gather<T>(gathered: ElementResult<Vec<T>>, item: ElementResult<T>) -> ElementResult<Vec<T>> {
    both(gathered, item).map(|(mut values, value)| {
        values.push(value);
        values
    })
}

impl ElementError {
    /// The value violations, or `None` for an off-schema shape.
    pub(crate) fn violations(self) -> Option<Violations> {
        match self {
            Self::OffSchema => None,
            Self::Violations(first, rest) => Some(Violations::from_nonempty(first, rest)),
        }
    }

    fn merge(self, other: Self) -> Self {
        match (self, other) {
            (Self::OffSchema, _) | (_, Self::OffSchema) => Self::OffSchema,
            (Self::Violations(first, mut rest), Self::Violations(other_first, other_rest)) => {
                rest.push(other_first);
                rest.extend(other_rest);
                Self::Violations(first, rest)
            }
        }
    }
}

/// Both reads, combining their errors.
pub(crate) fn both<A, B>(left: ElementResult<A>, right: ElementResult<B>) -> ElementResult<(A, B)> {
    match (left, right) {
        (Ok(left), Ok(right)) => Ok((left, right)),
        (Err(error), Ok(_)) | (Ok(_), Err(error)) => Err(error),
        (Err(left), Err(right)) => Err(left.merge(right)),
    }
}

#[cfg(test)]
mod tests;
