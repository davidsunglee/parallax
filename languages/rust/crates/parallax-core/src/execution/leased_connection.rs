use std::future::Future;
use std::mem;

use crate::error::Error;
use crate::execution_lifecycle::{ConnectionHold, ReleaseActivity};
use crate::port::{PortConnection, TransactionEnd};

/// A connection the engine leased for one use, and its hold. Dropping it
/// releases it.
pub(super) struct LeasedConnection {
    connection: HeldConnection,
    hold: ConnectionHold,
}

/// A connection that is given back however its lease ends, even by a handler
/// that panics on being told of the release.
struct HeldConnection(Option<Box<dyn PortConnection>>);

impl HeldConnection {
    fn take(&mut self) -> Box<dyn PortConnection> {
        self.0.take().unwrap_or_else(|| unreachable!())
    }
}

impl Drop for HeldConnection {
    fn drop(&mut self) {
        if let Some(connection) = self.0.take() {
            drop(connection.release());
        }
    }
}

impl LeasedConnection {
    pub(super) fn new(connection: Box<dyn PortConnection>, hold: ConnectionHold) -> Self {
        Self {
            connection: HeldConnection(Some(connection)),
            hold,
        }
    }

    pub(super) fn connection(&self) -> &dyn PortConnection {
        let connection = self.connection.0.as_ref();
        connection.unwrap_or_else(|| unreachable!()).as_ref()
    }

    fn start_release(&mut self) -> ReleaseActivity {
        let hold = mem::replace(&mut self.hold, ConnectionHold::unobserved());
        let connection = &mut self.connection;
        hold.release(|| connection.take().release())
    }

    /// Hands the connection back. An operation nobody observes waits on
    /// nothing, and its release reports what it meets by itself.
    pub(super) async fn release(mut self) {
        self.start_release().await;
    }

    /// Ends the open transaction as `end` asks and releases the connection,
    /// which starts now and completes whether or not the future is polled.
    /// The future answers how the transaction ended, without waiting on the
    /// release.
    pub(super) fn finish(
        mut self,
        end: TransactionEnd,
    ) -> impl Future<Output = Result<(), Error>> + Send + 'static {
        let finishing = self.connection.take().finish(end);
        async move { finishing.await.result.map_err(Error::from) }
    }
}

impl Drop for LeasedConnection {
    fn drop(&mut self) {
        if self.connection.0.is_some() {
            drop(self.start_release());
        }
    }
}
