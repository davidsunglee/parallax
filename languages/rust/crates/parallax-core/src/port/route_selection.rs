//! Which route serves an acquisition: the routes a runtime declares, the policy
//! reads request, and the walk from a policy to the route that served it.

use std::fmt;

use super::{AccessMode, IsolationLevel, PortConnection, RouteFailure};
use crate::error::{Error, ErrorKind};

/// Where work that only reads runs. A writable transaction runs on the writer
/// whatever the policy.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ReadPolicy {
    /// On the writer, which sees every committed change.
    WriterOnly,
    /// On the reader and nowhere else. It may lag behind the writer.
    ReaderOnly,
}

/// A role a runtime's connections serve, whatever server answers for it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Route {
    /// Serves writes and sees every committed change.
    Writer,
    /// Offloads reads and may lag behind the writer.
    Reader,
}

impl fmt::Display for Route {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::Writer => "writer",
            Self::Reader => "reader",
        })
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
            (ReadPolicy::WriterOnly, _) | (ReadPolicy::ReaderOnly, Some(_)) => Ok(policy),
            (ReadPolicy::ReaderOnly, None) => Err(Error::new(
                ErrorKind::Usage,
                "read-route-undeclared",
                "the adapter declares no reader: give it one, or read under `ReadPolicy::WriterOnly`",
            )),
        }
    }

    /// What every attempt of a transaction in `access` mode at `isolation`
    /// requests under `policy`, whose routes are declared.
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

/// Which route an acquisition ended on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RouteSelection {
    pub route: Route,
}

/// A lease, and the route that serves it.
pub struct RoutedConnection {
    pub connection: Box<dyn PortConnection>,
    pub selection: RouteSelection,
}

/// An acquisition that gave no connection: the route it ended on, and what
/// failed there.
#[derive(Debug, Clone)]
pub struct FailedAcquisition {
    pub selection: RouteSelection,
    pub failure: RouteFailure,
}

impl fmt::Display for FailedAcquisition {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "on the {}, {}",
            self.selection.route, self.failure.error
        )
    }
}

impl std::error::Error for FailedAcquisition {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        self.failure.error.source()
    }
}

/// One acquisition under `policy`, asking `serve` for a connection of the
/// route the policy tries.
///
/// # Errors
///
/// What `serve` failed with, on the route it was asked for.
pub async fn acquire_routed(
    policy: ReadPolicy,
    serve: impl AsyncFnOnce(Route) -> Result<Box<dyn PortConnection>, RouteFailure>,
) -> Result<RoutedConnection, FailedAcquisition> {
    let route = match policy {
        ReadPolicy::WriterOnly => Route::Writer,
        ReadPolicy::ReaderOnly => Route::Reader,
    };
    let selection = RouteSelection { route };
    match serve(route).await {
        Ok(connection) => Ok(RoutedConnection {
            connection,
            selection,
        }),
        Err(failure) => Err(FailedAcquisition { selection, failure }),
    }
}
