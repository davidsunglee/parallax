mod common;

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use common::{AppError, TestDatabase, binding, failure, log_writes, logged_writes, stored_rows};
use parallax::prelude::*;
use parallax::{AsOf, Concurrency, Database, ErrorKind, Latest, ScopedDatabase, Timestamp, Wire};
use parallax_fixture_db::{PINNED_POSTGRES, provisioner};
use parallax_postgres::PostgresAdapter;

#[derive(Entity, Debug, Clone, PartialEq)]
#[parallax(table = "price", temporality = bitemporal)]
pub struct Price {
    #[parallax(primary_key)]
    pub id: i64,
    pub amount: i64,
    pub currency: String,
    pub note: Option<String>,
}

#[derive(Entity, Debug, Clone, PartialEq)]
#[parallax(table = "balance", temporality = transaction_time)]
pub struct Balance {
    #[parallax(primary_key)]
    pub id: i64,
    pub amount: i64,
}

#[derive(Entity, Debug, Clone, PartialEq)]
#[parallax(table = "instrument", temporality = bitemporal)]
#[parallax(strategy = table_per_hierarchy, tag(column = "kind"))]
#[parallax(variants(Swap))]
pub struct Instrument {
    #[parallax(primary_key)]
    pub id: i64,
}

#[derive(Entity, Debug, Clone, PartialEq)]
#[parallax(tag_value = "swap")]
pub struct Swap {
    #[parallax(parent)]
    pub instrument: Instrument,
    pub rate: i64,
}

#[derive(Entity, Debug, Clone, PartialEq)]
#[parallax(strategy = table_per_concrete_subtype, temporality = bitemporal)]
#[parallax(variants(Fare))]
pub struct Tariff {
    #[parallax(primary_key)]
    pub id: i64,
    pub zone: String,
}

#[derive(Entity, Debug, Clone, PartialEq)]
#[parallax(table = "fare")]
pub struct Fare {
    #[parallax(parent)]
    pub tariff: Tariff,
    pub cents: i64,
}

fn model() -> TypedModel {
    TypedModel::builder()
        .entity::<Price>()
        .entity::<Balance>()
        .entity::<Instrument>()
        .entity::<Swap>()
        .entity::<Tariff>()
        .entity::<Fare>()
        .build()
        .unwrap()
}

fn at(spelled: &str) -> Timestamp {
    spelled.parse().unwrap()
}

fn month(month: u32) -> Timestamp {
    at(&format!("2024-{month:02}-01T00:00:00Z"))
}

/// A clock answering one instant a second apart from the first of 2025 on
/// each call, which counts its calls.
#[derive(Clone, Default)]
struct Stepping(Arc<AtomicUsize>);

impl Stepping {
    fn calls(&self) -> usize {
        self.0.load(Ordering::SeqCst)
    }
}

/// Price 7 holds 9 EUR from April without end; price 8 holds 5 EUR from
/// January until June and 6 USD from June without end; swap 20 holds
/// rate 3 and fare 30 holds 250 cents from January without end; balance 1
/// is current. Every row is known from January.
async fn database() -> TestDatabase {
    let database = provisioner().provision(&PINNED_POSTGRES).await;
    database
        .create_tables(model().domain_model(), binding())
        .await;
    database
        .query(
            "insert into px.price (id, amount, currency, from_z, thru_z, in_z, out_z) values \
             (7, 9, 'EUR', '2024-04-01Z', 'infinity', '2024-01-01Z', 'infinity'), \
             (8, 5, 'EUR', '2024-01-01Z', '2024-06-01Z', '2024-01-01Z', 'infinity'), \
             (8, 6, 'USD', '2024-06-01Z', 'infinity', '2024-01-01Z', 'infinity'); \
             insert into px.instrument (id, kind, rate, from_z, thru_z, in_z, out_z) values \
             (20, 'swap', 3, '2024-01-01Z', 'infinity', '2024-01-01Z', 'infinity'); \
             insert into px.fare (id, zone, cents, from_z, thru_z, in_z, out_z) values \
             (30, 'A', 250, '2024-01-01Z', 'infinity', '2024-01-01Z', 'infinity'); \
             insert into px.balance (id, amount, in_z, out_z) values \
             (1, 10, '2024-01-01Z', 'infinity')",
        )
        .await;
    database
}

