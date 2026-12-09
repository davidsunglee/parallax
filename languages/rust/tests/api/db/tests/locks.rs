mod common;

use common::{AppError, TestDatabase, Wallet, database, scope};
use parallax::prelude::*;
use parallax::{ScopedDatabase, Wire};

const NONE: [&str; 0] = [];

/// The lock modes the server holds on each wallet row, read through the
/// control connection.
async fn row_locks(database: &TestDatabase) -> Vec<String> {
    database
        .query("select array_to_string(modes, ',') from pgrowlocks('px.wallet')")
        .await
        .into_iter()
        .filter_map(|row| row.into_iter().next().flatten())
        .collect()
}

async fn locked_database() -> TestDatabase {
    let database = database().await;
    database
        .query("create extension if not exists pgrowlocks")
        .await;
    database
}

/// The row locks held while a writable transaction holds what it found.
async fn locks_in_a_writable_find(database: &TestDatabase, db: &ScopedDatabase) -> Vec<String> {
    db.transact(async |tx| {
        tx.find(Wallet::filter(|w| w.id.eq(1))).one().await?;
        tx.find(Wire::query("Wallet").eq("id", 2_i64)).await?;
        Ok::<_, AppError>(row_locks(database).await)
    })
    .await
    .unwrap()
}

/// The row locks held while a read-only transaction holds what it found. A
/// locking read would fail there, so success proves the read took none.
async fn locks_in_a_read_only_find(database: &TestDatabase, db: &ScopedDatabase) -> Vec<String> {
    db.read_only(async |tx| {
        tx.find(Wallet::filter(|w| w.id.eq(1))).one().await?;
        Ok::<_, AppError>(row_locks(database).await)
    })
    .await
    .unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_writable_find_of_an_unversioned_entity_holds_a_shared_row_lock_until_the_end() {
    let database = locked_database().await;
    let db = scope(&database).await;
    assert_eq!(
        locks_in_a_writable_find(&database, &db).await,
        ["For Share", "For Share"]
    );
    assert_eq!(row_locks(&database).await, NONE);
}

#[tokio::test(flavor = "multi_thread")]
async fn standalone_and_read_only_finds_lock_nothing_after_a_writable_find_warmed_the_cache() {
    let database = locked_database().await;
    let db = scope(&database).await;
    locks_in_a_writable_find(&database, &db).await;
    assert_eq!(locks_in_a_read_only_find(&database, &db).await, NONE);
    db.find(Wallet::filter(|w| w.id.eq(1))).one().await.unwrap();
    assert_eq!(row_locks(&database).await, NONE);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_writable_find_locks_after_unlocked_finds_warmed_the_cache() {
    let database = locked_database().await;
    let db = scope(&database).await;
    db.find(Wallet::filter(|w| w.id.eq(1))).one().await.unwrap();
    assert_eq!(locks_in_a_read_only_find(&database, &db).await, NONE);
    assert_eq!(
        locks_in_a_writable_find(&database, &db).await,
        ["For Share", "For Share"]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_writable_key_set_find_locks_only_the_rows_it_lists() {
    let database = locked_database().await;
    database
        .query("insert into px.wallet (id, owner, balance) values (3, 'lin', 5)")
        .await;
    let db = scope(&database).await;
    let locked = db
        .transact(async |tx| {
            tx.find(Wire::query("Wallet").is_in("id", [3_i64, 1]))
                .await?;
            Ok::<_, AppError>(
                database
                    .query(
                        "select w.id from pgrowlocks('px.wallet') l \
                         join px.wallet w on w.ctid = l.locked_row order by w.id",
                    )
                    .await,
            )
        })
        .await
        .unwrap();
    assert_eq!(locked, [[Some("1".to_owned())], [Some("3".to_owned())]]);
}
