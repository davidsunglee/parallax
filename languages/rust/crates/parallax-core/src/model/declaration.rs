//! What a frontend hands to formation: one declaration per entity, holding
//! only what was authored. Every default and derived fact is supplied here,
//! once, whichever frontend built the declaration.

use std::borrow::Cow;

use super::family::{EntityReference, Inheritance, MisplacedFamilyFact};
use super::identity::{EntityIdentity, Name, default_column};
use super::relationship::RelationshipDeclaration;
use super::temporal::Temporality;
use super::value_object::ValueObjectOccurrence;
use crate::value::NeutralType;

/// Whether an entity's rows may be written.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum PersistenceMode {
    #[default]
    ReadWrite,
    ReadOnly,
}

/// Whether a field holds one value or an ordered collection of them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Multiplicity {
    #[default]
    One,
    Many,
}

/// How a mapping owner lays its rows out in its table: a column per field,
/// or one structured column that carries every field without a direct role.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Default)]
pub enum StorageLayout {
    #[default]
    Columns,
    Document {
        column: Cow<'static, str>,
    },
}

/// How a primary key's values are allocated.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Default)]
pub enum PrimaryKeyGeneration {
    #[default]
    ApplicationAssigned,
    KeySequence(KeySequence),
}

/// A logical key allocator, shared by every key that names it. Its batch size
/// and increment size are positive.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct KeySequence {
    name: Name,
    batch_size: i64,
    initial_value: i64,
    increment_size: i64,
}

#[doc(hidden)]
#[derive(Debug, Clone)]
pub struct EntityDeclaration {
    pub(crate) identity: EntityIdentity,
    pub(crate) table: Option<Name>,
    pub(crate) persistence: Option<PersistenceMode>,
    pub(crate) temporality: Option<Temporality>,
    pub(crate) storage: Option<StorageLayout>,
    pub(crate) attributes: Vec<AttributeDeclaration>,
    pub(crate) relationships: Vec<RelationshipDeclaration>,
    pub(crate) indices: Vec<IndexDeclaration>,
    pub(crate) value_objects: Vec<ValueObjectOccurrence>,
    pub(crate) inheritance: Option<Inheritance<EntityReference>>,
    pub(crate) misplaced: Vec<MisplacedFamilyFact>,
}

