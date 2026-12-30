//! Where one deployment places a model's tables and sequences in Postgres.

use parallax_core::{
    BindingDocument, BindingRefusal, DatabaseBinding, DatabaseLocation, EntityIdentity,
    SequenceOverride, TableOverride,
};

use crate::DIALECT;

/// One mapping owner's override: its schema, its table name, or both. An
/// omitted schema comes from the binding's namespace or default schema; an
/// omitted name is the model's declared table name.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PostgresTable {
    schema: Option<String>,
    name: Option<String>,
}

impl PostgresTable {
    #[must_use]
    pub fn schema(self, schema: impl Into<String>) -> Self {
        Self {
            schema: Some(schema.into()),
            ..self
        }
    }

    #[must_use]
    pub fn name(self, name: impl Into<String>) -> Self {
        Self {
            name: Some(name.into()),
            ..self
        }
    }
}

/// One logical allocator's override: its schema, its sequence name, or both.
/// An omitted schema is the binding's default schema; an omitted name is the
/// allocator key.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PostgresSequence {
    schema: Option<String>,
    name: Option<String>,
}

impl PostgresSequence {
    #[must_use]
    pub fn schema(self, schema: impl Into<String>) -> Self {
        Self {
            schema: Some(schema.into()),
            ..self
        }
    }

    #[must_use]
    pub fn name(self, name: impl Into<String>) -> Self {
        Self {
            name: Some(name.into()),
            ..self
        }
    }
}

/// Where one deployment places a model's tables and sequences in Postgres: a
/// default schema, a schema per exact Entity Namespace, and overrides per
/// mapping owner and per logical allocator, built here or read from a
/// [`BindingDocument`]. The database root resolves it against its model when
/// it connects, before anything is acquired, and refuses it with every
/// problem at its document path. Two bindings are equal when they place
/// alike, however each was written.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PostgresBinding(DatabaseBinding);

/// The key of a Postgres location's one component in a binding document.
const SCHEMA: &str = "schema";

impl Default for PostgresBinding {
    fn default() -> Self {
        Self(DatabaseBinding::new(&DIALECT, SCHEMA, None, [], [], []))
    }
}

impl PostgresBinding {
    /// The schema of every table and sequence nothing more specific places.
    #[must_use]
    pub fn default_schema(self, schema: impl Into<String>) -> Self {
        Self(self.0.with_default(location(schema.into())))
    }

    /// The schema of the tables of the exact Entity Namespace `namespace`.
    #[must_use]
    pub fn namespace(self, namespace: impl Into<String>, schema: impl Into<String>) -> Self {
        Self(
            self.0
                .with_namespace(namespace.into(), location(schema.into())),
        )
    }

    /// The override of the mapping owner `entity`.
    #[must_use]
    pub fn entity(self, entity: EntityIdentity, table: PostgresTable) -> Self {
        Self(self.0.with_entity(
            entity,
            TableOverride::new(table.schema.map(location), table.name),
        ))
    }

    /// The override of the logical allocator keyed `allocator`.
    #[must_use]
    pub fn sequence(self, allocator: impl Into<String>, sequence: PostgresSequence) -> Self {
        Self(self.0.with_sequence(
            allocator.into(),
            SequenceOverride::new(sequence.schema.map(location), sequence.name),
        ))
    }
}

fn location(schema: String) -> DatabaseLocation {
    DatabaseLocation::new(vec![schema])
}

/// Reads a binding document whose `backend` is `postgres`.
impl TryFrom<BindingDocument> for PostgresBinding {
    type Error = BindingRefusal;

    fn try_from(document: BindingDocument) -> Result<Self, BindingRefusal> {
        document.into_binding(&DIALECT, SCHEMA).map(Self)
    }
}

impl From<PostgresBinding> for DatabaseBinding {
    fn from(binding: PostgresBinding) -> Self {
        binding.0
    }
}
