//! Which route serves an acquisition: the routes a runtime declares, the policy
//! reads request, and the walk from a policy to the route that served it.

use std::fmt;
use std::time::Duration;

use super::{
    AccessMode, ConnectionAcquisitionReason, ConnectionReleaseDisposition,
    ConnectionReleaseOutcome, IsolationLevel, PendingConnectionRelease, PortConnection, PortError,
    ResourceReportSink, RouteFailure,
};
use crate::error::{Error, ErrorKind};

/// Where work that only reads runs. A writable transaction runs on the writer
/// whatever the policy.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ReadPolicy {
    /// On the writer, which sees every committed change.
    WriterOnly,
    /// On the reader and nowhere else. It may lag behind the writer.
    ReaderOnly,
    /// On the reader, or on the writer where the reader is unavailable or its
    /// connection is lost before any work ran on it. The reader has half the
    /// acquisition budget, and one that is only busy past it fails the
    /// acquisition. An operation that moved to the writer stays there.
    ReaderPreferred,
}

impl ReadPolicy {
    /// The policy as `m-execution` spells it.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::WriterOnly => "writer-only",
            Self::ReaderOnly => "reader-only",
            Self::ReaderPreferred => "reader-preferred",
        }
    }
}

/// A role a runtime's connections serve, whatever server answers for it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Route {
    /// Serves writes and sees every committed change.
    Writer,
    /// Offloads reads and may lag behind the writer.
    Reader,
}

impl Route {
    /// The route as `m-db-port` spells it.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Writer => "writer",
            Self::Reader => "reader",
        }
    }
}

impl fmt::Display for Route {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.name())
    }
}

/// Whether a route has been proved to serve the runtime's login.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RouteReadiness {
    /// The route was unavailable as the runtime opened, and each connection it
    /// gives is proved before it serves.
    Pending,
    /// A proof held, so the route serves.
    Verified,
    /// A proof found another login or a value misread, so the route serves
    /// nothing for as long as the runtime is open.
    Refused,
}

impl RouteReadiness {
    /// The readiness as `m-db-port` spells it.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Verified => "verified",
            Self::Refused => "refused",
        }
    }
}

/// What a declared reader serves.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RouteCapabilities {
    /// The levels a read-only transaction may begin at.
    pub read_only_isolation: &'static [IsolationLevel],
}

/// The routes a runtime serves: a writer at every level, and the reader where
/// there is one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DeclaredRoutes {
    pub reader: Option<RouteCapabilities>,
}

impl DeclaredRoutes {
    /// The policy of work that names none.
    #[must_use]
    pub fn default_read_policy(self) -> ReadPolicy {
        match self.reader {
            Some(_) => ReadPolicy::ReaderOnly,
            None => ReadPolicy::WriterOnly,
        }
    }

    /// `policy`, where every route it requests is declared.
    ///
    /// # Errors
    ///
    /// A [`ErrorKind::Usage`] error coded `read-route-undeclared` for a policy
    /// that requests a reader there is none of.
    pub fn require_route_for(self, policy: ReadPolicy) -> Result<ReadPolicy, Error> {
        match (policy, self.reader) {
            (ReadPolicy::WriterOnly, _) | (_, Some(_)) => Ok(policy),
            (ReadPolicy::ReaderOnly | ReadPolicy::ReaderPreferred, None) => Err(Error::new(
                ErrorKind::Usage,
                "read-route-undeclared",
                "the adapter declares no reader: give it one, or read under `ReadPolicy::WriterOnly`",
            )),
        }
    }

    /// What every attempt of a transaction in `access` mode at `isolation`
    /// requests under `policy`, whose routes are declared. A preferred reader
    /// that cannot begin at `isolation` leaves the writer alone.
    pub(crate) fn transaction_policy(
        self,
        access: AccessMode,
        policy: ReadPolicy,
        isolation: IsolationLevel,
    ) -> Result<ReadPolicy, Error> {
        let reader_begins = || {
            self.reader
                .is_some_and(|reader| reader.read_only_isolation.contains(&isolation))
        };
        match (access, policy) {
            (AccessMode::ReadWrite, _) => Ok(ReadPolicy::WriterOnly),
            (AccessMode::ReadOnly, ReadPolicy::ReaderPreferred) if !reader_begins() => {
                Ok(ReadPolicy::WriterOnly)
            }
            (AccessMode::ReadOnly, ReadPolicy::ReaderOnly) if !reader_begins() => Err(Error::new(
                ErrorKind::Usage,
                "reader-isolation-unsupported",
                format!(
                    "the reader begins no transaction at `{isolation:?}`: run it under `ReadPolicy::WriterOnly`"
                ),
            )),
            (AccessMode::ReadOnly, _) => Ok(policy),
        }
    }
}

/// Why an acquisition that preferred the reader moved to the writer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FallbackReason {
    /// The reader gave no connection, because it was unavailable.
    Unavailable,
    /// The connection the reader gave was lost at the first command of its
    /// set-up.
    ConnectionLost,
}

