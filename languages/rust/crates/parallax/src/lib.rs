//! The snapshot lifecycle extension: the API an application depends on. An
//! application names its database adapter crate beside this one.

mod entity;
mod field_type;
mod typed_model;

pub use entity::{Entity, Field, Related};
pub use field_type::FieldType;
pub use parallax_core::{
    AsOfAxisMetadata, AttributeMetadata, Cardinality, DomainModel, EntityIdentity, EntityMetadata,
    IndexMetadata, InheritanceMetadata, InheritanceStrategy, JoinMetadata, KeySequence, ModelIssue,
    ModelIssues, ModelLocation, Multiplicity, NeutralType, NullPlacement, Numeric, PersistenceMode,
    PrimaryKeyGeneration, RelationshipKind, RelationshipMetadata, RelationshipOrderMetadata,
    SortDirection, StorageLayout, TemporalDimension, Temporality,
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
    pub use crate::entity::{
        RelationshipTarget, abstract_subtype, concrete_subtype, defining, document_layout, reverse,
        table_per_concrete_subtype, table_per_hierarchy,
    };
    pub use crate::field_type::{
        KeyFieldType, LengthBounded, NumericFieldType, Scalar, ScalarAttribute,
        SequenceKeyFieldType, VersionWidth, attribute, key, key_sequence, max_length, numeric,
        scalar, version,
    };
    pub use parallax_core::{
        AttributeDeclaration, EntityDeclaration, IndexDeclaration, OrderDeclaration,
    };
}
