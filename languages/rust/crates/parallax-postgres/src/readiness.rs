//! The readiness proof every route passes: as its runtime opens, or, on a
//! reader whose proof was deferred, before a connection of it serves.

use std::sync::{Arc, OnceLock};

use parallax_core::{
    Bind, CellError, ConnectionAcquisitionError, ConnectionAcquisitionReason, NeutralType,
    PortConnection, PortError, ResultSet, Route, RouteReadiness, Statement, Value,
};

use crate::pool::{Pool, PostgresConnection};

/// The value the proof reads back.
const PROBE: i64 = 1;

const MISMATCH: &str = "the readiness probe read a different value back";
const FOREIGN_LOGIN: &str = "the reader authenticates another login than the writer";

/// Proves that a statement and its bind reach the server through `connection`
/// and that its cells decode, and answers the login the server authenticated
/// it as, which is `expected` where that states one.
///
/// # Errors
///
/// A [`PortError::Cell`] for what positively does not match. Any other failure
/// is a [`PortError::Acquisition`] and says nothing of the route's login or of
/// how its cells decode.
pub(crate) async fn prove(
    connection: &PostgresConnection,
    expected: Option<&str>,
) -> Result<Arc<str>, PortError> {
    let statement = Statement::new(
        "select cast(? as bigint), cast(session_user as text)",
        vec![Bind::Scalar(Value::Int64(PROBE))],
    );
    let rows = connection.execute_rows(&statement).await.map_err(|error| {
        match connection.unavailable_if_ended(error) {
            PortError::Database(refused) => {
                let reason = ConnectionAcquisitionReason::PreparationFailed;
                PortError::Acquisition(ConnectionAcquisitionError::new(
                    reason,
                    Some(Arc::new(refused)),
                ))
            }
            unproved => unproved,
        }
    })?;
    let login = probed_login(rows.as_ref())?;
    match expected {
        Some(expected) if *expected != *login => Err(PortError::Cell(CellError::new(
            1,
            NeutralType::String,
            FOREIGN_LOGIN,
        ))),
        _ => Ok(login),
    }
}

/// The login `rows` answers beside the probe's own value.
fn probed_login(rows: &dyn ResultSet) -> Result<Arc<str>, PortError> {
    let read = (rows.len() == 1)
        .then(|| {
            let row = rows.row(0);
            Ok((
                row.value(0, NeutralType::Int64)?,
                row.value(1, NeutralType::String)?,
            ))
        })
        .transpose()
        .map_err(PortError::Cell)?;
    match read {
        Some((Value::Int64(PROBE), Value::String(login))) => Ok(login.into()),
        _ => Err(PortError::Cell(CellError::new(
            0,
            NeutralType::Int64,
            MISMATCH,
        ))),
    }
}

/// The reader's pool, and what the first conclusive proof of it found.
pub(crate) struct ReaderRoute {
    pool: Arc<Pool>,
    /// Unset while the proof is pending, and never changed once set: that the
    /// reader serves the writer's login, or the refusal of every acquisition on
    /// it.
    verdict: OnceLock<Result<(), ConnectionAcquisitionError>>,
}

impl ReaderRoute {
    pub(crate) fn pending(pool: Arc<Pool>) -> Self {
        Self {
            pool,
            verdict: OnceLock::new(),
        }
    }

    pub(crate) fn pool(&self) -> &Arc<Pool> {
        &self.pool
    }

    pub(crate) fn readiness(&self) -> RouteReadiness {
        match self.verdict.get() {
            None => RouteReadiness::Pending,
            Some(Ok(())) => RouteReadiness::Verified,
            Some(Err(_)) => RouteReadiness::Refused,
        }
    }

    /// Reports the readiness the reader has just reached.
    pub(crate) fn report_readiness(&self) {
        let sink = self.pool.sink();
        sink.report_readiness(Route::Reader, self.readiness());
    }

    /// Records the proof that held as the runtime opened.
    pub(crate) fn verified(&self) {
        self.verdict.get_or_init(|| Ok(()));
    }

    /// The proof that the reader authenticates `login`.
    pub(crate) fn proof<'r>(&'r self, login: &'r str) -> ReaderProof<'r> {
        ReaderProof {
            reader: self,
            login,
        }
    }
}

/// The proof of a reader through one of its connections.
#[derive(Clone, Copy)]
pub(crate) struct ReaderProof<'r> {
    reader: &'r ReaderRoute,
    login: &'r str,
}

impl ReaderProof<'_> {
    /// The proof itself while the reader still owes one, and none once one has
    /// held.
    ///
    /// # Errors
    ///
    /// The refusal of a reader that a proof found not to match.
    pub(crate) fn owed(self) -> Result<Option<Self>, ConnectionAcquisitionError> {
        match self.reader.verdict.get() {
            None => Ok(Some(self)),
            Some(verdict) => verdict.clone().map(|()| None),
        }
    }

    /// Proves the reader through `connection`. The first proof to hold or to
    /// positively mismatch settles the reader for good, so one that holds
    /// after a refusal admits nothing, and a mismatch after one that held
    /// fails `connection` alone. The one that settles it is reported. Any other
    /// failure leaves the proof owed.
    pub(crate) async fn run(self, connection: &PostgresConnection) -> Result<(), PortError> {
        let proved = match prove(connection, Some(self.login)).await {
            Ok(_) => Ok(()),
            Err(PortError::Cell(mismatch)) => Err(ConnectionAcquisitionError::new(
                ConnectionAcquisitionReason::PreparationFailed,
                Some(Arc::new(mismatch)),
            )),
            Err(inconclusive) => return Err(inconclusive),
        };
        let verdict = &self.reader.verdict;
        if verdict.set(proved.clone()).is_ok() {
            self.reader.report_readiness();
        }
        let settled = verdict.get().cloned();
        proved
            .and(settled.unwrap_or_else(|| unreachable!()))
            .map_err(PortError::Acquisition)
    }
}

#[cfg(test)]
mod tests;
