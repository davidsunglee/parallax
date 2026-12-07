use std::error::Error;
use std::fmt;

use parallax_core::ModelIssues;
use parallax_yaml_json::SyntaxError;

use crate::violation::Violations;

/// Why a descriptor could not be loaded: an ingestion phase refused it, or
/// Model Formation refused the declarations every phase accepted.
#[derive(Debug)]
pub enum LoadError {
    Descriptor(DescriptorError),
    Model(ModelIssues),
}

impl fmt::Display for LoadError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Descriptor(error) => error.fmt(formatter),
            Self::Model(issues) => issues.fmt(formatter),
        }
    }
}

impl Error for LoadError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Descriptor(error) => error.source(),
            Self::Model(issues) => issues.source(),
        }
    }
}

impl From<DescriptorError> for LoadError {
    fn from(error: DescriptorError) -> Self {
        Self::Descriptor(error)
    }
}

/// The first ingestion phase that refused a descriptor.
#[derive(Debug)]
pub enum DescriptorError {
    Syntax(SyntaxError),
    Schema(Violations),
    Value(Violations),
}

impl DescriptorError {
    #[must_use]
    pub fn code(&self) -> &'static str {
        match self {
            Self::Syntax(_) => "descriptor-invalid-syntax",
            Self::Schema(_) => "descriptor-schema-invalid",
            Self::Value(_) => "descriptor-value-invalid",
        }
    }
}

impl fmt::Display for DescriptorError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Syntax(error) => write!(formatter, "{}: {error}", self.code()),
            Self::Schema(violations) | Self::Value(violations) => {
                write!(formatter, "{}:", self.code())?;
                violations
                    .iter()
                    .try_for_each(|violation| write!(formatter, "\n  {violation}"))
            }
        }
    }
}

impl Error for DescriptorError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Syntax(error) => Some(error),
            Self::Schema(_) | Self::Value(_) => None,
        }
    }
}

#[cfg(test)]
mod tests;
