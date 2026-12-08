//! The fixed composition of Model Formation's contributors.

use crate::formation::{self, ModelIssues};
use crate::model::{self, DomainModel, EntityDeclaration};
use crate::{concurrency, inheritance, pk_gen, relationship, storage_layout};

/// Forms the model the declarations describe: foundational resolution, then
/// the Rule Sets in core's invocation order, then acceptance.
///
/// # Errors
///
/// [`ModelIssues`] holds every issue that refuses the model.
#[doc(hidden)]
pub fn form_model(declarations: Vec<EntityDeclaration>) -> Result<DomainModel, ModelIssues> {
    let candidate = model::resolve(declarations).map_err(formation::rejection)?;
    let families = inheritance::families(&candidate);
    let endpoints = relationship::endpoints(&candidate);
    formation::verdict([
        pk_gen::validate(&candidate).into(),
        inheritance::validate(&candidate, &families).into(),
        storage_layout::validate(&candidate, &families, &endpoints).into(),
        relationship::validate(&candidate, &endpoints).into(),
        concurrency::validate(&candidate).into(),
    ])?;
    Ok(candidate.accept())
}
