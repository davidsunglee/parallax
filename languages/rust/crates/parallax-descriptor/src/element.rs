//! Reading a schema-checked document. An accessor that finds what the schema
//! phase refuses reports a schema violation at its path rather than panicking;
//! the value phase's own refusals are gathered across every element.

use std::cmp::Ordering;

use parallax_yaml_json::{Document, Mapping};

use crate::error::DescriptorError;
use crate::violation::{PathSegment, Violation, Violations};

/// A value of a schema-checked document and the path that reaches it.
#[derive(Debug, Clone)]
pub(crate) struct Element<'d> {
    value: &'d Document,
    path: Vec<PathSegment>,
}

/// Why a read failed: the one schema rule the document breaks, or every value
/// rule it breaks.
#[derive(Debug)]
pub(crate) enum Refusal {
    Schema(Violation),
    Value(Violation, Vec<Violation>),
}

pub(crate) type Read<T> = Result<T, Refusal>;

/// A closed set of descriptor words, each naming one value of `Self`.
pub(crate) trait Vocabulary: Copy + 'static {
    const VALUES: &'static [Self];

    fn word(self) -> &'static str;
}

impl<'d> Element<'d> {
    pub(crate) fn root(value: &'d Document) -> Self {
        Self {
            value,
            path: Vec::new(),
        }
    }

    fn child(&self, segment: PathSegment, value: &'d Document) -> Self {
        Self {
            value,
            path: self.path.iter().cloned().chain([segment]).collect(),
        }
    }

    pub(crate) fn schema_refusal(&self, rule: &'static str, message: String) -> Refusal {
        Refusal::Schema(Violation::new(self.path.clone(), rule, message))
    }

    pub(crate) fn value_refusal(&self, rule: &'static str, message: String) -> Refusal {
        Refusal::Value(Violation::new(self.path.clone(), rule, message), Vec::new())
    }

