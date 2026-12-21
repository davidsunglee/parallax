//! Whether an endpoint's connections, and the requests that cancel their
//! statements, run over verified TLS or in plaintext, and the TLS they use.

use std::error::Error as _;
use std::fmt;
use std::io;
use std::pin::Pin;
use std::sync::Arc;

use parallax_core::{ConfigurationError, Error, Password, PortError};
use rustls::client::Resumption;
use rustls::crypto::aws_lc_rs;
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, InvalidDnsNameError};
use rustls::{ClientConfig, RootCertStore};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio_postgres::config::{SslMode, SslNegotiation};
use tokio_postgres::tls::{MakeTlsConnect, TlsConnect};
use tokio_postgres::{Client, Config, NoTls, Socket};
use tokio_postgres_rustls::MakeRustlsConnect;

/// Postgres's own name in TLS. A server refuses a connection that opens with
/// TLS and does not state it.
const PROTOCOL: &[u8] = b"postgresql";

/// The message that asks a server for TLS: its length, then its code.
const TLS_REQUEST: [u8; 8] = [0, 0, 0, 8, 4, 210, 22, 47];
/// The server's one-byte agreement to it.
const TLS_AGREED: [u8; 1] = *b"S";

/// The root certificates an endpoint verifies its server by, read once and
/// shared by every clone.
#[derive(Clone)]
pub struct RootCertificates(MakeRustlsConnect);

impl RootCertificates {
    /// Every certificate in `pem`, such as the bundle an authority or a cloud
    /// provider publishes. A PEM section of any other kind is passed over.
    ///
    /// # Errors
    ///
    /// A [`Usage`](parallax_core::ErrorKind::Usage) error coded
    /// `database-configuration-invalid` where `pem` holds no certificate, or
    /// one that cannot be read.
    pub fn from_pem(pem: &[u8]) -> Result<Self, Error> {
        let refused =
            |reason| Error::from(PortError::Configuration(ConfigurationError::new(reason)));
        let mut roots = RootCertStore::empty();
        for certificate in CertificateDer::pem_slice_iter(pem) {
            certificate
                .ok()
                .and_then(|certificate| roots.add(certificate).ok())
                .ok_or_else(|| refused("a root certificate cannot be read"))?;
        }
        if roots.is_empty() {
            return Err(refused("the root certificates hold no certificate"));
        }
        Ok(Self(MakeRustlsConnect::new(verifying(roots))))
    }
}

impl fmt::Debug for RootCertificates {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("RootCertificates(..)")
    }
}

/// TLS that verifies the server's certificate against `roots`, and its name, on
/// every connection. The cryptography is named here, so that no choice an
/// application makes for the whole process reaches it, or is made for it.
fn verifying(roots: RootCertStore) -> ClientConfig {
    let builder = ClientConfig::builder_with_provider(Arc::new(aws_lc_rs::default_provider()))
        .with_safe_default_protocol_versions();
    let builder = builder.unwrap_or_else(|_| unreachable!());
    let mut config = builder.with_root_certificates(roots).with_no_client_auth();
    config.alpn_protocols = vec![PROTOCOL.to_vec()];
    // A resumed session presents no certificate to verify.
    config.resumption = Resumption::disabled();
    config
}

/// Told of each server that TLS refuses, as the refusal is met. The driver goes
/// on to its next address and reports only what the last one met.
pub(crate) type OnRefusal<'d> = &'d (dyn Fn(&io::Error) + Send + Sync);

/// Why no handshake began with a server that was reached.
#[derive(Debug)]
struct NoHandshake(&'static str);

impl fmt::Display for NoHandshake {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.0)
    }
}

impl std::error::Error for NoHandshake {}

/// `tls`, reporting each server it refuses. It asks the server for TLS itself
/// where `negotiation` says to: the driver, asking, would call no connector for
/// a server that declines.
struct Reporting<'d, T> {
    tls: T,
    negotiation: SslNegotiation,
    on_refusal: OnRefusal<'d>,
}

type Handshake = <MakeRustlsConnect as MakeTlsConnect<Socket>>::TlsConnect;
type Encrypted = <MakeRustlsConnect as MakeTlsConnect<Socket>>::Stream;

impl<'d> MakeTlsConnect<Socket> for Reporting<'d, MakeRustlsConnect> {
    type Stream = Encrypted;
    type TlsConnect = Reporting<'d, Handshake>;
    type Error = io::Error;

    /// Refuses a server without a host name here, where the driver would
    /// refuse it without calling [`TlsConnect::connect`].
    fn make_tls_connect(&mut self, host: &str) -> io::Result<Self::TlsConnect> {
        if host.is_empty() {
            let unnamed = io::Error::other(NoHandshake("no host name to verify the server by"));
            (self.on_refusal)(&unnamed);
            return Err(unnamed);
        }
        let Ok(tls) = MakeTlsConnect::<Socket>::make_tls_connect(&mut self.tls, host);
        Ok(Reporting {
            tls,
            negotiation: self.negotiation,
            on_refusal: self.on_refusal,
        })
    }
}

