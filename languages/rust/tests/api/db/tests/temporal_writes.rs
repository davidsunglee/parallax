mod common;

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use common::{TestDatabase, binding, failure, log_writes, logged_writes};
use parallax::prelude::*;
use parallax::{AsOf, Database, ErrorKind, Latest, ScopedDatabase, TemporalBound, Timestamp, Wire};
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

#[derive(Entity, Debug, Clone, PartialEq)]
#[parallax(table = "price", temporality = bitemporal)]
pub struct Price {
    #[parallax(primary_key)]
    pub id: i64,
    pub amount: i64,
}

#[derive(Entity, Debug, Clone, PartialEq)]
#[parallax(table = "ticket", temporality = transaction_time)]
pub struct Ticket {
    #[parallax(primary_key, key_sequence("ticket_ids", batch_size = 2))]
    pub id: i64,
    pub seat: String,
}

#[derive(Entity, Debug, Clone, PartialEq)]
#[parallax(table = "holder")]
pub struct Holder {
    #[parallax(primary_key)]
    pub name: String,
}

/// An entity whose writes gate on a version, so another session's write
/// conflicts with them.
#[derive(Entity, Debug, Clone, PartialEq)]
#[parallax(table = "account", optimistic_locking(version: i32))]
pub struct Account {
    #[parallax(primary_key)]
    pub id: i64,
    pub balance: i64,
}

fn model() -> TypedModel {
    TypedModel::builder()
        .entity::<Balance>()
        .entity::<Price>()
        .entity::<Ticket>()
        .entity::<Holder>()
        .entity::<Account>()
        .build()
        .unwrap()
}

fn at(spelled: &str) -> Timestamp {
    spelled.parse().unwrap()
}

fn month(month: u32) -> Timestamp {
    at(&format!("2024-{month:02}-01T00:00:00Z"))
}

/// A clock answering one instant a second apart from `first` on each call,
/// which counts its calls.
#[derive(Clone)]
struct Stepping {
    first: Timestamp,
    calls: Arc<AtomicUsize>,
}

impl Stepping {
    fn from(first: Timestamp) -> Self {
        Self {
            first,
            calls: Arc::default(),
        }
    }

    /// The instant the clock answers on its `call`th call, from zero.
    fn instant(&self, call: usize) -> Timestamp {
        let step = i64::try_from(call).unwrap() * 1_000_000;
        Timestamp::from_unix_microseconds(self.first.unix_microseconds() + step).unwrap()
    }

    fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }
}

/// Balance 7 is current from January; price 7 holds 9 from January until
/// July, known from January.
async fn database() -> TestDatabase {
    let database = provisioner().provision(&PINNED_POSTGRES).await;
    database
        .create_tables(model().domain_model(), binding())
        .await;
    database
        .query(
            "insert into px.balance (id, account, amount, in_z, out_z) values \
             (7, 'G', 70, '2024-01-01Z', 'infinity'); \
             insert into px.price (id, amount, from_z, thru_z, in_z, out_z) values \
             (7, 9, '2024-01-01Z', '2024-07-01Z', '2024-01-01Z', 'infinity'); \
             insert into px.account (id, balance, version) values (1, 100, 1)",
        )
        .await;
    database
}

async fn connect(database: &TestDatabase, clock: &Stepping) -> ScopedDatabase {
    let stepping = clock.clone();
    let adapter = PostgresAdapter::builder(database.endpoint().max_size(2)).build();
    Database::builder(adapter, model(), binding())
        .clock(move || stepping.instant(stepping.calls.fetch_add(1, Ordering::SeqCst)))
        .connect()
        .await
        .unwrap()
        .using_database_login()
}

fn balance(id: i64, amount: i64) -> Balance {
    Balance {
        id,
        account: format!("account {id}"),
        amount,
    }
}