async fn connect(database: &TestDatabase, clock: &Stepping) -> ScopedDatabase {
    let calls = clock.0.clone();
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
}

/// Every row of price `id`, closed ones first and each in Valid-Time
/// order: its amount and currency, its Valid-Time window's days, and
/// whether it is current in Transaction Time.
async fn rows(database: &TestDatabase, id: i64) -> Vec<String> {
    stored_rows(
        database,
        &format!(
            "select amount, currency, (from_z at time zone 'UTC')::date, \
             (thru_z at time zone 'UTC')::date, out_z = 'infinity' from px.price \
             where id = {id} order by out_z = 'infinity', in_z, from_z"
        ),
    )
    .await
}

/// Price `id` as a read at `instant` in Valid Time sees it.
fn price_at(id: i64, instant: Timestamp) -> parallax::TypedQuery<Price> {
    Price::filter(move |p| p.id.eq(id)).valid_time(AsOf(instant))
}

const CLOSE: &str = "update px.price set out_z = $1 where id = $2 and thru_z = $3 and out_z = $4 \
                     and in_z = $5";

#[tokio::test(flavor = "multi_thread")]
async fn an_amendment_until_an_instant_changes_only_the_window_its_read_starts() {
    let database = database().await;
    log_writes(&database, "px.price").await;
    let clock = Stepping::default();
    let db = connect(&database, &clock).await;
    db.transact(async |tx| {
        let price = tx.find(price_at(7, month(6))).one().await?;
        tx.amend(price.edit(|p| p.amount.set(10)))
            .until(month(9))
            .await?;
        Ok::<_, parallax::Error>(())
    })
    .await
    .unwrap();
    assert_eq!(
        rows(&database, 7).await,
        [
            "9 EUR 2024-04-01 infinity f",
            "9 EUR 2024-04-01 2024-06-01 t",
            "10 EUR 2024-06-01 2024-09-01 t",
            "9 EUR 2024-09-01 infinity t",
        ]
    );
    let statements = logged_writes(&database).await;
    assert_eq!(statements[0], CLOSE);
    assert_eq!(statements.len(), 2, "{statements:?}");
    assert_eq!(clock.calls(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_termination_leaves_the_coverage_around_its_window() {
    let database = database().await;
    let clock = Stepping::default();
    let db = connect(&database, &clock).await;
    db.transact(async |tx| {
        let bounded = tx.find(price_at(7, month(6))).one().await?;
        tx.terminate(&bounded).until(month(9)).await?;
        let plain = tx.find(price_at(8, month(8))).one().await?;
        tx.terminate(&plain).await?;
        Ok::<_, parallax::Error>(())
    })
    .await
    .unwrap();
    assert_eq!(
        rows(&database, 7).await,
        [
            "9 EUR 2024-04-01 infinity f",
            "9 EUR 2024-04-01 2024-06-01 t",
            "9 EUR 2024-09-01 infinity t",
        ]
    );
    assert_eq!(
        rows(&database, 8).await,
        [
            "6 USD 2024-06-01 infinity f",
            "5 EUR 2024-01-01 2024-06-01 t",
            "6 USD 2024-06-01 2024-08-01 t",
        ],
        "a termination without until ends the coverage from its read on"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_plain_amendment_carries_the_head_and_assigns_the_rest() {
    let database = database().await;
    let clock = Stepping::default();
    let db = connect(&database, &clock).await;
    db.transact(async |tx| {
        let price = tx.find(price_at(7, month(6))).one().await?;
        tx.replace(price.edit(|p| {
            p.amount.set(11);
            p.currency.set("CHF");
        }))
        .await?;
        Ok::<_, parallax::Error>(())
    })
    .await
    .unwrap();
    assert_eq!(
        rows(&database, 7).await,
        [
            "9 EUR 2024-04-01 infinity f",
            "9 EUR 2024-04-01 2024-06-01 t",
            "11 CHF 2024-06-01 infinity t",
        ]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn writes_of_one_row_from_several_reads_compose_window_by_window() {
    let database = database().await;
    let clock = Stepping::default();
    let db = connect(&database, &clock).await;
    let mid_june = at("2024-06-15T00:00:00Z");
    db.transact(async |tx| {
        let april = tx.find(price_at(7, month(4))).one().await?;
        let june = tx.find(price_at(7, month(6))).one().await?;
        let later = tx.find(price_at(7, mid_june)).one().await?;
        tx.amend(june.edit(|p| p.amount.set(10)))
            .until(month(7))
            .await?;
        tx.amend(april.edit(|p| p.currency.set("USD")))
            .until(month(5))
            .await?;
        tx.amend(april.edit(|p| p.amount.set(11)))
            .until(month(8))
            .await?;
        tx.amend(later.edit(|p| p.currency.set("GBP")))
            .until(at("2024-06-20T00:00:00Z"))
            .await?;
        Ok::<_, parallax::Error>(())
    })
    .await
    .unwrap();
    assert_eq!(
        rows(&database, 7).await,
        [
            "9 EUR 2024-04-01 infinity f",
            "11 USD 2024-04-01 2024-05-01 t",
            "11 EUR 2024-05-01 2024-06-15 t",
            "11 GBP 2024-06-15 2024-06-20 t",
            "11 EUR 2024-06-20 2024-08-01 t",
            "9 EUR 2024-08-01 infinity t",
        ],
        "later values win where windows overlap, and equal neighbours open as one row"
    );
    assert_eq!(clock.calls(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn like_closes_bind_each_row_s_valid_time_end_in_one_statement() {
    let database = database().await;
    log_writes(&database, "px.price").await;
    let clock = Stepping::default();
    let db = connect(&database, &clock).await;
    db.transact(async |tx| {
        let read = tx
            .find(
                Price::all()
                    .valid_time(AsOf(month(7)))
                    .order_by(|p| p.id.asc()),
            )
            .await?;
        for price in &read {
            tx.amend(price.edit(|p| p.amount.set(1)))
                .until(month(8))
                .await?;
        }
        Ok::<_, parallax::Error>(())
    })
    .await
    .unwrap();
    assert_eq!(
        logged_writes(&database).await[0],
        "update px.price t set out_z = v.c4 from unnest(cast($1 as bigint[]), \
         cast($2 as timestamptz[]), cast($3 as timestamptz[]), cast($4 as timestamptz[])) \
         with ordinality v(c1, c2, c3, c4, ord) where t.id = v.c1 and t.thru_z = v.c2 \
         and t.out_z = $5 and t.in_z = v.c3 returning v.ord"
    );
    assert_eq!(
        rows(&database, 8).await,
        [
            "6 USD 2024-06-01 infinity f",
            "5 EUR 2024-01-01 2024-06-01 t",
            "6 USD 2024-06-01 2024-07-01 t",
            "1 USD 2024-07-01 2024-08-01 t",
            "6 USD 2024-08-01 infinity t",
        ]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn an_unchanged_window_is_proven_or_left_alone_by_strategy() {
    let database = database().await;
    log_writes(&database, "px.price").await;
    let clock = Stepping::default();
    let db = connect(&database, &clock).await;
    let restate = async |db: &ScopedDatabase| {
        db.transact(async |tx| {
            let price = tx.find(price_at(7, month(6))).one().await?;
            tx.amend(price.edit(|p| p.amount.set(9)))
                .until(month(9))
                .await?;
            Ok::<_, parallax::Error>(())
        })
        .await
        .unwrap();
    };
    restate(&db).await;
    restate(&db.with_concurrency_preference(Concurrency::Locking)).await;
    assert_eq!(
        logged_writes(&database).await,
        [
            "update px.price set in_z = in_z where id = $1 and thru_z = $2 and out_z = $3 \
          and in_z = $4"
        ],
        "an Optimistic write guards the row it leaves as it was; a Locking one holds its lock"
    );
    assert_eq!(clock.calls(), 0);
    assert_eq!(rows(&database, 7).await, ["9 EUR 2024-04-01 infinity t"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn edits_of_a_pending_bounded_insertion_split_it_before_it_opens() {
    let database = database().await;
    log_writes(&database, "px.price").await;
    let clock = Stepping::default();
    let db = connect(&database, &clock).await;
    let price = |id| Price {
        id,
        amount: 1,
        currency: "EUR".to_owned(),
        note: None,
    };
    db.transact(async |tx| {
        let amended = tx
            .insert(price(1))
            .valid_from(month(1))
            .until(month(12))
            .await?;
        tx.amend(amended.edit(|p| p.amount.set(2)))
            .until(month(3))
            .await?;
        tx.amend(amended.edit(|p| p.currency.set("USD"))).await?;
        assert_eq!(
            failure(tx.terminate(&amended).until(month(2)).await),
            (ErrorKind::Usage, "write-evidence-already-claimed"),
            "a termination over part of an earlier write's window would half-apply it"
        );
        let terminated = tx
            .insert(price(4))
            .valid_from(month(1))
            .until(month(12))
            .await?;
        tx.terminate(&terminated).until(month(2)).await?;
        assert_eq!(
            failure(tx.amend(terminated.edit(|p| p.amount.set(3))).await),
            (ErrorKind::Usage, "write-evidence-already-claimed"),
            "no assignment resurrects what a termination destroyed"
        );
        Ok::<_, parallax::Error>(())
    })
    .await
    .unwrap();
    assert_eq!(
        rows(&database, 1).await,
        [
            "2 USD 2024-01-01 2024-03-01 t",
            "1 USD 2024-03-01 2024-12-01 t"
        ],
        "an edit from the insertion's anchor never reaches past its window"
    );
    assert_eq!(rows(&database, 4).await, ["1 EUR 2024-02-01 2024-12-01 t"]);
    assert_eq!(logged_writes(&database).await.len(), 1);
    assert_eq!(clock.calls(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn edits_that_change_nothing_open_one_row_and_a_full_termination_none() {
    let database = database().await;
    log_writes(&database, "px.price").await;
    let clock = Stepping::default();
    let db = connect(&database, &clock).await;
    let price = |id| Price {
        id,
        amount: 1,
        currency: "EUR".to_owned(),
        note: None,
    };
    db.transact(async |tx| {
        let cancelled = tx.insert(price(2)).valid_from(month(1)).await?;
        tx.terminate(&cancelled).await?;
        let narrowed = tx
            .insert(price(5))
            .valid_from(month(1))
            .until(month(3))
            .await?;
        tx.terminate(&narrowed).until(month(4)).await?;
        Ok::<_, parallax::Error>(())
    })
    .await
    .unwrap();
    assert_eq!(clock.calls(), 0, "a cancelled insertion reads no clock");
    db.transact(async |tx| {
        let restated = tx.insert(price(2)).valid_from(month(1)).await?;
        tx.amend(restated.edit(|p| p.amount.set(5)))
            .until(month(3))
            .await?;
        tx.amend(restated.edit(|p| p.amount.set(1)))
            .until(month(3))
            .await?;
        Ok::<_, parallax::Error>(())
    })
    .await
    .unwrap();
    assert_eq!(rows(&database, 2).await, ["1 EUR 2024-01-01 infinity t"]);
    assert_eq!(logged_writes(&database).await.len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn edits_leaving_equal_neighbours_open_one_row_where_the_insertion_left_a_field_unknown() {
    let database = database().await;
    let clock = Stepping::default();
    let db = connect(&database, &clock).await;
    let price = |id: i64| {
        Wire::object("Price")
            .set("id", id)
            .set("amount", 1_i64)
            .set("currency", "EUR")
    };
    db.transact(async |tx| {
        for (id, first, second) in [(1, Some(month(6)), None), (2, None, Some(month(6)))] {
            let inserted = tx
                .insert(price(id))
                .valid_from(month(1))
                .until(month(12))
                .await?;
            for until in [first, second] {
                let amended = tx.amend(inserted.edit(|row| row.set("amount", 10_i64)));
                match until {
                    Some(until) => amended.until(until).await?,
                    None => amended.await?,
                }
            }
        }
        Ok::<_, parallax::Error>(())
    })
    .await
    .unwrap();
    for id in [1, 2] {
        assert_eq!(
            rows(&database, id).await,
            ["10 EUR 2024-01-01 2024-12-01 t"]
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_reinsertion_is_refused_until_every_part_of_the_insertion_is_removed() {
    let database = database().await;
    let clock = Stepping::default();
    let db = connect(&database, &clock).await;
    let price = || Price {
        id: 1,
        amount: 1,
        currency: "EUR".to_owned(),
        note: None,
    };
    let stored = (ErrorKind::Usage, "write-value-already-stored");
    db.transact(async |tx| {
        tx.insert(price()).valid_from(month(1)).await?;
        let interior = tx.find(price_at(1, month(6))).one().await?;
        tx.terminate(&interior).until(month(9)).await?;
        let reinserted = tx.insert(price()).valid_from(month(6)).until(month(9));
        assert_eq!(
            failure(reinserted.await),
            stored,
            "an interior gap removes nothing"
        );
        let tail = tx.find(price_at(1, month(9))).one().await?;
        tx.terminate(&tail).await?;
        let reinserted = tx.insert(price()).valid_from(month(6));
        assert_eq!(failure(reinserted.await), stored, "the head survives");
        let head = tx.find(price_at(1, month(1))).one().await?;
        tx.terminate(&head).until(month(6)).await?;
        tx.insert(price())
            .valid_from(month(3))
            .until(month(4))
            .await?;
        Ok::<_, parallax::Error>(())
    })
    .await
    .unwrap();
    assert_eq!(rows(&database, 1).await, ["1 EUR 2024-03-01 2024-04-01 t"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_reinsertion_follows_a_removal_composed_with_an_amendment_of_another_period() {
    let database = database().await;
    let clock = Stepping::default();
    let db = connect(&database, &clock).await;
    db.transact(async |tx| {
        let head = tx.find(price_at(8, month(1))).one().await?;
        let tail = tx.find(price_at(8, month(6))).one().await?;
        tx.terminate(&head).until(month(6)).await?;
        tx.amend(tail.edit(|p| p.amount.set(7))).await?;
        tx.insert(Price {
            id: 8,
            amount: 1,
            currency: "GBP".to_owned(),
            note: None,
        })
        .valid_from(month(1))
        .until(month(6))
        .await?;
        Ok::<_, parallax::Error>(())
    })
    .await
    .unwrap();
    assert_eq!(
        rows(&database, 8).await,
        [
            "5 EUR 2024-01-01 2024-06-01 f",
            "6 USD 2024-06-01 infinity f",
            "1 GBP 2024-01-01 2024-06-01 t",
            "7 USD 2024-06-01 infinity t",
        ],
        "the insertion over the removed period runs after the removal"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_source_writes_again_through_the_rows_its_first_write_left() {
    let database = database().await;
    log_writes(&database, "px.price").await;
    let clock = Stepping::default();
    let db = connect(&database, &clock).await;
    db.transact(async |tx| {
        let price = tx.find(price_at(7, month(6))).one().await?;
        tx.amend(price.edit(|p| p.amount.set(10)))
            .until(month(9))
            .await?;
        tx.find(Balance::all()).await?;
        tx.amend(price.edit(|p| p.amount.set(11)))
            .until(month(8))
            .await?;
        tx.find(Balance::all()).await?;
        tx.amend(price.edit(|p| p.amount.set(12)))
            .until(month(7))
            .await?;
        Ok::<_, parallax::Error>(())
    })
    .await
    .unwrap();
    assert_eq!(
        rows(&database, 7).await,
        [
            "9 EUR 2024-04-01 infinity f",
            "9 EUR 2024-04-01 2024-06-01 t",
            "12 EUR 2024-06-01 2024-07-01 t",
            "11 EUR 2024-07-01 2024-08-01 t",
            "10 EUR 2024-08-01 2024-09-01 t",
            "9 EUR 2024-09-01 infinity t",
        ],
        "the source continues into the part of each row its first write left at its read"
    );
    let revise = "update px.price set from_z = $1 where id = $2 and thru_z = $3 and out_z = $4 \
                  and in_z = $5";
    let open = "insert into px.price(id, amount, currency, note, from_z, thru_z, in_z, out_z) \
                values ($1, $2, $3, $4, $5, $6, $7, $8)";
    assert_eq!(
        logged_writes(&database).await[2..],
        [revise, open, revise, open],
        "the attempt's own row is revised in place, never closed"
    );
    assert_eq!(clock.calls(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_source_whose_read_instant_its_attempt_terminated_is_consumed() {
    let database = database().await;
    let clock = Stepping::default();
    let db = connect(&database, &clock).await;
    db.transact(async |tx| {
        let price = tx.find(price_at(7, month(6))).one().await?;
        tx.terminate(&price).until(month(9)).await?;
        tx.find(Balance::all()).await?;
        assert_eq!(
            failure(tx.amend(price.edit(|p| p.amount.set(1))).await),
            (ErrorKind::Usage, "write-evidence-consumed")
        );
        let tail = tx.find(price_at(7, month(10))).one().await?;
        tx.amend(tail.edit(|p| p.amount.set(12))).await?;
        Ok::<_, parallax::Error>(())
    })
    .await
    .unwrap();
    assert_eq!(
        rows(&database, 7).await,
        [
            "9 EUR 2024-04-01 infinity f",
            "9 EUR 2024-04-01 2024-06-01 t",
            "9 EUR 2024-09-01 2024-10-01 t",
            "12 EUR 2024-10-01 infinity t",
        ]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn pieces_of_two_held_rows_merge_and_each_source_keeps_only_its_part() {
    let database = database().await;
    let clock = Stepping::default();
    let db = connect(&database, &clock).await;
    db.transact(async |tx| {
        let march = tx.find(price_at(8, month(3))).one().await?;
        let july = tx.find(price_at(8, month(7))).one().await?;
        tx.amend(july.edit(|p| p.amount.set(7)))
            .until(month(9))
            .await?;
        tx.amend(march.edit(|p| {
            p.amount.set(6);
            p.currency.set("USD");
        }))
        .until(month(6))
        .await?;
        tx.find(Balance::all()).await?;
        let merged = tx.find(price_at(8, month(4))).one().await?;
        assert_eq!(
            (merged.valid_start(), merged.valid_end()),
            (month(3), parallax::TemporalBound::At(month(7))),
            "an equal piece of each row is one merged row"
        );
        tx.amend(march.edit(|p| p.amount.set(4)))
            .until(month(5))
            .await?;
        tx.amend(july.edit(|p| p.amount.set(8)))
            .until(month(8))
            .await?;
        Ok::<_, parallax::Error>(())
    })
    .await
    .unwrap();
    assert_eq!(
        rows(&database, 8).await,
        [
            "5 EUR 2024-01-01 2024-06-01 f",
            "6 USD 2024-06-01 infinity f",
            "5 EUR 2024-01-01 2024-03-01 t",
            "4 USD 2024-03-01 2024-05-01 t",
            "6 USD 2024-05-01 2024-07-01 t",
            "8 USD 2024-07-01 2024-08-01 t",
            "7 USD 2024-08-01 2024-09-01 t",
            "6 USD 2024-09-01 infinity t",
        ]
    );
    db.transact(async |tx| {
        let march = tx.find(price_at(8, month(3))).one().await?;
        let june = tx.find(price_at(8, month(6))).one().await?;
        tx.amend(march.edit(|p| p.amount.set(6)))
            .until(month(5))
            .await?;
        tx.amend(june.edit(|p| p.amount.set(9)))
            .until(month(7))
            .await?;
        tx.find(Balance::all()).await?;
        let merged = tx.find(price_at(8, month(3))).one().await?;
        assert_eq!(merged.valid_end(), parallax::TemporalBound::At(month(6)));
        tx.amend(march.edit(|p| p.amount.set(2)))
            .until(month(6))
            .await?;
        Ok::<_, parallax::Error>(())
    })
    .await
    .unwrap();
    assert_eq!(
        stored_rows(
            &database,
            "select amount, currency, (from_z at time zone 'UTC')::date, \
             (thru_z at time zone 'UTC')::date, out_z = 'infinity' from px.price \
             where id = 8 and out_z = 'infinity' order by from_z"
        )
        .await,
        [
            "5 EUR 2024-01-01 2024-03-01 t",
            "2 USD 2024-03-01 2024-06-01 t",
            "9 USD 2024-06-01 2024-07-01 t",
            "8 USD 2024-07-01 2024-08-01 t",
            "7 USD 2024-08-01 2024-09-01 t",
            "6 USD 2024-09-01 infinity t",
        ],
        "the March source holds part of the merged row its own row became, \
         and the read its flush makes adds nothing it holds"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_write_past_its_held_coverage_reads_what_it_lacks_at_its_flush() {
    let database = database().await;
    log_writes(&database, "px.price").await;
    let clock = Stepping::default();
    let db = connect(&database, &clock).await;
    let rolled_back = db
        .transact(async |tx| {
            let position = tx.find(price_at(8, month(3))).one().await?;
            tx.amend(position.edit(|p| p.amount.set(1))).await?;
            Err::<(), _>(AppError::Declined)
        })
        .await;
    assert!(matches!(rolled_back, Err(AppError::Declined)));
    assert_eq!(logged_writes(&database).await, Vec::<String>::new());
    assert_eq!(clock.calls(), 0);
    db.transact(async |tx| {
        let position = tx.find(price_at(8, month(3))).one().await?;
        tx.amend(position.edit(|p| p.amount.set(1))).await?;
        Ok::<_, parallax::Error>(())
    })
    .await
    .unwrap();
    assert_eq!(
        rows(&database, 8).await,
        [
            "5 EUR 2024-01-01 2024-06-01 f",
            "6 USD 2024-06-01 infinity f",
            "5 EUR 2024-01-01 2024-03-01 t",
            "1 EUR 2024-03-01 2024-06-01 t",
            "1 USD 2024-06-01 infinity t",
        ],
        "the June milestone the source never observed is read and amended"
    );
    assert_eq!(clock.calls(), 1);
    db.transact(async |tx| {
        let april = tx.find(price_at(7, month(4))).one().await?;
        let june = tx.find(price_at(7, month(6))).one().await?;
        tx.terminate(&june).until(month(7)).await?;
        tx.find(Balance::all()).await?;
        tx.amend(april.edit(|p| p.amount.set(1))).await?;
        Ok::<_, parallax::Error>(())
    })
    .await
    .unwrap();
    assert_eq!(
        rows(&database, 7).await,
        [
            "9 EUR 2024-04-01 infinity f",
            "1 EUR 2024-04-01 2024-06-01 t",
            "1 EUR 2024-07-01 infinity t",
        ],
        "the April source holds both parts the termination left, and the gap between them \
         is read and left absent"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_source_states_its_start_only_through_a_finite_current_read() {
    let database = database().await;
    let clock = Stepping::default();
    let db = connect(&database, &clock).await;
    let invalid = (ErrorKind::Usage, "write-instruction-invalid");
    let pinned = (ErrorKind::Usage, "transaction-time-pin-read-only");
    db.transact(async |tx| {
        let known = tx
            .find(
                Price::filter(|p| p.id.eq(7))
                    .tx_time(AsOf(month(2)))
                    .valid_time(Latest),
            )
            .one()
            .await?;
        let latest = tx
            .find(Price::filter(|p| p.id.eq(7)).valid_time(Latest))
            .one()
            .await?;
        let both = tx
            .find(
                Price::filter(|p| p.id.eq(8))
                    .tx_time(AsOf(month(2)))
                    .valid_time(AsOf(month(3))),
            )
            .one()
            .await?;
        assert_eq!(
            failure(tx.amend(known.edit(|p| p.amount.set(1))).await),
            pinned
        );
        assert_eq!(
            failure(
                tx.amend(both.edit(|p| p.amount.set(1)))
                    .until(month(9))
                    .await
            ),
            pinned
        );
        assert_eq!(
            failure(tx.amend(latest.edit(|p| p.amount.set(1))).await),
            invalid
        );
        let cancelled = tx
            .insert(Price {
                id: 3,
                amount: 1,
                currency: "EUR".to_owned(),
                note: None,
            })
            .valid_from(month(1))
            .await?;
        tx.terminate(&cancelled).await?;
        assert_eq!(
            failure(tx.terminate(&cancelled).await),
            invalid,
            "no insertion anchors it any longer"
        );
        Ok::<_, parallax::Error>(())
    })
    .await
    .unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_source_write_states_a_window_its_entity_declares_after_its_start() {
    let database = database().await;
    let clock = Stepping::default();
    let db = connect(&database, &clock).await;
    let invalid = (ErrorKind::Usage, "write-instruction-invalid");
    db.transact(async |tx| {
        let june = tx.find(price_at(7, month(6))).one().await?;
        assert_eq!(
            failure(
                tx.amend(june.edit(|p| p.amount.set(1)))
                    .until(month(6))
                    .await
            ),
            invalid
        );
        assert_eq!(failure(tx.terminate(&june).until(month(5)).await), invalid);
        let wire = tx
            .find(
                Wire::query("Price")
                    .eq("id", 7_i64)
                    .valid_time(AsOf(month(6))),
            )
            .one()
            .await?;
        assert_eq!(
            failure(
                tx.amend(wire.edit(|row| row.set("amount", 1_i64)))
                    .valid_from(month(6))
                    .await
            ),
            invalid
        );
        let balance = tx
            .find(Wire::query("Balance").eq("id", 1_i64))
            .one()
            .await?;
        assert_eq!(
            failure(
                tx.amend(balance.edit(|row| row.set("amount", 1_i64)))
                    .until(month(6))
                    .await
            ),
            invalid
        );
        tx.amend(wire.edit(|row| row.set("amount", 1_i64)))
            .until(month(7))
            .await?;
        Ok::<_, parallax::Error>(())
    })
    .await
    .unwrap();
    assert_eq!(
        rows(&database, 7).await,
        [
            "9 EUR 2024-04-01 infinity f",
            "9 EUR 2024-04-01 2024-06-01 t",
            "1 EUR 2024-06-01 2024-07-01 t",
            "9 EUR 2024-07-01 infinity t",
        ]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_family_field_s_milestones_are_addressed_in_its_own_table() {
    let database = database().await;
    log_writes(&database, "px.instrument").await;
    log_writes(&database, "px.fare").await;
    let clock = Stepping::default();
    let db = connect(&database, &clock).await;
    db.transact(async |tx| {
        let swap = tx
            .find(Swap::filter(|s| s.instrument.id.eq(20)).valid_time(AsOf(month(6))))
            .one()
            .await?;
        tx.amend(swap.edit(|s| s.rate.set(4)))
            .until(month(9))
            .await?;
        let fare = tx
            .find(Tariff::all().valid_time(AsOf(month(6))))
            .one()
            .await?;
        tx.terminate(&fare).until(month(9)).await?;
        Ok::<_, parallax::Error>(())
    })
    .await
    .unwrap();
    let closes: Vec<String> = logged_writes(&database)
        .await
        .into_iter()
        .filter(|statement| statement.starts_with("update"))
        .collect();
    assert_eq!(
        closes,
        [
            "update px.instrument set out_z = $1 where id = $2 and kind = $3 and thru_z = $4 \
             and out_z = $5 and in_z = $6",
            "update px.fare set out_z = $1 where id = $2 and thru_z = $3 and out_z = $4 \
             and in_z = $5",
        ]
    );
    assert_eq!(
        stored_rows(
            &database,
            "select rate, (from_z at time zone 'UTC')::date from px.instrument \
             where out_z = 'infinity' order by from_z"
        )
        .await,
        ["3 2024-01-01", "4 2024-06-01", "3 2024-09-01"]
    );
    assert_eq!(
        stored_rows(
            &database,
            "select cents, (from_z at time zone 'UTC')::date from px.fare \
             where out_z = 'infinity' order by from_z"
        )
        .await,
        ["250 2024-01-01", "250 2024-09-01"]
    );
}
