//! The snapshot lifecycle extension: the API an application depends on. An
//! application names its database adapter crate beside this one.

mod entity;
mod field_type;
mod typed_model;
mod value_object;

pub use entity::{Entity, Field, Related};
pub use field_type::FieldType;
pub use parallax_core::{
    AsOfAxisMetadata, AttributeMetadata, Cardinality, DomainModel, EntityIdentity, EntityMetadata,
    IndexMetadata, InheritanceMetadata, InheritanceStrategy, JoinMetadata, KeySequence, ModelIssue,
    ModelIssues, ModelLocation, Multiplicity, NestedValueObjectMetadata, NeutralType,
    NullPlacement, Numeric, PersistenceMode, PrimaryKeyGeneration, RelationshipKind,
    RelationshipMetadata, RelationshipOrderMetadata, SortDirection, StorageLayout,
    TemporalDimension, Temporality, ValueObjectAttributeMetadata, ValueObjectMetadata,
};
pub use parallax_macros::{Entity, ValueObject};
pub use typed_model::{Composed, Empty, TypedModel, TypedModelBuilder};
pub use value_object::ValueObject;

/// What a call site needs, less every name another crate a Parallax
/// application uses also exports.
pub mod prelude {
    pub use crate::{Entity, TypedModel, ValueObject};
}

#[doc(hidden)]
pub mod __private {
    pub use crate::entity::{
        Subtype, abstract_subtype, concrete_subtype, defining, document_layout, reverse,
        table_per_concrete_subtype, table_per_hierarchy,
    };
    pub use crate::field_type::{
        Declared, DeclaredMember, KeyFieldType, LengthBounded, Member, NumericFieldType,
        Occurrence, Scalar, ScalarAttribute, ScalarFieldType, SequenceKeyFieldType,
        ValueObjectMember, VersionWidth, attribute, declared, key, key_sequence, max_length,
        member, numeric, read_only, scalar, value_object, value_object_member, version,
        with_members,
    };
    pub use parallax_core::{
        AttributeDeclaration, EntityDeclaration, IndexDeclaration, OrderDeclaration,
        ValueObjectDeclaration,
    };
}
