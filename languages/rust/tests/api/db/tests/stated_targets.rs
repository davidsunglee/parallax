mod common;

use std::future::poll_fn;
use std::pin::pin;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::task::Poll;

use common::{AppError, TestDatabase, adapter, app_failure, binding};
use parallax::prelude::*;
use parallax::{Concurrency, Database, ErrorKind, ScopedDatabase, Value, Version, Wire};
use parallax_fixture_db::{PINNED_POSTGRES, provisioner};

/// A versioned entity with a nullable member and a member stated once.
#[derive(Entity, Debug, Clone, PartialEq)]
#[parallax(table = "purchase", optimistic_locking(version: i32))]
pub struct Purchase {
    #[parallax(primary_key)]
    pub id: i64,
    pub status: String,
    pub note: Option<String>,
    #[parallax(read_only)]
    pub opened_by: String,
}

/// An entity with no explicit version, which no caller states a revision of.
#[derive(Entity, Debug, Clone, PartialEq)]
#[parallax(table = "wallet")]
pub struct Wallet {
    #[parallax(primary_key)]
    pub id: i64,
    pub owner: String,
}

/// How many scans of the purchase table the reading session holds pending,
/// read through a view of the server's per-session counts. The server
/// reports a session's counts only while it idles outside a transaction, so
/// within one transaction the count grows by each scan it runs.
#[derive(Entity, Debug, Clone, PartialEq)]
#[parallax(table = "purchase_scans", persistence = read_only)]
pub struct Scans {
    #[parallax(primary_key)]
    pub id: i64,
    pub scans: i64,
}

/// An unversioned entity with no member a write could assign.
#[derive(Entity, Debug, Clone, PartialEq)]
#[parallax(table = "tag")]
pub struct Tag {
    #[parallax(primary_key)]
    pub id: i64,
}

/// A versioned entity the model does not serve.
#[derive(Entity, Debug, Clone, PartialEq)]
#[parallax(table = "stray", optimistic_locking(version: i32))]
pub struct Stray {
    #[parallax(primary_key)]
    pub id: i64,
}

fn model() -> TypedModel {
    TypedModel::builder()
        .entity::<Purchase>()
        .entity::<Wallet>()
        .entity::<Scans>()
        .entity::<Tag>()
        .build()
        .unwrap()
}

