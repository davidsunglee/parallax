use std::error::Error;
use std::fmt;
use std::sync::Arc;

use crate::db_error::DatabaseError;
use crate::port::{ConnectionReleaseOutcome, Route};
use crate::value::NeutralType;

/// Everything a port call can fail with.
#[derive(Debug, Clone)]
pub enum PortError {
    Configuration(ConfigurationError),
    Authorization(AuthorizationError),
    Startup(DatabaseStartupError),
    Acquisition(ConnectionAcquisitionError),
    Database(DatabaseError),
    Cell(CellError),
}

impl fmt::Display for PortError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Configuration(error) => error.fmt(formatter),
            Self::Authorization(error) => error.fmt(formatter),
            Self::Startup(error) => error.fmt(formatter),
            Self::Acquisition(error) => error.fmt(formatter),
            Self::Database(error) => error.fmt(formatter),
            Self::Cell(error) => error.fmt(formatter),
        }
    }
}

impl Error for PortError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Configuration(error) => error.source(),
            Self::Authorization(error) => error.source(),
            Self::Startup(error) => error.source(),
            Self::Acquisition(error) => error.source(),
            Self::Database(error) => error.source(),
            Self::Cell(error) => error.source(),
        }
    }
}

/// An adapter configuration that cannot open a runtime. Its text is fixed and
/// never quotes the caller's input.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ConfigurationError(&'static str);

impl ConfigurationError {
    #[must_use]
    pub const fn new(reason: &'static str) -> Self {
        Self(reason)
    }
}

impl fmt::Display for ConfigurationError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "the database configuration is invalid: {}",
            self.0
        )
    }
}

impl Error for ConfigurationError {}

/// A database authorization no connection could run under. Its text is fixed
/// and never quotes the caller's input.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AuthorizationError(&'static str);

impl AuthorizationError {
    #[must_use]
    pub const fn new(reason: &'static str) -> Self {
        Self(reason)
    }
}

impl fmt::Display for AuthorizationError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "the principal's database authorization is invalid: {}",
            self.0
        )
    }
}

impl Error for AuthorizationError {}

/// Why an acquisition produced no usable connection. None of these is a
/// database error kind: no modeled statement ran.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConnectionAcquisitionReason {
    /// The budget was spent with no failure on record.
    Timeout,
    /// The waiting queue was full.
    QueueRejected,
    /// The runtime had closed.
    Closed,
    /// No server answered, it was not accepting connections, or the
    /// connection was lost while the lease was set up.
    Unavailable,
    /// The server refused the connection for another reason, or its route's
    /// readiness proof failed on it or had already refused the route.
    PreparationFailed,
    /// The source's authorization could not be established. Its cause is
    /// withheld, since the server's own text names what was refused.
    AuthorizationFailed,
    /// The server refused the credential it was offered.
    AuthenticationRefused,
    /// The Credential Source produced no credential, so nothing was offered.
    CredentialsRefused,
}

impl ConnectionAcquisitionReason {
    /// The reason as `m-execution-lifecycle` spells it.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Timeout => "timeout",
            Self::QueueRejected => "queue-rejected",
            Self::Closed => "closed",
            Self::Unavailable => "unavailable",
            Self::PreparationFailed => "preparation-failed",
            Self::AuthorizationFailed => "authorization-failed",
            Self::AuthenticationRefused => "authentication-refused",
            Self::CredentialsRefused => "credentials-refused",
        }
    }
}

/// An acquisition that produced no usable connection.
#[derive(Debug, Clone)]
pub struct ConnectionAcquisitionError {
    reason: ConnectionAcquisitionReason,
    cause: Option<Arc<dyn Error + Send + Sync>>,
}

impl ConnectionAcquisitionError {
    #[must_use]
    pub fn new(
        reason: ConnectionAcquisitionReason,
        cause: Option<Arc<dyn Error + Send + Sync>>,
    ) -> Self {
        Self { reason, cause }
    }

    #[must_use]
    pub fn reason(&self) -> ConnectionAcquisitionReason {
        self.reason
    }
}

