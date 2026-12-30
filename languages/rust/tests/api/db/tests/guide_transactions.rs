//! The examples of the usage guide's chapter on transactions.

mod common;
mod shop;

use common::{eventually, stored_rows};
use parallax::{Concurrency, ErrorKind, IsolationLevel};
use parallax_fixture_db::TestDatabase;
use parallax_lifecycle_recorder::{EventField, LifecycleRecorder, RecordedEvent};

async fn order(database: &TestDatabase, id: i64) -> String {
    let sql = format!("select status, total, version from shop.orders where id = {id}");
    stored_rows(database, &sql).await.remove(0)
}

/// What `work` answers when another transaction changes the total of order 3 to
/// 90.00 before `work` locks the order, to read or to write it.
async fn overtaken<T>(database: &TestDatabase, work: impl Future<Output = T>) -> T {
    database
        .query(
            "begin; \
             update shop.orders set total = 90.00, version = version + 1 where id = 3",
        )
        .await;
    let overtake = async {
        eventually("the work waiting for the other write", async || {
            let waiting = "select count(*) from pg_locks where not granted \
                           and transactionid = pg_current_xact_id()::xid";
            stored_rows(database, waiting).await == ["1"]
        })
        .await;
        database.query("commit").await;
    };
    tokio::join!(work, overtake).0
}

/// How each attempt `recorder` saw ended, and the code of its failure.
fn attempts(recorder: &LifecycleRecorder) -> Vec<(String, Option<String>)> {
    let text = |event: &RecordedEvent, field| event.text(field).map(str::to_owned);
    let events = recorder.events();
    let finished = events
        .iter()
        .filter(|event| event.transition == "transactionAttemptFinished");
    finished
        .map(|event| {
            let outcome = text(event, EventField::Outcome).unwrap();
            (outcome, text(event, EventField::Code))
        })
        .collect()
}

/// The attempts of a transaction that meets one failure, of the code `failure`.
fn replayed_once(failure: &str) -> [(String, Option<String>); 2] {
    [
        ("rolledBack".to_owned(), Some(failure.to_owned())),
        ("committed".to_owned(), None),
    ]
}

#[tokio::test]
async fn a_closure_s_own_error_rolls_its_transaction_back() {
    // example: transactions-decision
    use parallax::prelude::*;
    use parallax::{ScopedDatabase, TransactionError};
    use rust_decimal::Decimal;

    use crate::shop::Order;

    #[derive(Debug)]
    enum ApprovalError {
        Parallax(parallax::Error),
        OverLimit { total: Decimal },
    }

    impl From<parallax::Error> for ApprovalError {
        fn from(error: parallax::Error) -> Self {
            Self::Parallax(error)
        }
    }

    impl TransactionError for ApprovalError {
        fn parallax_error(&self) -> Option<&parallax::Error> {
            match self {
                Self::Parallax(error) => Some(error),
                Self::OverLimit { .. } => None,
            }
        }
    }

    async fn approve_within(
        db: &ScopedDatabase,
        id: i64,
        limit: Decimal,
    ) -> Result<(), ApprovalError> {
        db.transact(async move |tx| {
            let order = tx.find(Order::filter(|o| o.id.eq(id))).one().await?;
            tx.amend(order.edit(|o| o.status.set("approved"))).await?;
            if order.total > limit {
                return Err(ApprovalError::OverLimit { total: order.total });
            }
            Ok(())
        })
        .await
    }
    // /example

    let (database, db, recorder) = shop::open_recorded().await;
    let refused = approve_within(&db, 1, Decimal::ONE_HUNDRED).await;
    let Err(ApprovalError::OverLimit { total }) = refused else {
        panic!("the limit holds, not {refused:?}");
    };
    assert_eq!(total, Decimal::from(120));
    assert_eq!(order(&database, 1).await, "open 120.00 1");
    approve_within(&db, 2, Decimal::new(35_50, 2))
        .await
        .unwrap();
    assert_eq!(order(&database, 2).await, "approved 35.50 2");
    let missing = approve_within(&db, 9, Decimal::ONE_HUNDRED).await;
    let Err(ApprovalError::Parallax(missing)) = missing else {
        panic!("no such order, not {missing:?}");
    };
    assert_eq!(missing.kind(), ErrorKind::NoResult);

    // The read waits for the other write here, so its failure passes through
    // the closure.
    let locking = db
        .with_isolation(IsolationLevel::RepeatableRead)
        .with_concurrency_preference(Concurrency::Locking);
    let ended = attempts(&recorder).len();
    let approved = approve_within(&locking, 3, Decimal::ONE_HUNDRED);
    overtaken(&database, approved).await.unwrap();
    assert_eq!(order(&database, 3).await, "approved 90.00 3");
    assert_eq!(
        attempts(&recorder)[ended..],
        replayed_once("database-statement-failed")
    );
}

