//! The `db` class's resource and its one route: the pinned test servers, a
//! clean database for each test, and the control connection that reads the
//! server's own state without going through the adapter under test.
//!
//! A test takes its endpoint from its [`TestDatabase`] and connects as an
//! application does.

mod certificates;
mod relay;
mod replication;
mod roles;
mod server;
mod tables;

pub use certificates::{CertificateAuthorities, SERVER_NAME};
pub use parallax_core::Route;
pub use relay::{Opening, TcpRelay};
pub use replication::{PausedReplay, ReplicationPair};
pub use roles::{APPLICATION_LOGIN, DEFAULT_ROLE, QUOTED_ROLE, REFUSED_ROLE, TENANT_ROLE};
pub use tables::provisioning_statements;

use std::fmt::{Display, Write as _};
use std::net::{Ipv4Addr, SocketAddr, TcpListener};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use parallax_core::{
    Credentials, DatabaseBinding, Dialect, DomainModel, DriverManaged, NeutralType, Password,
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

    /// The authority that signed the certificate of the shared `server`, found
    /// or started as [`Provisioner::provision`] does, and one that did not.
    pub async fn certificate_authorities(&self, server: &TestServer) -> CertificateAuthorities {
        server::address(server).await;
        CertificateAuthorities::read(server).await
    }

    /// A clean database on a primary and its synchronous standby, both of
    /// `server`'s image, found on the host or made anew when either does not
    /// answer. One test on the host has the pair at a time: this waits
    /// until whoever has it drops it.
    pub async fn replicate(&self, server: &TestServer) -> ReplicationPair {
        ReplicationPair::provision(server).await
    }
}

/// One test's database on a server other tests share, reached through a writer's
/// endpoints and a reader's. One server answers both routes, and each session
/// carries its route's [`TestDatabase::application_name`].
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