impl fmt::Display for ConnectionAcquisitionError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let reason = match self.reason {
            ConnectionAcquisitionReason::Timeout => "the acquisition budget was spent",
            ConnectionAcquisitionReason::QueueRejected => "the waiting queue is full",
            ConnectionAcquisitionReason::Closed => "the runtime is closed",
            ConnectionAcquisitionReason::Unavailable => "the server is unavailable",
            ConnectionAcquisitionReason::PreparationFailed => {
                "the connection could not be prepared"
            }
            ConnectionAcquisitionReason::AuthorizationFailed => {
                "the principal's database authorization could not be established"
            }
            ConnectionAcquisitionReason::AuthenticationRefused => {
                "the server refused the credential"
            }
            ConnectionAcquisitionReason::CredentialsRefused => "no credential was produced",
        };
        write!(formatter, "no connection was acquired: {reason}")
    }
}

impl Error for ConnectionAcquisitionError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        self.cause
            .as_deref()
            .map(|cause| cause as &(dyn Error + 'static))
    }
}

/// What ended an acquisition on one route, with what releasing the connection
/// it had taken there established, if it had taken one.
#[derive(Debug, Clone)]
pub struct RouteFailure {
    pub error: PortError,
    pub release: Option<ConnectionReleaseOutcome>,
    /// Whether that connection was lost at the first command of its set-up,
    /// before it had been of any use.
    pub lost_unused: bool,
}

impl From<ConnectionAcquisitionError> for RouteFailure {
    /// The failure of an acquisition that took no connection.
    fn from(error: ConnectionAcquisitionError) -> Self {
        Self {
            error: PortError::Acquisition(error),
            release: None,
            lost_unused: false,
        }
    }
}

/// The readiness phase that stopped an open.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DatabaseStartupPhase {
    /// Taking the connection readiness proves.
    Acquire,
    /// Reading a value back through it.
    Probe,
}

/// A runtime that did not become ready: the route and the phase that stopped
/// it, and what releasing the connection acquired there established.
#[derive(Debug, Clone)]
pub struct DatabaseStartupError {
    route: Route,
    phase: DatabaseStartupPhase,
    cause: Box<PortError>,
    release: Option<ConnectionReleaseOutcome>,
}

impl DatabaseStartupError {
    #[must_use]
    pub fn new(route: Route, phase: DatabaseStartupPhase, failure: RouteFailure) -> Self {
        Self {
            route,
            phase,
            cause: Box::new(failure.error),
            release: failure.release,
        }
    }

    #[must_use]
    pub fn route(&self) -> Route {
        self.route
    }

    #[must_use]
    pub fn phase(&self) -> DatabaseStartupPhase {
        self.phase
    }

    #[must_use]
    pub fn cause(&self) -> &PortError {
        &self.cause
    }

    #[must_use]
    pub fn release(&self) -> Option<&ConnectionReleaseOutcome> {
        self.release.as_ref()
    }
}

impl fmt::Display for DatabaseStartupError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let phase = match self.phase {
            DatabaseStartupPhase::Acquire => "acquiring a connection",
            DatabaseStartupPhase::Probe => "probing the connection",
        };
        write!(
            formatter,
            "the database's {} did not become ready while {phase}",
            self.route
        )
    }
}

impl Error for DatabaseStartupError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        Some(&*self.cause)
    }
}

/// A cell that could not be read as the Neutral Type its reader named.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CellError {
    column: usize,
    neutral_type: NeutralType,
    detail: String,
}

impl CellError {
    #[must_use]
    pub fn new(column: usize, neutral_type: NeutralType, detail: impl Into<String>) -> Self {
        Self {
            column,
            neutral_type,
            detail: detail.into(),
        }
    }

    #[must_use]
    pub fn column(&self) -> usize {
        self.column
    }

    #[must_use]
    pub fn neutral_type(&self) -> NeutralType {
        self.neutral_type
    }
}

impl fmt::Display for CellError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "column {} cannot be read as {:?}: {}",
            self.column, self.neutral_type, self.detail
        )
    }
}

impl Error for CellError {}
