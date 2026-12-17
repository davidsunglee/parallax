//! A filter inside a document is spelled as an index on it is, so a
//! generic plan of the statement the API runs uses an expression or GIN
//! index created by hand.

mod common;

use common::{TestDatabase, binding, stored_rows};
use parallax::prelude::*;
use parallax::{Database, Predicate, ScopedDatabase};
use parallax_fixture_db::{PINNED_POSTGRES, provisioner};
use parallax_postgres::PostgresAdapter;

#[derive(ValueObject, Debug, Clone, PartialEq)]
pub struct Phone {
    pub kind: Option<String>,
    pub number: String,
}

#[derive(ValueObject, Debug, Clone, PartialEq)]
pub struct Geo {
    pub country: String,
    pub score: Option<i32>,
}

#[derive(ValueObject, Debug, Clone, PartialEq)]
pub struct Address {
    pub city: String,
    pub geo: Option<Geo>,
    pub phones: Vec<Phone>,
}

#[derive(Entity, Debug, Clone, PartialEq)]
#[parallax(table = "patrons")]
pub struct Patron {
    #[parallax(primary_key)]
    pub id: i64,
    pub billing: Address,
    pub tags: Vec<String>,
}

fn model() -> TypedModel {
    TypedModel::builder().entity::<Patron>().build().unwrap()
}

const PATRONS: i32 = 20_000;

/// `PATRONS` patrons, patron `g` billing to city `c<g>` with score `g`, a
/// home phone `n<g>` and the tag `t<g>`, under four indexes: one on the
/// city, one on the cast score, and a GIN index on the phones and on the
/// tags. Every generic plan is forced.
async fn database() -> TestDatabase {
    let database = provisioner().provision(&PINNED_POSTGRES).await;
    database
        .create_tables(model().domain_model(), binding())
        .await;
    database
        .query(&format!(
            "insert into px.patrons (id, billing, tags) \
             select g, jsonb_build_object('city', 'c' || g, \
               'geo', jsonb_build_object('country', 'NO', 'score', g), \
               'phones', jsonb_build_array(jsonb_build_object('kind', 'home', 'number', 'n' || g))), \
             jsonb_build_array('t' || g) \
             from generate_series(1::bigint, {PATRONS}) g; \
             create index patrons_city on px.patrons ((billing ->> 'city')); \
             create index patrons_score on px.patrons \
               ((cast(billing -> 'geo' ->> 'score' as bigint))); \
             create index patrons_phones on px.patrons \
               using gin ((billing -> 'phones') jsonb_path_ops); \
             create index patrons_tags on px.patrons using gin (tags jsonb_path_ops)"
        ))
        .await;
    database.query("vacuum analyze px.patrons").await;
    database
        .query(
            "do $$ begin execute format('alter database %I set plan_cache_mode = \
             force_generic_plan', current_database()); end $$",
        )
        .await;
    database
}

async fn connect(database: &TestDatabase) -> ScopedDatabase {
    let adapter = PostgresAdapter::builder(database.endpoint().max_size(1)).build();
    Database::connect(adapter, model(), binding())
        .await
        .unwrap()
        .using_database_login()
}

/// The statement the database's one adapter session ran last.
async fn last_statement(database: &TestDatabase) -> String {
    database.query("select pg_stat_clear_snapshot()").await;
    database
        .query(
            "select query from pg_stat_activity where datname = current_database() \
             and pid <> pg_backend_pid() and backend_type = 'client backend'",
        )
        .await
        .into_iter()
        .next()
        .and_then(|row| row.into_iter().next().flatten())
        .unwrap()
}

/// The statement `filter` runs, which finds `expected` patrons, and the
/// generic plan of that statement prepared on the control session and run
/// with `arguments`.
async fn generic_plan(
    database: &TestDatabase,
    db: &ScopedDatabase,
    filter: fn(&PatronFields) -> Predicate<Patron>,
    expected: usize,
    arguments: &str,
) -> (String, String) {
    let found = db.find(Patron::filter(filter)).await.unwrap();
    assert_eq!(found.iter().count(), expected);
    let statement = last_statement(database).await;
    database
        .query(&format!(
            "set plan_cache_mode = force_generic_plan; prepare measured as {statement}"
        ))
        .await;
    let plan = stored_rows(
        database,
        &format!("explain (costs off) execute measured({arguments})"),
    )
    .await
    .join("\n");
    database.query("deallocate measured").await;
    println!("{statement}\n{plan}\n");
    (statement, plan)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_generic_plan_of_a_document_filter_uses_the_index_on_its_expression() {
    let database = database().await;
    let db = connect(&database).await;
    for (filter, expected, arguments, spelled, index) in [
        (
            (|p| p.billing.city.eq("c42")) as fn(&PatronFields) -> Predicate<Patron>,
            1,
            "'c42'",
            "t0.billing ->> 'city' = $1",
            "patrons_city",
        ),
        (
            |p| p.billing.geo.score.gt(PATRONS - 5),
            5,
            "19995",
            "cast(t0.billing -> 'geo' ->> 'score' as bigint) > $1",
            "patrons_score",
        ),
        (
            |p| {
                p.billing
                    .phones
                    .any(|phone| phone.kind.eq("home").and(phone.number.eq("n42")))
            },
            1,
            r#"'[{"kind": "home", "number": "n42"}]'"#,
            "t0.billing -> 'phones' @> cast($1 as jsonb)",
            "patrons_phones",
        ),
        (
            |p| p.tags.any(|tag| tag.eq("t42")),
            1,
            r#"'["t42"]'"#,
            "t0.tags @> cast($1 as jsonb)",
            "patrons_tags",
        ),
    ] {
        let (statement, plan) = generic_plan(&database, &db, filter, expected, arguments).await;
        assert!(statement.contains(spelled), "{statement}");
        assert!(plan.contains(index), "{statement}\n{plan}");
        assert!(!plan.contains("Seq Scan"), "{statement}\n{plan}");
    }
}
