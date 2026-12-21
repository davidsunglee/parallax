//! The one path every prepared statement takes to the server, alone or in a
//! pipeline.

use std::future::{Future, poll_fn};
use std::pin::Pin;
use std::slice;
use std::sync::Arc;
use std::task::Poll;

use parallax_core::{PortError, ResultSet, Statement};
use tokio_postgres::Client;
use tokio_postgres::types::ToSql;

use super::PostgresConnection;
use crate::codec::{Parameter, Rows, driver_sql, refuses_bind};

/// What a prepared statement answers: its rows, or the count of rows it
/// affected.
pub(super) trait Answer: Sized {
    fn of(
        client: &Client,
        prepared: &tokio_postgres::Statement,
        parameters: &[&(dyn ToSql + Sync)],
    ) -> impl Future<Output = Result<Self, tokio_postgres::Error>> + Send;
}

impl Answer for Box<dyn ResultSet> {
    async fn of(
        client: &Client,
        prepared: &tokio_postgres::Statement,
        parameters: &[&(dyn ToSql + Sync)],
    ) -> Result<Self, tokio_postgres::Error> {
        let rows = client.query(prepared, parameters).await?;
        Ok(Box::new(Rows::from(rows)))
    }
}

impl Answer for u64 {
    async fn of(
        client: &Client,
        prepared: &tokio_postgres::Statement,
        parameters: &[&(dyn ToSql + Sync)],
    ) -> Result<Self, tokio_postgres::Error> {
        client.execute(prepared, parameters).await
    }
}

/// What became of the work at one position of a pipeline.
enum Pipelined<T> {
    /// The work ended in any other way. A failure without the server's report
    /// leaves open what the server did of it.
    Answered(Result<T, tokio_postgres::Error>),
    /// A refused bind failed the work before the server was sent it.
    FailedAtStart(tokio_postgres::Error),
}

impl<T> Pipelined<T> {
    fn of(outcome: Result<T, tokio_postgres::Error>) -> Self {
        match outcome {
            Err(error) if refuses_bind(&error) => Self::FailedAtStart(error),
            answered => Self::Answered(answered),
        }
    }

    fn outcome(self) -> Result<T, tokio_postgres::Error> {
        match self {
            Self::Answered(outcome) => outcome,
            Self::FailedAtStart(refused) => Err(refused),
        }
    }
}

/// What becomes of each of `work`, all polled in order at every poll until the
/// last has ended, whatever another met. The driver sends a request as it is
/// first polled, so those that need no answer first go out together and in
/// order.
async fn pipelined<T, F>(work: impl IntoIterator<Item = F>) -> Vec<Pipelined<T>>
where
    F: Future<Output = Result<T, tokio_postgres::Error>>,
{
    let mut pending: Vec<Option<Pin<Box<F>>>> = work
        .into_iter()
        .map(|future| Some(Box::pin(future)))
        .collect();
    let mut ended: Vec<Option<Pipelined<T>>> = pending.iter().map(|_| None).collect();
    poll_fn(|context| {
        for (slot, end) in pending.iter_mut().zip(&mut ended) {
            if let Some(future) = slot
                && let Poll::Ready(outcome) = future.as_mut().poll(context)
            {
                *end = Some(Pipelined::of(outcome));
                *slot = None;
            }
        }
        if pending.iter().all(Option::is_none) {
            Poll::Ready(())
        } else {
            Poll::Pending
        }
    })
    .await;
    ended
        .into_iter()
        .map(|end| end.unwrap_or_else(|| unreachable!()))
        .collect()
}

/// A statement's binds in the driver's form.
struct Parameters<'s>(Vec<Parameter<'s>>);

impl<'s> Parameters<'s> {
    fn of(statement: &'s Statement) -> Self {
        Self(statement.binds().iter().map(Parameter::of).collect())
    }

    fn as_driver(&self) -> Vec<&(dyn ToSql + Sync)> {
        self.0
            .iter()
            .map(|parameter| parameter as &(dyn ToSql + Sync))
            .collect()
    }
}

impl PostgresConnection {
    /// The server-side statement for `sql`, prepared on the first use of its
    /// text on this connection.
    async fn prepared(
        &self,
        sql: &Arc<str>,
    ) -> Result<Arc<tokio_postgres::Statement>, tokio_postgres::Error> {
        let prepared = &self.checkout().physical().prepared;
        if let Some(statement) = prepared.get(sql) {
            return Ok(statement);
        }
        let statement = self.client().prepare(&driver_sql(sql)).await?;
        Ok(prepared.insert(Arc::clone(sql), statement))
    }

    async fn prepared_and_executed<A: Answer>(
        &self,
        statement: &Statement,
    ) -> Result<A, tokio_postgres::Error> {
        let prepared = self.prepared(statement.sql()).await?;
        let parameters = Parameters::of(statement);
        A::of(self.client(), &prepared, &parameters.as_driver()).await
    }

    /// What each of `statements` answers, in order, each prepared and executed
    /// without waiting for another.
    ///
    /// # Errors
    ///
    /// The first failure in the order given, whichever the server met first.
    pub(super) async fn execute_statements<A: Answer>(
        &self,
        statements: &[Statement],
    ) -> Result<Vec<A>, PortError> {
        let work = statements
            .iter()
            .map(|statement| self.prepared_and_executed(statement));
        let positions = self.in_flight(pipelined(work)).await;
        // Each is reported before the first failure is taken, because a later
        // one may have ended the session.
        let answers: Vec<_> = positions
            .into_iter()
            .map(|position| self.reported(position.outcome()))
            .collect();
        answers.into_iter().collect()
    }

    /// What `statement` answers alone.
    pub(super) async fn execute_statement<A: Answer>(
        &self,
        statement: &Statement,
    ) -> Result<A, PortError> {
        let mut answers = self.execute_statements(slice::from_ref(statement)).await?;
        Ok(answers.pop().unwrap_or_else(|| unreachable!()))
    }
}

#[cfg(test)]
mod tests;
