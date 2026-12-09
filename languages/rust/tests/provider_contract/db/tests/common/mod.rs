#![allow(
    dead_code,
    reason = "each test binary uses its own share of these helpers"
)]

use std::future::Future;
use std::num::NonZeroUsize;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

use parallax_core::NeutralType;
use parallax_core::{
    AcquisitionReason, Bind, CredentialSource, DatabaseAdapter, DatabasePort, Password,
    PortConnection, PortError, Statement, Value,
};
use parallax_fixture_db::{PINNED_POSTGRES, TestDatabase, provisioner};
use parallax_postgres::{PostgresAdapter, PostgresEndpoint};
use tokio::time::{Instant, sleep};

pub async fn database() -> TestDatabase {
    provisioner().provision(&PINNED_POSTGRES).await
}

pub async fn open(endpoint: PostgresEndpoint) -> Result<Box<dyn DatabasePort>, PortError> {
    open_within(endpoint, Duration::from_secs(10)).await
}

pub async fn open_within(
    endpoint: PostgresEndpoint,
    acquire_timeout: Duration,
) -> Result<Box<dyn DatabasePort>, PortError> {
    PostgresAdapter::builder(endpoint)
        .acquire_timeout(acquire_timeout)
        .build()
        .open(NonZeroUsize::new(16).unwrap())
        .await
}

pub fn statement(sql: &str, binds: impl IntoIterator<Item = Value>) -> Statement {
    Statement::new(sql, binds.into_iter().map(Bind::Scalar).collect())
}

/// The first column of each row `sql` answers, read as `neutral_type`.
pub async fn column(
    lease: &dyn PortConnection,
    sql: &str,
    binds: impl IntoIterator<Item = Value>,
    neutral_type: NeutralType,
) -> Result<Vec<Value>, PortError> {
    let rows = lease.execute_rows(&statement(sql, binds)).await?;
    (0..rows.len())
        .map(|row| {
            rows.row(row)
                .value(0, neutral_type)
                .map_err(PortError::Cell)
        })
        .collect()
}

pub async fn backend(lease: &dyn PortConnection) -> Value {
    column(lease, "select pg_backend_pid()", [], NeutralType::Int32)
        .await
        .unwrap()
        .remove(0)
}

pub fn acquisition_reason(error: &PortError) -> Option<AcquisitionReason> {
    match error {
        PortError::Acquisition(error) => Some(error.reason()),
        _ => None,
    }
}

/// Waits until `condition` holds, failing the test after ten seconds.
pub async fn eventually<F: Future<Output = bool>>(what: &str, mut condition: impl FnMut() -> F) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !condition().await {
        assert!(Instant::now() < deadline, "{what} never happened");
        sleep(Duration::from_millis(50)).await;
    }
}

/// A credential source that counts how often it is asked and can be told to
/// refuse.
#[derive(Clone)]
pub struct Counted {
    password: Password,
    asked: Arc<AtomicUsize>,
    refusing: Arc<AtomicBool>,
}

#[derive(Debug)]
pub struct Refused;

impl std::fmt::Display for Refused {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("the vault refused")
    }
}

impl std::error::Error for Refused {}

impl Counted {
    pub fn new(password: Password) -> Self {
        Self {
            password,
            asked: Arc::default(),
            refusing: Arc::default(),
        }
    }

    pub fn asked(&self) -> usize {
        self.asked.load(Ordering::SeqCst)
    }

    pub fn refuse(&self) {
        self.refusing.store(true, Ordering::SeqCst);
    }
}

/// A credential source that takes `delay` to produce its password.
#[derive(Clone)]
pub struct Delayed {
    password: Password,
    delay: Duration,
}

impl Delayed {
    pub fn new(password: Password, delay: Duration) -> Self {
        Self { password, delay }
    }
}

impl CredentialSource for Delayed {
    fn password(
        &self,
    ) -> impl Future<Output = Result<Password, Box<dyn std::error::Error + Send + Sync>>> + Send
    {
        let (password, delay) = (self.password.clone(), self.delay);
        async move {
            sleep(delay).await;
            Ok(password)
        }
    }
}

impl CredentialSource for Counted {
    fn password(
        &self,
    ) -> impl Future<Output = Result<Password, Box<dyn std::error::Error + Send + Sync>>> + Send
    {
        self.asked.fetch_add(1, Ordering::SeqCst);
        let answer = if self.refusing.load(Ordering::SeqCst) {
            Err(Box::new(Refused) as Box<dyn std::error::Error + Send + Sync>)
        } else {
            Ok(self.password.clone())
        };
        async move { answer }
    }
}
