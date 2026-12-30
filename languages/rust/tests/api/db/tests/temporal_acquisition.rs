mod common;

use std::collections::VecDeque;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use common::{TestDatabase, binding, eventually, failure, log_writes, logged_writes, stored_rows};
use parallax::prelude::*;
use parallax::{AsOf, Concurrency, Database, ErrorKind, RetryPolicy, ScopedDatabase, Timestamp};
use parallax_fixture_db::{PINNED_POSTGRES, provisioner};
use parallax_lifecycle_recorder::LifecycleRecorder;
use parallax_postgres::PostgresAdapter;

#[derive(Entity, Debug, Clone, PartialEq)]
#[parallax(table = "coverage_span", temporality = bitemporal)]
pub struct Span {
    #[parallax(primary_key)]
    pub id: i64,
    pub amount: i64,
    pub label: String,
}

#[derive(Entity, Debug, Clone, PartialEq)]
#[parallax(table = "coverage_ledger", temporality = bitemporal)]
pub struct Ledger {
    #[parallax(primary_key)]
    pub id: i64,
    pub amount: i64,
    pub label: String,
}

#[derive(Entity, Debug, Clone, PartialEq)]
#[parallax(table = "kept_log", temporality = transaction_time)]
pub struct Log {
    #[parallax(primary_key)]
    pub id: i64,
    pub amount: i64,
}

#[derive(Entity, Debug, Clone, PartialEq)]
#[parallax(table = "remark")]
pub struct Remark {
    #[parallax(primary_key)]
    pub id: i64,
    pub text: String,
}

fn model() -> TypedModel {
    TypedModel::builder()
        .entity::<Span>()
        .entity::<Ledger>()
        .entity::<Log>()
        .entity::<Remark>()
        .build()
        .unwrap()
}

fn at(spelled: &str) -> Timestamp {
    spelled.parse().unwrap()
}

fn month(month: u32) -> Timestamp {
    at(&format!("2024-{month:02}-01T00:00:00Z"))
}

/// A clock answering each of its instants in turn, then its last one for
/// every later call, which counts its calls.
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

/// Spans 1 and 2 and ledger 1 hold 100 from January until June and 150
/// from June without end; span 3 holds 100 from January without end; span
/// 4 holds 10 from January until March and 30 from May without end; span 5
/// holds 100 from January until June and 100 again from June without end;
/// log 1 is current; every row is known from January.
async fn database() -> TestDatabase {
    let database = provisioner().provision(&PINNED_POSTGRES).await;
    database
        .create_tables(model().domain_model(), binding())
        .await;
    database
        .query(
            "insert into px.coverage_span (id, amount, label, from_z, thru_z, in_z, out_z) values \
             (1, 100, 'a', '2024-01-01Z', '2024-06-01Z', '2024-01-01Z', 'infinity'), \
             (1, 150, 'a', '2024-06-01Z', 'infinity', '2024-01-01Z', 'infinity'), \
             (2, 100, 'b', '2024-01-01Z', '2024-06-01Z', '2024-01-01Z', 'infinity'), \
             (2, 150, 'b', '2024-06-01Z', 'infinity', '2024-01-01Z', 'infinity'), \
             (3, 100, 'c', '2024-01-01Z', 'infinity', '2024-01-01Z', 'infinity'), \
             (4, 10, 'd', '2024-01-01Z', '2024-03-01Z', '2024-01-01Z', 'infinity'), \
             (4, 30, 'd', '2024-05-01Z', 'infinity', '2024-01-01Z', 'infinity'), \
             (5, 100, 'e', '2024-01-01Z', '2024-06-01Z', '2024-01-01Z', 'infinity'), \
             (5, 100, 'e', '2024-06-01Z', 'infinity', '2024-01-01Z', 'infinity'); \
             insert into px.coverage_ledger (id, amount, label, from_z, thru_z, in_z, out_z) values \
             (1, 100, 'l', '2024-01-01Z', '2024-06-01Z', '2024-01-01Z', 'infinity'), \
             (1, 150, 'l', '2024-06-01Z', 'infinity', '2024-01-01Z', 'infinity'); \
             insert into px.kept_log (id, amount, in_z, out_z) values \
             (1, 100, '2024-01-01Z', 'infinity'); \
             create extension if not exists pgrowlocks",
        )
        .await;
    database
}

