mod common;

use std::collections::VecDeque;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use common::{AppError, TestDatabase, binding};
use parallax::prelude::*;
use parallax::{
    AdaptiveBackoff, Database, ErrorKind, RetryPolicy, ScopedDatabase, TemporalBound, Timestamp,
    Value,
};
use parallax_fixture_db::{PINNED_POSTGRES, provisioner};
use parallax_postgres::PostgresAdapter;

#[derive(Entity, Debug, Clone, PartialEq)]
#[parallax(table = "balance", temporality = transaction_time)]
pub struct Balance {
    #[parallax(primary_key)]
    pub id: i64,
    pub account: String,
    pub amount: i64,
}

fn model() -> TypedModel {
    TypedModel::builder().entity::<Balance>().build().unwrap()
}

fn at(spelled: &str) -> Timestamp {
    spelled.parse().unwrap()
}

fn month(month: u32) -> Timestamp {
    at(&format!("2025-{month:02}-01T00:00:00Z"))
}

/// A clock answering its instants in turn, its last one once they run out,
/// which counts its calls.
#[derive(Clone)]
struct Scripted {
    instants: Arc<Mutex<VecDeque<Timestamp>>>,
    calls: Arc<AtomicUsize>,
}

impl Scripted {
    fn answering(instants: impl IntoIterator<Item = Timestamp>) -> Self {
        Self {
            instants: Arc::new(Mutex::new(instants.into_iter().collect())),
            calls: Arc::default(),
        }
    }

    fn now(&self) -> Timestamp {
        self.calls.fetch_add(1, Ordering::SeqCst);
        let mut instants = self.instants.lock().unwrap();
        if instants.len() > 1 {
            instants.pop_front().unwrap()
        } else {
            instants[0]
        }
    }

    fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }
}

/// Balance 7 is current from January 2025; balance 5's one milestone was
/// current from January until June 2025.
async fn database() -> TestDatabase {
    let database = provisioner().provision(&PINNED_POSTGRES).await;
    database
        .create_tables(model().domain_model(), binding())
        .await;
    database
        .query(
            "insert into px.balance (id, account, amount, in_z, out_z) values \
             (7, 'G', 70, '2025-01-01Z', 'infinity'), \
             (5, 'E', 50, '2025-01-01Z', '2025-06-01Z')",
        )
        .await;
    database
}

/// A root on `clock`, retrying up to twice with a short backoff, under
/// `policy`'s switches.
async fn connect(
    database: &TestDatabase,
    clock: &Scripted,
    policy: impl FnOnce(RetryPolicy) -> RetryPolicy,
) -> ScopedDatabase {
    let scripted = clock.clone();
    let adapter = PostgresAdapter::builder(database.endpoint().max_size(2)).build();
    let backoff = AdaptiveBackoff::new(Duration::from_millis(1), Duration::from_millis(2)).unwrap();
    Database::builder(adapter, model(), binding())
        .clock(move || scripted.now())
        .connect()
        .await
        .unwrap()
        .using_database_login()
        .with_retry_policy(policy(RetryPolicy::new(2).with_backoff(backoff)))
}

/// Where a write of an attempt flushes.
#[derive(Clone, Copy)]
enum Flush {
    /// At a read after the write.
    Read,
    Commit,
}

/// Amends balance 7 in one attempt after another, flushing as `flush` says,
/// answering what the transaction returned and how many attempts ran.
async fn amend(db: &ScopedDatabase, flush: Flush) -> (Result<(), parallax::Error>, usize) {
    let attempts = AtomicUsize::new(0);
    let returned = db
        .transact(async |tx| {
            attempts.fetch_add(1, Ordering::SeqCst);
            let seven = tx.find(Balance::filter(|b| b.id.eq(7))).one().await?;
            tx.amend(seven.edit(|b| b.amount.set(seven.amount + 1)))
                .await?;
            if let Flush::Read = flush {
                tx.find(Balance::all()).await?;
            }
            Ok::<_, parallax::Error>(())
        })
        .await;
    (returned, attempts.into_inner())
}

/// Inserts balance 5 in one attempt after another, flushing as `flush`
/// says.
async fn reopen(db: &ScopedDatabase, flush: Flush) -> (Result<(), parallax::Error>, usize) {
    let attempts = AtomicUsize::new(0);
    let returned = db
        .transact(async |tx| {
            attempts.fetch_add(1, Ordering::SeqCst);
            tx.insert(Balance {
                id: 5,
                account: "E".to_owned(),
                amount: 51,
            })
            .await?;
            if let Flush::Read = flush {
                tx.find(Balance::all()).await?;
            }
            Ok::<_, parallax::Error>(())
        })
        .await;
    (returned, attempts.into_inner())
}

