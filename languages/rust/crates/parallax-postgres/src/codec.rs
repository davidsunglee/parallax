//! Statements and values between the port's canonical form and the driver's.

use std::error::Error;
use std::fmt::{self, Write as _};

use bytes::BytesMut;
use parallax_core::{
    Bind, CellError, DatabaseError, NativeCell, NativeFailure, NeutralType, ResultSet,
    ResultSetRow, TemporalBound, Value,
};
use tokio_postgres::error::DbError;
use tokio_postgres::types::{Format, FromSql, IsNull, Kind, ToSql, Type, to_sql_checked};

use crate::DIALECT;
use binary::{Cell, Encoded};

mod binary;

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
pub(crate) enum Parameter<'v> {
    Scalar(&'v Value),
    Array(NeutralType, &'v [Value]),
    TemporalBound(TemporalBound),
    TemporalBounds(&'v [TemporalBound]),
    Native(&'v NativeCell),
    Json(Option<&'v str>),
    JsonArray(&'v [Option<String>]),
}

impl<'v> Parameter<'v> {
    pub(crate) fn of(bind: &'v Bind) -> Self {
        match bind {
            Bind::Scalar(value) => Self::Scalar(value),
            Bind::Array(element, values) => Self::Array(*element, values),
            Bind::TemporalBound(bound) => Self::TemporalBound(*bound),
            Bind::TemporalBounds(bounds) => Self::TemporalBounds(bounds),
            Bind::Native(cell) => Self::Native(cell),
            Bind::Json(text) => Self::Json(text.as_deref()),
            Bind::JsonArray(texts) => Self::JsonArray(texts),
        }
    }
}

impl ToSql for Parameter<'_> {
    fn to_sql(
        &self,
        ty: &Type,
        out: &mut BytesMut,
    ) -> Result<IsNull, Box<dyn Error + Sync + Send>> {
        let encoded = match *self {
            Self::Scalar(value) => scalar(value, ty, out),
            Self::Array(element, values) => {
                binary::put_array(&server_type(element), values, ty, out, scalar)
            }
            Self::TemporalBound(bound) => binary::put_temporal_bound(bound, ty, out),
            Self::TemporalBounds(bounds) => {
                binary::put_array(&Type::TIMESTAMPTZ, bounds, ty, out, |bound, ty, out| {
                    binary::put_temporal_bound(*bound, ty, out)
                })
            }
            Self::Native(cell) => binary::put_native(cell, ty, out),
            Self::Json(text) => binary::put_json(text, ty, out),
            Self::JsonArray(texts) => {
                binary::put_array(&Type::JSONB, texts, ty, out, |text, ty, out| {
                    binary::put_json(text.as_deref(), ty, out)
                })
            }
        };
        encoded.map_err(|cause| RefusedBind(cause).into())
    }

    fn accepts(_: &Type) -> bool {
        true
    }

    fn encode_format(&self, ty: &Type) -> Format {
        match self {
            Self::Scalar(Value::String(_)) if spelled(ty) => Format::Text,
            _ => Format::Binary,
        }
    }

    to_sql_checked!();
}

/// The encoder's refusal of a bind, which reads as its cause does. A statement
/// is sent only once its every bind is encoded, so one this refuses never
/// reached the server.
#[derive(Debug)]
struct RefusedBind(Box<dyn Error + Sync + Send>);

impl fmt::Display for RefusedBind {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(formatter)
    }
}

impl Error for RefusedBind {}

/// Whether `error` is the encoder's refusal of a statement's bind.
pub(crate) fn refuses_bind(error: &tokio_postgres::Error) -> bool {
    error.source().is_some_and(<dyn Error>::is::<RefusedBind>)
}

/// Whether a text value bound to a parameter of `ty` is a constant the
/// statement spells in the type's text input form, such as the empty
/// document an absent collection reads as or the empty path a scalar
/// element's text is read at, rather than a value of a text type.
fn spelled(ty: &Type) -> bool {
    *ty == Type::JSONB || matches!(ty.kind(), Kind::Array(_))
}

fn scalar(
    value: &Value,
    ty: &Type,
    out: &mut BytesMut,
) -> Result<IsNull, Box<dyn Error + Sync + Send>> {
    match value {
        Value::Null => Ok(IsNull::Yes),
        Value::Boolean(value) => value.to_sql_checked(ty, out),
        Value::Int32(value) => value.to_sql_checked(ty, out),
        Value::Int64(value) => value.to_sql_checked(ty, out),
        Value::Float32(value) => value.to_sql_checked(ty, out),
        Value::Float64(value) => value.to_sql_checked(ty, out),
        Value::Numeric(value) => binary::put_numeric(value, ty, out),
        Value::String(value) if spelled(ty) => {
            out.extend_from_slice(value.as_bytes());
            Ok(IsNull::No)
        }
        Value::String(value) => value.to_sql_checked(ty, out),
        Value::Bytes(value) => value.to_sql_checked(ty, out),
        Value::Date(value) => binary::put_date(*value, ty, out),
        Value::Time(value) => binary::put_time(*value, ty, out),
        Value::Timestamp(value) => binary::put_timestamp(*value, ty, out),
        Value::Uuid(value) => binary::put_uuid(*value, ty, out),
    }
}

/// The server type an array parameter's elements of `element` take, which
/// is the type its cast names.
fn server_type(element: NeutralType) -> Type {
    match element {
        NeutralType::Boolean => Type::BOOL,
        NeutralType::Int32 => Type::INT4,
        NeutralType::Int64 => Type::INT8,
        NeutralType::Float32 => Type::FLOAT4,
        NeutralType::Float64 => Type::FLOAT8,
        NeutralType::Numeric(_) => Type::NUMERIC,
        NeutralType::String => Type::TEXT,
        NeutralType::Bytes => Type::BYTEA,
        NeutralType::Date => Type::DATE,
        NeutralType::Time => Type::TIME,
        NeutralType::Timestamp => Type::TIMESTAMPTZ,
        NeutralType::Uuid => Type::UUID,
    }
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
    fn width(&self) -> usize {
        self.0.len()
    }

    fn value(&self, column: usize, neutral_type: NeutralType) -> Result<Value, CellError> {
        let decoded = match neutral_type {
            NeutralType::Boolean => self.cell(column, Value::Boolean),
            NeutralType::Int32 => self.cell(column, Value::Int32),
            NeutralType::Int64 => self.cell(column, Value::Int64),
            NeutralType::Float32 => self.cell(column, Value::Float32),
            NeutralType::Float64 => self.cell(column, Value::Float64),
            NeutralType::Numeric(_) => self.cell(column, |Cell(value)| Value::Numeric(value)),
            NeutralType::String => self.cell(column, Value::String),
            NeutralType::Bytes => self.cell(column, Value::Bytes),
            NeutralType::Date => self.cell(column, |Cell(value)| Value::Date(value)),
            NeutralType::Time => self.cell(column, |Cell(value)| Value::Time(value)),
            NeutralType::Timestamp => self.cell(column, |Cell(value)| Value::Timestamp(value)),
            NeutralType::Uuid => self.cell(column, |Cell(value)| Value::Uuid(value)),
        };
        decoded.map_err(|error| CellError::new(column, neutral_type, error.to_string()))
    }

    fn temporal_bound(&self, column: usize) -> Result<Option<TemporalBound>, CellError> {
        self.0
            .try_get::<_, Option<Cell<TemporalBound>>>(column)
            .map(|cell| cell.map(|Cell(bound)| bound))
            .map_err(|error| CellError::new(column, NeutralType::Timestamp, error.to_string()))
    }

    fn json(&self, column: usize) -> Result<Option<&str>, CellError> {
        self.0
            .try_get::<_, Option<binary::Json<'_>>>(column)
            .map(|cell| cell.and_then(|binary::Json(text)| text))
            .map_err(|error| CellError::new(column, NeutralType::String, error.to_string()))
    }

    fn native(&self, column: usize) -> Option<NativeCell> {
        let type_id = self.0.columns().get(column)?.type_().oid();
        let encoded = self.0.try_get::<_, Option<Encoded<'_>>>(column).ok()??;
        Some(NativeCell::new(type_id, encoded.0))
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