impl<'d> TlsConnect<Socket> for Reporting<'d, Handshake> {
    type Stream = Encrypted;
    type Error = io::Error;
    type Future = Pin<Box<dyn Future<Output = io::Result<Encrypted>> + Send + 'd>>;

    fn connect(self, socket: Socket) -> Self::Future {
        Box::pin(async move {
            let encrypted = encrypt(self.tls, self.negotiation, socket).await;
            encrypted.inspect_err(|error| {
                if is_refusal(error) {
                    (self.on_refusal)(error);
                }
            })
        })
    }
}

async fn encrypt(
    tls: Handshake,
    negotiation: SslNegotiation,
    mut socket: Socket,
) -> io::Result<Encrypted> {
    if negotiation == SslNegotiation::Postgres {
        request_tls(&mut socket).await?;
    }
    tls.connect(socket).await
}

/// Asks the server behind `socket` for TLS, leaving the handshake to follow.
async fn request_tls(socket: &mut Socket) -> io::Result<()> {
    socket.write_all(&TLS_REQUEST).await?;
    let mut answer = [0; 1];
    socket.read_exact(&mut answer).await?;
    (answer == TLS_AGREED)
        .then_some(())
        .ok_or_else(|| io::Error::other(NoHandshake("server does not support TLS")))
}

/// The driver's half of a connection, which owns the socket and carries the
/// session for as long as it is polled.
pub(crate) type Socketed = Pin<Box<dyn Future<Output = Result<(), tokio_postgres::Error>> + Send>>;

/// How an endpoint's server is reached: where it is, and what it is trusted by.
pub(crate) struct Transport {
    config: Config,
    trusted: Option<RootCertificates>,
    /// How TLS begins, which the driver leaves to [`Reporting`].
    negotiation: SslNegotiation,
}

impl Transport {
    /// The transport of `config`, over TLS verified by `trusted` where that is
    /// given and in plaintext otherwise. The driver's own default, which would
    /// go on in plaintext where the server declines TLS, is never used.
    ///
    /// # Errors
    ///
    /// `config` states an `sslmode` that contradicts `trusted`.
    pub(crate) fn new(
        mut config: Config,
        trusted: Option<RootCertificates>,
    ) -> Result<Self, ConfigurationError> {
        let mode = match (&trusted, config.get_ssl_mode()) {
            (Some(_), SslMode::Disable) => Err(ConfigurationError::new(
                "sslmode=disable refuses the TLS that the endpoint's root_certificates require",
            )),
            (Some(_), _) => Ok(SslMode::Require),
            (None, SslMode::Disable | SslMode::Prefer) => Ok(SslMode::Disable),
            (None, _) => Err(ConfigurationError::new(
                "TLS needs the endpoint's root_certificates, which verify its server",
            )),
        }?;
        let negotiation = config.get_ssl_negotiation();
        config
            .ssl_mode(mode)
            .ssl_negotiation(SslNegotiation::Direct);
        Ok(Self {
            config,
            trusted,
            negotiation,
        })
    }

    /// The TLS of an endpoint that has root certificates.
    fn tls<'d>(&self, on_refusal: OnRefusal<'d>) -> Option<Reporting<'d, MakeRustlsConnect>> {
        self.trusted
            .as_ref()
            .map(|RootCertificates(tls)| Reporting {
                tls: tls.clone(),
                negotiation: self.negotiation,
                on_refusal,
            })
    }

    /// One new connection, authenticating with `password` where there is one,
    /// to the first of the endpoint's addresses that serves.
    pub(crate) async fn connect(
        &self,
        password: Option<&Password>,
        on_refusal: OnRefusal<'_>,
    ) -> Result<(Client, Socketed), tokio_postgres::Error> {
        let mut config = self.config.clone();
        if let Some(password) = password {
            config.password(password.expose());
        }
        match self.tls(on_refusal) {
            None => {
                let (client, connection) = config.connect(NoTls).await?;
                Ok((client, Box::pin(connection)))
            }
            Some(tls) => {
                let (client, connection) = config.connect(tls).await?;
                Ok((client, Box::pin(connection)))
            }
        }
    }

    /// Asks the server to stop what `client` runs, on a connection of its own
    /// that is as verified as the client's and needs no credential.
    pub(crate) fn cancel(&self, client: &Client) -> impl Future<Output = ()> + Send + use<> {
        let token = client.cancel_token();
        let tls = self.tls(&|_| {});
        async move {
            let asked = match tls {
                None => token.cancel_query(NoTls).await,
                Some(tls) => token.cancel_query(tls).await,
            };
            drop(asked);
        }
    }
}

/// Whether `error` is TLS refusing a server that answered: one that declined
/// TLS, whose certificate or name was not verified, or that broke off the
/// handshake. The driver reports it as it does a socket's failure.
pub(crate) fn refused_by_tls(error: &tokio_postgres::Error) -> bool {
    error
        .source()
        .and_then(<dyn std::error::Error>::downcast_ref::<io::Error>)
        .is_some_and(is_refusal)
}

fn is_refusal(error: &io::Error) -> bool {
    error.get_ref().is_some_and(|cause| {
        cause.is::<rustls::Error>()
            || cause.is::<InvalidDnsNameError>()
            || cause.is::<NoHandshake>()
    })
}
