//! The restricted reports of what a runtime's resources met where no operation
//! was told of it, and of whether a route has been proved.

use std::fmt;
use std::sync::Arc;

use super::{CleanupCode, CleanupIssue, ReleaseOutcome, Route, RouteReadiness};

/// One classified fact about a runtime's resources, displayed as one fixed
/// sentence. It carries no server's text and names no endpoint.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ResourceReport {
    /// A release met a condition no operation was told of.
    Cleanup {
        occasion: CleanupOccasion,
        code: CleanupCode,
    },
    /// A route's proof was deferred as the runtime opened, or has ended since.
    Readiness {
        route: Route,
        readiness: RouteReadiness,
    },
}

/// When a release met the condition a report states.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CleanupOccasion {
    /// As the runtime opened.
    Startup,
    /// As an operation let go of its connection, or an acquisition of one it
    /// did not keep.
    Operation,
    /// As the runtime closed.
    Shutdown,
}

impl fmt::Display for ResourceReport {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (occasion, code) = match self {
            Self::Cleanup { occasion, code } => (occasion, code),
            Self::Readiness { route, readiness } => {
                let reached = match readiness {
                    RouteReadiness::Pending => {
                        "started unverified because it was unavailable, so work that requires it \
                         fails until one of its connections is verified"
                    }
                    RouteReadiness::Verified => "was verified and now serves its work",
                    RouteReadiness::Refused => {
                        "was refused when one of its connections was verified, so work that asks \
                         for it fails for the rest of the runtime's life"
                    }
                };
                return write!(formatter, "the database runtime's {route} route {reached}");
            }
        };
        let release = match occasion {
            CleanupOccasion::Startup => {
                "a database runtime could not cleanly release a connection it opened with"
            }
            CleanupOccasion::Operation => {
                "a database operation could not cleanly release the connection it held"
            }
            CleanupOccasion::Shutdown => {
                "a database runtime being closed could not cleanly release a connection it held"
            }
        };
        let condition = match code {
            CleanupCode::StateUnreadable => {
                "the connection's state could not be read, so it was not offered for reuse"
            }
            CleanupCode::NotIdle => {
                "the connection was not idle when released, so it was not offered for reuse"
            }
            CleanupCode::Suspect => {
                "execution left the connection untrustworthy, so it was not offered for reuse"
            }
            CleanupCode::AuthorizationRestoreFailed => {
                "restoring the connection's authorization failed, so it was not offered for reuse"
            }
            CleanupCode::CloseFailed => {
                "closing the connection failed, so its disposal is not established"
            }
            CleanupCode::HandoffFailed => {
                "returning the connection failed, so its accounting is not established"
            }
            CleanupCode::NotAwaited => {
                "the operation was abandoned, so what the release established was not awaited"
            }
        };
        write!(
            formatter,
            "{release} [{}/{}: {condition}]",
            code.phase().name(),
            code.name()
        )
    }
}

type Report = dyn Fn(&ResourceReport) + Send + Sync;

/// Where a runtime sends its [`ResourceReport`]s, or nowhere. A clone sends to
/// the same place.
#[derive(Clone)]
pub struct ResourceReportSink(Option<Arc<Report>>);

impl ResourceReportSink {
    /// A sink that calls `report` for each report, on whichever thread met the
    /// condition.
    pub fn new(report: impl Fn(&ResourceReport) + Send + Sync + 'static) -> Self {
        Self(Some(Arc::new(report)))
    }

    /// A sink that drops every report.
    #[must_use]
    pub const fn inert() -> Self {
        Self(None)
    }

    /// Reports each problem `release` met, in order, and nothing where it met
    /// none. [`CleanupCode::NotAwaited`] is no problem.
    pub fn report_cleanup(&self, occasion: CleanupOccasion, release: &ReleaseOutcome) {
        if let Some(report) = &self.0 {
            let codes = release.issues().iter().map(CleanupIssue::code);
            for code in codes.filter(|code| *code != CleanupCode::NotAwaited) {
                report(&ResourceReport::Cleanup { occasion, code });
            }
        }
    }

    /// Reports that `route` reached `readiness`, on the calling thread. An
    /// adapter calls it once it has let go of every lock of its own.
    pub fn report_readiness(&self, route: Route, readiness: RouteReadiness) {
        if let Some(report) = &self.0 {
            report(&ResourceReport::Readiness { route, readiness });
        }
    }
}

impl fmt::Debug for ResourceReportSink {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self.0 {
            Some(_) => "ResourceReportSink::Live",
            None => "ResourceReportSink::Inert",
        })
    }
}
