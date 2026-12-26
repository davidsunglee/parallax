//! The tables a case states, read back once its run has ended.

use parallax::{Column, ColumnType, DomainModel, EntityMetadata};
use parallax_core::ResolvedBinding;
use parallax_fixture_db::TestDatabase;
use parallax_yaml_json::{JsonValue, parse_json};

use crate::case::Case;
use crate::corpus::Unassembled;
use crate::json::object;
use crate::set_up::{SetUpCase, Store};
use crate::wire;

impl SetUpCase<'_> {
    /// The tables `then.tableState` states, read back over the control
    /// connection.
    pub(crate) async fn table_state(&self) -> Result<Option<JsonValue>, Unassembled> {
        match &self.store {
            Store::Live(database) => {
                table_state(self.case, self.model, &self.resolved, database).await
            }
            Store::Offline(_) | Store::Refusing => Ok(None),
        }
    }

    /// Every row of every table the model's entities own, read back over the
    /// control connection, by table.
    pub(crate) async fn stored(&self) -> Result<Option<JsonValue>, Unassembled> {
        let Store::Live(database) = &self.store else {
            return Ok(None);
        };
        let mut tables = Vec::new();
        for owner in self.model.entities() {
            if let Some(table) = self.resolved.table(owner) {
                let reference = table.sql_reference();
                let rows = table_rows(database, owner, reference).await?;
                tables.push((reference, JsonValue::Sequence(rows)));
            }
        }
        Ok(Some(object(tables)))
    }
}

/// The tables `case`'s `then.tableState` states, each read back in full
/// over `database`'s control connection, keyed by qualifier and table name.
async fn table_state(
    case: &Case,
    model: &DomainModel,
    resolved: &ResolvedBinding,
    database: &TestDatabase,
) -> Result<Option<JsonValue>, Unassembled> {
    let Some(JsonValue::Mapping(stated)) = case.then().get("tableState") else {
        return Ok(None);
    };
    let quote = |identifier: &str| parallax_postgres::DIALECT.quote(identifier).into_owned();
    let mut schemas = Vec::new();
    for (schema, tables) in stated.iter() {
        let JsonValue::Mapping(tables) = tables else {
            return Err(format!("the table state of {schema} is not a mapping"));
        };
        let mut read = Vec::new();
        for (table, _) in tables.iter() {
            let reference = format!("{}.{}", quote(schema), quote(table));
            let owner = model
                .entities()
                .find(|entity| {
                    resolved
                        .table(*entity)
                        .is_some_and(|resolved| resolved.sql_reference() == reference)
                })
                .ok_or_else(|| format!("the binding places no table at {reference}"))?;
            let rows = table_rows(database, owner, &reference).await?;
            read.push((table.to_owned(), JsonValue::Sequence(rows)));
        }
        schemas.push((schema.to_owned(), object(read)));
    }
    Ok(Some(object(schemas)))
}

/// Every row of the table at `reference`, which `owner` owns, read back over
/// the control connection and keyed by each of its columns, a structured
/// column's by the JSON its document holds.
async fn table_rows(
    database: &TestDatabase,
    owner: EntityMetadata<'_>,
    reference: &str,
) -> Result<Vec<JsonValue>, Unassembled> {
    let table = owner
        .owned_table()
        .ok_or_else(|| format!("{} owns no table", owner.identity()))?;
    let quote = |column: &str| parallax_postgres::DIALECT.quote(column).into_owned();
    let select = format!(
        "select {} from {reference}",
        table
            .columns()
            .iter()
            .map(|column| match column.data_type() {
                ColumnType::Scalar { neutral_type, .. } => {
                    wire::stored_text(neutral_type, &quote(column.name()))
                }
                ColumnType::Document => format!("{}::text", quote(column.name())),
            })
            .collect::<Vec<_>>()
            .join(", ")
    );
    let cell = |column: &Column, text: Option<String>| {
        let read = match column.data_type() {
            ColumnType::Scalar { neutral_type, .. } => wire::stored(neutral_type, text.as_deref()),
            ColumnType::Document => text
                .as_deref()
                .map_or(Some(JsonValue::Null), |text| parse_json(text).ok()),
        };
        read.map(|literal| (column.name().to_owned(), literal))
            .ok_or_else(|| format!("{reference}.{} holds an unreadable value", column.name()))
    };
    database
        .query(&select)
        .await
        .into_iter()
        .map(|cells| {
            table
                .columns()
                .iter()
                .zip(cells)
                .map(|(column, text)| cell(column, text))
                .collect::<Result<Vec<_>, _>>()
                .map(object)
        })
        .collect()
}
