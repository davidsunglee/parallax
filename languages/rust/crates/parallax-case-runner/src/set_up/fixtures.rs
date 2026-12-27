//! The stored state a case starts from, written over the control connection
//! through the setup model's placement: its fixtures as raw stored data,
//! then each `given.corrupt` entry over them.

use parallax::{
    Column, ColumnTier, ColumnType, DomainModel, EntityMetadata, FieldPlacement, FieldPosition,
    InheritanceMetadata, Table, Temporality, Value,
};
use parallax_core::{DocumentShape, FieldForm, FieldShape, ResolvedBinding};
use parallax_fixture_db::TestDatabase;
use parallax_yaml_json::{JsonValue, Mapping, parse_json, to_json};

use super::standin::Row;
use crate::corpus::{self, Unassembled};
use crate::json::{object, stated_integer};
use crate::perform::write_sequence;
use crate::wire;

/// Loads `fixtures` over the control connection: each row inserted into
/// the table the binding places its entity's rows in, a field with a column
/// of its own in that column, the fields a shared document holds as one
/// object in its column, and a shared table's tag column holding the
/// entity's tag.
pub(crate) async fn seed(
    database: &TestDatabase,
    model: &DomainModel,
    resolved: &ResolvedBinding,
    fixtures: &Mapping,
) -> Result<(), Unassembled> {
    for (name, rows) in fixtures.iter() {
        let entity = corpus::entity(model, name)?;
        let mapping = entity
            .mapping()
            .ok_or_else(|| format!("{name} stores no rows a fixture could load"))?;
        let table = resolved
            .table(model.entity_by_id(mapping.table().mapping_owner()))
            .ok_or_else(|| format!("{name} owns no table its rows could load into"))?;
        let JsonValue::Sequence(rows) = rows else {
            return Err(format!("the fixtures of {name} are not a list"));
        };
        for row in rows {
            let JsonValue::Mapping(row) = row else {
                return Err(format!("a fixture row of {name} is not a mapping"));
            };
            let (names, literals): (Vec<String>, Vec<String>) =
                row_cells(entity, row)?.into_iter().unzip();
            database
                .query(&format!(
                    "insert into {} ({}) values ({})",
                    table.sql_reference(),
                    names.join(", "),
                    literals.join(", ")
                ))
                .await;
        }
    }
    Ok(())
}

/// The quoted column and SQL literal of each cell a fixture row of
/// `entity` fills, in table order.
fn row_cells(
    entity: EntityMetadata<'_>,
    authored: &Mapping,
) -> Result<Vec<(String, String)>, Unassembled> {
    columns(entity, &row(entity, authored)?)
        .into_iter()
        .map(|(column, cell)| Ok((quote(column.name()), sql_literal(&cell)?)))
        .collect()
}

/// The cells of each field an authored row of `entity` names, by name: a
/// scalar's value or axis end, and the raw stored data of a value object
/// or a collection, null where it states none.
pub(crate) fn row(entity: EntityMetadata<'_>, authored: &Mapping) -> Result<Row, Unassembled> {
    let mapping = entity
        .mapping()
        .ok_or_else(|| format!("{} stores no rows", entity.identity()))?;
    authored
        .iter()
        .map(|(name, literal)| {
            let field = entity
                .fields()
                .position(|field| field.name() == name)
                .map(FieldPosition::new)
                .ok_or_else(|| format!("{} has no field {name}", entity.identity()))?;
            let shape = mapping.shape(field);
            let cell = match (shape.form(), entity.attribute_at(field), literal) {
                (FieldForm::Scalar(_), Some(attribute), literal) => {
                    wire::cell(entity, attribute, literal)
                        .ok_or_else(|| format!("{name} = {literal:?} is not its declared type"))?
                }
                (_, _, JsonValue::Null) => wire::Cell::Value(Value::Null),
                (_, _, literal) => wire::Cell::Document(stored(shape, literal)?),
            };
            Ok((name.to_owned(), cell))
        })
        .collect()
}

