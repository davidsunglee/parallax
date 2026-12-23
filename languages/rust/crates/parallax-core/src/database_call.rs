//! Database calls: the one path every statement takes to a connection, in a
//! transaction attempt or outside one.

use crate::error::{Error, ErrorKind};
use crate::execution_lifecycle::{
    CallEnd, CallParent, DatabaseCallKind, DatabaseCallOutcome, FinishedCall, FinishedCalls,
};
use crate::model::EntityIdentity;
use crate::port::{
    OrderedWriteResult, OrderedWriteTransport, PortConnection, PortFuture, ResultSet, Statement,
    StatementOutcome,
};

/// What a statement answers: its rows, or the count of rows it affected.
pub(crate) trait Answer: Sized {
    fn of<'c>(connection: &'c dyn PortConnection, statement: &'c Statement)
    -> PortFuture<'c, Self>;

    /// What answering this came to for a statement of `kind`.
    fn completed(&self, kind: DatabaseCallKind) -> DatabaseCallOutcome<'static>;
}

impl Answer for Box<dyn ResultSet> {
    fn of<'c>(
        connection: &'c dyn PortConnection,
        statement: &'c Statement,
    ) -> PortFuture<'c, Self> {
        connection.execute_rows(statement)
    }

    fn completed(&self, kind: DatabaseCallKind) -> DatabaseCallOutcome<'static> {
        let returned_rows = self.len() as u64;
        match kind {
            DatabaseCallKind::Read => DatabaseCallOutcome::ReadCompleted { returned_rows },
            DatabaseCallKind::Write => DatabaseCallOutcome::WriteRowsCompleted { returned_rows },
        }
    }
}

impl Answer for u64 {
    fn of<'c>(
        connection: &'c dyn PortConnection,
        statement: &'c Statement,
    ) -> PortFuture<'c, Self> {
        connection.execute_count(statement)
    }

    fn completed(&self, _: DatabaseCallKind) -> DatabaseCallOutcome<'static> {
        DatabaseCallOutcome::WriteCompleted {
            affected_rows: *self,
        }
    }
}

/// What a statement answered, and its Database Call, which finished with that.
pub(crate) struct AnsweredCall<A> {
    pub(crate) answer: Result<A, Error>,
    pub(crate) call: FinishedCall,
}

/// Runs `statement` on `connection`, answering as `A`: a Database Call of
/// `kind` under `parent` that reads or writes the entity `target`.
pub(crate) async fn call<A: Answer>(
    parent: CallParent<'_>,
    target: &EntityIdentity,
    kind: DatabaseCallKind,
    connection: &dyn PortConnection,
    statement: &Statement,
) -> AnsweredCall<A> {
    let mut calls = parent.call(target, kind, statement);
    let answered = A::of(connection, statement).await;
    calls.answered();
    let answer = answered.map_err(Error::from);
    let finished = calls.finished(|_| match &answer {
        Ok(answer) => CallEnd::Settled(answer.completed(kind)),
        Err(failure) => CallEnd::Failed(failure),
    });
    AnsweredCall {
        answer,
        call: finished.at(0),
    }
}

/// Runs `statements`, one or more, on `connection` as one pipeline, each a
/// Database Call under `parent` that reads the entity `target` names for its
/// index.
///
/// # Errors
///
/// The first failure in the order given, and `read-result-integrity-violated`
/// where the port does not answer each statement.
pub(crate) async fn call_pipeline<'m>(
    parent: CallParent<'_>,
    connection: &dyn PortConnection,
    statements: &[Statement],
    target: impl Fn(usize) -> &'m EntityIdentity,
) -> Result<Vec<Box<dyn ResultSet>>, Error> {
    let mut calls = parent.pipeline(statements, target);
    let answered = connection.execute_rows_pipeline(statements).await;
    calls.answered();
    let result = answered
        .map_err(Error::from)
        .and_then(|answers| match answers.len() {
            answered if answered == statements.len() => Ok(answers),
            answered => Err(Error::new(
                ErrorKind::Internal,
                "read-result-integrity-violated",
                format!(
                    "a read pipeline answers {answered} result sets for {} statements",
                    statements.len()
                ),
            )),
        });
    calls.finished(|index| match &result {
        Ok(answers) => CallEnd::Settled(answers[index].completed(DatabaseCallKind::Read)),
        Err(failure) => CallEnd::Failed(failure),
    });
    result
}