/// Each current price as of `instant` in Valid Time, by key, with its
/// windows' bounds.
async fn prices(
    db: &ScopedDatabase,
    instant: Timestamp,
) -> Vec<(i64, i64, Timestamp, TemporalBound, Timestamp)> {
    db.find(
        Price::all()
            .valid_time(AsOf(instant))
            .order_by(|p| p.id.asc()),
    )
    .await
    .unwrap()
    .iter()
    .map(|price| {
        (
            price.id,
            price.amount,
            price.valid_start(),
            price.valid_end(),
            price.tx_start(),
        )
    })
    .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn milestones_opened_across_a_forced_flush_and_the_commit_share_one_instant() {
    let database = database().await;
    let clock = Stepping::from(at("2025-01-01T00:00:00Z"));
    let db = connect(&database, &clock).await;
    let instant = clock.instant(0);
    db.transact(async |tx| {
        let inserted = tx.insert(balance(1, 100)).await?;
        assert_eq!(*inserted, balance(1, 100));
        let flushed = tx.find(Balance::filter(|b| b.id.eq(1))).one().await?;
        assert_eq!(
            (flushed.tx_start(), flushed.tx_end()),
            (instant, TemporalBound::Infinity)
        );
        tx.insert(Price { id: 1, amount: 10 })
            .valid_from(month(6))
            .until(month(9))
            .await?;
        tx.insert(Price { id: 2, amount: 20 })
            .valid_from(month(6))
            .await?;
        Ok::<_, parallax::Error>(())
    })
    .await
    .unwrap();
    assert_eq!(clock.calls(), 1);
    let current = db
        .find(Balance::filter(|b| b.id.eq(1)))
        .one()
        .await
        .unwrap();
    assert_eq!(
        (current.amount, current.tx_start(), current.tx_end()),
        (100, instant, TemporalBound::Infinity)
    );
    assert_eq!(
        prices(&db, month(6)).await,
        [
            (1, 10, month(6), TemporalBound::At(month(9)), instant),
            (2, 20, month(6), TemporalBound::Infinity, instant),
            (7, 9, month(1), TemporalBound::At(month(7)), month(1)),
        ]
    );
    assert_eq!(
        prices(&db, month(9)).await,
        [(2, 20, month(6), TemporalBound::Infinity, instant)],
        "a bounded window ends before its until"
    );
    let before = db
        .find(Balance::filter(|b| b.id.eq(1)).tx_time(AsOf(at("2024-12-31T23:59:59.999999Z"))))
        .await
        .unwrap();
    assert!(before.is_empty(), "nothing was recorded before the instant");
}

#[tokio::test(flavor = "multi_thread")]
async fn plain_and_read_only_work_never_reads_the_clock() {
    let database = database().await;
    let clock = Stepping::from(at("2025-01-01T00:00:00Z"));
    let db = connect(&database, &clock).await;
    db.transact(async |tx| {
        tx.insert(Holder {
            name: "ada".to_owned(),
        })
        .await?;
        tx.find(Balance::all().tx_time(Latest)).await?;
        tx.find(Holder::all()).await?;
        Ok::<_, parallax::Error>(())
    })
    .await
    .unwrap();
    db.read_only(async |tx| {
        tx.find(Price::all().valid_time(Latest)).await?;
        Ok::<_, parallax::Error>(())
    })
    .await
    .unwrap();
    db.transact(async |tx| {
        let refused = tx.insert(Wire::object("Price").set("id", 3_i64).set("amount", 1_i64));
        assert_eq!(
            failure(refused.await),
            (ErrorKind::Usage, "write-instruction-invalid")
        );
        Ok::<_, parallax::Error>(())
    })
    .await
    .unwrap();
    assert_eq!(clock.calls(), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_replay_stamps_its_milestones_at_an_instant_of_its_own() {
    let database = database().await;
    let clock = Stepping::from(at("2025-01-01T00:00:00Z"));
    let db = connect(&database, &clock).await;
    let runs = AtomicUsize::new(0);
    db.transact(async |tx| {
        let first = runs.fetch_add(1, Ordering::SeqCst) == 0;
        let account = tx.find(Account::filter(|a| a.id.eq(1))).one().await?;
        if first {
            database
                .query("update px.account set version = version + 1 where id = 1")
                .await;
        }
        let raised = account.balance + 1;
        tx.insert(balance(1, account.balance)).await?;
        tx.amend(account.edit(|a| a.balance.set(raised))).await?;
        Ok::<_, parallax::Error>(())
    })
    .await
    .unwrap();
    assert_eq!((runs.into_inner(), clock.calls()), (2, 2));
    let stored = db
        .find(Balance::filter(|b| b.id.eq(1)))
        .one()
        .await
        .unwrap();
    assert_eq!(stored.tx_start(), clock.instant(1));
}

#[tokio::test(flavor = "multi_thread")]
async fn one_statement_opens_a_batch_of_milestones_each_over_its_own_window() {
    let database = database().await;
    log_writes(&database, "px.price").await;
    log_writes(&database, "px.balance").await;
    let clock = Stepping::from(at("2025-01-01T00:00:00Z"));
    let db = connect(&database, &clock).await;
    let instant = clock.instant(0);
    db.transact(async |tx| {
        for (id, from, until) in [(1, 1, Some(3)), (2, 2, None), (3, 3, Some(4))] {
            let insert = tx
                .insert(Price {
                    id,
                    amount: id * 10,
                })
                .valid_from(month(from));
            match until {
                Some(until) => insert.until(month(until)).await?,
                None => insert.await?,
            };
        }
        for id in [1, 2] {
            tx.insert(balance(id, id)).await?;
        }
        Ok::<_, parallax::Error>(())
    })
    .await
    .unwrap();
    let windows = |rows: Vec<(i64, i64, Timestamp, TemporalBound, Timestamp)>| {
        rows.into_iter()
            .filter(|(id, ..)| *id != 7)
            .map(|(id, amount, from, until, recorded)| {
                assert_eq!(recorded, instant);
                (id, amount, from, until)
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(
        windows(prices(&db, month(2)).await),
        [
            (1, 10, month(1), TemporalBound::At(month(3))),
            (2, 20, month(2), TemporalBound::Infinity),
        ]
    );
    assert_eq!(
        windows(prices(&db, month(3)).await),
        [
            (2, 20, month(2), TemporalBound::Infinity),
            (3, 30, month(3), TemporalBound::At(month(4))),
        ]
    );
    let balances: Vec<_> = db
        .find(Balance::all().order_by(|b| b.id.asc()))
        .await
        .unwrap()
        .iter()
        .map(|b| (b.id, b.tx_start()))
        .collect();
    assert_eq!(
        balances,
        [(1, instant), (2, instant), (7, month(1))],
        "a batch binds every row's instant"
    );
    assert_eq!(clock.calls(), 1);
    let mut statements = logged_writes(&database).await;
    statements.sort();
    assert_eq!(
        statements,
        [
            "insert into px.balance(id, account, amount, in_z, out_z) select * from \
             unnest(cast($1 as bigint[]), cast($2 as text[]), cast($3 as bigint[]), \
             cast($4 as timestamptz[]), cast($5 as timestamptz[]))",
            "insert into px.price(id, amount, from_z, thru_z, in_z, out_z) select * from \
             unnest(cast($1 as bigint[]), cast($2 as bigint[]), cast($3 as timestamptz[]), \
             cast($4 as timestamptz[]), cast($5 as timestamptz[]), cast($6 as timestamptz[]))",
        ],
        "each entity's openings share one statement"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_sequenced_key_opens_its_milestone_under_the_allocated_key() {
    let database = database().await;
    let clock = Stepping::from(at("2025-01-01T00:00:00Z"));
    let db = connect(&database, &clock).await;
    let keys = db
        .transact(async |tx| {
            let id = tx.next_key::<Ticket>().await?;
            let typed = tx
                .insert(Ticket {
                    id,
                    seat: "1A".to_owned(),
                })
                .await?;
            let wire = tx.insert(Wire::object("Ticket").set("seat", "1B")).await?;
            Ok::<_, parallax::Error>((typed.id, wire.to_wire().get("id").cloned()))
        })
        .await
        .unwrap();
    assert_eq!(keys, (1, Some(parallax::Value::Int64(2))));
    let stored: Vec<_> = db
        .find(Ticket::all().order_by(|t| t.id.asc()))
        .await
        .unwrap()
        .iter()
        .map(|t| (t.id, t.seat.clone(), t.tx_start()))
        .collect();
    assert_eq!(
        stored,
        [
            (1, "1A".to_owned(), clock.instant(0)),
            (2, "1B".to_owned(), clock.instant(0)),
        ]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn an_insert_states_only_the_window_its_entity_declares_in_order() {
    let database = database().await;
    let clock = Stepping::from(at("2025-01-01T00:00:00Z"));
    let db = connect(&database, &clock).await;
    let invalid = (ErrorKind::Usage, "write-instruction-invalid");
    let price = || Wire::object("Price").set("id", 3_i64).set("amount", 30_i64);
    let balance = || {
        Wire::object("Balance")
            .set("id", 3_i64)
            .set("account", "C")
            .set("amount", 30_i64)
    };
    db.transact(async |tx| {
        assert_eq!(failure(tx.insert(price()).await), invalid);
        assert_eq!(failure(tx.insert(price()).until(month(9)).await), invalid);
        assert_eq!(
            failure(
                tx.insert(price())
                    .valid_from(month(9))
                    .until(month(9))
                    .await
            ),
            invalid
        );
        assert_eq!(
            failure(
                tx.insert(Price { id: 3, amount: 30 })
                    .valid_from(month(9))
                    .until(month(6))
                    .await
            ),
            invalid
        );
        assert_eq!(
            failure(tx.insert(balance()).valid_from(month(6)).await),
            invalid
        );
        assert_eq!(failure(tx.insert(balance()).until(month(6)).await), invalid);
        assert_eq!(
            failure(
                tx.insert(Wire::object("Holder").set("name", "ada"))
                    .valid_from(month(6))
                    .await
            ),
            invalid
        );
        assert_eq!(
            failure(tx.insert(balance().set("txStart", month(6))).await),
            (ErrorKind::Usage, "framework-owned-member-assigned")
        );
        assert_eq!(
            failure(
                tx.insert(price().set("validEnd", month(9)))
                    .valid_from(month(6))
                    .await
            ),
            (ErrorKind::Usage, "framework-owned-member-assigned")
        );
        tx.insert(price())
            .valid_from(month(6))
            .until(month(9))
            .await?;
        tx.insert(balance()).await?;
        Ok::<_, parallax::Error>(())
    })
    .await
    .unwrap();
    assert_eq!(
        prices(&db, month(8)).await[0],
        (
            3,
            30,
            month(6),
            TemporalBound::At(month(9)),
            clock.instant(0)
        )
    );
    assert_eq!(clock.calls(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn storage_refuses_a_milestone_overlapping_or_duplicating_the_history_it_holds() {
    let database = database().await;
    let clock = Stepping::from(at("2025-01-01T00:00:00Z"));
    let db = connect(&database, &clock).await;
    let duplicate = db
        .transact(async |tx| {
            tx.insert(balance(7, 1)).await?;
            Ok::<_, parallax::Error>(())
        })
        .await
        .unwrap_err();
    let detail = duplicate.as_database_error().unwrap();
    assert_eq!(
        (
            duplicate.kind(),
            detail.native_code(),
            duplicate.is_temporal_overlap()
        ),
        (ErrorKind::Database, Some("23505"), false)
    );
    let overlapping = db
        .transact(async |tx| {
            tx.insert(Price { id: 7, amount: 1 })
                .valid_from(month(2))
                .until(month(3))
                .await?;
            Ok::<_, parallax::Error>(())
        })
        .await
        .unwrap_err();
    let detail = overlapping.as_database_error().unwrap();
    assert_eq!(
        (
            overlapping.kind(),
            detail.native_code(),
            overlapping.is_temporal_overlap()
        ),
        (ErrorKind::Database, Some("23P01"), true)
    );
    assert!(
        detail
            .constraint()
            .is_some_and(|name| name.starts_with("pxc_excl_")),
        "{:?}",
        detail.constraint()
    );
    assert_eq!(
        prices(&db, month(2)).await,
        [(7, 9, month(1), TemporalBound::At(month(7)), month(1))]
    );
}
