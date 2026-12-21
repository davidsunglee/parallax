mod common;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

use common::{
    AppError, Reading, TestDatabase, Wallet, ada, app_failure, binding, connect, database,
    eventually, model, scope,
};
use futures_util::StreamExt;
use futures_util::stream::FuturesUnordered;
use parallax::prelude::*;
use parallax::{Database, ErrorKind, IsolationLevel, ScopedDatabase, Wire};
use parallax_postgres::PostgresAdapter;
use tokio::sync::Notify;
use tokio::task::LocalSet;
use tokio::time::timeout;

/// Makes each wallet's note read back the isolation level and the read-only
/// setting of the transaction that reads it.
async fn note_the_reading_transaction(database: &TestDatabase) {
    database
        .query(
            "alter table px.wallet rename to wallet_rows; \
             create view px.wallet as select owner, id, balance, \
             current_setting('transaction_isolation') || ' ' || \
             current_setting('transaction_read_only') as note from px.wallet_rows",
        )
        .await;
}

/// The isolation level each kind of transaction on `db` resolved, writable
/// first, beside the note a wallet read in it carries.
async fn began(db: &ScopedDatabase) -> [(IsolationLevel, Option<String>); 2] {
    let writable = db
        .transact(async |tx| {
            let wallet = tx.find(Wallet::filter(|w| w.id.eq(1))).one().await?;
            Ok::<_, AppError>((tx.options().isolation(), wallet.note.clone()))
        })
        .await
        .unwrap();
    let read_only = db
        .read_only(async |tx| {
            let wallet = tx.find(Wallet::filter(|w| w.id.eq(1))).one().await?;
            Ok::<_, AppError>((tx.options().isolation(), wallet.note.clone()))
        })
        .await
        .unwrap();
    [writable, read_only]
}

fn at(isolation: IsolationLevel, level: &str) -> [(IsolationLevel, Option<String>); 2] {
    [
        (isolation, Some(format!("{level} off"))),
        (isolation, Some(format!("{level} on"))),
    ]
}

