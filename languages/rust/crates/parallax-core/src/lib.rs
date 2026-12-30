//! The common runtime: the lifecycle-neutral engine that the lifecycle extension
//! and every database adapter build on. It names no database driver.

#![deny(clippy::disallowed_methods)]

mod auto_retry;
mod cache;
mod concurrency;
mod credentials;
mod database_binding;
mod database_call;
mod db_error;
mod dialect;
mod document_codec;
mod edit;
mod error;
mod execution;
mod execution_authority;
mod execution_lifecycle;
mod facets;
mod formation;
mod formation_profile;
mod inheritance;
mod model;
mod navigate;
mod object_key;
mod object_query;
mod pk_gen;
mod planned_step;
mod port;
mod predicate;
mod provenance;
mod read_delivery;
mod read_planning;
mod relationship;
mod row;
mod sql;
mod storage_layout;
mod temporal_read;
mod temporal_write;
mod unit_work;
mod value;
mod value_object;
mod version;
mod wire;
mod write_payload;

pub use auto_retry::{AdaptiveBackoff, RetryPolicy};
pub use cache::LruCache;
pub use concurrency::Concurrency;
pub use database_binding::{
    AllocatorSettingsChanged, BindingDocument, BindingIssue, BindingPhase, BindingRefusal,
    BreakingChange, DatabaseBinding, DatabaseLocation, ResolvedBinding, ResolvedSequence,
    ResolvedTable, SequenceOverride, SequenceRelocated, TableOverride, TableRelocated,
    TemporalConstraintNames, derived_name, resolve,
};
pub use error::{Error, ErrorKind, PublicationConflict, TemporalConflict, WriteEffect};
pub use execution::{
    AdoptedSelection, Clock, ContextSource, DatabaseRuntime, ModelSelection, ScopedDatabaseRuntime,
    ServingModel, StandaloneRead, StreamRead, TransactionAttempt, TransactionError,
    TransactionOptions,
};
pub use execution_authority::{ExecutionActor, ExecutionAuthority};
pub use execution_lifecycle::{
    ActivityFailure, AttemptFailure, AttemptPhase, BoxError, ConnectionAcquisitionFailure,
    ConnectionAcquisitionFinished, ConnectionAcquisitionOutcome, ConnectionAcquisitionStarted,
    ConnectionReleaseFinished, ConnectionReleaseStarted, DatabaseCallFinished, DatabaseCallKind,
    DatabaseCallOutcome, DatabaseCallStarted, DatabaseFailureDiagnostic, ExecutionEvent,
    ExecutionId, FailureDiagnostic, FlushFinished, FlushOutcome, FlushStarted, FlushTrigger,
    LifecycleHandler, LifecycleHandlerError, LifecycleProvider, PoolObservation, ReadFinished,
    ReadOutcome, ReadPurpose, ReadStarted, RootExecution, RootExecutionKind, StreamFinished,
    StreamOutcome, StreamPageFinished, StreamPageOutcome, StreamPageStarted, StreamStarted,
    TransactionAttemptFinished, TransactionAttemptOutcome, TransactionAttemptStarted,
    TransactionInvocationFinished, TransactionInvocationOutcome, TransactionInvocationStarted,
};
pub use inheritance::{SubtypeSelection, WIRE_TYPE_KEY};
pub use object_query::{
    IncludePath, IncludeSegment, ObjectQuery, SortKey, TemporalSelection, TemporalSelections,
};
pub use predicate::{
    Comparison, DocumentPath, FieldPath, Predicate, PredicateNodeKind, Quantifier, StringMatch,
    is_entity_name,
};
pub use provenance::{
    AttemptId, InsertionAuthority, ModelEdition, ObjectOrigin, ReadEvidence, RootId,
};
pub use read_delivery::{
    ClassifiedRoot, FetchedConcreteRows, FetchedGraph, FetchedRow, InvalidRoot, ObjectKey,
    ObjectLocation, RejectedValue, RelatedEntries, RootOutcomes, StoredDataIssue, StreamAfterPage,
    TreePositionEntries,
};
pub use read_planning::{IncludeTree, IncludedRelationship, ReadPlan, entity_named};
pub use storage_layout::{
    AxisColumns, Column, ColumnPosition, ColumnTier, ColumnType, EntityMapping, FieldPlacement,
    Table, TemporalConstraints,
};
pub use temporal_read::{
    TemporalBound, TemporalCoordinate, TemporalInterval, TemporalIntervals, TemporalPin,
};
pub use unit_work::{
    AdmittedInsertion, Assignments, AuthoredPayload, DeferredAssignments, DeferredPayload,
    KeyedChange, StatedKey, StatedRevision, WriteEvidence, WriteIntent, WriteSource, judge_keyed,
};

