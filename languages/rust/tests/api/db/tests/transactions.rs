mod common;

use std::time::Duration;

use common::{AppError, Reading, Wallet, ada, app_failure, database, scope};
use parallax::prelude::*;
use parallax::{ErrorKind, Wire};
use tokio::time::{sleep, timeout};

/// Waits until `condition` holds, failing the test after ten seconds.
async fn eventually<F: std::future::Future<Output = bool>>(
    what: &str,
    mut condition: impl FnMut() -> F,
) {
    for _ in 0..200 {
        if condition().await {
            return;
        }
        sleep(Duration::from_millis(50)).await;
    }
    panic!("{what} never happened");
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
    let declined = db
        .transact(async |tx| {
            tx.find(Wallet::all()).await?;
            Err::<(), _>(AppError::Declined)
        })
        .await;
    assert!(matches!(declined, Err(AppError::Declined)));
    let declined = db
        .read_only(async |_| Err::<(), _>(AppError::Declined))
        .await;
    assert!(matches!(declined, Err(AppError::Declined)));
    assert_eq!(
        *db.find(Wallet::filter(|w| w.id.eq(1))).one().await.unwrap(),
        ada()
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
    let outcome = db
        .transact(async |tx| {
            let failed = tx.find(Reading::all()).await;
            assert_eq!(failed.unwrap_err().kind(), ErrorKind::Database);
            let refused = tx.find(Wallet::all()).await.unwrap_err();
            assert_eq!(refused.kind(), ErrorKind::Database);
            Ok::<_, AppError>(())
        })
        .await;
    assert_eq!(app_failure(outcome).0, ErrorKind::Database);
    assert_eq!(db.find(Wallet::all()).await.unwrap().len(), 2);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_dropped_operation_makes_the_attempt_rollback_only() {
    let database = database().await;
    let db = scope(&database).await;
    database
        .query("begin; select * from px.wallet where id = 1 for update")
        .await;
    let outcome = db
        .transact(async |tx| {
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
    eventually("the suspect connection closing", || async {
        database.sessions().await <= 1
    })
    .await;
    assert_eq!(db.find(Wallet::all()).await.unwrap().len(), 2);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_transaction_dropped_before_its_commit_is_cleaned_up_in_the_background() {
    let database = database().await;
    let db = scope(&database).await;
    database
        .query("begin; select * from px.wallet where id = 1 for update")
        .await;
    let abandoned = timeout(
        Duration::from_millis(200),
        db.transact(async |tx| {
            tx.find(Wallet::filter(|w| w.id.eq(1))).one().await?;
            Ok::<_, AppError>(())
        }),
    )
    .await;
    assert!(abandoned.is_err());
    eventually("the abandoned statement being cancelled", || async {
        database
            .query("select count(*) from pg_stat_activity where datname = current_database() and wait_event_type = 'Lock'")
            .await[0][0]
            .as_deref()
            == Some("0")
    })
    .await;
    database.query("rollback").await;
    let wallets = db
        .transact(async |tx| Ok::<_, AppError>(tx.find(Wallet::all()).await?.len()))
        .await
        .unwrap();
    assert_eq!(wallets, 2);
}