#[tokio::test]
async fn a_function_joins_the_transaction_whose_context_it_takes() {
    // example: transactions-join
    use parallax::prelude::*;
    use parallax::{ScopedDatabase, TransactionContext};

    use crate::shop::{Order, OrderLine};

    async fn set_status(
        tx: &TransactionContext,
        id: i64,
        status: &str,
    ) -> Result<(), parallax::Error> {
        let order = tx.find(Order::filter(|o| o.id.eq(id))).one().await?;
        tx.amend(order.edit(|o| o.status.set(status))).await
    }

    async fn merge(db: &ScopedDatabase, from: i64, into: i64) -> Result<usize, parallax::Error> {
        db.transact(async move |tx| {
            for line in &tx.find(OrderLine::filter(|l| l.order_id.eq(from))).await? {
                tx.amend(line.edit(|l| l.order_id.set(into))).await?;
            }
            set_status(tx, from, "merged").await?;
            let lines = tx.find(OrderLine::filter(|l| l.order_id.eq(into)));
            Ok(lines.await?.len())
        })
        .await
    }
    // /example

    let (database, db) = shop::open().await;
    assert_eq!(merge(&db, 1, 2).await.unwrap(), 3);
    assert_eq!(order(&database, 1).await, "merged 120.00 2");
    assert_eq!(merge(&db, 2, 9).await.unwrap(), 3);
    let missing = merge(&db, 9, 1).await.unwrap_err();
    assert_eq!(missing.kind(), ErrorKind::NoResult);
    let lines = "select distinct order_id from shop.order_line order by 1";
    assert_eq!(stored_rows(&database, lines).await, ["3", "9"]);
}

#[tokio::test]
async fn options_are_set_on_the_scope_a_transaction_runs_in() {
    // example: transactions-options
    use parallax::prelude::*;
    use parallax::{Concurrency, IsolationLevel, ScopedDatabase};
    use rust_decimal::Decimal;

    use crate::shop::{Order, Payment};

    async fn owed(db: &ScopedDatabase) -> Result<Decimal, parallax::Error> {
        db.with_isolation(IsolationLevel::RepeatableRead)
            .read_only(async |tx| {
                let orders = tx.find(Order::all()).await?;
                let payments = tx.find(Payment::all()).await?;
                let ordered: Decimal = orders.iter().map(|order| order.total).sum();
                let paid: Decimal = payments.iter().map(|payment| payment.amount).sum();
                Ok(ordered - paid)
            })
            .await
    }

    async fn close_open_orders(db: &ScopedDatabase) -> Result<(), parallax::Error> {
        db.with_concurrency_preference(Concurrency::Locking)
            .transact(async |tx| {
                for order in &tx.find(Order::filter(|o| o.status.eq("open"))).await? {
                    tx.amend(order.edit(|o| o.status.set("closed"))).await?;
                }
                Ok(())
            })
            .await
    }
    // /example

    let (database, db, recorder) = shop::open_recorded().await;
    assert_eq!(owed(&db).await.unwrap(), Decimal::from(180));
    close_open_orders(&db).await.unwrap();
    assert_eq!(order(&database, 1).await, "closed 120.00 2");
    assert_eq!(order(&database, 2).await, "shipped 35.50 1");
    assert_eq!(order(&database, 3).await, "closed 80.00 2");
    let started: Vec<_> = recorder
        .events()
        .iter()
        .filter(|event| event.transition == "transactionInvocationStarted")
        .map(|event| {
            [
                EventField::AccessMode,
                EventField::Isolation,
                EventField::Concurrency,
            ]
            .map(|field| event.text(field).map(str::to_owned))
        })
        .collect();
    let text = |text: &str| Some(text.to_owned());
    assert_eq!(
        started,
        [
            [text("read-only"), text("repeatable-read"), None],
            [text("read-write"), text("read-committed"), text("locking")],
        ]
    );
}

#[tokio::test]
async fn a_conflict_runs_the_closure_again_from_a_fresh_read() {
    // example: transactions-retry
    use parallax::prelude::*;
    use parallax::{RetryPolicy, ScopedDatabase};
    use rust_decimal::Decimal;

    use crate::shop::Order;

    async fn add_postage(
        db: &ScopedDatabase,
        id: i64,
        postage: Decimal,
    ) -> Result<Decimal, parallax::Error> {
        db.with_retry_policy(RetryPolicy::new(3))
            .transact(async move |tx| {
                let order = tx.find(Order::filter(|o| o.id.eq(id))).one().await?;
                let total = order.total + postage;
                tx.amend(order.edit(|o| o.total.set(total))).await?;
                Ok(total)
            })
            .await
    }
    // /example

    let (database, db, recorder) = shop::open_recorded().await;
    let total = overtaken(&database, add_postage(&db, 3, Decimal::from(5))).await;
    assert_eq!(total.unwrap(), Decimal::from(95));
    assert_eq!(order(&database, 3).await, "open 95.00 3");
    assert_eq!(
        attempts(&recorder),
        replayed_once("optimistic-lock-conflict")
    );
    let policies: Vec<_> = recorder
        .events()
        .iter()
        .filter_map(RecordedEvent::retry_policy)
        .collect();
    assert_eq!(policies, [RetryPolicy::new(3)]);
}
