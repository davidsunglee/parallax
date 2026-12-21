//! A primary and the standby that streams from it, on servers of their own,
//! since a primary that waits for a standby would slow every other test.
//!
//! The primary's commits return once the standby has applied them, so a test
//! reads its own writes through the standby. A commit made while replay is
//! paused would then wait for it to resume, which is what
//! [`ReplicationPair::unwaiting_endpoint`] is for.

use std::fs::File;
use std::net::SocketAddr;
use std::time::Duration;

use parallax_core::Route;
use parallax_postgres::PostgresEndpoint;
use tokio::task::spawn_blocking;
use tokio_postgres::Client;

use crate::roles::APPLICATION_LOGIN;
use crate::server::{
    self, Container, HostRecord, MAINTENANCE_DATABASE, PASSWORD, configure, control, docker,
    docker_or_fail, until,
};
use crate::{TestDatabase, TestServer, failed};

/// The name the standby streams under, which the primary's commits wait for.
const STANDBY: &str = "parallax_standby";
const REPLICATION_LOGIN: &str = "parallax_replication";

/// How long the pair may take to reach a condition it is on its way to.
const CATCH_UP_BUDGET: Duration = Duration::from_secs(60);

/// One test's database on a primary, and the standby that replays it. No other
/// test on the host has a pair until this one is dropped.
#[derive(Debug)]
pub struct ReplicationPair {
    // Dropped before the pair is given up, since dropping it writes to both
    // servers.
    primary: TestDatabase,
    standby_address: SocketAddr,
    standby: Client,
    _in_use: File,
}

impl ReplicationPair {
    pub(crate) async fn provision(server: &TestServer) -> Self {
        let image = (server.image)();
        let name = format!("{}-replication", server::container_name(&image));
        let record = HostRecord::of(&name);
        let in_use = record.lock().await;
        let [primary_address, standby_address] = record
            .answering_or(async || start(&image, &name).await)
            .await;
        let standby = control(standby_address, MAINTENANCE_DATABASE).await;
        // A test killed while it paused replay left it paused.
        resume_replay(&standby).await;
        let primary = control(primary_address, MAINTENANCE_DATABASE).await;
        until(
            &format!("the primary of {name} waiting for its standby"),
            CATCH_UP_BUDGET,
            async || replicates(&primary, "sync_state = 'sync'").await,
        )
        .await;
        Self {
            primary: TestDatabase::create(primary_address).await,
            standby_address,
            standby,
            _in_use: in_use,
        }
    }

    /// The database on the primary, whose endpoints on either route all reach
    /// the primary.
    #[must_use]
    pub fn primary(&self) -> &TestDatabase {
        &self.primary
    }

    /// The writer's endpoint for [`APPLICATION_LOGIN`], whose commits return
    /// without waiting for the standby.
    #[must_use]
    pub fn unwaiting_endpoint(&self) -> PostgresEndpoint {
        let conninfo = self.primary.conninfo(Route::Writer, APPLICATION_LOGIN);
        PostgresEndpoint::new(
            format!("{conninfo} options='-c synchronous_commit=local'"),
            self.primary.password(),
        )
    }

    /// The reader's endpoint for [`APPLICATION_LOGIN`], on the standby.
    #[must_use]
    pub fn standby_endpoint(&self) -> PostgresEndpoint {
        self.primary
            .application_endpoint_at(self.standby_address, Route::Reader)
    }

    /// Stops the standby applying what the primary commits, until the pause
    /// ends.
    pub async fn pause_replay(&self) -> PausedReplay<'_> {
        let paused = PausedReplay { pair: self };
        configure(&self.standby, "select pg_wal_replay_pause()").await;
        until(
            "the standby pausing its replay",
            CATCH_UP_BUDGET,
            async || {
                holds(
                    &self.standby,
                    "select pg_get_wal_replay_pause_state() = 'paused'",
                )
                .await
            },
        )
        .await;
        paused
    }

    /// Waits until the standby has applied everything the primary has
    /// committed.
    async fn replayed(&self) {
        let written: String = self
            .primary
            .control
            .query_one("select cast(pg_current_wal_flush_lsn() as text)", &[])
            .await
            .unwrap_or_else(|error| failed("the primary's log position is unknown", error))
            .get(0);
        let replayed = format!("select pg_last_wal_replay_lsn() >= cast('{written}' as pg_lsn)");
        until(
            "the standby replaying what was committed",
            CATCH_UP_BUDGET,
            async || holds(&self.standby, &replayed).await,
        )
        .await;
    }
}

