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

/// The portable default column of an entity-level member: each ASCII
/// uppercase letter becomes `_` and its lowercase form.
#[doc(hidden)]
#[must_use]
pub fn default_column(name: &str) -> String {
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
mod tests {
    use super::{EntityIdentity, default_column};

    #[test]
    fn default_column_follows_the_portable_vectors() {
        let vectors = [
            ("id", "id"),
            ("personId", "person_id"),
            ("taxID", "tax_i_d"),
            ("line2Item", "line2_item"),
            ("already_snake", "already_snake"),
            ("legacy_ID", "legacy__i_d"),
        ];
        for (name, column) in vectors {
            assert_eq!(default_column(name), column);
        }
    }

    #[test]
    fn identities_follow_the_identifier_constraint() {
        let canonical = [
            EntityIdentity::new(None, "Order"),
            EntityIdentity::new(Some("sales.eu2"), "Order2"),
        ];
        let refused = [
            EntityIdentity::new(Some(""), "Order"),
            EntityIdentity::new(Some("Sales"), "Order"),
            EntityIdentity::new(Some("sales..x"), "Order"),
            EntityIdentity::new(Some("sales_x"), "Order"),
            EntityIdentity::new(None, "order"),
            EntityIdentity::new(None, ""),
            EntityIdentity::new(None, "Or_der"),
        ];
        assert!(canonical.iter().all(EntityIdentity::is_canonical));
        assert!(!refused.iter().any(EntityIdentity::is_canonical));
    }

    #[test]
    fn identities_order_and_print_canonically() {
        let mut identities = [
            EntityIdentity::from_strings(Some("sales".to_owned()), "Order".to_owned()),
            EntityIdentity::new(None, "Zone"),
            EntityIdentity::new(Some("billing"), "Payment"),
        ];
        identities.sort();
        let printed: Vec<String> = identities.iter().map(ToString::to_string).collect();
        assert_eq!(printed, ["Zone", "billing.Payment", "sales.Order"]);
    }
}
