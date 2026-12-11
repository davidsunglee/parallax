mod common;

use common::{
    AppError, Reading, TestDatabase, Wallet, database, grace, log_writes, logged_writes, scope,
};
use parallax::prelude::*;
use parallax::{ErrorKind, Value, Wire};

const INSERT_ROWS: &str = "insert into px.wallet(id, owner, balance, note) select * from \
     unnest(cast($1 as bigint[]), cast($2 as text[]), cast($3 as bigint[]), cast($4 as text[]))";
const INSERT_ROW: &str = "insert into px.wallet(id, owner, balance, note) values ($1, $2, $3, $4)";
const DELETE_KEYS: &str = "delete from px.wallet where id = any(cast($1 as bigint[]))";
const DELETE_KEY: &str = "delete from px.wallet where id = $1";

/// A database whose wallet writes are logged one entry per statement.
async fn logged_database() -> TestDatabase {
    let database = database().await;
    log_writes(&database, "px.wallet").await;
    database
}

/// Each stored wallet as `id owner balance note`, in key order.
async fn wallets(database: &TestDatabase) -> Vec<String> {
    database
        .query("select id, owner, balance, coalesce(note, 'null') from px.wallet order by id")
        .await
        .into_iter()
        .map(|row| row.into_iter().flatten().collect::<Vec<_>>().join(" "))
        .collect()
}

