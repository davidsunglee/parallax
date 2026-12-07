//! The model: what a frontend declares, the one resolved model formation
//! builds from it, the cursors that read it, and the issues that refuse it.

mod declaration;
mod domain_model;
mod identity;
mod issue;
mod metadata;
mod resolve;

pub use declaration::{AttributeDeclaration, EntityDeclaration, IndexDeclaration, PersistenceMode};
pub use domain_model::DomainModel;
pub use identity::{EntityIdentity, default_column};
pub(crate) use issue::{Issue, IssueCode};
pub use issue::{ModelIssue, ModelLocation};
pub use metadata::{AttributeMetadata, EntityMetadata, IndexMetadata};
pub(crate) use resolve::resolve;
