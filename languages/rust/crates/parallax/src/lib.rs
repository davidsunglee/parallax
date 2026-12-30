//! The snapshot lifecycle extension: the API an application depends on. An
//! application names its database adapter crate beside this one.

mod checked;
mod database;
mod edited;
mod entity;
mod family;
mod field_type;
mod framework_owned;
mod key_generation;
mod publication;
#[cfg(feature = "serde")]
mod query_document;
mod read;
mod snapshot;
mod stream;
mod typed_model;
mod value_object;
mod write;

pub use checked::{CheckedIter, CheckedSnapshot, CheckedSnapshotPage};
pub use database::{
    Connect, Database, DatabaseModel, ReadOnlyTransactionContext, ReadOnlyTransactionOptions,
    ScopedDatabase, TransactionContext,
};
pub use edited::{EditSource, Edited};
pub use entity::{
    BoundScope, ElementScope, Entity, Field, IgnoringCase, IncludePath, IntoSortKeys, NestedField,
    RelationshipScope, SortKey, ToMany, ToOne, TopLevelField,
};
pub use family::{AbstractEntity, ConcreteEntity, IsA, StatedTargets};
pub use field_type::FieldType;
pub use parallax_core::{
    AccessMode, ActivityFailure, AttemptFailure, AttemptPhase, Bind, BoxError, CleanupCode,
    CleanupIssue, CleanupOccasion, CleanupPhase, ConnectionAcquisitionFailure,
    ConnectionAcquisitionFinished, ConnectionAcquisitionOutcome, ConnectionAcquisitionReason,
    ConnectionAcquisitionStarted, ConnectionReleaseDisposition, ConnectionReleaseFinished,
    ConnectionReleaseOutcome, ConnectionReleaseStarted, DatabaseCallFinished, DatabaseCallKind,
    DatabaseCallOutcome, DatabaseCallStarted, DatabaseErrorKind, DatabaseFailureDiagnostic,
    ExecutionEvent, ExecutionId, FailureDiagnostic, FallbackReason, FlushFinished, FlushOutcome,
    FlushStarted, FlushTrigger, LifecycleHandler, LifecycleHandlerError, LifecycleProvider,
    NativeCell, PoolMetrics, PoolMetricsSource, PoolObservation, PoolPurpose, PoolSample,
    ReadFinished, ReadOutcome, ReadPurpose, ReadStarted, ResourceReport, RootExecution,
    RootExecutionKind, Route, RouteReadiness, RouteSelection, Statement, StreamFinished,
    StreamOutcome, StreamPageFinished, StreamPageOutcome, StreamPageStarted, StreamStarted,
    TransactionAttemptFinished, TransactionAttemptOutcome, TransactionAttemptStarted,
    TransactionInvocationFinished, TransactionInvocationOutcome, TransactionInvocationStarted,
};
pub use parallax_core::{
    AdaptiveBackoff, AllocatorSettingsChanged, AsOfAxisMetadata, AttributeMetadata,
    BindingDocument, BindingIssue, BindingPhase, BindingRefusal, BreakingChange, Clock, Column,
    ColumnPosition, ColumnTier, ColumnType, Concurrency, ConversionError, DatabaseBinding,
    DatabaseError, Date, DomainModel, EntityIdentity, EntityMapping, EntityMetadata, EntityRow,
    Error, ErrorKind, FieldPlacement, FieldPosition, IndexMetadata, InheritanceMetadata,
    InheritanceStrategy, InvalidRoot, IsolationLevel, JoinMetadata, KeySequence, ModelEdition,
    ModelElement, ModelIssue, ModelIssues, Multiplicity, NestedValueObjectMetadata, NeutralType,
    NullPlacement, Numeric, NumericParameters, ObjectKey, PersistenceMode, PrimaryKeyGeneration,
    PublicationConflict, ReadPolicy, RelationshipCardinality, RelationshipKind,
    RelationshipMetadata, RelationshipOrderMetadata, ResolvedSequence, ResolvedTable, RetryPolicy,
    SequenceRelocated, SortDirection, StorageLayout, StoredDataIssue, Table, TableRelocated,
    TemporalBound, TemporalConflict, TemporalCoordinate, TemporalDimension, TemporalInterval,
    TemporalIntervals, TemporalPin, Temporality, Time, Timestamp, TransactionError,
    TransactionOptions, Uuid, Value, ValueObjectAttributeMetadata, ValueObjectMetadata, Version,
    WriteEffect,
};
pub use parallax_core::{CredentialSource, DriverManaged, Password};
pub use parallax_core::{
    DocumentShape, DocumentValue, FieldForm, FieldShape, FieldValue, Literal, LiteralNumber,
    LiteralRefusal, RejectedValue, ScalarInput, StoredValuePathStep, WireFieldInput, WireInputs,
    WireValueObjectInput,
};
pub use parallax_macros::{Entity, ValueObject};
pub use publication::{ModelSelection, ServingModel, prepare_model};
pub use read::{
    AsOf, Find, FindChecked, FindOne, FindOptional, History, IncludePathFrom, Latest,
    NeedsValidTime, PageCheckedRequest, PageRequest, Predicate, Query, Readable, TemporalSelection,
    TypedQuery, ValidTimeSelected, WireQuery,
};
pub use snapshot::{
    Node, NodeIter, NodeList, Representation, Snapshot, SnapshotPage, Unloaded, Wire, WireField,
    WireObject, WireValueObject, WireValueObjects,
};
pub use stream::{CheckedSnapshotStream, SnapshotStream};
pub use typed_model::{
    BuildError, HasEntities, NoEntities, RegistrationIssue, TypedModel, TypedModelBuilder,
};
pub use value_object::ValueObject;
pub use write::{
    Amend, Assignable, Assignment, Delete, Edit, Insert, InsertPayload, Inserted, IntoWriteLicense,
    NeedsValidFrom, NextKey, Replace, Replacement, StatedTarget, Terminate, ValidFromStated,
    WireDraft, WireKey, WireObjectInput,
};

