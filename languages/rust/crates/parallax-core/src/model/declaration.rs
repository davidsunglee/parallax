//! What a frontend hands to formation: one declaration per entity, holding
//! only what was authored. Every default and derived fact is supplied here,
//! once, whichever frontend built the declaration.

use std::borrow::Cow;

use super::identity::{EntityIdentity, Name, default_column};
use crate::NeutralType;

/// Whether an entity's rows may be written.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum PersistenceMode {
    #[default]
    ReadWrite,
    ReadOnly,
}

#[doc(hidden)]
#[derive(Debug, Clone)]
pub struct EntityDeclaration {
    pub(crate) identity: EntityIdentity,
    pub(crate) table: Option<Name>,
    pub(crate) persistence: Option<PersistenceMode>,
    pub(crate) attributes: Vec<AttributeDeclaration>,
    pub(crate) indices: Vec<IndexDeclaration>,
}

#[doc(hidden)]
#[derive(Debug, Clone)]
pub struct AttributeDeclaration {
    pub(crate) name: Name,
    pub(crate) neutral_type: NeutralType,
    pub(crate) column: Name,
    pub(crate) primary_key: bool,
    pub(crate) nullable: bool,
    pub(crate) read_only: bool,
    pub(crate) max_length: Option<u32>,
}

#[doc(hidden)]
#[derive(Debug, Clone)]
pub struct IndexDeclaration {
    pub(crate) name: Name,
    pub(crate) attributes: Vec<Name>,
    pub(crate) unique: bool,
}

impl EntityDeclaration {
    #[must_use]
    pub fn new(identity: EntityIdentity) -> Self {
        Self {
            identity,
            table: None,
            persistence: None,
            attributes: Vec::new(),
            indices: Vec::new(),
        }
    }

    #[must_use]
    pub fn table(self, table: Option<impl Into<Cow<'static, str>>>) -> Self {
        Self {
            table: table.map(Into::into),
            ..self
        }
    }

    #[must_use]
    pub fn persistence(self, persistence: Option<PersistenceMode>) -> Self {
        Self {
            persistence,
            ..self
        }
    }

    #[must_use]
    pub fn attributes(self, attributes: impl IntoIterator<Item = AttributeDeclaration>) -> Self {
        Self {
            attributes: self.attributes.into_iter().chain(attributes).collect(),
            ..self
        }
    }

    #[must_use]
    pub fn indices(self, indices: impl IntoIterator<Item = IndexDeclaration>) -> Self {
        Self {
            indices: self.indices.into_iter().chain(indices).collect(),
            ..self
        }
    }

    /// The derived primary-key index: the entity's own key attributes, named
    /// for its table, or for its name folded by the default column rule when
    /// it declares no table.
    pub(crate) fn primary_key_index(&self) -> Option<IndexDeclaration> {
        let attributes: Vec<Name> = self
            .attributes
            .iter()
            .filter(|attribute| attribute.primary_key)
            .map(|attribute| attribute.name.clone())
            .collect();
        let stem = self.table.as_deref().map_or_else(
            || default_column(&lowercase_first(self.identity.name())),
            str::to_owned,
        );
        (!attributes.is_empty()).then(|| IndexDeclaration {
            name: Cow::Owned(format!("{stem}_pk")),
            attributes,
            unique: true,
        })
    }
}

fn lowercase_first(name: &str) -> String {
    let mut characters = name.chars();
    characters.next().map_or_else(String::new, |first| {
        first.to_lowercase().chain(characters).collect()
    })
}

impl AttributeDeclaration {
    /// An attribute stored in its name's default column until
    /// [`column`](Self::column) supplies one.
    #[must_use]
    pub fn new(name: impl Into<Cow<'static, str>>, neutral_type: NeutralType) -> Self {
        let name = name.into();
        let column = Cow::Owned(default_column(&name));
        Self {
            name,
            neutral_type,
            column,
            primary_key: false,
            nullable: false,
            read_only: false,
            max_length: None,
        }
    }

    #[must_use]
    pub fn column(self, column: Option<impl Into<Cow<'static, str>>>) -> Self {
        match column {
            Some(column) => Self {
                column: column.into(),
                ..self
            },
            None => self,
        }
    }

    #[must_use]
    pub fn primary_key(self, primary_key: bool) -> Self {
        Self {
            primary_key,
            ..self
        }
    }

    #[must_use]
    pub fn nullable(self, nullable: bool) -> Self {
        Self { nullable, ..self }
    }

    #[must_use]
    pub fn read_only(self, read_only: bool) -> Self {
        Self { read_only, ..self }
    }

    #[must_use]
    pub fn max_length(self, max_length: Option<u32>) -> Self {
        Self { max_length, ..self }
    }
}

impl IndexDeclaration {
    #[must_use]
    pub fn new<A: Into<Cow<'static, str>>>(
        name: impl Into<Cow<'static, str>>,
        attributes: impl IntoIterator<Item = A>,
        unique: bool,
    ) -> Self {
        Self {
            name: name.into(),
            attributes: attributes.into_iter().map(Into::into).collect(),
            unique,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{AttributeDeclaration, EntityDeclaration};
    use crate::NeutralType;
    use crate::model::EntityIdentity;

    fn keyed(name: &'static str) -> EntityDeclaration {
        EntityDeclaration::new(EntityIdentity::new(None, name))
            .attributes([AttributeDeclaration::new("id", NeutralType::Int64).primary_key(true)])
    }

    #[test]
    fn the_primary_key_index_is_named_for_the_table_or_the_entity() {
        let named = |declaration: EntityDeclaration| {
            declaration
                .primary_key_index()
                .map(|index| index.name.into_owned())
        };
        assert_eq!(
            named(keyed("Rate").table(Some("rates"))),
            Some("rates_pk".to_owned())
        );
        assert_eq!(named(keyed("TaxRate")), Some("tax_rate_pk".to_owned()));
        assert_eq!(
            named(EntityDeclaration::new(EntityIdentity::new(None, "Rate"))),
            None
        );
    }
}