/// An ordered write invocation's result, which accounts for exactly the
/// statements presented.
struct RunResult {
    confirmed: Vec<StatementOutcome>,
    /// Each confirmed failure, at the index of its statement.
    failures: Vec<(usize, Error)>,
    unconfirmed_count: usize,
    /// The transport failure that ended the invocation early, if one did.
    interruption: Option<Error>,
}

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
        if let Some(index) = unexplained {
            return Err(integrity(format!(
                "reports statement {index} not executed after no confirmed failure"
            )));
        }
        let (confirmed, unconfirmed_count, interruption) = match result {
            OrderedWriteResult::Complete(confirmed) => (confirmed, 0, None),
            OrderedWriteResult::Interrupted {
                confirmed,
                unconfirmed_count,
                error,
                ..
            } => (confirmed, unconfirmed_count, Some(Error::from(error))),
        };
        let failed = |(index, outcome): (usize, &StatementOutcome)| match outcome {
            StatementOutcome::Failed(error) => Some((index, Error::from(error.clone()))),
            _ => None,
        };
        Ok(Self {
            failures: confirmed.iter().enumerate().filter_map(failed).collect(),
            confirmed,
            unconfirmed_count,
            interruption,
        })
    }

    /// What the statement at `index`, which failed, failed with.
    fn failure(&self, index: usize) -> &Error {
        let mut failures = self.failures.iter();
        let failed = failures.find(|(failed, _)| *failed == index);
        failed.map_or_else(|| unreachable!(), |(_, failure)| failure)
    }

    /// What the call of the statement at `index` finished with.
    fn end(&self, index: usize) -> CallEnd<'_> {
        let unanswered = index.checked_sub(self.confirmed.len());
        let unconfirmed = unanswered.is_some_and(|after| after < self.unconfirmed_count);
        match (self.confirmed.get(index), &self.interruption) {
            (Some(StatementOutcome::Affected(affected)), _) => {
                CallEnd::Settled(affected.completed(DatabaseCallKind::Write))
            }
            (Some(StatementOutcome::Failed(_)), _) => CallEnd::Failed(self.failure(index)),
            (None, Some(interruption)) if unconfirmed => CallEnd::Unconfirmed(interruption),
            _ => CallEnd::Settled(DatabaseCallOutcome::NotExecuted),
        }
    }
}

/// What an ordered write invocation answered, and the Database Call of each of
/// its statements, which finished with that.
pub(crate) struct AnsweredRun {
    result: RunResult,
    calls: FinishedCalls,
}

impl AnsweredRun {
    /// What each statement the result confirms answered, in the order
    /// presented, to the first that failed: one that did not run answers
    /// nothing, and follows a failure.
    pub(crate) fn confirmed(&self) -> impl Iterator<Item = AnsweredCall<u64>> {
        let RunResult {
            confirmed,
            failures,
            ..
        } = &self.result;
        let answered = failures
            .first()
            .map_or(confirmed.len(), |(failed, _)| failed + 1);
        let outcomes = confirmed.iter().take(answered).enumerate();
        outcomes.map(|(index, outcome)| AnsweredCall {
            answer: outcome
                .affected()
                .ok_or_else(|| self.result.failure(index).clone()),
            call: self.calls.at(index),
        })
    }

    /// The transport failure that ended the invocation early, if one did.
    pub(crate) fn interruption(self) -> Option<Error> {
        self.result.interruption
    }
}

/// Presents `statements`, one or more, to `transport` in one invocation, each a
/// Database Call under `parent` that writes the entity `target` names for its
/// index.
///
/// # Errors
///
/// `write-result-integrity-violated` where the result contradicts the
/// statements presented. A failure the result reports is the caller's to rank.
pub(crate) async fn call_run<'m>(
    parent: CallParent<'_>,
    transport: &dyn OrderedWriteTransport,
    statements: &[Statement],
    target: impl Fn(usize) -> &'m EntityIdentity,
) -> Result<AnsweredRun, Error> {
    let mut calls = parent.ordered_writes(statements, target);
    let answered = transport.execute_ordered_writes(statements).await;
    calls.answered();
    let result = RunResult::of(answered, statements.len());
    let calls = calls.finished(|index| match &result {
        Ok(result) => result.end(index),
        Err(malformed) => CallEnd::Unconfirmed(malformed),
    });
    result.map(|result| AnsweredRun { result, calls })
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
