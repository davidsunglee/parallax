//! How an endpoint authenticates: a fixed password, a Credential Source asked
//! for every physical connection, or Driver-Managed Credentials.

use std::error::Error;
use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

/// A login password. It never prints its content.
#[derive(Clone, PartialEq, Eq)]
pub struct Password(Arc<str>);

impl Password {
    #[must_use]
    pub fn new(secret: impl Into<Arc<str>>) -> Self {
        Self(secret.into())
    }

    /// The secret itself, for the adapter that offers it to the server.
    #[must_use]
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Password {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("Password(..)")
    }
}

/// Produces the password for each attempt to establish a physical connection.
///
/// An implementation bounds the I/O it performs, because the background task
/// that keeps a pool's minimum open sets no deadline above it. An acquisition
/// drops the future at an await when its budget is spent or its caller stops
/// waiting, so an implementation leaves nothing unfinished that dropping it
/// there would harm. It puts no secret in what it returns as an error.
pub trait CredentialSource: Send + Sync + 'static {
    fn password(
        &self,
    ) -> impl Future<Output = Result<Password, Box<dyn Error + Send + Sync>>> + Send;
}

/// The declaration that the driver and the server settle authentication
/// between themselves, so no secret is supplied and nothing is asked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DriverManaged;

/// What an endpoint authenticates with: built from a [`Password`], any
/// [`CredentialSource`], or [`DriverManaged`].
#[derive(Clone)]
pub struct Credentials(Kind);

#[derive(Clone)]
enum Kind {
    Password(Password),
    Source(Arc<dyn ErasedSource>),
    DriverManaged,
}

type PasswordFuture<'s> =
    Pin<Box<dyn Future<Output = Result<Password, Box<dyn Error + Send + Sync>>> + Send + 's>>;

trait ErasedSource: Send + Sync {
    fn password(&self) -> PasswordFuture<'_>;
}

impl<S: CredentialSource> ErasedSource for S {
    fn password(&self) -> PasswordFuture<'_> {
        Box::pin(CredentialSource::password(self))
    }
}

impl Credentials {
    /// The password to offer for one attempt to connect, asking the source
    /// when there is one; `None` under Driver-Managed Credentials.
    ///
    /// # Errors
    ///
    /// When the source produces no password.
    pub async fn resolve(&self) -> Result<Option<Password>, CredentialResolutionError> {
        match &self.0 {
            Kind::Password(password) => Ok(Some(password.clone())),
            Kind::Source(source) => source
                .password()
                .await
                .map(Some)
                .map_err(|cause| CredentialResolutionError(cause.into())),
            Kind::DriverManaged => Ok(None),
        }
    }
}

impl From<Password> for Credentials {
    fn from(password: Password) -> Self {
        Self(Kind::Password(password))
    }
}

impl From<DriverManaged> for Credentials {
    fn from(_: DriverManaged) -> Self {
        Self(Kind::DriverManaged)
    }
}

impl<S: CredentialSource> From<S> for Credentials {
    fn from(source: S) -> Self {
        Self(Kind::Source(Arc::new(source)))
    }
}

impl fmt::Debug for Credentials {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self.0 {
            Kind::Password(_) => "Credentials::Password",
            Kind::Source(_) => "Credentials::Source",
            Kind::DriverManaged => "Credentials::DriverManaged",
        })
    }
}

/// A Credential Source produced no credential. Its text is fixed, and the
/// source's own failure is its cause.
#[derive(Debug, Clone)]
pub struct CredentialResolutionError(Arc<dyn Error + Send + Sync>);

impl fmt::Display for CredentialResolutionError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("the credential source produced no credential")
    }
}

impl Error for CredentialResolutionError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        Some(&*self.0)
    }
}
