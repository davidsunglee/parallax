//! Who an execution scope's work runs as, bound to the connections that run it.

use std::fmt;
use std::sync::Arc;

use crate::error::{Error, ErrorKind, PRINCIPAL_INVALID};
use crate::port::{ConnectionSource, DatabaseAuthorization, DatabasePort};

/// What a database login's audit reading starts with, and no subject may.
const DATABASE_LOGIN_PREFIX: &str = "db-login:";

/// Who work runs as. It displays as an audit reads it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExecutionActor {
    /// The application's own name for who it acts for, as it gave it.
    Subject(Arc<str>),
    /// The login the database authenticated the deployment as.
    DatabaseLogin(Arc<str>),
}

impl fmt::Display for ExecutionActor {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Subject(subject) => formatter.write_str(subject),
            Self::DatabaseLogin(login) => write!(formatter, "{DATABASE_LOGIN_PREFIX}{login}"),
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

/// `subject` copied exactly as given, unless no principal can carry it.
fn captured_subject(subject: &str) -> Result<Arc<str>, Error> {
    let refused = |reason: &str| Err(Error::new(ErrorKind::Usage, PRINCIPAL_INVALID, reason));
    if subject.is_empty() {
        refused("a principal's subject must not be empty")
    } else if subject.starts_with(DATABASE_LOGIN_PREFIX) {
        refused("a principal's subject must not start with `db-login:`")
    } else {
        Ok(subject.into())
    }
}

impl ExecutionAuthority {
    /// The authority of `subject` at the database under `authorization`,
    /// which the adapter binds once, here.
    pub(crate) fn for_principal(
        port: &dyn DatabasePort,
        subject: &str,
        authorization: DatabaseAuthorization,
    ) -> Result<Self, Error> {
        Ok(Self {
            actor: ExecutionActor::Subject(captured_subject(subject)?),
            source: port.principal_source(authorization)?,
        })
    }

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
