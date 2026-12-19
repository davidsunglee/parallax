mod common;

use std::sync::atomic::{AtomicUsize, Ordering};

use common::{AppError, TestDatabase, adapter, app_failure, binding};
use parallax::prelude::*;
use parallax::{
    Concurrency, Database, ErrorKind, Numeric, RetryPolicy, ScopedDatabase, Value, Version, Wire,
};
use parallax_fixture_db::{PINNED_POSTGRES, provisioner};

/// An entity whose header declares an explicit version, which the struct
/// does not hold.
#[derive(Entity, Debug, Clone, PartialEq)]
#[parallax(table = "account", optimistic_locking(version: i32))]
pub struct Account {
    #[parallax(primary_key)]
    pub id: i64,
    pub owner: String,
    #[parallax(numeric(18, 2))]
    pub balance: Numeric,
}

/// An entity whose explicit version is 64 bits wide and named for its
/// column.
#[derive(Entity, Debug, Clone, PartialEq)]
#[parallax(table = "ledger", optimistic_locking(revision: i64, column = "rev"))]
pub struct Ledger {
    #[parallax(primary_key)]
    pub id: i64,
    pub entries: i32,
}

fn model() -> TypedModel {
    TypedModel::builder()
        .entity::<Account>()
        .entity::<Ledger>()
        .build()
        .unwrap()
}

