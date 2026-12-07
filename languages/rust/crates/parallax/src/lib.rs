//! The snapshot lifecycle extension: the API an application depends on. An
//! application names its database adapter crate beside this one.

mod entity;
mod field_type;
mod typed_model;

pub use entity::{Entity, Field};
pub use field_type::FieldType;
pub use parallax_core::{
    AttributeMetadata, DomainModel, EntityIdentity, EntityMetadata, IndexMetadata, ModelIssue,
    ModelIssues, ModelLocation, NeutralType, Numeric, PersistenceMode,
};
pub use parallax_macros::Entity;
pub use typed_model::{Composed, Empty, TypedModel, TypedModelBuilder};

/// What a call site needs, less every name another crate a Parallax
/// application uses also exports.
pub mod prelude {
    pub use crate::{Entity, TypedModel};
}

#[doc(hidden)]
pub mod __private {
    pub use crate::field_type::{LengthBounded, max_length};
    pub use parallax_core::{AttributeDeclaration, EntityDeclaration, IndexDeclaration};
}
