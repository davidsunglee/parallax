use parallax_fixture_db::TestDatabase;
use parallax_yaml_json::{JsonValue, to_json};

use super::{SetUpCase, Store};
use crate::case::Case;
use crate::corpus::Unassembled;
use crate::perform::Failure;

/// Commits `given.apply`'s statements on the control connection.
pub(crate) async fn apply(set_up: &SetUpCase<'_>) -> Result<(), Failure> {
    let statements = match set_up.case.given().get("apply") {
        None => return Ok(()),
        Some(JsonValue::Sequence(statements)) => statements,
        Some(_) => return Err(Failure::Case("given.apply is not a list".to_owned())),
    };
    for statement in statements {
        let JsonValue::Mapping(statement) = statement else {
            return Err(Failure::Case(
                "a given.apply entry is not a mapping".to_owned(),
            ));
        };
        let Some(JsonValue::String(sql)) = statement.get("sql") else {
            return Err(Failure::Case("a given.apply entry names no sql".to_owned()));
        };
        let binds = match statement.get("binds") {
            None => &[][..],
            Some(JsonValue::Sequence(binds)) => binds.as_slice(),
            Some(_) => {
                return Err(Failure::Case(
                    "a given.apply entry's binds are not a list".to_owned(),
                ));
            }
        };
        let sql = inlined(sql, binds)?;
        if let Store::Live(database) = &set_up.store {
            database.query(&sql).await;
        }
    }
    Ok(())
}

/// Has every session opened on `database` from here on default to the isolation
/// level `given.sessionDefault` names, where `case` states one.
pub(crate) async fn default_isolation(
    case: &Case,
    database: &TestDatabase,
) -> Result<(), Unassembled> {
    let level = match case.given().get("sessionDefault") {
        None => return Ok(()),
        Some(JsonValue::String(level)) if level == "read-uncommitted" => "read uncommitted",
        Some(level) => return Err(format!("no session default is spelled {level:?}")),
    };
    database
        .query(&format!(
            "do $$ begin execute format( \
             'alter database %I set default_transaction_isolation to %L', \
             current_database(), '{level}'); end $$"
        ))
        .await;
    Ok(())
}

/// `sql` with each `?` outside a quoted literal or identifier replaced by
/// the next of `binds` as an untyped literal, which the server reads as the
/// type of the position it fills.
fn inlined(sql: &str, binds: &[JsonValue]) -> Result<String, Unassembled> {
    let mut remaining = binds.iter();
    let mut quote = None;
    let mut inlined = String::with_capacity(sql.len());
    for character in sql.chars() {
        match (quote, character) {
            (None, '?') => {
                let bind = remaining.next().ok_or_else(|| {
                    format!("the given.apply statement {sql:?} holds more placeholders than binds")
                })?;
                inlined.push_str(&literal(bind)?);
                continue;
            }
            (None, '\'' | '"') => quote = Some(character),
            (Some(open), _) if character == open => quote = None,
            _ => {}
        }
        inlined.push(character);
    }
    if remaining.next().is_some() {
        return Err(format!(
            "the given.apply statement {sql:?} holds fewer placeholders than binds"
        ));
    }
    Ok(inlined)
}

/// The untyped literal of `bind`: a scalar's, or a mapping's JSON text, the
/// whole document a structured column stores.
fn literal(bind: &JsonValue) -> Result<String, Unassembled> {
    let quoted = |text: &str| format!("'{}'", text.replace('\'', "''"));
    Ok(match bind {
        JsonValue::Null => "null".to_owned(),
        JsonValue::Bool(boolean) => boolean.to_string(),
        JsonValue::Integer(integer) => integer.to_string(),
        JsonValue::Float(float) => float.to_string(),
        JsonValue::String(text) => quoted(text),
        JsonValue::Mapping(_) => {
            quoted(to_json(bind).map_err(|error| error.to_string())?.trim_end())
        }
        JsonValue::Sequence(_) => {
            return Err(format!("the given.apply bind {bind:?} is no scalar"));
        }
    })
}
