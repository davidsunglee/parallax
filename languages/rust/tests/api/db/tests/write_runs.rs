//! A flush's unlike updates and deletes of one row each, which go to the
//! server together: what it stores, and which failure it reports.

mod common;

use common::{
    AppError, TestDatabase, adapter, app_failure, binding, eventually, log_writes, logged_writes,
    stored_rows,
};
use parallax::prelude::*;
use parallax::{Database, Error, ErrorKind, RetryPolicy, ScopedDatabase, TransactionContext};
use parallax_fixture_db::{PINNED_POSTGRES, provisioner};

#[derive(Entity, Debug, Clone)]
#[parallax(table = "wr_order", optimistic_locking(version: i32))]
pub struct Order {
    #[parallax(primary_key)]
    pub id: i64,
    pub status: String,
}

#[derive(Entity, Debug, Clone)]
#[parallax(table = "wr_customer")]
#[parallax(index("wr_customer_email", attributes(email), unique))]
pub struct Customer {
    #[parallax(primary_key)]
    pub id: i64,
    pub email: String,
}

#[derive(Entity, Debug, Clone)]
#[parallax(table = "wr_balance", temporality = transaction_time)]
pub struct Balance {
    #[parallax(primary_key)]
    pub id: i64,
    pub amount: i64,
}

fn model() -> TypedModel {
    TypedModel::builder()
        .entity::<Order>()
        .entity::<Customer>()
        .entity::<Balance>()
        .build()
        .unwrap()
}

/// A database holding order 1, customers 1 and 2, and balance 1, current from
/// March 2025 after a milestone that ended in February, and logging each write.
async fn database() -> (TestDatabase, ScopedDatabase) {
    let database = provisioner().provision(&PINNED_POSTGRES).await;
    database
        .create_tables(model().domain_model(), binding())
        .await;
    database
        .query(
            "insert into px.wr_order (id, status, version) values (1, 'open', 1); \
             insert into px.wr_customer (id, email) values (1, 'ada'), (2, 'grace'); \
             insert into px.wr_balance (id, amount, in_z, out_z) values \
             (1, 50, '2025-01-01Z', '2025-02-01Z'), (1, 100, '2025-03-01Z', 'infinity')",
        )
        .await;
    for table in ["wr_order", "wr_customer", "wr_balance"] {
        log_writes(&database, &format!("px.{table}")).await;
    }
    let db = Database::connect(adapter(&database), model(), binding())
        .await
        .unwrap()
        .using_database_login()
        .with_retry_policy(RetryPolicy::new(0));
    (database, db)
}

/// The order, the customers and the balance's current amount, as stored.
async fn stored(database: &TestDatabase) -> Vec<String> {
    stored_rows(
        database,
        "select status from px.wr_order union all \
         (select email from px.wr_customer order by id) union all \
         select cast(amount as text) from px.wr_balance where out_z = 'infinity'",
    )
    .await
}

const UNCHANGED: [&str; 4] = ["open", "ada", "grace", "100"];

/// Reads the order, customer 1 and the balance, calls `meanwhile`, then
/// amends each, the customer's email to `email`.
async fn amend_each(
    tx: &TransactionContext,
    email: &str,
    meanwhile: impl AsyncFn(),
) -> Result<(), Error> {
    let order = tx.find(Order::all()).one().await?;
    let customer = tx.find(Customer::filter(|c| c.id.eq(1))).one().await?;
    let balance = tx.find(Balance::all()).one().await?;
    meanwhile().await;
    tx.amend(order.edit(|o| o.status.set("paid".to_owned())))
        .await?;
    tx.amend(customer.edit(|c| c.email.set(email.to_owned())))
        .await?;
    tx.amend(balance.edit(|b| b.amount.set(70))).await
}

async fn undisturbed() {}

/// How many statements wrote a logged table, those rolled back included.
async fn ran(database: &TestDatabase) -> String {
    let sql = "select case when is_called then last_value else 0 end \
         from px.write_log_position_seq";
    stored_rows(database, sql).await.remove(0)
}