/// A request in flight: what awaiting a read, a write or a connect runs.
type Pending<'a, T> = std::pin::Pin<
    Box<dyn std::future::Future<Output = Result<T, parallax_core::Error>> + Send + 'a>,
>;

/// What a call site needs, less every name another crate a Parallax
/// application uses also exports.
pub mod prelude {
    pub use crate::{Entity, Readable, StatedTargets, TypedModel, ValueObject};
}

#[doc(hidden)]
pub mod __private {
    pub use crate::entity::{
        Accessed, Collection, Elsewhere, NestedTokens, Peer, PositionPath, RelationshipToken,
        Subtype, TokenPath, Tokens, Traversal, Unnested, Within, abstract_subtype,
        concrete_subtype, defining, document_storage, is_a, is_a_where, peer_key, reverse,
        table_per_concrete_subtype, table_per_hierarchy,
    };
    pub use crate::family::{HasVariant, VariantEntry, VariantListed, VariantOf};
    pub use crate::field_type::{
        CarriedScalar, Codec, Comparable, Declared, DeclaredField, FieldKind, KeyFieldType,
        LengthBounded, Nullable, NumericFieldType, Occurrence, Scalar, ScalarAttribute,
        ScalarFieldType, SequenceKeyFieldType, Textual, ValueObjectField, VersionWidth, attribute,
        attribute_count, declared, field, key, key_sequence, max_length, numeric, read_only,
        scalar, value_object, value_object_field, version, with_fields,
    };
    pub use crate::framework_owned::{
        Bitemporal, BitemporalIntervals, ExplicitVersion, FrameworkOwned, Nontemporal, Temporal,
        TransactionTimeIntervals, UnversionedNontemporal, Versioned,
    };
    pub use crate::key_generation::{
        ApplicationAssigned, KeyGeneration, SequenceAllocated, Sequenced,
    };
    pub use crate::publication::authored_query;
    pub use crate::read::{FieldReader, FieldWriter};
    pub use crate::typed_model::StructType;
    pub use crate::value_object::{DocumentReader, DocumentWriter};
    pub use crate::write::{NontemporalRepresentation, TemporalRepresentation};
    pub use parallax_core::{
        AttributeDeclaration, EntityDeclaration, IndexDeclaration, OrderDeclaration,
        ValueObjectDeclaration,
    };
}
