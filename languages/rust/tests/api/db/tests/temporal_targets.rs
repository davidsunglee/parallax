mod common;

use std::future::IntoFuture;
use std::pin::pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::task::{Context, Wake, Waker};

use common::{AppError, TestDatabase, binding, failure, log_writes, logged_writes, stored_rows};
use parallax::prelude::*;
use parallax::{AsOf, Concurrency, Database, ErrorKind, ScopedDatabase, Timestamp, Wire};
use parallax_fixture_db::{PINNED_POSTGRES, provisioner};
use parallax_postgres::PostgresAdapter;
use tokio::sync::Notify;

#[derive(Entity, Debug, Clone, PartialEq)]
#[parallax(table = "quote", temporality = bitemporal)]
pub struct Quote {
    #[parallax(primary_key)]
    pub id: i64,
    pub amount: i64,
    pub label: String,
}

#[derive(Entity, Debug, Clone, PartialEq)]
#[parallax(table = "tally", temporality = transaction_time)]
pub struct Tally {
    #[parallax(primary_key)]
    pub id: i64,
    pub amount: i64,
}

#[derive(Entity, Debug, Clone, PartialEq)]
#[parallax(table = "note")]
pub struct Note {
    #[parallax(primary_key)]
    pub id: i64,
    pub text: String,
}

fn model() -> TypedModel {
    TypedModel::builder()
        .entity::<Quote>()
        .entity::<Tally>()
        .entity::<Note>()
        .build()
        .unwrap()
}

fn at(spelled: &str) -> Timestamp {
    spelled.parse().unwrap()
}

fn month(month: u32) -> Timestamp {
    at(&format!("2024-{month:02}-01T00:00:00Z"))
}

const PRECONDITION: (ErrorKind, &str) = (ErrorKind::Precondition, "write-precondition-failed");

/// Quote 1 holds 100 from January until June and 150 from June without
/// end, and tally 1 holds 100, each known from January; note 1 reads
/// "a".
async fn database() -> TestDatabase {
    let database = provisioner().provision(&PINNED_POSTGRES).await;
    database
        .create_tables(model().domain_model(), binding())
        .await;
    database
        .query(
            "insert into px.quote (id, amount, label, from_z, thru_z, in_z, out_z) values \
             (1, 100, 'a', '2024-01-01Z', '2024-06-01Z', '2024-01-01Z', 'infinity'), \
             (1, 150, 'a', '2024-06-01Z', 'infinity', '2024-01-01Z', 'infinity'); \
             insert into px.tally (id, amount, in_z, out_z) values \
             (1, 100, '2024-01-01Z', 'infinity'); \
             insert into px.note (id, text) values (1, 'a'); \
             create extension if not exists pgrowlocks",
        )
        .await;
    database
}

/// A connection under `preference` whose clock answers one instant a
/// second apart from the first of 2025 on each call.
async fn connect(database: &TestDatabase, preference: Concurrency) -> ScopedDatabase {
    let calls = AtomicUsize::new(0);
    let adapter = PostgresAdapter::builder(database.endpoint().max_size(2)).build();
    Database::builder(adapter, model(), binding())
        .clock(move || {
            let step = i64::try_from(calls.fetch_add(1, Ordering::SeqCst)).unwrap() * 1_000_000;
            Timestamp::from_unix_microseconds(at("2025-01-01T00:00:00Z").unix_microseconds() + step)
                .unwrap()
        })
        .connect()
        .await
        .unwrap()
        .using_database_login()
        .with_concurrency_preference(preference)
}

/// Every current row of quote 1, in Valid-Time order: its amount, label
/// and Valid-Time window's days.
async fn quotes(database: &TestDatabase) -> Vec<String> {
    stored_rows(
        database,
        "select amount, label, (from_z at time zone 'UTC')::date, \
         (thru_z at time zone 'UTC')::date from px.quote \
         where id = 1 and out_z = 'infinity' order by from_z",
    )
    .await
}

