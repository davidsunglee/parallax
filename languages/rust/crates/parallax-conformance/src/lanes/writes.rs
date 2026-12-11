//! A write sequence: each entry its own attempt on a root of its own, so no
//! entry takes a key an earlier one reserved. An attempt first finds every
//! existing object it writes in one read, then buffers its writes through
//! the Wire API and commits.

use std::collections::BTreeMap;

use parallax::{AttributeMetadata, EntityMetadata, Node, Readable, Value, Wire, WireRow};
use parallax_yaml_json::{JsonValue, Mapping};

use super::{Context, Emission, Failure, Ran, count};
use crate::corpus::Unassembled;
use crate::wire;

/// One authored write: its mutation, and each row's attribute values.
struct Entry<'m> {
    mutation: Mutation,
    entity: EntityMetadata<'m>,
    rows: Vec<Vec<(AttributeMetadata<'m>, Value)>>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Mutation {
    Insert,
    Amend,
    Delete,
}

pub(super) async fn sequence(context: &Context<'_>) -> Result<Ran, Failure> {
    let entries = match context.case.when().get("writeSequence") {
        Some(JsonValue::Sequence(entries)) => entries
            .iter()
            .map(|entry| self::entry(context, entry))
            .collect::<Result<Vec<_>, _>>()?,
        _ => {
            return Err(Failure::Case(
                "the case authors no writeSequence".to_owned(),
            ));
        }
    };
    let mut emissions = Vec::new();
    for (index, entry) in entries.iter().enumerate() {
        let read = context
            .own_scope()
            .await?
            .transact(async |tx| submit(context, tx, entry).await)
            .await?;
        let rows: Vec<_> = entry.rows.iter().map(|row| named(row)).collect();
        context.wrote(
            entry.mutation,
            &entry.entity.identity().to_string(),
            key(entry.entity)?.name(),
            &rows,
        );
        emissions.extend(
            context
                .ledger
                .since(read)
                .iter()
                .map(|call| Emission::of(format!("/writeSequence/{index}"), call)),
        );
    }
    let calls = context.ledger.mark();
    let observations = context
        .table_state()
        .await?
        .map(|state| ("tableState", state))
        .into_iter()
        .chain([("databaseCalls", count(calls))])
        .collect();
    Ok(Ran {
        emissions,
        observations,
    })
}

fn entry<'m>(context: &'m Context<'_>, entry: &JsonValue) -> Result<Entry<'m>, Unassembled> {
    let JsonValue::Mapping(entry) = entry else {
        return Err("a writeSequence entry is not a mapping".to_owned());
    };
    let mutation = match entry.get("mutation") {
        Some(JsonValue::String(mutation)) => self::mutation(mutation)?,
        _ => return Err("an entry names no mutation".to_owned()),
    };
    let entity = match entry.get("entity") {
        Some(JsonValue::String(entity)) => context.entity(entity)?,
        _ => return Err("an entry names no entity".to_owned()),
    };
    let rows = match entry.get("rows") {
        None | Some(JsonValue::Null) => Vec::new(),
        Some(JsonValue::Sequence(rows)) => rows
            .iter()
            .map(|row| match row {
                JsonValue::Mapping(row) => values(entity, row),
                _ => Err("an entry row is not a mapping".to_owned()),
            })
            .collect::<Result<_, _>>()?,
        Some(_) => return Err("an entry's rows are not a list".to_owned()),
    };
    Ok(Entry {
        mutation,
        entity,
        rows,
    })
}

pub(super) fn mutation(mutation: &str) -> Result<Mutation, Unassembled> {
    match mutation {
        "insert" => Ok(Mutation::Insert),
        "amend" => Ok(Mutation::Amend),
        "delete" => Ok(Mutation::Delete),
        other => Err(format!("Rust runs no {other} write")),
    }
}

/// A rejected case's single write, submitted as a write-sequence entry of
/// one row is: the refusal it meets is the lane's error.
pub(super) async fn rejected(context: &Context<'_>, write: &JsonValue) -> Result<(), Failure> {
    let JsonValue::Mapping(fields) = write else {
        return Err(Failure::Case(
            "the rejected write is not a mapping".to_owned(),
        ));
    };
    let as_entry = Mapping::from_entries(fields.iter().map(|(key, value)| match key {
        "row" => ("rows".to_owned(), JsonValue::Sequence(vec![value.clone()])),
        _ => (key.to_owned(), value.clone()),
    }))
    .map_err(|repeated| Failure::Case(format!("the rejected write repeats {}", repeated.key())))?;
    let entry = entry(context, &JsonValue::Mapping(as_entry))?;
    context
        .scoped
        .transact(async |tx| submit(context, tx, &entry).await)
        .await
        .map(|_| ())
}

