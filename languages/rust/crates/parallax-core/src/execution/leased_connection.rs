use std::future::Future;
use std::mem;

use crate::error::Error;
use crate::execution_lifecycle::{AcquisitionActivity, ConnectionHold, ReleaseActivity};
use crate::port::{PortConnection, RoutedConnection, TransactionEnd};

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
    /// The lease of `routed`, which `acquisition` was granted.
    pub(super) fn granted(mut acquisition: AcquisitionActivity, routed: RoutedConnection) -> Self {
        let leased = Self {
            connection: HeldConnection(Some(routed.connection)),
            hold: acquisition.hold(),
        };
        acquisition.acquired(routed.selection);
        leased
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
    /// release. A connection whose future is dropped is still given back, and
    /// its release is then told as one not awaited.
    pub(super) fn finish(
        mut self,
        end: TransactionEnd,
    ) -> impl Future<Output = (Result<(), Error>, ReleaseActivity)> + Send + 'static {
        let hold = mem::replace(&mut self.hold, ConnectionHold::unobserved());
        let finishing = self.connection.take().finish(end);
        async move {
            let ended = finishing.await;
            let release = hold.release(|| ended.release);
            (ended.result.map_err(Error::from), release)
        }
    }
}

impl Drop for LeasedConnection {
    fn drop(&mut self) {
        if self.connection.0.is_some() {
            drop(self.start_release());
        }
    }
}
