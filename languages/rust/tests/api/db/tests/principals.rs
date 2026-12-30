mod common;

use std::error::Error as _;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use common::{AppError, TestDatabase, Wallet, binding, failure, stored_rows};
use parallax::prelude::*;
use parallax::{ConnectionReleaseDisposition, Database, ErrorKind, ScopedDatabase, Snapshot};
use parallax_fixture_db::{
    DEFAULT_ROLE, PINNED_POSTGRES, REFUSED_ROLE, TENANT_ROLE, TcpRelay, provisioner,
};
use parallax_lifecycle_recorder::LifecycleRecorder;
use parallax_postgres::{PostgresAdapter, PostgresEndpoint, PostgresRole};
use tokio::time::timeout;

#[derive(Entity, Debug, Clone, PartialEq)]
#[parallax(table = "account", optimistic_locking(version: i32))]
pub struct Account {
    #[parallax(primary_key)]
    pub id: i64,
    pub balance: i64,
}

#[derive(Entity, Debug, Clone, PartialEq)]
#[parallax(table = "badge")]
pub struct Badge {
    #[parallax(primary_key, key_sequence("badge_ids", batch_size = 1))]
    pub id: i64,
    pub holder: String,
}

fn model() -> TypedModel {
    TypedModel::builder()
        .entity::<Wallet>()
        .entity::<Account>()
        .entity::<Badge>()
        .build()
        .unwrap()
}

/// A database where the tenant's role reaches ada's wallet and no other, and
/// every write records the role it ran as.
async fn database() -> TestDatabase {
    let database = provisioner().provision(&PINNED_POSTGRES).await;
    database
        .create_tables(model().domain_model(), binding())
        .await;
    for role in [DEFAULT_ROLE, TENANT_ROLE] {
        database.grant_tables("px", role).await;
    }
    database
        .query(&format!(
            "insert into px.wallet (id, owner, balance) values (1, 'ada', 100), (2, 'grace', 250); \
             insert into px.account (id, balance, version) values (1, 100, 1); \
             grant usage on all sequences in schema px to {DEFAULT_ROLE}; \
             alter table px.wallet enable row level security; \
             create policy own on px.wallet to {TENANT_ROLE} using (owner = 'ada'); \
             create policy every on px.wallet to {DEFAULT_ROLE} using (true); \
             create table px.writer (position serial, role text); \
             create function px.log_writer() returns trigger language plpgsql security definer as \
             $$ begin insert into px.writer (role) values (current_setting('role')); \
             return null; end $$; \
             create trigger log_writer after insert or update or delete on px.wallet \
             for each statement execute function px.log_writer(); \
             create trigger log_writer after insert or update or delete on px.badge \
             for each statement execute function px.log_writer()"
        ))
        .await;
    database
}

async fn connect(endpoint: PostgresEndpoint, acquire_timeout: Duration) -> Database {
    let adapter = PostgresAdapter::builder(endpoint.max_size(1))
        .acquire_timeout(acquire_timeout)
        .build();
    Database::connect(adapter, model(), binding())
        .await
        .unwrap()
}

async fn root(database: &TestDatabase) -> Database {
    connect(database.application_endpoint(), Duration::from_secs(10)).await
}

fn tenant(root: &Database) -> ScopedDatabase {
    root.using_principal("ada", PostgresRole::new(TENANT_ROLE).unwrap())
        .unwrap()
}

/// Whose wallets were read, in alphabetical order.
fn owners(wallets: &Snapshot<Wallet>) -> Vec<String> {
    let mut owners: Vec<_> = wallets.iter().map(|wallet| wallet.owner.clone()).collect();
    owners.sort();
    owners
}

