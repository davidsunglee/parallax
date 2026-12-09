//! Statements and values between the port's canonical form and the driver's.

use std::error::Error;
use std::fmt::Write as _;

use bytes::BytesMut;
use parallax_core::{
    Bind, CellError, DatabaseError, NativeFailure, NeutralType, ResultSet, ResultSetRow, Value,
};
use tokio_postgres::error::DbError;
use tokio_postgres::types::{FromSql, IsNull, ToSql, Type, to_sql_checked};

use crate::DIALECT;

/// `canonical` with each `?` placeholder outside a quoted literal or
/// identifier numbered as the driver's `$n`.
pub(crate) fn driver_sql(canonical: &str) -> String {
    let (sql, _, _) = canonical.chars().fold(
        (String::with_capacity(canonical.len() + 8), None, 0_usize),
        |(mut sql, quote, placeholders), character| match (quote, character) {
            (None, '?') => {
                let placeholder = placeholders + 1;
                let _ = write!(sql, "${placeholder}");
                (sql, None, placeholder)
            }
            (None, '\'' | '"') => {
                sql.push(character);
                (sql, Some(character), placeholders)
            }
            (Some(open), _) => {
                sql.push(character);
                (sql, (character != open).then_some(open), placeholders)
            }
            (None, _) => {
                sql.push(character);
                (sql, None, placeholders)
            }
        },
    );
    sql
}

/// One bind as the driver encodes it, refusing a value whose variant does
/// not fit the parameter's server type.
#[derive(Debug)]
pub(crate) struct Parameter<'v>(&'v Value);

impl<'v> Parameter<'v> {
    pub(crate) fn of(bind: &'v Bind) -> Self {
        match bind {
            Bind::Scalar(value) => Self(value),
        }
    }
}

impl ToSql for Parameter<'_> {
    fn to_sql(
        &self,
        ty: &Type,
        out: &mut BytesMut,
    ) -> Result<IsNull, Box<dyn Error + Sync + Send>> {
        match self.0 {
            Value::Null => Ok(IsNull::Yes),
            Value::Boolean(value) => value.to_sql_checked(ty, out),
            Value::Int32(value) => value.to_sql_checked(ty, out),
            Value::Int64(value) => value.to_sql_checked(ty, out),
            Value::Float32(value) => value.to_sql_checked(ty, out),
            Value::Float64(value) => value.to_sql_checked(ty, out),
            Value::String(value) => value.to_sql_checked(ty, out),
        }
    }

    fn accepts(_: &Type) -> bool {
        true
    }

    to_sql_checked!();
}

/// The rows the driver fetched.
pub(crate) struct Rows(Vec<Row>);

/// One fetched row, whose cells are decoded as they are asked.
pub(crate) struct Row(tokio_postgres::Row);

impl From<Vec<tokio_postgres::Row>> for Rows {
    fn from(rows: Vec<tokio_postgres::Row>) -> Self {
        Self(rows.into_iter().map(Row).collect())
    }
}

impl ResultSet for Rows {
    fn len(&self) -> usize {
        self.0.len()
    }

    fn row(&self, index: usize) -> &dyn ResultSetRow {
        &self.0[index]
    }
}

impl Row {
    fn cell<'r, T: FromSql<'r>>(
        &'r self,
        column: usize,
        value: fn(T) -> Value,
    ) -> Result<Value, tokio_postgres::Error> {
        self.0
            .try_get::<_, Option<T>>(column)
            .map(|cell| cell.map_or(Value::Null, value))
    }
}

impl ResultSetRow for Row {
    fn value(&self, column: usize, neutral_type: NeutralType) -> Result<Value, CellError> {
        let decoded = match neutral_type {
            NeutralType::Boolean => self.cell(column, Value::Boolean),
            NeutralType::Int32 => self.cell(column, Value::Int32),
            NeutralType::Int64 => self.cell(column, Value::Int64),
            NeutralType::Float32 => self.cell(column, Value::Float32),
            NeutralType::Float64 => self.cell(column, Value::Float64),
            NeutralType::String => self.cell(column, Value::String),
            NeutralType::Numeric(_)
            | NeutralType::Bytes
            | NeutralType::Date
            | NeutralType::Time
            | NeutralType::Timestamp
            | NeutralType::Uuid => {
                return Err(CellError::new(
                    column,
                    neutral_type,
                    "no value carries this type yet",
                ));
            }
        };
        decoded.map_err(|error| CellError::new(column, neutral_type, error.to_string()))
    }
}

/// The failure of a statement, from the driver's structured diagnostics.
pub(crate) fn database_error(error: &tokio_postgres::Error) -> DatabaseError {
    let diagnostics = error.as_db_error();
    let message = diagnostics.map_or_else(|| error.to_string(), |db| db.message().to_owned());
    DatabaseError::classify(
        &DIALECT,
        NativeFailure {
            code: diagnostics.map(|db| db.code().code()),
            message: &message,
            constraint: diagnostics.and_then(DbError::constraint),
            schema: diagnostics.and_then(DbError::schema),
            table: diagnostics.and_then(DbError::table),
        },
    )
}

#[cfg(test)]
mod tests;
