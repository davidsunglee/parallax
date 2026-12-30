//! The one error every Parallax operation fails with.

use std::fmt;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use crate::database_binding::{BindingPhase, BindingRefusal, BreakingChange};
use crate::db_error::{DatabaseError, DatabaseErrorKind};
use crate::model::EntityIdentity;
use crate::port::{ConnectionAcquisitionReason, PortError, RoutedConnectionFailure};
use crate::provenance::ModelEdition;
use crate::read_delivery::InvalidRoot;
use crate::value::{Timestamp, Value};

/// The code of a principal whose subject or database authorization no scope can
/// run under.
pub(crate) const PRINCIPAL_INVALID: &str = "principal-invalid";

/// What a failure asks of its caller. A kind exists only where handling
/// differs; [`Error::code`] tells failures of one kind apart.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum ErrorKind {
    /// The call cannot succeed as written.
    Usage,
    Conflict,
    Precondition,
    /// A read that asked for one result selected none.
    NoResult,
    /// A read that asked for at most one result selected more.
    TooManyResults,
    /// A statement failed at the database.
    Database,
    /// No connection could be had.
    Unavailable,
    /// Stored data is not what the model declares.
    InvalidData,
    /// Parallax broke its own contract.
    Internal,
}

/// Which failure an [`Error`] reports. Every clone of it, and every mark made
/// on one, keeps the identity.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct FailureId(u64);

impl FailureId {
    pub(crate) fn next() -> Self {
        static FAILURES: AtomicU64 = AtomicU64::new(1);
        Self(FAILURES.fetch_add(1, Ordering::Relaxed))
    }
}

/// A Parallax failure: its kind, a stable code, and the detail its kind
/// carries.
#[derive(Clone)]
pub struct Error(Arc<Detail>);

#[derive(Clone)]
struct Detail {
    id: FailureId,
    kind: ErrorKind,
    code: &'static str,
    message: String,
    transient: bool,
    database: Option<DatabaseError>,
    binding: Option<BindingRefusal>,
    write_effect: Option<WriteEffect>,
    temporal_conflict: Option<TemporalConflict>,
    temporal_overlap: bool,
    invalid_root: Option<InvalidRoot>,
    breaking_changes: Vec<BreakingChange>,
    publication_conflict: Option<PublicationConflict>,
    edition: Option<ModelEdition>,
    source: Option<Arc<dyn std::error::Error + Send + Sync>>,
}

impl Error {
    #[doc(hidden)]
    #[must_use]
    pub fn new(kind: ErrorKind, code: &'static str, message: impl Into<String>) -> Self {
        Self(Arc::new(Detail {
            id: FailureId::next(),
            kind,
            code,
            message: message.into(),
            transient: false,
            database: None,
            binding: None,
            write_effect: None,
            temporal_conflict: None,
            temporal_overlap: false,
            invalid_root: None,
            breaking_changes: Vec::new(),
            publication_conflict: None,
            edition: None,
            source: None,
        }))
    }

    pub(crate) fn failure_id(&self) -> FailureId {
        self.0.id
    }

    pub(crate) fn same_failure(&self, other: &Self) -> bool {
        self.failure_id() == other.failure_id()
    }

    pub(crate) fn transient(mut self) -> Self {
        Arc::make_mut(&mut self.0).transient = true;
        self
    }

    /// This failure with `note` after its message.
    pub(crate) fn noting(mut self, note: &str) -> Self {
        Arc::make_mut(&mut self.0).message = format!("{}; {note}", self.0.message);
        self
    }

    pub(crate) fn with_write_effect(mut self, effect: WriteEffect) -> Self {
        Arc::make_mut(&mut self.0).write_effect = Some(effect);
        self
    }

    pub(crate) fn with_temporal_conflict(mut self, conflict: TemporalConflict) -> Self {
        Arc::make_mut(&mut self.0).temporal_conflict = Some(conflict);
        self
    }

    pub(crate) fn with_invalid_root(mut self, root: InvalidRoot) -> Self {
        Arc::make_mut(&mut self.0).invalid_root = Some(root);
        self
    }

    pub(crate) fn with_breaking_changes(mut self, changes: Vec<BreakingChange>) -> Self {
        Arc::make_mut(&mut self.0).breaking_changes = changes;
        self
    }

    pub(crate) fn with_publication_conflict(mut self, conflict: PublicationConflict) -> Self {
        Arc::make_mut(&mut self.0).publication_conflict = Some(conflict);
        self
    }

    /// This failure reporting `edition`, the edition of the selection the
    /// operation it ended adopted, unless it already reports one. It stays the
    /// same failure.
    #[doc(hidden)]
    #[must_use]
    pub fn with_edition(mut self, edition: &ModelEdition) -> Self {
        if self.0.edition.is_none() {
            Arc::make_mut(&mut self.0).edition = Some(edition.clone());
        }
        self
    }