#[tokio::test(flavor = "multi_thread")]
async fn unlike_effects_run_in_order_before_the_successor_and_each_is_stored() {
    let (database, db) = database().await;
    db.transact(async |tx| amend_each(tx, "lovelace", undisturbed).await)
        .await
        .unwrap();
    assert_eq!(
        logged_writes(&database).await,
        [
            "update px.wr_order set status = $1, version = $2 where id = $3 and version = $4",
            "update px.wr_customer set email = $1 where id = $2",
            "update px.wr_balance set out_z = $1 where id = $2 and out_z = $3 and in_z = $4",
            "insert into px.wr_balance(id, amount, in_z, out_z) values ($1, $2, $3, $4)",
        ]
    );
    assert_eq!(stored(&database).await, ["paid", "lovelace", "grace", "70"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_earlier_shortfall_outranks_a_later_statement_s_failure() {
    let (database, db) = database().await;
    let moved_on = async || {
        let moved = "update px.wr_order set version = 2 where id = 1";
        database.query(moved).await;
    };
    let result = db
        .transact(async |tx| Ok::<_, AppError>(amend_each(tx, "grace", moved_on).await?))
        .await;
    assert_eq!(
        app_failure(result),
        (ErrorKind::Conflict, "optimistic-lock-conflict")
    );
    assert_eq!(stored(&database).await, UNCHANGED);
}

#[tokio::test(flavor = "multi_thread")]
async fn statements_behind_a_shortfall_have_run_by_the_time_it_is_enforced() {
    let (database, db) = database().await;
    let moved_on = async || {
        let moved = "update px.wr_order set version = 2 where id = 1; \
             select setval('px.write_log_position_seq', 1, false)";
        database.query(moved).await;
    };
    let failure = db
        .transact(async |tx| amend_each(tx, "lovelace", moved_on).await)
        .await
        .unwrap_err();
    assert_eq!(failure.code(), "optimistic-lock-conflict");
    assert_eq!(ran(&database).await, "3", "but not the insert after them");
    assert_eq!(stored(&database).await, UNCHANGED);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_statement_s_failure_is_the_flush_s_and_nothing_of_the_run_is_stored() {
    let (database, db) = database().await;
    let failure = db
        .transact(async |tx| amend_each(tx, "grace", undisturbed).await)
        .await
        .unwrap_err();
    assert_eq!(
        failure.as_database_error().unwrap().native_code(),
        Some("23505")
    );
    assert!(!failure.is_temporal_overlap());
    assert_eq!(stored(&database).await, UNCHANGED);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_overlap_inside_a_run_is_recognized_against_its_own_statement_s_table() {
    let (database, db) = database().await;
    database
        .query(
            "create function px.reopen() returns trigger language plpgsql as \
             $$ begin new.in_z := '2025-01-15Z'; return new; end $$; \
             create trigger reopen before update on px.wr_balance \
             for each row execute function px.reopen()",
        )
        .await;
    let failure = db
        .transact(async |tx| amend_each(tx, "lovelace", undisturbed).await)
        .await
        .unwrap_err();
    assert_eq!(
        failure.as_database_error().unwrap().native_code(),
        Some("23P01")
    );
    assert!(failure.is_temporal_overlap(), "{failure}");
    assert_eq!(stored(&database).await, UNCHANGED);
}

/// Holds customer 1's row, until the control session rolls back, under a lock
/// that a transaction's reads can share and an update of its unique email
/// cannot.
async fn lock_the_customer(database: &TestDatabase) {
    let locking = "begin; select 1 from px.wr_customer where id = 1 for key share";
    database.query(locking).await;
}

/// Waits until a session waits for a lock the control session holds.
async fn waiting(database: &TestDatabase) {
    eventually("the run waiting for the customer's lock", || async {
        let sql = "select 1 from pg_locks where not granted \
             and pg_backend_pid() = any(pg_blocking_pids(pid))";
        !database.query(sql).await.is_empty()
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_dropped_flush_dooms_its_attempt_and_stores_nothing() {
    let (database, db) = database().await;
    let result = db
        .transact(async |tx| {
            amend_each(tx, "lovelace", async || lock_the_customer(&database).await).await?;
            tokio::select! {
                flushed = tx.find(Order::all()) => panic!("the flush should wait: {flushed:?}"),
                () = waiting(&database) => {}
            }
            database.query("rollback").await;
            Ok::<_, AppError>(())
        })
        .await;
    assert_eq!(
        app_failure(result),
        (ErrorKind::Usage, "attempt-rollback-only")
    );
    assert_eq!(stored(&database).await, UNCHANGED);
    db.transact(async |tx| amend_each(tx, "lovelace", undisturbed).await)
        .await
        .expect("the abandoned connection is replaced");
    assert_eq!(stored(&database).await, ["paid", "lovelace", "grace", "70"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_session_lost_during_a_run_fails_the_flush_and_stores_nothing() {
    let (database, db) = database().await;
    let losing = async {
        waiting(&database).await;
        assert_eq!(database.terminate_sessions().await, 1);
        database.query("rollback").await;
    };
    let transaction = db.transact(async |tx| {
        amend_each(tx, "lovelace", async || lock_the_customer(&database).await).await
    });
    let (result, ()) = tokio::join!(transaction, losing);
    let failure = result.unwrap_err();
    assert_eq!(
        failure.as_database_error().unwrap().native_code(),
        Some("57P01")
    );
    assert_eq!(stored(&database).await, UNCHANGED);
    db.transact(async |tx| amend_each(tx, "lovelace", undisturbed).await)
        .await
        .expect("the lost connection is replaced");
    assert_eq!(stored(&database).await, ["paid", "lovelace", "grace", "70"]);
}
