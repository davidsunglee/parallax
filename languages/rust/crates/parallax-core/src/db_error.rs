//! Database error classification: the one place a native error code is
//! interpreted, mapped to a neutral category that code above the port reacts
//! to.

use std::error::Error;
use std::fmt;

use crate::dialect::{Dialect, NativeErrorCode};

/// Core's closed set of neutral categories, less the reserved
/// `connectionDead` that nothing produces.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Category {
    UniqueViolation,
    ConstraintViolation,
    /// A true deadlock or a serialization failure.
    Deadlock,
    LockWaitTimeout,
}

impl Category {
    /// The category `code` reports under `source`, or `None` for a code no
    /// category answers for.
    #[must_use]
    pub fn of(source: NativeErrorCode, code: &str) -> Option<Self> {
        match source {
            NativeErrorCode::Sqlstate => match code {
                "23505" => Some(Self::UniqueViolation),
                "23514" | "23P01" => Some(Self::ConstraintViolation),
                "40P01" | "40001" => Some(Self::Deadlock),
                "55P03" => Some(Self::LockWaitTimeout),
                _ => None,
            },
        }
    }

    /// The category's name as `m-db-error` spells it.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Self::UniqueViolation => "uniqueViolation",
            Self::ConstraintViolation => "constraintViolation",
            Self::Deadlock => "deadlock",
            Self::LockWaitTimeout => "lockWaitTimeout",
        }
    }
}

/// What a driver reported about a failed statement, forwarded uninterpreted
/// from its structured diagnostics.
#[derive(Debug, Clone, Copy, Default)]
pub struct NativeFailure<'a> {
    pub code: Option<&'a str>,
    pub message: &'a str,
    pub constraint: Option<&'a str>,
    pub schema: Option<&'a str>,
    pub table: Option<&'a str>,
}

/// A violated constraint's table: its schema and its local name.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct PhysicalTable {
    schema: String,
    name: String,
}

impl PhysicalTable {
    #[must_use]
    pub fn schema(&self) -> &str {
        &self.schema
    }

    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }
}

/// A statement failed at the port: its category, if the native code has one,
/// and what the driver's diagnostics identified.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DatabaseError(Box<Detail>);

#[derive(Debug, Clone, PartialEq, Eq)]
struct Detail {
    category: Option<Category>,
    native_code: Option<String>,
    message: String,
    constraint: Option<String>,
    table: Option<PhysicalTable>,
}

impl DatabaseError {
    /// The error `failure` reports under `dialect`. An empty constraint name
    /// is no name, and the table is kept only when both its parts are.
    #[must_use]
    pub fn classify(dialect: &Dialect, failure: NativeFailure<'_>) -> Self {
        let nonempty = |part: Option<&str>| part.filter(|part| !part.is_empty()).map(str::to_owned);
        Self(Box::new(Detail {
            category: failure
                .code
                .and_then(|code| Category::of(dialect.native_error_code(), code)),
            native_code: failure.code.map(str::to_owned),
            message: failure.message.to_owned(),
            constraint: nonempty(failure.constraint),
            table: nonempty(failure.schema)
                .zip(nonempty(failure.table))
                .map(|(schema, name)| PhysicalTable { schema, name }),
        }))
    }

    #[must_use]
    pub fn category(&self) -> Option<Category> {
        self.0.category
    }

    #[must_use]
    pub fn native_code(&self) -> Option<&str> {
        self.0.native_code.as_deref()
    }

    #[must_use]
    pub fn message(&self) -> &str {
        &self.0.message
    }

    /// The name of the constraint the failure violated, whatever the
    /// category.
    #[must_use]
    pub fn constraint(&self) -> Option<&str> {
        self.0.constraint.as_deref()
    }

    #[must_use]
    pub fn constraint_table(&self) -> Option<&PhysicalTable> {
        self.0.table.as_ref()
    }

    /// The violated Physical Index Name: the constraint's name, for a unique
    /// violation only.
    #[must_use]
    pub fn violated_index(&self) -> Option<&str> {
        (self.0.category == Some(Category::UniqueViolation))
            .then_some(self.constraint())
            .flatten()
    }
}

impl fmt::Display for DatabaseError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.0.native_code {
            Some(code) => write!(
                formatter,
                "database statement failed [{code}]: {}",
                self.0.message
            ),
            None => write!(formatter, "database statement failed: {}", self.0.message),
        }
    }
}

impl Error for DatabaseError {}
