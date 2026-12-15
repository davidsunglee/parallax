//! Concurrency: the Rule Set that refuses an explicit version a position
//! Transaction Time already versions, each entity's version source, and the
//! strategy it takes under a transaction's preference.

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
    /// The Transaction-Time start member its family root's axis derives:
    /// each milestone's own start versions it.
    TransactionTime(MemberPosition),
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
                let explicit = entity
                    .attributes()
                    .position(|attribute| attribute.optimistic_locking())
                    .map(|position| VersionSource::Explicit(MemberPosition::new(position)));
                let transaction_time = || {
                    let axis = entity.as_of_axis(TemporalDimension::TransactionTime)?;
                    let start = entity.member_named(axis.start().name())?;
                    Some(VersionSource::TransactionTime(start))
                };
                explicit
                    .or_else(transaction_time)
                    .unwrap_or(VersionSource::Unversioned)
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
            VersionSource::Unversioned | VersionSource::TransactionTime(_) => None,
        }
    }
}

/// A Concurrency Strategy: the preference a writable transaction states,
/// and the strategy each entity takes under it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Concurrency {
    /// A write of an existing row gates on the version a read observed.
    Optimistic,
    /// A writable attempt's read takes a shared row lock, and its writes
    /// carry no gate.
    Locking,
}

impl EntityMetadata<'_, Accepted> {
    /// The entity's Effective Concurrency Strategy under `preference`: the
    /// preference where its version source supplies a version, and the
    /// locking fallback where it does not.
    pub(crate) fn effective_strategy(&self, preference: Concurrency) -> Concurrency {
        match self.version_source() {
            VersionSource::Explicit(_) | VersionSource::TransactionTime(_) => preference,
            VersionSource::Unversioned => Concurrency::Locking,
        }
    }

    /// Whether a write of an existing row gates on the version it starts
    /// from under `preference`.
    pub(crate) fn gates(&self, preference: Concurrency) -> bool {
        self.effective_strategy(preference) == Concurrency::Optimistic
    }

    /// Whether a read takes a shared row lock on the rows it selects: only a
    /// writable attempt's read carries a preference, and it locks where the
    /// entity's strategy under that preference is Locking.
    pub(crate) fn locks_reads(&self, preference: Option<Concurrency>) -> bool {
        preference
            .is_some_and(|preference| self.effective_strategy(preference) == Concurrency::Locking)
    }
}