    /// This database failure marked as the refusal of the exclusion that
    /// keeps an object's milestones from overlapping.
    pub(crate) fn temporal_overlap(mut self) -> Self {
        Arc::make_mut(&mut self.0).temporal_overlap = true;
        self
    }

    pub(crate) fn caused_by(self, source: impl std::error::Error + Send + Sync + 'static) -> Self {
        self.with_source(Arc::new(source))
    }

    pub(crate) fn with_source(mut self, source: Arc<dyn std::error::Error + Send + Sync>) -> Self {
        Arc::make_mut(&mut self.0).source = Some(source);
        self
    }

    #[must_use]
    pub fn kind(&self) -> ErrorKind {
        self.0.kind
    }

    /// The failure's stable identifier, in kebab case.
    #[must_use]
    pub fn code(&self) -> &'static str {
        self.0.code
    }

    /// Whether a later attempt of the same work may succeed.
    #[must_use]
    pub fn is_transient(&self) -> bool {
        self.0.transient
    }

    /// A database failure's detail.
    #[must_use]
    pub fn as_database_error(&self) -> Option<&DatabaseError> {
        self.0.database.as_ref()
    }

    /// A refused binding's issues.
    #[must_use]
    pub fn as_binding_refusal(&self) -> Option<&BindingRefusal> {
        self.0.binding.as_ref()
    }

    /// What a write that affected another number of rows than it expected
    /// wrote.
    #[must_use]
    pub fn as_write_effect(&self) -> Option<&WriteEffect> {
        self.0.write_effect.as_ref()
    }

    /// A close the attempt's Transaction Instant could not follow.
    #[must_use]
    pub fn as_temporal_conflict(&self) -> Option<&TemporalConflict> {
        self.0.temporal_conflict.as_ref()
    }

    /// The invalid root a read refused, which a checked read would have
    /// handed out in its place.
    #[must_use]
    pub fn as_invalid_root(&self) -> Option<&InvalidRoot> {
        self.0.invalid_root.as_ref()
    }

    /// Each change a refused publication would have made to a table or a
    /// sequence the serving selection also places, in the comparison's
    /// order, on a `publication-breaking-change-refused` failure.
    #[must_use]
    pub fn as_breaking_changes(&self) -> Option<&[BreakingChange]> {
        let changes = &self.0.breaking_changes;
        (!changes.is_empty()).then_some(changes.as_slice())
    }

    /// The editions a stale publication expected and found held, on a
    /// `publication-conflict` failure.
    #[must_use]
    pub fn as_publication_conflict(&self) -> Option<&PublicationConflict> {
        self.0.publication_conflict.as_ref()
    }

    /// The edition of the model the failed operation was served under: the
    /// selection a read, a stream or a transaction attempt adopted. None for
    /// a failure before any adoption, such as a refused connect or a nested
    /// transaction.
    #[must_use]
    pub fn edition(&self) -> Option<&ModelEdition> {
        self.0.edition.as_ref()
    }

    /// Whether the failure is the database refusing a write because it
    /// would make two milestones of one object overlap: the exclusion
    /// constraint the binding names on the written table. The failure stays
    /// a [`ErrorKind::Database`] `database-statement-failed`, not transient.
    #[must_use]
    pub fn is_temporal_overlap(&self) -> bool {
        self.0.temporal_overlap
    }
}

/// A publication refused as stale: the edition of the selection its
/// publisher expected the Serving Model to hold, and of the one it held.
/// The two editions may be equal, since a Serving Model compares
/// selections by identity.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PublicationConflict {
    expected: ModelEdition,
    held: ModelEdition,
}

impl PublicationConflict {
    pub(crate) fn new(expected: ModelEdition, held: ModelEdition) -> Self {
        Self { expected, held }
    }

    #[must_use]
    pub fn expected(&self) -> &ModelEdition {
        &self.expected
    }

    #[must_use]
    pub fn held(&self) -> &ModelEdition {
        &self.held
    }
}

/// What a Temporal Conflict reports: the object whose milestone a write
/// would close, the attempt's Transaction Instant, and the milestone's
/// stored Transaction-Time start, which that instant does not follow.
#[derive(Debug, Clone, PartialEq)]
pub struct TemporalConflict {
    entity: EntityIdentity,
    key: Box<[Value]>,
    instant: Timestamp,
    stored_start: Timestamp,
}

impl TemporalConflict {
    pub(crate) fn new(
        entity: EntityIdentity,
        key: Box<[Value]>,
        instant: Timestamp,
        stored_start: Timestamp,
    ) -> Self {
        Self {
            entity,
            key,
            instant,
            stored_start,
        }
    }

