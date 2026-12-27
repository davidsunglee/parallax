mod common;

use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use common::{AppError, TestDatabase, app_failure, failure};
use parallax::prelude::*;
use parallax::{Database, ErrorKind, ScopedDatabase, Value, Wire, WireObjectInput};
use parallax_fixture_db::{PINNED_POSTGRES, provisioner};
use parallax_lifecycle_recorder::LifecycleRecorder;
use parallax_postgres::{PostgresAdapter, PostgresBinding, PostgresEndpoint};
use tokio::sync::Barrier;
use tokio::time::timeout;

#[derive(Entity, Debug, Clone, PartialEq)]
#[parallax(table = "badge")]
pub struct Badge {
    #[parallax(primary_key, key_sequence("badge_ids", batch_size = 2))]
    pub id: i64,
    pub holder: String,
}

#[derive(Entity, Debug, Clone, PartialEq)]
#[parallax(table = "band")]
pub struct Band {
    #[parallax(
        primary_key,
        key_sequence("band_ids", batch_size = 1, initial_value = 2147483646)
    )]
    pub id: i32,
    pub gate: String,
}

#[derive(Entity, Debug, Clone, PartialEq)]
#[parallax(table = "late_start")]
pub struct LateStart {
    #[parallax(primary_key, key_sequence("late_ids", initial_value = 2147483648))]
    pub id: i32,
    pub note: String,
}

#[derive(Entity, Debug, Clone, PartialEq)]
#[parallax(table = "wide_step")]
pub struct WideStep {
    #[parallax(
        primary_key,
        key_sequence("wide_ids", batch_size = 100000, increment_size = 100000)
    )]
    pub id: i32,
    pub note: String,
}

#[derive(Entity, Debug, Clone, PartialEq)]
#[parallax(table = "long_stride")]
pub struct LongStride {
    #[parallax(
        primary_key,
        key_sequence("long_ids", batch_size = 9223372036854775807, increment_size = 2)
    )]
    pub id: i64,
    pub note: String,
}

#[derive(Entity, Debug, Clone, PartialEq)]
#[parallax(table = "pass")]
pub struct Pass {
    #[parallax(
        primary_key,
        key_sequence("pass_ids", batch_size = 3, initial_value = 100, increment_size = 10)
    )]
    pub id: i64,
    pub holder: String,
}

/// An entity whose writes gate on a version, so another session's write
/// conflicts with them.
#[derive(Entity, Debug, Clone, PartialEq)]
#[parallax(table = "tally", optimistic_locking(version: i32))]
pub struct Tally {
    #[parallax(primary_key)]
    pub id: i64,
    pub count: i64,
}

/// A family whose root declares the key its subtypes store their rows under.
#[derive(Entity, Debug, Clone, PartialEq)]
#[parallax(
    table = "token",
    strategy = table_per_hierarchy,
    tag(column = "kind"),
    variants(Guest)
)]
pub struct Token {
    #[parallax(primary_key, key_sequence("token_ids", batch_size = 10))]
    pub id: i64,
}

#[derive(Entity, Debug, Clone, PartialEq)]
#[parallax(tag_value = "guest")]
pub struct Guest {
    #[parallax(parent)]
    pub token: Token,
    pub host: String,
}

mod east {
    use parallax::prelude::*;

    #[derive(Entity)]
    #[parallax(namespace = "east", table = "east_locker")]
    pub struct Locker {
        #[parallax(primary_key, key_sequence("east_ids"))]
        pub id: i64,
    }
}

mod west {
    use parallax::prelude::*;

    #[derive(Entity)]
    #[parallax(namespace = "west", table = "west_locker")]
    pub struct Locker {
        #[parallax(primary_key, key_sequence("west_ids"))]
        pub id: i64,
    }
}

fn model() -> TypedModel {
    TypedModel::builder()
        .entity::<Badge>()
        .entity::<Band>()
        .entity::<Pass>()
        .entity::<Tally>()
        .entity::<Token>()
        .entity::<Guest>()
        .entity::<east::Locker>()
        .entity::<west::Locker>()
        .build()
        .unwrap()
}

fn binding() -> PostgresBinding {
    PostgresBinding::default().default_schema("px")
}

async fn database() -> TestDatabase {
    let database = provisioner().provision(&PINNED_POSTGRES).await;
    database
        .create_tables(model().domain_model(), binding())
        .await;
    database
}

async fn scope_on(endpoint: PostgresEndpoint) -> ScopedDatabase {
    Database::connect(
        PostgresAdapter::builder(endpoint).build(),
        model(),
        binding(),
    )
    .await
    .unwrap()
    .using_database_login()
}

