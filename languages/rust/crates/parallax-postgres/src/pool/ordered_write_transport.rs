//! Ordered writes on a connection inside a transaction, and what the evidence
//! of each one's end establishes of it.

use std::sync::atomic::Ordering;

use parallax_core::{
    OrderedWriteFuture, OrderedWriteResult, OrderedWriteTransport, PortError, Statement,
    StatementOutcome,
};
use tokio_postgres::error::{Severity, SqlState};

use super::PostgresConnection;
use super::statements::Pipelined;

/// What one position of an ordered invocation establishes of its statement.
enum Reply {
    /// The server ran it, affecting this many rows.
    Affected(u64),
    /// The server refused it, for a cause of its own.
    Refused(PortError),
    /// The server refused it because its transaction had already failed.
    Aborted(PortError),
    /// Its bind was refused, so the server was never sent it.
    Unbound(PortError),
    /// Nothing says whether the server ran it.
    Lost(PortError),
    /// It never started, behind a position that was unbound or lost.
    NotStarted,
}

impl Reply {
    /// What `position` establishes, each driver's error read as `failure`
    /// reports it. Only the server's own report of an error that leaves the
    /// session open says that a statement sent to it did not run.
    fn of(
        position: Option<Pipelined<u64>>,
        failure: impl FnOnce(&tokio_postgres::Error) -> PortError,
    ) -> Self {
        let error = match position {
            Some(Pipelined::Answered(Ok(affected))) => return Self::Affected(affected),
            Some(Pipelined::FailedAtStart(refused)) => return Self::Unbound(failure(&refused)),
            None => return Self::NotStarted,
            Some(Pipelined::Answered(Err(error))) => error,
        };
        let read = match error.as_db_error() {
            Some(report) if report.parsed_severity() == Some(Severity::Error) => {
                if *report.code() == SqlState::IN_FAILED_SQL_TRANSACTION {
                    Self::Aborted
                } else {
                    Self::Refused
                }
            }
            _ => Self::Lost,
        };
        read(failure(&error))
    }

    fn never_sent(&self) -> bool {
        matches!(self, Self::Unbound(_) | Self::NotStarted)
    }
}

/// The result `replies` establish, one for each statement presented. The first
/// loss ends what is confirmed, whatever a later statement answered: only the
/// trailing statements never sent are known not to have run.
fn ordered_result(replies: Vec<Reply>) -> OrderedWriteResult {
    let presented = replies.len();
    let unsent_count = replies.iter().rev().take_while(|r| r.never_sent()).count();
    let mut confirmed = Vec::with_capacity(presented);
    let mut failed = false;
    for reply in replies {
        confirmed.push(match reply {
            Reply::Affected(affected) => StatementOutcome::Affected(affected),
            Reply::Aborted(_) if failed => StatementOutcome::NotExecuted,
            Reply::Refused(error) | Reply::Aborted(error) | Reply::Unbound(error) => {
                failed = true;
                StatementOutcome::Failed(error)
            }
            Reply::NotStarted => StatementOutcome::NotExecuted,
            Reply::Lost(error) => {
                return OrderedWriteResult::Interrupted {
                    unconfirmed_count: presented - confirmed.len() - unsent_count,
                    confirmed,
                    unsent_count,
                    error,
                };
            }
        });
    }
    OrderedWriteResult::Complete(confirmed)
}

impl PostgresConnection {
    async fn write_in_order(&self, statements: &[Statement]) -> OrderedWriteResult {
        let positions = match self.execute_in_order(statements).await {
            Ok(positions) => positions,
            Err(error) => {
                return OrderedWriteResult::Interrupted {
                    confirmed: Vec::new(),
                    unconfirmed_count: 0,
                    unsent_count: statements.len(),
                    error,
                };
            }
        };
        // Every one is read, because any may have ended the session.
        let replies = positions
            .into_iter()
            .map(|position| Reply::of(position, |error| self.failure(error)))
            .collect();
        let result = ordered_result(replies);
        if let OrderedWriteResult::Interrupted { .. } = result {
            self.abandoned.store(true, Ordering::SeqCst);
        }
        result
    }
}

impl OrderedWriteTransport for PostgresConnection {
    fn execute_ordered_writes<'a>(&'a self, statements: &'a [Statement]) -> OrderedWriteFuture<'a> {
        Box::pin(self.write_in_order(statements))
    }
}

#[cfg(test)]
mod tests;
