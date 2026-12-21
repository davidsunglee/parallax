use std::sync::Arc;

use parallax_core::{ConnectionSource, PortConnection, PortFuture, TxnMode};

use crate::pool::Pool;
use crate::role::PostgresRole;

/// Leases the writer's connections under the login its pool dials with, or
/// under a role that login takes for each lease.
pub(crate) struct PostgresConnectionSource {
    writer: Arc<Pool>,
    /// The statement that takes the role, spelled once.
    set_role: Option<String>,
}

impl PostgresConnectionSource {
    pub(crate) fn new(writer: Arc<Pool>, role: Option<&PostgresRole>) -> Self {
        Self {
            writer,
            set_role: role.map(PostgresRole::set_role),
        }
    }
}

impl ConnectionSource for PostgresConnectionSource {
    fn acquire(&self, transaction: Option<TxnMode>) -> PortFuture<'_, Box<dyn PortConnection>> {
        Box::pin(async move {
            let deadline = self.writer.deadline();
            self.writer
                .acquire_set_up(deadline, self.set_role.as_deref(), transaction)
                .await
                .map(|lease| Box::new(lease) as Box<dyn PortConnection>)
        })
    }
}