/// The cell of each column a stored row of `entity` holding `row` fills,
/// in table order: each field `row` names that has a column of its own, a
/// shared table's tag, and the shared document, which every row of a
/// document table carries, holding each resident field `row` names and a
/// collection always, empty where `row` names none.
pub(crate) fn columns<'m>(entity: EntityMetadata<'m>, row: &Row) -> Vec<(&'m Column, wire::Cell)> {
    #[expect(clippy::expect_used, reason = "only a row-owning entity holds rows")]
    let mapping = entity.mapping().expect("a stored row's entity owns rows");
    let table = mapping.table();
    let named = |name: &str| {
        row.iter()
            .find(|(held, _)| held == name)
            .map(|(_, cell)| cell)
    };
    let fields = || (0..entity.fields().count()).map(FieldPosition::new);
    let own = fields().filter_map(|field| match mapping.placement(field) {
        FieldPlacement::Column(column) => {
            named(mapping.shape(field).name()).map(|cell| (column, cell.clone()))
        }
        FieldPlacement::DocumentKey { .. } => None,
    });
    let tag = match entity.inheritance() {
        Some(InheritanceMetadata::ConcreteSubtype {
            tag_value: Some(tag),
            ..
        }) => table
            .columns()
            .iter()
            .find(|column| column.tier() == ColumnTier::Discriminator)
            .map(|column| (column, wire::Cell::Value(Value::from(tag)))),
        _ => None,
    };
    let shared = table.document_root().map(|root| {
        let resident = fields()
            .filter(|&field| matches!(mapping.placement(field), FieldPlacement::DocumentKey { .. }))
            .map(|field| mapping.shape(field))
            .filter_map(|shape| {
                let collection = matches!(
                    shape.form(),
                    FieldForm::Scalars(_) | FieldForm::Documents(_)
                );
                let stored = match (named(shape.name()), shape.form()) {
                    (None | Some(wire::Cell::Value(Value::Null)), _) if collection => {
                        JsonValue::Sequence(Vec::new())
                    }
                    (None, _) => return None,
                    (Some(wire::Cell::Value(value)), FieldForm::Scalar(declared)) => {
                        wire::literal(&value.clone().canonical(*declared))
                    }
                    (Some(cell), _) => cell.literal(),
                };
                Some((shape.name().to_owned(), stored))
            });
        (table.column(root), wire::Cell::Document(object(resident)))
    });
    let mut cells: Vec<_> = own.chain(tag).chain(shared).collect();
    cells.sort_by_key(|(column, _)| table_position(table, column.name()));
    cells
}

/// The place in `table`'s order of the column named `name`.
fn table_position(table: &Table, name: &str) -> usize {
    table
        .columns()
        .iter()
        .position(|column| column.name() == name)
        .unwrap_or_else(|| unreachable!("a placement names a column of its table"))
}

/// The stored data a fixture authors for a field of `shape` as `raw`: each
/// declared leaf as its canonical Wire Value, at its declared scale, an object a value object
/// holds keeping its undeclared keys, and a value contradicting the
/// field's kind stored as authored, since a fixture seeds stored data the
/// write path would not produce.
fn stored(shape: &FieldShape, raw: &JsonValue) -> Result<JsonValue, Unassembled> {
    let leaf = |declared, raw: &JsonValue| {
        wire::value(declared, raw)
            .map(|value| wire::literal(&value.canonical(declared)))
            .ok_or_else(|| format!("{} = {raw:?} is not its declared type", shape.name()))
    };
    match (shape.form(), raw) {
        (_, JsonValue::Null) => Ok(JsonValue::Null),
        (FieldForm::Scalar(declared), raw) => leaf(*declared, raw),
        (FieldForm::Scalars(declared), JsonValue::Sequence(items)) => items
            .iter()
            .map(|item| leaf(*declared, item))
            .collect::<Result<_, _>>()
            .map(JsonValue::Sequence),
        (FieldForm::Document(document), JsonValue::Mapping(fields)) => {
            stored_object(document, fields)
        }
        (FieldForm::Documents(document), JsonValue::Sequence(items)) => items
            .iter()
            .map(|item| match item {
                JsonValue::Mapping(fields) => stored_object(document, fields),
                _ => Err(format!(
                    "{}: every element of a list of value objects is a mapping",
                    shape.name()
                )),
            })
            .collect::<Result<_, _>>()
            .map(JsonValue::Sequence),
        (_, raw) => Ok(raw.clone()),
    }
}

/// The object holding each field of `document` that `authored` names
/// under its name, a collection always and empty where it names none,
/// then each key `authored` names that no field declares, as authored.
fn stored_object(document: &DocumentShape, authored: &Mapping) -> Result<JsonValue, Unassembled> {
    let fields = document.fields();
    let entries = fields
        .iter()
        .filter_map(|field| {
            let collection = matches!(
                field.form(),
                FieldForm::Scalars(_) | FieldForm::Documents(_)
            );
            let value = match authored.get(field.name()) {
                None | Some(JsonValue::Null) if collection => Ok(JsonValue::Sequence(Vec::new())),
                None => return None,
                Some(raw) => stored(field, raw),
            };
            Some(value.map(|value| (field.name().to_owned(), value)))
        })
        .collect::<Result<Vec<_>, _>>()?;
    let kept = authored
        .iter()
        .filter(|&(name, _)| document.position(name).is_none())
        .map(|(name, value)| (name.to_owned(), value.clone()));
    Ok(object(entries.into_iter().chain(kept)))
}