/// A connection whose clock answers one instant a second apart from the
/// first of 2025 on each call.
async fn connect(database: &TestDatabase) -> ScopedDatabase {
    let calls = AtomicUsize::new(0);
    connected(database, move || {
        let step = i64::try_from(calls.fetch_add(1, Ordering::SeqCst)).unwrap() * 1_000_000;
        Timestamp::from_unix_microseconds(at("2025-01-01T00:00:00Z").unix_microseconds() + step)
            .unwrap()
    })
    .await
}

async fn connected(
    database: &TestDatabase,
    clock: impl Fn() -> Timestamp + Send + Sync + 'static,
) -> ScopedDatabase {
    let adapter = PostgresAdapter::builder(database.endpoint().max_size(2)).build();
    Database::connect(adapter, model(), binding())
        .clock(clock)
        .await
        .unwrap()
        .using_database_login()
}

/// Every current row of `table`'s object `id`, in Valid-Time order: its
/// amount and its Valid-Time window's days.
async fn current(database: &TestDatabase, table: &str, id: i64) -> Vec<String> {
    stored_rows(
        database,
        &format!(
            "select amount, (from_z at time zone 'UTC')::date, (thru_z at time zone 'UTC')::date \
             from px.{table} where id = {id} and out_z = 'infinity' order by from_z"
        ),
    )
    .await
}

/// Span `id` as a read at `instant` in Valid Time sees it.
fn span_at(id: i64, instant: Timestamp) -> parallax::TypedQuery<Span> {
    Span::filter(move |s| s.id.eq(id)).valid_time(AsOf(instant))
}

/// Each row of `table` another transaction holds a lock on, as its key, its
/// Valid-Time start's day and the lock's modes, in key and start order.
async fn row_locks(database: &TestDatabase, table: &str) -> Vec<String> {
    stored_rows(
        database,
        &format!(
            "select t.id, (t.from_z at time zone 'UTC')::date, array_to_string(l.modes, ',') \
             from pgrowlocks('px.{table}') l join px.{table} t on t.ctid = l.locked_row \
             order by t.id, t.from_z"
        ),
    )
    .await
}

const GROUPED_CLOSE: &str = "update px.coverage_span t set out_z = v.c3 from \
     unnest(cast($1 as bigint[]), cast($2 as timestamptz[]), cast($3 as timestamptz[])) \
     with ordinality v(c1, c2, c3, ord) where t.id = v.c1 and t.thru_z = v.c2 and t.out_z = $4 \
     returning v.ord";

const LEDGER_CLOSE: &str =
    "update px.coverage_ledger set out_z = $1 where id = $2 and thru_z = $3 and out_z = $4";

const SPAN_OPEN: &str = "insert into px.coverage_span(id, amount, label, from_z, thru_z, in_z, \
     out_z) select * from unnest(cast($1 as bigint[]), cast($2 as bigint[]), cast($3 as text[]), \
     cast($4 as timestamptz[]), cast($5 as timestamptz[]), cast($6 as timestamptz[]), \
     cast($7 as timestamptz[]))";

const LEDGER_OPEN: &str = "insert into px.coverage_ledger(id, amount, label, from_z, thru_z, in_z, \
     out_z) select * from unnest(cast($1 as bigint[]), cast($2 as bigint[]), cast($3 as text[]), \
     cast($4 as timestamptz[]), cast($5 as timestamptz[]), cast($6 as timestamptz[]), \
     cast($7 as timestamptz[]))";

#[tokio::test(flavor = "multi_thread")]
async fn writes_missing_coverage_share_one_locking_read_and_complete_as_one_group() {
    let database = database().await;
    log_writes(&database, "px.coverage_span").await;
    let db = connect(&database)
        .await
        .with_concurrency_preference(Concurrency::Locking);
    db.transact(async |tx| {
        let first = tx.find(span_at(1, month(3))).one().await?;
        let second = tx.find(span_at(2, month(3))).one().await?;
        tx.amend(first.edit(|s| s.amount.set(150))).await?;
        tx.amend(second.edit(|s| s.amount.set(150))).await?;
        tx.find(Remark::all()).await?;
        assert_eq!(
            row_locks(&database, "coverage_span").await,
            [
                "1 2024-01-01 Update",
                "1 2024-06-01 For Share",
                "2 2024-01-01 Update",
                "2 2024-06-01 For Share",
            ],
            "the read shares each tail it kept"
        );
        Ok::<_, parallax::Error>(())
    })
    .await
    .unwrap();
    assert_eq!(logged_writes(&database).await, [GROUPED_CLOSE, SPAN_OPEN]);
    for id in [1, 2] {
        assert_eq!(
            current(&database, "coverage_span", id).await,
            [
                "100 2024-01-01 2024-03-01",
                "150 2024-03-01 2024-06-01",
                "150 2024-06-01 infinity",
            ]
        );
    }
}

