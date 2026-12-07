use std::error::Error;
use std::fmt;

use parallax_core::ModelIssues;
use parallax_yaml_json::SyntaxError;

use crate::violation::Violations;

/// Why a descriptor was refused: the first ingestion phase that failed, or
/// Model Formation's verdict on a descriptor every phase accepted.
#[derive(Debug)]
pub enum DescriptorError {
    Syntax(SyntaxError),
    Schema(Violations),
    Value(Violations),
    Model(ModelIssues),
}

impl DescriptorError {
    /// The failure's stable code. A model refusal carries core's
    /// `metamodel-validation-error`, and each of its issues its own code.
    #[must_use]
    pub fn code(&self) -> &'static str {
        match self {
            Self::Syntax(_) => "descriptor-invalid-syntax",
            Self::Schema(_) => "descriptor-schema-invalid",
            Self::Value(_) => "descriptor-value-invalid",
            Self::Model(_) => "metamodel-validation-error",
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
            Self::Model(issues) => issues.fmt(formatter),
        }
    }
}

impl Error for DescriptorError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Syntax(error) => Some(error),
            Self::Model(issues) => Some(issues),
            Self::Schema(_) | Self::Value(_) => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::violation::{PathSegment, Violation};

    #[test]
    fn a_value_refusal_lists_one_violation_per_line() {
        let violation = |index| {
            Violation::new(
                vec![
                    PathSegment::Name("entity".to_owned()),
                    PathSegment::Name("attributes".to_owned()),
                    PathSegment::Index(index),
                    PathSegment::Name("type".to_owned()),
                ],
                "type-spelling-invalid",
                "numeric(0,0) has no precision".to_owned(),
            )
        };
        let error = DescriptorError::Value(Violations::from_nonempty(violation(2), [violation(1)]));
        assert_eq!(error.code(), "descriptor-value-invalid");
        assert!(error.source().is_none());
        assert_eq!(
            error.to_string(),
            "descriptor-value-invalid:\n  $.entity.attributes[1].type type-spelling-invalid: numeric(0,0) has no precision\n  $.entity.attributes[2].type type-spelling-invalid: numeric(0,0) has no precision"
        );
    }

    #[test]
    fn a_model_refusal_carries_the_issues_as_its_source() {
        let text = "entities:\n  - name: Order\n    table: orders\n    attributes:\n      - {name: id, type: int64, primaryKey: true}\n  - name: Order\n    table: orders_again\n    attributes:\n      - {name: id, type: int64, primaryKey: true}\n";
        let error = crate::from_yaml(text).unwrap_err();
        assert!(matches!(&error, DescriptorError::Model(_)), "{error}");
        assert_eq!(error.code(), "metamodel-validation-error");
        assert!(error.to_string().starts_with("model refused, "), "{error}");
        assert_eq!(error.source().unwrap().to_string(), error.to_string());
    }
}
