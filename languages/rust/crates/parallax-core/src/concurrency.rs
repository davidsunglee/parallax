//! Concurrency: the Rule Set that refuses an explicit version a position
//! Transaction Time already versions, each entity's version source, and the
//! strategy and read lock derived from it.

use crate::model::{
    Accepted, AttributeMetadata, CandidateDomainModel, EntityMetadata, Issue, MemberPosition,
    ModelLocation, TemporalDimension, issue_codes,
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

/// How an entity's rows are versioned.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum VersionSource {
    Unversioned,
    /// The explicit version member.
    Explicit(MemberPosition),
}

/// Every entity's version source, by entity.
#[derive(Debug)]
pub(crate) struct ConcurrencyFacet {
    version_sources: Vec<VersionSource>,
}

/// The facet of an accepted candidate.
pub(crate) fn compile(candidate: &CandidateDomainModel) -> ConcurrencyFacet {
    ConcurrencyFacet {
        version_sources: candidate
            .entities()
            .map(|entity| {
                entity
                    .attributes()
                    .position(|attribute| attribute.optimistic_locking())
                    .map_or(VersionSource::Unversioned, |position| {
                        VersionSource::Explicit(MemberPosition::new(position))
                    })
            })
            .collect(),
    }
}

impl EntityMetadata<'_, Accepted> {
    pub(crate) fn version_source(&self) -> VersionSource {
        self.facets().concurrency.version_sources[self.id().index()]
    }

    /// The member that versions the entity's rows explicitly, if it has one.
    #[must_use]
    pub fn version_member(&self) -> Option<MemberPosition> {
        match self.version_source() {
            VersionSource::Explicit(version) => Some(version),
            VersionSource::Unversioned => None,
        }
    }
}

/// An entity's Effective Concurrency Strategy under the built-in optimistic
/// preference.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Strategy {
    /// Observed writes gate on the version member their source observed.
    Optimistic(MemberPosition),
    /// A writable attempt's reads take a shared row lock, and its writes
    /// carry no gate.
    Locking,
}

/// The strategy of `entity`: optimistic where its version source supplies a
/// version, and the locking fallback where it does not.
pub(crate) fn strategy(entity: EntityMetadata<'_, Accepted>) -> Strategy {
    match entity.version_source() {
        VersionSource::Explicit(version) => Strategy::Optimistic(version),
        VersionSource::Unversioned => Strategy::Locking,
    }
}

/// The version member an observed write of `entity` gates on, where its
/// strategy gates.
pub(crate) fn gate(entity: EntityMetadata<'_, Accepted>) -> Option<MemberPosition> {
    match strategy(entity) {
        Strategy::Optimistic(version) => Some(version),
        Strategy::Locking => None,
    }
}

/// The lock a read takes on the rows it selects.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum ReadLock {
    None,
    /// A shared row lock, held until the transaction ends.
    Shared,
}

/// The lock a read of `entity` takes: a locking entity's read in a writable
/// attempt takes a shared lock, and every other read takes none.
pub(crate) fn read_lock(writable_attempt: bool, entity: EntityMetadata<'_, Accepted>) -> ReadLock {
    match (writable_attempt, strategy(entity)) {
        (true, Strategy::Locking) => ReadLock::Shared,
        (false, _) | (_, Strategy::Optimistic(_)) => ReadLock::None,
    }
}
