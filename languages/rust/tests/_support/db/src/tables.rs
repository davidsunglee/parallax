//! The create-only DDL a test's tables are provisioned with: the statements
//! the shipped schema generator gives for a model created from nothing.

use std::collections::{BTreeMap, BTreeSet};

use parallax_core::{
    Binding, ColumnSlot, DomainModel, EntityLayout, EntityMetadata, IndexMetadata, KeySequence,
    NeutralType, ResolvedBinding, ResolvedTable, SlotContributor, Temporality, resolve,
};
use sha2::{Digest, Sha256};

use crate::failed;

/// Postgres's identifier byte limit, which `m-dialect` fixes and the dialect
/// does not publish.
const IDENTIFIER_BYTES: usize = 63;

const INDEX_NAMESPACE: &str = "pxi";
const FINGERPRINT_VERSION: &str = "pxi-1";
const FINGERPRINT_BYTES: usize = 16;
const EMPTY_PREFIX: &str = "index";
const HEX_DIGITS: &[u8; 16] = b"0123456789abcdef";

fn resolved(model: &DomainModel, binding: &Binding) -> ResolvedBinding {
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

/// The column definition of `slot`, which an attribute contributes.
fn column(entity: EntityMetadata<'_>, slot: &ColumnSlot) -> String {
    let SlotContributor::Attribute(position) = slot.contributor() else {
        failed(
            "the fixture generates only attribute columns",
            slot.column(),
        )
    };
    let attribute = entity.member(*position);
    format!(
        "{} {}{}",
        quote(slot.column()),
        column_type(attribute.neutral_type(), attribute.max_length()),
        if slot.nullable() { "" } else { " not null" },
    )
}

fn create_table(
    entity: EntityMetadata<'_>,
    layout: EntityLayout<'_>,
    table: &ResolvedTable,
) -> String {
    let columns = layout.columns().iter().map(|slot| column(entity, slot));
    let key: Vec<String> = entity
        .key_members()
        .filter_map(|position| layout.slot_of(position))
        .map(|slot| quote(layout.columns()[slot.index()].column()))
        .collect();
    let key_clause = (!key.is_empty()).then(|| format!("primary key ({})", key.join(", ")));
    format!(
        "create table {} ({})",
        table.sql_reference(),
        columns.chain(key_clause).collect::<Vec<_>>().join(", ")
    )
}

fn uniqueness(index: IndexMetadata<'_>) -> &'static str {
    if index.unique() {
        "unique"
    } else {
        "non-unique"
    }
}

/// The readable input's letters and digits, lowercased, each run of anything
/// else one underscore, and none at either end.
fn readable(text: &str) -> String {
    text.split(|character: char| !character.is_ascii_alphanumeric())
        .filter(|word| !word.is_empty())
        .map(str::to_ascii_lowercase)
        .collect::<Vec<_>>()
        .join("_")
}

/// The first 128 bits of SHA-256 over the definition's facts, each field
/// length-prefixed so the digest is a function of the field sequence rather
/// than of a joined string.
fn fingerprint(entity: EntityMetadata<'_>, index: IndexMetadata<'_>, table: &str) -> String {
    let identity = entity.identity();
    let attributes: Vec<String> = index
        .attributes()
        .map(|attribute| format!("{}.{}", attribute.entity(), attribute.name()))
        .collect();
    let count = attributes.len().to_string();
    let fields = [
        FINGERPRINT_VERSION,
        table,
        identity.namespace().unwrap_or(""),
        identity.name(),
        index.name(),
        &count,
    ]
    .into_iter()
    .chain(attributes.iter().map(String::as_str))
    .chain([uniqueness(index)]);
    let digest = fields
        .fold(Sha256::new(), |digest, field| {
            let length = u32::try_from(field.len())
                .unwrap_or_else(|_| failed("a fingerprinted field is too long", field));
            digest
                .chain_update(length.to_be_bytes())
                .chain_update(field.as_bytes())
        })
        .finalize();
    digest
        .iter()
        .take(FINGERPRINT_BYTES)
        .flat_map(|byte| [byte >> 4, byte & 0x0f])
        .map(|nibble| char::from(HEX_DIGITS[usize::from(nibble)]))
        .collect()
}

/// The Physical Index Name of `index` on the table whose raw local name is
/// `table`, its readable prefix cut to what the identifier limit leaves.
fn physical_index_name(
    entity: EntityMetadata<'_>,
    index: IndexMetadata<'_>,
    table: &str,
) -> String {
    let fingerprint = fingerprint(entity, index, table);
    let prefix = readable(
        &[
            table,
            &entity.identity().to_string(),
            index.name(),
            uniqueness(index),
        ]
        .join(" "),
    );
    let budget = IDENTIFIER_BYTES.saturating_sub(format!("{INDEX_NAMESPACE}__{fingerprint}").len());
    let kept = Some(prefix[..budget.min(prefix.len())].trim_matches('_'))
        .filter(|kept| !kept.is_empty())
        .unwrap_or(EMPTY_PREFIX);
    format!("{INDEX_NAMESPACE}_{kept}_{fingerprint}")
}

/// Every authored index of `entity`, ordered by its Physical Index Name.
fn create_indices(entity: EntityMetadata<'_>, table: &ResolvedTable) -> Vec<String> {
    let mut indices: Vec<(String, String)> = entity
        .authored_indices()
        .map(|index| {
            let name = physical_index_name(entity, index, table.name());
            let columns: Vec<String> = index
                .attributes()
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
/// as the shipped schema generator provisions a model from nothing: each key
/// sequence, before the tables drawing from it, then each table with its
/// columns in table order and its primary key, then its authored indices,
/// tables in (local name, qualifier) order.
///
/// # Panics
///
/// If `binding` does not place `model` in Postgres, or the model needs what
/// the fixture does not provision: a temporal table, or a column no
/// attribute contributes.
pub fn provisioning_statements(model: &DomainModel, binding: impl Into<Binding>) -> Vec<String> {
    let resolved = resolved(model, &binding.into());
    let mut tables: Vec<(&str, &[String], Vec<String>)> = model
        .entities()
        .filter_map(|entity| {
            let layout = entity.layout()?;
            let table = resolved.table(entity)?;
            if entity.temporality() != Temporality::Nontemporal {
                failed(
                    "the fixture provisions no temporal table",
                    entity.identity(),
                );
            }
            let statements = [create_table(entity, layout, table)]
                .into_iter()
                .chain(create_indices(entity, table))
                .collect();
            Some((table.name(), table.qualifier(), statements))
        })
        .collect();
    tables.sort_by(|left, right| (left.0, left.1).cmp(&(right.0, right.1)));
    create_sequences(model, &resolved)
        .into_iter()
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
pub(crate) fn schema_statements(model: &DomainModel, binding: &Binding) -> Vec<String> {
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