fn wallet(id: i64, owner: &str, balance: i64) -> Wallet {
    Wallet {
        owner: owner.to_owned(),
        id,
        balance,
        note: None,
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn like_wire_inserts_open_their_rows_in_one_statement_in_admission_order() {
    let database = logged_database().await;
    let db = scope(&database).await;
    db.transact(async |tx| {
        for (id, owner, balance) in [
            (12_i64, "nell", 30_i64),
            (10, "mira", 100),
            (11, "omar", 20),
        ] {
            tx.insert(
                Wire::row("Wallet")
                    .set("id", id)
                    .set("owner", owner)
                    .set("balance", balance),
            )
            .await?;
        }
        Ok::<_, AppError>(())
    })
    .await
    .unwrap();
    assert_eq!(
        logged_writes(&database).await,
        [
            "insert into px.wallet(id, owner, balance) select * from unnest(cast($1 as bigint[]), \
             cast($2 as text[]), cast($3 as bigint[]))"
        ]
    );
    assert_eq!(
        wallets(&database).await,
        [
            "1 ada 100 null",
            "2 grace 250 savings",
            "10 mira 100 null",
            "11 omar 20 null",
            "12 nell 30 null"
        ]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_wire_insert_lists_only_the_members_it_states() {
    let database = logged_database().await;
    let db = scope(&database).await;
    db.transact(async |tx| {
        let row = |id: i64| {
            Wire::row("Wallet")
                .set("id", id)
                .set("owner", "lin")
                .set("balance", 5_i64)
        };
        tx.insert(row(3)).await?;
        tx.insert(row(4).set("note", Value::Null)).await?;
        let inserted = tx.insert(row(5)).await?;
        tx.amend(inserted.edit(|row| row.set("note", "gift")))
            .await?;
        Ok::<_, AppError>(())
    })
    .await
    .unwrap();
    assert_eq!(
        logged_writes(&database).await,
        [
            "insert into px.wallet(id, owner, balance) values ($1, $2, $3)",
            INSERT_ROWS
        ]
    );
    assert_eq!(
        wallets(&database).await,
        [
            "1 ada 100 null",
            "2 grace 250 savings",
            "3 lin 5 null",
            "4 lin 5 null",
            "5 lin 5 gift"
        ]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn uniform_wire_amendments_of_rows_one_key_set_find_read_update_in_one_statement() {
    let database = logged_database().await;
    let db = scope(&database).await;
    db.transact(async |tx| {
        let found = tx
            .find(Wire::query("Wallet").is_in("id", [2_i64, 1]))
            .await?;
        assert_eq!(found.len(), 2);
        for row in &found {
            tx.amend(row.edit(|row| {
                row.set("balance", 500_i64);
                row.set("note", "pooled");
            }))
            .await?;
        }
        Ok::<_, AppError>(())
    })
    .await
    .unwrap();
    assert_eq!(
        logged_writes(&database).await,
        ["update px.wallet set balance = $1, note = $2 where id = any(cast($3 as bigint[]))"]
    );
    assert_eq!(
        wallets(&database).await,
        ["1 ada 500 pooled", "2 grace 500 pooled"]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn wire_deletions_of_rows_one_key_set_find_read_delete_in_one_statement() {
    let database = database().await;
    database
        .query("insert into px.wallet (id, owner, balance) values (3, 'lin', 5)")
        .await;
    log_writes(&database, "px.wallet").await;
    let db = scope(&database).await;
    db.transact(async |tx| {
        for row in &tx
            .find(Wire::query("Wallet").is_in("id", [1_i64, 3]))
            .await?
        {
            tx.delete(&row).await?;
        }
        Ok::<_, AppError>(())
    })
    .await
    .unwrap();
    assert_eq!(logged_writes(&database).await, [DELETE_KEYS]);
    assert_eq!(wallets(&database).await, ["2 grace 250 savings"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn typed_writes_collapse_as_wire_writes_do() {
    let database = logged_database().await;
    let db = scope(&database).await;
    db.transact(async |tx| {
        tx.insert(wallet(3, "lin", 5)).await?;
        tx.insert(wallet(4, "kai", 6)).await?;
        let ada = tx.find(Wallet::filter(|w| w.id.eq(1))).one().await?;
        let grace = tx.find(Wallet::filter(|w| w.id.eq(2))).one().await?;
        tx.amend(ada.edit(|w| w.balance.set(7))).await?;
        tx.amend(grace.edit(|w| w.balance.set(7))).await?;
        let lin = tx.find(Wallet::filter(|w| w.id.eq(3))).one().await?;
        let kai = tx.find(Wallet::filter(|w| w.id.eq(4))).one().await?;
        tx.delete(&lin).await?;
        tx.delete(&kai).await?;
        Ok::<_, AppError>(())
    })
    .await
    .unwrap();
    assert_eq!(
        logged_writes(&database).await,
        [
            INSERT_ROWS,
            "update px.wallet set balance = $1 where id = any(cast($2 as bigint[]))",
            DELETE_KEYS
        ]
    );
    assert_eq!(
        wallets(&database).await,
        ["1 ada 7 null", "2 grace 7 savings"]
    );
}

const GROUPED_BALANCES: &str = "update px.wallet t set balance = v.c2 from unnest(cast($1 as \
     bigint[]), cast($2 as bigint[])) with ordinality v(c1, c2, ord) where t.id = v.c1 returning \
     v.ord";

#[tokio::test(flavor = "multi_thread")]
async fn amendments_assigning_different_values_share_one_grouped_effect() {
    let database = logged_database().await;
    let db = scope(&database).await;
    db.transact(async |tx| {
        let wallets = tx.find(Wallet::all()).await?;
        for (wallet, balance) in wallets.iter().zip([7, 8]) {
            tx.amend(wallet.edit(|w| w.balance.set(balance))).await?;
        }
        Ok::<_, AppError>(())
    })
    .await
    .unwrap();
    assert_eq!(logged_writes(&database).await, [GROUPED_BALANCES]);
    assert_eq!(
        wallets(&database).await,
        ["1 ada 7 null", "2 grace 8 savings"]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_run_of_amendments_not_all_assigning_one_value_collapses_no_part_of_itself() {
    let database = database().await;
    database
        .query("insert into px.wallet (id, owner, balance) values (3, 'lin', 5)")
        .await;
    log_writes(&database, "px.wallet").await;
    let db = scope(&database).await;
    db.transact(async |tx| {
        let wallets = tx.find(Wallet::all().order_by(|w| w.id.asc())).await?;
        for (wallet, balance) in wallets.iter().zip([7, 7, 8]) {
            tx.amend(wallet.edit(|w| w.balance.set(balance))).await?;
        }
        Ok::<_, AppError>(())
    })
    .await
    .unwrap();
    assert_eq!(logged_writes(&database).await, [GROUPED_BALANCES]);
    assert_eq!(
        wallets(&database).await,
        ["1 ada 7 null", "2 grace 7 savings", "3 lin 8 null"]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_grouped_effect_holds_each_write_to_its_own_row() {
    let database = logged_database().await;
    database
        .query(
            "create function px.keep_grace() returns trigger language plpgsql as \
             $$ begin if old.id = 2 then return null; end if; return new; end $$; \
             create trigger keep_grace before update on px.wallet \
             for each row execute function px.keep_grace()",
        )
        .await;
    let db = scope(&database).await;
    let outcome = db
        .transact(async |tx| {
            let wallets = tx.find(Wallet::all()).await?;
            for (wallet, balance) in wallets.iter().zip([7, 8]) {
                tx.amend(wallet.edit(|w| w.balance.set(balance))).await?;
            }
            Ok::<_, AppError>(())
        })
        .await;
    let Err(AppError::Parallax(error)) = outcome else {
        panic!("a shortfall fails the commit");
    };
    assert_eq!(
        (error.kind(), error.code()),
        (ErrorKind::Conflict, "missing-target")
    );
    let effect = error.as_write_effect().unwrap();
    assert_eq!(
        effect.keys().collect::<Vec<_>>(),
        [[Value::Int64(2)].as_slice()]
    );
    assert_eq!((effect.expected_rows(), effect.affected_rows()), (1, 0));
    assert_eq!(logged_writes(&database).await, Vec::<String>::new());
    assert_eq!(
        wallets(&database).await,
        ["1 ada 100 null", "2 grace 250 savings"]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn amendments_of_different_members_each_keep_their_own_statement() {
    let database = logged_database().await;
    let db = scope(&database).await;
    db.transact(async |tx| {
        let ada = tx.find(Wallet::filter(|w| w.id.eq(1))).one().await?;
        let grace = tx.find(Wallet::filter(|w| w.id.eq(2))).one().await?;
        tx.amend(ada.edit(|w| w.balance.set(7))).await?;
        tx.amend(grace.edit(|w| w.note.set("spare"))).await?;
        Ok::<_, AppError>(())
    })
    .await
    .unwrap();
    assert_eq!(
        logged_writes(&database).await,
        [
            "update px.wallet set balance = $1 where id = $2",
            "update px.wallet set note = $1 where id = $2"
        ]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn like_insertions_share_one_statement_wherever_their_verbs_admitted_them() {
    let database = logged_database().await;
    let db = scope(&database).await;
    db.transact(async |tx| {
        let ada = tx.find(Wallet::filter(|w| w.id.eq(1))).one().await?;
        let grace = tx.find(Wallet::filter(|w| w.id.eq(2))).one().await?;
        tx.insert(wallet(3, "lin", 5)).await?;
        tx.insert(Reading {
            id: 8,
            flagged: false,
            ratio: 1.0,
            measure: 2.0,
            sensor: None,
            previous: None,
            checked: None,
            drift: None,
            gain: None,
        })
        .await?;
        tx.insert(wallet(4, "kai", 6)).await?;
        tx.amend(ada.edit(|w| w.balance.set(0))).await?;
        tx.delete(&grace).await?;
        tx.insert(wallet(5, "bo", 1)).await?;
        Ok::<_, AppError>(())
    })
    .await
    .unwrap();
    assert_eq!(
        logged_writes(&database).await,
        [
            INSERT_ROWS,
            "update px.wallet set balance = $1 where id = $2",
            DELETE_KEY
        ]
    );
    assert_eq!(
        wallets(&database).await,
        [
            "1 ada 0 null",
            "3 lin 5 null",
            "4 kai 6 null",
            "5 bo 1 null"
        ]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn an_insertion_after_a_pending_deletion_of_its_object_keeps_its_own_statement() {
    let database = logged_database().await;
    let db = scope(&database).await;
    db.transact(async |tx| {
        let ada = tx.find(Wallet::filter(|w| w.id.eq(1))).one().await?;
        tx.delete(&ada).await?;
        tx.insert(Wallet {
            balance: 1,
            ..common::ada()
        })
        .await?;
        tx.insert(wallet(3, "lin", 5)).await?;
        tx.insert(wallet(4, "kai", 6)).await?;
        Ok::<_, AppError>(())
    })
    .await
    .unwrap();
    assert_eq!(
        logged_writes(&database).await,
        [DELETE_KEY, INSERT_ROW, INSERT_ROWS]
    );
    assert_eq!(
        wallets(&database).await,
        [
            "1 ada 1 null",
            "2 grace 250 savings",
            "3 lin 5 null",
            "4 kai 6 null"
        ]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn writes_an_insertion_authorized_each_keep_their_own_statement() {
    let database = logged_database().await;
    let db = scope(&database).await;
    db.transact(async |tx| {
        let lin = tx.insert(wallet(3, "lin", 5)).await?;
        let kai = tx.insert(wallet(4, "kai", 6)).await?;
        tx.find(Wallet::all()).await?;
        tx.amend(lin.edit(|w| w.balance.set(9))).await?;
        tx.amend(kai.edit(|w| w.balance.set(9))).await?;
        Ok::<_, AppError>(())
    })
    .await
    .unwrap();
    assert_eq!(
        logged_writes(&database).await,
        [
            INSERT_ROWS,
            "update px.wallet set balance = $1 where id = $2",
            "update px.wallet set balance = $1 where id = $2"
        ]
    );
    assert_eq!(
        wallets(&database).await,
        [
            "1 ada 100 null",
            "2 grace 250 savings",
            "3 lin 9 null",
            "4 kai 9 null"
        ]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_collapsed_deletion_that_affects_fewer_rows_than_its_keys_is_a_missing_target() {
    let database = logged_database().await;
    database
        .query(
            "create function px.keep_grace() returns trigger language plpgsql as \
             $$ begin if old.id = 2 then return null; end if; return old; end $$; \
             create trigger keep_grace before delete on px.wallet \
             for each row execute function px.keep_grace()",
        )
        .await;
    let db = scope(&database).await;
    let outcome = db
        .transact(async |tx| {
            for row in &tx
                .find(Wire::query("Wallet").is_in("id", [1_i64, 2]))
                .await?
            {
                tx.delete(&row).await?;
            }
            Ok::<_, AppError>(())
        })
        .await;
    let Err(AppError::Parallax(error)) = outcome else {
        panic!("a shortfall fails the commit");
    };
    assert_eq!(
        (error.kind(), error.code()),
        (ErrorKind::Conflict, "missing-target")
    );
    let effect = error.as_write_effect().unwrap();
    assert_eq!(effect.entity().to_string(), "Wallet");
    assert_eq!(
        effect.keys().collect::<Vec<_>>(),
        [[Value::Int64(1)].as_slice(), [Value::Int64(2)].as_slice()]
    );
    assert_eq!((effect.expected_rows(), effect.affected_rows()), (2, 1));
    assert_eq!(
        wallets(&database).await,
        ["1 ada 100 null", "2 grace 250 savings"]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_collapsed_insertion_a_constraint_refuses_stores_none_of_its_rows() {
    let database = logged_database().await;
    let db = scope(&database).await;
    let outcome = db
        .transact(async |tx| {
            tx.insert(wallet(3, "lin", 5)).await?;
            tx.insert(grace()).await?;
            Ok::<_, AppError>(())
        })
        .await;
    let Err(AppError::Parallax(error)) = outcome else {
        panic!("a refused insertion fails the commit");
    };
    assert_eq!(
        error
            .as_database_error()
            .and_then(|detail| detail.native_code()),
        Some("23505")
    );
    assert_eq!(logged_writes(&database).await, Vec::<String>::new());
    assert_eq!(
        wallets(&database).await,
        ["1 ada 100 null", "2 grace 250 savings"]
    );
}
