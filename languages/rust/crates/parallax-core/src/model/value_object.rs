//! What a value object declaration says: the occurrences an entity or a value
//! object holds, and the shape each occurrence's source declares.

use std::any::TypeId;
use std::borrow::Cow;

use super::declaration::Multiplicity;
use super::identity::{Name, default_column};
use crate::NeutralType;

/// What a value object holds: its scalar attributes and the value objects
/// nested inside it, each in declaration order.
#[doc(hidden)]
#[derive(Debug, Clone, Default)]
pub struct ValueObjectDeclaration {
    pub(crate) attributes: Vec<ValueObjectAttributeDeclaration>,
    pub(crate) nested: Vec<NestedValueObjectOccurrence>,
}

/// A scalar member of a value object, which lives in its occurrence's
/// document and has no column of its own.
#[doc(hidden)]
#[derive(Debug, Clone)]
pub struct ValueObjectAttributeDeclaration {
    pub(crate) name: Name,
    pub(crate) neutral_type: NeutralType,
    pub(crate) nullable: bool,
    pub(crate) multiplicity: Multiplicity,
}

/// A value object an entity holds, stored in one structured column.
#[doc(hidden)]
#[derive(Debug, Clone)]
pub struct ValueObjectOccurrence {
    pub(crate) name: Name,
    pub(crate) column: Name,
    pub(crate) multiplicity: Multiplicity,
    pub(crate) nullable: bool,
    pub(crate) source: ValueObjectSource,
}

/// A value object another value object holds, inside its ancestor's column.
#[doc(hidden)]
#[derive(Debug, Clone)]
pub struct NestedValueObjectOccurrence {
    pub(crate) name: Name,
    pub(crate) multiplicity: Multiplicity,
    pub(crate) nullable: bool,
    pub(crate) source: ValueObjectSource,
}

/// Where an occurrence's shape comes from. A descriptor writes the shape at
/// every occurrence; a derive names the Rust type that declares it, which
/// resolution declares once however many occurrences name it.
#[doc(hidden)]
#[derive(Debug, Clone)]
pub enum ValueObjectSource {
    Inline(Box<ValueObjectDeclaration>),
    Type {
        key: TypeId,
        declare: fn() -> ValueObjectDeclaration,
    },
}

impl ValueObjectDeclaration {
    #[must_use]
    pub fn new(
        attributes: impl IntoIterator<Item = ValueObjectAttributeDeclaration>,
        nested: impl IntoIterator<Item = NestedValueObjectOccurrence>,
    ) -> Self {
        Self {
            attributes: attributes.into_iter().collect(),
            nested: nested.into_iter().collect(),
        }
    }
}

impl ValueObjectAttributeDeclaration {
    #[must_use]
    pub fn new(
        name: impl Into<Cow<'static, str>>,
        neutral_type: NeutralType,
        nullable: bool,
        multiplicity: Multiplicity,
    ) -> Self {
        Self {
            name: name.into(),
            neutral_type,
            nullable,
            multiplicity,
        }
    }
}

impl ValueObjectOccurrence {
    /// An occurrence stored in `column`, or in its name's default column
    /// when `column` is `None`.
    #[must_use]
    pub fn new(
        name: impl Into<Cow<'static, str>>,
        column: Option<Cow<'static, str>>,
        multiplicity: Multiplicity,
        nullable: bool,
        source: ValueObjectSource,
    ) -> Self {
        let name = name.into();
        let column = column.unwrap_or_else(|| Cow::Owned(default_column(&name)));
        Self {
            name,
            column,
            multiplicity,
            nullable,
            source,
        }
    }
}

impl NestedValueObjectOccurrence {
    #[must_use]
    pub fn new(
        name: impl Into<Cow<'static, str>>,
        multiplicity: Multiplicity,
        nullable: bool,
        source: ValueObjectSource,
    ) -> Self {
        Self {
            name: name.into(),
            multiplicity,
            nullable,
            source,
        }
    }
}
