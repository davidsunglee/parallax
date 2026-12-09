//! The `db` class's resource and its one route: the pinned test servers, a
//! clean database for each test, and the control connection that reads the
//! server's own state without going through the adapter under test.
//!
//! A test takes its endpoint from its [`TestDatabase`] and connects as an
//! application does.

mod server;
mod tables;

pub use tables::provisioning_statements;

use std::fmt::Display;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use parallax_core::{Binding, Credentials, Dialect, DomainModel, DriverManaged, Password};
use parallax_postgres::PostgresEndpoint;
use tokio_postgres::{Client, SimpleQueryMessage};

/// A valid test server: a pinned image and the dialect of the adapter that
/// speaks to it.
#[derive(Debug)]
pub struct TestServer {
    image: fn() -> String,
    dialect: &'static Dialect,
}

/// The pinned Postgres server both bindings are graded against.
pub const PINNED_POSTGRES: TestServer = TestServer {
    image: server::pinned_postgres_image,
    dialect: &parallax_postgres::DIALECT,
};

impl TestServer {
    #[must_use]
    pub fn dialect(&self) -> &'static Dialect {
        self.dialect
    }
}

/// The capability to make test databases, which only this crate creates.
#[derive(Debug)]
pub struct Provisioner(());

/// The provisioner; making it starts nothing.
#[must_use]
pub fn provisioner() -> Provisioner {
    Provisioner(())
}

impl Provisioner {
    /// A clean database on `server`, found or started on first use and
    /// shared by every test process from then on. The database is dropped
    /// with the value.
    pub async fn provision(&self, server: &TestServer) -> TestDatabase {
        TestDatabase::create(server::address(server).await).await
    }
}

/// One test's database on the shared server. Its sessions carry the
/// database's name as their `application_name`.
#[derive(Debug)]
pub struct TestDatabase {
    address: SocketAddr,
    name: String,
    control: Client,
}

/// Fails the test that needed what could not be made.
fn failed(what: &str, error: impl Display) -> ! {
    panic!("{what}: {error}")
}

static DATABASES: AtomicUsize = AtomicUsize::new(0);

impl TestDatabase {
    async fn create(address: SocketAddr) -> Self {
        let since_epoch = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.as_nanos());
        let name = format!(
            "parallax_{}_{since_epoch}_{}",
            std::process::id(),
            DATABASES.fetch_add(1, Ordering::SeqCst)
        );
        server::control(address, server::MAINTENANCE_DATABASE)
            .await
            .batch_execute(&format!("create database {name}"))
            .await
            .unwrap_or_else(|error| failed("the test database could not be created", error));
        Self {
            address,
            control: server::control(address, &name).await,
            name,
        }
    }

    fn conninfo(&self, user: &str, database: &str) -> String {
        format!(
            "host={} port={} user={user} dbname={database} application_name={}",
            self.address.ip(),
            self.address.port(),
            self.name
        )
    }

    /// This database's endpoint, authenticating with the server's password.
    #[must_use]
    pub fn endpoint(&self) -> PostgresEndpoint {
        self.endpoint_with(self.password())
    }

    /// This database's endpoint, authenticating with `credentials`.
    #[must_use]
    pub fn endpoint_with(&self, credentials: impl Into<Credentials>) -> PostgresEndpoint {
        PostgresEndpoint::new(self.conninfo(server::LOGIN, &self.name), credentials)
    }

    /// An endpoint for a login the server trusts, so Driver-Managed
    /// Credentials authenticate it.
    #[must_use]
    pub fn driver_managed_endpoint(&self) -> PostgresEndpoint {
        PostgresEndpoint::new(
            self.conninfo(server::DRIVER_MANAGED_LOGIN, &self.name),
            DriverManaged,
        )
    }

    /// An endpoint naming a database the server does not hold.
    #[must_use]
    pub fn missing_database_endpoint(&self) -> PostgresEndpoint {
        PostgresEndpoint::new(
            self.conninfo(server::LOGIN, &format!("{}_missing", self.name)),
            self.password(),
        )
    }

    /// The server login's password, for a test's own Credential Source to
    /// produce.
    #[must_use]
    pub fn password(&self) -> Password {
        Password::new(server::PASSWORD)
    }

    /// The rows `sql` answers on the control connection, each cell as the
    /// server's text.
    pub async fn query(&self, sql: &str) -> Vec<Vec<Option<String>>> {
        self.control
            .simple_query(sql)
            .await
            .unwrap_or_else(|error| failed("the control query failed", error))
            .into_iter()
            .filter_map(|message| match message {
                SimpleQueryMessage::Row(row) => Some(
                    (0..row.len())
                        .map(|cell| row.get(cell).map(str::to_owned))
                        .collect(),
                ),
                _ => None,
            })
            .collect()
    }

    /// Creates the schemas `binding` places `model`'s tables in, then runs
    /// [`provisioning_statements`].
    pub async fn create_tables(&self, model: &DomainModel, binding: impl Into<Binding>) {
        let binding = binding.into();
        let statements = tables::schema_statements(model, &binding)
            .into_iter()
            .chain(provisioning_statements(model, binding))
            .collect::<Vec<_>>()
            .join(";\n");
        self.control
            .batch_execute(&statements)
            .await
            .unwrap_or_else(|error| failed("the test tables could not be created", error));
    }

    /// Ends every session this database's endpoints opened, answering how
    /// many.
    pub async fn terminate_sessions(&self) -> usize {
        self.count(&format!(
            "select count(pg_terminate_backend(pid)) from pg_stat_activity \
             where application_name = '{}' and pid <> pg_backend_pid()",
            self.name
        ))
        .await
    }

    /// The sessions this database's endpoints hold open on the server.
    pub async fn sessions(&self) -> usize {
        self.count(&format!(
            "select count(*) from pg_stat_activity where application_name = '{}'",
            self.name
        ))
        .await
    }

    async fn count(&self, sql: &str) -> usize {
        let rows = self.query(sql).await;
        rows.first()
            .and_then(|row| row.first().cloned().flatten())
            .and_then(|count| count.parse().ok())
            .unwrap_or_else(|| failed("the control query counted nothing", sql))
    }
}

impl Drop for TestDatabase {
    fn drop(&mut self) {
        let address = self.address;
        let name = std::mem::take(&mut self.name);
        let dropped = std::thread::spawn(move || {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .map(|runtime| runtime.block_on(server::drop_database(address, &name)))
        })
        .join();
        if !matches!(dropped, Ok(Ok(()))) {
            eprintln!("parallax-fixture-db: a test database could not be dropped");
        }
    }
}