/// A standby that applies nothing it receives. Dropping this resumes replay,
/// however the test ends.
#[derive(Debug)]
#[must_use = "replay resumes as soon as this is dropped"]
pub struct PausedReplay<'p> {
    pair: &'p ReplicationPair,
}

impl PausedReplay<'_> {
    /// Resumes replay and waits until the standby has passed the primary's
    /// position in the log.
    pub async fn resume(self) {
        let pair = self.pair;
        drop(self);
        pair.replayed().await;
    }
}

impl Drop for PausedReplay<'_> {
    fn drop(&mut self) {
        let standby = self.pair.standby_address;
        server::finish_on_drop("the standby's replay could not be resumed", async move {
            resume_replay(&control(standby, MAINTENANCE_DATABASE).await).await;
        });
    }
}

async fn resume_replay(standby: &Client) {
    configure(standby, "select pg_wal_replay_resume()").await;
}

/// Whether the one value `sql` answers is true.
async fn holds(control: &Client, sql: &str) -> bool {
    control
        .query_one(sql, &[])
        .await
        .unwrap_or_else(|error| failed("the control query failed", error))
        .get(0)
}

/// Whether the standby streams from `primary` in the state `condition` names.
async fn replicates(primary: &Client, condition: &str) -> bool {
    holds(
        primary,
        &format!(
            "select exists (select from pg_stat_replication \
             where application_name = '{STANDBY}' and {condition})"
        ),
    )
    .await
}

/// Starts the primary and then its standby, on a network named `name`, and
/// makes the primary wait for the standby once it streams.
async fn start(image: &str, name: &str) -> [SocketAddr; 2] {
    let [primary, standby] = ["primary", "standby"].map(|role| format!("{name}-{role}"));
    let network = name.to_owned();
    let (kept, copied) = (primary.clone(), standby.clone());
    spawn_blocking(move || {
        if docker(&["network", "inspect", &network]).is_err() {
            docker_or_fail(&["network", "create", &network]);
        }
        // A standby follows only the primary it was copied from.
        if docker(&["inspect", &kept]).is_err() && docker(&["inspect", &copied]).is_ok() {
            docker_or_fail(&["rm", "--force", "--volumes", &copied]);
        }
    })
    .await
    .unwrap_or_else(|error| failed("the pair's network was not made", error));
    let on_network = ["--network", name].map(str::to_owned);
    let primary_address = Container {
        name: primary.clone(),
        image: image.to_owned(),
        options: on_network.to_vec(),
        command: ["-c", "synchronous_commit=remote_apply"]
            .map(str::to_owned)
            .to_vec(),
    }
    .started()
    .await;
    let control = control(primary_address, MAINTENANCE_DATABASE).await;
    // A primary started again waits for a standby that is not up yet.
    configure(&control, "set synchronous_commit = local").await;
    server::set_up_logins(&control, &primary).await;
    configure(
        &control,
        &format!(
            "do $$ begin create role {REPLICATION_LOGIN} replication login password '{PASSWORD}'; \
             exception when duplicate_object then null; end $$"
        ),
    )
    .await;
    let streaming = format!("host replication {REPLICATION_LOGIN} all scram-sha-256");
    server::admit(&control, &primary, streaming).await;
    // The backup keeps this connection string as the standby's own, and with
    // it the name the primary knows the standby by.
    let source = format!(
        "SOURCE=host={primary} user={REPLICATION_LOGIN} password={PASSWORD} \
         application_name={STANDBY}"
    );
    let copy_then_serve = "[ -f \"$PGDATA/standby.signal\" ] \
         || pg_basebackup -d \"$SOURCE\" -D \"$PGDATA\" -R -X stream \
         && exec postgres -c hot_standby_feedback=on";
    let standby_address = Container {
        name: standby,
        image: image.to_owned(),
        options: on_network
            .into_iter()
            .chain(["--user", "postgres", "--env", &source].map(str::to_owned))
            .collect(),
        command: ["sh", "-c", copy_then_serve].map(str::to_owned).to_vec(),
    }
    .started()
    .await;
    until(
        "the standby streaming from its primary",
        CATCH_UP_BUDGET,
        async || replicates(&control, "state = 'streaming'").await,
    )
    .await;
    configure(
        &control,
        &format!("alter system set synchronous_standby_names = '{STANDBY}'"),
    )
    .await;
    configure(&control, "select pg_reload_conf()").await;
    [primary_address, standby_address]
}
