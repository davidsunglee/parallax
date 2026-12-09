//! Where one deployment places a model's tables in Postgres.

use parallax_core::{Binding, EntityIdentity, Location, TableOverride};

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

/// Where one deployment places a model's tables in Postgres: a default
/// schema, a schema per exact Entity Namespace, and overrides per mapping
/// owner. The database root resolves it against its model when it connects,
/// before anything is acquired, and refuses it with every problem at its
/// document path.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PostgresBinding {
    default: Option<String>,
    namespaces: Vec<(String, String)>,
    entities: Vec<(EntityIdentity, PostgresTable)>,
}

impl PostgresBinding {
    /// The schema of every table nothing more specific places.
    #[must_use]
    pub fn default_schema(self, schema: impl Into<String>) -> Self {
        Self {
            default: Some(schema.into()),
            ..self
        }
    }

    /// The schema of the tables of the exact Entity Namespace `namespace`.
    #[must_use]
    pub fn namespace(mut self, namespace: impl Into<String>, schema: impl Into<String>) -> Self {
        self.namespaces.push((namespace.into(), schema.into()));
        self
    }

    /// The override of the mapping owner `entity`.
    #[must_use]
    pub fn entity(mut self, entity: EntityIdentity, table: PostgresTable) -> Self {
        self.entities.push((entity, table));
        self
    }
}

fn schema(schema: String) -> Location {
    Location::new(vec![schema])
}

impl From<PostgresBinding> for Binding {
    fn from(binding: PostgresBinding) -> Self {
        Self::new(
            &DIALECT,
            "schema",
            binding.default.map(schema),
            binding
                .namespaces
                .into_iter()
                .map(|(namespace, location)| (namespace, schema(location))),
            binding.entities.into_iter().map(|(entity, table)| {
                (
                    entity,
                    TableOverride::new(table.schema.map(schema), table.name),
                )
            }),
        )
    }
}
