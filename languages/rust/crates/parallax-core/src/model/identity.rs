use std::borrow::Cow;
use std::fmt;

/// A model name: borrowed when a derive declares it, owned when a descriptor
/// does.
pub(crate) type Name = Cow<'static, str>;

/// An Entity's identity: an optional dotted namespace and a capitalized name.
///
/// Identities order by namespace, an absent one first, and then by name, which
/// is the canonical order of a model's entities.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct EntityIdentity {
    namespace: Option<Name>,
    name: Name,
}

impl EntityIdentity {
    #[must_use]
    pub const fn new(namespace: Option<&'static str>, name: &'static str) -> Self {
        Self {
            namespace: match namespace {
                Some(namespace) => Some(Cow::Borrowed(namespace)),
                None => None,
            },
            name: Cow::Borrowed(name),
        }
    }

    #[must_use]
    pub fn from_strings(namespace: Option<String>, name: String) -> Self {
        Self {
            namespace: namespace.map(Cow::Owned),
            name: Cow::Owned(name),
        }
    }

    /// The identity `canonical` spells: the namespace before its last dot,
    /// and the name after it.
    pub(crate) fn parse(canonical: &str) -> Self {
        let (namespace, name) = match canonical.rsplit_once('.') {
            Some((namespace, name)) => (Some(namespace.to_owned()), name),
            None => (None, canonical),
        };
        Self::from_strings(namespace, name.to_owned())
    }

    pub(crate) fn from_names(namespace: Option<Name>, name: Name) -> Self {
        Self { namespace, name }
    }

    pub(crate) fn namespace_name(&self) -> Option<&Name> {
        self.namespace.as_ref()
    }

    #[must_use]
    pub fn namespace(&self) -> Option<&str> {
        self.namespace.as_deref()
    }

    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Whether the namespace and name follow core's identifier constraint.
    pub(crate) fn is_canonical(&self) -> bool {
        let lower_segment = |segment: &str| {
            starts_with(segment, |first| first.is_ascii_lowercase())
                && segment
                    .chars()
                    .all(|character| character.is_ascii_lowercase() || character.is_ascii_digit())
        };
        self.namespace()
            .is_none_or(|namespace| namespace.split('.').all(lower_segment))
            && starts_with(self.name(), |first| first.is_ascii_uppercase())
            && self
                .name()
                .chars()
                .all(|character| character.is_ascii_alphanumeric())
    }
}

fn starts_with(text: &str, predicate: impl Fn(char) -> bool) -> bool {
    text.chars().next().is_some_and(predicate)
}

impl fmt::Display for EntityIdentity {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.namespace() {
            Some(namespace) => write!(formatter, "{namespace}.{}", self.name),
            None => formatter.write_str(&self.name),
        }
    }
}

/// `column`, unless it is the default column of the field `name`: what a
/// field's column says beyond its name.
pub(crate) fn column_override<'c>(name: &str, column: &'c str) -> Option<&'c str> {
    (column != default_column(name)).then_some(column)
}

/// The portable default column of an entity-level field: each ASCII
/// uppercase letter becomes `_` and its lowercase form.
#[must_use]
pub(crate) fn default_column(name: &str) -> String {
    name.chars()
        .flat_map(|character| {
            let underscore = character.is_ascii_uppercase().then_some('_');
            underscore
                .into_iter()
                .chain(std::iter::once(character.to_ascii_lowercase()))
        })
        .collect()
}

#[cfg(test)]
mod tests;
