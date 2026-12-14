mod common;

use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use common::{AppError, TestDatabase, Wallet, adapter, binding};
use parallax::prelude::*;
use parallax::{AdaptiveBackoff, Database, ErrorKind, IsolationLevel, RetryPolicy, ScopedDatabase};
use parallax_fixture_db::{PINNED_POSTGRES, provisioner};

/// An entity whose writes gate on a version, so a concurrent write is an
/// optimistic lock conflict.
#[derive(Entity, Debug, Clone, PartialEq)]
#[parallax(table = "account", optimistic_locking(version: i32))]
pub struct Account {
    #[parallax(primary_key)]
    pub id: i64,
    pub balance: i64,
}

fn model() -> TypedModel {
    TypedModel::builder()
        .entity::<Account>()
        .entity::<Wallet>()
        .build()
        .unwrap()
}

/// A database holding account 1 at version 1 and wallet 1.
async fn database() -> TestDatabase {
    let database = provisioner().provision(&PINNED_POSTGRES).await;
    database
        .create_tables(model().domain_model(), binding())
        .await;
    database
        .query(
            "insert into px.account (id, balance, version) values (1, 100, 1); \
             insert into px.wallet (id, owner, balance) values (1, 'ada', 100)",
        )
        .await;
    database
}

async fn connect(database: &TestDatabase) -> Database {
    Database::connect(adapter(database), model(), binding())
        .await
        .unwrap()
}

async fn scope(database: &TestDatabase) -> ScopedDatabase {
    connect(database).await.using_database_login()
}

/// The stored account as `balance version`.
async fn account(database: &TestDatabase) -> String {
    database
        .query("select balance, version from px.account where id = 1")
        .await
        .remove(0)
        .into_iter()
        .map(Option::unwrap)
        .collect::<Vec<_>>()
        .join(" ")
}

/// Moves the stored account on, as another session's committed write.
async fn write_concurrently(database: &TestDatabase) {
    database
        .query("update px.account set balance = balance + 400, version = version + 1 where id = 1")
        .await;
}

/// Adds one to the account `tx` reads, first moving it on concurrently when
/// `interfere` holds, and answers the balance it wrote.
async fn add_one(
    tx: &parallax::TxnContext,
    database: &TestDatabase,
    interfere: bool,
) -> Result<i64, parallax::Error> {
    let account = tx.find(Account::filter(|a| a.id.eq(1))).one().await?;
    if interfere {
        write_concurrently(database).await;
    }
    let raised = account.balance + 1;
    tx.amend(account.edit(|a| a.balance.set(raised))).await?;
    Ok(raised)
}

