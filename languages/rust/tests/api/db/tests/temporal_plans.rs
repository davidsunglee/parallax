mod common;

use common::{TestDatabase, binding, eventually, log_writes, logged_writes, stored_rows};
use parallax::prelude::*;
use parallax::{AsOf, Concurrency, Database, Latest, Timestamp};
use parallax_fixture_db::{PINNED_POSTGRES, provisioner};
use parallax_postgres::PostgresAdapter;

#[derive(Entity, Debug, Clone, PartialEq)]
#[parallax(table = "history_span", temporality = bitemporal)]
pub struct Span {
    #[parallax(primary_key)]
    pub id: i64,
    pub amount: i64,
}

fn model() -> TypedModel {
    TypedModel::builder().entity::<Span>().build().unwrap()
}

const HOT: i64 = 0;
const HOT_CHANGES: i64 = 2_000;
const TYPICAL: i64 = 1;
const TYPICAL_KEYS: i64 = 500;
const TYPICAL_CHANGES: i64 = 50;

fn at(spelled: &str) -> Timestamp {
    spelled.parse().unwrap()
}

/// The Valid-Time instant midway through the segment just before the tail
/// of a key with `changes` changes.
fn recent(changes: i64) -> String {
    format!("timestamptz '2020-01-01Z' + interval '{changes} days' - interval '12 hours'")
}

/// Key `HOT` has `HOT_CHANGES` changes and keys from `TYPICAL` to
/// `TYPICAL_KEYS` have `TYPICAL_CHANGES` each. Change `i`, recorded `i`
/// hours after 2020 began, amends from day `i`: it closes the tail it
/// knew and opens day `i - 1`'s segment at amount `i - 1` and a tail from
/// day `i` at amount `i`. Every generic plan is forced.
async fn database() -> TestDatabase {
    let database = provisioner().provision(&PINNED_POSTGRES).await;
    database
        .create_tables(model().domain_model(), binding())
        .await;
    database
        .query(&format!(
            "with keys (id, changes) as ( \
               select {HOT}::bigint, {HOT_CHANGES}::bigint \
               union all select g, {TYPICAL_CHANGES} \
               from generate_series({TYPICAL}::bigint, {TYPICAL_KEYS}) g), \
             changes as (select id, changes, i from keys, generate_series(1::bigint, changes) i) \
             insert into px.history_span (id, amount, from_z, thru_z, in_z, out_z) \
             select id, i - 1, day(i - 1), 'infinity', hour(i - 1), hour(i) from changes \
             union all select id, i - 1, day(i - 1), day(i), hour(i), 'infinity' from changes \
             union all select id, changes, day(changes), 'infinity', hour(changes), 'infinity' from keys"
        )
        .replace("day(", "timestamptz '2020-01-01Z' + interval '1 day' * (")
        .replace("hour(", "timestamptz '2020-01-01Z' + interval '1 hour' * ("))
        .await;
    database.query("vacuum analyze px.history_span").await;
    database
        .query(
            "do $$ begin execute format('alter database %I set plan_cache_mode = \
             force_generic_plan', current_database()); end $$",
        )
        .await;
    database
}

async fn connect(database: &TestDatabase) -> parallax::ScopedDatabase {
    let adapter = PostgresAdapter::builder(database.endpoint().max_size(1)).build();
    Database::builder(adapter, model(), binding())
        .clock(|| at("2026-01-01T00:00:00Z"))
        .connect()
        .await
        .unwrap()
        .using_database_login()
}

/// The statement the database's one adapter session ran last, or is
/// running while it waits on a lock.
///
/// The server keeps a session's query and state from the first read of
/// `pg_stat_activity` until the control transaction ends, but reads its
/// wait event live, so each call discards that snapshot and a waiting
/// statement must also be the active one.
async fn last_statement(database: &TestDatabase, waiting: bool) -> Option<String> {
    database.query("select pg_stat_clear_snapshot()").await;
    database
        .query(&format!(
            "select query from pg_stat_activity where datname = current_database() \
             and pid <> pg_backend_pid() and backend_type = 'client backend' \
             and (wait_event_type = 'Lock' and state = 'active') is {waiting}"
        ))
        .await
        .into_iter()
        .next()
        .and_then(|row| row.into_iter().next().flatten())
}

/// `statement` prepared on the control session, its generic plan run for
/// `HOT` and then `TYPICAL` with the arguments `arguments` spells, each in
/// a transaction rolled back afterwards: the plan each run shows, once
/// the first two cells of each row `observed` reads before the rollback
/// are what each run `expected`.
async fn generic_plans(
    database: &TestDatabase,
    statement: &str,
    arguments: impl Fn(i64) -> String,
    observed: impl Fn(i64) -> String,
    expected: [&[&str]; 2],
) -> Vec<String> {
    database
        .query(&format!(
            "set plan_cache_mode = force_generic_plan; prepare measured as {statement}"
        ))
        .await;
    let mut plans = Vec::new();
    for (key, expected) in [HOT, TYPICAL].into_iter().zip(expected) {
        database.query("begin").await;
        let plan = stored_rows(
            database,
            &format!(
                "explain (analyze, buffers, costs off, timing off, summary off) \
                 execute measured({})",
                arguments(key)
            ),
        )
        .await
        .join("\n");
        let rows = stored_rows(database, &observed(key))
            .await
            .into_iter()
            .map(|row| row.split(' ').take(2).collect::<Vec<_>>().join(" "))
            .collect::<Vec<_>>();
        database.query("rollback").await;
        println!("{statement}\n  key {key}:\n{plan}\n");
        assert_eq!(rows, expected, "{statement} for key {key}:\n{plan}");
        plans.push(plan);
    }
    database.query("deallocate measured").await;
    plans
}