    fn mapping(&self) -> Read<&'d Mapping> {
        match self.value {
            Document::Mapping(mapping) => Ok(mapping),
            _ => Err(self.schema_refusal("type", "expected an object".to_owned())),
        }
    }

    /// The member `key`, if present.
    pub(crate) fn optional_at(&self, key: &str) -> Read<Option<Self>> {
        let member = self
            .mapping()?
            .get(key)
            .map(|value| self.child(PathSegment::Name(key.to_owned()), value));
        #[cfg(test)]
        if let Some(member) = &member {
            reading::record(&member.path);
        }
        Ok(member)
    }

    pub(crate) fn at(&self, key: &str) -> Read<Self> {
        self.optional_at(key)?
            .ok_or_else(|| self.schema_refusal("required", format!("{key} is required")))
    }

    pub(crate) fn as_text(&self) -> Read<&'d str> {
        match self.value {
            Document::String(text) => Ok(text),
            _ => Err(self.schema_refusal("type", "expected a string".to_owned())),
        }
    }

    pub(crate) fn text(&self, key: &str) -> Read<&'d str> {
        self.at(key)?.as_text()
    }

    pub(crate) fn optional_text(&self, key: &str) -> Read<Option<&'d str>> {
        self.optional_at(key)?
            .map(|element| element.as_text())
            .transpose()
    }

    /// The boolean member `key`, `false` when absent.
    pub(crate) fn flag(&self, key: &str) -> Read<bool> {
        self.optional_at(key)?
            .map_or(Ok(false), |element| match element.value {
                Document::Bool(flag) => Ok(*flag),
                _ => Err(element.schema_refusal("type", "expected a boolean".to_owned())),
            })
    }

    /// The length bound `key`, if present: an integer from one to the largest
    /// `i32`, the bounds the schema sets.
    pub(crate) fn optional_length(&self, key: &str) -> Read<Option<u32>> {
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
    ) -> Read<Option<i64>> {
        self.optional_at(key)?
            .map(|element| {
                let value = match element.value {
                    Document::Integer(value) => value.as_i64(),
                    Document::Float(value) if value.fract() == 0.0 => float_integer(*value),
                    _ => {
                        return Err(
                            element.schema_refusal("type", "expected an integer".to_owned())
                        );
                    }
                };
                match value {
                    Some(value) if (minimum..=maximum).contains(&value) => Ok(value),
                    _ if element
                        .value
                        .numeric_cmp(&Document::Integer(minimum.into()))
                        == Some(Ordering::Less) =>
                    {
                        Err(element
                            .schema_refusal("minimum", format!("expected at least {minimum}")))
                    }
                    _ => {
                        Err(element
                            .schema_refusal("maximum", format!("expected at most {maximum}")))
                    }
                }
            })
            .transpose()
    }

    /// The vocabulary word at `key`, if present.
    pub(crate) fn word<V: Vocabulary>(&self, key: &str) -> Read<Option<V>> {
        self.optional_text(key)?
            .map(|text| {
                V::VALUES
                    .iter()
                    .copied()
                    .find(|value| value.word() == text)
                    .ok_or_else(|| {
                        self.schema_refusal("enum", format!("{text} is not a word of {key}"))
                    })
            })
            .transpose()
    }

    /// Reads each item of the array at `key`, an absent one as empty, and
    /// gathers the refusals of every item.
    pub(crate) fn each<T>(&self, key: &str, read: impl Fn(&Self) -> Read<T>) -> Read<Vec<T>> {
        let items = match self.optional_at(key)? {
            None => Vec::new(),
            Some(element) => element.items()?,
        };
        items.iter().map(read).fold(Ok(Vec::new()), gather)
    }

    fn items(&self) -> Read<Vec<Self>> {
        match self.value {
            Document::Sequence(items) => Ok(items
                .iter()
                .enumerate()
                .map(|(index, value)| self.child(PathSegment::Index(index), value))
                .collect()),
            _ => Err(self.schema_refusal("type", "expected an array".to_owned())),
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

/// The values read so far and one more read, gathering every refusal.
fn gather<T>(gathered: Read<Vec<T>>, item: Read<T>) -> Read<Vec<T>> {
    both(gathered, item).map(|(mut values, value)| {
        values.push(value);
        values
    })
}

impl Refusal {
    /// One refusal for two reads: a schema refusal wins, and value refusals
    /// accumulate.
    pub(crate) fn merge(self, other: Self) -> Self {
        match (self, other) {
            (schema @ Self::Schema(_), _) | (Self::Value(..), schema @ Self::Schema(_)) => schema,
            (Self::Value(first, mut rest), Self::Value(other_first, other_rest)) => {
                rest.push(other_first);
                rest.extend(other_rest);
                Self::Value(first, rest)
            }
        }
    }
}

/// Both reads, gathering the refusals of each.
pub(crate) fn both<A, B>(left: Read<A>, right: Read<B>) -> Read<(A, B)> {
    match (left, right) {
        (Ok(left), Ok(right)) => Ok((left, right)),
        (Err(refusal), Ok(_)) | (Ok(_), Err(refusal)) => Err(refusal),
        (Err(left), Err(right)) => Err(left.merge(right)),
    }
}

impl From<Refusal> for DescriptorError {
    fn from(refusal: Refusal) -> Self {
        match refusal {
            Refusal::Schema(violation) => Self::Schema(Violations::from_nonempty(violation, [])),
            Refusal::Value(first, rest) => Self::Value(Violations::from_nonempty(first, rest)),
        }
    }
}

/// The paths of the members a read looked up and found, so a test can show
/// that ingestion reads every member a document holds.
#[cfg(test)]
pub(crate) mod reading {
    use std::cell::RefCell;
    use std::collections::HashSet;

    use crate::violation::PathSegment;

    thread_local! {
        static FOUND: RefCell<Option<HashSet<Vec<PathSegment>>>> = const { RefCell::new(None) };
    }

    pub(super) fn record(path: &[PathSegment]) {
        FOUND.with_borrow_mut(|found| {
            if let Some(found) = found {
                found.insert(path.to_vec());
            }
        });
    }

    /// What `read` returns, and the path of every member it found.
    pub(crate) fn found<T>(read: impl FnOnce() -> T) -> (T, HashSet<Vec<PathSegment>>) {
        FOUND.with_borrow_mut(|found| *found = Some(HashSet::new()));
        let value = read();
        let found = FOUND.with_borrow_mut(Option::take).unwrap_or_default();
        (value, found)
    }
}

#[cfg(test)]
mod tests;