#[tokio::test(flavor = "multi_thread")]
async fn an_optimistic_lock_conflict_runs_the_closure_again_from_a_fresh_read() {
    let database = database().await;
    let db = scope(&database).await;
    let runs = AtomicUsize::new(0);
    let written = db
        .transact(async |tx| {
            let first = runs.fetch_add(1, Ordering::SeqCst) == 0;
            Ok::<_, AppError>(add_one(tx, &database, first).await?)
        })
        .await
        .unwrap();
    assert_eq!((runs.into_inner(), written), (2, 501));
    assert_eq!(account(&database).await, "501 3");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_conflict_the_closure_swallows_still_runs_it_again() {
    let database = database().await;
    let db = scope(&database).await;
    let runs = AtomicUsize::new(0);
    db.transact(async |tx| {
        let first = runs.fetch_add(1, Ordering::SeqCst) == 0;
        add_one(tx, &database, first).await?;
        let flushed = tx.find(Account::all()).await.map(drop);
        if first {
            assert_eq!(flushed.unwrap_err().code(), "optimistic-lock-conflict");
        }
        Ok::<_, AppError>(())
    })
    .await
    .unwrap();
    assert_eq!(runs.into_inner(), 2);
    assert_eq!(account(&database).await, "501 3");
}

#[tokio::test(flavor = "multi_thread")]
async fn disabling_optimistic_replay_returns_the_conflict_at_either_flush() {
    for flush_inside in [false, true] {
        let database = database().await;
        let db = scope(&database)
            .await
            .with_retry_policy(RetryPolicy::new(2).with_retry_optimistic_conflicts(false));
        let runs = AtomicUsize::new(0);
        let failure = db
            .transact(async |tx| {
                runs.fetch_add(1, Ordering::SeqCst);
                add_one(tx, &database, true).await?;
                if flush_inside {
                    tx.find(Account::all()).await?;
                }
                Ok::<_, parallax::Error>(())
            })
            .await
            .unwrap_err();
        assert_eq!(failure.code(), "optimistic-lock-conflict");
        assert!(!failure.to_string().contains("bounded retry exhausted"));
        assert_eq!(runs.into_inner(), 1);
        assert_eq!(account(&database).await, "500 2");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_spent_bound_returns_the_last_conflict_noting_the_attempts() {
    let database = database().await;
    let db = scope(&database)
        .await
        .with_retry_policy(RetryPolicy::new(2));
    let runs = AtomicUsize::new(0);
    let result = db
        .transact(async |tx| {
            runs.fetch_add(1, Ordering::SeqCst);
            Ok::<_, AppError>(add_one(tx, &database, true).await?)
        })
        .await;
    let Err(AppError::Parallax(failure)) = result else {
        panic!("expected a Parallax failure, got {result:?}");
    };
    assert_eq!(
        (failure.kind(), failure.code()),
        (ErrorKind::Conflict, "optimistic-lock-conflict")
    );
    assert!(
        failure
            .to_string()
            .ends_with("bounded retry exhausted after 3 attempts (max_retries=2)"),
        "{failure}"
    );
    assert_eq!(runs.into_inner(), 3);
    assert_eq!(account(&database).await, "1300 4");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_closure_that_returns_its_own_error_for_a_conflict_runs_again_and_returns_that_error() {
    let database = database().await;
    let db = scope(&database)
        .await
        .with_retry_policy(RetryPolicy::new(1));
    let runs = AtomicUsize::new(0);
    let result = db
        .transact(async |tx| {
            runs.fetch_add(1, Ordering::SeqCst);
            add_one(tx, &database, true).await?;
            tx.find(Account::all())
                .await
                .map_err(|_| AppError::Declined)?;
            Ok(())
        })
        .await;
    assert!(matches!(result, Err(AppError::Declined)), "{result:?}");
    assert_eq!(runs.into_inner(), 2);
    assert_eq!(account(&database).await, "900 3");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_serialization_failure_runs_the_closure_again_in_a_fresh_snapshot() {
    let database = database().await;
    let db = scope(&database)
        .await
        .with_isolation(IsolationLevel::RepeatableRead);
    let failed = std::sync::Mutex::new(Vec::new());
    db.transact(async |tx| {
        let first = failed.lock().unwrap().is_empty();
        let flushed = match add_one(tx, &database, first).await {
            Ok(_) => tx.find(Account::all()).await.map(drop),
            Err(error) => Err(error),
        };
        if let Err(error) = &flushed {
            let code = error.as_database_error().unwrap().native_code();
            failed.lock().unwrap().push(code.map(str::to_owned));
        }
        Ok::<_, AppError>(flushed?)
    })
    .await
    .unwrap();
    assert_eq!(failed.into_inner().unwrap(), [Some("40001".to_owned())]);
    assert_eq!(account(&database).await, "501 3");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_lock_wait_timeout_ends_the_invocation_after_one_run() {
    let database = database().await;
    database
        .query(
            "do $$ begin execute format('alter database %I set lock_timeout = %L', \
             current_database(), '200ms'); end $$",
        )
        .await;
    let db = scope(&database).await;
    database
        .query("begin; select * from px.wallet where id = 1 for update")
        .await;
    let runs = AtomicUsize::new(0);
    let result = db
        .transact(async |tx| {
            runs.fetch_add(1, Ordering::SeqCst);
            tx.find(Wallet::filter(|w| w.id.eq(1))).one().await?;
            Ok::<_, AppError>(())
        })
        .await;
    database.query("rollback").await;
    let Err(AppError::Parallax(failure)) = result else {
        panic!("expected a Parallax failure, got {result:?}");
    };
    assert_eq!(
        failure.as_database_error().unwrap().native_code(),
        Some("55P03")
    );
    assert!(failure.is_transient());
    assert_eq!(runs.into_inner(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_transaction_reads_back_the_retry_policy_its_root_or_scope_carries() {
    let database = database().await;
    let patient = RetryPolicy::new(20)
        .with_retry_deadlocks(false)
        .with_retry_temporal_conflicts(false)
        .with_backoff(
            AdaptiveBackoff::new(Duration::from_millis(20), Duration::from_secs(2)).unwrap(),
        );
    let root = connect(&database).await;
    let policies = async |db: &ScopedDatabase| {
        let writable = db
            .transact(async |tx| Ok::<_, AppError>(tx.options().retry_policy()))
            .await
            .unwrap();
        let read_only = db
            .read_only(async |tx| Ok::<_, AppError>(tx.options().retry_policy()))
            .await
            .unwrap();
        [writable, read_only]
    };
    assert_eq!(
        policies(&root.using_database_login()).await,
        [RetryPolicy::default(); 2]
    );
    let inherited = root.with_retry_policy(patient).using_database_login();
    assert_eq!(policies(&inherited).await, [patient; 2]);
    let once = inherited.with_retry_policy(RetryPolicy::new(0));
    assert_eq!(policies(&once).await, [RetryPolicy::new(0); 2]);
    assert_eq!(policies(&inherited).await, [patient; 2]);
}