#[tokio::test(flavor = "multi_thread")]
async fn a_principal_s_work_runs_as_its_role_and_other_work_does_not() {
    let database = database().await;
    let root = root(&database).await;
    let (tenant, login) = (tenant(&root), root.using_database_login());

    let found = tenant.find(Wallet::all()).await.unwrap();
    assert_eq!(owners(&found), ["ada"]);
    let mut stream = tenant.stream(Wallet::all()).page_size(1);
    let mut streamed = Vec::new();
    while let Some(wallet) = stream.try_next().await.unwrap() {
        streamed.push(wallet.owner.clone());
    }
    assert_eq!(streamed, ["ada"]);
    let read = tenant
        .read_only(async |tx| Ok::<_, AppError>(owners(&tx.find(Wallet::all()).await?)))
        .await
        .unwrap();
    assert_eq!(read, ["ada"]);

    for scope in [&tenant, &login] {
        scope
            .transact(async |tx| {
                let wallet = tx.find(Wallet::filter(|w| w.id.eq(1))).one().await?;
                let raised = wallet.balance + 1;
                Ok::<_, AppError>(tx.amend(wallet.edit(|w| w.balance.set(raised))).await?)
            })
            .await
            .unwrap();
    }
    assert_eq!(
        stored_rows(&database, "select role from px.writer order by position").await,
        [TENANT_ROLE, DEFAULT_ROLE]
    );
    let found = login.find(Wallet::all()).await.unwrap();
    assert_eq!(owners(&found), ["ada", "grace"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn every_attempt_of_a_retried_transaction_runs_as_its_principal() {
    let database = database().await;
    let tenant = tenant(&root(&database).await);
    let attempts = Mutex::new(Vec::new());
    tenant
        .transact(async |tx| {
            let seen = owners(&tx.find(Wallet::all()).await?);
            let account = tx.find(Account::filter(|a| a.id.eq(1))).one().await?;
            let first = {
                let mut attempts = attempts.lock().unwrap();
                attempts.push(seen);
                attempts.len() == 1
            };
            if first {
                database
                    .query("update px.account set version = version + 1 where id = 1")
                    .await;
            }
            Ok::<_, AppError>(tx.amend(account.edit(|a| a.balance.set(101))).await?)
        })
        .await
        .unwrap();
    assert_eq!(attempts.into_inner().unwrap(), [["ada"], ["ada"]]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_principal_s_key_is_reserved_by_the_login_and_its_row_written_as_its_role() {
    let database = database().await;
    let tenant = tenant(&root(&database).await);
    let id = tenant
        .transact(async |tx| {
            let id = tx.next_key::<Badge>().await?;
            let holder = "ada".to_owned();
            tx.insert(Badge { id, holder }).await?;
            Ok::<_, AppError>(id)
        })
        .await
        .unwrap();
    assert_eq!(id, 1);
    assert_eq!(
        stored_rows(&database, "select role from px.writer").await,
        [TENANT_ROLE]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_scope_names_its_subject_and_not_the_role_it_runs_as() {
    let database = database().await;
    let root = root(&database).await;
    for subject in ["ada", " Ada ", "DB-LOGIN:ada"] {
        let scope = root
            .using_principal(subject, PostgresRole::new(TENANT_ROLE).unwrap())
            .unwrap();
        let shown = format!("{scope:?}");
        assert!(shown.contains(&format!("actor: {subject},")), "{shown}");
        assert!(!shown.contains(TENANT_ROLE), "{shown}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_subject_no_principal_can_have_is_refused() {
    let database = database().await;
    let root = root(&database).await;
    for subject in ["", "db-login:", "db-login:ada"] {
        assert_eq!(
            failure(root.using_principal(subject, PostgresRole::new(TENANT_ROLE).unwrap())),
            (ErrorKind::Usage, "principal-invalid"),
            "{subject:?}"
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn an_observed_principal_s_read_waits_until_its_role_is_reset() {
    let database = database().await;
    let recorder = LifecycleRecorder::default();
    let adapter = PostgresAdapter::builder(database.endpoint().max_size(1)).build();
    let root = Database::connect(adapter, model(), binding())
        .add_lifecycle_provider(recorder.clone())
        .await
        .unwrap();
    let read = tenant(&root).find(Wallet::all()).await.unwrap();
    assert_eq!(owners(&read), ["ada"]);
    let events = recorder.events();
    let [.., released, finished] = &events[..] else {
        panic!("a read releases its connection and finishes");
    };
    assert_eq!(
        released.cleanup(),
        Some((ConnectionReleaseDisposition::Returned, &[][..]))
    );
    assert_eq!(finished.to_string(), "readFinished 1 completed");
}

#[tokio::test(flavor = "multi_thread")]
async fn work_whose_role_the_server_refuses_fails_for_good_and_names_no_role() {
    let database = database().await;
    let root = root(&database).await;
    let refused = root
        .using_principal("ada", PostgresRole::new(REFUSED_ROLE).unwrap())
        .unwrap();
    let entered = AtomicUsize::new(0);
    let read = refused.find(Wallet::all()).await.unwrap_err();
    let transacted = refused
        .transact(async |_| {
            entered.fetch_add(1, Ordering::SeqCst);
            Ok(())
        })
        .await
        .unwrap_err();
    for error in [read, transacted] {
        assert_eq!(
            (error.kind(), error.code(), error.is_transient()),
            (ErrorKind::Unavailable, "authorization-failed", false)
        );
        let cause = error.source().unwrap();
        let told = format!("{error} {error:?} {cause} {cause:?}");
        assert!(!told.contains(REFUSED_ROLE), "{told}");
        assert!(cause.source().is_none());
    }
    assert_eq!(entered.into_inner(), 0);
}

/// The tenant's scope on a root whose connections run through the relay.
async fn relayed(database: &TestDatabase, acquire_timeout: Duration) -> (TcpRelay, ScopedDatabase) {
    let relay = database.relay().await;
    let endpoint = database.application_endpoint_through(&relay);
    let root = connect(endpoint, acquire_timeout).await;
    let tenant = tenant(&root);
    (relay, tenant)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_transaction_whose_role_is_not_taken_in_time_runs_no_closure() {
    let database = database().await;
    let (relay, tenant) = relayed(&database, Duration::from_secs(1)).await;
    for text in ["set role", "start transaction"] {
        relay.stall_at(text);
        let entered = AtomicUsize::new(0);
        let late = tenant
            .transact(async |_| {
                entered.fetch_add(1, Ordering::SeqCst);
                Ok(())
            })
            .await;
        assert_eq!(
            failure(late),
            (ErrorKind::Unavailable, "connection-unavailable")
        );
        assert_eq!(entered.into_inner(), 0);
        relay.resume();
        let found = tenant.find(Wallet::all()).await.unwrap();
        assert_eq!(owners(&found), ["ada"]);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_result_is_answered_before_its_role_is_given_back() {
    let database = database().await;
    // The stalled reset is given longer than the test waits for a result.
    let (relay, tenant) = relayed(&database, Duration::from_secs(60)).await;
    let answering = Duration::from_secs(10);
    relay.stall_at("reset role");
    let found = timeout(answering, tenant.find(Wallet::all())).await;
    assert_eq!(owners(&found.unwrap().unwrap()), ["ada"]);
    relay.stalled().await;
    relay.resume();

    relay.stall_at("reset role");
    let committed = tenant.transact(async |_| Ok::<_, AppError>("done"));
    let committed = timeout(answering, committed).await;
    assert_eq!(committed.unwrap().unwrap(), "done");
    relay.stalled().await;
}
