use std::future::Future;

use crate::error::Error;
use crate::port::{PortConnection, TransactionEnd};

/// A connection the engine leased for one use. Dropping it releases it.
pub(super) struct LeasedConnection(Box<dyn PortConnection>);

impl LeasedConnection {
    pub(super) fn new(connection: Box<dyn PortConnection>) -> Self {
        Self(connection)
    }

    pub(super) fn connection(&self) -> &dyn PortConnection {
        self.0.as_ref()
    }

    /// Hands the connection back. What its release establishes concerns the
    /// pool alone, and no caller waits on it.
    pub(super) fn release(self) {
        drop(self.0.release());
    }

    /// Ends the open transaction as `end` asks and releases the connection,
    /// which starts now and completes whether or not the future is polled.
    /// The future answers how the transaction ended, without waiting on the
    /// release.
    pub(super) fn finish(
        self,
        end: TransactionEnd,
    ) -> impl Future<Output = Result<(), Error>> + Send + 'static {
        let finishing = self.0.finish(end);
        async move { finishing.await.map(drop).map_err(Error::from) }
    }
}
