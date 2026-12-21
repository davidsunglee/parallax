//! The `db` class's resource and its one route: the pinned test servers, a
//! clean database for each test, and the control connection that reads the
//! server's own state without going through the adapter under test.
//!
//! A test takes its endpoint from its [`TestDatabase`] and connects as an
//! application does.

mod relay;
mod roles;
mod server;
mod tables;

pub use relay::TcpRelay;
pub use roles::{APPLICATION_LOGIN, DEFAULT_ROLE, QUOTED_ROLE, REFUSED_ROLE, TENANT_ROLE};
pub use tables::provisioning_statements;

use std::fmt::{Display, Write as _};
use std::net::SocketAddr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use parallax_core::{
    Binding, Credentials, Dialect, DomainModel, DriverManaged, NeutralType, Password,
};
use parallax_postgres::{DIALECT, PostgresEndpoint};
use tokio_postgres::types::{Kind, Type};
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
    dialect: &DIALECT,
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
        self.conninfo_at(self.address, user, database)
    }

    fn conninfo_at(&self, address: SocketAddr, user: &str, database: &str) -> String {
        format!(
            "host={} port={} user={user} dbname={database} application_name={}",
            address.ip(),
            address.port(),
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

    /// This database's endpoint for [`APPLICATION_LOGIN`].
    #[must_use]
    pub fn application_endpoint(&self) -> PostgresEndpoint {
        self.application_endpoint_at(self.address)
    }

    /// This database's endpoint for [`APPLICATION_LOGIN`], reached through
    /// `relay`.
    #[must_use]
    pub fn application_endpoint_through(&self, relay: &TcpRelay) -> PostgresEndpoint {
        self.application_endpoint_at(relay.address)
    }

    fn application_endpoint_at(&self, address: SocketAddr) -> PostgresEndpoint {
        PostgresEndpoint::new(
            self.conninfo_at(address, APPLICATION_LOGIN, &self.name),
            self.password(),
        )
    }

    /// A relay in front of this database's server.
    pub async fn relay(&self) -> TcpRelay {
        TcpRelay::open(self.address).await
    }

    /// Lets `role` read and write every table `schema` holds, and nothing
    /// that a key sequence there allocates.
    pub async fn grant_tables(&self, schema: &str, role: &str) {
        let (schema, role) = (DIALECT.quote(schema), DIALECT.quote(role));
        self.query(&format!(
            "grant usage on schema {schema} to {role}; \
             grant select, insert, update, delete on all tables in schema {schema} to {role}"
        ))
        .await;
    }

    /// An endpoint naming a database the server does not hold.
    #[must_use]
    pub fn missing_database_endpoint(&self) -> PostgresEndpoint {
        PostgresEndpoint::new(
            self.conninfo(server::LOGIN, &format!("{}_missing", self.name)),
            self.password(),
        )
    }

    /// The password of the server's logins, for a test's own Credential Source
    /// to produce.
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
            .unwrap_or_else(|error| match error.as_db_error() {
                Some(refused) => failed("the control query failed", refused),
                None => failed("the control query failed", error),
            })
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

    /// What the server declares of `sql`, a statement in the port's
    /// canonical form with `?` placeholders, prepared on the control
    /// connection: each parameter's type, and each result column's name and
    /// type. A type no Neutral Type carries, or an array of one, is `None`.
    ///
    /// # Errors
    ///
    /// The server's refusal to prepare `sql`.
    pub async fn describe(&self, sql: &str) -> Result<Described, String> {
        let prepared = self
            .control
            .prepare(&numbered(sql))
            .await
            .map_err(|error| error.to_string())?;
        Ok(Described {
            parameters: prepared.params().iter().map(parameter).collect(),
            columns: prepared
                .columns()
                .iter()
                .map(|column| (column.name().to_owned(), neutral_type(column.type_())))
                .collect(),
        })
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

/// The types the server declares of a prepared statement.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Described {
    pub parameters: Vec<Option<Parameter>>,
    pub columns: Vec<(String, Option<NeutralType>)>,
}

/// The type of one parameter: one value, or an array of them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Parameter {
    Scalar(NeutralType),
    Array(NeutralType),
}

fn parameter(server: &Type) -> Option<Parameter> {
    match server.kind() {
        Kind::Array(element) => neutral_type(element).map(Parameter::Array),
        _ => neutral_type(server).map(Parameter::Scalar),
    }
}

/// `canonical` with each `?` outside a quoted literal or identifier numbered
/// as the driver's `$n`, the spelling the adapter sends.
fn numbered(canonical: &str) -> String {
    let mut quote = None;
    let mut placeholders = 0;
    let mut sql = String::with_capacity(canonical.len() + 8);
    for character in canonical.chars() {
        match (quote, character) {
            (None, '?') => {
                placeholders += 1;
                let _ = write!(sql, "${placeholders}");
                continue;
            }
            (None, '\'' | '"') => quote = Some(character),
            (Some(open), _) if character == open => quote = None,
            _ => {}
        }
        sql.push(character);
    }
    sql
}

/// The Neutral Type a value of the server type `server` binds and reads as.
/// Postgres's numeric carries no precision or scale here, and neither
/// binding nor reading a numeric value consults them.
fn neutral_type(server: &Type) -> Option<NeutralType> {
    Some(match *server {
        Type::BOOL => NeutralType::Boolean,
        Type::INT4 => NeutralType::Int32,
        Type::INT8 => NeutralType::Int64,
        Type::FLOAT4 => NeutralType::Float32,
        Type::FLOAT8 => NeutralType::Float64,
        Type::NUMERIC => NeutralType::numeric(1000, 0)?,
        Type::TEXT | Type::VARCHAR | Type::BPCHAR => NeutralType::String,
        Type::BYTEA => NeutralType::Bytes,
        Type::DATE => NeutralType::Date,
        Type::TIME => NeutralType::Time,
        Type::TIMESTAMPTZ => NeutralType::Timestamp,
        Type::UUID => NeutralType::Uuid,
        _ => return None,
    })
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
