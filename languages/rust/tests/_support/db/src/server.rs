//! Finding or starting the servers that every test process and every worktree
//! on the host share: their addresses are kept in a file under the system's
//! temporary directory, and a lock beside it lets one process at a time start
//! them.

use std::fs::{self, File};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::io::{self, ErrorKind};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::process::Command;
use tokio::sync::OnceCell;
use tokio::task::spawn_blocking;
use tokio::time::{sleep, timeout};
use tokio_postgres::{Client, Config, NoTls};

use crate::relay::TLS_REQUEST;
use crate::{TestServer, certificates, failed, roles};

pub(crate) const LOGIN: &str = "postgres";
pub(crate) const PASSWORD: &str = "parallax-fixture";
pub(crate) const DRIVER_MANAGED_LOGIN: &str = "parallax_driver_managed";
pub(crate) const MAINTENANCE_DATABASE: &str = "postgres";

/// How long a started server may take to accept connections.
const STARTUP_BUDGET: Duration = Duration::from_secs(120);
/// How long a recorded server may take to answer before it is presumed gone.
const ANSWER_BUDGET: Duration = Duration::from_secs(5);
/// How long work that is run to its end may take before it is given up.
const FINISH_BUDGET: Duration = Duration::from_secs(60);
/// Enough sessions for every test process of concurrent runs.
const MAX_CONNECTIONS: &str = "max_connections=1000";

static ADDRESS: OnceCell<SocketAddr> = OnceCell::const_new();

/// The pin both languages read: one line naming the image by tag and digest.
pub(crate) fn pinned_postgres_image() -> String {
    let pin = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../../../core/compatibility/postgres-image");
    fs::read_to_string(&pin)
        .unwrap_or_else(|error| failed("the Postgres image pin cannot be read", error))
        .trim()
        .to_owned()
}

/// The server's address, found or started once per process.
pub(crate) async fn address(server: &TestServer) -> SocketAddr {
    *ADDRESS.get_or_init(|| find_or_start(server)).await
}

/// A connection to `database` as the server's superuser, outside the adapter.
pub(crate) async fn control(address: SocketAddr, database: &str) -> Client {
    connect(address, LOGIN, database)
        .await
        .unwrap_or_else(|error| failed("the control connection failed", error))
}

/// The login of the test database `name` alone.
pub(crate) fn own_login(name: &str) -> String {
    format!("{name}_login")
}

/// The name [`own_login`] has while a test renames it.
pub(crate) fn renamed_login(name: &str) -> String {
    format!("{name}_renamed")
}

/// Drops the database `name` and its logins, waiting for no standby, since one
/// that is gone or paused would hold up the commit for ever.
pub(crate) async fn drop_database(address: SocketAddr, name: &str) {
    let control = control(address, MAINTENANCE_DATABASE).await;
    for dropping in [
        "set synchronous_commit = local".to_owned(),
        format!("drop database if exists {name} with (force)"),
        format!(
            "drop role if exists {}, {}",
            own_login(name),
            renamed_login(name)
        ),
    ] {
        control
            .batch_execute(&dropping)
            .await
            .unwrap_or_else(|error| failed("the test database could not be dropped", error));
    }
}

async fn connect(
    address: SocketAddr,
    login: &str,
    database: &str,
) -> Result<Client, tokio_postgres::Error> {
    let (client, connection) = Config::new()
        .host(address.ip().to_string())
        .port(address.port())
        .user(login)
        .password(PASSWORD)
        .dbname(database)
        .connect(NoTls)
        .await?;
    tokio::spawn(connection);
    Ok(client)
}

async fn answers(address: SocketAddr, login: &str) -> bool {
    matches!(
        timeout(ANSWER_BUDGET, connect(address, login, MAINTENANCE_DATABASE)).await,
        Ok(Ok(_))
    )
}

/// What the host keeps about the servers of one name: the addresses they were
/// last started at, and the lock their starting is taken in turn under.
pub(crate) struct HostRecord {
    addresses: PathBuf,
    lock: PathBuf,
}

impl HostRecord {
    pub(crate) fn of(name: &str) -> Self {
        let state = std::env::temp_dir().join("parallax-fixture-db");
        fs::create_dir_all(&state)
            .unwrap_or_else(|error| failed("the fixture's state directory cannot be made", error));
        Self {
            addresses: state.join(format!("{name}.address")),
            lock: state.join(format!("{name}.lock")),
        }
    }

    /// The recorded addresses, while a server fully set up answers at each.
    /// The application login is the last thing set up, so a server whose set-up
    /// was cut short is set up again before it is used.
    async fn answering<const N: usize>(&self) -> Option<[SocketAddr; N]> {
        let recorded: Vec<SocketAddr> = fs::read_to_string(&self.addresses)
            .ok()?
            .lines()
            .map(|line| line.trim().parse().ok())
            .collect::<Option<_>>()?;
        for address in &recorded {
            if !answers(*address, roles::APPLICATION_LOGIN).await {
                return None;
            }
        }
        recorded.try_into().ok()
    }

