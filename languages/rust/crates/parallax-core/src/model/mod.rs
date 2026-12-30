//! The model: what a frontend declares, the one resolved model formation
//! builds from it, the cursors that read it, and the issues that refuse it.

mod declaration;
mod domain_model;
mod family;
mod identity;
mod issue;
mod metadata;
mod relationship;
mod resolve;
mod shape;
mod temporal;
mod value_object;

pub use declaration::{
    AttributeDeclaration, EntityDeclaration, IndexDeclaration, KeySequence, Multiplicity,
    PersistenceMode, PrimaryKeyGeneration, StorageLayout,
};
pub use domain_model::DomainModel;
pub use domain_model::EntityId;
pub(crate) use domain_model::{
    AttributeId, CandidateDomainModel, RelationshipId, ShapeId, ValueObjectId,
};
pub use family::{EntityReference, Inheritance, InheritanceStrategy, MisplacedFamilyFact};
pub use identity::EntityIdentity;
pub(crate) use identity::Name;
pub(crate) use issue::{Issue, IssueCode, issue_codes};
pub use issue::{ModelElement, ModelIssue};
pub(crate) use metadata::{Accepted, Candidate, CandidateEntity, EntityLookup, Occurrence};
pub use metadata::{
    AsOfAxisMetadata, AttributeMetadata, EntityMetadata, FieldMetadata, FieldPosition,
    IndexMetadata, InheritanceMetadata, JoinMetadata, NestedValueObjectMetadata, RelationshipKind,
    RelationshipMetadata, RelationshipOrderMetadata, SequencedKey, ValueObjectAttributeMetadata,
    ValueObjectMetadata,
};
pub use relationship::{
    NullPlacement, OrderDeclaration, RelationshipCardinality, RelationshipDeclaration,
    SortDirection,
};
#[cfg(test)]
pub(crate) use resolve::ResolutionCode;
pub(crate) use resolve::resolve;
pub(crate) use shape::Shapes;
pub use shape::{DocumentShape, FieldForm, FieldShape};
pub use temporal::{TemporalDimension, Temporality};
pub use value_object::{
    NestedValueObjectOccurrence, ValueObjectAttributeDeclaration, ValueObjectDeclaration,
    ValueObjectOccurrence, ValueObjectSource,
};
