//! The common runtime: the lifecycle-neutral engine that the lifecycle extension
//! and every database adapter build on. It names no database driver.

mod concurrency;
mod formation;
mod formation_profile;
mod inheritance;
mod model;
mod neutral_type;
mod pk_gen;

pub use formation::ModelIssues;
pub use formation_profile::form_model;
pub use model::{
    AsOfAxisMetadata, AttributeDeclaration, AttributeMetadata, DomainModel, EntityDeclaration,
    EntityIdentity, EntityMetadata, EntityReference, IndexDeclaration, IndexMetadata, Inheritance,
    InheritanceMetadata, InheritanceStrategy, KeySequence, MisplacedFamilyFact, ModelIssue,
    ModelLocation, Multiplicity, PersistenceMode, PrimaryKeyGeneration, TemporalDimension,
    Temporality, default_column,
};
pub use neutral_type::{NeutralType, Numeric};
