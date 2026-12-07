//! The fixed composition of Model Formation's contributors.

use crate::formation::{self, ModelIssues};
use crate::model::{self, DomainModel, EntityDeclaration};

/// Forms the model the declarations describe: foundational resolution, then
/// acceptance.
///
/// # Errors
///
/// [`ModelIssues`] holds every issue that refuses the model.
#[doc(hidden)]
pub fn form_model(declarations: Vec<EntityDeclaration>) -> Result<DomainModel, ModelIssues> {
    let candidate = model::resolve(declarations).map_err(formation::rejection)?;
    Ok(candidate.accept())
}
