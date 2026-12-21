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
use tokio_postgres::config::SslMode;
use tokio_postgres::tls::{MakeTlsConnect, TlsConnect};
use tokio_postgres::{Client, Config, NoTls, Socket};
use tokio_postgres_rustls::MakeRustlsConnect;

/// Postgres's own name in TLS. A server refuses a connection that opens with
/// TLS and does not state it.
const PROTOCOL: &[u8] = b"postgresql";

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

/// `tls`, reporting each server it refuses.
struct Reporting<'d, T> {
    tls: T,
    on_refusal: OnRefusal<'d>,
}

type Handshake = <MakeRustlsConnect as MakeTlsConnect<Socket>>::TlsConnect;
type Encrypted = <MakeRustlsConnect as MakeTlsConnect<Socket>>::Stream;

impl<'d> MakeTlsConnect<Socket> for Reporting<'d, MakeRustlsConnect> {
    type Stream = Encrypted;
    type TlsConnect = Reporting<'d, Handshake>;
    type Error = <MakeRustlsConnect as MakeTlsConnect<Socket>>::Error;

    fn make_tls_connect(&mut self, host: &str) -> Result<Self::TlsConnect, Self::Error> {
        let on_refusal = self.on_refusal;
        MakeTlsConnect::<Socket>::make_tls_connect(&mut self.tls, host)
            .map(|tls| Reporting { tls, on_refusal })
    }
}

impl<'d> TlsConnect<Socket> for Reporting<'d, Handshake> {
    type Stream = Encrypted;
    type Error = io::Error;
    type Future = Pin<Box<dyn Future<Output = io::Result<Encrypted>> + Send + 'd>>;

    fn connect(self, socket: Socket) -> Self::Future {
        let handshake = self.tls.connect(socket);
        Box::pin(async move {
            handshake.await.inspect_err(|error| {
                if is_refusal(error) {
                    (self.on_refusal)(error);
                }
            })
        })
    }
}

/// The driver's half of a connection, which owns the socket and carries the
/// session for as long as it is polled.
pub(crate) type Socketed = Pin<Box<dyn Future<Output = Result<(), tokio_postgres::Error>> + Send>>;

/// How an endpoint's server is reached: where it is, and what it is trusted by.
pub(crate) struct Transport {
    config: Config,
    trusted: Option<RootCertificates>,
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
        config.ssl_mode(mode);
        Ok(Self { config, trusted })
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
        match &self.trusted {
            None => {
                let (client, connection) = config.connect(NoTls).await?;
                Ok((client, Box::pin(connection)))
            }
            Some(RootCertificates(tls)) => {
                let tls = Reporting {
                    tls: tls.clone(),
                    on_refusal,
                };
                let (client, connection) = config.connect(tls).await?;
                Ok((client, Box::pin(connection)))
            }
        }
    }

    /// Asks the server to stop what `client` runs, on a connection of its own
    /// that is as verified as the client's and needs no credential.
    pub(crate) fn cancel(&self, client: &Client) -> impl Future<Output = ()> + Send + use<> {
        let token = client.cancel_token();
        let trusted = self.trusted.clone();
        async move {
            let asked = match trusted {
                None => token.cancel_query(NoTls).await,
                Some(RootCertificates(tls)) => token.cancel_query(tls).await,
            };
            drop(asked);
        }
    }
}

/// Whether `error` is TLS refusing a server that answered: one whose
/// certificate or name was not verified, or that broke off the handshake. The
/// driver reports it as it does a socket's failure.
pub(crate) fn refused_by_tls(error: &tokio_postgres::Error) -> bool {
    error
        .source()
        .and_then(<dyn std::error::Error>::downcast_ref::<io::Error>)
        .is_some_and(is_refusal)
}

fn is_refusal(error: &io::Error) -> bool {
    error
        .get_ref()
        .is_some_and(|cause| cause.is::<rustls::Error>() || cause.is::<InvalidDnsNameError>())
}
