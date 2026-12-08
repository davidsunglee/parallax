//! The family diagnosis: the one rule that refuses a descriptor expected to
//! be refused, including a family shape the schema itself refuses.

use std::error::Error;
use std::fmt;

use parallax_core::{ModelIssue, ModelIssues, ModelLocation};
use parallax_yaml_json::{Document, Format};

use crate::element::Element;
use crate::entity;
use crate::error::{DescriptorError, LoadError};
use crate::violation::{PathSegment, Violation, Violations};

/// Why a descriptor has no one diagnosed issue.
#[derive(Debug)]
pub enum Undiagnosed {
    /// Formation accepted the model. A diagnosis never yields one.
    Accepted,
    /// An ingestion phase refused the descriptor, a schema violation outside
    /// the admitted family shapes included.
    Descriptor(DescriptorError),
    /// Formation refused the model with more than one issue.
    Several(ModelIssues),
}

/// The one issue that refuses a YAML descriptor. See [`diagnose_json`].
///
/// # Errors
///
/// [`Undiagnosed`] says why no single issue answers.
pub fn diagnose_yaml(text: &str) -> Result<ModelIssue, Undiagnosed> {
    diagnose(text, Format::Yaml)
}

/// The one issue that refuses a JSON descriptor.
///
/// A schema-valid descriptor is ingested and formed as [`from_json`] does it.
/// A schema-invalid one is diagnosed only when its single violation is a
/// family shape the schema refuses for one entity, which core's case format
/// admits: a table-per-hierarchy root without a table, an abstract subtype or
/// a table-per-concrete-subtype root with one, a subtype that declares the
/// strategy, or a table-per-concrete-subtype root that declares a tag. Its
/// declarations are formed as written, and the answer is the one issue
/// formation reports at that entity under a rule the shape admits. Every
/// other outcome is the descriptor's schema error.
///
/// [`from_json`]: crate::from_json
///
/// # Errors
///
/// [`Undiagnosed`] says why no single issue answers.
pub fn diagnose_json(text: &str) -> Result<ModelIssue, Undiagnosed> {
    diagnose(text, Format::Json)
}

/// The one issue that refuses a descriptor already decoded from YAML or JSON,
/// diagnosed as [`diagnose_json`] diagnoses its text.
///
/// # Errors
///
/// [`Undiagnosed`] says why no single issue answers.
pub fn diagnose_document(document: &Document) -> Result<ModelIssue, Undiagnosed> {
    match crate::ingest::formed(document) {
        Ok(_) => Err(Undiagnosed::Accepted),
        Err(LoadError::Model(issues)) => sole(issues),
        Err(LoadError::Descriptor(DescriptorError::Schema(violations))) => {
            family_shape(document, &violations)
                .ok_or(Undiagnosed::Descriptor(DescriptorError::Schema(violations)))
        }
        Err(LoadError::Descriptor(error)) => Err(Undiagnosed::Descriptor(error)),
    }
}

fn diagnose(text: &str, format: Format) -> Result<ModelIssue, Undiagnosed> {
    diagnose_document(
        &crate::ingest::parsed(text, format)
            .map_err(|error| Undiagnosed::Descriptor(DescriptorError::Syntax(error)))?,
    )
}

fn sole(issues: ModelIssues) -> Result<ModelIssue, Undiagnosed> {
    match issues.iter().collect::<Vec<_>>()[..] {
        [issue] => Ok(issue.clone()),
        _ => Err(Undiagnosed::Several(issues)),
    }
}

/// The issue that answers the document's one violation, when it is an
/// admitted family shape and formation reports exactly one issue, at that
/// entity, under a rule the shape admits.
fn family_shape(document: &Document, violations: &Violations) -> Option<ModelIssue> {
    let [violation] = violations.iter().as_slice() else {
        return None;
    };
    let (position, rules) = admitted(violation)?;
    let declarations = entity::read_all(&Element::root(document)).ok()?;
    let location = ModelLocation::Entity(declarations.get(position)?.identity().clone());
    let issue = sole(parallax_core::form_model(declarations).err()?).ok()?;
    (issue.location() == &location && rules.contains(&issue.code())).then_some(issue)
}

/// The position of the entity a violation is about, and the rules that may
/// answer it, when the violation is one an admitted family shape produces.
fn admitted(violation: &Violation) -> Option<(usize, &'static [&'static str])> {
    let path = violation.path();
    let (entity, inheritance) = match path {
        [entity @ .., PathSegment::Name(key)] if key == "inheritance" => (entity, true),
        _ => (path, false),
    };
    let position = match entity {
        [PathSegment::Name(key)] if key == "entity" => 0,
        [PathSegment::Name(key), PathSegment::Index(position)] if key == "entities" => *position,
        _ => return None,
    };
    let rules: &'static [&'static str] = match (inheritance, violation.rule()) {
        (false, "required") => &["inheritance-tph-root-table-required"],
        (false, "not") => &[
            "inheritance-tph-descendant-table-forbidden",
            "inheritance-tpcs-abstract-table-forbidden",
        ],
        (true, "not") => &[
            "inheritance-strategy-redeclared",
            "inheritance-tag-on-concrete-subtype-strategy",
        ],
        _ => return None,
    };
    Some((position, rules))
}

impl fmt::Display for Undiagnosed {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Accepted => formatter.write_str("formation accepted the model"),
            Self::Descriptor(error) => error.fmt(formatter),
            Self::Several(issues) => issues.fmt(formatter),
        }
    }
}

impl Error for Undiagnosed {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Accepted => None,
            Self::Descriptor(error) => Some(error),
            Self::Several(issues) => Some(issues),
        }
    }
}