async fn scope(database: &TestDatabase) -> ScopedDatabase {
    scope_on(database.endpoint()).await
}

fn keyless(holder: &str) -> WireObjectInput {
    Wire::object("Badge").set("holder", holder.to_owned())
}

/// Inserts `row` in a transaction of its own, answering the key it was
/// stored under.
async fn insert(db: &ScopedDatabase, row: WireObjectInput) -> Result<Value, parallax::Error> {
    db.transact(async |tx| {
        let inserted = tx.insert(row.clone()).await?;
        Ok::<_, parallax::Error>(inserted.to_wire().get("id").cloned().unwrap())
    })
    .await
}

/// The sequence's last value and whether a reservation has taken it.
async fn sequence(database: &TestDatabase, name: &str) -> (String, bool) {
    let rows = database
        .query(&format!("select last_value, is_called from px.{name}"))
        .await;
    let row = &rows[0];
    (row[0].clone().unwrap(), row[1].as_deref() == Some("t"))
}

#[tokio::test(flavor = "multi_thread")]
async fn keyless_wire_inserts_take_keys_from_blocks_the_root_shares() {
    let database = database().await;
    let db = scope(&database).await;
    assert_eq!(insert(&db, keyless("Bo")).await.unwrap(), Value::Int64(1));
    assert_eq!(insert(&db, keyless("Cy")).await.unwrap(), Value::Int64(2));
    assert_eq!(
        sequence(&database, "badge_ids").await,
        ("1".to_owned(), true)
    );
    assert_eq!(insert(&db, keyless("Di")).await.unwrap(), Value::Int64(3));
    assert_eq!(
        sequence(&database, "badge_ids").await,
        ("3".to_owned(), true)
    );
    let stored = db.find(Badge::all()).await.unwrap();
    let mut keys: Vec<i64> = stored.iter().map(|badge| badge.id).collect();
    keys.sort_unstable();
    assert_eq!(keys, [1, 2, 3]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_supplied_key_zero_included_reserves_nothing() {
    let database = database().await;
    let db = scope(&database).await;
    let supplied = Wire::object("Badge")
        .set("id", 0_i64)
        .set("holder", "Al".to_owned());
    assert_eq!(insert(&db, supplied).await.unwrap(), Value::Int64(0));
    db.transact(async |tx| {
        tx.insert(Badge {
            id: 7,
            holder: "Cy".to_owned(),
        })
        .await?;
        Ok::<_, parallax::Error>(())
    })
    .await
    .unwrap();
    assert_eq!(
        sequence(&database, "badge_ids").await,
        ("1".to_owned(), false)
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_refused_row_spends_no_key_and_a_rollback_returns_none() {
    let database = database().await;
    let db = scope(&database).await;
    let refused = insert(&db, keyless("Bo").set("colour", "red".to_owned()))
        .await
        .unwrap_err();
    assert_eq!(refused.code(), "write-name-undeclared");
    let null_key = insert(&db, keyless("Bo").set("id", Value::Null))
        .await
        .unwrap_err();
    assert_eq!(null_key.code(), "write-required-attribute-missing");
    assert_eq!(
        sequence(&database, "badge_ids").await,
        ("1".to_owned(), false)
    );

    let declined = db
        .transact(async |tx| {
            tx.insert(keyless("Bo")).await?;
            Err::<(), _>(AppError::Declined)
        })
        .await;
    assert!(matches!(declined, Err(AppError::Declined)));
    assert_eq!(insert(&db, keyless("Cy")).await.unwrap(), Value::Int64(2));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_reservation_runs_beside_a_transaction_holding_the_only_connection() {
    let database = database().await;
    let db = scope_on(database.endpoint().max_size(1)).await;
    let inserted = db.transact(async |tx| {
        tx.find(Badge::all()).await?;
        let inserted = tx.insert(keyless("Bo")).await?;
        Ok::<_, parallax::Error>(inserted.to_wire().get("id").cloned().unwrap())
    });
    let inserted = timeout(Duration::from_secs(10), inserted).await.unwrap();
    assert_eq!(inserted.unwrap(), Value::Int64(1));
}

#[tokio::test(flavor = "multi_thread")]
async fn attempts_needing_a_refill_at_once_share_the_block_one_of_them_reserved() {
    let database = database().await;
    let db = scope(&database).await;
    let barrier = Barrier::new(2);
    let attempt = |holder: &'static str| {
        let (db, barrier) = (&db, &barrier);
        async move {
            db.transact(async |tx| {
                barrier.wait().await;
                let inserted = tx.insert(keyless(holder)).await?;
                Ok::<_, parallax::Error>(inserted.to_wire().get("id").cloned().unwrap())
            })
            .await
            .unwrap()
        }
    };
    let (first, second) = tokio::join!(attempt("Bo"), attempt("Cy"));
    let mut keys = [first, second];
    keys.sort_by_key(|key| format!("{key:?}"));
    assert_eq!(keys, [Value::Int64(1), Value::Int64(2)]);
    assert_eq!(
        sequence(&database, "badge_ids").await,
        ("1".to_owned(), true)
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn an_exhausted_sequence_is_refused_and_the_attempt_carries_on() {
    let database = database().await;
    let db = scope(&database).await;
    let band = |gate: &str| Wire::object("Band").set("gate", gate.to_owned());
    assert_eq!(
        insert(&db, band("east")).await.unwrap(),
        Value::Int32(2_147_483_646)
    );
    assert_eq!(
        insert(&db, band("west")).await.unwrap(),
        Value::Int32(i32::MAX)
    );
    db.transact(async |tx| {
        let refused = tx.insert(band("north")).await.unwrap_err();
        assert_eq!(
            (refused.kind(), refused.code()),
            (ErrorKind::Usage, "key-sequence-exhausted")
        );
        tx.insert(Band {
            id: 5,
            gate: "south".to_owned(),
        })
        .await?;
        Ok::<_, parallax::Error>(())
    })
    .await
    .unwrap();
    let mut keys: Vec<i32> = db
        .find(Band::all())
        .await
        .unwrap()
        .iter()
        .map(|band| band.id)
        .collect();
    keys.sort_unstable();
    assert_eq!(keys, [5, 2_147_483_646, i32::MAX]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_missing_or_mismatched_sequence_is_refused() {
    let database = database().await;
    let db = scope(&database).await;
    database.query("drop sequence px.badge_ids").await;
    let missing = insert(&db, keyless("Bo")).await.unwrap_err();
    assert_eq!(
        (missing.kind(), missing.code()),
        (ErrorKind::Usage, "key-sequence-missing")
    );
    database
        .query("create sequence px.badge_ids as bigint increment by 7")
        .await;
    let mismatched = insert(&db, keyless("Bo")).await.unwrap_err();
    assert_eq!(
        (mismatched.kind(), mismatched.code()),
        (ErrorKind::Usage, "key-sequence-mismatch")
    );
    assert!(db.find(Badge::all()).await.unwrap().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn an_insert_dropped_during_its_refill_makes_the_attempt_rollback_only() {
    let database = database().await;
    let db = scope(&database).await;
    let runs = AtomicUsize::new(0);
    let outcome = db
        .transact(async |tx| {
            runs.fetch_add(1, Ordering::SeqCst);
            let dropped = timeout(Duration::ZERO, tx.insert(keyless("Bo"))).await;
            assert!(dropped.is_err());
            let refused = tx.insert(keyless("Cy")).await.unwrap_err();
            assert_eq!(refused.code(), "attempt-rollback-only");
            Ok::<_, AppError>(())
        })
        .await;
    assert_eq!(
        app_failure(outcome),
        (ErrorKind::Usage, "attempt-rollback-only")
    );
    assert_eq!(runs.into_inner(), 1);
    assert!(db.find(Badge::all()).await.unwrap().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn settings_no_native_sequence_can_hold_are_refused_before_anything_connects() {
    let database = provisioner().provision(&PINNED_POSTGRES).await;
    let model = TypedModel::builder()
        .entity::<Band>()
        .entity::<LateStart>()
        .entity::<WideStep>()
        .entity::<LongStride>()
        .build()
        .unwrap();
    let error = Database::connect(
        PostgresAdapter::builder(database.missing_database_endpoint()).build(),
        model,
        binding(),
    )
    .await
    .unwrap_err();
    let issues: Vec<(&str, Vec<String>)> = error
        .as_binding_refusal()
        .unwrap()
        .issues()
        .iter()
        .map(|issue| (issue.code(), issue.path().to_vec()))
        .collect();
    let unrepresentable = |allocator: &str| {
        (
            "binding-sequence-unrepresentable",
            vec!["sequences".to_owned(), allocator.to_owned()],
        )
    };
    assert_eq!(
        issues,
        [
            unrepresentable("late_ids"),
            unrepresentable("long_ids"),
            unrepresentable("wide_ids"),
        ]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn keys_handed_out_ahead_are_supplied_keys_and_one_no_insert_states_is_a_gap() {
    let database = database().await;
    let db = scope(&database).await;
    let handed_out = db
        .transact(async |tx| {
            let first: i64 = tx.next_key::<Pass>().await?;
            tx.insert(Pass {
                id: first,
                holder: "Bo".to_owned(),
            })
            .await?;
            let unused = tx.next_key::<Pass>().await?;
            let last = tx.next_key::<Pass>().await?;
            tx.insert(Pass {
                id: last,
                holder: "Cy".to_owned(),
            })
            .await?;
            Ok::<_, parallax::Error>([first, unused, last])
        })
        .await
        .unwrap();
    assert_eq!(handed_out, [100, 110, 120]);
    assert_eq!(
        sequence(&database, "pass_ids").await,
        ("100".to_owned(), true)
    );
    let mut stored: Vec<(i64, String)> = db
        .find(Pass::all())
        .await
        .unwrap()
        .iter()
        .map(|pass| (pass.id, pass.holder.clone()))
        .collect();
    stored.sort_unstable();
    assert_eq!(stored, [(100, "Bo".to_owned()), (120, "Cy".to_owned())]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_key_handed_out_by_name_is_the_next_of_the_one_block_and_keys_a_row_as_it_stands() {
    let database = database().await;
    let db = scope(&database).await;
    db.transact(async |tx| {
        assert_eq!(tx.next_key::<Pass>().await?, 100);
        let key = tx.next_key_of("Pass").await?;
        assert_eq!(key, Value::Int64(110));
        let row = || Wire::object("Pass").set("holder", "Bo");
        tx.insert(row().set("id", key)).await?;
        let keyless = tx.insert(row()).await?;
        assert_eq!(keyless.to_wire().get("id"), Some(&Value::Int64(120)));

        let narrow = tx.next_key_of("Band").await?;
        assert_eq!(narrow, Value::Int32(2_147_483_646));
        tx.insert(Wire::object("Band").set("id", narrow).set("gate", "east"))
            .await?;
        Ok::<_, parallax::Error>(())
    })
    .await
    .unwrap();
    assert_eq!(
        sequence(&database, "pass_ids").await,
        ("100".to_owned(), true)
    );
    let passes = db.find(Pass::all()).await.unwrap();
    let mut stored: Vec<i64> = passes.iter().map(|pass| pass.id).collect();
    stored.sort_unstable();
    assert_eq!(stored, [110, 120]);
    let band = db.find(Band::all()).one().await.unwrap();
    assert_eq!(band.id, 2_147_483_646);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_family_s_abstract_root_and_its_subtype_take_keys_from_one_sequence() {
    let database = database().await;
    let db = scope(&database).await;
    db.transact(async |tx| {
        assert_eq!(tx.next_key::<Token>().await?, 1);
        assert_eq!(tx.next_key_of("Token").await?, Value::Int64(2));
        assert_eq!(tx.next_key::<Guest>().await?, 3);
        assert_eq!(tx.next_key_of("Guest").await?, Value::Int64(4));
        Ok::<_, parallax::Error>(())
    })
    .await
    .unwrap();
    assert_eq!(
        sequence(&database, "token_ids").await,
        ("1".to_owned(), true)
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_name_that_allocates_no_key_is_refused_and_the_attempt_carries_on() {
    let database = database().await;
    let db = scope(&database).await;
    db.transact(async |tx| {
        for (name, code) in [
            ("Purse", "entity-not-in-model"),
            ("Locker", "reference-ambiguous-entity-name"),
        ] {
            let refused = tx.next_key_of(name).await.unwrap_err();
            assert_eq!((refused.kind(), refused.code()), (ErrorKind::Usage, code));
            let inserted = tx.insert(Wire::object(name)).await.unwrap_err();
            assert_eq!(refused.to_string(), inserted.to_string());
        }
        let undeclared = tx.next_key_of("Tally").await.unwrap_err();
        assert_eq!(
            (undeclared.kind(), undeclared.code()),
            (ErrorKind::Usage, "key-sequence-undeclared")
        );
        assert!(undeclared.to_string().contains("Tally"), "{undeclared}");
        assert_eq!(undeclared.edition(), Some(tx.edition()));

        assert_eq!(
            tx.next_key_of("west.Locker").await?,
            Value::Int64(1),
            "a canonical name is of one entity"
        );
        tx.insert(keyless("Bo")).await?;
        Ok::<_, parallax::Error>(())
    })
    .await
    .unwrap();
    assert_eq!(db.find(Badge::all()).await.unwrap().len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_key_refilled_while_another_waited_for_its_connection_runs_no_statement() {
    let database = database().await;
    let recorder = LifecycleRecorder::default();
    let adapter = PostgresAdapter::builder(database.endpoint()).build();
    let db = Database::connect(adapter, model(), binding())
        .add_lifecycle_provider(recorder.clone())
        .await
        .unwrap()
        .using_database_login();
    let mut keys = db
        .transact(async |tx| {
            let (first, second) = tokio::join!(tx.next_key::<Badge>(), tx.next_key::<Badge>());
            Ok::<_, parallax::Error>([first?, second?])
        })
        .await
        .unwrap();
    keys.sort_unstable();
    assert_eq!(keys, [1, 2]);
    let count = |event: &str| {
        let transcript = recorder.transcript();
        transcript.iter().filter(|e| e.starts_with(event)).count()
    };
    assert_eq!(count("readStarted"), 2);
    assert_eq!(count("acquisitionStarted"), 3);
    assert_eq!(count("releaseFinished"), 3);
    assert_eq!(count("databaseCallStarted"), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_closure_run_again_allocates_a_fresh_key() {
    let database = database().await;
    database
        .query("insert into px.tally (id, count, version) values (1, 0, 1)")
        .await;
    let db = scope(&database).await;
    let handed_out = std::sync::Mutex::new(Vec::new());
    db.transact(async |tx| {
        let id = tx.next_key::<Badge>().await?;
        let first_run = {
            let mut handed_out = handed_out.lock().unwrap();
            handed_out.push(id);
            handed_out.len() == 1
        };
        tx.insert(Badge {
            id,
            holder: "Bo".to_owned(),
        })
        .await?;
        let tally = tx.find(Tally::filter(|t| t.id.eq(1))).one().await?;
        if first_run {
            database
                .query("update px.tally set version = version + 1 where id = 1")
                .await;
        }
        tx.amend(tally.edit(|t| t.count.set(tally.count + 1)))
            .await?;
        Ok::<_, parallax::Error>(())
    })
    .await
    .unwrap();
    assert_eq!(handed_out.into_inner().unwrap(), [1, 2]);
    let stored: Vec<i64> = db
        .find(Badge::all())
        .await
        .unwrap()
        .iter()
        .map(|badge| badge.id)
        .collect();
    assert_eq!(stored, [2]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_key_dropped_during_its_refill_makes_the_attempt_rollback_only() {
    let database = database().await;
    let db = scope(&database).await;
    let doomed = (ErrorKind::Usage, "attempt-rollback-only");
    for by_name in [false, true] {
        let runs = AtomicUsize::new(0);
        let outcome = db
            .transact(async |tx| {
                runs.fetch_add(1, Ordering::SeqCst);
                let dropped = if by_name {
                    timeout(Duration::ZERO, tx.next_key_of("Badge"))
                        .await
                        .is_err()
                } else {
                    timeout(Duration::ZERO, tx.next_key::<Badge>())
                        .await
                        .is_err()
                };
                assert!(dropped);
                assert_eq!(failure(tx.next_key::<Badge>().await), doomed);
                assert_eq!(failure(tx.next_key_of("Badge").await), doomed);
                Ok::<_, AppError>(())
            })
            .await;
        assert_eq!(app_failure(outcome), doomed, "by name: {by_name}");
        assert_eq!(runs.into_inner(), 1, "by name: {by_name}");
    }
}

/// A Wire insert is refused in the same order, and by what refuses it.
#[tokio::test(flavor = "multi_thread")]
async fn a_doomed_attempt_refuses_a_name_the_model_lacks_before_it_says_why_it_is_doomed() {
    let database = database().await;
    let db = scope(&database).await;
    let doomed = (ErrorKind::Usage, "attempt-rollback-only");
    let outcome = db
        .transact(async |tx| {
            let dropped = timeout(Duration::ZERO, tx.next_key_of("Badge")).await;
            assert!(dropped.is_err());
            for (name, refusal) in [
                ("Purse", (ErrorKind::Usage, "entity-not-in-model")),
                ("Tally", doomed),
            ] {
                assert_eq!(failure(tx.next_key_of(name).await), refusal, "{name}");
                let row = Wire::object(name).set("nothing", 1_i64);
                assert_eq!(failure(tx.insert(row).await), refusal, "{name}");
            }
            Ok::<_, AppError>(())
        })
        .await;
    assert_eq!(app_failure(outcome), doomed);
}
