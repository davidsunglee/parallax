//! The common runtime: the lifecycle-neutral engine that the lifecycle extension
//! and every database adapter build on. It names no database driver.

mod concurrency;
mod credentials;
mod db_error;
mod dialect;
mod formation;
mod formation_profile;
mod inheritance;
mod model;
mod neutral_type;
mod pk_gen;
mod port;
mod relationship;
mod storage_layout;
mod value;
mod value_object;

pub use credentials::{CredentialError, CredentialSource, Credentials, DriverManaged, Password};
pub use db_error::{Category, DatabaseError, NativeFailure, PhysicalTable};
pub use dialect::{Dialect, NativeErrorCode};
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
};
pub use neutral_type::{NeutralType, Numeric};
pub use port::{
    AcquisitionError, AcquisitionReason, Bind, CellError, ConfigurationError, DatabaseAdapter,
    DatabasePort, Invalidation, PortConnection, PortError, PortFuture, Release, ResultSet,
    ResultSetRow, StartupError, StartupPhase, Statement,
};
pub use value::Value;