/// `value` as its JSON text, for a refusal to name it.
fn spelled(value: &JsonValue) -> String {
    to_json(value).map_or_else(|_| format!("{value:?}"), |text| text.trim_end().to_owned())
}

/// `document` as a SQL literal of its JSON text.
fn json(document: &JsonValue) -> Result<String, Unassembled> {
    let text = to_json(document).map_err(|error| error.to_string())?;
    Ok(format!("'{}'", text.replace('\'', "''")))
}

fn quote(identifier: &str) -> String {
    parallax_postgres::DIALECT.quote(identifier).into_owned()
}

/// `cell` as a SQL literal the server reads into the column it is
/// inserted into, an open axis end as `'infinity'` and stored data as its
/// JSON text.
fn sql_literal(cell: &wire::Cell) -> Result<String, Unassembled> {
    Ok(match (cell, cell.literal()) {
        (wire::Cell::Document(document), _) => json(document)?,
        (_, JsonValue::Null) => "null".to_owned(),
        (_, JsonValue::Bool(boolean)) => boolean.to_string(),
        (_, JsonValue::Integer(integer)) => integer.to_string(),
        (_, JsonValue::Float(float)) => float.to_string(),
        (wire::Cell::Value(Value::Bytes(_)), JsonValue::String(text)) => format!("'\\x{text}'"),
        (_, JsonValue::String(text)) => format!("'{}'", text.replace('\'', "''")),
        (_, literal) => json(&literal)?,
    })
}

/// One `given.corrupt` entry: the row of `entity` its key addresses, the
/// structured column its member path reaches and the path inside it, and
/// the raw value stored there.
struct Corruption<'m> {
    entity: EntityMetadata<'m>,
    key: &'m JsonValue,
    member: &'m [JsonValue],
    value: &'m JsonValue,
}

/// Writes `entries`, `given.corrupt`'s, over the loaded fixtures in order,
/// each replacing the whole document of one row's structured column with
/// the entry's value stored raw at its path, addressed through `model`'s
/// placement. Every entry's entity is checked for temporality before any
/// entry applies (`m-case-format` *Corrupting stored state*).
pub(crate) async fn corrupt(
    database: &TestDatabase,
    (model, resolved): (&DomainModel, &ResolvedBinding),
    entries: &JsonValue,
) -> Result<(), Unassembled> {
    for corruption in &corruptions(model, entries)? {
        let (column, path) = target(corruption)?;
        let (key_column, key) = row_key(corruption)?;
        let mapping = corruption
            .entity
            .mapping()
            .ok_or_else(|| format!("{} owns no rows", corruption.entity.identity()))?;
        let table = resolved
            .table(model.entity_by_id(mapping.table().mapping_owner()))
            .ok_or_else(|| format!("{} owns no table", corruption.entity.identity()))?
            .sql_reference();
        let filter = format!("where {} = {key}", quote(key_column));
        let rows = database
            .query(&format!(
                "select {}::text from {table} {filter}",
                quote(column)
            ))
            .await;
        let stored = one_document(corruption, &rows)?;
        let document = replaced(&stored, &path, corruption.value)?;
        database
            .query(&format!(
                "update {table} set {} = {} {filter}",
                quote(column),
                json(&document)?
            ))
            .await;
    }
    Ok(())
}

/// The stored document of the one row `rows` holds, the cells the
/// address of `corruption` selects.
fn one_document(
    corruption: &Corruption<'_>,
    rows: &[Vec<Option<String>>],
) -> Result<JsonValue, Unassembled> {
    let [row] = rows else {
        return Err(format!(
            "given.corrupt addresses {} {}, which the loaded fixtures answer with {} row(s) \
             rather than one",
            corruption.entity.identity(),
            spelled(corruption.key),
            rows.len()
        ));
    };
    row[0]
        .as_deref()
        .map_or(Ok(JsonValue::Null), parse_json)
        .map_err(|error| error.to_string())
}

/// Each entry of `entries`, `given.corrupt`'s, in order, every entity
/// checked before any entry is written.
fn corruptions<'m>(
    model: &'m DomainModel,
    entries: &'m JsonValue,
) -> Result<Vec<Corruption<'m>>, Unassembled> {
    let JsonValue::Sequence(entries) = entries else {
        return Err("given.corrupt is not a list".to_owned());
    };
    entries
        .iter()
        .map(|entry| corruption(model, entry))
        .collect()
}

