//! The common runtime: the lifecycle-neutral engine that the lifecycle extension
//! and every database adapter build on. It names no database driver.

mod formation;
mod formation_profile;
mod model;
mod neutral_type;

pub use formation::ModelIssues;
pub use formation_profile::form_model;
pub use model::{
    AttributeDeclaration, AttributeMetadata, DomainModel, EntityDeclaration, EntityIdentity,
    EntityMetadata, IndexDeclaration, IndexMetadata, ModelIssue, ModelLocation, PersistenceMode,
    default_column,
};
pub use neutral_type::{NeutralType, Numeric};