/// The instant [`recent`] names for `key`.
fn instant(key: i64) -> String {
    recent(if key == HOT {
        HOT_CHANGES
    } else {
        TYPICAL_CHANGES
    })
}

/// The statements the API runs to read `HOT` at Latest and at a recent
/// instant, to cover an amendment from that instant and to close a row:
/// each as the session ran it, once its reads and writes answered.
async fn statements(database: &TestDatabase) -> [String; 4] {
    log_writes(database, "px.history_span").await;
    let hot_recent = at("2025-06-22T12:00:00Z");
    assert_eq!(
        stored_rows(
            database,
            &format!("select {} = '2025-06-22T12:00:00Z'", instant(HOT))
        )
        .await,
        ["t"]
    );
    let db = connect(database).await;
    let (latest, contained) = db
        .transact(async |tx| {
            let latest = tx
                .find(Span::filter(|s| s.id.eq(HOT)).valid_time(Latest))
                .one()
                .await?;
            let latest_sql = last_statement(database, false).await.unwrap();
            let contained = tx
                .find(Span::filter(|s| s.id.eq(HOT)).valid_time(AsOf(hot_recent)))
                .one()
                .await?;
            let contained_sql = last_statement(database, false).await.unwrap();
            assert_eq!(
                (latest.amount, contained.amount),
                (HOT_CHANGES, HOT_CHANGES - 1)
            );
            Ok::<_, parallax::Error>((latest_sql, contained_sql))
        })
        .await
        .unwrap();
    let (coverage, latest_after) = db
        .with_concurrency_preference(Concurrency::Locking)
        .transact(async |tx| {
            let observed = tx
                .find(Span::filter(|s| s.id.eq(HOT)).valid_time(AsOf(hot_recent)))
                .one()
                .await?;
            database.query("begin").await;
            database
                .query(&format!(
                    "select 1 from px.history_span where id = {HOT} \
                     and thru_z = 'infinity' and out_z = 'infinity' for update"
                ))
                .await;
            tx.amend(observed.edit(|s| s.amount.set(99))).await?;
            let watch = async {
                eventually("the coverage read waits on the tail's lock", || async {
                    last_statement(database, true).await.is_some()
                })
                .await;
                let waiting = last_statement(database, true).await.unwrap();
                database.query("commit").await;
                waiting
            };
            let (flushed, coverage) = tokio::join!(
                tx.find(Span::filter(|s| s.id.eq(HOT)).valid_time(Latest))
                    .one(),
                watch
            );
            Ok::<_, parallax::Error>((coverage, flushed?.amount))
        })
        .await
        .unwrap();
    assert_eq!(latest_after, 99);
    let written = logged_writes(database).await;
    let close = written
        .iter()
        .find(|statement| statement.starts_with("update"))
        .unwrap()
        .clone();
    assert_eq!(
        stored_rows(
            database,
            &format!(
                "select amount, thru_z = 'infinity' from px.history_span \
                 where id = {HOT} and out_z = 'infinity' order by from_z desc limit 3"
            )
        )
        .await,
        ["99 t", "1999 f", "1998 f"],
        "the amendment holds from its instant onward and keeps the observed segment before it: \
         {written:?}"
    );
    [latest, contained, coverage, close]
}

#[tokio::test(flavor = "multi_thread")]
async fn reads_and_closes_over_deep_history_answer_through_generic_plans() {
    let database = database().await;
    let [latest, contained, coverage, close] = statements(&database).await;
    let current = |key: i64| {
        format!(
            "select count(*) from px.history_span where id = {key} \
             and thru_z = 'infinity' and out_z = 'infinity'"
        )
    };
    let reread =
        |arguments: fn(i64) -> String| move |key| format!("execute measured({})", arguments(key));
    let latest_arguments = |key: i64| format!("{key}, 'infinity', 'infinity', 2");
    let contained_arguments = |key: i64| format!("{key}, {0}, {0}, 'infinity', 2", instant(key));
    let coverage_arguments = |key: i64| format!("{key}, {}, 'infinity'", instant(key));
    let close_arguments = |key: i64| format!("'2026-06-01Z', {key}, 'infinity', 'infinity'");
    let plans = [
        generic_plans(
            &database,
            &latest,
            latest_arguments,
            reread(latest_arguments),
            [&["0 99"], &["1 50"]],
        )
        .await,
        generic_plans(
            &database,
            &contained,
            contained_arguments,
            reread(contained_arguments),
            [&["0 99"], &["1 49"]],
        )
        .await,
        generic_plans(
            &database,
            &coverage,
            coverage_arguments,
            reread(coverage_arguments),
            [&["0 99"], &["1 49", "1 50"]],
        )
        .await,
        generic_plans(
            &database,
            &close,
            close_arguments,
            current,
            [&["0"], &["0"]],
        )
        .await,
    ];
    assert!(
        plans.iter().flatten().all(|plan| plan.contains("= $")),
        "each plan is generic: {plans:#?}"
    );
}
