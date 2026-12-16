mod common;

use common::{
    AppError, Reading, TestDatabase, Wallet, ada, adapter, app_failure, binding, failure, grace,
};
use parallax::prelude::*;
use parallax::{Concurrency, Database, ErrorKind, ScopedDatabase, Value, Wire};
use parallax_fixture_db::{PINNED_POSTGRES, provisioner};

/// An entity keyed by text, with a member the application states once.
#[derive(Entity, Debug, Clone, PartialEq)]
#[parallax(table = "tag")]
pub struct Tag {
    #[parallax(primary_key)]
    pub code: String,
    #[parallax(read_only)]
    pub author: String,
    pub label: String,
}

/// An entity the application only reads.
#[derive(Entity, Debug, Clone, PartialEq)]
#[parallax(table = "rate", persistence = read_only)]
pub struct Rate {
    #[parallax(primary_key)]
    pub id: i64,
    pub percent: f64,
}

/// An entity whose key field is optional.
#[derive(Entity, Debug, Clone, PartialEq)]
#[parallax(table = "badge")]
pub struct Badge {
    #[parallax(primary_key)]
    pub id: Option<i64>,
    pub name: String,
}

fn model() -> TypedModel {
    TypedModel::builder()
        .entity::<Wallet>()
        .entity::<Reading>()
        .entity::<Tag>()
        .entity::<Rate>()
        .entity::<Badge>()
        .build()
        .unwrap()
}

