//! A loopback relay a test places in front of the server, to hold a live
//! session's bytes back where a server would never delay them.

use std::io;
use std::net::{Ipv4Addr, SocketAddr};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::watch;
use tokio::task::{AbortHandle, JoinSet};
use tokio::time::timeout;

use crate::failed;

/// How long a test waits for the bytes it asked the relay to stall at.
const STALL_BUDGET: Duration = Duration::from_secs(10);

/// What a client asks for TLS with before it says anything else.
pub(crate) const TLS_REQUEST: [u8; 8] = [0, 0, 0, 8, 4, 210, 22, 47];

/// How a connection through a relay began.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Opening {
    /// With a request for TLS.
    Tls,
    /// With a login or a cancellation in the clear.
    Plaintext,
}

#[derive(Debug, Default)]
struct Gate {
    refusing: bool,
    stalled: bool,
    stall_at: Option<&'static str>,
}

impl Gate {
    /// Stalls where `bytes` hold the text asked for, answering whether they
    /// did.
    fn meets(&mut self, bytes: &[u8]) -> bool {
        let met = self.stall_at.is_some_and(|text| {
            bytes
                .windows(text.len())
                .any(|part| part == text.as_bytes())
        });
        if met {
            self.stalled = true;
            self.stall_at = None;
        }
        met
    }
}

/// An address on this host that carries each connection's bytes to the server
/// and back until told to stall or to refuse. Dropping it ends every connection
/// through it.
#[derive(Debug)]
pub struct TcpRelay {
    pub(crate) address: SocketAddr,
    gate: Arc<watch::Sender<Gate>>,
    openings: Arc<Mutex<Vec<Opening>>>,
    accepting: AbortHandle,
}

impl TcpRelay {
    pub(crate) async fn open(server: SocketAddr) -> Self {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
            .await
            .unwrap_or_else(|error| failed("the relay has no address to listen on", error));
        let address = listener
            .local_addr()
            .unwrap_or_else(|error| failed("the relay's address is unknown", error));
        let gate = Arc::new(watch::Sender::new(Gate::default()));
        let shared = Arc::clone(&gate);
        let openings = Arc::default();
        let opened = Arc::clone(&openings);
        let accepting = tokio::spawn(async move {
            let mut sessions = JoinSet::new();
            while let Ok((client, _)) = listener.accept().await {
                if !shared.borrow().refusing {
                    sessions.spawn(relay_session(
                        client,
                        server,
                        Arc::clone(&shared),
                        Arc::clone(&opened),
                    ));
                }
            }
        })
        .abort_handle();
        Self {
            address,
            gate,
            openings,
            accepting,
        }
    }

    /// Closes each new connection unanswered, as an address without a server
    /// behind it does, and leaves the open ones alone.
    pub fn refuse(&self) {
        self.gate.send_modify(|gate| gate.refusing = true);
    }

    /// Stops carrying every connection's bytes, both ways, once a client
    /// sends `text`, which the server does not receive.
    pub fn stall_at(&self, text: &'static str) {
        self.gate.send_modify(|gate| gate.stall_at = Some(text));
    }

    /// Waits until the bytes [`Self::stall_at`] names have stalled the relay,
    /// failing the test after ten seconds.
    pub async fn stalled(&self) {
        let mut gate = self.gate.subscribe();
        if timeout(STALL_BUDGET, gate.wait_for(|gate| gate.stalled))
            .await
            .is_err()
        {
            failed("the relay never stalled", self.address);
        }
    }

    /// How each connection carried so far began, in the order they did.
    #[must_use]
    pub fn openings(&self) -> Vec<Opening> {
        self.openings
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// Accepts connections and carries bytes again, those held back first.
    pub fn resume(&self) {
        self.gate.send_replace(Gate::default());
    }
}

impl Drop for TcpRelay {
    fn drop(&mut self) {
        self.accepting.abort();
    }
}

/// Carries one connection until either end closes it.
async fn relay_session(
    mut client: TcpStream,
    server: SocketAddr,
    gate: Arc<watch::Sender<Gate>>,
    openings: Arc<Mutex<Vec<Opening>>>,
) -> io::Result<()> {
    let mut server = TcpStream::connect(server).await?;
    let mut begun = [0; TLS_REQUEST.len()];
    if client.peek(&mut begun).await? == 0 {
        return Ok(());
    }
    let opening = if begun == TLS_REQUEST {
        Opening::Tls
    } else {
        Opening::Plaintext
    };
    openings
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .push(opening);
    let (from_client, to_client) = client.split();
    let (from_server, to_server) = server.split();
    tokio::select! {
        sent = carry(from_client, to_server, &gate) => sent,
        answered = carry(from_server, to_client, &gate) => answered,
    }
}

async fn carry(
    mut from: impl AsyncRead + Unpin,
    mut to: impl AsyncWrite + Unpin,
    gate: &watch::Sender<Gate>,
) -> io::Result<()> {
    let mut buffer = vec![0; 16 * 1024];
    loop {
        let read = from.read(&mut buffer).await?;
        let bytes = &buffer[..read];
        if bytes.is_empty() {
            return Ok(());
        }
        gate.send_if_modified(|gate| gate.meets(bytes));
        drop(gate.subscribe().wait_for(|gate| !gate.stalled).await);
        to.write_all(bytes).await?;
    }
}