pub use credentials::{
    CredentialResolutionError, CredentialSource, Credentials, DriverManaged, Password,
};
pub use db_error::{DatabaseError, DatabaseErrorKind, NativeFailure, PhysicalTable};
pub use dialect::{Dialect, NativeErrorCode};
pub use document_codec::{DocumentValue, FieldValue, StoredValuePathStep};
pub use formation::ModelIssues;
pub use formation_profile::form_model;
pub use model::{
    AsOfAxisMetadata, AttributeDeclaration, AttributeMetadata, DocumentShape, DomainModel,
    EntityDeclaration, EntityId, EntityIdentity, EntityMetadata, EntityReference, FieldForm,
    FieldMetadata, FieldPosition, FieldShape, IndexDeclaration, IndexMetadata, Inheritance,
    InheritanceMetadata, InheritanceStrategy, JoinMetadata, KeySequence, MisplacedFamilyFact,
    ModelElement, ModelIssue, Multiplicity, NestedValueObjectMetadata, NestedValueObjectOccurrence,
    NullPlacement, OrderDeclaration, PersistenceMode, PrimaryKeyGeneration,
    RelationshipCardinality, RelationshipDeclaration, RelationshipKind, RelationshipMetadata,
    RelationshipOrderMetadata, SequencedKey, SortDirection, StorageLayout, TemporalDimension,
    Temporality, ValueObjectAttributeDeclaration, ValueObjectAttributeMetadata,
    ValueObjectDeclaration, ValueObjectMetadata, ValueObjectOccurrence, ValueObjectSource,
};
pub use port::{
    AccessMode, AuthorizationError, Bind, CellError, CleanupCode, CleanupIssue, CleanupOccasion,
    CleanupPhase, ConfigurationError, ConnectionAcquisitionError, ConnectionAcquisitionFuture,
    ConnectionAcquisitionReason, ConnectionReleaseDisposition, ConnectionReleaseOutcome,
    ConnectionReleaseSettlement, ConnectionSource, DatabaseAdapter, DatabaseAuthorization,
    DatabasePort, DatabaseStartupError, DatabaseStartupPhase, DeclaredRoutes, EndedTransaction,
    EndingFuture, FallbackReason, IsolationLevel, NativeCell, OrderedWriteFuture,
    OrderedWriteResult, OrderedWriteTransport, PendingConnectionRelease, PoolMetrics,
    PoolMetricsSource, PoolPurpose, PoolSample, PortConnection, PortError, PortFuture, ReadPolicy,
    ResourceReport, ResourceReportSink, ResultSet, ResultSetRow, Route, RouteCapabilities,
    RouteFailure, RouteReadiness, RouteSelection, RouteStep, RoutedConnection,
    RoutedConnectionFailure, Statement, StatementOutcome, TaskId, TransactionEnd, TransactionMode,
    TransactionOpening, acquire_routed,
};
pub use row::{EntityRow, RowValue};
pub use value::{
    ConversionError, Date, NeutralType, Numeric, NumericParameters, Time, Timestamp, Uuid, Value,
};
pub use version::Version;
pub use wire::{
    Literal, LiteralNumber, LiteralRefusal, ScalarInput, WireFieldInput, WireInputs,
    WireValueObjectInput,
};
