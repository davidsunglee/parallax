//! Database calls: the one path every statement takes to a connection, in a
//! transaction attempt or outside one.

use crate::error::{Error, ErrorKind};
use crate::port::{
    OrderedWriteResult, OrderedWriteTransport, PortConnection, PortError, PortFuture, ResultSet,
    Statement, StatementOutcome,
};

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

/// Runs `statements`, one or more, on `connection` as one pipeline.
///
/// # Errors
///
/// The first failure in the order given.
pub(crate) async fn call_pipeline(
    connection: &dyn PortConnection,
    statements: &[Statement],
) -> Result<Vec<Box<dyn ResultSet>>, Error> {
    connection
        .execute_rows_pipeline(statements)
        .await
        .map_err(Error::from)
}

/// An ordered write invocation's result, which accounts for exactly the
/// statements presented.
pub(crate) struct RunResult(OrderedWriteResult);

impl RunResult {
    /// `result`, once the whole of it is checked against the `presented`
    /// statements.
    fn of(result: OrderedWriteResult, presented: usize) -> Result<Self, Error> {
        let integrity =
            |problem: String| integrity_violation(&format!("an ordered write result {problem}"));
        let outcomes = result.confirmed_outcomes();
        let confirmed = outcomes.len();
        match &result {
            OrderedWriteResult::Complete(_) if confirmed != presented => {
                return Err(integrity(format!(
                    "answers {confirmed} outcomes for {presented} statements"
                )));
            }
            OrderedWriteResult::Interrupted {
                unconfirmed_count,
                unsent_count,
                ..
            } if confirmed
                .checked_add(*unconfirmed_count)
                .and_then(|attempted| attempted.checked_add(*unsent_count))
                != Some(presented) =>
            {
                return Err(integrity(format!(
                    "divides {presented} statements into {confirmed} confirmed, \
                     {unconfirmed_count} unconfirmed and {unsent_count} unsent"
                )));
            }
            _ => {}
        }
        let unexplained = outcomes
            .iter()
            .position(|outcome| outcome.affected().is_none())
            .filter(|&index| matches!(outcomes[index], StatementOutcome::NotExecuted));
        match unexplained {
            Some(index) => Err(integrity(format!(
                "reports statement {index} not executed after no confirmed failure"
            ))),
            None => Ok(Self(result)),
        }
    }

    /// The outcomes the result confirms, in the order presented.
    pub(crate) fn confirmed_outcomes(&self) -> &[StatementOutcome] {
        self.0.confirmed_outcomes()
    }

    /// The transport failure that ended the invocation early, if one did.
    pub(crate) fn interruption_error(&self) -> Option<&PortError> {
        match &self.0 {
            OrderedWriteResult::Complete(_) => None,
            OrderedWriteResult::Interrupted { error, .. } => Some(error),
        }
    }
}

/// Presents `statements`, one or more, to `transport` in one invocation.
///
/// # Errors
///
/// `write-result-integrity-violated` where the result contradicts the
/// statements presented. A failure the result reports is the caller's to rank.
pub(crate) async fn call_run(
    transport: &dyn OrderedWriteTransport,
    statements: &[Statement],
) -> Result<RunResult, Error> {
    let result = transport.execute_ordered_writes(statements).await;
    RunResult::of(result, statements.len())
}

/// The refusal of a result whose adapter broke the port's contract: `problem`
/// tells it by positions and counts alone.
pub(crate) fn integrity_violation(problem: &str) -> Error {
    Error::new(
        ErrorKind::Internal,
        "write-result-integrity-violated",
        problem.to_owned(),
    )
}