    /// The recorded addresses, or those `start` answers, recorded in their
    /// place. A start that dies partway leaves no record. The caller holds the
    /// lock.
    pub(crate) async fn answering_or<const N: usize>(
        &self,
        start: impl AsyncFnOnce() -> [SocketAddr; N],
    ) -> [SocketAddr; N] {
        if let Some(addresses) = self.answering().await {
            return addresses;
        }
        // Servers started again may take the addresses of those they replace.
        match fs::remove_file(&self.addresses) {
            Err(error) if error.kind() != ErrorKind::NotFound => {
                failed("the server's old address cannot be removed", error)
            }
            _ => {}
        }
        let addresses = start().await;
        fs::write(
            &self.addresses,
            addresses.map(|address| address.to_string()).join("\n"),
        )
        .unwrap_or_else(|error| failed("the server's address cannot be recorded", error));
        addresses
    }

    /// The lock, once no other holder on the host has it. Dropping the file
    /// gives it up.
    pub(crate) async fn lock(&self) -> File {
        let path = self.lock.clone();
        spawn_blocking(move || {
            let file = File::create(path)
                .unwrap_or_else(|error| failed("the fixture's lock file cannot be made", error));
            file.lock()
                .unwrap_or_else(|error| failed("the fixture's lock cannot be taken", error));
            file
        })
        .await
        .unwrap_or_else(|error| failed("the fixture's lock was not taken", error))
    }
}

async fn find_or_start(server: &TestServer) -> SocketAddr {
    let image = (server.image)();
    let name = shared_container_name(&image);
    let record = HostRecord::of(&name);
    if let Some([address]) = record.answering().await {
        return address;
    }
    let _lock = record.lock().await;
    let [address] = record
        .answering_or(async || {
            let container = Container {
                name: name.clone(),
                image: image.clone(),
                options: Vec::new(),
                command: ["-c", MAX_CONNECTIONS].map(str::to_owned).to_vec(),
            };
            let address = container.started().await;
            serve_tls(address, &image, &name).await;
            set_up_logins(&control(address, MAINTENANCE_DATABASE).await, &name).await;
            [address]
        })
        .await;
    address
}

/// A container name for `image`, from its digest, so worktrees that pin the
/// same image share one server.
pub(crate) fn container_name(image: &str) -> String {
    let digest = image.rsplit(':').next().unwrap_or(image);
    format!("parallax-fixture-db-{}", digest.get(..12).unwrap_or(digest))
}

/// The shared server's container name: `image`'s, and what the server is set up
/// with, so a checkout that sets one up otherwise starts its own.
pub(crate) fn shared_container_name(image: &str) -> String {
    let mut setup = DefaultHasher::new();
    (
        MAX_CONNECTIONS,
        certificates::script(),
        certificates::settings(),
        login_setup(),
    )
        .hash(&mut setup);
    format!("{}-{:016x}", container_name(image), setup.finish())
}

/// Has the server at `address` offer TLS, under a certificate of its own, to
/// each connection that asks for it.
async fn serve_tls(address: SocketAddr, image: &str, container: &str) {
    certificates::install(image, container).await;
    let control = control(address, MAINTENANCE_DATABASE).await;
    for setting in certificates::settings() {
        configure(&control, &format!("alter system set {setting}")).await;
    }
    configure(&control, "select pg_reload_conf()").await;
    until("the server offering TLS", STARTUP_BUDGET, async || {
        matches!(offers_tls(address).await, Ok(true))
    })
    .await;
}

/// Whether the server at `address` agrees to TLS when it is asked for.
async fn offers_tls(address: SocketAddr) -> io::Result<bool> {
    let mut asking = TcpStream::connect(address).await?;
    asking.write_all(&TLS_REQUEST).await?;
    Ok(asking.read_u8().await? == b'S')
}

/// `docker`, on the `OrbStack` context on macOS and the default one elsewhere.
/// Dropping the future kills the command, so that none outlives the lock its
/// caller holds.
pub(crate) async fn docker(arguments: &[&str]) -> Result<String, String> {
    let context: &[&str] = if cfg!(target_os = "macos") {
        &["--context", "orbstack"]
    } else {
        &[]
    };
    Command::new("docker")
        .args(context)
        .args(arguments)
        .kill_on_drop(true)
        .output()
        .await
        .map_err(|error| error.to_string())
        .and_then(|output| {
            if output.status.success() {
                Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
            } else {
                Err(String::from_utf8_lossy(&output.stderr).trim().to_owned())
            }
        })
}

pub(crate) async fn docker_or_fail(arguments: &[&str]) -> String {
    docker(arguments).await.unwrap_or_else(|error| {
        failed(
            "docker failed (the db class runs on OrbStack's `orbstack` context on macOS)",
            error,
        )
    })
}