#[doc(hidden)]
#[derive(Debug, Clone)]
pub struct AttributeDeclaration {
    pub(crate) name: Name,
    pub(crate) neutral_type: NeutralType,
    pub(crate) column: Name,
    pub(crate) primary_key: Option<PrimaryKeyGeneration>,
    pub(crate) nullable: bool,
    pub(crate) read_only: bool,
    pub(crate) max_length: Option<u32>,
    pub(crate) optimistic_locking: bool,
    pub(crate) multiplicity: Multiplicity,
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
            temporality: None,
            storage: None,
            attributes: Vec::new(),
            relationships: Vec::new(),
            indices: Vec::new(),
            value_objects: Vec::new(),
            inheritance: None,
            misplaced: Vec::new(),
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
    pub fn temporality(self, temporality: Option<Temporality>) -> Self {
        Self {
            temporality,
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
    pub fn storage(self, storage: Option<StorageLayout>) -> Self {
        Self { storage, ..self }
    }

    #[must_use]
    pub fn relationships(
        self,
        relationships: impl IntoIterator<Item = RelationshipDeclaration>,
    ) -> Self {
        Self {
            relationships: self
                .relationships
                .into_iter()
                .chain(relationships)
                .collect(),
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

    #[must_use]
    pub fn value_objects(
        self,
        value_objects: impl IntoIterator<Item = ValueObjectOccurrence>,
    ) -> Self {
        Self {
            value_objects: self
                .value_objects
                .into_iter()
                .chain(value_objects)
                .collect(),
            ..self
        }
    }

    #[must_use]
    pub fn identity(&self) -> &EntityIdentity {
        &self.identity
    }

    #[must_use]
    pub fn inheritance(self, inheritance: Option<Inheritance<EntityReference>>) -> Self {
        Self {
            inheritance,
            ..self
        }
    }

    #[must_use]
    pub fn misplaced(self, facts: impl IntoIterator<Item = MisplacedFamilyFact>) -> Self {
        Self {
            misplaced: self.misplaced.into_iter().chain(facts).collect(),
            ..self
        }
    }

    /// The temporality whose endpoints the declaration derives: its own, or
    /// none for a subtype, whose temporality is its root's to declare.
    #[must_use]
    pub fn deriving_temporality(&self) -> Temporality {
        if self
            .inheritance
            .as_ref()
            .is_some_and(|inheritance| inheritance.parent().is_some())
        {
            Temporality::Nontemporal
        } else {
            self.temporality.unwrap_or_default()
        }
    }

    /// The name of the derived primary-key index: the entity's table, or its
    /// name when it declares no table, folded by the default column rule
    /// after its first character is lowercased, with `_pk` appended.
    pub(crate) fn primary_key_index_name_for(
        identity: &EntityIdentity,
        table: Option<&str>,
    ) -> Name {
        let stem = table.unwrap_or(identity.name());
        Cow::Owned(format!("{}_pk", default_column(&lowercase_first(stem))))
    }
}

fn lowercase_first(name: &str) -> String {
    let mut characters = name.chars();
    characters.next().map_or_else(String::new, |first| {
        first.to_lowercase().chain(characters).collect()
    })
}

impl AttributeDeclaration {
    /// An attribute declaring `column`, or its name's default column when
    /// `column` is `None`.
    #[must_use]
    pub fn new(
        name: impl Into<Cow<'static, str>>,
        neutral_type: NeutralType,
        column: Option<Cow<'static, str>>,
    ) -> Self {
        let name = name.into();
        let column = column.unwrap_or_else(|| Cow::Owned(default_column(&name)));
        Self {
            name,
            neutral_type,
            column,
            primary_key: None,
            nullable: false,
            read_only: false,
            max_length: None,
            optimistic_locking: false,
            multiplicity: Multiplicity::One,
        }
    }

    /// Makes the attribute the primary key, allocated as `generation` says,
    /// or leaves it an ordinary attribute when `generation` is `None`.
    #[must_use]
    pub fn primary_key(self, generation: Option<PrimaryKeyGeneration>) -> Self {
        Self {
            primary_key: generation,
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

    #[must_use]
    pub fn optimistic_locking(self, optimistic_locking: bool) -> Self {
        Self {
            optimistic_locking,
            ..self
        }
    }

    #[must_use]
    pub fn multiplicity(self, multiplicity: Multiplicity) -> Self {
        Self {
            multiplicity,
            ..self
        }
    }
}

impl KeySequence {
    pub const DEFAULT_BATCH_SIZE: i64 = 100;
    pub const DEFAULT_INITIAL_VALUE: i64 = 1;
    pub const DEFAULT_INCREMENT_SIZE: i64 = 1;

    /// The allocator `name`, each omitted setting taking its default. A
    /// supplied batch size or increment size is positive.
    #[doc(hidden)]
    #[must_use]
    pub fn new(
        name: impl Into<Cow<'static, str>>,
        batch_size: Option<i64>,
        initial_value: Option<i64>,
        increment_size: Option<i64>,
    ) -> Self {
        Self {
            name: name.into(),
            batch_size: batch_size.unwrap_or(Self::DEFAULT_BATCH_SIZE),
            initial_value: initial_value.unwrap_or(Self::DEFAULT_INITIAL_VALUE),
            increment_size: increment_size.unwrap_or(Self::DEFAULT_INCREMENT_SIZE),
        }
    }

    /// The logical allocator key: exact, case-sensitive and model-wide.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    #[must_use]
    pub fn batch_size(&self) -> i64 {
        self.batch_size
    }

    #[must_use]
    pub fn initial_value(&self) -> i64 {
        self.initial_value
    }

    #[must_use]
    pub fn increment_size(&self) -> i64 {
        self.increment_size
    }

    /// What the physical sequence steps by to reserve one batch of keys
    /// `increment_size` apart.
    pub(crate) fn step(&self) -> i128 {
        i128::from(self.batch_size) * i128::from(self.increment_size)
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
mod tests;