/// How the one flush of a locking transaction that assigns span `id`, read in
/// March, the amount `amount` is told, from its start to its end.
async fn flush_assigning(id: i64, amount: i64) -> Vec<String> {
    let database = database().await;
    let recorder = LifecycleRecorder::default();
    let adapter = PostgresAdapter::builder(database.endpoint().max_size(2)).build();
    let db = Database::connect(adapter, model(), binding())
        .add_lifecycle_provider(recorder.clone())
        .await
        .unwrap()
        .using_database_login()
        .with_concurrency_preference(Concurrency::Locking);
    db.transact(async |tx| {
        let span = tx.find(span_at(id, month(3))).one().await?;
        tx.amend(span.edit(|s| s.amount.set(amount))).await
    })
    .await
    .unwrap();
    let transcript = recorder.transcript().into_iter();
    transcript
        .skip_while(|event| !event.starts_with("flushStarted"))
        .take_while(|event| !event.starts_with("releaseStarted"))
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_flush_owns_the_call_that_reads_the_coverage_it_writes_from() {
    assert_eq!(
        flush_assigning(1, 150).await,
        [
            "flushStarted 6<2",
            "databaseCallStarted 7<6",
            "databaseCallFinished 7<6 readCompleted",
            "databaseCallStarted 8<6",
            "databaseCallFinished 8<6 writeCompleted",
            "databaseCallStarted 9<6",
            "databaseCallFinished 9<6 writeCompleted",
            "flushFinished 6<2 completed",
        ]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_flush_whose_writes_change_nothing_makes_no_call() {
    assert_eq!(
        flush_assigning(3, 100).await,
        ["flushStarted 6<2", "flushFinished 6<2 completed"]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn writes_of_one_entity_around_another_entity_s_share_one_span() {
    let database = database().await;
    log_writes(&database, "px.coverage_span").await;
    database
        .query(
            "create trigger log_write after insert or update or delete on px.coverage_ledger \
             for each statement execute function px.log_write()",
        )
        .await;
    let db = connect(&database)
        .await
        .with_concurrency_preference(Concurrency::Locking);
    db.transact(async |tx| {
        let first = tx.find(span_at(1, month(3))).one().await?;
        let second = tx.find(span_at(2, month(3))).one().await?;
        let ledger = tx
            .find(Ledger::filter(|l| l.id.eq(1)).valid_time(AsOf(month(3))))
            .one()
            .await?;
        tx.amend(first.edit(|s| s.amount.set(150))).await?;
        tx.amend(ledger.edit(|l| l.amount.set(150))).await?;
        tx.amend(second.edit(|s| s.amount.set(150))).await?;
        Ok::<_, parallax::Error>(())
    })
    .await
    .unwrap();
    assert_eq!(
        logged_writes(&database).await,
        [GROUPED_CLOSE, SPAN_OPEN, LEDGER_CLOSE, LEDGER_OPEN],
        "neither span depends on the ledger, so both join one batch and are read together"
    );
    assert_eq!(
        current(&database, "coverage_ledger", 1).await,
        [
            "100 2024-01-01 2024-03-01",
            "150 2024-03-01 2024-06-01",
            "150 2024-06-01 infinity",
        ]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn edits_through_flushed_insertions_revise_their_rows_as_one_group() {
    let database = database().await;
    log_writes(&database, "px.kept_log").await;
    let db = connect(&database).await;
    db.transact(async |tx| {
        let third = tx.insert(Log { id: 3, amount: 100 }).await?;
        let fourth = tx.insert(Log { id: 4, amount: 100 }).await?;
        tx.find(Log::filter(|l| l.id.gt(2))).await?;
        tx.amend(third.edit(|l| l.amount.set(130))).await?;
        tx.amend(fourth.edit(|l| l.amount.set(140))).await?;
        Ok::<_, parallax::Error>(())
    })
    .await
    .unwrap();
    let written = logged_writes(&database).await;
    assert_eq!(written.len(), 2, "{written:?}");
    assert_eq!(
        written[1],
        "update px.kept_log t set amount = v.c3 from unnest(cast($1 as bigint[]), \
         cast($2 as timestamptz[]), cast($3 as bigint[])) with ordinality v(c1, c2, c3, ord) \
         where t.id = v.c1 and t.out_z = $4 and t.in_z = v.c2 returning v.ord"
    );
    assert_eq!(
        stored_rows(
            &database,
            "select id, amount, out_z = 'infinity' from px.kept_log order by id, in_z"
        )
        .await,
        ["1 100 t", "3 130 t", "4 140 t"]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_replacement_completes_the_coverage_it_reads_and_opens_the_gap_it_reaches() {
    let database = database().await;
    let db = connect(&database).await;
    db.transact(async |tx| {
        let january = tx.find(span_at(4, month(1))).one().await?;
        tx.replace(january.edit(|s| {
            s.amount.set(40);
            s.label.set("r");
        }))
        .until(month(6))
        .await?;
        Ok::<_, parallax::Error>(())
    })
    .await
    .unwrap();
    assert_eq!(
        current(&database, "coverage_span", 4).await,
        ["40 2024-01-01 2024-06-01", "30 2024-06-01 infinity"],
    );
    database
        .query(
            "update px.coverage_span set thru_z = '2024-02-01Z' where id = 3 and out_z = 'infinity'; \
             insert into px.coverage_span (id, amount, label, from_z, thru_z, in_z, out_z) values \
             (3, 100, 'c', '2024-04-01Z', 'infinity', '2024-01-01Z', 'infinity')",
        )
        .await;
    db.transact(async |tx| {
        let january = tx.find(span_at(3, month(1))).one().await?;
        let april = tx.find(span_at(3, month(4))).one().await?;
        tx.amend(april.edit(|s| s.amount.set(9))).await?;
        tx.replace(january.edit(|s| {
            s.amount.set(5);
            s.label.set("c");
        }))
        .until(month(3))
        .await?;
        Ok::<_, parallax::Error>(())
    })
    .await
    .unwrap();
    assert_eq!(
        current(&database, "coverage_span", 3).await,
        ["5 2024-01-01 2024-03-01", "9 2024-04-01 infinity"],
        "the replacement opens the gap its source never held, and the amendment leaves it"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_termination_past_its_held_coverage_destroys_what_its_flush_reads() {
    let database = database().await;
    let db = connect(&database).await;
    db.transact(async |tx| {
        let march = tx.find(span_at(1, month(3))).one().await?;
        tx.terminate(&march).await?;
        Ok::<_, parallax::Error>(())
    })
    .await
    .unwrap();
    assert_eq!(
        current(&database, "coverage_span", 1).await,
        ["100 2024-01-01 2024-03-01"]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_deferred_write_changing_nothing_completes_without_a_statement() {
    let database = database().await;
    log_writes(&database, "px.coverage_span").await;
    let db = connect(&database)
        .await
        .with_concurrency_preference(Concurrency::Locking);
    db.transact(async |tx| {
        let march = tx.find(span_at(5, month(3))).one().await?;
        tx.amend(march.edit(|s| s.amount.set(100))).await?;
        tx.find(Remark::all()).await?;
        assert_eq!(logged_writes(&database).await, Vec::<String>::new());
        tx.amend(march.edit(|s| s.amount.set(7)))
            .until(month(4))
            .await?;
        Ok::<_, parallax::Error>(())
    })
    .await
    .unwrap();
    assert_eq!(
        current(&database, "coverage_span", 5).await,
        [
            "100 2024-01-01 2024-03-01",
            "7 2024-03-01 2024-04-01",
            "100 2024-04-01 2024-06-01",
            "100 2024-06-01 infinity",
        ]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn plain_writes_around_a_deferred_one_keep_their_order() {
    let database = database().await;
    database
        .query("insert into px.remark (id, text) values (1, 'one'), (2, 'two')")
        .await;
    log_writes(&database, "px.coverage_span").await;
    database
        .query(
            "create trigger log_write after insert or update or delete on px.remark \
             for each statement execute function px.log_write()",
        )
        .await;
    let db = connect(&database).await;
    db.transact(async |tx| {
        let march = tx.find(span_at(1, month(3))).one().await?;
        let covered = tx.find(span_at(3, month(3))).one().await?;
        let first = tx.find(Remark::filter(|r| r.id.eq(1))).one().await?;
        let second = tx.find(Remark::filter(|r| r.id.eq(2))).one().await?;
        tx.amend(first.edit(|r| r.text.set("before"))).await?;
        tx.amend(covered.edit(|s| s.amount.set(3))).await?;
        tx.amend(march.edit(|s| s.amount.set(1))).await?;
        tx.delete(&second).await?;
        Ok::<_, parallax::Error>(())
    })
    .await
    .unwrap();
    let written = logged_writes(&database).await;
    assert_eq!(
        tables(&written),
        [
            "remark",
            "coverage_span",
            "coverage_span",
            "coverage_span",
            "coverage_span",
            "coverage_span",
            "remark",
        ],
        "a settled group runs its effects before its inserts, and the deferred write runs \
         between the groups on either side, closing each row of its object alone: {written:?}"
    );
}

/// The table each of the `written` statements writes.
fn tables(written: &[String]) -> Vec<&str> {
    written
        .iter()
        .map(|statement| {
            statement
                .split_whitespace()
                .find_map(|word| word.strip_prefix("px."))
                .and_then(|table| table.split('(').next())
                .unwrap()
        })
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_deferred_write_s_source_continues_into_the_rows_its_group_left() {
    let database = database().await;
    let db = connect(&database).await;
    db.transact(async |tx| {
        let march = tx.find(span_at(1, month(3))).one().await?;
        tx.amend(march.edit(|s| s.amount.set(1))).await?;
        tx.find(Remark::all()).await?;
        tx.amend(march.edit(|s| s.amount.set(2)))
            .until(month(5))
            .await?;
        tx.find(Remark::all()).await?;
        let july = tx.find(span_at(1, month(7))).one().await?;
        tx.amend(july.edit(|s| s.amount.set(3))).await?;
        Ok::<_, parallax::Error>(())
    })
    .await
    .unwrap();
    assert_eq!(
        current(&database, "coverage_span", 1).await,
        [
            "100 2024-01-01 2024-03-01",
            "2 2024-03-01 2024-05-01",
            "1 2024-05-01 2024-07-01",
            "3 2024-07-01 infinity",
        ]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn an_edit_through_a_flushed_insertion_needs_a_milestone_holding_its_anchor() {
    let database = database().await;
    let db = connect(&database)
        .await
        .with_retry_policy(RetryPolicy::new(0));
    let refused = db
        .transact(async |tx| {
            let inserted = tx
                .insert(Span {
                    id: 9,
                    amount: 1,
                    label: "i".to_owned(),
                })
                .valid_from(month(4))
                .await?;
            let april = tx.find(span_at(9, month(4))).one().await?;
            tx.terminate(&april).until(month(6)).await?;
            tx.find(Remark::all()).await?;
            tx.amend(inserted.edit(|s| s.amount.set(2))).await?;
            Ok::<_, parallax::Error>(())
        })
        .await;
    assert_eq!(failure(refused), (ErrorKind::Conflict, "missing-target"));
    assert_eq!(
        current(&database, "coverage_span", 9).await,
        Vec::<String>::new()
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_deferred_close_the_instant_cannot_follow_retries_at_a_fresh_instant() {
    let database = database().await;
    let clock = Scripted::answering([at("2023-06-01T00:00:00Z"), at("2025-02-01T00:00:00Z")]);
    let answering = clock.clone();
    let db = connected(&database, move || answering.now()).await;
    let attempts = AtomicUsize::new(0);
    db.transact(async |tx| {
        attempts.fetch_add(1, Ordering::SeqCst);
        let march = tx.find(span_at(1, month(3))).one().await?;
        tx.amend(march.edit(|s| s.amount.set(1))).await?;
        Ok::<_, parallax::Error>(())
    })
    .await
    .unwrap();
    assert_eq!((attempts.into_inner(), clock.calls()), (2, 2));
    assert_eq!(
        stored_rows(
            &database,
            "select distinct (in_z at time zone 'UTC')::date from px.coverage_span \
             where id = 1 and out_z = 'infinity' and amount = 1"
        )
        .await,
        ["2025-02-01"]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_deferred_group_s_failure_rolls_back_and_replays_the_attempt() {
    let database = database().await;
    log_writes(&database, "px.coverage_span").await;
    let db = connect(&database).await;
    let attempts = AtomicUsize::new(0);
    db.transact(async |tx| {
        let attempt = attempts.fetch_add(1, Ordering::SeqCst);
        let march = tx.find(span_at(1, month(3))).one().await?;
        let covered = tx.find(span_at(3, month(3))).one().await?;
        tx.amend(covered.edit(|s| s.amount.set(3))).await?;
        tx.amend(march.edit(|s| s.amount.set(1))).await?;
        if attempt == 0 {
            database
                .query(
                    "update px.coverage_span set out_z = '2024-12-01Z' \
                     where id = 1 and thru_z = '2024-06-01Z' and out_z = 'infinity'; \
                     insert into px.coverage_span (id, amount, label, from_z, thru_z, in_z, out_z) \
                     values (1, 50, 'a', '2024-01-01Z', '2024-06-01Z', '2024-12-01Z', 'infinity')",
                )
                .await;
        }
        Ok::<_, parallax::Error>(())
    })
    .await
    .unwrap();
    assert_eq!(attempts.into_inner(), 2);
    assert_eq!(
        logged_writes(&database).await.len(),
        7,
        "the concurrent statements and the replay's five remain, one close for each row of \
         object 1, and the first attempt's completed group is rolled back"
    );
    assert_eq!(
        current(&database, "coverage_span", 1).await,
        ["50 2024-01-01 2024-03-01", "1 2024-03-01 infinity"]
    );
    assert_eq!(
        current(&database, "coverage_span", 3).await,
        ["100 2024-01-01 2024-03-01", "3 2024-03-01 infinity"]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn dropping_a_transaction_waiting_on_a_coverage_read_cancels_it_and_rolls_back_its_groups() {
    let database = database().await;
    let db = connect(&database)
        .await
        .with_concurrency_preference(Concurrency::Locking);
    database
        .query(
            "begin; select * from px.coverage_span \
             where id = 1 and from_z = '2024-06-01Z' for update",
        )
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
    let transaction = db.transact(async |tx| {
        let march = tx.find(span_at(1, month(3))).one().await?;
        let covered = tx.find(span_at(3, month(3))).one().await?;
        tx.amend(covered.edit(|s| s.amount.set(3))).await?;
        tx.amend(march.edit(|s| s.amount.set(1))).await?;
        Ok::<_, parallax::Error>(())
    });
    tokio::select! {
        result = transaction => panic!("the coverage read should block, got {result:?}"),
        () = eventually("the coverage read waiting on the row lock", blocked) => {}
    }
    eventually("the abandoned coverage read being cancelled", || async {
        !blocked().await
    })
    .await;
    database.query("rollback").await;
    assert_eq!(
        current(&database, "coverage_span", 3).await,
        ["100 2024-01-01 infinity"],
        "the group that ran before the read is rolled back"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_replacement_through_a_pending_insertion_opens_past_its_window() {
    let database = database().await;
    let db = connect(&database).await;
    db.transact(async |tx| {
        let inserted = tx
            .insert(Span {
                id: 8,
                amount: 1,
                label: "p".to_owned(),
            })
            .valid_from(month(1))
            .until(month(3))
            .await?;
        tx.replace(inserted.edit(|s| {
            s.amount.set(2);
            s.label.set("q");
        }))
        .until(month(5))
        .await?;
        tx.amend(inserted.edit(|s| s.amount.set(3)))
            .until(month(2))
            .await?;
        Ok::<_, parallax::Error>(())
    })
    .await
    .unwrap();
    assert_eq!(
        current(&database, "coverage_span", 8).await,
        ["3 2024-01-01 2024-02-01", "2 2024-02-01 2024-05-01"],
        "the replacement reaches past the opening, and the read past it finds nothing to keep"
    );
}

/// Inserts span `id` over January to March, then replaces it through May
/// and terminates it through May, which removes all the insertion opened
/// while the termination still reaches the stored coverage past its window.
async fn insert_and_remove_past_its_window(
    tx: &parallax::TransactionContext,
    id: i64,
) -> Result<(), parallax::Error> {
    let inserted = tx
        .insert(Span {
            id,
            amount: 1,
            label: "p".to_owned(),
        })
        .valid_from(month(1))
        .until(month(3))
        .await?;
    tx.replace(inserted.edit(|s| {
        s.amount.set(2);
        s.label.set("q");
    }))
    .until(month(5))
    .await?;
    tx.terminate(&inserted).until(month(5)).await?;
    Ok(())
}

/// Inserts span `id` afresh over January to April.
async fn reinsert(
    tx: &parallax::TransactionContext,
    id: i64,
) -> Result<parallax::Inserted<Span>, parallax::Error> {
    tx.insert(Span {
        id,
        amount: 4,
        label: "r".to_owned(),
    })
    .valid_from(month(1))
    .until(month(4))
    .await
}

#[tokio::test(flavor = "multi_thread")]
async fn a_reinsertion_after_a_removal_past_its_window_takes_edits_of_its_own_opening() {
    let database = database().await;
    let db = connect(&database).await;
    db.transact(async |tx| {
        insert_and_remove_past_its_window(tx, 8).await?;
        let reinserted = reinsert(tx, 8).await?;
        tx.amend(reinserted.edit(|s| s.amount.set(5)))
            .until(month(2))
            .await?;
        Ok::<_, parallax::Error>(())
    })
    .await
    .unwrap();
    assert_eq!(
        current(&database, "coverage_span", 8).await,
        ["5 2024-01-01 2024-02-01", "4 2024-02-01 2024-04-01"],
        "the amendment edits the fresh opening, not the one the termination removed"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_reinsertion_after_a_removal_past_its_window_opens_a_batch_after_every_earlier_one() {
    let database = database().await;
    database
        .query("insert into px.remark (id, text) values (1, 'one')")
        .await;
    log_writes(&database, "px.coverage_span").await;
    database
        .query(
            "create trigger log_write after insert or update or delete on px.remark \
             for each statement execute function px.log_write()",
        )
        .await;
    let db = connect(&database).await;
    db.transact(async |tx| {
        let remark = tx.find(Remark::filter(|r| r.id.eq(1))).one().await?;
        insert_and_remove_past_its_window(tx, 8).await?;
        tx.amend(remark.edit(|r| r.text.set("between"))).await?;
        reinsert(tx, 8).await?;
        Ok::<_, parallax::Error>(())
    })
    .await
    .unwrap();
    let written = logged_writes(&database).await;
    assert_eq!(
        tables(&written),
        ["remark", "coverage_span"],
        "the fresh insertion runs after the update authored before it: {written:?}"
    );
    assert_eq!(
        current(&database, "coverage_span", 8).await,
        ["4 2024-01-01 2024-04-01"]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn reinsertions_share_one_statement_around_an_update_neither_depends_on() {
    let database = database().await;
    database
        .query("insert into px.remark (id, text) values (1, 'one')")
        .await;
    log_writes(&database, "px.coverage_span").await;
    database
        .query(
            "create trigger log_write after insert or update or delete on px.remark \
             for each statement execute function px.log_write()",
        )
        .await;
    let db = connect(&database).await;
    db.transact(async |tx| {
        let remark = tx.find(Remark::filter(|r| r.id.eq(1))).one().await?;
        insert_and_remove_past_its_window(tx, 8).await?;
        insert_and_remove_past_its_window(tx, 9).await?;
        reinsert(tx, 8).await?;
        tx.amend(remark.edit(|r| r.text.set("between"))).await?;
        reinsert(tx, 9).await?;
        Ok::<_, parallax::Error>(())
    })
    .await
    .unwrap();
    let written = logged_writes(&database).await;
    assert_eq!(
        tables(&written),
        ["coverage_span", "remark"],
        "both fresh insertions follow only their own removals: {written:?}"
    );
    assert_eq!(
        current(&database, "coverage_span", 9).await,
        ["4 2024-01-01 2024-04-01"]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_coverage_read_refuses_a_stored_value_its_field_does_not_admit() {
    let database = database().await;
    database
        .query(
            "alter table px.coverage_span alter column label drop not null; \
             update px.coverage_span set label = null where id = 1 and from_z = '2024-06-01Z'",
        )
        .await;
    let db = connect(&database).await;
    let refused = db
        .transact(async |tx| {
            let march = tx.find(span_at(1, month(3))).one().await?;
            tx.amend(march.edit(|s| s.amount.set(1))).await?;
            Ok::<_, parallax::Error>(())
        })
        .await;
    assert_eq!(
        failure(refused),
        (ErrorKind::InvalidData, "stored-data-attribute-null")
    );
    assert_eq!(
        current(&database, "coverage_span", 1).await,
        ["100 2024-01-01 2024-06-01", "150 2024-06-01 infinity"]
    );
}
