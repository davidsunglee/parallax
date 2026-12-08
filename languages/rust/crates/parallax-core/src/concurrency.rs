//! Concurrency's Rule Set: a position declares at most one explicit version,
//! and none when Transaction Time already versions it.

use crate::model::{
    AttributeMetadata, CandidateDomainModel, Issue, IssueCode, ModelLocation, TemporalDimension,
};

#[derive(Debug, Clone, Copy)]
pub(crate) enum ConcurrencyCode {
    MultipleVersionAttributes,
    TemporalExplicitVersion,
}

impl IssueCode for ConcurrencyCode {
    fn code(self) -> &'static str {
        match self {
            Self::MultipleVersionAttributes => "concurrency-multiple-version-attributes",
            Self::TemporalExplicitVersion => "concurrency-temporal-explicit-version",
        }
    }
}

/// Every version-declaration defect of each entity's own declaration.
pub(crate) fn validate(candidate: &CandidateDomainModel) -> Vec<Issue<ConcurrencyCode>> {
    candidate
        .entities()
        .flat_map(|entity| {
            let versions: Vec<AttributeMetadata<'_>> = entity
                .declared_attributes()
                .filter(AttributeMetadata::optimistic_locking)
                .collect();
            let multiple = (versions.len() > 1).then(|| {
                Issue::new(
                    ConcurrencyCode::MultipleVersionAttributes,
                    entity.location(),
                    versions.iter().map(AttributeMetadata::location).collect(),
                    format!(
                        "{} version attributes are declared; at most one is allowed",
                        versions.len()
                    ),
                )
            });
            let transaction_time = entity
                .declared_as_of_axes()
                .find(|axis| axis.dimension() == TemporalDimension::TransactionTime)
                .map(|axis| ModelLocation::AsOfAxis(entity.identity().clone(), axis.dimension()));
            let temporal = transaction_time.into_iter().flat_map(|axis| {
                versions.iter().map(move |version| {
                    Issue::new(
                        ConcurrencyCode::TemporalExplicitVersion,
                        version.location(),
                        vec![axis.clone()],
                        "a Transaction-Time entity is versioned by its milestone start".to_owned(),
                    )
                })
            });
            multiple.into_iter().chain(temporal).collect::<Vec<_>>()
        })
        .collect()
}

#[cfg(test)]
mod tests;
