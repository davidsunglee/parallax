//! The model: what a frontend declares, the one resolved model formation
//! builds from it, the cursors that read it, and the issues that refuse it.

mod declaration;
mod domain_model;
mod identity;
mod issue;
mod metadata;
mod resolve;
mod temporal;

pub use declaration::{
    AttributeDeclaration, EntityDeclaration, IndexDeclaration, KeySequence, Multiplicity,
    PersistenceMode, PrimaryKeyGeneration,
};
pub(crate) use domain_model::CandidateDomainModel;
pub use domain_model::DomainModel;
pub use identity::{EntityIdentity, default_column};
pub(crate) use issue::{Issue, IssueCode};
pub use issue::{ModelIssue, ModelLocation};
pub use metadata::{Accepted, AsOfAxisMetadata, AttributeMetadata, EntityMetadata, IndexMetadata};
pub(crate) use resolve::resolve;
pub use temporal::{TemporalDimension, Temporality};
