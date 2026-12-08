//! The common runtime: the lifecycle-neutral engine that the lifecycle extension
//! and every database adapter build on. It names no database driver.

mod concurrency;
mod formation;
mod formation_profile;
mod inheritance;
mod model;
mod neutral_type;
mod pk_gen;
mod relationship;
mod storage_layout;
mod value_object;

pub use formation::ModelIssues;
pub use formation_profile::form_model;
pub use model::{
    AsOfAxisMetadata, AttributeDeclaration, AttributeMetadata, Cardinality, DomainModel,
    EntityDeclaration, EntityIdentity, EntityMetadata, EntityReference, IndexDeclaration,
    IndexMetadata, Inheritance, InheritanceMetadata, InheritanceStrategy, JoinMetadata,
    KeySequence, MisplacedFamilyFact, ModelIssue, ModelLocation, Multiplicity,
    NestedValueObjectMetadata, NestedValueObjectOccurrence, NullPlacement, OrderDeclaration,
    PersistenceMode, PrimaryKeyGeneration, RelationshipDeclaration, RelationshipKind,
    RelationshipMetadata, RelationshipOrderMetadata, SortDirection, StorageLayout,
    TemporalDimension, Temporality, ValueObjectAttributeDeclaration, ValueObjectAttributeMetadata,
    ValueObjectDeclaration, ValueObjectMetadata, ValueObjectOccurrence, ValueObjectSource,
    default_column,
};
pub use neutral_type::{NeutralType, Numeric};