/// Buffers `entry`'s writes in `tx`, after one read of the objects it
/// writes against, answering how many calls preceded its writes.
async fn submit(
    context: &Context<'_>,
    tx: &parallax::TxnContext,
    entry: &Entry<'_>,
) -> Result<usize, Failure> {
    let sources = match entry.mutation {
        Mutation::Insert => BTreeMap::new(),
        Mutation::Amend | Mutation::Delete => sources(context, tx, entry).await?,
    };
    let read = context.ledger.mark();
    let entity = entry.entity.identity().to_string();
    for row in &entry.rows {
        match entry.mutation {
            Mutation::Insert => {
                let payload = row.iter().fold(
                    Wire::row(entity.clone()),
                    |payload: WireRow, (attribute, value)| {
                        payload.set(attribute.name(), value.clone())
                    },
                );
                tx.insert(payload).await?;
            }
            Mutation::Amend => {
                let edit = source(&sources, entry.entity, row)?.edit(|draft| assign(draft, row));
                tx.amend(edit).await?;
            }
            Mutation::Delete => tx.delete(source(&sources, entry.entity, row)?).await?,
        }
    }
    Ok(read)
}

/// Assigns a row's every attribute but its key.
fn assign(draft: &mut parallax::WireDraft, row: &[(AttributeMetadata<'_>, Value)]) {
    row.iter()
        .filter(|(attribute, _)| !attribute.is_primary_key())
        .for_each(|(attribute, value)| draft.set(attribute.name(), value.clone()));
}

/// A row keyed by attribute name.
fn named(row: &[(AttributeMetadata<'_>, Value)]) -> super::Row {
    row.iter()
        .map(|(attribute, value)| (attribute.name().to_owned(), value.clone()))
        .collect()
}

/// A row's authored attribute values, each read as its attribute declares.
pub(super) fn values<'m>(
    entity: EntityMetadata<'m>,
    row: &Mapping,
) -> Result<Vec<(AttributeMetadata<'m>, Value)>, Unassembled> {
    row.iter()
        .map(|(name, literal)| {
            let attribute = entity
                .attributes()
                .find(|attribute| attribute.name() == name)
                .ok_or_else(|| format!("{} has no attribute {name}", entity.identity()))?;
            wire::value(attribute.neutral_type(), literal)
                .map(|value| (attribute, value))
                .ok_or_else(|| format!("{name} = {literal:?} is not its declared type"))
        })
        .collect()
}

/// The single key attribute of `entity`, the one the conformance adapter
/// finds sources by.
pub(super) fn key(entity: EntityMetadata<'_>) -> Result<AttributeMetadata<'_>, Unassembled> {
    match entity
        .attributes()
        .filter(AttributeMetadata::is_primary_key)
        .collect::<Vec<_>>()[..]
    {
        [key] => Ok(key),
        _ => Err(format!("{} has no single key attribute", entity.identity())),
    }
}

/// Every object `entry` writes against, found in one read of its attempt
/// and keyed by its key's canonical literal.
async fn sources(
    context: &Context<'_>,
    tx: &parallax::TxnContext,
    entry: &Entry<'_>,
) -> Result<BTreeMap<String, Node<Wire>>, Failure> {
    let key = key(entry.entity)?;
    let keys: Vec<Value> = entry
        .rows
        .iter()
        .filter_map(|row| {
            row.iter()
                .find(|(attribute, _)| attribute.name() == key.name())
        })
        .map(|(_, value)| value.clone())
        .collect();
    context.expect_read(entry.entity, key.name(), &keys);
    let found = tx
        .find(Wire::query(entry.entity.identity().to_string()).is_in(key.name(), keys))
        .await?;
    Ok(found
        .iter()
        .filter_map(|node| {
            node.to_wire()
                .get(key.name())
                .map(|value| (format!("{:?}", wire::literal(value)), node.clone()))
        })
        .collect())
}

fn source<'s>(
    sources: &'s BTreeMap<String, Node<Wire>>,
    entity: EntityMetadata<'_>,
    row: &[(AttributeMetadata<'_>, Value)],
) -> Result<&'s Node<Wire>, Unassembled> {
    let key = key(entity)?;
    row.iter()
        .find(|(attribute, _)| attribute.name() == key.name())
        .and_then(|(_, value)| sources.get(&format!("{:?}", wire::literal(value))))
        .ok_or_else(|| format!("a {} row names no stored object", entity.identity()))
}