async fn current(db: &ScopedDatabase, id: i64) -> Option<(i64, Timestamp, TemporalBound)> {
    db.find(Balance::filter(|b| b.id.eq(id)))
        .await
        .unwrap()
        .iter()
        .map(|b| (b.amount, b.tx_start(), b.tx_end()))
        .next()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_close_its_instant_cannot_follow_is_a_temporal_conflict_with_no_write() {
    for flush in [Flush::Read, Flush::Commit] {
        let database = database().await;
        let behind = at("2024-06-01T00:00:00Z");
        let clock = Scripted::answering([behind]);
        let db = connect(&database, &clock, |policy| {
            policy.with_retry_temporal_conflicts(false)
        })
        .await;
        let (returned, attempts) = amend(&db, flush).await;
        let conflict = returned.unwrap_err();
        assert_eq!(
            (conflict.kind(), conflict.code(), conflict.is_transient()),
            (ErrorKind::Conflict, "temporal-conflict", true)
        );
        let facts = conflict.as_temporal_conflict().unwrap();
        assert_eq!(
            (
                facts.entity().to_string(),
                facts.key(),
                facts.instant(),
                facts.stored_start()
            ),
            (
                "Balance".to_owned(),
                &[Value::Int64(7)][..],
                behind,
                month(1)
            )
        );
        assert!(conflict.as_write_effect().is_none());
        assert_eq!((attempts, clock.calls()), (1, 1));
        assert_eq!(
            current(&db, 7).await,
            Some((70, month(1), TemporalBound::Infinity))
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_temporal_conflict_is_retried_at_a_fresh_instant_until_the_budget_is_spent() {
    for flush in [Flush::Read, Flush::Commit] {
        let database = database().await;
        let clock = Scripted::answering([at("2024-06-01T00:00:00Z"), month(2)]);
        let db = connect(&database, &clock, |policy| policy).await;
        let (returned, attempts) = amend(&db, flush).await;
        returned.unwrap();
        assert_eq!((attempts, clock.calls()), (2, 2));
        assert_eq!(
            current(&db, 7).await,
            Some((71, month(2), TemporalBound::Infinity))
        );
        let stuck = Scripted::answering([at("2024-06-01T00:00:00Z")]);
        let db = connect(&database, &stuck, |policy| policy).await;
        let (returned, attempts) = amend(&db, flush).await;
        assert_eq!(returned.unwrap_err().code(), "temporal-conflict");
        assert_eq!(attempts, 3);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_temporal_conflict_dooms_its_attempt_and_a_business_decision_ends_it() {
    let database = database().await;
    let clock = Scripted::answering([at("2024-06-01T00:00:00Z")]);
    let db = connect(&database, &clock, |policy| policy).await;
    let attempts = AtomicUsize::new(0);
    let returned = db
        .transact(async |tx| {
            attempts.fetch_add(1, Ordering::SeqCst);
            let seven = tx.find(Balance::filter(|b| b.id.eq(7))).one().await?;
            tx.amend(seven.edit(|b| b.amount.set(71))).await?;
            let refused = tx.find(Balance::all()).await.unwrap_err();
            let again = tx.find(Balance::all()).await.unwrap_err();
            assert_eq!(
                (refused.code(), again.code()),
                ("temporal-conflict", "temporal-conflict")
            );
            Err::<(), _>(AppError::PriceChanged(refused))
        })
        .await;
    assert!(matches!(returned, Err(AppError::PriceChanged(_))));
    assert_eq!(attempts.into_inner(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_opening_over_the_exclusion_is_a_recognized_overlap() {
    for flush in [Flush::Read, Flush::Commit] {
        let database = database().await;
        let clock = Scripted::answering([month(3)]);
        let db = connect(&database, &clock, |policy| {
            policy.with_retry_exclusion_conflicts(false)
        })
        .await;
        let (returned, attempts) = reopen(&db, flush).await;
        let overlap = returned.unwrap_err();
        assert_eq!(
            (overlap.kind(), overlap.code(), overlap.is_transient()),
            (ErrorKind::Database, "database-statement-failed", false)
        );
        assert!(overlap.is_temporal_overlap());
        assert_eq!(
            overlap.as_database_error().unwrap().native_code(),
            Some("23P01")
        );
        assert_eq!(attempts, 1);
        assert_eq!(current(&db, 5).await, None);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_recognized_overlap_is_retried_at_a_fresh_instant_until_the_budget_is_spent() {
    for flush in [Flush::Read, Flush::Commit] {
        let database = database().await;
        let clock = Scripted::answering([month(3), month(7)]);
        let db = connect(&database, &clock, |policy| policy).await;
        let (returned, attempts) = reopen(&db, flush).await;
        returned.unwrap();
        assert_eq!(attempts, 2);
        assert_eq!(
            current(&db, 5).await,
            Some((51, month(7), TemporalBound::Infinity))
        );
        let database = self::database().await;
        let stuck = Scripted::answering([month(3)]);
        let db = connect(&database, &stuck, |policy| policy).await;
        let (returned, attempts) = reopen(&db, flush).await;
        assert!(returned.unwrap_err().is_temporal_overlap());
        assert_eq!(attempts, 3);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn only_the_exclusion_the_binding_names_on_the_written_table_is_an_overlap() {
    let database = database().await;
    let clock = Scripted::answering([month(3)]);
    let db = connect(&database, &clock, |policy| policy).await;
    let duplicate = db
        .transact(async |tx| {
            tx.insert(Balance {
                id: 7,
                account: "G".to_owned(),
                amount: 1,
            })
            .await?;
            Ok::<_, parallax::Error>(())
        })
        .await
        .unwrap_err();
    assert_eq!(
        duplicate.as_database_error().unwrap().native_code(),
        Some("23505")
    );
    assert!(!duplicate.is_temporal_overlap());
    database
        .query(
            "do $$ declare excluded text; begin \
             select conname into excluded from pg_constraint \
             where conrelid = 'px.balance'::regclass and contype = 'x'; \
             execute format('alter table px.balance rename constraint %I to renamed', excluded); \
             end $$",
        )
        .await;
    let (returned, attempts) = reopen(&db, Flush::Commit).await;
    let unattributed = returned.unwrap_err();
    assert_eq!(
        (
            unattributed.as_database_error().unwrap().native_code(),
            unattributed.as_database_error().unwrap().constraint(),
        ),
        (Some("23P01"), Some("renamed"))
    );
    assert!(!unattributed.is_temporal_overlap());
    assert_eq!(attempts, 1);
}
