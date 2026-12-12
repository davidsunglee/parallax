//! The fixed composition of Model Formation's contributors.

use crate::facets::Facets;
use crate::formation::{self, Contribution, ModelIssues};
use crate::inheritance::Families;
use crate::model::{self, CandidateDomainModel, DomainModel, EntityDeclaration};
use crate::relationship::Endpoints;
use crate::{concurrency, inheritance, pk_gen, relationship, storage_layout, value_object};

/// What a Rule Set may read: the candidate and the analyses computed once
/// over it.
struct Analyses<'m> {
    candidate: &'m CandidateDomainModel,
    families: Families<'m>,
    endpoints: Endpoints<'m>,
}

type RuleSet = for<'a, 'm> fn(&'a Analyses<'m>) -> Contribution;

/// Each Rule Set beside the module that owns it, in core's invocation order.
const RULE_SETS: [(&str, RuleSet); 6] = [
    ("m-pk-gen", |analyses| {
        pk_gen::validate(analyses.candidate).into()
    }),
    ("m-inheritance", |analyses| {
        inheritance::validate(analyses.candidate, &analyses.families).into()
    }),
    ("m-storage-layout", |analyses| {
        storage_layout::validate(analyses.candidate, &analyses.families, &analyses.endpoints).into()
    }),
    ("m-value-object", |analyses| {
        value_object::validate(analyses.candidate).into()
    }),
    ("m-relationship", |analyses| {
        relationship::validate(analyses.candidate, &analyses.endpoints).into()
    }),
    ("m-concurrency", |analyses| {
        concurrency::validate(analyses.candidate).into()
    }),
];

/// Forms the model the declarations describe: foundational resolution, then
/// the Rule Sets in core's invocation order, then acceptance with the facets
/// compiled from the analyses the Rule Sets read.
///
/// # Errors
///
/// [`ModelIssues`] holds every issue that refuses the model.
#[doc(hidden)]
pub fn form_model(declarations: Vec<EntityDeclaration>) -> Result<DomainModel, ModelIssues> {
    let candidate = model::resolve(declarations).map_err(formation::rejection)?;
    let analyses = Analyses {
        candidate: &candidate,
        families: inheritance::families(&candidate),
        endpoints: relationship::endpoints(&candidate),
    };
    formation::verdict(RULE_SETS.map(|(_, rule_set)| rule_set(&analyses)))?;
    let facets = Facets {
        layout: storage_layout::compile(&candidate, &analyses.families, &analyses.endpoints),
        concurrency: concurrency::compile(&candidate),
        relationship: relationship::compile(&candidate),
        inheritance: inheritance::compile(&candidate, &analyses.families),
    };
    drop(analyses);
    Ok(candidate.accept(facets))
}

#[cfg(test)]
mod tests;
