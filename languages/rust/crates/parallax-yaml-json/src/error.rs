use std::error::Error;
use std::fmt;

/// The text format a document was read from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Format {
    Json,
    Yaml,
}

impl fmt::Display for Format {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::Json => "json",
            Self::Yaml => "yaml",
        })
    }
}

/// Text that is not a well-formed document in its format.
///
/// [`Error::source`] is the parser's own failure where the parser reported
/// one; a rule this crate adds, such as the refusal of a repeated key, has
/// no parser cause.
#[derive(Debug)]
pub struct SyntaxError {
    format: Format,
    line: Option<u32>,
    column: Option<u32>,
    message: String,
    cause: Option<Box<dyn Error + Send + Sync>>,
}

/// A one-based source position.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Position {
    pub(crate) line: usize,
    pub(crate) column: usize,
}

impl SyntaxError {
    pub(crate) fn new(
        format: Format,
        position: Option<Position>,
        message: String,
        cause: Option<Box<dyn Error + Send + Sync>>,
    ) -> Self {
        Self {
            format,
            line: position.and_then(|position| u32::try_from(position.line).ok()),
            column: position.and_then(|position| u32::try_from(position.column).ok()),
            message,
            cause,
        }
    }

    #[must_use]
    pub fn format(&self) -> Format {
        self.format
    }

    /// The one-based line the parser stopped at.
    #[must_use]
    pub fn line(&self) -> Option<u32> {
        self.line
    }

    /// The one-based column, counted in characters, the parser stopped at.
    #[must_use]
    pub fn column(&self) -> Option<u32> {
        self.column
    }

    #[must_use]
    pub fn message(&self) -> &str {
        &self.message
    }
}

impl fmt::Display for SyntaxError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match (self.line, self.column) {
            (Some(line), Some(column)) => write!(
                formatter,
                "{} syntax error at line {line}, column {column}: {}",
                self.format, self.message
            ),
            _ => write!(formatter, "{} syntax error: {}", self.format, self.message),
        }
    }
}

impl Error for SyntaxError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        self.cause
            .as_deref()
            .map(|cause| cause as &(dyn Error + 'static))
    }
}

#[cfg(test)]
mod tests;