/// A database holding two purchases at version 1 and a wallet.
async fn database() -> TestDatabase {
    let database = provisioner().provision(&PINNED_POSTGRES).await;
    database
        .create_tables(model().domain_model(), binding())
        .await;
    database
        .query(
            "insert into px.purchase (id, status, note, opened_by, version) values \
             (1, 'open', null, 'ada', 1), (2, 'open', 'gift', 'grace', 1); \
             insert into px.wallet (id, owner) values (1, 'ada'); \
             insert into px.tag (id) values (1); \
             drop table px.purchase_scans; \
             create table px.scan_anchor (id bigint primary key); \
             insert into px.scan_anchor values (1); \
             create view px.purchase_scans as select a.id, \
             cast(pg_stat_get_xact_numscans('px.purchase'::regclass) + \
             (select coalesce(sum(pg_stat_get_xact_numscans(i.indexrelid)), 0) from pg_index i \
             where i.indrelid = 'px.purchase'::regclass) as bigint) as scans \
             from px.scan_anchor a; \
             create extension if not exists pgrowlocks",
        )
        .await;
    common::log_writes(&database, "px.purchase").await;
    database
        .query(
            "create trigger log_write after insert or update or delete on px.tag \
             for each statement execute function px.log_write()",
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

async fn locking(database: &TestDatabase) -> ScopedDatabase {
    scope(database)
        .await
        .with_concurrency_preference(Concurrency::Locking)
}

fn version(version: i64) -> Version {
    version.to_string().parse().unwrap()
}

/// Each stored purchase as `id status note opened_by version`, in key order.
async fn purchases(database: &TestDatabase) -> Vec<String> {
    database
        .query("select id, status, note, opened_by, version from px.purchase order by id")
        .await
        .into_iter()
        .map(|row| {
            row.into_iter()
                .map(|cell| cell.unwrap_or_else(|| "null".to_owned()))
                .collect::<Vec<_>>()
                .join(" ")
        })
        .collect()
}

/// Each purchase row some transaction holds a lock on, as `id modes`.
async fn row_locks(database: &TestDatabase) -> Vec<String> {
    database
        .query(
            "select p.id || ' ' || array_to_string(l.modes, ',') \
             from pgrowlocks('px.purchase') l join px.purchase p on p.ctid = l.locked_row \
             order by p.id",
        )
        .await
        .into_iter()
        .filter_map(|row| row.into_iter().next().flatten())
        .collect()
}

/// The count [`Scans`] holds on `tx`'s session, once its buffered writes are
/// flushed.
async fn scans(tx: &parallax::TxnContext) -> Result<i64, parallax::Error> {
    Ok(tx.find(Scans::all()).one().await?.scans)
}

const USAGE: ErrorKind = ErrorKind::Usage;
const PRECONDITION: (ErrorKind, &str) = (ErrorKind::Precondition, "write-precondition-failed");
const NONE: [&str; 0] = [];

#[tokio::test(flavor = "multi_thread")]
async fn optimistic_stated_targets_gate_on_their_caller_s_version_and_read_nothing() {
    let database = database().await;
    let db = scope(&database).await;
    let seen = db
        .find(Purchase::filter(|p| p.id.eq(1)))
        .one()
        .await
        .unwrap()
        .version();
    let scanned = db
        .transact(async |tx| {
            let before = scans(tx).await?;
            tx.amend(Purchase::if_version(1, seen).edit(|p| p.status.set("approved")))
                .await?;
            let scanned = scans(tx).await? - before;
            tx.replace(
                Wire::if_version("Purchase", 2_i64, version(1))
                    .with(Wire::row("Purchase").set("status", "closed")),
            )
            .await?;
            tx.delete(Purchase::if_version(1, version(2))).await?;
            Ok::<_, AppError>(scanned)
        })
        .await
        .unwrap();
    assert_eq!(scanned, 1, "only the flushed update scans the table");
    assert_eq!(
        common::logged_writes(&database).await,
        [
            "update px.purchase set status = $1, version = $2 where id = $3 and version = $4",
            "update px.purchase set status = $1, note = $2, version = $3 where id = $4 and version = $5",
            "delete from px.purchase where id = $1 and version = $2",
        ]
    );
    assert_eq!(purchases(&database).await, ["2 closed null grace 2"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_stale_or_missing_optimistic_target_fails_its_caller_s_precondition_at_the_flush() {
    let database = database().await;
    let db = scope(&database).await;
    for (key, stated) in [(1, 2), (9, 1)] {
        let runs = AtomicUsize::new(0);
        let result = db
            .transact(async |tx| {
                runs.fetch_add(1, Ordering::SeqCst);
                tx.amend(Purchase::if_version(key, version(stated)).edit(|p| p.status.set("held")))
                    .await?;
                Ok::<_, AppError>(())
            })
            .await;
        let Err(AppError::Parallax(error)) = result else {
            panic!("expected a Parallax failure, got {result:?}");
        };
        assert_eq!((error.kind(), error.code()), PRECONDITION);
        assert!(!error.is_transient());
        assert!(error.to_string().contains("its caller states version"));
        assert_eq!(
            runs.into_inner(),
            1,
            "a failed precondition never runs again"
        );
        let effect = error.as_write_effect().unwrap();
        assert_eq!(
            effect.keys().collect::<Vec<_>>(),
            [[Value::Int64(key)].as_slice()]
        );
        assert_eq!((effect.expected_rows(), effect.affected_rows()), (1, 0));
    }
    let deleted = db
        .transact(async |tx| {
            tx.delete(Wire::if_version("Purchase", 9_i64, version(1)))
                .await?;
            Ok::<_, AppError>(())
        })
        .await;
    assert_eq!(app_failure(deleted), PRECONDITION);
    assert_eq!(
        purchases(&database).await,
        ["1 open null ada 1", "2 open gift grace 1"]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_locking_target_acquires_its_row_under_the_shared_lock_and_flushes_nothing() {
    let database = database().await;
    let db = locking(&database).await;
    let locks = db
        .transact(async |tx| {
            let grace = tx.find(Purchase::filter(|p| p.id.eq(2))).one().await?;
            tx.amend(grace.edit(|p| p.status.set("held"))).await?;
            tx.amend(Purchase::if_version(1, version(1)).edit(|p| p.status.set("approved")))
                .await?;
            Ok::<_, AppError>(row_locks(&database).await)
        })
        .await
        .unwrap();
    assert_eq!(locks, ["1 For Share", "2 For Share"]);
    assert_eq!(
        common::logged_writes(&database).await,
        [
            "update px.purchase t set status = v.c2, version = v.c3 from unnest(cast($1 as \
             bigint[]), cast($2 as text[]), cast($3 as int[])) with ordinality v(c1, c2, c3, ord) \
             where t.id = v.c1 returning v.ord"
        ]
    );
    assert_eq!(
        purchases(&database).await,
        ["1 approved null ada 2", "2 held gift grace 2"]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_locking_target_standing_elsewhere_is_refused_at_the_call_and_leaves_the_attempt_healthy()
{
    let database = database().await;
    let db = locking(&database).await;
    let refused = db
        .transact(async |tx| {
            tx.amend(Purchase::if_version(2, version(1)).edit(|p| p.status.set("held")))
                .await?;
            let revised = tx
                .amend(Purchase::if_version(1, version(2)).edit(|p| p.status.set("approved")))
                .await;
            let missing = tx
                .delete(Wire::if_version("Purchase", 9_i64, version(1)))
                .await;
            Ok::<_, AppError>([revised, missing].map(|refused| {
                let error = refused.unwrap_err();
                (error.kind(), error.code())
            }))
        })
        .await
        .unwrap();
    assert_eq!(refused, [PRECONDITION, PRECONDITION]);
    assert_eq!(
        purchases(&database).await,
        ["1 open null ada 1", "2 held gift grace 2"]
    );
    let runs = AtomicUsize::new(0);
    let abandoned = db
        .transact(async |tx| {
            runs.fetch_add(1, Ordering::SeqCst);
            tx.amend(Purchase::if_version(1, version(1)).edit(|p| p.status.set("approved")))
                .await?;
            tx.amend(Purchase::if_version(2, version(1)).edit(|p| p.status.set("closed")))
                .await?;
            Ok::<_, AppError>(())
        })
        .await;
    assert_eq!(app_failure(abandoned), PRECONDITION);
    assert_eq!(runs.into_inner(), 1);
    assert_eq!(
        purchases(&database).await,
        ["1 open null ada 1", "2 held gift grace 2"]
    );
}

/// Polls `first` before `second` each time the pair is woken, until both
/// complete.
async fn in_order<A, B>(first: impl Future<Output = A>, second: impl Future<Output = B>) -> (A, B) {
    let (mut first, mut second) = (pin!(first), pin!(second));
    let (mut a, mut b) = (None, None);
    poll_fn(|cx| {
        if a.is_none()
            && let Poll::Ready(output) = first.as_mut().poll(cx)
        {
            a = Some(output);
        }
        if b.is_none()
            && let Poll::Ready(output) = second.as_mut().poll(cx)
        {
            b = Some(output);
        }
        if a.is_some() && b.is_some() {
            Poll::Ready((a.take().unwrap(), b.take().unwrap()))
        } else {
            Poll::Pending
        }
    })
    .await
}

#[tokio::test(flavor = "multi_thread")]
async fn a_locking_acquisition_whose_read_a_flush_overtakes_proves_nothing() {
    let database = database().await;
    let db = locking(&database).await;
    let stated = db
        .transact(async |tx| {
            let ada = tx.find(Purchase::filter(|p| p.id.eq(1))).one().await?;
            let (stated, flushed) = in_order(
                tx.amend(Purchase::if_version(1, version(1)).edit(|p| p.note.set("rush")))
                    .into_future(),
                async {
                    tx.amend(ada.edit(|p| p.status.set("approved"))).await?;
                    tx.find(Purchase::filter(|p| p.id.eq(2))).one().await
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
    assert_eq!(
        purchases(&database).await,
        ["1 approved null ada 2", "2 open gift grace 1"]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_source_written_while_a_flush_of_its_state_runs_starts_from_what_that_flush_leaves() {
    let database = database().await;
    for preference in [Concurrency::Optimistic, Concurrency::Locking] {
        let db = scope(&database)
            .await
            .with_concurrency_preference(preference);
        let runs = AtomicUsize::new(0);
        db.transact(async |tx| {
            runs.fetch_add(1, Ordering::SeqCst);
            let ada = tx.find(Purchase::filter(|p| p.id.eq(1))).one().await?;
            let (flushed, written) = in_order(
                async {
                    tx.amend(ada.edit(|p| p.status.set("approved"))).await?;
                    tx.find(Purchase::filter(|p| p.id.eq(2))).one().await
                },
                tx.amend(ada.edit(|p| p.note.set("rush"))).into_future(),
            )
            .await;
            flushed?;
            written?;
            Ok::<_, AppError>(())
        })
        .await
        .unwrap();
        assert_eq!(runs.into_inner(), 1, "{preference:?}");
        assert_eq!(
            purchases(&database).await,
            ["1 approved rush ada 3", "2 open gift grace 1"],
            "{preference:?}"
        );
        database
            .query("update px.purchase set status = 'open', note = null, version = 1 where id = 1")
            .await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_source_written_while_a_flush_deletes_its_object_is_consumed_at_the_call() {
    let database = database().await;
    let db = scope(&database).await;
    let refused = db
        .transact(async |tx| {
            let ada = tx.find(Purchase::filter(|p| p.id.eq(1))).one().await?;
            let (flushed, written) = in_order(
                async {
                    tx.delete(&ada).await?;
                    tx.find(Purchase::filter(|p| p.id.eq(2))).one().await
                },
                tx.amend(ada.edit(|p| p.note.set("rush"))).into_future(),
            )
            .await;
            flushed?;
            let error = written.unwrap_err();
            Ok::<_, AppError>((error.kind(), error.code()))
        })
        .await
        .unwrap();
    assert_eq!(refused, (USAGE, "write-evidence-consumed"));
    assert_eq!(purchases(&database).await, ["2 open gift grace 1"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_source_written_while_a_flush_fails_is_refused_with_that_flush_s_failure() {
    let database = database().await;
    let db = scope(&database).await;
    let refused = db
        .transact(async |tx| {
            let ada = tx.find(Purchase::filter(|p| p.id.eq(1))).one().await?;
            let (flushed, written) = in_order(
                async {
                    tx.amend(Purchase::if_version(1, version(9)).edit(|p| p.note.set("rush")))
                        .await?;
                    tx.find(Purchase::filter(|p| p.id.eq(2))).one().await
                },
                tx.amend(ada.edit(|p| p.status.set("approved")))
                    .into_future(),
            )
            .await;
            for error in [flushed.unwrap_err(), written.unwrap_err()] {
                assert_eq!((error.kind(), error.code()), PRECONDITION);
            }
            Ok::<_, AppError>(())
        })
        .await;
    assert_eq!(app_failure(refused), PRECONDITION);
    assert_eq!(
        purchases(&database).await,
        ["1 open null ada 1", "2 open gift grace 1"]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn under_locking_a_pending_write_of_the_same_state_stands_in_for_the_acquisition() {
    let database = database().await;
    let db = locking(&database).await;
    let scanned = db
        .transact(async |tx| {
            let before = scans(tx).await?;
            let ada = tx.find(Purchase::filter(|p| p.id.eq(1))).one().await?;
            tx.amend(ada.edit(|p| p.status.set("approved"))).await?;
            tx.amend(Purchase::if_version(1, version(1)).edit(|p| p.note.set("rush")))
                .await?;
            Ok::<_, AppError>(scans(tx).await? - before)
        })
        .await
        .unwrap();
    assert_eq!(
        scanned, 2,
        "the find and the flushed update, and no acquisition"
    );
    assert_eq!(
        common::logged_writes(&database).await,
        ["update px.purchase set status = $1, note = $2, version = $3 where id = $4"]
    );
    assert_eq!(
        purchases(&database).await,
        ["1 approved rush ada 2", "2 open gift grace 1"]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_stated_write_folded_with_an_observed_one_keeps_its_caller_s_condition() {
    let database = database().await;
    let db = scope(&database).await;
    for folding in ["observed first", "stated first", "both deleting"] {
        let runs = AtomicUsize::new(0);
        let result = db
            .transact(async |tx| {
                runs.fetch_add(1, Ordering::SeqCst);
                let ada = tx.find(Purchase::filter(|p| p.id.eq(1))).one().await?;
                let stated = || Purchase::if_version(1, version(1)).edit(|p| p.note.set("rush"));
                let observed = || ada.edit(|p| p.status.set("approved"));
                match folding {
                    "observed first" => {
                        tx.amend(observed()).await?;
                        tx.amend(stated()).await?;
                    }
                    "stated first" => {
                        tx.amend(stated()).await?;
                        tx.amend(observed()).await?;
                    }
                    _ => {
                        tx.delete(&ada).await?;
                        tx.delete(Purchase::if_version(1, version(1))).await?;
                    }
                }
                database
                    .query("update px.purchase set version = 5 where id = 1")
                    .await;
                Ok::<_, AppError>(())
            })
            .await;
        assert_eq!(app_failure(result), PRECONDITION);
        assert_eq!(runs.into_inner(), 1);
        database
            .query("update px.purchase set version = 1 where id = 1")
            .await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn an_object_this_attempt_inserted_takes_no_stated_target() {
    let database = database().await;
    let db = scope(&database).await;
    let refused = db
        .transact(async |tx| {
            let inserted = tx
                .insert(Purchase {
                    id: 3,
                    status: "open".to_owned(),
                    note: None,
                    opened_by: "lin".to_owned(),
                })
                .await?;
            let stated = || Purchase::if_version(3, version(1)).edit(|p| p.status.set("held"));
            let pending = tx.amend(stated()).await;
            tx.find(Purchase::all()).await?;
            let flushed = tx.amend(stated()).await;
            tx.delete(&inserted).await?;
            let deleted = tx.delete(Purchase::if_version(3, version(1))).await;
            Ok::<_, AppError>([pending, flushed, deleted].map(|refused| {
                let error = refused.unwrap_err();
                (error.kind(), error.code())
            }))
        })
        .await
        .unwrap();
    assert_eq!(refused, [(USAGE, "write-evidence-inserted"); 3]);
    assert_eq!(
        purchases(&database).await,
        ["1 open null ada 1", "2 open gift grace 1"]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_stated_write_that_cannot_join_its_object_s_pending_writes_is_refused_at_the_call() {
    let database = database().await;
    let db = scope(&database).await;
    let refused = db
        .transact(async |tx| {
            let ada = tx.find(Purchase::filter(|p| p.id.eq(1))).one().await?;
            let grace = tx.find(Purchase::filter(|p| p.id.eq(2))).one().await?;
            tx.amend(ada.edit(|p| p.status.set("approved"))).await?;
            let another_state = tx
                .amend(Purchase::if_version(1, version(2)).edit(|p| p.note.set("rush")))
                .await;
            tx.amend(Purchase::if_version(2, version(3)).edit(|p| p.note.set("rush")))
                .await?;
            let beside_a_stated_state = tx.amend(grace.edit(|p| p.status.set("held"))).await;
            let delete = Wire::if_version("Purchase", 2_i64, version(3));
            tx.delete(delete).await?;
            let after_its_deletion = tx
                .amend(Purchase::if_version(2, version(3)).edit(|p| p.note.set("late")))
                .await;
            let refused = [another_state, beside_a_stated_state, after_its_deletion]
                .map(|refused| refused.unwrap_err().code());
            assert_eq!(refused, ["write-evidence-already-claimed"; 3]);
            Err::<(), _>(AppError::Declined)
        })
        .await;
    assert!(matches!(refused, Err(AppError::Declined)));
}

#[tokio::test(flavor = "multi_thread")]
async fn an_empty_stated_amendment_is_judged_and_then_dropped_with_no_database_work() {
    let database = database().await;
    let db = scope(&database).await;
    db.transact(async |tx| {
        tx.amend(Purchase::if_version(9, version(1)).edit(|_| {}))
            .await?;
        Ok::<_, AppError>(())
    })
    .await
    .unwrap();
    assert_eq!(common::logged_writes(&database).await, NONE);
    let refusals = db
        .transact(async |tx| {
            let refusals = [
                tx.amend(Wire::if_version("Purchase", "nine", version(1)).edit(|_| {}))
                    .await,
                tx.amend(Wire::if_version("Purchase", 9_i32, version(1)).edit(|_| {}))
                    .await,
                tx.amend(Wire::if_version("Purchase", Value::Null, version(1)).edit(|_| {}))
                    .await,
                tx.delete(Wire::if_version("Wallet", 1_i64, version(1)))
                    .await,
                tx.amend(Wire::if_version("Nobody", 1_i64, version(1)).edit(|_| {}))
                    .await,
                tx.delete(Stray::if_version(1, version(1))).await,
                tx.amend(
                    Wire::if_version("Purchase", 1_i64, version(1))
                        .edit(|p| p.set("openedBy", "mallory")),
                )
                .await,
            ];
            Ok::<_, AppError>(refusals.map(|refused| refused.unwrap_err().code()))
        })
        .await
        .unwrap();
    assert_eq!(
        refusals,
        [
            "neutral-literal-type-mismatch",
            "neutral-literal-type-mismatch",
            "write-required-attribute-missing",
            "write-instruction-invalid",
            "entity-not-in-model",
            "entity-type-not-in-model",
            "write-attribute-not-assignable",
        ]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_replacement_states_the_whole_writable_state_whatever_licenses_it() {
    let database = database().await;
    let db = scope(&database).await;
    db.transact(async |tx| {
        let grace = tx.find(Purchase::filter(|p| p.id.eq(2))).one().await?;
        tx.replace(grace.edit(|p| p.status.set("closed"))).await?;
        tx.replace(Purchase::if_version(1, version(1)).with(Purchase {
            id: 1,
            status: "approved".to_owned(),
            note: Some("rush".to_owned()),
            opened_by: "mallory".to_owned(),
        }))
        .await?;
        Ok::<_, AppError>(())
    })
    .await
    .unwrap();
    assert_eq!(
        common::logged_writes(&database).await,
        [
            "update px.purchase t set status = v.c3, note = v.c4, version = v.c5 from \
             unnest(cast($1 as bigint[]), cast($2 as int[]), cast($3 as text[]), cast($4 as \
             text[]), cast($5 as int[])) with ordinality v(c1, c2, c3, c4, c5, ord) where t.id = \
             v.c1 and t.version = v.c2 returning v.ord"
        ]
    );
    assert_eq!(
        purchases(&database).await,
        ["1 approved rush ada 2", "2 closed null grace 2"]
    );
    let refusals = db
        .transact(async |tx| {
            let stated = || Wire::if_version("Purchase", 1_i64, version(2));
            let refusals = [
                tx.replace(stated().with(Wire::row("Purchase").set("note", "rush")))
                    .await,
                tx.replace(
                    stated().with(Wire::row("Purchase").set("id", 2_i64).set("status", "held")),
                )
                .await,
                tx.replace(
                    stated().with(
                        Wire::row("Purchase")
                            .set("status", "held")
                            .set("openedBy", "mallory"),
                    ),
                )
                .await,
                tx.replace(stated().with(Wire::row("Wallet").set("owner", "ada")))
                    .await,
                tx.replace(
                    Wire::if_version("Purchase", Value::Null, version(2))
                        .with(Wire::row("Wallet").set("owner", "ada")),
                )
                .await,
                tx.replace(
                    Wire::if_version("Scans", 1_i64, version(1))
                        .with(Wire::row("Purchase").set("status", "held")),
                )
                .await,
            ];
            Ok::<_, AppError>(refusals.map(|refused| refused.unwrap_err().code()))
        })
        .await
        .unwrap();
    assert_eq!(
        refusals,
        [
            "write-required-attribute-missing",
            "write-attribute-not-assignable",
            "write-attribute-not-assignable",
            "write-instruction-invalid",
            "write-required-attribute-missing",
            "read-only-write-target",
        ]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_locking_target_whose_key_holds_several_rows_is_cardinality_corruption_at_the_call() {
    let database = database().await;
    database
        .query(
            "alter table px.purchase drop constraint purchase_pkey; \
             insert into px.purchase (id, status, note, opened_by, version) \
             values (1, 'open', null, 'eve', 7)",
        )
        .await;
    let db = locking(&database).await;
    let result = db
        .transact(async |tx| {
            tx.amend(Purchase::if_version(1, version(1)).edit(|p| p.status.set("approved")))
                .await?;
            Ok::<_, AppError>(())
        })
        .await;
    let Err(AppError::Parallax(error)) = result else {
        panic!("expected a Parallax failure, got {result:?}");
    };
    assert_eq!(
        (error.kind(), error.code()),
        (ErrorKind::Internal, "cardinality-corruption")
    );
    assert!(error.to_string().contains("2 rows"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failed_acquisition_read_dooms_the_attempt() {
    let database = database().await;
    database
        .query("alter table px.purchase rename column status to state")
        .await;
    let db = locking(&database).await;
    let result = db
        .transact(async |tx| {
            let acquired = tx
                .amend(Purchase::if_version(1, version(1)).edit(|p| p.note.set("rush")))
                .await;
            assert_eq!(acquired.unwrap_err().kind(), ErrorKind::Database);
            tx.find(Wallet::all()).await?;
            Ok::<_, AppError>(())
        })
        .await;
    assert_eq!(
        app_failure(result),
        (ErrorKind::Database, "database-statement-failed")
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_replacement_with_no_assignable_member_issues_no_statement() {
    let database = database().await;
    let db = scope(&database).await;
    db.transact(async |tx| {
        let tag = tx.find(Tag::all()).one().await?;
        tx.replace(tag.edit(|_| {})).await?;
        Ok::<_, AppError>(())
    })
    .await
    .unwrap();
    assert_eq!(common::logged_writes(&database).await, NONE);
}
