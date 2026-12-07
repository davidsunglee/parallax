//! Reading a schema-checked document. An accessor that finds what the schema
//! phase refuses reports a schema violation at its path rather than panicking;
//! the value phase's own refusals are gathered across every element.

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

    fn schema_refusal(&self, rule: &'static str, message: String) -> Refusal {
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
        Ok(self
            .mapping()?
            .get(key)
            .map(|value| self.child(PathSegment::Name(key.to_owned()), value)))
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

    /// The positive integer member `key`, if present. A float with a zero
    /// fractional part is an integer, as Draft 2020-12 says.
    pub(crate) fn optional_count(&self, key: &str) -> Read<Option<u32>> {
        self.optional_at(key)?
            .map(|element| {
                let integer = match element.value {
                    Document::Integer(count) => Some(*count),
                    Document::Float(count) if count.fract() == 0.0 => float_integer(*count),
                    _ => return Err(element.schema_refusal("type", "expected an integer".to_owned())),
                };
                integer
                    .and_then(|count| u32::try_from(count).ok())
                    .filter(|count| *count >= 1)
                    .ok_or_else(|| {
                        element.schema_refusal("minimum", "expected a positive count".to_owned())
                    })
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

#[cfg(test)]
mod tests {
    use parallax_core::PersistenceMode;
    use parallax_yaml_json::{Document, Mapping};

    use super::{Element, Read, Refusal, both};
    use crate::error::DescriptorError;

    fn document(entries: Vec<(&str, Document)>) -> Document {
        Document::Mapping(
            Mapping::from_entries(
                entries
                    .into_iter()
                    .map(|(key, value)| (key.to_owned(), value)),
            )
            .unwrap(),
        )
    }

    fn schema_rule<T>(read: Read<T>) -> Option<&'static str> {
        read.err().and_then(|refusal| match refusal {
            Refusal::Schema(violation) => Some(violation.rule()),
            Refusal::Value(..) => None,
        })
    }

    fn value_rules<T>(read: Read<T>) -> Vec<&'static str> {
        read.err()
            .into_iter()
            .flat_map(|refusal| match refusal {
                Refusal::Schema(_) => Vec::new(),
                Refusal::Value(first, rest) => [first].into_iter().chain(rest).collect(),
            })
            .map(|violation| violation.rule())
            .collect()
    }

    /// The accessors meet only schema-checked documents, so each miss is the
    /// schema rule the document breaks rather than a panic.
    #[test]
    fn an_accessor_that_meets_what_the_schema_refuses_reports_a_schema_violation() {
        let scalar = Document::Integer(0);
        let root = Element::root(&scalar);
        assert_eq!(schema_rule(root.optional_at("name")), Some("type"));
        let wrong = document(vec![
            ("name", Document::Integer(1)),
            ("flag", Document::Integer(1)),
            ("count", Document::String("1".to_owned())),
            ("zero", Document::Integer(0)),
            ("items", Document::Bool(true)),
            ("persistence", Document::String("write-only".to_owned())),
        ]);
        let root = Element::root(&wrong);
        assert_eq!(schema_rule(root.at("missing")), Some("required"));
        assert_eq!(schema_rule(root.text("name")), Some("type"));
        assert_eq!(schema_rule(root.flag("flag")), Some("type"));
        assert_eq!(schema_rule(root.optional_count("count")), Some("type"));
        assert_eq!(schema_rule(root.optional_count("zero")), Some("minimum"));
        assert_eq!(
            schema_rule(root.each("items", Element::as_text)),
            Some("type")
        );
        assert_eq!(
            schema_rule(root.word::<PersistenceMode>("persistence")),
            Some("enum")
        );
    }

    #[test]
    fn value_refusals_gather_and_a_schema_refusal_wins() {
        let value = |rule| -> Read<()> {
            Err(Element::root(&Document::Null).value_refusal(rule, String::new()))
        };
        let gathered = both(value("first"), both(value("second"), value("third")));
        assert_eq!(value_rules(gathered), ["first", "second", "third"]);

        let schema = || -> Read<()> { Element::root(&Document::Null).at("name").map(|_| ()) };
        assert_eq!(schema_rule(both(value("first"), schema())), Some("type"));
        assert_eq!(value_rules(both(value("first"), schema())), [""; 0]);
        assert_eq!(schema_rule(value("first")), None);
        assert_eq!(
            schema_rule(both(schema(), Ok::<(), Refusal>(()))),
            Some("type")
        );
        let error = DescriptorError::from(schema().unwrap_err());
        assert_eq!(error.code(), "descriptor-schema-invalid");
    }

    #[test]
    fn each_gathers_the_refusals_of_every_item() {
        let items = document(vec![(
            "items",
            Document::Sequence(vec![
                Document::String("a".to_owned()),
                Document::Integer(1),
                Document::Integer(2),
            ]),
        )]);
        let read = Element::root(&items).each("items", |item| match item.as_text() {
            Ok(text) => Ok(text),
            Err(_) => Err(item.value_refusal("not-text", String::new())),
        });
        assert_eq!(value_rules(read), ["not-text", "not-text"]);
    }
}
