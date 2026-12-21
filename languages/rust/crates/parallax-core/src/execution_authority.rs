//! Who an execution scope's work runs as, bound to the connections that run it.

use std::fmt;
use std::sync::Arc;

use crate::port::{ConnectionSource, DatabasePort};

/// Who work runs as. It displays as an audit reads it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExecutionActor {
    /// The login the database authenticated the deployment as.
    DatabaseLogin(Arc<str>),
}

impl fmt::Display for ExecutionActor {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::DatabaseLogin(login) => write!(formatter, "db-login:{login}"),
        }
    }
}

/// The authority one scope captures: its actor, and the source whose every
/// connection runs as that actor. Capturing one acquires nothing.
#[derive(Clone)]
pub struct ExecutionAuthority {
    actor: ExecutionActor,
    source: Arc<dyn ConnectionSource>,
}

impl ExecutionAuthority {
    pub(crate) fn for_database_login(port: &dyn DatabasePort) -> Self {
        Self {
            actor: ExecutionActor::DatabaseLogin(port.login_identity()),
            source: port.login_source(),
        }
    }

    #[must_use]
    pub fn actor(&self) -> &ExecutionActor {
        &self.actor
    }

    pub(crate) fn source(&self) -> &Arc<dyn ConnectionSource> {
        &self.source
    }
}

impl fmt::Debug for ExecutionAuthority {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("ExecutionAuthority")
            .field("actor", &format_args!("{}", self.actor))
            .finish_non_exhaustive()
    }
}
