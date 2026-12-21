//! The one path every prepared statement takes to the server, alone or in a
//! pipeline.

use std::collections::{HashMap, HashSet};
use std::future::{Future, poll_fn};
use std::pin::Pin;
use std::slice;
use std::sync::Arc;
use std::task::Poll;

use parallax_core::{PortError, ResultSet, Statement};
use tokio_postgres::Client;
use tokio_postgres::types::ToSql;

use super::{PostgresConnection, ends_session};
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
pub(super) enum Pipelined<T> {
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

    /// Whether nothing after this position may start where order matters: its
    /// bind was refused, or it found the session over.
    fn stops_an_order(&self) -> bool {
        match self {
            Self::Answered(outcome) => outcome.as_ref().is_err_and(ends_session),
            Self::FailedAtStart(_) => true,
        }
    }

    fn outcome(self) -> Result<T, tokio_postgres::Error> {
        match self {
            Self::Answered(outcome) => outcome,
            Self::FailedAtStart(refused) => Err(refused),
        }
    }
}

/// Which positions of a pipeline start.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Schedule {
    /// Every one, whatever another met.
    Independent,
    /// Each until one is known, as it starts, to stop those after it.
    Ordered,
}

/// What becomes of each of `work`, all polled in order at every poll until the
/// last that `schedule` started has ended, and `None` of any it did not start.
/// The driver sends a request as it is first polled, so those that need no
/// answer first go out together and in order.
pub(super) async fn pipelined<T, F>(
    schedule: Schedule,
    work: impl IntoIterator<Item = F>,
) -> Vec<Option<Pipelined<T>>>
where
    F: Future<Output = Result<T, tokio_postgres::Error>>,
{
    let mut pending: Vec<Option<Pin<Box<F>>>> = work
        .into_iter()
        .map(|future| Some(Box::pin(future)))
        .collect();
    let mut ended: Vec<Option<Pipelined<T>>> = pending.iter().map(|_| None).collect();
    // The first poll starts every position that ever starts.
    let mut starting = true;
    poll_fn(|context| {
        let mut stopped = false;
        for (slot, end) in pending.iter_mut().zip(&mut ended) {
            if stopped {
                *slot = None;
            } else if let Some(future) = slot
                && let Poll::Ready(outcome) = future.as_mut().poll(context)
            {
                let outcome = Pipelined::of(outcome);
                stopped = starting && schedule == Schedule::Ordered && outcome.stops_an_order();
                *end = Some(outcome);
                *slot = None;
            }
        }
        starting = false;
        if pending.iter().all(Option::is_none) {
            Poll::Ready(())
        } else {
            Poll::Pending
        }
    })
    .await;
    ended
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

    /// What `statement` answers, executed as `prepared`.
    async fn executed<A: Answer>(
        &self,
        prepared: &tokio_postgres::Statement,
        statement: &Statement,
    ) -> Result<A, tokio_postgres::Error> {
        let parameters = Parameters::of(statement);
        A::of(self.client(), prepared, &parameters.as_driver()).await
    }

    async fn prepared_and_executed<A: Answer>(
        &self,
        statement: &Statement,
    ) -> Result<A, tokio_postgres::Error> {
        let prepared = self.prepared(statement.sql()).await?;
        self.executed(&prepared, statement).await
    }

    /// What each of `positions`, which all started, answered.
    ///
    /// # Errors
    ///
    /// The first failure in their order, once every one is reported, because a
    /// later one may have ended the session.
    fn answers<T>(&self, positions: Vec<Option<Pipelined<T>>>) -> Result<Vec<T>, PortError> {
        let answers: Vec<_> = positions
            .into_iter()
            .map(|position| position.unwrap_or_else(|| unreachable!()))
            .map(|position| self.reported(position.outcome()))
            .collect();
        answers.into_iter().collect()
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
        let positions = self.in_flight(pipelined(Schedule::Independent, work)).await;
        self.answers(positions)
    }

    /// What became of each of `statements`, executed in the order given, and
    /// `None` of any that never started. Each distinct text is prepared before
    /// the first executes, so no statement already prepared overtakes one that
    /// was not, and stays prepared until the last has ended, however few the
    /// connection keeps.
    ///
    /// # Errors
    ///
    /// The first preparation to fail, in which case none was executed.
    pub(super) async fn execute_in_order<A: Answer>(
        &self,
        statements: &[Statement],
    ) -> Result<Vec<Option<Pipelined<A>>>, PortError> {
        self.in_flight(async {
            let mut met = HashSet::new();
            let distinct: Vec<&Arc<str>> = statements
                .iter()
                .map(Statement::sql)
                .filter(|sql| met.insert(*sql))
                .collect();
            let preparing = distinct.iter().map(|sql| self.prepared(sql));
            let handles = self.answers(pipelined(Schedule::Independent, preparing).await)?;
            let prepared: HashMap<_, _> = distinct.into_iter().zip(handles).collect();
            let executing = statements
                .iter()
                .map(|statement| self.executed(&prepared[statement.sql()], statement));
            Ok(pipelined(Schedule::Ordered, executing).await)
        })
        .await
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
