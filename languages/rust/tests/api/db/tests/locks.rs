mod common;

use common::{AppError, TestDatabase, Wallet, database, scope};
use parallax::prelude::*;
use parallax::{Concurrency, Database, ScopedDatabase, Wire};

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

/// A versioned account and the unversioned entries it holds.
#[derive(Entity, Debug, Clone, PartialEq)]
#[parallax(table = "lk_account", optimistic_locking(version: i32))]
#[parallax(one_to_many(entries: Entry, join(id = account_id), order_by(id)))]
pub struct Account {
    #[parallax(primary_key)]
    pub id: i64,
    pub owner: String,
}

#[derive(Entity, Debug, Clone, PartialEq)]
#[parallax(table = "lk_entry")]
pub struct Entry {
    #[parallax(primary_key)]
    pub id: i64,
    pub account_id: i64,
    pub amount: i64,
}

fn ledger_model() -> TypedModel {
    TypedModel::builder()
        .entity::<Account>()
        .entity::<Entry>()
        .build()
        .unwrap()
}

/// Two accounts, each holding entries, and the root reading them.
async fn ledgers() -> (TestDatabase, Database) {
    let database = locked_database().await;
    database
        .create_tables(ledger_model().domain_model(), common::binding())
        .await;
    database
        .query(
            "insert into px.lk_account (id, owner, version) values (1, 'ada', 1), (2, 'grace', 1); \
             insert into px.lk_entry (id, account_id, amount) values \
             (10, 1, 5), (11, 1, 6), (20, 2, 7)",
        )
        .await;
    let db = Database::connect(
        common::adapter(&database),
        ledger_model(),
        common::binding(),
    )
    .await
    .unwrap();
    (database, db)
}

/// The key of each row of `table` a transaction holds a lock on, in key
/// order.
async fn locked_keys(database: &TestDatabase, table: &str) -> Vec<i64> {
    database
        .query(&format!(
            "select t.id from pgrowlocks('px.{table}') l \
             join px.{table} t on t.ctid = l.locked_row order by t.id"
        ))
        .await
        .into_iter()
        .filter_map(|row| row.into_iter().next().flatten())
        .map(|key| key.parse().unwrap())
        .collect()
}

/// The accounts and entries a writable transaction of `db` holds locks on
/// after it reads every account with its entries.
async fn locks_in_a_graph_read(database: &TestDatabase, db: &ScopedDatabase) -> [Vec<i64>; 2] {
    db.transact(async |tx| {
        tx.find(Account::all().include(AccountFields::entries))
            .await?;
        Ok::<_, AppError>([
            locked_keys(database, "lk_account").await,
            locked_keys(database, "lk_entry").await,
        ])
    })
    .await
    .unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_versioned_entity_s_reads_lock_only_under_a_locking_preference() {
    let (database, root) = ledgers().await;
    let optimistic = root.using_database_login();
    let locking = root
        .with_concurrency_preference(Concurrency::Locking)
        .using_database_login();
    assert_eq!(
        locks_in_a_graph_read(&database, &optimistic).await,
        [vec![], vec![10, 11, 20]]
    );
    assert_eq!(
        locks_in_a_graph_read(&database, &locking).await,
        [vec![1, 2], vec![10, 11, 20]]
    );
    assert_eq!(
        locks_in_a_graph_read(&database, &optimistic).await,
        [vec![], vec![10, 11, 20]]
    );
    assert_eq!(
        locked_keys(&database, "lk_account").await,
        Vec::<i64>::new()
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn each_include_level_locks_by_its_own_entity_after_one_flush() {
    let (database, root) = ledgers().await;
    let db = root.using_database_login();
    let (owners, locks) = db
        .transact(async |tx| {
            tx.insert(Account {
                id: 3,
                owner: "lin".to_owned(),
            })
            .await?;
            let accounts = tx
                .find(Account::all().include(AccountFields::entries))
                .await?;
            let mut owners: Vec<_> = accounts.iter().map(|a| a.owner.clone()).collect();
            owners.sort();
            Ok::<_, AppError>((
                owners,
                [
                    locked_keys(&database, "lk_account").await,
                    locked_keys(&database, "lk_entry").await,
                ],
            ))
        })
        .await
        .unwrap();
    assert_eq!(owners, ["ada", "grace", "lin"]);
    assert_eq!(locks, [vec![], vec![10, 11, 20]]);
}

#[tokio::test(flavor = "multi_thread")]
async fn reads_outside_a_writable_attempt_lock_nothing_under_a_locking_root() {
    let (database, root) = ledgers().await;
    let db = root
        .with_concurrency_preference(Concurrency::Locking)
        .using_database_login();
    let read_only = db
        .read_only(async |tx| {
            tx.find(Account::all().include(AccountFields::entries))
                .await?;
            Ok::<_, AppError>(locked_keys(&database, "lk_account").await)
        })
        .await
        .unwrap();
    assert_eq!(read_only, Vec::<i64>::new());
    let owner = db
        .transact(async |tx| {
            let ada = tx.find(Account::filter(|a| a.id.eq(1))).one().await?;
            tx.amend(ada.edit(|a| a.owner.set("ada l"))).await?;
            tx.find(Entry::all()).await?;
            // A scope's read on another connection would wait on the row
            // this attempt updated if it asked for a lock.
            let ada = tokio::time::timeout(
                std::time::Duration::from_secs(10),
                db.find(Account::filter(|a| a.id.eq(1))).one(),
            )
            .await
            .expect("a scope's read takes no lock")?;
            Ok::<_, AppError>(ada.owner.clone())
        })
        .await
        .unwrap();
    assert_eq!(owner, "ada");
}