/// One entry of `given.corrupt`, refused where it addresses a temporal
/// entity, whose model key addresses a milestone chain rather than a row.
fn corruption<'m>(
    model: &'m DomainModel,
    entry: &'m JsonValue,
) -> Result<Corruption<'m>, Unassembled> {
    let field = |name| match entry {
        JsonValue::Mapping(entry) => entry
            .get(name)
            .ok_or_else(|| format!("a given.corrupt entry names no {name}")),
        _ => Err("a given.corrupt entry is not a mapping".to_owned()),
    };
    let JsonValue::String(entity) = field("entity")? else {
        return Err("a given.corrupt entity is not a name".to_owned());
    };
    let entity = corpus::entity(model, entity)?;
    if entity.temporality() != Temporality::Nontemporal {
        return Err(format!(
            "given.corrupt addresses {}, a temporal Entity: its model primary key addresses a \
             milestone chain rather than one row (m-case-format *Corrupting stored state*)",
            entity.identity()
        ));
    }
    let JsonValue::Sequence(member) = field("member")? else {
        return Err("a given.corrupt member is not a path".to_owned());
    };
    Ok(Corruption {
        entity,
        key: field("key")?,
        member,
        value: field("value")?,
    })
}

/// The structured column `corruption`'s member path reaches, and the path
/// inside its document: below a shared document's key, or below a top-level
/// occurrence's or scalar collection's own column.
fn target<'c>(corruption: &'c Corruption<'_>) -> Result<(&'c str, Vec<JsonValue>), Unassembled> {
    let entity = corruption.entity;
    let unplaced = || {
        let path: Vec<String> = corruption
            .member
            .iter()
            .map(|step| match step {
                JsonValue::String(name) => name.clone(),
                step => spelled(step),
            })
            .collect();
        format!(
            "given.corrupt addresses {}.{}, which this model does not place inside a \
             Structured Column",
            entity.identity(),
            path.join(".")
        )
    };
    let (Some(JsonValue::String(name)), below) = (
        corruption.member.first(),
        corruption.member.get(1..).unwrap_or_default(),
    ) else {
        return Err(unplaced());
    };
    let field = entity
        .fields()
        .position(|field| field.name() == name)
        .map(FieldPosition::new)
        .ok_or_else(unplaced)?;
    let mapping = entity.mapping().ok_or_else(unplaced)?;
    match mapping.placement(field) {
        FieldPlacement::DocumentKey { column, key } => Ok((
            column.name(),
            std::iter::once(JsonValue::String(key.to_owned()))
                .chain(below.iter().cloned())
                .collect(),
        )),
        FieldPlacement::Column(column) if matches!(column.data_type(), ColumnType::Document) => {
            Ok((column.name(), below.to_vec()))
        }
        FieldPlacement::Column(_) => Err(unplaced()),
    }
}

/// The primary-key column `corruption` addresses its row by, and the SQL
/// literal of the key it names.
fn row_key<'c>(corruption: &'c Corruption<'_>) -> Result<(&'c str, String), Unassembled> {
    let entity = corruption.entity;
    let key = write_sequence::key(entity)?;
    let cell = wire::cell(entity, key, corruption.key).ok_or_else(|| {
        format!(
            "given.corrupt key {:?} is not its declared type",
            corruption.key
        )
    })?;
    Ok((key.column(), sql_literal(&cell)?))
}

/// `document` with `value` stored at `path`, walking the containers the
/// document itself holds: a name indexes an object, an integer a list.
fn replaced(
    document: &JsonValue,
    path: &[JsonValue],
    value: &JsonValue,
) -> Result<JsonValue, Unassembled> {
    let Some((step, below)) = path.split_first() else {
        return Ok(value.clone());
    };
    match (document, step) {
        (JsonValue::Mapping(fields), JsonValue::String(name)) => {
            let inner = replaced(fields.get(name).unwrap_or(&JsonValue::Null), below, value)?;
            let kept = fields.iter().map(|(key, held)| {
                let held = if key == name {
                    inner.clone()
                } else {
                    held.clone()
                };
                (key.to_owned(), held)
            });
            let added = fields
                .get(name)
                .is_none()
                .then(|| (name.clone(), inner.clone()));
            Ok(object(kept.chain(added)))
        }
        (JsonValue::Sequence(items), JsonValue::Integer(_) | JsonValue::Float(_)) => {
            let at = stated_integer(step)
                .ok_or_else(|| "a given.corrupt member is not a path".to_owned())?;
            let index = usize::try_from(at)
                .ok()
                .filter(|&index| index < items.len())
                .ok_or_else(|| format!("given.corrupt indexes past a list at {at}"))?;
            let inner = replaced(&items[index], below, value)?;
            Ok(JsonValue::Sequence(
                items
                    .iter()
                    .enumerate()
                    .map(|(at, item)| {
                        if at == index {
                            inner.clone()
                        } else {
                            item.clone()
                        }
                    })
                    .collect(),
            ))
        }
        (_, step) => Err(format!(
            "given.corrupt cannot step {step:?} into {document:?}"
        )),
    }
}

#[cfg(test)]
mod tests;