#[tokio::test(flavor = "multi_thread")]
async fn a_transaction_begins_at_read_committed_unless_configured() {
    let database = database().await;
    note_the_reading_transaction(&database).await;
    let db = scope(&database).await;
    assert_eq!(
        began(&db).await,
        at(IsolationLevel::ReadCommitted, "read committed")
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_scope_inherits_its_roots_isolation_level_and_may_override_it() {
    let database = database().await;
    note_the_reading_transaction(&database).await;
    let root = connect(&database).await;
    let db = root
        .with_isolation(IsolationLevel::Serializable)
        .using_database_login();
    let serializable = at(IsolationLevel::Serializable, "serializable");
    assert_eq!(began(&db).await, serializable);
    let overridden = db.with_isolation(IsolationLevel::RepeatableRead);
    assert_eq!(
        began(&overridden).await,
        at(IsolationLevel::RepeatableRead, "repeatable read")
    );
    assert_eq!(began(&db).await, serializable);
    assert_eq!(
        began(&root.using_database_login()).await,
        at(IsolationLevel::ReadCommitted, "read committed")
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_transaction_that_cannot_begin_returns_the_failure_without_running_its_closure() {
    let database = database().await;
    let adapter = PostgresAdapter::builder(database.endpoint().max_size(1))
        .acquire_timeout(Duration::from_millis(200))
        .build();
    let db = Database::connect(adapter, model(), binding())
        .await
        .unwrap()
        .using_database_login()
        .with_isolation(IsolationLevel::Serializable);
    let entered = Arc::new(AtomicBool::new(false));
    let starved = db
        .read_only(async |_| {
            let (other, entered) = (db.clone(), Arc::clone(&entered));
            let starved = tokio::spawn(async move {
                other
                    .transact(async move |_| {
                        entered.store(true, Ordering::SeqCst);
                        Ok::<_, AppError>(())
                    })
                    .await
            });
            Ok::<_, AppError>(starved.await.unwrap())
        })
        .await
        .unwrap();
    assert_eq!(
        app_failure(starved),
        (ErrorKind::Unavailable, "connection-unavailable")
    );
    assert!(!entered.load(Ordering::SeqCst));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_transaction_returns_its_closure_value_once_committed() {
    let database = database().await;
    let db = scope(&database).await;
    let balance = db
        .transact(async |tx| {
            let wallet = tx.find(Wallet::filter(|w| w.id.eq(1))).one().await?;
            Ok::<_, AppError>(wallet.balance)
        })
        .await
        .unwrap();
    assert_eq!(balance, 100);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_closure_error_rolls_back_and_comes_back_unchanged() {
    let database = database().await;
    let db = scope(&database).await;
    let runs = AtomicUsize::new(0);
    let declined = db
        .transact(async |tx| {
            runs.fetch_add(1, Ordering::SeqCst);
            tx.find(Wallet::all()).await?;
            Err::<(), _>(AppError::Declined)
        })
        .await;
    assert!(matches!(declined, Err(AppError::Declined)));
    let declined = db
        .read_only(async |_| {
            runs.fetch_add(1, Ordering::SeqCst);
            Err::<(), _>(AppError::Declined)
        })
        .await;
    assert!(matches!(declined, Err(AppError::Declined)));
    assert_eq!(runs.into_inner(), 2);
    assert_eq!(
        *db.find(Wallet::filter(|w| w.id.eq(1))).one().await.unwrap(),
        ada()
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn each_attempt_reports_the_edition_of_its_root_and_a_refusal_before_adoption_none() {
    let database = database().await;
    let db = scope(&database).await;
    let edition = db.find(Wallet::all()).await.unwrap().edition().clone();
    assert!(edition.as_str().starts_with("static-"), "{edition}");
    let (writable, read) = db
        .transact(async |tx| {
            let read = tx.find(Wallet::all()).await?;
            Ok::<_, AppError>((tx.edition().clone(), read.edition().clone()))
        })
        .await
        .unwrap();
    let read_only = db
        .read_only(async |tx| Ok::<_, AppError>(tx.edition().clone()))
        .await
        .unwrap();
    assert_eq!(
        [writable, read, read_only],
        [edition.clone(), edition.clone(), edition.clone()]
    );
    let other = scope(&database).await;
    assert_ne!(
        other.find(Wallet::all()).await.unwrap().edition(),
        &edition,
        "each root prepares its own selection"
    );
    let nested = db
        .transact(async |_| db.read_only(async |_| Ok::<_, AppError>(())).await)
        .await;
    let Err(AppError::Parallax(refused)) = nested else {
        panic!("expected the nested transaction to be refused, got {nested:?}");
    };
    assert_eq!(
        (refused.code(), refused.edition()),
        ("transaction-nested", None)
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_transaction_nested_on_the_same_task_is_refused() {
    let database = database().await;
    let db = scope(&database).await;
    let nested = db
        .transact(async |_| db.read_only(async |_| Ok::<_, AppError>(())).await)
        .await;
    assert_eq!(
        app_failure(nested),
        (ErrorKind::Usage, "transaction-nested")
    );
    let nested = db
        .read_only(async |_| db.transact(async |_| Ok::<_, AppError>(())).await)
        .await;
    assert_eq!(
        app_failure(nested),
        (ErrorKind::Usage, "transaction-nested")
    );
    let after = db.transact(async |_| Ok::<_, AppError>(1)).await.unwrap();
    assert_eq!(after, 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_transaction_nested_inside_a_combinator_on_the_same_task_is_refused() {
    let database = database().await;
    let db = scope(&database).await;
    let local = LocalSet::new();
    let task = local.spawn_local(async move {
        let joined = db
            .transact(async |_| {
                let (nested, ()) =
                    tokio::join!(db.read_only(async |_| Ok::<_, AppError>(())), async {});
                nested
            })
            .await;
        let unordered = db
            .read_only(async |_| {
                let mut nested: FuturesUnordered<_> =
                    [db.transact(async |_| Ok::<_, AppError>(()))]
                        .into_iter()
                        .collect();
                nested.next().await.unwrap()
            })
            .await;
        (joined, unordered)
    });
    let (joined, unordered) = local.run_until(task).await.unwrap();
    assert_eq!(
        app_failure(joined),
        (ErrorKind::Usage, "transaction-nested")
    );
    assert_eq!(
        app_failure(unordered),
        (ErrorKind::Usage, "transaction-nested")
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_transaction_moved_to_another_task_refuses_one_nested_there() {
    let database = database().await;
    let db = scope(&database).await;
    let started = Arc::new(Notify::new());
    let resume = Arc::new(Notify::new());
    let mut transaction = Box::pin({
        let (started, resume, nested) = (Arc::clone(&started), Arc::clone(&resume), db.clone());
        async move {
            db.transact(async move |_| {
                started.notify_one();
                resume.notified().await;
                nested.read_only(async |_| Ok::<_, AppError>(())).await
            })
            .await
        }
    });
    tokio::select! {
        _ = &mut transaction => unreachable!("the transaction waits to be resumed"),
        () = started.notified() => {}
    }
    let moved = tokio::spawn(transaction);
    resume.notify_one();
    assert_eq!(
        app_failure(moved.await.unwrap()),
        (ErrorKind::Usage, "transaction-nested")
    );
}

/// Counts the wallets in a transaction of its own, then nests one
/// transaction inside another.
async fn read_then_nest(db: ScopedDatabase) -> (Result<usize, AppError>, Result<(), AppError>) {
    let wallets = db
        .read_only(async |tx| Ok::<_, AppError>(tx.find(Wallet::all()).await?.len()))
        .await;
    let nested = db
        .read_only(async |_| db.read_only(async |_| Ok::<_, AppError>(())).await)
        .await;
    (wallets, nested)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_local_task_polled_inside_a_transaction_runs_its_own() {
    let database = database().await;
    let db = scope(&database).await;
    let ((wallets, nested_on_local), nested_after) = db
        .transact(async |_| {
            let local = LocalSet::new();
            let child = local.spawn_local(read_then_nest(db.clone()));
            let on_local = local.run_until(child).await.unwrap();
            let nested_after = db.read_only(async |_| Ok::<_, AppError>(())).await;
            Ok::<_, AppError>((on_local, nested_after))
        })
        .await
        .unwrap();
    assert_eq!(wallets.unwrap(), 2);
    assert_eq!(
        app_failure(nested_on_local),
        (ErrorKind::Usage, "transaction-nested")
    );
    assert_eq!(
        app_failure(nested_after),
        (ErrorKind::Usage, "transaction-nested")
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn transactions_on_other_tasks_run_side_by_side() {
    let database = database().await;
    let db = scope(&database).await;
    let other = db.clone();
    let (mine, theirs) = tokio::join!(
        db.read_only(async |tx| Ok::<_, AppError>(tx.find(Wallet::all()).await?.len())),
        tokio::spawn(async move {
            other
                .read_only(async |tx| {
                    Ok::<_, AppError>(tx.find(Wire::query("Wallet")).await?.len())
                })
                .await
                .unwrap()
        }),
    );
    assert_eq!((mine.unwrap(), theirs.unwrap()), (2, 2));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_swallowed_statement_failure_still_rolls_the_attempt_back() {
    let database = database().await;
    let db = scope(&database).await;
    database.query("drop table px.reading").await;
    let runs = AtomicUsize::new(0);
    let outcome = db
        .transact(async |tx| {
            runs.fetch_add(1, Ordering::SeqCst);
            let failed = tx.find(Reading::all()).await;
            assert_eq!(failed.unwrap_err().kind(), ErrorKind::Database);
            let refused = tx.find(Wallet::all()).await.unwrap_err();
            assert_eq!(refused.kind(), ErrorKind::Database);
            Ok::<_, AppError>(())
        })
        .await;
    assert_eq!(app_failure(outcome).0, ErrorKind::Database);
    assert_eq!(runs.into_inner(), 1);
    assert_eq!(db.find(Wallet::all()).await.unwrap().len(), 2);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_dropped_operation_makes_the_attempt_rollback_only() {
    let database = database().await;
    let db = scope(&database).await;
    database
        .query("begin; select * from px.wallet where id = 1 for update")
        .await;
    let runs = AtomicUsize::new(0);
    let outcome = db
        .transact(async |tx| {
            runs.fetch_add(1, Ordering::SeqCst);
            let blocked = timeout(
                Duration::from_millis(200),
                tx.find(Wallet::filter(|w| w.id.eq(1))).one(),
            )
            .await;
            assert!(blocked.is_err());
            let refused = tx.find(Wallet::all()).await.unwrap_err();
            assert_eq!(refused.code(), "attempt-rollback-only");
            Ok::<_, AppError>(())
        })
        .await;
    database.query("rollback").await;
    assert_eq!(
        app_failure(outcome),
        (ErrorKind::Usage, "attempt-rollback-only")
    );
    assert_eq!(runs.into_inner(), 1);
    eventually("the suspect connection closing", || async {
        database.sessions().await <= 1
    })
    .await;
    assert_eq!(db.find(Wallet::all()).await.unwrap().len(), 2);
}

#[tokio::test(flavor = "multi_thread")]
async fn dropping_a_blocked_transaction_cancels_the_read_and_rolls_back_the_flushed_delete() {
    let database = database().await;
    let db = scope(&database).await;
    database
        .query("begin; select * from px.wallet where id = 1 for update")
        .await;
    let blocked = || async {
        database
            .query(
                "select exists (select from pg_locks where not granted \
                 and pg_backend_pid() = any(pg_blocking_pids(pid)))",
            )
            .await[0][0]
            .as_deref()
            == Some("t")
    };
    let runs = AtomicUsize::new(0);
    let transaction = db.transact(async |tx| {
        runs.fetch_add(1, Ordering::SeqCst);
        let grace = tx.find(Wallet::filter(|w| w.id.eq(2))).one().await?;
        tx.delete(&grace).await?;
        assert!(tx.find(Wallet::filter(|w| w.id.eq(2))).await?.is_empty());
        tx.find(Wallet::filter(|w| w.id.eq(1))).one().await?;
        Ok::<_, AppError>(())
    });
    tokio::select! {
        result = transaction => panic!("the read should block, got {result:?}"),
        () = eventually("the read waiting on the row lock", blocked) => {}
    }
    eventually("the abandoned statement being cancelled", || async {
        !blocked().await
    })
    .await;
    assert_eq!(runs.into_inner(), 1);
    database.query("rollback").await;
    let wallets = db
        .transact(async |tx| Ok::<_, AppError>(tx.find(Wallet::all()).await?.len()))
        .await
        .unwrap();
    assert_eq!(wallets, 2);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_database_login_scope_names_the_login_its_root_authenticated_as() {
    let database = database().await;
    let db = scope(&database).await;
    assert!(
        format!("{db:?}").contains("actor: db-login:postgres"),
        "{db:?}"
    );
}