/// A database holding two accounts at version 1 and a ledger at revision 7.
async fn database() -> TestDatabase {
    let database = provisioner().provision(&PINNED_POSTGRES).await;
    database
        .create_tables(model().domain_model(), binding())
        .await;
    database
        .query(
            "insert into px.account (id, owner, balance, version) values \
             (1, 'ada', 100.00, 1), (2, 'grace', 250.50, 1); \
             insert into px.ledger (id, entries, rev) values (1, 3, 7)",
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

fn money(text: &str) -> Numeric {
    text.parse().unwrap()
}

/// Each stored account as `id owner balance version`, in key order.
async fn accounts(database: &TestDatabase) -> Vec<String> {
    common::stored_rows(
        database,
        "select id, owner, balance, version from px.account order by id",
    )
    .await
}

fn lin() -> Account {
    Account {
        id: 3,
        owner: "lin".to_owned(),
        balance: money("5.25"),
    }
}

const USAGE: ErrorKind = ErrorKind::Usage;

#[tokio::test(flavor = "multi_thread")]
async fn a_versioned_lifecycle_opens_advances_and_gates_on_the_version() {
    let database = database().await;
    let db = scope(&database).await;
    let seen = db
        .transact(async |tx| {
            tx.insert(lin()).await?;
            let ada = tx.find(Account::filter(|a| a.id.eq(1))).one().await?;
            let before = ada.version();
            tx.amend(ada.edit(|a| a.balance.set(money("150.5"))))
                .await?;
            let grace = tx.find(Account::filter(|a| a.id.eq(2))).one().await?;
            tx.delete(&grace).await?;
            let after = tx.find(Account::filter(|a| a.id.eq(1))).one().await?;
            Ok::<_, AppError>((before, after.version(), after.balance.clone()))
        })
        .await
        .unwrap();
    assert_eq!(seen.0.get(), 1);
    assert_eq!((seen.1.get(), seen.2), (2, money("150.50")));
    assert_eq!(
        accounts(&database).await,
        ["1 ada 150.50 2", "3 lin 5.25 1"]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_node_s_version_is_what_its_read_saw_and_its_wire_value_carries_it() {
    let database = database().await;
    let db = scope(&database).await;
    let ledger = db
        .transact(async |tx| {
            let ledger = tx.find(Ledger::all()).one().await?;
            Ok::<_, AppError>(ledger)
        })
        .await
        .unwrap();
    assert_eq!(ledger.version(), "7".parse::<Version>().unwrap());
    assert_eq!(ledger.version().to_string(), "7");
    assert_eq!(ledger.to_wire().get("revision"), Some(&Value::Int64(7)));
    assert_eq!(*ledger, Ledger { id: 1, entries: 3 });
}

#[tokio::test(flavor = "multi_thread")]
async fn a_wide_version_advances_in_its_own_width() {
    let database = database().await;
    let db = scope(&database).await;
    db.transact(async |tx| {
        let ledger = tx.find(Ledger::all()).one().await?;
        tx.amend(ledger.edit(|l| l.entries.set(4))).await?;
        let wire = tx.find(Wire::query("Ledger").eq("id", 1_i64)).one().await?;
        assert_eq!(wire.to_wire().get("revision"), Some(&Value::Int64(8)));
        tx.amend(wire.edit(|l| l.set("entries", 5_i32))).await?;
        Ok::<_, AppError>(())
    })
    .await
    .unwrap();
    assert_eq!(
        database.query("select entries, rev from px.ledger").await,
        [[Some("5".to_owned()), Some("9".to_owned())]]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn writes_of_one_versioned_object_coalesce_into_one_advance() {
    let database = database().await;
    let db = scope(&database).await;
    db.transact(async |tx| {
        let ada = tx.find(Account::filter(|a| a.id.eq(1))).one().await?;
        tx.amend(ada.edit(|a| a.owner.set("ada l"))).await?;
        tx.amend(ada.edit(|a| a.balance.set(money("1")))).await?;
        let inserted = tx.insert(lin()).await?;
        tx.amend(inserted.edit(|a| a.balance.set(money("6"))))
            .await?;
        Ok::<_, AppError>(())
    })
    .await
    .unwrap();
    assert_eq!(
        accounts(&database).await,
        ["1 ada l 1.00 2", "2 grace 250.50 1", "3 lin 6.00 1"]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_later_write_continues_from_the_version_this_attempt_wrote() {
    let database = database().await;
    let db = scope(&database).await;
    db.transact(async |tx| {
        let ada = tx.find(Account::filter(|a| a.id.eq(1))).one().await?;
        tx.amend(ada.edit(|a| a.balance.set(money("1")))).await?;
        assert_eq!(tx.find(Account::all()).await?.len(), 2);
        tx.amend(ada.edit(|a| a.balance.set(money("2")))).await?;
        assert_eq!(tx.find(Account::all()).await?.len(), 2);
        tx.delete(&ada).await?;
        let inserted = tx.insert(lin()).await?;
        assert_eq!(tx.find(Account::all()).await?.len(), 2);
        tx.amend(inserted.edit(|a| a.balance.set(money("7"))))
            .await?;
        assert_eq!(tx.find(Account::all()).await?.len(), 2);
        tx.amend(inserted.edit(|a| a.balance.set(money("8"))))
            .await?;
        Ok::<_, AppError>(())
    })
    .await
    .unwrap();
    assert_eq!(
        accounts(&database).await,
        ["2 grace 250.50 1", "3 lin 8.00 3"]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn an_amendment_of_a_row_another_session_changed_is_an_optimistic_lock_conflict() {
    let database = database().await;
    let db = scope(&database)
        .await
        .with_retry_policy(RetryPolicy::new(0));
    let runs = AtomicUsize::new(0);
    let result = db
        .transact(async |tx| {
            runs.fetch_add(1, Ordering::SeqCst);
            let ada = tx.find(Account::filter(|a| a.id.eq(1))).one().await?;
            database
                .query("update px.account set version = 5 where id = 1")
                .await;
            tx.amend(ada.edit(|a| a.balance.set(money("1")))).await?;
            Ok::<_, AppError>(())
        })
        .await;
    let Err(AppError::Parallax(error)) = result else {
        panic!("expected a Parallax failure, got {result:?}");
    };
    assert_eq!(
        (error.kind(), error.code(), error.is_transient()),
        (ErrorKind::Conflict, "optimistic-lock-conflict", true)
    );
    assert_eq!(runs.into_inner(), 1);
    assert_eq!(
        accounts(&database).await,
        ["1 ada 100.00 5", "2 grace 250.50 1"]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_deletion_of_a_row_another_session_changed_is_an_optimistic_lock_conflict() {
    let database = database().await;
    let db = scope(&database)
        .await
        .with_retry_policy(RetryPolicy::new(0));
    let runs = AtomicUsize::new(0);
    let result = db
        .transact(async |tx| {
            runs.fetch_add(1, Ordering::SeqCst);
            let grace = tx
                .find(Wire::query("Account").eq("id", 2_i64))
                .one()
                .await?;
            database
                .query("update px.account set version = 2 where id = 2")
                .await;
            tx.delete(&grace).await?;
            tx.find(Account::all()).await?;
            Ok::<_, AppError>(())
        })
        .await;
    assert_eq!(
        app_failure(result),
        (ErrorKind::Conflict, "optimistic-lock-conflict")
    );
    assert_eq!(runs.into_inner(), 1);
    assert_eq!(
        accounts(&database).await,
        ["1 ada 100.00 1", "2 grace 250.50 2"]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_version_at_its_width_s_maximum_cannot_advance() {
    let database = database().await;
    database
        .query(
            "update px.account set version = 2147483647 where id = 1; \
             update px.ledger set rev = 9223372036854775807",
        )
        .await;
    let root = scope(&database).await;
    let revision: Version = i64::MAX.to_string().parse().unwrap();
    for (preference, replacement) in [
        (Concurrency::Optimistic, false),
        (Concurrency::Locking, false),
        (Concurrency::Optimistic, true),
        (Concurrency::Locking, true),
    ] {
        let db = root.with_concurrency_preference(preference);
        let runs = AtomicUsize::new(0);
        let result = db
            .transact(async |tx| {
                runs.fetch_add(1, Ordering::SeqCst);
                if replacement {
                    tx.replace(Ledger::if_version(1, revision).with(Ledger { id: 1, entries: 3 }))
                        .await?;
                } else {
                    let ada = tx.find(Account::filter(|a| a.id.eq(1))).one().await?;
                    tx.amend(ada.edit(|a| a.balance.set(money("1")))).await?;
                }
                Ok::<_, AppError>(())
            })
            .await;
        assert_eq!(app_failure(result), (USAGE, "version-exhausted"));
        assert_eq!(runs.into_inner(), 1);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn at_the_maximum_an_advance_dooms_while_empty_amendments_and_deletions_survive() {
    for preference in [Concurrency::Optimistic, Concurrency::Locking] {
        let database = database().await;
        database
            .query(
                "update px.account set version = 2147483646 where id = 1; \
                 update px.ledger set rev = 9223372036854775806",
            )
            .await;
        let db = scope(&database)
            .await
            .with_concurrency_preference(preference);
        db.transact(async |tx| {
            let ada = tx.find(Account::filter(|a| a.id.eq(1))).one().await?;
            let ledger = tx.find(Ledger::all()).one().await?;
            tx.amend(ada.edit(|a| a.owner.set("Ada"))).await?;
            tx.amend(ledger.edit(|l| l.entries.set(4))).await?;
            let last = tx.find(Account::filter(|a| a.id.eq(1))).one().await?;
            let wide = tx.find(Ledger::all()).one().await?;
            assert_eq!(last.version().get(), i64::from(i32::MAX));
            assert_eq!(wide.version().get(), i64::MAX);
            tx.amend(last.edit(|_| {})).await?;
            tx.amend(Ledger::if_version(1, wide.version()).edit(|_| {}))
                .await?;
            tx.find(Ledger::all()).await?;
            Ok::<_, AppError>(())
        })
        .await
        .unwrap();
        let refused = db
            .transact(async |tx| {
                let ada = tx.find(Account::filter(|a| a.id.eq(1))).one().await?;
                tx.amend(ada.edit(|a| a.balance.set(money("1")))).await?;
                let refused = tx.find(Account::all()).await.unwrap_err();
                assert_eq!(refused.code(), "version-exhausted");
                let doomed = tx.delete(&ada).await.unwrap_err();
                assert_eq!(
                    doomed.code(),
                    "version-exhausted",
                    "the refusal dooms the attempt"
                );
                Ok::<_, AppError>(())
            })
            .await;
        assert_eq!(app_failure(refused), (USAGE, "version-exhausted"));
        assert_eq!(
            accounts(&database).await,
            ["1 Ada 100.00 2147483647", "2 grace 250.50 1"]
        );
        db.transact(async |tx| {
            let ada = tx.find(Account::filter(|a| a.id.eq(1))).one().await?;
            let wide = tx.find(Ledger::all()).one().await?;
            tx.delete(&ada).await?;
            tx.delete(Ledger::if_version(1, wide.version())).await?;
            Ok::<_, AppError>(())
        })
        .await
        .unwrap();
        assert_eq!(accounts(&database).await, ["2 grace 250.50 1"]);
        let count = database.query("select count(*) from px.ledger").await;
        assert_eq!(count[0][0].as_deref(), Some("0"));
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_wire_write_naming_the_version_is_refused_before_its_value_is_judged() {
    let database = database().await;
    let db = scope(&database).await;
    let insert = db
        .transact(async |tx| {
            tx.insert(
                Wire::object("Account")
                    .set("id", 3_i64)
                    .set("owner", "lin")
                    .set("balance", Numeric::from(5))
                    .set("version", "not a version"),
            )
            .await?;
            Ok::<_, AppError>(())
        })
        .await;
    assert_eq!(
        app_failure(insert),
        (USAGE, "framework-owned-member-assigned")
    );
    let amend = db
        .transact(async |tx| {
            let ada = tx
                .find(Wire::query("Account").eq("id", 1_i64))
                .one()
                .await?;
            assert_eq!(ada.to_wire().get("version"), Some(&Value::Int32(1)));
            tx.amend(ada.edit(|a| a.set("version", 9_i32))).await?;
            Ok::<_, AppError>(())
        })
        .await;
    assert_eq!(
        app_failure(amend),
        (USAGE, "framework-owned-member-assigned")
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_wire_insert_opens_the_version_its_node_then_carries() {
    let database = database().await;
    let db = scope(&database).await;
    db.transact(async |tx| {
        let inserted = tx
            .insert(
                Wire::object("Account")
                    .set("id", 3_i64)
                    .set("owner", "lin")
                    .set("balance", money("5.2")),
            )
            .await?;
        assert_eq!(inserted.to_wire().get("version"), Some(&Value::Int32(1)));
        assert_eq!(
            inserted.to_wire().get("balance"),
            Some(&Value::Numeric(money("5.20")))
        );
        assert_eq!(tx.find(Account::all()).await?.len(), 3);
        tx.amend(inserted.edit(|a| a.set("owner", "lin w"))).await?;
        Ok::<_, AppError>(())
    })
    .await
    .unwrap();
    assert_eq!(
        accounts(&database).await,
        ["1 ada 100.00 1", "2 grace 250.50 1", "3 lin w 5.20 2"]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn like_writes_of_versioned_objects_share_one_grouped_effect_each_under_its_own_gate() {
    let database = database().await;
    common::log_writes(&database, "px.account").await;
    let db = scope(&database).await;
    db.transact(async |tx| {
        tx.insert(lin()).await?;
        tx.insert(Account { id: 4, ..lin() }).await?;
        for account in &tx
            .find(Wire::query("Account").is_in("id", [1_i64, 2]))
            .await?
        {
            tx.amend(account.edit(|row| row.set("owner", "pooled")))
                .await?;
        }
        Ok::<_, AppError>(())
    })
    .await
    .unwrap();
    db.transact(async |tx| {
        for account in &tx
            .find(Account::filter(|a| a.id.ge(3)).order_by(|a| a.id.asc()))
            .await?
        {
            tx.delete(&account).await?;
        }
        Ok::<_, AppError>(())
    })
    .await
    .unwrap();
    let insert_rows = "insert into px.account(id, owner, balance, version) select * from \
         unnest(cast($1 as bigint[]), cast($2 as text[]), cast($3 as decimal[]), cast($4 as int[]))";
    let grouped = "update px.account t set owner = v.c3, version = v.c4 from unnest(cast($1 as \
         bigint[]), cast($2 as int[]), cast($3 as text[]), cast($4 as int[])) with ordinality \
         v(c1, c2, c3, c4, ord) where t.id = v.c1 and t.version = v.c2 returning v.ord";
    let grouped_delete = "delete from px.account t using unnest(cast($1 as bigint[]), cast($2 \
         as int[])) with ordinality v(c1, c2, ord) where t.id = v.c1 and t.version = v.c2 \
         returning v.ord";
    assert_eq!(
        common::logged_writes(&database).await,
        [insert_rows, grouped, grouped_delete]
    );
    assert_eq!(
        accounts(&database).await,
        ["1 pooled 100.00 2", "2 pooled 250.50 2"]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_grouped_gate_another_session_passed_fails_only_its_own_write() {
    let database = database().await;
    let db = connect(&database)
        .await
        .with_retry_policy(RetryPolicy::new(0))
        .using_database_login();
    let outcome = db
        .transact(async |tx| {
            let accounts = tx.find(Account::all().order_by(|a| a.id.asc())).await?;
            database
                .query("update px.account set version = 5 where id = 2")
                .await;
            for (account, balance) in accounts.iter().zip(["1", "2"]) {
                tx.amend(account.edit(|a| a.balance.set(money(balance))))
                    .await?;
            }
            Ok::<_, AppError>(())
        })
        .await;
    let Err(AppError::Parallax(error)) = outcome else {
        panic!("a passed gate fails the commit");
    };
    assert_eq!(
        (error.kind(), error.code(), error.is_transient()),
        (ErrorKind::Conflict, "optimistic-lock-conflict", true)
    );
    let effect = error.as_write_effect().unwrap();
    assert_eq!(
        effect.keys().collect::<Vec<_>>(),
        [[Value::Int64(2)].as_slice()]
    );
    assert_eq!((effect.expected_rows(), effect.affected_rows()), (1, 0));
    assert_eq!(
        accounts(&database).await,
        ["1 ada 100.00 1", "2 grace 250.50 5"]
    );
}

/// Makes each update of an account affect no row.
async fn skip_updates(database: &TestDatabase) {
    database
        .query(
            "create function px.skip() returns trigger language plpgsql as \
             $$ begin return null; end $$; \
             create trigger skip before update on px.account \
             for each row execute function px.skip()",
        )
        .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn under_a_locking_preference_a_versioned_write_carries_no_gate_and_still_advances() {
    let database = database().await;
    common::log_writes(&database, "px.account").await;
    let db = scope(&database)
        .await
        .with_concurrency_preference(Concurrency::Locking);
    let preference = db
        .transact(async |tx| {
            let ada = tx.find(Account::filter(|a| a.id.eq(1))).one().await?;
            tx.amend(ada.edit(|a| a.balance.set(money("1")))).await?;
            let grace = tx.find(Account::filter(|a| a.id.eq(2))).one().await?;
            tx.delete(&grace).await?;
            let inserted = tx.insert(lin()).await?;
            tx.find(Account::all()).await?;
            tx.amend(inserted.edit(|a| a.owner.set("lin w"))).await?;
            Ok::<_, AppError>(tx.options().concurrency_preference())
        })
        .await
        .unwrap();
    assert_eq!(preference, Concurrency::Locking);
    let update = "update px.account set balance = $1, version = $2 where id = $3";
    let delete = "delete from px.account where id = $1";
    let insert = "insert into px.account(id, owner, balance, version) values ($1, $2, $3, $4)";
    let renamed = "update px.account set owner = $1, version = $2 where id = $3";
    assert_eq!(
        common::logged_writes(&database).await,
        [update, delete, insert, renamed]
    );
    assert_eq!(
        accounts(&database).await,
        ["1 ada 1.00 2", "3 lin w 5.25 2"]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_shortfall_is_classified_by_the_write_s_gate_and_reports_its_effect() {
    let database = database().await;
    skip_updates(&database).await;
    let root = connect(&database).await;
    for (preference, code, transient, retry_policy) in [
        (
            Concurrency::Optimistic,
            "optimistic-lock-conflict",
            true,
            RetryPolicy::new(0),
        ),
        (
            Concurrency::Locking,
            "stale-write",
            false,
            RetryPolicy::default(),
        ),
    ] {
        let db = root
            .with_concurrency_preference(preference)
            .with_retry_policy(retry_policy)
            .using_database_login();
        let runs = AtomicUsize::new(0);
        let result = db
            .transact(async |tx| {
                runs.fetch_add(1, Ordering::SeqCst);
                let ada = tx.find(Account::filter(|a| a.id.eq(1))).one().await?;
                tx.amend(ada.edit(|a| a.balance.set(money("1")))).await?;
                Ok::<_, AppError>(())
            })
            .await;
        let Err(AppError::Parallax(error)) = result else {
            panic!("expected a Parallax failure, got {result:?}");
        };
        assert_eq!(
            (error.kind(), error.code(), error.is_transient()),
            (ErrorKind::Conflict, code, transient)
        );
        assert_eq!(runs.into_inner(), 1);
        let effect = error.as_write_effect().unwrap();
        assert_eq!(effect.entity().to_string(), "Account");
        assert_eq!(
            effect.keys().collect::<Vec<_>>(),
            [[Value::Int64(1)].as_slice()]
        );
        assert_eq!((effect.expected_rows(), effect.affected_rows()), (1, 0));
    }
    assert_eq!(
        accounts(&database).await,
        ["1 ada 100.00 1", "2 grace 250.50 1"]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn under_a_locking_preference_a_write_still_needs_this_attempt_s_read() {
    let database = database().await;
    let root = connect(&database).await;
    let db = root
        .with_concurrency_preference(Concurrency::Locking)
        .using_database_login();
    let earlier = db
        .transact(async |tx| {
            Ok::<_, AppError>(tx.find(Account::filter(|a| a.id.eq(1))).one().await?)
        })
        .await
        .unwrap();
    let foreign = connect(&database)
        .await
        .using_database_login()
        .find(Account::filter(|a| a.id.eq(2)))
        .one()
        .await
        .unwrap();
    let earlier_attempt = db
        .transact(async |tx| {
            tx.amend(earlier.edit(|a| a.balance.set(money("1"))))
                .await?;
            Ok::<_, AppError>(())
        })
        .await;
    assert_eq!(
        app_failure(earlier_attempt),
        (USAGE, "write-evidence-unavailable")
    );
    let other_root = db
        .transact(async |tx| {
            tx.amend(foreign.edit(|a| a.balance.set(money("1"))))
                .await?;
            Ok::<_, AppError>(())
        })
        .await;
    assert_eq!(
        app_failure(other_root),
        (USAGE, "write-value-foreign-lifecycle")
    );
    assert_eq!(
        accounts(&database).await,
        ["1 ada 100.00 1", "2 grace 250.50 1"]
    );
}
