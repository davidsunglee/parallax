//! The create-only DDL a test's tables are provisioned with: the statements
//! the shipped schema generator gives for a model created from nothing.

use std::collections::{BTreeMap, BTreeSet};

use parallax_core::{
    AttributeMetadata, Column, ColumnPosition, ColumnTier, ColumnType, DatabaseBinding,
    DomainModel, EntityMetadata, IndexMetadata, KeySequence, NeutralType, ResolvedBinding,
    ResolvedTable, Table, derived_name, resolve,
};

use crate::failed;

/// Postgres's identifier byte limit, which `m-dialect` fixes and the dialect
/// does not publish.
const IDENTIFIER_BYTES: usize = 63;

/// What `m-dialect` requires before any table carrying an exclusion.
const EXCLUSION_PREREQUISITE: &str = "create extension if not exists btree_gist";

const INDEX_NAMESPACE: &str = "pxi";
const FINGERPRINT_VERSION: &str = "pxi-1";
const EMPTY_PREFIX: &str = "index";

fn resolved(model: &DomainModel, binding: &DatabaseBinding) -> ResolvedBinding {
    let resolved = resolve(binding, model)
        .unwrap_or_else(|refusal| failed("the test binding does not place the model", refusal));
    if resolved.dialect() != &parallax_postgres::DIALECT {
        failed(
            "the fixture spells only Postgres DDL",
            resolved.dialect().name(),
        );
    }
    resolved
}

fn quote(identifier: &str) -> String {
    parallax_postgres::DIALECT.quote(identifier).into_owned()
}

fn column_type(neutral_type: NeutralType, max_length: Option<u32>) -> String {
    match (neutral_type, max_length) {
        (NeutralType::String, Some(length)) => format!("varchar({length})"),
        (NeutralType::String, None) => "text".to_owned(),
        (NeutralType::Numeric(numeric), _) => {
            format!("numeric({}, {})", numeric.precision(), numeric.scale())
        }
        (NeutralType::Boolean, _) => "boolean".to_owned(),
        (NeutralType::Int32, _) => "integer".to_owned(),
        (NeutralType::Int64, _) => "bigint".to_owned(),
        (NeutralType::Float32, _) => "real".to_owned(),
        (NeutralType::Float64, _) => "double precision".to_owned(),
        (NeutralType::Bytes, _) => "bytea".to_owned(),
        (NeutralType::Date, _) => "date".to_owned(),
        (NeutralType::Time, _) => "time".to_owned(),
        (NeutralType::Timestamp, _) => "timestamptz".to_owned(),
        (NeutralType::Uuid, _) => "uuid".to_owned(),
    }
}

/// The width the schema generator gives a table-per-hierarchy tag, which
/// no declared attribute types: wide enough for any authored tag value.
const TAG_MAX_LENGTH: u32 = 32;

/// The definition of `column`: a scalar's, a family tag's as the generator
/// fixes it, or a structured document's as `jsonb`.
fn column(column: &Column) -> String {
    let data_type = match column.data_type() {
        _ if column.tier() == ColumnTier::Discriminator => {
            column_type(NeutralType::String, Some(TAG_MAX_LENGTH))
        }
        ColumnType::Scalar {
            neutral_type,
            max_length,
        } => column_type(neutral_type, max_length),
        ColumnType::Document => "jsonb".to_owned(),
    };
    format!(
        "{} {data_type}{}",
        quote(column.name()),
        if column.nullable() { "" } else { " not null" },
    )
}