/// One server's container: its name, and what `docker run` takes to make it.
pub(crate) struct Container {
    pub(crate) name: String,
    pub(crate) image: String,
    pub(crate) options: Vec<String>,
    pub(crate) command: Vec<String>,
}

impl Container {
    /// Starts the container, or the stopped one of the same name, and answers
    /// the host address its server accepts connections at.
    pub(crate) async fn started(self) -> SocketAddr {
        let address = self.start().await;
        until(
            "the server accepting connections",
            STARTUP_BUDGET,
            async || answers(address, LOGIN).await,
        )
        .await;
        address
    }

    async fn start(&self) -> SocketAddr {
        let name = self.name.as_str();
        match docker(&["inspect", "--format", "{{.State.Running}}", name])
            .await
            .as_deref()
        {
            Ok("true") => {}
            Ok(_) => {
                docker_or_fail(&["start", name]).await;
            }
            Err(_) => {
                let password = format!("POSTGRES_PASSWORD={PASSWORD}");
                let fixed = [
                    "run",
                    "--detach",
                    "--name",
                    name,
                    "--env",
                    &password,
                    "--publish",
                    "127.0.0.1::5432",
                ];
                let arguments: Vec<&str> = fixed
                    .into_iter()
                    .chain(self.options.iter().map(String::as_str))
                    .chain([self.image.as_str()])
                    .chain(self.command.iter().map(String::as_str))
                    .collect();
                docker_or_fail(&arguments).await;
            }
        }
        let published = docker_or_fail(&["port", name, "5432/tcp"]).await;
        published
            .lines()
            .find_map(|line| line.parse().ok())
            .unwrap_or_else(|| failed("the server's port is not published", published))
    }
}

/// What `work` answers, failing the test once `within` has passed, even while a
/// server leaves a query unanswered.
pub(crate) async fn bounded<T>(what: &str, within: Duration, work: impl Future<Output = T>) -> T {
    timeout(within, work)
        .await
        .unwrap_or_else(|elapsed| failed(&format!("gave up waiting for {what}"), elapsed))
}

/// Waits until `met` holds, failing the test once `within` has passed.
pub(crate) async fn until(what: &str, within: Duration, mut met: impl AsyncFnMut() -> bool) {
    bounded(what, within, async {
        while !met().await {
            sleep(Duration::from_millis(50)).await;
        }
    })
    .await;
}

/// Runs `work` to its end on a thread and a runtime of its own, holding up the
/// caller meanwhile, and answers whether it succeeded within
/// [`FINISH_BUDGET`].
pub(crate) fn finish(work: impl Future<Output = ()> + Send + 'static) -> bool {
    let finished = thread::spawn(move || {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map(|runtime| runtime.block_on(async { timeout(FINISH_BUDGET, work).await }))
    })
    .join();
    matches!(finished, Ok(Ok(Ok(()))))
}

/// As [`finish`], from a `Drop`. A failure is told as `undone` and fails
/// nothing.
pub(crate) fn finish_on_drop(undone: &str, work: impl Future<Output = ()> + Send + 'static) {
    if !finish(work) {
        eprintln!("parallax-fixture-db: {undone}");
    }
}

/// The statement that creates the login Driver-Managed Credentials
/// authenticate, the rule that trusts it, and the statements that create every
/// other login and role the test databases share.
fn login_setup() -> [String; 3] {
    [
        format!(
            "do $$ begin create role {DRIVER_MANAGED_LOGIN} login; \
             exception when duplicate_object then null; end $$"
        ),
        format!("host all {DRIVER_MANAGED_LOGIN} all trust"),
        roles::setup(),
    ]
}

/// Gives the server in `container` the logins and roles its test databases
/// share, over `control`.
pub(crate) async fn set_up_logins(control: &Client, container: &str) {
    let [driver_managed, trusted, application] = login_setup();
    configure(control, &driver_managed).await;
    admit(control, container, trusted).await;
    configure(control, &application).await;
}

/// Puts `rule` ahead of the server's other host-based authentication rules,
/// unless it is among them.
pub(crate) async fn admit(control: &Client, container: &str, rule: String) {
    let hba_file = control
        .query_one(
            "select setting from pg_settings where name = 'hba_file'",
            &[],
        )
        .await
        .unwrap_or_else(|error| failed("the server's hba file is unknown", error))
        .get::<_, String>(0);
    let script = format!(
        "grep -q '{rule}' \"$1\" || {{ printf '%s\\n' '{rule}' | cat - \"$1\" > /tmp/hba && cat /tmp/hba > \"$1\"; }}"
    );
    docker_or_fail(&[
        "exec", "--user", "postgres", container, "sh", "-c", &script, "sh", &hba_file,
    ])
    .await;
    configure(control, "select pg_reload_conf()").await;
}

pub(crate) async fn configure(control: &Client, sql: &str) {
    control
        .batch_execute(sql)
        .await
        .unwrap_or_else(|error| failed("the server could not be configured", error));
}

#[cfg(test)]
mod tests;