impl FallbackReason {
    /// The reason as `m-db-port` spells it.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Unavailable => "unavailable",
            Self::ConnectionLost => "connection-lost",
        }
    }
}

/// Which route an acquisition ended on, and why it moved there where it did
/// not start there.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RouteSelection {
    pub route: Route,
    pub fallback: Option<FallbackReason>,
}

impl fmt::Display for RouteSelection {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let moved = match self.fallback {
            None => "",
            Some(FallbackReason::Unavailable) => " after the reader was unavailable",
            Some(FallbackReason::ConnectionLost) => " after the reader's connection was lost",
        };
        write!(formatter, "the {}{moved}", self.route)
    }
}

/// A lease, and the route that serves it.
pub struct RoutedConnection {
    pub connection: Box<dyn PortConnection>,
    pub selection: RouteSelection,
}

/// An acquisition that gave no connection: the route it ended on, and what
/// failed there. Its release is that of the last connection it had taken,
/// which the reader gave where the writer it moved to gave none.
#[derive(Debug, Clone)]
pub struct RoutedConnectionFailure {
    pub selection: RouteSelection,
    pub failure: RouteFailure,
}

impl fmt::Display for RoutedConnectionFailure {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "on {}, {}", self.selection, self.failure.error)
    }
}

impl std::error::Error for RoutedConnectionFailure {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        self.failure.error.source()
    }
}

/// One route an acquisition tries.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RouteStep {
    pub route: Route,
    /// How long after the acquisition's start the route must have served it.
    pub within: Duration,
    /// Whether the acquisition moves on where the route is unavailable, so
    /// it need not wait on one already known to be.
    pub may_fall_back: bool,
}

/// Why an acquisition may leave the route that failed it with `failure`, if
/// it may: the route gave no connection because it was unavailable, or gave
/// one that was lost unused and has been disposed of.
fn fallback_reason(failure: &RouteFailure) -> Option<FallbackReason> {
    let disposition = failure
        .release
        .as_ref()
        .map(ConnectionReleaseOutcome::disposition);
    match (&failure.error, disposition) {
        (PortError::Acquisition(refused), None)
            if refused.reason() == ConnectionAcquisitionReason::Unavailable =>
        {
            Some(FallbackReason::Unavailable)
        }
        (_, Some(ConnectionReleaseDisposition::Invalidated)) if failure.lost_unused => {
            Some(FallbackReason::ConnectionLost)
        }
        _ => None,
    }
}

/// One acquisition under `policy` within `budget`, asking `serve` for a
/// connection of each route the policy tries, in order. Reading no clock, it
/// gives each route its share of the budget as a time after the start, and a
/// preferred reader's is half.
///
/// What releasing a connection of a route it leaves met is reported to `sink`,
/// unless the acquisition ends without a later connection: that release is
/// then the failure's.
///
/// # Errors
///
/// What `serve` failed with on the last route it was asked for.
pub async fn acquire_routed<F>(
    policy: ReadPolicy,
    budget: Duration,
    sink: &ResourceReportSink,
    serve: impl Fn(RouteStep) -> F,
) -> Result<RoutedConnection, RoutedConnectionFailure>
where
    F: Future<Output = Result<Box<dyn PortConnection>, RouteFailure>>,
{
    let (route, within, may_fall_back) = match policy {
        ReadPolicy::WriterOnly => (Route::Writer, budget, false),
        ReadPolicy::ReaderOnly => (Route::Reader, budget, false),
        ReadPolicy::ReaderPreferred => (Route::Reader, budget / 2, true),
    };
    let selection = RouteSelection {
        route,
        fallback: None,
    };
    let step = RouteStep {
        route,
        within,
        may_fall_back,
    };
    let failure = match serve(step).await {
        Ok(connection) => {
            return Ok(RoutedConnection {
                connection,
                selection,
            });
        }
        Err(failure) => failure,
    };
    let Some(reason) = fallback_reason(&failure).filter(|_| may_fall_back) else {
        return Err(RoutedConnectionFailure { selection, failure });
    };
    let selection = RouteSelection {
        route: Route::Writer,
        fallback: Some(reason),
    };
    let step = RouteStep {
        route: Route::Writer,
        within: budget,
        may_fall_back: false,
    };
    // Dropped unawaited, by a cancellation too, it reports itself.
    let left = failure
        .release
        .map(|release| PendingConnectionRelease::settled(release, sink));
    let last = match serve(step).await {
        Ok(connection) => {
            return Ok(RoutedConnection {
                connection,
                selection,
            });
        }
        Err(last) => last,
    };
    let release = match (last.release, left) {
        (None, Some(left)) => Some(left.await),
        (release, _) => release,
    };
    Err(RoutedConnectionFailure {
        selection,
        failure: RouteFailure { release, ..last },
    })
}