/// The statement creating `layout`'s table where `table` places it: its
/// columns, its primary key, and, on a temporal table, the key under its
/// derived name, each axis's interval check and the exclusion, then a
/// document table's root-object check.
fn create_table(layout: &Table, table: &ResolvedTable) -> String {
    let name = |position: ColumnPosition| quote(layout.column(position).name());
    let names = |positions: &[ColumnPosition]| {
        positions
            .iter()
            .map(|&position| name(position))
            .collect::<Vec<_>>()
            .join(", ")
    };
    let temporal = layout
        .temporal_constraints()
        .zip(table.temporal_constraint_names());
    let constraint = |constraint: &str| format!("constraint {} ", quote(constraint));
    let key = (!layout.primary_key().is_empty()).then(|| {
        format!(
            "{}primary key ({})",
            temporal.map_or_else(String::new, |(_, named)| constraint(named.primary_key())),
            names(layout.primary_key())
        )
    });
    let history = temporal.into_iter().flat_map(|(constraints, named)| {
        let checks = constraints.axes().map(move |axis| {
            format!(
                "{}check ({} < {})",
                named
                    .interval_check(axis.dimension())
                    .map_or_else(String::new, constraint),
                name(axis.start()),
                name(axis.end())
            )
        });
        let ranges = constraints.axes().map(|axis| {
            format!(
                "tstzrange({}, {}) with &&",
                name(axis.start()),
                name(axis.end())
            )
        });
        let operands: Vec<String> = constraints
            .logical_key()
            .iter()
            .map(|&position| format!("{} with =", name(position)))
            .chain(ranges)
            .collect();
        let exclusion = format!(
            "{}exclude using gist ({})",
            constraint(named.exclusion()),
            operands.join(", ")
        );
        checks.chain([exclusion]).collect::<Vec<_>>()
    });
    let document = layout
        .document_root()
        .zip(table.document_root_check())
        .map(|(root, named)| {
            format!(
                "{}check (jsonb_typeof({}) = 'object')",
                constraint(named),
                name(root)
            )
        });
    format!(
        "create table {} ({})",
        table.sql_reference(),
        layout
            .columns()
            .iter()
            .map(column)
            .chain(key)
            .chain(history)
            .chain(document)
            .collect::<Vec<_>>()
            .join(", ")
    )
}

fn uniqueness(index: IndexMetadata<'_>) -> &'static str {
    if index.unique() {
        "unique"
    } else {
        "non-unique"
    }
}

/// The attributes behind the columns of `index`'s entry on a table of
/// `entity`'s family: its components, then, on a temporal table, the axis
/// ends of the primary key in key order, which no component may name.
fn index_attributes<'m>(
    entity: EntityMetadata<'m>,
    index: IndexMetadata<'m>,
) -> Vec<AttributeMetadata<'m>> {
    let ends = entity
        .primary_key_index()
        .into_iter()
        .flat_map(|key| key.attributes())
        .filter(|attribute| !attribute.is_primary_key());
    index.attributes().chain(ends).collect()
}

/// The Physical Index Name of `index` on the table whose raw local name is
/// `table`, over the attributes behind its entry's columns.
fn physical_index_name(
    entity: EntityMetadata<'_>,
    index: IndexMetadata<'_>,
    attributes: &[AttributeMetadata<'_>],
    table: &str,
) -> String {
    let identity = entity.identity();
    let qualified: Vec<String> = attributes
        .iter()
        .map(|attribute| format!("{}.{}", attribute.entity(), attribute.name()))
        .collect();
    let count = qualified.len().to_string();
    let fields = [
        FINGERPRINT_VERSION,
        table,
        identity.namespace().unwrap_or(""),
        identity.name(),
        index.name(),
        &count,
    ]
    .into_iter()
    .chain(qualified.iter().map(String::as_str))
    .chain([uniqueness(index)]);
    let readable = [
        table,
        &identity.to_string(),
        index.name(),
        uniqueness(index),
    ]
    .join(" ");
    derived_name(
        INDEX_NAMESPACE,
        &readable,
        EMPTY_PREFIX,
        IDENTIFIER_BYTES,
        fields,
    )
}

/// The entities whose authored indices `owner`'s table carries: the entities
/// it stores columns for, each ancestor of `owner` and each descendant, which
/// is the whole family on a table-per-hierarchy root, dormant participants
/// included, and the root-to-leaf ancestry on a table-per-concrete-subtype
/// table, in model order.
fn declaring_entities<'m>(
    model: &'m DomainModel,
    owner: EntityMetadata<'m>,
) -> Vec<EntityMetadata<'m>> {
    let descends_from = |entity: EntityMetadata<'m>, ancestor: EntityMetadata<'m>| {
        std::iter::successors(Some(entity), |entity| {
            entity
                .inheritance()
                .and_then(|inheritance| inheritance.parent())
        })
        .any(|lineage| lineage.id() == ancestor.id())
    };
    model
        .entities()
        .filter(|&entity| descends_from(owner, entity) || descends_from(entity, owner))
        .collect()
}

/// Every authored index `owner`'s table carries, ordered by its Physical
/// Index Name.
fn create_indices<'m>(
    model: &'m DomainModel,
    owner: EntityMetadata<'m>,
    table: &ResolvedTable,
) -> Vec<String> {
    let mut indices: Vec<(String, String)> = declaring_entities(model, owner)
        .into_iter()
        .flat_map(|entity| entity.authored_indices().map(move |index| (entity, index)))
        .map(|(entity, index)| {
            let attributes = index_attributes(entity, index);
            let name = physical_index_name(entity, index, &attributes, table.name());
            let columns: Vec<String> = attributes
                .iter()
                .map(|attribute| quote(attribute.column()))
                .collect();
            let statement = format!(
                "{} {} on {} ({})",
                if index.unique() {
                    "create unique index"
                } else {
                    "create index"
                },
                quote(&name),
                table.sql_reference(),
                columns.join(", ")
            );
            (name, statement)
        })
        .collect();
    indices.sort();
    indices
        .into_iter()
        .map(|(_, statement)| statement)
        .collect()
}