/// One part of each of `addresses`, as a connection string lists them.
fn listed(addresses: &[SocketAddr], part: fn(&SocketAddr) -> String) -> String {
    let parts: Vec<_> = addresses.iter().map(part).collect();
    parts.join(",")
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

    /// What the sessions of `route`'s endpoints name themselves on the server.
    #[must_use]
    pub fn application_name(&self, route: Route) -> String {
        match route {
            Route::Writer => self.name.clone(),
            Route::Reader => format!("{}_reader", self.name),
        }
    }

    fn conninfo(&self, route: Route, user: &str) -> String {
        self.conninfo_at(&[self.address], route, user, &self.name)
    }

    /// The connection string that tries each of `addresses` in order.
    fn conninfo_at(
        &self,
        addresses: &[SocketAddr],
        route: Route,
        user: &str,
        database: &str,
    ) -> String {
        format!(
            "host={} port={} {}",
            listed(addresses, |address| address.ip().to_string()),
            listed(addresses, |address| address.port().to_string()),
            self.session(route, user, database)
        )
    }

    /// The part of a connection string that says who connects to what.
    fn session(&self, route: Route, user: &str, database: &str) -> String {
        let name = self.application_name(route);
        format!("user={user} dbname={database} application_name={name}")
    }

    /// The connection string that tries each of `addresses` in order, calling
    /// it by the name `names` has in the same place.
    fn named_conninfo(&self, route: Route, names: &[&str], addresses: &[SocketAddr]) -> String {
        format!(
            "host={} hostaddr={} port={} {}",
            names.join(","),
            listed(addresses, |address| address.ip().to_string()),
            listed(addresses, |address| address.port().to_string()),
            self.session(route, server::LOGIN, &self.name)
        )
    }

    /// `route`'s endpoint, which tries each of `servers` in order and
    /// authenticates with `credentials`: each is this database's server, reached
    /// through a relay where one is given, and called by a name that is checked
    /// against its certificate.
    #[must_use]
    pub fn named_endpoint(
        &self,
        route: Route,
        servers: &[(&str, Option<&TcpRelay>)],
        credentials: impl Into<Credentials>,
    ) -> PostgresEndpoint {
        let addresses: Vec<_> = servers
            .iter()
            .map(|(_, relay)| relay.map_or(self.address, |relay| relay.address))
            .collect();
        let names: Vec<_> = servers.iter().map(|(name, _)| *name).collect();
        PostgresEndpoint::new(self.named_conninfo(route, &names, &addresses), credentials)
    }

    /// The writer's endpoint, which calls the server by [`SERVER_NAME`] and
    /// whose connection string also states `settings`.
    #[must_use]
    pub fn endpoint_stating(&self, settings: &str) -> PostgresEndpoint {
        let conninfo = self.named_conninfo(Route::Writer, &[SERVER_NAME], &[self.address]);
        PostgresEndpoint::new(format!("{conninfo} {settings}"), self.password())
    }

    /// The connection string of [`TestDatabase::endpoint`], for a program that
    /// builds an endpoint of its own. [`TestDatabase::password`] goes with it.
    #[must_use]
    pub fn connection_string(&self) -> String {
        self.conninfo(Route::Writer, server::LOGIN)
    }

    /// The writer's endpoint, authenticating with the server's password.
    #[must_use]
    pub fn endpoint(&self) -> PostgresEndpoint {
        self.endpoint_with(self.password())
    }

    /// The writer's endpoint, authenticating with `credentials`.
    #[must_use]
    pub fn endpoint_with(&self, credentials: impl Into<Credentials>) -> PostgresEndpoint {
        PostgresEndpoint::new(self.connection_string(), credentials)
    }

    /// The reader's endpoint, for the login of [`TestDatabase::endpoint`].
    #[must_use]
    pub fn reader_endpoint(&self) -> PostgresEndpoint {
        self.reader_endpoint_with(self.password())
    }

    /// The reader's endpoint, authenticating with `credentials`.
    #[must_use]
    pub fn reader_endpoint_with(&self, credentials: impl Into<Credentials>) -> PostgresEndpoint {
        PostgresEndpoint::new(self.conninfo(Route::Reader, server::LOGIN), credentials)
    }

    /// The writer's endpoint for a login the server trusts, so Driver-Managed
    /// Credentials authenticate it.
    #[must_use]
    pub fn driver_managed_endpoint(&self) -> PostgresEndpoint {
        self.driver_managed_endpoint_on(Route::Writer)
    }

    /// `route`'s endpoint for the login of
    /// [`TestDatabase::driver_managed_endpoint`].
    #[must_use]
    pub fn driver_managed_endpoint_on(&self, route: Route) -> PostgresEndpoint {
        PostgresEndpoint::new(
            self.conninfo(route, server::DRIVER_MANAGED_LOGIN),
            DriverManaged,
        )
    }

    /// The writer's endpoint for [`APPLICATION_LOGIN`].
    #[must_use]
    pub fn application_endpoint(&self) -> PostgresEndpoint {
        self.application_endpoint_at(self.address, Route::Writer)
    }

    /// The reader's endpoint for [`APPLICATION_LOGIN`].
    #[must_use]
    pub fn application_reader_endpoint(&self) -> PostgresEndpoint {
        self.application_endpoint_at(self.address, Route::Reader)
    }

    /// The writer's endpoint for [`APPLICATION_LOGIN`], reached through
    /// `relay`.
    #[must_use]
    pub fn application_endpoint_through(&self, relay: &TcpRelay) -> PostgresEndpoint {
        self.application_endpoint_at(relay.address, Route::Writer)
    }

    /// The reader's endpoint for [`APPLICATION_LOGIN`], reached through
    /// `relay` and authenticating with `credentials`.
    #[must_use]
    pub fn application_reader_endpoint_through(
        &self,
        relay: &TcpRelay,
        credentials: impl Into<Credentials>,
    ) -> PostgresEndpoint {
        let conninfo = self.conninfo_at(
            &[relay.address],
            Route::Reader,
            APPLICATION_LOGIN,
            &self.name,
        );
        PostgresEndpoint::new(conninfo, credentials)
    }

    fn application_endpoint_at(&self, address: SocketAddr, route: Route) -> PostgresEndpoint {
        PostgresEndpoint::new(
            self.conninfo_at(&[address], route, APPLICATION_LOGIN, &self.name),
            self.password(),
        )
    }

    /// Gives this database a login no other test shares, or changes its
    /// password, to `password`.
    pub async fn set_own_password(&self, password: &str) {
        let login = server::own_login(&self.name);
        self.query(&format!(
            "do $$ begin create role {login} login; \
             exception when duplicate_object then null; end $$; \
             alter role {login} password '{password}'"
        ))
        .await;
    }

    /// `route`'s endpoint for the login [`TestDatabase::set_own_password`]
    /// made, authenticating with `credentials`.
    #[must_use]
    pub fn own_login_endpoint(
        &self,
        route: Route,
        credentials: impl Into<Credentials>,
    ) -> PostgresEndpoint {
        PostgresEndpoint::new(
            self.conninfo(route, &server::own_login(&self.name)),
            credentials,
        )
    }

    /// The reader's endpoint for the login [`TestDatabase::set_own_password`]
    /// made, reached through the first of `relays` that lets it connect.
    #[must_use]
    pub fn own_login_reader_endpoint_through(
        &self,
        relays: [&TcpRelay; 2],
        credentials: impl Into<Credentials>,
    ) -> PostgresEndpoint {
        let login = server::own_login(&self.name);
        let addresses = relays.map(|relay| relay.address);
        PostgresEndpoint::new(
            self.conninfo_at(&addresses, Route::Reader, &login, &self.name),
            credentials,
        )
    }

    /// Renames the login [`TestDatabase::set_own_password`] made, so that its
    /// open sessions answer to another name and no new one can connect.
    pub async fn rename_own_login(&self) {
        let login = server::own_login(&self.name);
        let renamed = server::renamed_login(&self.name);
        self.query(&format!("alter role {login} rename to {renamed}"))
            .await;
    }

    /// Undoes [`TestDatabase::rename_own_login`].
    pub async fn restore_own_login(&self) {
        let login = server::own_login(&self.name);
        let renamed = server::renamed_login(&self.name);
        self.query(&format!("alter role {renamed} rename to {login}"))
            .await;
    }

    /// A reader's endpoint at an address where nothing listens.
    #[must_use]
    pub fn unreachable_reader_endpoint(&self) -> PostgresEndpoint {
        let vacated = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
            .and_then(|listener| listener.local_addr())
            .unwrap_or_else(|error| failed("no address could be vacated", error));
        PostgresEndpoint::new(
            self.conninfo_at(&[vacated], Route::Reader, server::LOGIN, &self.name),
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
        let missing = format!("{}_missing", self.name);
        PostgresEndpoint::new(
            self.conninfo_at(&[self.address], Route::Writer, server::LOGIN, &missing),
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
    pub async fn create_tables(&self, model: &DomainModel, binding: impl Into<DatabaseBinding>) {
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

    /// Ends every session the writer's endpoints opened, answering how many.
    pub async fn terminate_sessions(&self) -> usize {
        self.terminate_sessions_on(Route::Writer).await
    }

    /// Ends every session `route`'s endpoints opened, answering how many.
    pub async fn terminate_sessions_on(&self, route: Route) -> usize {
        self.count(&format!(
            "select count(pg_terminate_backend(pid)) from pg_stat_activity \
             where application_name = '{}' and pid <> pg_backend_pid()",
            self.application_name(route)
        ))
        .await
    }

    /// The sessions the writer's endpoints hold open on the server.
    pub async fn sessions(&self) -> usize {
        self.sessions_on(Route::Writer).await
    }

    /// The sessions `route`'s endpoints hold open on the server.
    pub async fn sessions_on(&self, route: Route) -> usize {
        self.count(&format!(
            "select count(*) from pg_stat_activity where application_name = '{}'",
            self.application_name(route)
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
        server::finish_on_drop("a test database could not be dropped", async move {
            server::drop_database(address, &name).await;
        });
    }
}
