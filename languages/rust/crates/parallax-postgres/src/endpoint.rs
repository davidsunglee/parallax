use std::fmt;
use std::time::Duration;

use parallax_core::{ConfigurationError, Credentials};
use tokio_postgres::Config;

use crate::tls::{RootCertificates, Transport};

/// Where one route's server is, how it authenticates, and the bounds of its
/// private pool.
#[derive(Clone)]
pub struct PostgresEndpoint {
    conninfo: String,
    credentials: Credentials,
    root_certificates: Option<RootCertificates>,
    pool: PoolOptions,
}

/// The six options of the private pool, with Python's meanings, less
/// `acquire_timeout`, which bounds a whole acquisition and so belongs to the
/// adapter.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct PoolOptions {
    pub(crate) max_size: usize,
    pub(crate) min_size: usize,
    /// How many callers may wait for capacity at once; `None` admits any
    /// number.
    pub(crate) max_waiting: Option<usize>,
    pub(crate) max_lifetime: Duration,
    pub(crate) idle_timeout: Duration,
}

/// The longest pause between two upkeep rounds.
const MAX_UPKEEP_PERIOD: Duration = Duration::from_secs(1);
/// The shortest, which a nonzero option rounds up to.
const MIN_UPKEEP_PERIOD: Duration = Duration::from_millis(1);

impl PoolOptions {
    const DEFAULT: Self = Self {
        max_size: 10,
        min_size: 1,
        max_waiting: None,
        max_lifetime: Duration::from_secs(3600),
        idle_timeout: Duration::from_secs(600),
    };

    pub(crate) fn validated(self) -> Result<Self, ConfigurationError> {
        [
            (self.max_size == 0, "max_size must be at least 1"),
            (
                self.min_size > self.max_size,
                "min_size must not exceed max_size",
            ),
            (self.max_lifetime.is_zero(), "max_lifetime must be positive"),
            (self.idle_timeout.is_zero(), "idle_timeout must be positive"),
        ]
        .into_iter()
        .find_map(|(refused, reason)| refused.then_some(reason))
        .map_or(Ok(self), |reason| Err(ConfigurationError::new(reason)))
    }

    /// The options of the pool key reservations run on: these, at one
    /// connection with none kept open, so nothing connects until the first
    /// reservation, and any number waiting, since each reservation spends a
    /// budget of its own.
    pub(crate) fn for_reservations(self) -> Self {
        Self {
            max_size: 1,
            min_size: 0,
            max_waiting: None,
            ..self
        }
    }

    /// How often upkeep retires idle connections and restores the minimum:
    /// often enough that neither limit is overstayed by more than half of
    /// itself.
    pub(crate) fn upkeep_period(self) -> Duration {
        (self
            .max_lifetime
            .min(self.idle_timeout)
            .min(MAX_UPKEEP_PERIOD)
            / 2)
        .max(MIN_UPKEEP_PERIOD)
    }
}

impl PostgresEndpoint {
    /// The endpoint `conninfo` locates, authenticating with `credentials`: a
    /// `Password`, any `CredentialSource`, or `DriverManaged`. A connection
    /// string that carries a password is refused when the adapter opens.
    ///
    /// ```
    /// use parallax_core::Password;
    /// use parallax_postgres::PostgresEndpoint;
    ///
    /// let reader = PostgresEndpoint::new("host=reader", Password::new("secret"));
    /// ```
    ///
    /// Every endpoint states its credentials, and plain text is none:
    ///
    /// ```compile_fail
    /// use parallax_postgres::PostgresEndpoint;
    ///
    /// let reader = PostgresEndpoint::new("host=reader");
    /// ```
    ///
    /// ```compile_fail
    /// use parallax_postgres::PostgresEndpoint;
    ///
    /// let reader = PostgresEndpoint::new("host=reader", "secret");
    /// ```
    #[must_use]
    pub fn new(conninfo: impl Into<String>, credentials: impl Into<Credentials>) -> Self {
        Self {
            conninfo: conninfo.into(),
            credentials: credentials.into(),
            root_certificates: None,
            pool: PoolOptions::DEFAULT,
        }
    }

    /// Verifies the server by `root_certificates`: every connection of the
    /// endpoint, and every request to cancel a statement on one, runs over TLS
    /// with the certificate's chain and host name checked, or fails. The name
    /// checked is the connection string's `host`, whatever its `hostaddr`.
    /// Without root certificates the endpoint is plaintext. A connection
    /// string whose `sslmode` says otherwise is refused when the adapter
    /// opens.
    ///
    /// ```no_run
    /// use parallax_core::Password;
    /// use parallax_postgres::{PostgresEndpoint, RootCertificates};
    ///
    /// let roots = RootCertificates::from_pem(&std::fs::read("global-bundle.pem")?)?;
    /// let writer = PostgresEndpoint::new("host=writer", Password::new("secret"))
    ///     .root_certificates(roots);
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    #[must_use]
    pub fn root_certificates(self, root_certificates: RootCertificates) -> Self {
        Self {
            root_certificates: Some(root_certificates),
            ..self
        }
    }

    /// The most connections the pool holds, leased and idle together; 10 by
    /// default.
    #[must_use]
    pub fn max_size(self, max_size: usize) -> Self {
        self.with_pool(|pool| PoolOptions { max_size, ..pool })
    }

    /// The connections upkeep keeps open; 1 by default.
    #[must_use]
    pub fn min_size(self, min_size: usize) -> Self {
        self.with_pool(|pool| PoolOptions { min_size, ..pool })
    }

    /// The most callers that wait for capacity at once; a further caller is
    /// refused. Unbounded by default.
    #[must_use]
    pub fn max_waiting(self, max_waiting: usize) -> Self {
        self.with_pool(|pool| PoolOptions {
            max_waiting: Some(max_waiting),
            ..pool
        })
    }

    /// How long a connection lives before it is replaced; an hour by default.
    #[must_use]
    pub fn max_lifetime(self, max_lifetime: Duration) -> Self {
        self.with_pool(|pool| PoolOptions {
            max_lifetime,
            ..pool
        })
    }

    /// How long a connection beyond the minimum stays idle before it is
    /// closed; ten minutes by default.
    #[must_use]
    pub fn idle_timeout(self, idle_timeout: Duration) -> Self {
        self.with_pool(|pool| PoolOptions {
            idle_timeout,
            ..pool
        })
    }

    fn with_pool(self, change: impl FnOnce(PoolOptions) -> PoolOptions) -> Self {
        Self {
            pool: change(self.pool),
            ..self
        }
    }

    pub(crate) fn credentials(&self) -> &Credentials {
        &self.credentials
    }

    pub(crate) fn pool(&self) -> PoolOptions {
        self.pool
    }

    /// How the endpoint's server is reached, refusing a connection string that
    /// cannot be read, that carries a password, or whose `sslmode` contradicts
    /// the root certificates.
    pub(crate) fn transport(&self) -> Result<Transport, ConfigurationError> {
        self.conninfo
            .parse::<Config>()
            .map_err(|_| ConfigurationError::new("the connection string cannot be read"))
            .and_then(|config| {
                config.get_password().is_none().then_some(config).ok_or(
                    ConfigurationError::new(
                        "a connection string must not carry a password: pass it as the endpoint's credential",
                    ),
                )
            })
            .and_then(|config| Transport::new(config, self.root_certificates.clone()))
    }
}

impl fmt::Debug for PostgresEndpoint {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("PostgresEndpoint")
            .field("credentials", &self.credentials)
            .field("root_certificates", &self.root_certificates)
            .field("pool", &self.pool)
            .finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests;