/// The statements that create `model`'s tables where `binding` places them,
/// as the shipped schema generator provisions a model from nothing: the
/// exclusion's prerequisite, where a table carries one, then each key
/// sequence, before the tables drawing from it, then each mapping owner's
/// table with its columns in table order, its primary key and its history
/// constraints, then the authored indices it carries, tables in (local name,
/// qualifier) order.
///
/// # Panics
///
/// If `binding` does not place `model` in Postgres.
pub fn provisioning_statements(
    model: &DomainModel,
    binding: impl Into<DatabaseBinding>,
) -> Vec<String> {
    let resolved = resolved(model, &binding.into());
    let mut tables: Vec<(&str, &[String], Vec<String>)> = model
        .entities()
        .filter_map(|entity| {
            let layout = entity.owned_table()?;
            let table = resolved.table(entity)?;
            let statements = [create_table(layout, table)]
                .into_iter()
                .chain(create_indices(model, entity, table))
                .collect();
            Some((table.name(), table.qualifier(), statements))
        })
        .collect();
    tables.sort_by(|left, right| (left.0, left.1).cmp(&(right.0, right.1)));
    let prerequisite = model
        .entities()
        .filter_map(|entity| entity.owned_table())
        .any(|layout| layout.temporal_constraints().is_some())
        .then(|| EXCLUSION_PREREQUISITE.to_owned());
    prerequisite
        .into_iter()
        .chain(create_sequences(model, &resolved))
        .chain(tables.into_iter().flat_map(|(_, _, statements)| statements))
        .collect()
}

/// Each key-sequence allocator's native sequence, created where the binding
/// places it from the declaration alone: one block's span a step, bounded by
/// the key type's range, starting at the initial value and never cycling.
/// Sequences go in (local name, qualifier) order.
fn create_sequences(model: &DomainModel, resolved: &ResolvedBinding) -> Vec<String> {
    let declared: BTreeMap<&str, (&KeySequence, NeutralType)> = model
        .entities()
        .flat_map(|entity| entity.attributes().collect::<Vec<_>>())
        .filter_map(|attribute| {
            attribute
                .key_sequence()
                .map(|sequence| (sequence.name(), (sequence, attribute.neutral_type())))
        })
        .collect();
    let mut sequences: Vec<(&str, &[String], String)> = declared
        .into_iter()
        .map(|(allocator, (sequence, key_type))| {
            let placed = resolved
                .sequence(allocator)
                .unwrap_or_else(|| failed("the binding places no sequence for", allocator));
            let (data_type, low, high) = match key_type {
                NeutralType::Int32 => ("integer", i64::from(i32::MIN), i64::from(i32::MAX)),
                _ => ("bigint", i64::MIN, i64::MAX),
            };
            let statement = format!(
                "create sequence {} as {data_type} increment by {} minvalue {low} maxvalue {high} \
                 start with {} no cycle",
                placed.sql_reference(),
                sequence.batch_size() * sequence.increment_size(),
                sequence.initial_value(),
            );
            (placed.name(), placed.qualifier(), statement)
        })
        .collect();
    sequences.sort_by(|left, right| (left.0, left.1).cmp(&(right.0, right.1)));
    sequences
        .into_iter()
        .map(|(_, _, statement)| statement)
        .collect()
}

/// The statements that create every schema `binding` places `model`'s tables
/// or key sequences in, unless it exists.
pub(crate) fn schema_statements(model: &DomainModel, binding: &DatabaseBinding) -> Vec<String> {
    let resolved = resolved(model, binding);
    let tables = model
        .entities()
        .filter_map(|entity| resolved.table(entity))
        .flat_map(|table| table.qualifier().iter().cloned());
    let sequences = model
        .entities()
        .flat_map(|entity| entity.attributes().collect::<Vec<_>>())
        .filter_map(|attribute| attribute.key_sequence())
        .filter_map(|sequence| resolved.sequence(sequence.name()))
        .flat_map(|sequence| sequence.qualifier().iter().cloned());
    tables
        .chain(sequences)
        .collect::<BTreeSet<String>>()
        .iter()
        .map(|schema| format!("create schema if not exists {}", quote(schema)))
        .collect()
}
