use std::collections::HashSet;
use std::fmt;

/// A decoded YAML or JSON document.
#[derive(Debug, Clone, PartialEq)]
pub enum Document {
    Null,
    Bool(bool),
    Integer(i64),
    Float(f64),
    String(String),
    Sequence(Vec<Document>),
    Mapping(Mapping),
}

/// A mapping in the order its entries were given. No key repeats.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Mapping {
    entries: Vec<(String, Document)>,
}

/// The key a mapping was given twice.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepeatedKey {
    key: String,
    position: usize,
}

impl Mapping {
    /// Builds a mapping, refusing the first key given twice.
    ///
    /// # Errors
    ///
    /// [`RepeatedKey`] names the first repeated key and its entry's position.
    pub fn from_entries(
        entries: impl IntoIterator<Item = (String, Document)>,
    ) -> Result<Self, RepeatedKey> {
        entries
            .into_iter()
            .try_fold(MappingBuilder::default(), |mut builder, (key, value)| {
                builder.insert_with(key, || Ok(value), |repeated| repeated)?;
                Ok(builder)
            })
            .map(MappingBuilder::build)
    }

    #[must_use]
    pub fn get(&self, key: &str) -> Option<&Document> {
        self.entries
            .iter()
            .find_map(|(candidate, value)| (candidate == key).then_some(value))
    }

    pub fn iter(&self) -> impl ExactSizeIterator<Item = (&str, &Document)> {
        self.entries
            .iter()
            .map(|(key, value)| (key.as_str(), value))
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

impl RepeatedKey {
    #[must_use]
    pub fn key(&self) -> &str {
        &self.key
    }

    /// The zero-based position of the entry that repeats an earlier key.
    #[must_use]
    pub fn position(&self) -> usize {
        self.position
    }
}

impl fmt::Display for RepeatedKey {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "key {:?} is repeated", self.key)
    }
}

impl std::error::Error for RepeatedKey {}

/// The one place a mapping gains an entry, for every format's reader.
#[derive(Default)]
pub(crate) struct MappingBuilder {
    entries: Vec<(String, Document)>,
    seen: HashSet<String>,
}

impl MappingBuilder {
    /// Refuses a repeated key before reading its value, so a reader can report
    /// the position of the key itself.
    pub(crate) fn insert_with<E>(
        &mut self,
        key: String,
        value: impl FnOnce() -> Result<Document, E>,
        repeated: impl FnOnce(RepeatedKey) -> E,
    ) -> Result<(), E> {
        if self.seen.contains(&key) {
            return Err(repeated(RepeatedKey {
                key,
                position: self.entries.len(),
            }));
        }
        let value = value()?;
        self.seen.insert(key.clone());
        self.entries.push((key, value));
        Ok(())
    }

    pub(crate) fn build(self) -> Mapping {
        Mapping {
            entries: self.entries,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_mapping_refuses_the_first_repeated_key_and_names_its_position() {
        let repeated = Mapping::from_entries([
            ("a".to_owned(), Document::Null),
            ("b".to_owned(), Document::Null),
            ("a".to_owned(), Document::Bool(true)),
        ])
        .unwrap_err();
        assert_eq!((repeated.key(), repeated.position()), ("a", 2));
        assert_eq!(repeated.to_string(), "key \"a\" is repeated");
    }

    #[test]
    fn a_mapping_answers_lookups_in_the_order_given() {
        let mapping = Mapping::from_entries([
            ("b".to_owned(), Document::Integer(1)),
            ("a".to_owned(), Document::Integer(2)),
        ])
        .unwrap();
        assert_eq!(mapping.get("a"), Some(&Document::Integer(2)));
        assert_eq!(mapping.get("c"), None);
        assert_eq!(mapping.len(), 2);
        assert!(!mapping.is_empty());
        assert!(Mapping::default().is_empty());
        assert_eq!(
            mapping.iter().map(|(key, _)| key).collect::<Vec<_>>(),
            ["b", "a"]
        );
    }
}