    #[must_use]
    pub fn entity(&self) -> &EntityIdentity {
        &self.entity
    }

    /// The object's key values, in key order.
    #[must_use]
    pub fn key(&self) -> &[Value] {
        &self.key
    }

    /// The attempt's Transaction Instant.
    #[must_use]
    pub fn instant(&self) -> Timestamp {
        self.instant
    }

    #[must_use]
    pub fn stored_start(&self) -> Timestamp {
        self.stored_start
    }
}

/// What a write effect failure reports, and nothing else: the entity, the
/// key of each object the failed statement wrote, and how many rows it
/// expected to affect and affected.
#[derive(Debug, Clone, PartialEq)]
pub struct WriteEffect {
    entity: EntityIdentity,
    keys: Box<[Box<[Value]>]>,
    expected: u64,
    affected: u64,
}

impl WriteEffect {
    pub(crate) fn new(
        entity: EntityIdentity,
        keys: Box<[Box<[Value]>]>,
        expected: u64,
        affected: u64,
    ) -> Self {
        Self {
            entity,
            keys,
            expected,
            affected,
        }
    }

    #[must_use]
    pub fn entity(&self) -> &EntityIdentity {
        &self.entity
    }

    /// Each object's key values, in key order, in the order the statement
    /// wrote the objects.
    pub fn keys(&self) -> impl ExactSizeIterator<Item = &[Value]> {
        self.keys.iter().map(AsRef::as_ref)
    }

    #[must_use]
    pub fn expected_rows(&self) -> u64 {
        self.expected
    }

    #[must_use]
    pub fn affected_rows(&self) -> u64 {
        self.affected
    }
}

impl From<BindingRefusal> for Error {
    fn from(refusal: BindingRefusal) -> Self {
        let code = match refusal.phase() {
            BindingPhase::Definition => "binding-definition-rejected",
            BindingPhase::Resolution => "binding-resolution-rejected",
        };
        let mut error = Self::new(ErrorKind::Usage, code, refusal.to_string());
        Arc::make_mut(&mut error.0).binding = Some(refusal);
        error
    }
}

impl From<PortError> for Error {
    fn from(error: PortError) -> Self {
        match error {
            PortError::Database(database) => {
                let transient = matches!(
                    database.kind(),
                    Some(DatabaseErrorKind::Deadlock | DatabaseErrorKind::LockWaitTimeout)
                );
                let mut error = Self::new(
                    ErrorKind::Database,
                    "database-statement-failed",
                    database.to_string(),
                );
                let detail = Arc::make_mut(&mut error.0);
                detail.transient = transient;
                detail.database = Some(database);
                error
            }
            PortError::Acquisition(acquisition) => {
                let (code, transient) = match acquisition.reason() {
                    ConnectionAcquisitionReason::AuthorizationFailed => {
                        ("authorization-failed", false)
                    }
                    ConnectionAcquisitionReason::Closed
                    | ConnectionAcquisitionReason::AuthenticationRefused => {
                        ("connection-unavailable", false)
                    }
                    _ => ("connection-unavailable", true),
                };
                let error = Self::new(ErrorKind::Unavailable, code, acquisition.to_string());
                let error = if transient { error.transient() } else { error };
                error.caused_by(acquisition)
            }
            PortError::Startup(startup) => Self::new(
                ErrorKind::Unavailable,
                "database-not-ready",
                startup.to_string(),
            )
            .transient()
            .caused_by(startup),
            PortError::Configuration(configuration) => Self::new(
                ErrorKind::Usage,
                "database-configuration-invalid",
                configuration.to_string(),
            ),
            PortError::Authorization(authorization) => Self::new(
                ErrorKind::Usage,
                PRINCIPAL_INVALID,
                authorization.to_string(),
            ),
            PortError::Cell(cell) => Self::new(
                ErrorKind::InvalidData,
                "stored-value-invalid",
                cell.to_string(),
            )
            .caused_by(cell),
        }
    }
}

impl From<RoutedConnectionFailure> for Error {
    /// The failure itself, caused by the acquisition with its route and its
    /// cleanup.
    fn from(failed: RoutedConnectionFailure) -> Self {
        Self::from(failed.failure.error.clone()).caused_by(failed)
    }
}

impl fmt::Debug for Error {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("Error")
            .field("kind", &self.0.kind)
            .field("code", &self.0.code)
            .field("message", &self.0.message)
            .finish_non_exhaustive()
    }
}

impl fmt::Display for Error {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "[{}] {}", self.0.code, self.0.message)
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        self.0
            .source
            .as_deref()
            .map(|source| source as &(dyn std::error::Error + 'static))
            .or_else(|| {
                self.0
                    .database
                    .as_ref()
                    .map(|database| database as &(dyn std::error::Error + 'static))
            })
    }
}