/// The shared fixture's database, with a tag and a rate beside its rows.
async fn database() -> TestDatabase {
    let database = provisioner().provision(&PINNED_POSTGRES).await;
    database
        .create_tables(model().domain_model(), binding())
        .await;
    database
        .query(
            "insert into px.wallet (id, owner, balance, note) values \
             (1, 'ada', 100, null), (2, 'grace', 250, 'savings'); \
             insert into px.reading values (7, true, 0.5, 2.25, 3, 40, false, 1.5, 0.125); \
             insert into px.tag values ('red', 'ada', 'Red'); \
             insert into px.rate values (1, 2.5)",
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

/// Each stored wallet as `id owner balance note`, in key order.
async fn wallets(database: &TestDatabase) -> Vec<String> {
    common::stored_rows(
        database,
        "select id, owner, balance, note from px.wallet order by id",
    )
    .await
}

/// Makes every statement of `operations` on a wallet row fail.
async fn refuse(database: &TestDatabase, operations: &str) {
    database
        .query(&format!(
            "create function px.refuse() returns trigger language plpgsql as \
             $$ begin raise exception 'refused %', tg_op; end $$; \
             create trigger refuse before {operations} on px.wallet \
             for each row execute function px.refuse()"
        ))
        .await;
}

/// Makes every statement of `operations` on a wallet row affect nothing.
async fn skip(database: &TestDatabase, operations: &str) {
    database
        .query(&format!(
            "create function px.skip() returns trigger language plpgsql as \
             $$ begin return null; end $$; \
             create trigger skip before {operations} on px.wallet \
             for each row execute function px.skip()"
        ))
        .await;
}

fn lin() -> Wallet {
    Wallet {
        owner: "lin".to_owned(),
        id: 3,
        balance: 5,
        note: None,
    }
}

const USAGE: ErrorKind = ErrorKind::Usage;

#[tokio::test(flavor = "multi_thread")]
async fn a_typed_lifecycle_commits_what_it_inserted_amended_and_deleted() {
    let database = database().await;
    let db = scope(&database).await;
    let seen = db
        .transact(async |tx| {
            let inserted = tx.insert(lin()).await?;
            let ada = tx.find(Wallet::filter(|w| w.id.eq(1))).one().await?;
            tx.amend(ada.edit(|w| w.balance.set(ada.balance + 50)))
                .await?;
            let grace = tx.find(Wallet::filter(|w| w.id.eq(2))).one().await?;
            tx.delete(&grace).await?;
            let seen = tx.find(Wallet::all()).await?;
            let mut seen: Vec<_> = seen.iter().map(|w| (w.id, w.balance)).collect();
            seen.sort_unstable();
            Ok::<_, AppError>(((*inserted).clone(), seen))
        })
        .await
        .unwrap();
    assert_eq!(seen, (lin(), vec![(1, 150), (3, 5)]));
    assert_eq!(wallets(&database).await, ["1 ada 150 null", "3 lin 5 null"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_wire_lifecycle_commits_what_it_inserted_amended_and_deleted() {
    let database = database().await;
    let db = scope(&database).await;
    let inserted = db
        .transact(async |tx| {
            let inserted = tx
                .insert(
                    Wire::row("Wallet")
                        .set("id", 3_i64)
                        .set("owner", "lin")
                        .set("balance", 1_i64)
                        .set("balance", 5_i64),
                )
                .await?;
            let ada = tx.find(Wire::query("Wallet").eq("id", 1_i64)).one().await?;
            tx.amend(ada.edit(|row| {
                row.set("note", "gift");
                row.set("balance", 0_i64);
                row.set("balance", 150_i64);
            }))
            .await?;
            let grace = tx.find(Wire::query("Wallet").eq("id", 2_i64)).one().await?;
            tx.delete(&grace).await?;
            Ok::<_, AppError>(inserted.to_wire())
        })
        .await
        .unwrap();
    assert_eq!(inserted.get("note"), Some(&Value::Null));
    assert_eq!(inserted.get("balance"), Some(&Value::Int64(5)));
    assert_eq!(wallets(&database).await, ["1 ada 150 gift", "3 lin 5 null"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_inserted_wire_row_holds_the_row_it_opened() {
    let database = database().await;
    let db = scope(&database).await;
    db.transact(async |tx| {
        let inserted = tx
            .insert(
                Wire::row("Wallet")
                    .set("id", 3_i64)
                    .set("owner", "lin")
                    .set("balance", 5_i64),
            )
            .await?;
        assert_eq!(inserted.values().count(), 4);
        assert!(format!("{inserted:?}").contains("lin"));
        tx.amend(inserted.edit(|row| row.set("balance", 6_i64)))
            .await?;
        Ok::<_, AppError>(())
    })
    .await
    .unwrap();
    assert_eq!(
        wallets(&database).await,
        ["1 ada 100 null", "2 grace 250 savings", "3 lin 6 null"]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn an_amendment_tells_an_assigned_null_from_an_omitted_member() {
    let database = database().await;
    let db = scope(&database).await;
    db.transact(async |tx| {
        let wallets = tx.find(Wallet::all()).await?;
        let mut wallets = wallets.iter();
        let (ada, grace) = (wallets.next().unwrap(), wallets.next().unwrap());
        tx.amend(ada.edit(|w| w.note.set("gift"))).await?;
        tx.amend(ada.edit(|w| w.balance.set(1))).await?;
        tx.amend(grace.edit(|w| w.note.set(None))).await?;
        Ok::<_, AppError>(())
    })
    .await
    .unwrap();
    assert_eq!(
        wallets(&database).await,
        ["1 ada 1 gift", "2 grace 250 null"]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn every_carried_scalar_type_and_key_type_round_trips_through_writes() {
    let database = database().await;
    let db = scope(&database).await;
    db.transact(async |tx| {
        let reading = tx.find(Reading::filter(|r| r.id.eq(7))).one().await?;
        tx.amend(reading.edit(|r| {
            r.flagged.set(false);
            r.ratio.set(-0.0_f32);
            r.measure.set(4.5);
            r.sensor.set(5);
            r.previous.set(None);
            r.gain.set(0.25);
        }))
        .await?;
        tx.insert(Reading {
            id: 8,
            flagged: true,
            ratio: 1.0,
            measure: 1.0,
            sensor: None,
            previous: Some(1),
            checked: Some(true),
            drift: None,
            gain: None,
        })
        .await?;
        let red = tx.find(Tag::filter(|t| t.code.eq("red"))).one().await?;
        tx.amend(red.edit(|t| t.label.set("Crimson"))).await?;
        tx.insert(Tag {
            code: "blue".to_owned(),
            author: "grace".to_owned(),
            label: "Blue".to_owned(),
        })
        .await?;
        Ok::<_, AppError>(())
    })
    .await
    .unwrap();
    assert_eq!(
        database
            .query(
                "select flagged, ratio, measure, sensor, previous, gain from px.reading order by id"
            )
            .await,
        [
            [
                Some("f".to_owned()),
                Some("0".to_owned()),
                Some("4.5".to_owned()),
                Some("5".to_owned()),
                None,
                Some("0.25".to_owned())
            ],
            [
                Some("t".to_owned()),
                Some("1".to_owned()),
                Some("1".to_owned()),
                None,
                Some("1".to_owned()),
                None
            ]
        ]
    );
    assert_eq!(
        database
            .query("select code, author, label from px.tag order by code")
            .await,
        [
            ["blue", "grace", "Blue"].map(|cell| Some(cell.to_owned())),
            ["red", "ada", "Crimson"].map(|cell| Some(cell.to_owned()))
        ]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn writes_of_one_object_coalesce_before_they_flush() {
    let database = database().await;
    refuse(&database, "update or delete").await;
    let db = scope(&database).await;
    db.transact(async |tx| {
        let inserted = tx.insert(lin()).await?;
        let copy = inserted.clone();
        tx.amend(inserted.edit(|w| w.balance.set(6))).await?;
        tx.amend(copy.edit(|w| w.note.set("new"))).await?;
        let doomed = tx.insert(Wallet { id: 4, ..lin() }).await?;
        tx.amend(doomed.edit(|w| w.balance.set(7))).await?;
        tx.delete(&doomed).await?;
        Ok::<_, AppError>(())
    })
    .await
    .unwrap();
    assert_eq!(
        wallets(&database).await,
        ["1 ada 100 null", "2 grace 250 savings", "3 lin 6 new"]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn an_amendment_then_deletions_of_an_object_flush_as_one_delete() {
    let database = database().await;
    refuse(&database, "update").await;
    let db = scope(&database).await;
    db.transact(async |tx| {
        let ada = tx.find(Wallet::filter(|w| w.id.eq(1))).one().await?;
        tx.amend(ada.edit(|w| w.balance.set(1))).await?;
        tx.delete(&ada).await?;
        tx.delete(&ada).await?;
        Ok::<_, AppError>(())
    })
    .await
    .unwrap();
    assert_eq!(wallets(&database).await, ["2 grace 250 savings"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_amendment_that_assigns_nothing_writes_nothing() {
    let database = database().await;
    refuse(&database, "update").await;
    let db = scope(&database).await;
    db.transact(async |tx| {
        let ada = tx.find(Wallet::filter(|w| w.id.eq(1))).one().await?;
        tx.amend(ada.edit(|_| {})).await?;
        let grace = tx.find(Wire::query("Wallet").eq("id", 2_i64)).one().await?;
        tx.amend(grace.edit(|_| {})).await?;
        Ok::<_, AppError>(())
    })
    .await
    .unwrap();
    assert_eq!(
        wallets(&database).await,
        ["1 ada 100 null", "2 grace 250 savings"]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn an_insertion_flushed_by_a_read_is_then_updated_and_deleted_in_place() {
    let database = database().await;
    let db = scope(&database).await;
    db.transact(async |tx| {
        let kept = tx.insert(lin()).await?;
        let dropped = tx.insert(Wallet { id: 4, ..lin() }).await?;
        assert_eq!(tx.find(Wallet::all()).await?.len(), 4);
        tx.amend(kept.edit(|w| w.balance.set(9))).await?;
        tx.delete(&dropped).await?;
        let seen = tx.find(Wallet::filter(|w| w.id.eq(3))).one().await?;
        assert_eq!(seen.balance, 9);
        assert_eq!(tx.find(Wallet::all()).await?.len(), 3);
        Ok::<_, AppError>(())
    })
    .await
    .unwrap();
    assert_eq!(
        wallets(&database).await,
        ["1 ada 100 null", "2 grace 250 savings", "3 lin 9 null"]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_deleted_object_can_be_inserted_again_once_its_deletion_is_known() {
    let database = database().await;
    let db = scope(&database).await;
    db.transact(async |tx| {
        let ada = tx.find(Wallet::filter(|w| w.id.eq(1))).one().await?;
        tx.delete(&ada).await?;
        tx.insert(Wallet {
            balance: 1,
            ..common::ada()
        })
        .await?;
        let inserted = tx.insert(lin()).await?;
        tx.delete(&inserted).await?;
        tx.insert(lin()).await?;
        Ok::<_, AppError>(())
    })
    .await
    .unwrap();
    assert_eq!(
        wallets(&database).await,
        ["1 ada 1 null", "2 grace 250 savings", "3 lin 5 null"]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_read_that_flushes_a_reinsertion_publishes_fresh_evidence() {
    let database = database().await;
    let db = scope(&database).await;
    db.transact(async |tx| {
        let ada = tx.find(Wallet::filter(|w| w.id.eq(1))).one().await?;
        tx.delete(&ada).await?;
        tx.insert(common::ada()).await?;
        let page = tx.page(Wallet::filter(|w| w.id.eq(1)), 1).await?;
        let reinserted = page.first().unwrap();
        tx.amend(reinserted.edit(|w| w.balance.set(7))).await?;
        let mut stream = tx.stream(Wallet::filter(|w| w.id.eq(1)));
        let streamed = stream.try_next().await?.unwrap();
        tx.delete(&streamed).await?;
        Ok::<_, AppError>(())
    })
    .await
    .unwrap();
    assert_eq!(wallets(&database).await, ["2 grace 250 savings"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_cancelled_reinsertion_leaves_its_removal_for_the_next_reinsertion_to_follow() {
    let database = database().await;
    let db = scope(&database).await;
    db.transact(async |tx| {
        let ada = tx.find(Wallet::filter(|w| w.id.eq(1))).one().await?;
        tx.delete(&ada).await?;
        let reinserted = tx.insert(common::ada()).await?;
        tx.delete(&reinserted).await?;
        tx.insert(Wallet {
            balance: 7,
            ..common::ada()
        })
        .await?;
        Ok::<_, AppError>(())
    })
    .await
    .unwrap();
    assert_eq!(
        wallets(&database).await,
        ["1 ada 7 null", "2 grace 250 savings"]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn an_aborted_transaction_discards_buffered_and_flushed_writes() {
    let database = database().await;
    let db = scope(&database).await;
    let declined = db
        .transact(async |tx| {
            tx.insert(lin()).await?;
            let ada = tx.find(Wallet::filter(|w| w.id.eq(1))).one().await?;
            tx.delete(&ada).await?;
            assert_eq!(tx.find(Wallet::all()).await?.len(), 2);
            let grace = tx.find(Wallet::filter(|w| w.id.eq(2))).one().await?;
            tx.amend(grace.edit(|w| w.balance.set(0))).await?;
            Err::<(), _>(AppError::Declined)
        })
        .await;
    assert!(matches!(declined, Err(AppError::Declined)));
    assert_eq!(
        wallets(&database).await,
        ["1 ada 100 null", "2 grace 250 savings"]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_source_this_attempt_did_not_read_or_insert_backs_no_write() {
    let database = database().await;
    let db = scope(&database).await;
    let standalone = db.find(Wallet::filter(|w| w.id.eq(1))).one().await.unwrap();
    let read_only = db
        .read_only(async |tx| {
            Ok::<_, AppError>(tx.find(Wire::query("Wallet").eq("id", 2_i64)).one().await?)
        })
        .await
        .unwrap();
    let (earlier_read, earlier_insert) = db
        .transact(async |tx| {
            let read = tx.find(Wallet::filter(|w| w.id.eq(2))).one().await?;
            Ok::<_, AppError>((read, tx.insert(lin()).await?))
        })
        .await
        .unwrap();
    let unavailable = (USAGE, "write-evidence-unavailable");
    db.transact(async |tx| {
        assert_eq!(
            failure(tx.amend(standalone.edit(|w| w.balance.set(0))).await),
            unavailable
        );
        assert_eq!(failure(tx.delete(&standalone).await), unavailable);
        assert_eq!(
            failure(
                tx.amend(read_only.edit(|row| row.set("balance", 0_i64)))
                    .await
            ),
            unavailable
        );
        assert_eq!(failure(tx.delete(&earlier_read).await), unavailable);
        assert_eq!(
            failure(tx.amend(earlier_insert.edit(|w| w.balance.set(0))).await),
            (USAGE, "write-value-not-stored")
        );
        assert_eq!(failure(tx.delete(&earlier_insert).await), unavailable);
        Ok::<_, AppError>(())
    })
    .await
    .unwrap();
    assert_eq!(
        wallets(&database).await,
        ["1 ada 100 null", "2 grace 250 savings", "3 lin 5 null"]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_value_another_database_read_is_refused_by_this_one() {
    let database = database().await;
    let db = scope(&database).await;
    let other = connect(&database).await.using_database_login();
    let foreign = other
        .transact(async |theirs| {
            Ok::<_, AppError>(theirs.find(Wallet::filter(|w| w.id.eq(1))).one().await?)
        })
        .await
        .unwrap();
    db.transact(async |tx| {
        assert_eq!(
            failure(tx.amend(foreign.edit(|w| w.balance.set(0))).await),
            (USAGE, "write-value-foreign-lifecycle")
        );
        assert_eq!(
            failure(tx.delete(&foreign).await),
            (USAGE, "write-evidence-unavailable")
        );
        Ok::<_, AppError>(())
    })
    .await
    .unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_deletion_ends_every_source_of_its_object() {
    let database = database().await;
    let db = scope(&database).await;
    db.transact(async |tx| {
        let ada = tx.find(Wallet::filter(|w| w.id.eq(1))).one().await?;
        let also_ada = tx.find(Wire::query("Wallet").eq("id", 1_i64)).one().await?;
        tx.delete(&ada).await?;
        assert_eq!(tx.find(Wallet::all()).await?.len(), 1);
        let consumed = (USAGE, "write-evidence-consumed");
        assert_eq!(
            failure(
                tx.amend(also_ada.edit(|row| row.set("balance", 0_i64)))
                    .await
            ),
            consumed
        );
        assert_eq!(failure(tx.delete(&ada).await), consumed);
        let cancelled = tx.insert(lin()).await?;
        tx.delete(&cancelled).await?;
        assert_eq!(
            failure(tx.amend(cancelled.edit(|w| w.balance.set(0))).await),
            (USAGE, "write-value-not-stored")
        );
        assert_eq!(failure(tx.delete(&cancelled).await), consumed);
        Ok::<_, AppError>(())
    })
    .await
    .unwrap();
    assert_eq!(wallets(&database).await, ["2 grace 250 savings"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn writes_a_pending_write_cannot_absorb_are_refused_and_change_nothing() {
    let database = database().await;
    let db = scope(&database).await;
    db.transact(async |tx| {
        tx.insert(lin()).await?;
        let stored = (USAGE, "write-value-already-stored");
        assert_eq!(failure(tx.insert(lin()).await), stored);
        tx.find(Wallet::all()).await?;
        assert_eq!(failure(tx.insert(lin()).await), stored);
        let claimed = (USAGE, "write-evidence-already-claimed");
        let ada = tx.find(Wallet::filter(|w| w.id.eq(1))).one().await?;
        tx.delete(&ada).await?;
        assert_eq!(
            failure(tx.amend(ada.edit(|w| w.balance.set(0))).await),
            claimed
        );
        tx.insert(common::ada()).await?;
        assert_eq!(
            failure(tx.amend(ada.edit(|w| w.balance.set(0))).await),
            claimed
        );
        assert_eq!(failure(tx.delete(&ada).await), claimed);
        Ok::<_, AppError>(())
    })
    .await
    .unwrap();
    assert_eq!(
        wallets(&database).await,
        ["1 ada 100 null", "2 grace 250 savings", "3 lin 5 null"]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_read_only_entity_admits_no_write() {
    let database = database().await;
    let db = scope(&database).await;
    db.transact(async |tx| {
        let refused = (USAGE, "read-only-write-target");
        let rate = tx.find(Rate::all()).one().await?;
        assert_eq!(
            failure(tx.amend(rate.edit(|r| r.percent.set(3.0))).await),
            refused
        );
        assert_eq!(failure(tx.delete(&rate).await), refused);
        assert_eq!(
            failure(
                tx.insert(Rate {
                    id: 2,
                    percent: 1.0
                })
                .await
            ),
            refused
        );
        assert_eq!(
            failure(tx.insert(Wire::row("Rate").set("nothing", 1_i64)).await),
            refused
        );
        Ok::<_, AppError>(())
    })
    .await
    .unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_payload_is_judged_names_first_then_values() {
    let database = database().await;
    let db = scope(&database).await;
    db.transact(async |tx| {
        let undeclared = (USAGE, "write-name-undeclared");
        let missing = (USAGE, "write-required-attribute-missing");
        let mismatched = (USAGE, "neutral-literal-type-mismatch");
        let unassignable = (USAGE, "write-attribute-not-assignable");
        let row = || Wire::row("Wallet").set("id", 3_i64).set("owner", "lin");
        assert_eq!(
            failure(tx.insert(Wire::row("Purse")).await),
            (USAGE, "entity-not-in-model")
        );
        assert_eq!(
            failure(
                tx.insert(row().set("balance", 1_i32).set("colour", 1_i64))
                    .await
            ),
            undeclared
        );
        assert_eq!(failure(tx.insert(row()).await), missing);
        assert_eq!(
            failure(tx.insert(row().set("balance", Value::Null)).await),
            missing
        );
        assert_eq!(
            failure(tx.insert(row().set("balance", 1_i32)).await),
            mismatched
        );
        let grace = tx.find(Wire::query("Wallet").eq("id", 2_i64)).one().await?;
        assert_eq!(
            failure(
                tx.amend(grace.edit(|row| {
                    row.set("balance", "many");
                    row.set("colour", 1_i64);
                }))
                .await
            ),
            undeclared
        );
        assert_eq!(
            failure(tx.amend(grace.edit(|row| row.set("id", 9_i64))).await),
            unassignable
        );
        assert_eq!(
            failure(
                tx.amend(grace.edit(|row| row.set("owner", Value::Null)))
                    .await
            ),
            missing
        );
        assert_eq!(
            failure(tx.amend(grace.edit(|row| row.set("balance", "many"))).await),
            mismatched
        );
        let red = tx.find(Wire::query("Tag").eq("code", "red")).one().await?;
        assert_eq!(
            failure(tx.amend(red.edit(|row| row.set("author", "lin"))).await),
            unassignable
        );
        let reading = tx.find(Reading::all()).one().await?;
        assert_eq!(
            failure(tx.amend(reading.edit(|r| r.measure.set(f64::NAN))).await),
            (USAGE, "field-value-unstorable")
        );
        let reading = tx.find(Wire::query("Reading")).one().await?;
        assert_eq!(
            failure(
                tx.amend(reading.edit(|row| row.set("measure", f64::NAN)))
                    .await
            ),
            (USAGE, "neutral-literal-out-of-space")
        );
        Ok::<_, AppError>(())
    })
    .await
    .unwrap();
    assert_eq!(
        wallets(&database).await,
        ["1 ada 100 null", "2 grace 250 savings"]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_typed_amendment_is_judged_in_the_order_its_author_assigned() {
    let database = database().await;
    let db = scope(&database).await;
    db.transact(async |tx| {
        let reading = tx.find(Reading::all()).one().await?;
        let refused = |result: Result<(), parallax::Error>| result.unwrap_err().to_string();
        let measure_first = refused(
            tx.amend(reading.edit(|r| {
                r.measure.set(f64::NAN);
                r.ratio.set(f32::NAN);
            }))
            .await,
        );
        assert!(measure_first.contains("member measure"), "{measure_first}");
        let ratio_first = refused(
            tx.amend(reading.edit(|r| {
                r.ratio.set(f32::NAN);
                r.measure.set(f64::NAN);
                r.ratio.set(f32::INFINITY);
            }))
            .await,
        );
        assert!(ratio_first.contains("member ratio"), "{ratio_first}");
        Ok::<_, AppError>(())
    })
    .await
    .unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_key_is_required_even_when_its_field_is_optional() {
    let database = database().await;
    let db = scope(&database).await;
    db.transact(async |tx| {
        let missing = (USAGE, "write-required-attribute-missing");
        let unnamed = || Wire::row("Badge").set("name", "gold");
        assert_eq!(
            failure(
                tx.insert(Badge {
                    id: None,
                    name: "gold".to_owned()
                })
                .await
            ),
            missing
        );
        assert_eq!(failure(tx.insert(unnamed()).await), missing);
        assert_eq!(
            failure(tx.insert(unnamed().set("id", Value::Null)).await),
            missing
        );
        tx.insert(Badge {
            id: Some(1),
            name: "gold".to_owned(),
        })
        .await?;
        Ok::<_, AppError>(())
    })
    .await
    .unwrap();
    assert_eq!(
        database.query("select id, name from px.badge").await,
        [["1", "gold"].map(|cell| Some(cell.to_owned()))]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn an_inserted_struct_projects_a_negative_zero_as_positive_zero() {
    let database = database().await;
    let db = scope(&database).await;
    let projected = db
        .transact(async |tx| {
            let inserted = tx
                .insert(Reading {
                    id: 8,
                    flagged: true,
                    ratio: -0.0,
                    measure: -0.0,
                    sensor: None,
                    previous: None,
                    checked: None,
                    drift: Some(-0.0),
                    gain: Some(-0.0),
                })
                .await?;
            Ok::<_, AppError>(inserted.to_wire())
        })
        .await
        .unwrap();
    let positive = |member| match projected.get(member) {
        Some(&Value::Float32(float)) => float.is_sign_positive(),
        Some(&Value::Float64(float)) => float.is_sign_positive(),
        other => panic!("{member} projected as {other:?}"),
    };
    assert!(
        ["ratio", "measure", "drift", "gain"]
            .into_iter()
            .all(positive)
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_refused_write_leaves_the_attempt_free_to_commit() {
    let database = database().await;
    let db = scope(&database).await;
    db.transact(async |tx| {
        let ada = tx.find(Wallet::filter(|w| w.id.eq(1))).one().await?;
        tx.amend(ada.edit(|w| w.balance.set(1))).await?;
        assert_eq!(
            failure(tx.insert(Wire::row("Wallet").set("id", 3_i64)).await).0,
            USAGE
        );
        tx.insert(lin()).await?;
        Ok::<_, AppError>(())
    })
    .await
    .unwrap();
    assert_eq!(
        wallets(&database).await,
        ["1 ada 1 null", "2 grace 250 savings", "3 lin 5 null"]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_write_that_affects_no_row_is_a_missing_target_at_commit_under_either_preference() {
    let database = database().await;
    skip(&database, "update or delete").await;
    let root = connect(&database).await;
    for (delete, preference) in [
        (false, Concurrency::Optimistic),
        (true, Concurrency::Optimistic),
        (false, Concurrency::Locking),
        (true, Concurrency::Locking),
    ] {
        let db = root
            .with_concurrency_preference(preference)
            .using_database_login();
        let outcome = db
            .transact(async |tx| {
                tx.insert(lin()).await?;
                let ada = tx.find(Wallet::filter(|w| w.id.eq(1))).one().await?;
                if delete {
                    tx.delete(&ada).await?;
                } else {
                    tx.amend(ada.edit(|w| w.balance.set(0))).await?;
                }
                Ok::<_, AppError>("committed")
            })
            .await;
        let Err(AppError::Parallax(error)) = outcome else {
            panic!("expected a Parallax failure, got {outcome:?}");
        };
        assert_eq!(
            (error.kind(), error.code(), error.is_transient()),
            (ErrorKind::Conflict, "missing-target", false)
        );
        let effect = error.as_write_effect().unwrap();
        assert_eq!(
            effect.keys().collect::<Vec<_>>(),
            [[Value::Int64(1)].as_slice()]
        );
        assert_eq!((effect.expected_rows(), effect.affected_rows()), (1, 0));
    }
    assert_eq!(
        wallets(&database).await,
        ["1 ada 100 null", "2 grace 250 savings"]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_write_that_affects_more_rows_than_its_key_names_is_corruption() {
    let database = database().await;
    database
        .query(
            "alter table px.wallet drop constraint wallet_pkey; \
             insert into px.wallet (id, owner, balance) values (1, 'eve', 0)",
        )
        .await;
    let db = scope(&database).await;
    let outcome = db
        .transact(async |tx| {
            let ada = tx.find(Wallet::filter(|w| w.owner.eq("ada"))).one().await?;
            tx.amend(ada.edit(|w| w.balance.set(0))).await?;
            Ok::<_, AppError>(())
        })
        .await;
    let Err(AppError::Parallax(error)) = outcome else {
        panic!("expected a Parallax failure, got {outcome:?}");
    };
    assert_eq!(
        (error.kind(), error.code()),
        (ErrorKind::Internal, "cardinality-corruption")
    );
    let effect = error.as_write_effect().unwrap();
    assert_eq!(effect.entity().to_string(), "Wallet");
    assert_eq!((effect.expected_rows(), effect.affected_rows()), (1, 2));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failed_flush_dooms_the_attempt_even_when_the_closure_catches_it() {
    let database = database().await;
    skip(&database, "update").await;
    let db = scope(&database).await;
    let outcome = db
        .transact(async |tx| {
            tx.insert(lin()).await?;
            let ada = tx.find(Wallet::filter(|w| w.id.eq(1))).one().await?;
            tx.amend(ada.edit(|w| w.balance.set(0))).await?;
            let failed = tx.find(Wallet::all()).await.unwrap_err();
            assert_eq!(failed.code(), "missing-target");
            let refused = (ErrorKind::Conflict, "missing-target");
            assert_eq!(failure(tx.find(Wallet::all()).await), refused);
            assert_eq!(failure(tx.insert(Wallet { id: 4, ..lin() }).await), refused);
            Ok::<_, AppError>(())
        })
        .await;
    assert_eq!(
        app_failure(outcome),
        (ErrorKind::Conflict, "missing-target")
    );
    assert_eq!(
        wallets(&database).await,
        ["1 ada 100 null", "2 grace 250 savings"]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failed_commit_withholds_the_closure_value() {
    let database = database().await;
    database
        .query(
            "alter table px.wallet add constraint wallet_owner unique (owner) \
             deferrable initially deferred",
        )
        .await;
    let db = scope(&database).await;
    let outcome = db
        .transact(async |tx| {
            tx.insert(Wallet { id: 3, ..ada() }).await?;
            assert_eq!(tx.find(Wallet::all()).await?.len(), 3);
            Ok::<_, AppError>("committed")
        })
        .await;
    let Err(AppError::Parallax(error)) = outcome else {
        panic!("expected the commit to fail, got {outcome:?}");
    };
    assert_eq!(error.kind(), ErrorKind::Database);
    assert_eq!(
        error.as_database_error().unwrap().constraint(),
        Some("wallet_owner")
    );
    assert_eq!(
        wallets(&database).await,
        ["1 ada 100 null", "2 grace 250 savings"]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failed_rollback_discards_the_connection_and_returns_the_closure_error() {
    let database = database().await;
    let db = scope(&database).await;
    let declined = db
        .transact(async |tx| {
            tx.insert(lin()).await?;
            tx.find(Wallet::all()).await?;
            assert!(database.terminate_sessions().await >= 1);
            Err::<(), _>(AppError::Declined)
        })
        .await;
    assert!(matches!(declined, Err(AppError::Declined)));
    assert_eq!(
        wallets(&database).await,
        ["1 ada 100 null", "2 grace 250 savings"]
    );
    assert_eq!(
        *db.find(Wallet::filter(|w| w.id.eq(2))).one().await.unwrap(),
        grace()
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_lost_connection_fails_the_final_flush_and_withholds_the_closure_value() {
    let database = database().await;
    let db = scope(&database).await;
    let outcome = db
        .transact(async |tx| {
            let ada = tx.find(Wallet::filter(|w| w.id.eq(1))).one().await?;
            tx.amend(ada.edit(|w| w.balance.set(0))).await?;
            assert!(database.terminate_sessions().await >= 1);
            Ok::<_, AppError>("committed")
        })
        .await;
    assert_eq!(app_failure(outcome).0, ErrorKind::Database);
    assert_eq!(
        wallets(&database).await,
        ["1 ada 100 null", "2 grace 250 savings"]
    );
}
