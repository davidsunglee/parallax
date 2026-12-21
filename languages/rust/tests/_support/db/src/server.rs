//! Finding or starting the shared server. One container serves every test
//! process and every worktree on the host: its address is kept in a file
//! under the system's temporary directory, and a lock beside it lets one
//! process at a time start it.

use std::fs::{self, File};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use tokio::sync::OnceCell;
use tokio::task::spawn_blocking;
use tokio::time::{Instant, sleep, timeout};
use tokio_postgres::{Client, Config, NoTls};

use crate::{TestServer, failed, roles};

pub(crate) const LOGIN: &str = "postgres";
pub(crate) const PASSWORD: &str = "parallax-fixture";
pub(crate) const DRIVER_MANAGED_LOGIN: &str = "parallax_driver_managed";
pub(crate) const MAINTENANCE_DATABASE: &str = "postgres";

/// How long a started server may take to accept connections.
const STARTUP_BUDGET: Duration = Duration::from_secs(120);
/// How long a recorded server may take to answer before it is presumed gone.
const ANSWER_BUDGET: Duration = Duration::from_secs(5);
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

pub(crate) async fn drop_database(address: SocketAddr, name: &str) {
    let control = control(address, MAINTENANCE_DATABASE).await;
    for dropping in [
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

/// The address `file` records, while a server fully set up answers there. The
/// application login is the last thing set up, so a server started by a
/// checkout that creates none is set up again before it is used.
async fn recorded(file: &Path) -> Option<SocketAddr> {
    let address = fs::read_to_string(file).ok()?.trim().parse().ok()?;
    answers(address, roles::APPLICATION_LOGIN)
        .await
        .then_some(address)
}

async fn find_or_start(server: &TestServer) -> SocketAddr {
    let image = (server.image)();
    let container = container_name(&image);
    let state = std::env::temp_dir().join("parallax-fixture-db");
    fs::create_dir_all(&state)
        .unwrap_or_else(|error| failed("the fixture's state directory cannot be made", error));
    let address_file = state.join(format!("{container}.address"));
    if let Some(address) = recorded(&address_file).await {
        return address;
    }
    let lock_file = state.join(format!("{container}.lock"));
    let lock = spawn_blocking(move || exclusive(&lock_file))
        .await
        .unwrap_or_else(|error| failed("the fixture's lock was not taken", error));
    if let Some(address) = recorded(&address_file).await {
        return address;
    }
    let started = container.clone();
    let address = spawn_blocking(move || start(&started, &image))
        .await
        .unwrap_or_else(|error| failed("the server was not started", error));
    await_answer(address).await;
    trust_driver_managed_login(address, container).await;
    configure(
        &control(address, MAINTENANCE_DATABASE).await,
        &roles::setup(),
    )
    .await;
    fs::write(&address_file, address.to_string())
        .unwrap_or_else(|error| failed("the server's address cannot be recorded", error));
    drop(lock);
    address
}

/// A container name for `image`, from its digest, so worktrees that pin the
/// same image share one server.
fn container_name(image: &str) -> String {
    let digest = image.rsplit(':').next().unwrap_or(image);
    format!("parallax-fixture-db-{}", digest.get(..12).unwrap_or(digest))
}

fn exclusive(path: &PathBuf) -> File {
    let file = File::create(path)
        .unwrap_or_else(|error| failed("the fixture's lock file cannot be made", error));
    file.lock()
        .unwrap_or_else(|error| failed("the fixture's lock cannot be taken", error));
    file
}

/// `docker`, on the `OrbStack` context on macOS and the default one elsewhere.
fn docker(arguments: &[&str]) -> Result<String, String> {
    let context: &[&str] = if cfg!(target_os = "macos") {
        &["--context", "orbstack"]
    } else {
        &[]
    };
    Command::new("docker")
        .args(context)
        .args(arguments)
        .output()
        .map_err(|error| error.to_string())
        .and_then(|output| {
            if output.status.success() {
                Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
            } else {
                Err(String::from_utf8_lossy(&output.stderr).trim().to_owned())
            }
        })
}

fn docker_or_fail(arguments: &[&str]) -> String {
    docker(arguments).unwrap_or_else(|error| {
        failed(
            "docker failed (the db class runs on OrbStack's `orbstack` context on macOS)",
            error,
        )
    })
}

/// Starts the server's container, or the stopped one of the same name, and
/// answers the host address its port is published on.
fn start(container: &str, image: &str) -> SocketAddr {
    match docker(&["inspect", "--format", "{{.State.Running}}", container]).as_deref() {
        Ok("true") => {}
        Ok(_) => {
            docker_or_fail(&["start", container]);
        }
        Err(_) => {
            let password = format!("POSTGRES_PASSWORD={PASSWORD}");
            docker_or_fail(&[
                "run",
                "--detach",
                "--name",
                container,
                "--env",
                &password,
                "--publish",
                "127.0.0.1::5432",
                image,
                "-c",
                MAX_CONNECTIONS,
            ]);
        }
    }
    let published = docker_or_fail(&["port", container, "5432/tcp"]);
    published
        .lines()
        .find_map(|line| line.parse().ok())
        .unwrap_or_else(|| failed("the server's port is not published", published))
}

async fn await_answer(address: SocketAddr) {
    let deadline = Instant::now() + STARTUP_BUDGET;
    while !answers(address, LOGIN).await {
        if Instant::now() > deadline {
            failed("the server did not accept connections", address);
        }
        sleep(Duration::from_millis(250)).await;
    }
}

/// Adds a login the server trusts from any host, which Driver-Managed
/// Credentials authenticate as.
async fn trust_driver_managed_login(address: SocketAddr, container: String) {
    let control = control(address, MAINTENANCE_DATABASE).await;
    configure(
        &control,
        &format!(
            "do $$ begin create role {DRIVER_MANAGED_LOGIN} login; \
         exception when duplicate_object then null; end $$"
        ),
    )
    .await;
    let hba_file = control
        .query_one(
            "select setting from pg_settings where name = 'hba_file'",
            &[],
        )
        .await
        .unwrap_or_else(|error| failed("the server's hba file is unknown", error))
        .get::<_, String>(0);
    let rule = format!("host all {DRIVER_MANAGED_LOGIN} all trust");
    let script = format!(
        "grep -q '{rule}' \"$1\" || {{ printf '%s\\n' '{rule}' | cat - \"$1\" > /tmp/hba && cat /tmp/hba > \"$1\"; }}"
    );
    spawn_blocking(move || {
        docker_or_fail(&[
            "exec", "--user", "postgres", &container, "sh", "-c", &script, "sh", &hba_file,
        ]);
    })
    .await
    .unwrap_or_else(|error| failed("the server's hba file was not changed", error));
    configure(&control, "select pg_reload_conf()").await;
}

async fn configure(control: &Client, sql: &str) {
    control
        .batch_execute(sql)
        .await
        .unwrap_or_else(|error| failed("the server could not be configured", error));
}
