//! Database calls: the one path every statement takes to a connection, in a
//! transaction attempt or outside one.

use std::future::poll_fn;
use std::task::Poll;

use crate::error::Error;
use crate::port::{PortConnection, PortError, PortFuture, ResultSet, Statement};

/// What a statement answers: its rows, or the count of rows it affected.
pub(crate) trait Answer: Sized {
    fn of<'c>(connection: &'c dyn PortConnection, statement: &'c Statement)
    -> PortFuture<'c, Self>;
}

impl Answer for Box<dyn ResultSet> {
    fn of<'c>(
        connection: &'c dyn PortConnection,
        statement: &'c Statement,
    ) -> PortFuture<'c, Self> {
        connection.execute_rows(statement)
    }
}

impl Answer for u64 {
    fn of<'c>(
        connection: &'c dyn PortConnection,
        statement: &'c Statement,
    ) -> PortFuture<'c, Self> {
        connection.execute_count(statement)
    }
}

/// Runs `statement` on `connection`, answering as `A`.
pub(crate) async fn call<A: Answer>(
    connection: &dyn PortConnection,
    statement: &Statement,
) -> Result<A, Error> {
    A::of(connection, statement).await.map_err(Error::from)
}

/// Runs `statements` on `connection`, polled together so that it pipelines
/// them in their order, each running to its answer whatever another meets.
///
/// # Errors
///
/// The first failure in the order given.
pub(crate) async fn call_pipeline(
    connection: &dyn PortConnection,
    statements: &[Statement],
) -> Result<Vec<Box<dyn ResultSet>>, Error> {
    together(
        statements
            .iter()
            .map(|statement| connection.execute_rows(statement))
            .collect(),
    )
    .await
    .into_iter()
    .map(|answer| answer.map_err(Error::from))
    .collect()
}

/// The answers of `futures`, each polled in turn until all have answered.
async fn together<T>(futures: Vec<PortFuture<'_, T>>) -> Vec<Result<T, PortError>> {
    let mut pending: Vec<Option<PortFuture<'_, T>>> = futures.into_iter().map(Some).collect();
    let mut answers: Vec<Option<Result<T, PortError>>> = pending.iter().map(|_| None).collect();
    poll_fn(|context| {
        let mut waiting = false;
        for (future, answer) in pending.iter_mut().zip(answers.iter_mut()) {
            if let Some(polled) = future {
                match polled.as_mut().poll(context) {
                    Poll::Ready(answered) => {
                        *answer = Some(answered);
                        *future = None;
                    }
                    Poll::Pending => waiting = true,
                }
            }
        }
        if waiting {
            Poll::Pending
        } else {
            Poll::Ready(())
        }
    })
    .await;
    answers
        .into_iter()
        .map(|answer| answer.unwrap_or_else(|| unreachable!()))
        .collect()
}
