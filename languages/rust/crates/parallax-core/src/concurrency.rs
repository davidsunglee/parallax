//! Concurrency's Rule Set: a position Transaction Time already versions
//! declares no explicit version.

use crate::model::{
    AttributeMetadata, CandidateDomainModel, Issue, ModelLocation, TemporalDimension, issue_codes,
};

issue_codes! {
    pub(crate) enum ConcurrencyCode {
        TemporalExplicitVersion => "concurrency-temporal-explicit-version",
    }
}

/// An issue for each explicit version an entity's own declaration states
/// beside its Transaction-Time axis.
pub(crate) fn validate(candidate: &CandidateDomainModel) -> Vec<Issue<ConcurrencyCode>> {
    candidate
        .entities()
        .flat_map(|entity| {
            let transaction_time = entity
                .declared_as_of_axes()
                .find(|axis| axis.dimension() == TemporalDimension::TransactionTime)
                .map(|axis| ModelLocation::AsOfAxis(entity.identity().clone(), axis.dimension()));
            transaction_time
                .into_iter()
                .flat_map(|axis| {
                    entity
                        .declared_attributes()
                        .filter(AttributeMetadata::optimistic_locking)
                        .map(move |version| {
                            Issue::new(
                                ConcurrencyCode::TemporalExplicitVersion,
                                version.location(),
                                vec![axis.clone()],
                                "a Transaction-Time entity is versioned by its milestone start"
                                    .to_owned(),
                            )
                        })
                })
                .collect::<Vec<_>>()
        })
        .collect()
}
