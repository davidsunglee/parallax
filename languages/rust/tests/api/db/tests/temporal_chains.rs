mod common;

use std::sync::{Arc, Mutex};

use common::{AppError, TestDatabase, binding, failure, log_writes, logged_writes};
use parallax::prelude::*;
use parallax::{
    Concurrency, Database, ErrorKind, History, RetryPolicy, ScopedDatabase, TemporalBound,
    Timestamp, Wire, WireQuery,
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

#[derive(Entity, Debug, Clone, PartialEq)]
#[parallax(table = "badge", temporality = transaction_time)]
#[parallax(index("badge_code", attributes(code), unique))]
pub struct Badge {
    #[parallax(primary_key)]
    pub id: i64,
    pub code: String,
}

#[derive(Entity, Debug, Clone, PartialEq)]
#[parallax(table = "holder")]
pub struct Holder {
    #[parallax(primary_key)]
    pub name: String,
}

#[derive(Entity, Debug, Clone, PartialEq)]
#[parallax(table = "asset", temporality = transaction_time)]
#[parallax(strategy = table_per_hierarchy, tag(column = "kind"))]
#[parallax(variants(Bond))]
pub struct Asset {
    #[parallax(primary_key)]
    pub id: i64,
}

#[derive(Entity, Debug, Clone, PartialEq)]
#[parallax(tag_value = "bond")]
pub struct Bond {
    #[parallax(parent)]
    pub asset: Asset,
    pub coupon: i64,
}

#[derive(Entity, Debug, Clone, PartialEq)]
#[parallax(strategy = table_per_concrete_subtype, temporality = transaction_time)]
#[parallax(variants(Lease))]
pub struct Contract {
    #[parallax(primary_key)]
    pub id: i64,
    pub party: String,
}

#[derive(Entity, Debug, Clone, PartialEq)]
#[parallax(table = "lease")]
pub struct Lease {
    #[parallax(parent)]
    pub contract: Contract,
    pub rent: i64,
}

fn model() -> TypedModel {
    TypedModel::builder()
        .entity::<Balance>()
        .entity::<Badge>()
        .entity::<Holder>()
        .entity::<Asset>()
        .entity::<Bond>()
        .entity::<Contract>()
        .entity::<Lease>()
        .build()
        .unwrap()
}

fn at(spelled: &str) -> Timestamp {
    spelled.parse().unwrap()
}

fn month(month: u32) -> Timestamp {
    at(&format!("2024-{month:02}-01T00:00:00Z"))
}

/// The instant every write of these tests is stamped at.
fn now() -> Timestamp {
    at("2025-01-01T00:00:00Z")
}

/// A clock answering `now` and a second later on each call after, which
/// counts its calls.
#[derive(Clone, Default)]
struct Counted(Arc<Mutex<usize>>);

impl Counted {
    fn calls(&self) -> usize {
        *self.0.lock().unwrap()
    }
}

/// Balances 7 and 8 are current from January and February; bond 20 and
/// lease 30 from January; holder ada stands.
async fn database() -> TestDatabase {
    let database = provisioner().provision(&PINNED_POSTGRES).await;
    database
        .create_tables(model().domain_model(), binding())
        .await;
    database
        .query(
            "insert into px.balance (id, account, amount, in_z, out_z) values \
             (7, 'G', 70, '2024-01-01Z', 'infinity'), \
             (8, 'H', 80, '2024-02-01Z', 'infinity'); \
             insert into px.asset (id, kind, coupon, in_z, out_z) values \
             (20, 'bond', 5, '2024-01-01Z', 'infinity'); \
             insert into px.lease (id, party, rent, in_z, out_z) values \
             (30, 'P', 300, '2024-01-01Z', 'infinity'); \
             insert into px.holder (name) values ('ada')",
        )
        .await;
    database
}

async fn connect(database: &TestDatabase, clock: &Counted) -> ScopedDatabase {
    let counted = clock.clone();
    let adapter = PostgresAdapter::builder(database.endpoint().max_size(2)).build();
    Database::connect(adapter, model(), binding())
        .clock(move || {
            let mut calls = counted.0.lock().unwrap();
            let step = i64::try_from(*calls).unwrap() * 1_000_000;
            *calls += 1;
            Timestamp::from_unix_microseconds(now().unix_microseconds() + step).unwrap()
        })
        .await
        .unwrap()
        .using_database_login()
}

/// Every milestone of balance `id`, as its amount and its Transaction-Time
/// interval, oldest first.
async fn history(db: &ScopedDatabase, id: i64) -> Vec<(i64, Timestamp, TemporalBound)> {
    let mut milestones: Vec<_> = db
        .find(Balance::filter(|b| b.id.eq(id)).tx_time(History))
        .await
        .unwrap()
        .iter()
        .map(|b| (b.amount, b.tx_start(), b.tx_end()))
        .collect();
    milestones.sort_by_key(|(_, start, _)| *start);
    milestones
}

const CLOSE: &str = "update px.balance set out_z = $1 where id = $2 and out_z = $3 and in_z = $4";
const OPEN: &str =
    "insert into px.balance(id, account, amount, in_z, out_z) values ($1, $2, $3, $4, $5)";
const OPENS: &str = "insert into px.balance(id, account, amount, in_z, out_z) select * from \
                     unnest(cast($1 as bigint[]), cast($2 as text[]), cast($3 as bigint[]), \
                     cast($4 as timestamptz[]), cast($5 as timestamptz[]))";

#[tokio::test(flavor = "multi_thread")]
async fn an_amendment_closes_the_row_it_read_at_the_instant_and_opens_its_successor() {
    let database = database().await;
    log_writes(&database, "px.balance").await;
    let clock = Counted::default();
    let db = connect(&database, &clock).await;
    db.transact(async |tx| {
        let seven = tx.find(Balance::filter(|b| b.id.eq(7))).one().await?;
        tx.amend(seven.edit(|b| b.amount.set(71))).await?;
        let eight = tx
            .find(Wire::query("Balance").eq("id", 8_i64))
            .one()
            .await?;
        tx.replace(eight.edit(|row| {
            row.set("account", "I");
            row.set("amount", 81_i64);
        }))
        .await?;
        tx.amend(eight.edit(|row| row.set("amount", 82_i64)))
            .await?;
        Ok::<_, parallax::Error>(())
    })
    .await
    .unwrap();
    assert_eq!(logged_writes(&database).await, [CLOSE, OPEN, CLOSE, OPEN]);
    assert_eq!(
        history(&db, 7).await,
        [
            (70, month(1), TemporalBound::At(now())),
            (71, now(), TemporalBound::Infinity)
        ]
    );
    let eight = db
        .find(Balance::filter(|b| b.id.eq(8)))
        .one()
        .await
        .unwrap();
    assert_eq!((eight.account.as_str(), eight.amount), ("I", 82));
    assert_eq!(clock.calls(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn like_closes_share_one_grouped_statement_before_their_successors_open() {
    let database = database().await;
    log_writes(&database, "px.balance").await;
    let clock = Counted::default();
    let db = connect(&database, &clock).await;
    let amend_both = async |db: &ScopedDatabase| {
        db.transact(async |tx| {
            let read = tx.find(Balance::all().order_by(|b| b.id.asc())).await?;
            for balance in &read {
                tx.amend(balance.edit(|b| b.amount.set(balance.amount + 1)))
                    .await?;
            }
            Ok::<_, parallax::Error>(())
        })
        .await
        .unwrap();
    };
    amend_both(&db).await;
    amend_both(&db.with_concurrency_preference(Concurrency::Locking)).await;
    assert_eq!(
        logged_writes(&database).await,
        [
            "update px.balance t set out_z = v.c3 from unnest(cast($1 as bigint[]), \
             cast($2 as timestamptz[]), cast($3 as timestamptz[])) with ordinality \
             v(c1, c2, c3, ord) where t.id = v.c1 and t.out_z = $4 and t.in_z = v.c2 \
             returning v.ord",
            OPENS,
            "update px.balance t set out_z = v.c2 from unnest(cast($1 as bigint[]), \
             cast($2 as timestamptz[])) with ordinality v(c1, c2, ord) where t.id = v.c1 \
             and t.out_z = $3 returning v.ord",
            OPENS,
        ]
    );
    let current: Vec<_> = db
        .find(Balance::all().order_by(|b| b.id.asc()))
        .await
        .unwrap()
        .iter()
        .map(|b| b.amount)
        .collect();
    assert_eq!(current, [72, 82]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_lone_locking_close_binds_no_gate() {
    let database = database().await;
    log_writes(&database, "px.balance").await;
    let clock = Counted::default();
    let db = connect(&database, &clock)
        .await
        .with_concurrency_preference(Concurrency::Locking);
    db.transact(async |tx| {
        let seven = tx.find(Balance::filter(|b| b.id.eq(7))).one().await?;
        tx.terminate(&seven).await?;
        Ok::<_, parallax::Error>(())
    })
    .await
    .unwrap();
    assert_eq!(
        logged_writes(&database).await,
        ["update px.balance set out_z = $1 where id = $2 and out_z = $3"]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn an_unchanged_milestone_is_guarded_under_optimistic_and_kept_under_locking() {
    let database = database().await;
    log_writes(&database, "px.balance").await;
    let clock = Counted::default();
    let db = connect(&database, &clock).await;
    let restate = async |db: &ScopedDatabase, ids: &[i64]| {
        db.transact(async |tx| {
            let read = tx
                .find(Balance::filter(|b| b.id.is_in(ids.iter().copied())).order_by(|b| b.id.asc()))
                .await?;
            for balance in &read {
                tx.amend(balance.edit(|b| b.amount.set(balance.amount)))
                    .await?;
            }
            Ok::<_, parallax::Error>(())
        })
        .await
        .unwrap();
    };
    restate(&db, &[7]).await;
    restate(&db, &[7, 8]).await;
    restate(
        &db.with_concurrency_preference(Concurrency::Locking),
        &[7, 8],
    )
    .await;
    assert_eq!(
        logged_writes(&database).await,
        [
            "update px.balance set in_z = in_z where id = $1 and out_z = $2 and in_z = $3",
            "update px.balance t set in_z = t.in_z from unnest(cast($1 as bigint[]), \
             cast($2 as timestamptz[])) with ordinality v(c1, c2, ord) where t.id = v.c1 \
             and t.out_z = $3 and t.in_z = v.c2 returning v.ord",
        ]
    );
    assert_eq!(clock.calls(), 0);
    assert_eq!(
        history(&db, 7).await,
        [(70, month(1), TemporalBound::Infinity)]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_termination_closes_the_row_and_opens_none() {
    let database = database().await;
    log_writes(&database, "px.balance").await;
    let clock = Counted::default();
    let db = connect(&database, &clock).await;
    db.transact(async |tx| {
        let seven = tx.find(Balance::filter(|b| b.id.eq(7))).one().await?;
        tx.amend(seven.edit(|b| b.amount.set(71))).await?;
        tx.terminate(&seven).await?;
        tx.terminate(&seven).await?;
        assert_eq!(
            failure(tx.amend(seven.edit(|b| b.amount.set(72))).await),
            (ErrorKind::Usage, "write-evidence-already-claimed")
        );
        Ok::<_, parallax::Error>(())
    })
    .await
    .unwrap();
    assert_eq!(logged_writes(&database).await, [CLOSE]);
    assert_eq!(
        history(&db, 7).await,
        [(70, month(1), TemporalBound::At(now()))]
    );
    assert!(
        db.find(Balance::filter(|b| b.id.eq(7)))
            .await
            .unwrap()
            .is_empty()
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn rows_the_attempt_opened_are_revised_and_removed_in_place() {
    let database = database().await;
    log_writes(&database, "px.balance").await;
    let clock = Counted::default();
    let db = connect(&database, &clock).await;
    db.transact(async |tx| {
        for id in [9, 10] {
            tx.insert(Balance {
                id,
                account: format!("{id}"),
                amount: 0,
            })
            .await?;
        }
        let opened = tx
            .find(Balance::filter(|b| b.id.is_in([9, 10])).order_by(|b| b.id.asc()))
            .await?;
        for balance in &opened {
            tx.amend(balance.edit(|b| b.amount.set(1))).await?;
        }
        tx.find(Balance::all()).await?;
        let nine = opened.iter().next().unwrap();
        tx.amend(nine.edit(|b| b.amount.set(2))).await?;
        tx.find(Balance::all()).await?;
        tx.terminate(&nine).await?;
        tx.find(Balance::all()).await?;
        assert_eq!(
            failure(tx.amend(nine.edit(|b| b.amount.set(3))).await),
            (ErrorKind::Usage, "write-evidence-consumed")
        );
        Ok::<_, parallax::Error>(())
    })
    .await
    .unwrap();
    assert_eq!(
        logged_writes(&database).await,
        [
            OPENS,
            "update px.balance t set amount = v.c3 from unnest(cast($1 as bigint[]), \
             cast($2 as timestamptz[]), cast($3 as bigint[])) with ordinality \
             v(c1, c2, c3, ord) where t.id = v.c1 and t.out_z = $4 and t.in_z = v.c2 \
             returning v.ord",
            "update px.balance set amount = $1 where id = $2 and out_z = $3 and in_z = $4",
            "delete from px.balance where id = $1 and out_z = $2 and in_z = $3",
        ]
    );
    assert_eq!(history(&db, 9).await, []);
    assert_eq!(
        history(&db, 10).await,
        [(1, now(), TemporalBound::Infinity)]
    );
    assert_eq!(clock.calls(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_termination_after_a_pending_amendment_ends_the_flushed_insertion_of_its_object() {
    let database = database().await;
    let clock = Counted::default();
    let db = connect(&database, &clock).await;
    db.transact(async |tx| {
        let inserted = tx
            .insert(Balance {
                id: 13,
                account: "M".to_owned(),
                amount: 0,
            })
            .await?;
        tx.find(Balance::all()).await?;
        tx.amend(inserted.edit(|b| b.amount.set(1))).await?;
        tx.terminate(&inserted).await?;
        assert_eq!(
            failure(tx.amend(inserted.edit(|b| b.amount.set(2))).await),
            (ErrorKind::Usage, "write-value-not-stored")
        );
        Ok::<_, parallax::Error>(())
    })
    .await
    .unwrap();
    assert_eq!(history(&db, 13).await, []);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_unique_value_handed_between_rows_the_attempt_opened_moves_in_the_order_written() {
    let database = database().await;
    log_writes(&database, "px.badge").await;
    let clock = Counted::default();
    let db = connect(&database, &clock).await;
    db.transact(async |tx| {
        for (id, code) in [(2, "b"), (1, "a")] {
            tx.insert(Badge {
                id,
                code: code.to_owned(),
            })
            .await?;
        }
        let opened = tx.find(Badge::all().order_by(|b| b.id.asc())).await?;
        let mut badges = opened.iter();
        let (one, two) = (badges.next().unwrap(), badges.next().unwrap());
        tx.amend(one.edit(|b| b.code.set("c".to_owned()))).await?;
        tx.replace(two.edit(|b| b.code.set("a".to_owned()))).await?;
        Ok::<_, parallax::Error>(())
    })
    .await
    .unwrap();
    let revised = "update px.badge set code = $1 where id = $2 and out_z = $3 and in_z = $4";
    assert_eq!(logged_writes(&database).await[1..], [revised, revised]);
    let codes: Vec<_> = db
        .find(Badge::all().order_by(|b| b.id.asc()))
        .await
        .unwrap()
        .iter()
        .map(|b| (b.id, b.code.clone()))
        .collect();
    assert_eq!(codes, [(1, "c".to_owned()), (2, "a".to_owned())]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_source_read_before_a_flush_continues_into_the_row_the_flush_left() {
    let database = database().await;
    log_writes(&database, "px.balance").await;
    let clock = Counted::default();
    let db = connect(&database, &clock).await;
    db.transact(async |tx| {
        let first = tx.find(Balance::filter(|b| b.id.eq(7))).one().await?;
        tx.amend(first.edit(|b| b.amount.set(71))).await?;
        let second = tx.find(Balance::filter(|b| b.id.eq(7))).one().await?;
        tx.amend(first.edit(|b| b.amount.set(72))).await?;
        tx.amend(second.edit(|b| b.account.set("J"))).await?;
        Ok::<_, parallax::Error>(())
    })
    .await
    .unwrap();
    assert_eq!(
        logged_writes(&database).await,
        [
            CLOSE,
            OPEN,
            "update px.balance set account = $1, amount = $2 where id = $3 and out_z = $4 \
             and in_z = $5",
        ]
    );
    assert_eq!(
        history(&db, 7).await,
        [
            (70, month(1), TemporalBound::At(now())),
            (72, now(), TemporalBound::Infinity)
        ],
        "no intermediate milestone is recorded"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_pending_insertion_takes_only_its_own_edits_and_termination() {
    let database = database().await;
    log_writes(&database, "px.balance").await;
    let clock = Counted::default();
    let db = connect(&database, &clock).await;
    db.transact(async |tx| {
        let cancelled = tx
            .insert(Balance {
                id: 12,
                account: "L".to_owned(),
                amount: 0,
            })
            .await?;
        tx.terminate(&cancelled).await?;
        Ok::<_, parallax::Error>(())
    })
    .await
    .unwrap();
    assert_eq!(clock.calls(), 0);
    db.transact(async |tx| {
        let inserted = tx
            .insert(Balance {
                id: 11,
                account: "K".to_owned(),
                amount: 0,
            })
            .await?;
        tx.amend(inserted.edit(|b| b.amount.set(110))).await?;
        Ok::<_, parallax::Error>(())
    })
    .await
    .unwrap();
    let declined = db
        .transact(async |tx| {
            let seven = tx.find(Balance::filter(|b| b.id.eq(7))).one().await?;
            tx.insert(Balance {
                id: 7,
                account: "G".to_owned(),
                amount: 1,
            })
            .await?;
            let claimed = (ErrorKind::Usage, "write-evidence-already-claimed");
            assert_eq!(
                failure(tx.amend(seven.edit(|b| b.amount.set(71))).await),
                claimed
            );
            assert_eq!(failure(tx.terminate(&seven).await), claimed);
            Err::<(), _>(AppError::Declined)
        })
        .await;
    assert!(matches!(declined, Err(AppError::Declined)));
    assert_eq!(logged_writes(&database).await, [OPEN]);
    assert_eq!(
        history(&db, 11).await,
        [(110, now(), TemporalBound::Infinity)]
    );
    assert_eq!(history(&db, 12).await, []);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_stale_observation_never_changes_a_later_revision() {
    let database = database().await;
    log_writes(&database, "px.balance").await;
    let clock = Counted::default();
    let db = connect(&database, &clock)
        .await
        .with_retry_policy(RetryPolicy::new(0));
    let concurrent = "update px.balance set out_z = '2024-06-01Z' where id = 7 and out_z = 'infinity'; \
                      insert into px.balance (id, account, amount, in_z, out_z) values \
                      (7, 'G', 75, '2024-06-01Z', 'infinity')";
    let stale = db
        .transact(async |tx| {
            let read = tx.find(Balance::filter(|b| b.id.eq(7))).one().await?;
            database.query(concurrent).await;
            tx.amend(read.edit(|b| b.amount.set(71))).await?;
            Ok::<_, parallax::Error>(())
        })
        .await
        .unwrap_err();
    assert_eq!(
        (stale.kind(), stale.code(), stale.is_transient()),
        (ErrorKind::Conflict, "optimistic-lock-conflict", true)
    );
    let effect = stale.as_write_effect().unwrap();
    assert_eq!((effect.expected_rows(), effect.affected_rows()), (1, 0));
    let retired = db
        .transact(async |tx| {
            let read = tx.find(Balance::filter(|b| b.id.eq(8))).one().await?;
            database
                .query(
                    "update px.balance set out_z = '2024-06-01Z' where id = 8 and out_z = 'infinity'; \
                     insert into px.balance (id, account, amount, in_z, out_z) values \
                     (8, 'H', 85, '2024-06-01Z', 'infinity')",
                )
                .await;
            let later = tx.find(Balance::filter(|b| b.id.eq(8))).one().await?;
            tx.amend(read.edit(|b| b.amount.set(81))).await?;
            tx.amend(later.edit(|b| b.account.set("I"))).await?;
            Ok::<_, parallax::Error>(())
        })
        .await
        .unwrap_err();
    assert_eq!(retired.code(), "optimistic-lock-conflict");
    assert_eq!(
        logged_writes(&database).await.len(),
        4,
        "only the concurrent writes stand"
    );
    assert_eq!(
        history(&db, 7).await,
        [
            (70, month(1), TemporalBound::At(month(6))),
            (75, month(6), TemporalBound::Infinity)
        ]
    );
    assert_eq!(
        history(&db, 8).await,
        [
            (80, month(2), TemporalBound::At(month(6))),
            (85, month(6), TemporalBound::Infinity)
        ]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_source_read_at_a_past_transaction_instant_is_read_only() {
    let database = database().await;
    log_writes(&database, "px.balance").await;
    let clock = Counted::default();
    let db = connect(&database, &clock).await;
    let read_only = (ErrorKind::Usage, "transaction-time-pin-read-only");
    db.transact(async |tx| {
        let past = tx
            .find(Balance::filter(|b| b.id.eq(7)).tx_time(parallax::AsOf(month(3))))
            .one()
            .await?;
        assert_eq!(
            failure(tx.amend(past.edit(|b| b.amount.set(71))).await),
            read_only
        );
        assert_eq!(failure(tx.terminate(&past).await), read_only);
        let milestones = tx
            .find(Balance::filter(|b| b.id.eq(7)).tx_time(History))
            .await?;
        let current = milestones.iter().next().unwrap();
        assert_eq!(
            failure(tx.amend(current.edit(|b| b.amount.set(71))).await),
            read_only
        );
        Ok::<_, parallax::Error>(())
    })
    .await
    .unwrap();
    assert_eq!(logged_writes(&database).await, [""; 0]);
    assert_eq!(clock.calls(), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_wire_removal_fits_its_entity_s_temporal_profile() {
    let database = database().await;
    let clock = Counted::default();
    let db = connect(&database, &clock).await;
    let invalid = (ErrorKind::Usage, "write-instruction-invalid");
    let row =
        async |tx: &parallax::TransactionContext, query: WireQuery| tx.find(query).one().await;
    db.transact(async |tx| {
        let balance = row(tx, Wire::query("Balance").eq("id", 7_i64)).await?;
        assert_eq!(failure(tx.delete(&balance).await), invalid);
        let holder = row(tx, Wire::query("Holder").eq("name", "ada")).await?;
        assert_eq!(failure(tx.terminate(&holder).await), invalid);
        tx.terminate(&balance).await?;
        tx.delete(&holder).await?;
        Ok::<_, parallax::Error>(())
    })
    .await
    .unwrap();
    assert!(db.find(Holder::all()).await.unwrap().is_empty());
    assert_eq!(
        history(&db, 7).await,
        [(70, month(1), TemporalBound::At(now()))]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_family_s_milestones_open_and_chain_in_the_table_their_concrete_stores() {
    let database = database().await;
    log_writes(&database, "px.asset").await;
    log_writes(&database, "px.lease").await;
    let clock = Counted::default();
    let db = connect(&database, &clock).await;
    db.transact(async |tx| {
        tx.insert(Bond {
            asset: Asset { id: 21 },
            coupon: 6,
        })
        .await?;
        tx.insert(Lease {
            contract: Contract {
                id: 31,
                party: "Q".to_owned(),
            },
            rent: 310,
        })
        .await?;
        let bond = tx.find(Bond::filter(|b| b.asset.id.eq(20))).one().await?;
        tx.amend(bond.edit(|b| b.coupon.set(7))).await?;
        let lease = tx
            .find(Lease::filter(|l| l.contract.id.eq(30)))
            .one()
            .await?;
        tx.amend(lease.edit(|l| l.rent.set(301))).await?;
        Ok::<_, parallax::Error>(())
    })
    .await
    .unwrap();
    let statements = logged_writes(&database).await;
    assert!(
        statements[0].starts_with("insert into px.asset("),
        "{statements:?}"
    );
    assert!(
        statements[1].starts_with("insert into px.lease("),
        "{statements:?}"
    );
    assert_eq!(
        statements[2..4],
        [
            "update px.asset set out_z = $1 where id = $2 and kind = $3 and out_z = $4 \
             and in_z = $5"
                .to_owned(),
            statements[3].clone(),
        ]
    );
    assert!(
        statements[3].starts_with("insert into px.asset("),
        "{statements:?}"
    );
    assert_eq!(
        statements[4],
        "update px.lease set out_z = $1 where id = $2 and out_z = $3 and in_z = $4"
    );
    let coupons: Vec<_> = db
        .find(Bond::all().order_by(|b| b.asset.id.asc()))
        .await
        .unwrap()
        .iter()
        .map(|b| (b.asset.id, b.coupon, b.tx_start()))
        .collect();
    assert_eq!(coupons, [(20, 7, now()), (21, 6, now())]);
    let rents: Vec<_> = db
        .find(Lease::all().order_by(|l| l.contract.id.asc()))
        .await
        .unwrap()
        .iter()
        .map(|l| (l.contract.id, l.rent, l.contract.party.clone()))
        .collect();
    assert_eq!(
        rents,
        [(30, 301, "P".to_owned()), (31, 310, "Q".to_owned())]
    );
}
