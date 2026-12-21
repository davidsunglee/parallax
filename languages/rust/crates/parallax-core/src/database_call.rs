//! Database calls: the one path every statement takes to a connection, in a
//! transaction attempt or outside one.

use crate::error::Error;
use crate::port::{PortConnection, PortFuture, ResultSet, Statement};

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
