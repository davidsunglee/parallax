use std::sync::Arc;

use parallax_core::{ConnectionSource, PortConnection, PortError, PortFuture, TxnMode};

use crate::pool::Pool;

/// Leases the writer's connections under the login its pool dials with.
pub(crate) struct PostgresConnectionSource {
    writer: Arc<Pool>,
}

impl PostgresConnectionSource {
    pub(crate) fn new(writer: Arc<Pool>) -> Self {
        Self { writer }
    }
}

impl ConnectionSource for PostgresConnectionSource {
    fn acquire(&self, transaction: Option<TxnMode>) -> PortFuture<'_, Box<dyn PortConnection>> {
        Box::pin(async move {
            let deadline = self.writer.deadline();
            let lease = match transaction {
                None => self
                    .writer
                    .acquire(deadline)
                    .await
                    .map_err(PortError::Acquisition),
                Some(mode) => self.writer.acquire_in_transaction(deadline, mode).await,
            }?;
            Ok(Box::new(lease) as Box<dyn PortConnection>)
        })
    }
}