/// Every current row of tally `id`: its amount and Transaction-Time
/// start's day.
async fn tallies(database: &TestDatabase, id: i64) -> Vec<String> {
    stored_rows(
        database,
        &format!(
            "select amount, (in_z at time zone 'UTC')::date from px.tally \
             where id = {id} and out_z = 'infinity'"
        ),
    )
    .await
}

/// Each row of `table` another transaction holds a lock on, as its key, its
/// Transaction-Time start's day and the lock's modes.
async fn row_locks(database: &TestDatabase, table: &str) -> Vec<String> {
    stored_rows(
        database,
        &format!(
            "select t.id, (t.in_z at time zone 'UTC')::date, array_to_string(l.modes, ',') \
             from pgrowlocks('px.{table}') l join px.{table} t on t.ctid = l.locked_row \
             order by t.id"
        ),
    )
    .await
}

async fn in_order<A, B>(first: impl Future<Output = A>, second: impl Future<Output = B>) -> (A, B) {
    tokio::join!(biased; first, second)
}

const TALLY_CLOSE: &str = "update px.tally set out_z = $1 where id = $2 and out_z = $3 and \
     in_z = $4";

#[tokio::test(flavor = "multi_thread")]
async fn an_optimistic_stated_termination_reads_nothing_and_closes_under_the_stated_start() {
    let database = database().await;
    log_writes(&database, "px.tally").await;
    let db = connect(&database, Concurrency::Optimistic).await;
    db.transact(async |tx| tx.terminate(Tally::if_tx_start(1, month(1))).await)
        .await
        .unwrap();
    assert_eq!(logged_writes(&database).await, [TALLY_CLOSE]);
    assert_eq!(tallies(&database, 1).await, [""; 0]);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_optimistic_stated_termination_under_a_moved_start_fails_its_caller_s_precondition() {
    let database = database().await;
    let db = connect(&database, Concurrency::Optimistic).await;
    let attempts = AtomicUsize::new(0);
    let refused = db
        .transact(async |tx| {
            attempts.fetch_add(1, Ordering::SeqCst);
            tx.terminate(Tally::if_tx_start(1, month(2))).await
        })
        .await;
    assert_eq!(
        (failure(refused), attempts.into_inner()),
        (PRECONDITION, 1),
        "a failed precondition is never retried"
    );
    assert_eq!(tallies(&database, 1).await, ["100 2024-01-01"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_optimistic_stated_amendment_reads_its_coverage_at_flush_and_gates_its_start() {
    let database = database().await;
    let db = connect(&database, Concurrency::Optimistic).await;
    db.transact(async |tx| {
        tx.amend(Quote::if_tx_start(1, month(1)).edit(|q| q.amount.set(7)))
            .valid_from(month(3))
            .until(month(5))
            .await?;
        assert_eq!(
            row_locks(&database, "quote").await,
            [""; 0],
            "nothing is read at the call"
        );
        Ok::<_, parallax::Error>(())
    })
    .await
    .unwrap();
    assert_eq!(
        quotes(&database).await,
        [
            "100 a 2024-01-01 2024-03-01",
            "7 a 2024-03-01 2024-05-01",
            "100 a 2024-05-01 2024-06-01",
            "150 a 2024-06-01 infinity",
        ]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_stated_start_no_current_milestone_holds_fails_its_precondition_under_both_strategies() {
    let database = database().await;
    for preference in [Concurrency::Optimistic, Concurrency::Locking] {
        let db = connect(&database, preference).await;
        let moved = db
            .transact(async |tx| {
                tx.amend(Quote::if_tx_start(1, month(2)).edit(|q| q.amount.set(7)))
                    .valid_from(month(3))
                    .await
            })
            .await;
        assert_eq!(failure(moved), PRECONDITION, "{preference:?}");
        let uncovered = db
            .transact(async |tx| {
                tx.terminate(Quote::if_tx_start(1, month(1)))
                    .valid_from(at("2023-06-01T00:00:00Z"))
                    .await
            })
            .await;
        assert_eq!(failure(uncovered), PRECONDITION, "{preference:?}");
    }
    assert_eq!(
        quotes(&database).await,
        ["100 a 2024-01-01 2024-06-01", "150 a 2024-06-01 infinity"]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_locking_stated_target_shares_its_starting_row_at_the_call() {
    let database = database().await;
    let db = connect(&database, Concurrency::Locking).await;
    db.transact(async |tx| {
        tx.amend(Quote::if_tx_start(1, month(1)).edit(|q| q.label.set("b")))
            .valid_from(month(7))
            .await?;
        tx.terminate(Tally::if_tx_start(1, month(1))).await?;
        assert_eq!(
            [
                row_locks(&database, "quote").await,
                row_locks(&database, "tally").await
            ],
            [["1 2024-01-01 For Share"], ["1 2024-01-01 For Share"]],
            "each call shares the milestone holding its start"
        );
        Ok::<_, parallax::Error>(())
    })
    .await
    .unwrap();
    assert_eq!(
        quotes(&database).await,
        [
            "100 a 2024-01-01 2024-06-01",
            "150 a 2024-06-01 2024-07-01",
            "150 b 2024-07-01 infinity",
        ]
    );
    assert_eq!(tallies(&database, 1).await, [""; 0]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_locking_stated_target_s_failed_precondition_at_the_call_leaves_pending_work() {
    let database = database().await;
    let db = connect(&database, Concurrency::Locking).await;
    db.transact(async |tx| {
        let note = tx.find(Note::filter(|n| n.id.eq(1))).one().await?;
        tx.amend(note.edit(|n| n.text.set("b"))).await?;
        let refused = tx
            .amend(Tally::if_tx_start(1, month(2)).edit(|t| t.amount.set(1)))
            .await;
        assert_eq!(failure(refused), PRECONDITION);
        Ok::<_, parallax::Error>(())
    })
    .await
    .unwrap();
    assert_eq!(
        stored_rows(&database, "select text from px.note").await,
        ["b"]
    );
    assert_eq!(tallies(&database, 1).await, ["100 2024-01-01"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_empty_stated_amendment_is_dropped_unread_and_unjudged() {
    let database = database().await;
    let db = connect(&database, Concurrency::Locking).await;
    db.transact(async |tx| {
        tx.amend(Tally::if_tx_start(1, month(2)).edit(|_| {}))
            .await?;
        tx.amend(Quote::if_tx_start(1, month(2)).edit(|_| {}))
            .valid_from(month(3))
            .await?;
        assert_eq!(
            [
                row_locks(&database, "quote").await,
                row_locks(&database, "tally").await
            ],
            [[""; 0], [""; 0]]
        );
        Ok::<_, parallax::Error>(())
    })
    .await
    .unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn an_optimistic_start_failing_at_flush_rolls_back_the_groups_before_it() {
    let database = database().await;
    let db = connect(&database, Concurrency::Optimistic).await;
    let refused = db
        .transact(async |tx| {
            let note = tx.find(Note::filter(|n| n.id.eq(1))).one().await?;
            tx.amend(note.edit(|n| n.text.set("b"))).await?;
            tx.amend(Quote::if_tx_start(1, month(2)).edit(|q| q.amount.set(7)))
                .valid_from(month(3))
                .await
        })
        .await;
    assert_eq!(failure(refused), PRECONDITION);
    assert_eq!(
        stored_rows(&database, "select text from px.note").await,
        ["a"]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn stated_writes_of_one_window_compose_from_one_starting_milestone() {
    let database = database().await;
    for preference in [Concurrency::Optimistic, Concurrency::Locking] {
        let db = connect(&database, preference).await;
        let refused = db
            .transact(async |tx| {
                tx.amend(Quote::if_tx_start(1, month(1)).edit(|q| q.amount.set(7)))
                    .valid_from(month(7))
                    .await?;
                tx.amend(Quote::if_tx_start(1, month(1)).edit(|q| q.label.set("b")))
                    .valid_from(month(7))
                    .await?;
                let other = tx
                    .amend(Quote::if_tx_start(1, month(2)).edit(|q| q.label.set("c")))
                    .valid_from(month(7))
                    .await;
                Ok::<_, parallax::Error>(failure(other))
            })
            .await
            .unwrap();
        assert_eq!(
            refused,
            (ErrorKind::Usage, "write-evidence-already-claimed"),
            "{preference:?}: a write of the same window from another start"
        );
        assert_eq!(
            quotes(&database).await,
            [
                "100 a 2024-01-01 2024-06-01",
                "150 a 2024-06-01 2024-07-01",
                "7 b 2024-07-01 infinity",
            ],
            "{preference:?}"
        );
        database.query("delete from px.quote; insert into px.quote (id, amount, label, from_z, thru_z, in_z, out_z) values \
             (1, 100, 'a', '2024-01-01Z', '2024-06-01Z', '2024-01-01Z', 'infinity'), \
             (1, 150, 'a', '2024-06-01Z', 'infinity', '2024-01-01Z', 'infinity')").await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn stated_writes_over_overlapping_unequal_windows_are_refused() {
    let database = database().await;
    let db = connect(&database, Concurrency::Optimistic).await;
    let refused = db
        .transact(async |tx| {
            tx.amend(Quote::if_tx_start(1, month(1)).edit(|q| q.amount.set(7)))
                .valid_from(month(2))
                .until(month(4))
                .await?;
            let overlapping = tx
                .amend(Quote::if_tx_start(1, month(1)).edit(|q| q.amount.set(8)))
                .valid_from(month(3))
                .until(month(5))
                .await;
            Ok::<_, parallax::Error>(failure(overlapping))
        })
        .await
        .unwrap();
    assert_eq!(
        refused,
        (ErrorKind::Usage, "write-evidence-already-claimed")
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn stated_writes_over_disjoint_windows_each_start_from_the_milestone_holding_them() {
    let database = database().await;
    for preference in [Concurrency::Optimistic, Concurrency::Locking] {
        let db = connect(&database, preference).await;
        db.transact(async |tx| {
            tx.amend(Quote::if_tx_start(1, month(1)).edit(|q| q.amount.set(7)))
                .valid_from(month(2))
                .until(month(3))
                .await?;
            tx.amend(Quote::if_tx_start(1, month(1)).edit(|q| q.amount.set(8)))
                .valid_from(month(3))
                .until(month(4))
                .await?;
            tx.terminate(Quote::if_tx_start(1, month(1)))
                .valid_from(month(8))
                .await?;
            Ok::<_, parallax::Error>(())
        })
        .await
        .unwrap();
        assert_eq!(
            quotes(&database).await,
            [
                "100 a 2024-01-01 2024-02-01",
                "7 a 2024-02-01 2024-03-01",
                "8 a 2024-03-01 2024-04-01",
                "100 a 2024-04-01 2024-06-01",
                "150 a 2024-06-01 2024-08-01",
            ],
            "{preference:?}"
        );
        database.query("delete from px.quote; insert into px.quote (id, amount, label, from_z, thru_z, in_z, out_z) values \
             (1, 100, 'a', '2024-01-01Z', '2024-06-01Z', '2024-01-01Z', 'infinity'), \
             (1, 150, 'a', '2024-06-01Z', 'infinity', '2024-01-01Z', 'infinity')").await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_stated_target_beside_a_source_written_window_starts_where_that_source_observed() {
    let database = database().await;
    let db = connect(&database, Concurrency::Optimistic).await;
    db.transact(async |tx| {
        let read = tx
            .find(Quote::filter(|q| q.id.eq(1)).valid_time(AsOf(month(3))))
            .one()
            .await?;
        tx.amend(read.edit(|q| q.amount.set(7))).await?;
        let elsewhere = tx
            .amend(Quote::if_tx_start(1, at("2025-01-01T00:00:00Z")).edit(|q| q.label.set("b")))
            .valid_from(month(2))
            .until(month(3))
            .await;
        assert_eq!(
            failure(elsewhere),
            (ErrorKind::Usage, "write-evidence-already-claimed"),
            "the source observed the milestone holding February at another start"
        );
        tx.amend(Quote::if_tx_start(1, month(1)).edit(|q| q.label.set("b")))
            .valid_from(month(2))
            .until(month(3))
            .await
    })
    .await
    .unwrap();
    assert_eq!(
        quotes(&database).await,
        [
            "100 a 2024-01-01 2024-02-01",
            "100 b 2024-02-01 2024-03-01",
            "7 a 2024-03-01 infinity",
        ]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_source_write_after_a_stated_one_of_its_window_composes_from_the_same_start() {
    let database = database().await;
    let db = connect(&database, Concurrency::Optimistic).await;
    db.transact(async |tx| {
        let tally = tx.find(Tally::filter(|t| t.id.eq(1))).one().await?;
        let quote = tx
            .find(Quote::filter(|q| q.id.eq(1)).valid_time(AsOf(month(7))))
            .one()
            .await?;
        tx.amend(Tally::if_tx_start(1, month(1)).edit(|t| t.amount.set(5)))
            .await?;
        tx.amend(tally.edit(|t| t.amount.set(6))).await?;
        tx.replace(Quote::if_tx_start(1, month(1)).with(Quote {
            id: 1,
            amount: 9,
            label: "r".to_owned(),
        }))
        .valid_from(month(7))
        .await?;
        tx.amend(quote.edit(|q| q.amount.set(8))).await
    })
    .await
    .unwrap();
    assert_eq!(tallies(&database, 1).await, ["6 2025-01-01"]);
    assert_eq!(
        quotes(&database).await,
        [
            "100 a 2024-01-01 2024-06-01",
            "150 a 2024-06-01 2024-07-01",
            "8 r 2024-07-01 infinity",
        ]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_stated_target_of_an_object_this_attempt_inserted_is_refused_even_once_removed() {
    let database = database().await;
    for preference in [Concurrency::Optimistic, Concurrency::Locking] {
        let db = connect(&database, preference).await;
        let refused = db
            .transact(async |tx| {
                let inserted = tx.insert(Tally { id: 2, amount: 1 }).await?;
                tx.terminate(&inserted).await?;
                let stated = tx.terminate(Tally::if_tx_start(2, month(1))).await;
                Ok::<_, parallax::Error>(failure(stated))
            })
            .await
            .unwrap();
        assert_eq!(
            refused,
            (ErrorKind::Usage, "write-evidence-inserted"),
            "{preference:?}"
        );
    }
}

/// A single-threaded runtime polls the connection's driver only while the
/// test awaits, so how far each poll gets never depends on the driver's timing.
#[tokio::test(flavor = "current_thread")]
async fn a_locking_acquisition_whose_read_a_flush_overtakes_proves_nothing() {
    let database = database().await;
    let db = connect(&database, Concurrency::Locking).await;
    let stated = db
        .transact(async |tx| {
            let tally = tx.find(Tally::filter(|t| t.id.eq(1))).one().await?;
            let (stated, flushed) = in_order(
                tx.amend(Tally::if_tx_start(1, month(1)).edit(|t| t.amount.set(5)))
                    .into_future(),
                async {
                    tx.amend(tally.edit(|t| t.amount.set(200))).await?;
                    tx.find(Note::all()).await
                },
            )
            .await;
            flushed?;
            let error = stated.unwrap_err();
            Ok::<_, AppError>((error.kind(), error.code()))
        })
        .await
        .unwrap();
    assert_eq!(stated, PRECONDITION);
    assert_eq!(tallies(&database, 1).await, ["200 2025-01-01"]);
}

/// Notifies whoever awaits it each time the future it wakes asks to be
/// polled again.
struct Woken(Notify);

impl Wake for Woken {
    fn wake(self: Arc<Self>) {
        self.0.notify_one();
    }
}

/// A single-threaded runtime polls the connection's driver only while the
/// test awaits, so how far each poll gets never depends on the driver's timing.
#[tokio::test(flavor = "current_thread")]
async fn a_locking_acquisition_a_flush_overtakes_keeps_none_of_the_row_it_read_first() {
    let database = database().await;
    let db = connect(&database, Concurrency::Locking).await;
    db.transact(async |tx| {
        let tally = tx.find(Tally::filter(|t| t.id.eq(1))).one().await?;
        tx.amend(tally.edit(|t| t.amount.set(5))).await?;
        tx.find(Note::all()).await?;
        let opened = at("2025-01-01T00:00:00Z");
        let mut stated = pin!(
            tx.amend(Tally::if_tx_start(1, opened).edit(|t| t.amount.set(5)))
                .into_future()
        );
        let woken = Arc::new(Woken(Notify::new()));
        let waker = Waker::from(Arc::clone(&woken));
        let mut context = Context::from_waker(&waker);
        assert!(stated.as_mut().poll(&mut context).is_pending());
        woken.0.notified().await;
        assert!(
            stated.as_mut().poll(&mut context).is_pending(),
            "the read is asked for once its statement is prepared, and left unanswered"
        );
        tx.amend(tally.edit(|t| t.amount.set(200))).await?;
        tx.find(Note::all()).await?;
        stated.await?;
        Ok::<_, AppError>(())
    })
    .await
    .unwrap();
    assert_eq!(
        tallies(&database, 1).await,
        ["5 2025-01-01"],
        "the amendment compares against the row the read that proved it found, not the row \
         the overtaken read found"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_locking_coverage_read_finding_a_second_milestone_at_a_stated_start_is_corruption() {
    let database = database().await;
    database
        .query(
            "do $$ declare excluded text; begin \
             select conname into excluded from pg_constraint \
             where conrelid = 'px.quote'::regclass and contype = 'x'; \
             execute format('alter table px.quote drop constraint %I', excluded); \
             end $$",
        )
        .await;
    let db = connect(&database, Concurrency::Locking).await;
    let refused = db
        .transact(async |tx| {
            tx.amend(Quote::if_tx_start(1, month(1)).edit(|q| q.amount.set(7)))
                .valid_from(month(3))
                .until(month(9))
                .await?;
            database
                .query(
                    "insert into px.quote (id, amount, label, from_z, thru_z, in_z, out_z) \
                     values (1, 999, 'a', '2024-03-01Z', '2024-09-01Z', '2024-01-01Z', \
                     'infinity')",
                )
                .await;
            Ok::<_, parallax::Error>(())
        })
        .await;
    let refused = refused.unwrap_err();
    assert_eq!(
        (refused.kind(), refused.code()),
        (ErrorKind::Internal, "cardinality-corruption")
    );
    assert!(
        refused.to_string().contains("2 current milestones"),
        "the milestone its call retained and the one its coverage read found both hold the \
         stated start: {refused}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_wire_stated_target_names_its_entity_and_states_the_revision_its_profile_has() {
    let database = database().await;
    let db = connect(&database, Concurrency::Optimistic).await;
    db.transact(async |tx| {
        tx.amend(Wire::if_tx_start("Quote", 1_i64, month(1)).edit(|q| {
            q.set("amount", 9_i64);
        }))
        .valid_from(month(7))
        .await?;
        tx.terminate(Wire::if_tx_start("Tally", 1_i64, month(1)))
            .await?;
        let versioned = tx
            .terminate(Wire::if_version("Tally", 1_i64, "1".parse().unwrap()))
            .await;
        assert_eq!(
            failure(versioned),
            (ErrorKind::Usage, "write-instruction-invalid")
        );
        let nontemporal = tx.delete(Wire::if_tx_start("Note", 1_i64, month(1))).await;
        assert_eq!(
            failure(nontemporal),
            (ErrorKind::Usage, "write-instruction-invalid")
        );
        let unbounded = tx
            .terminate(Wire::if_tx_start("Quote", 1_i64, month(1)))
            .await;
        assert_eq!(
            failure(unbounded),
            (ErrorKind::Usage, "write-instruction-invalid")
        );
        Ok::<_, parallax::Error>(())
    })
    .await
    .unwrap();
    assert_eq!(
        quotes(&database).await,
        [
            "100 a 2024-01-01 2024-06-01",
            "150 a 2024-06-01 2024-07-01",
            "9 a 2024-07-01 infinity",
        ]
    );
    assert_eq!(tallies(&database, 1).await, [""; 0]);
}
