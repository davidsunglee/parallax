//! Typed closures that read inside value objects and lists: the rows each
//! selects, and the statement form that decides whether an index can
//! serve it.

mod common;

use common::{TestDatabase, binding};
use parallax::prelude::*;
use parallax::{Database, Predicate, ScopedDatabase, TypedQuery};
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
    pub codes: Vec<String>,
}

#[derive(Entity, Debug, Clone, PartialEq)]
#[parallax(table = "patrons")]
#[parallax(one_to_many(purchases: Purchase, join(id = patron_id), order_by(id)))]
pub struct Patron {
    #[parallax(primary_key)]
    pub id: i64,
    pub billing: Address,
    pub shipping: Option<Address>,
    pub tags: Vec<String>,
    pub flags: Vec<bool>,
    pub previous: Vec<Address>,
    pub region: Option<String>,
}

#[derive(Entity, Debug, Clone, PartialEq)]
#[parallax(table = "purchases")]
#[parallax(reverse_of(patron: Patron.purchases))]
pub struct Purchase {
    #[parallax(primary_key)]
    pub id: i64,
    pub patron_id: i64,
}

fn model() -> TypedModel {
    TypedModel::builder()
        .entity::<Patron>()
        .entity::<Purchase>()
        .build()
        .unwrap()
}

fn phone(kind: Option<&str>, number: &str) -> Phone {
    Phone {
        kind: kind.map(str::to_owned),
        number: number.to_owned(),
    }
}

fn address(city: &str, geo: Option<(&str, Option<i32>)>, phones: Vec<Phone>) -> Address {
    Address {
        city: city.to_owned(),
        geo: geo.map(|(country, score)| Geo {
            country: country.to_owned(),
            score,
        }),
        phones,
        codes: Vec::new(),
    }
}

fn strings(values: &[&str]) -> Vec<String> {
    values.iter().map(|&value| value.to_owned()).collect()
}

/// Ada bills to Oslo with two phones, ships nowhere and has moved twice;
/// Bo bills to Bergen with a work phone, ships to Oslo, carries no tag
/// and has no region; Cy bills to Oslo with no phone, ships to Stockholm
/// and once lived where a home phone rang. Each patron made one purchase,
/// numbered as the patron is.
fn patrons() -> [Patron; 3] {
    [
        Patron {
            id: 1,
            billing: Address {
                codes: strings(&["a"]),
                ..address(
                    "Oslo",
                    Some(("NO", Some(7))),
                    vec![phone(Some("home"), "555-0100"), phone(None, "555-0101")],
                )
            },
            shipping: None,
            tags: strings(&["gift", "rush"]),
            flags: vec![true, false],
            previous: vec![
                address("Bergen", None, Vec::new()),
                address("Tromsø", None, Vec::new()),
            ],
            region: Some("north".to_owned()),
        },
        Patron {
            id: 2,
            billing: address("Bergen", None, vec![phone(Some("work"), "555-0200")]),
            shipping: Some(address("Oslo", None, Vec::new())),
            tags: Vec::new(),
            flags: Vec::new(),
            previous: Vec::new(),
            region: None,
        },
        Patron {
            id: 3,
            billing: address("Oslo", Some(("SE", Some(12))), Vec::new()),
            shipping: Some(address("Stockholm", None, Vec::new())),
            tags: strings(&["gift"]),
            flags: vec![true],
            previous: vec![address("Oslo", None, vec![phone(Some("home"), "555-0300")])],
            region: Some("south".to_owned()),
        },
    ]
}

async fn database() -> TestDatabase {
    let database = provisioner().provision(&PINNED_POSTGRES).await;
    database
        .create_tables(model().domain_model(), binding())
        .await;
    database
}

/// A scope over the database's one session, so that the session's last
/// statement is the read just run.
async fn scope(database: &TestDatabase) -> ScopedDatabase {
    let adapter = PostgresAdapter::builder(database.endpoint().max_size(1)).build();
    let db = Database::connect(adapter, model(), binding())
        .await
        .unwrap()
        .using_database_login();
    db.transact(async |tx| {
        for patron in patrons() {
            let id = patron.id;
            tx.insert(patron).await?;
            tx.insert(Purchase { id, patron_id: id }).await?;
        }
        Ok::<_, parallax::Error>(())
    })
    .await
    .unwrap();
    db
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

/// The keys of the patrons `query` finds, and the statement it ran.
async fn found(
    database: &TestDatabase,
    db: &ScopedDatabase,
    query: TypedQuery<Patron>,
) -> (Vec<i64>, String) {
    let snapshot = db.find(query.order_by(|p| p.id.asc())).await.unwrap();
    let ids = snapshot.iter().map(|patron| patron.id).collect();
    (ids, last_statement(database).await)
}

/// The keys of the patrons each predicate selects.
async fn selected(
    database: &TestDatabase,
    db: &ScopedDatabase,
    filters: Vec<fn(&PatronFields) -> Predicate<Patron>>,
) -> Vec<Vec<i64>> {
    let mut selected = Vec::new();
    for filter in filters {
        selected.push(found(database, db, Patron::filter(filter)).await.0);
    }
    selected
}

#[tokio::test(flavor = "multi_thread")]
async fn a_closure_reads_a_value_object_field_through_its_literal_path() {
    let database = database().await;
    let db = scope(&database).await;
    let (ids, sql) = found(
        &database,
        &db,
        Patron::filter(|p| p.billing.city.eq("Oslo")),
    )
    .await;
    assert_eq!(ids, [1, 3]);
    assert!(sql.contains("t0.billing ->> 'city' = $1"), "{sql}");
    let (ids, sql) = found(
        &database,
        &db,
        Patron::filter(|p| p.billing.geo.score.gt(10)),
    )
    .await;
    assert_eq!(ids, [3]);
    assert!(sql.contains("as bigint) > $"), "{sql}");
    assert_eq!(
        selected(
            &database,
            &db,
            vec![|p| p.billing.geo.country.eq("NO"), |p| p
                .shipping
                .city
                .eq("Oslo"),],
        )
        .await,
        [vec![1], vec![2]]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_missing_value_object_leaves_its_fields_unknown_until_presence_is_tested() {
    let database = database().await;
    let db = scope(&database).await;
    assert_eq!(
        selected(
            &database,
            &db,
            vec![
                |p| p.shipping.exists(),
                |p| p.shipping.not_exists(),
                |p| p.shipping.exists().and(p.shipping.city.ne("Oslo")),
                |p| p.shipping.city.ne("Oslo"),
                |p| p.shipping.city.eq("Oslo").not(),
                |p| p.shipping.city.ne("Oslo").or(p.shipping.not_exists()),
                |p| p.billing.geo.country.ne("NO"),
                |p| p.region.ne("north").or(p.region.is_null()),
            ],
        )
        .await,
        [
            vec![2, 3],
            vec![1],
            vec![3],
            vec![3],
            vec![3],
            vec![1, 3],
            vec![3],
            vec![2, 3],
        ]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn an_element_quantifier_contains_its_equalities_and_unnests_the_rest() {
    let database = database().await;
    let db = scope(&database).await;
    let (ids, sql) = found(
        &database,
        &db,
        Patron::filter(|p| {
            p.billing
                .phones
                .any(|phone| phone.kind.eq("home").and(phone.number.eq("555-0100")))
        }),
    )
    .await;
    assert_eq!(ids, [1]);
    assert!(sql.contains("t0.billing -> 'phones' @> cast($"), "{sql}");
    for (query, expected) in [
        (
            Patron::filter(|p| {
                p.billing
                    .phones
                    .any(|phone| phone.kind.eq("home").and(phone.number.starts_with("555")))
            }),
            vec![1],
        ),
        (
            Patron::filter(|p| {
                p.billing
                    .phones
                    .any(|phone| phone.kind.ignoring_case().like("WORK"))
            }),
            vec![2],
        ),
        (
            Patron::filter(|p| {
                p.billing
                    .phones
                    .any(|phone| phone.kind.eq("home").and(phone.kind.eq("work")))
            }),
            vec![],
        ),
    ] {
        let (ids, sql) = found(&database, &db, query).await;
        assert_eq!(ids, expected, "{sql}");
        assert!(sql.contains("jsonb_array_elements("), "{sql}");
        assert!(!sql.contains("@>"), "{sql}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn quantifiers_range_over_value_object_lists_and_nest() {
    let database = database().await;
    let db = scope(&database).await;
    assert_eq!(
        selected(
            &database,
            &db,
            vec![
                |p| p
                    .billing
                    .phones
                    .all(|phone| phone.number.starts_with("555-01")),
                |p| p.billing.phones.none(|phone| phone.kind.eq("home")),
                |p| p.billing.phones.is_empty(),
                |p| p.previous.not_empty(),
                |p| p
                    .previous
                    .any(|at| at.phones.any(|phone| phone.kind.eq("home"))),
                |p| p.previous.all(|at| at.city.ne("Oslo")),
            ],
        )
        .await,
        [
            vec![1, 3],
            vec![2, 3],
            vec![3],
            vec![1, 3],
            vec![3],
            vec![1, 2],
        ]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_scalar_list_quantifier_reads_its_element() {
    let database = database().await;
    let db = scope(&database).await;
    let (ids, sql) = found(
        &database,
        &db,
        Patron::filter(|p| p.tags.any(|tag| tag.eq("gift"))),
    )
    .await;
    assert_eq!(ids, [1, 3]);
    assert!(sql.contains("t0.tags @> cast($"), "{sql}");
    assert_eq!(
        selected(
            &database,
            &db,
            vec![
                |p| p.tags.none(|tag| tag.eq("rush")),
                |p| p.tags.all(|tag| tag.starts_with("g")),
                |p| p.tags.is_empty(),
                |p| p.billing.codes.any(|code| code.eq("a")),
                |p| p.flags.any(|flag| flag.ne(true)),
                |p| p.flags.all(|flag| flag.eq(true)),
            ],
        )
        .await,
        [
            vec![2, 3],
            vec![2, 3],
            vec![2],
            vec![1],
            vec![1],
            vec![2, 3]
        ]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn membership_in_an_empty_list_reads_a_document_field_as_it_reads_a_column() {
    let database = database().await;
    let db = scope(&database).await;
    let none = Vec::<String>::new;
    assert_eq!(
        selected(
            &database,
            &db,
            vec![
                |p| p.billing.city.is_in(Vec::<String>::new()),
                |p| p.billing.city.not_in(Vec::<String>::new()),
                |p| p.billing.geo.country.not_in(Vec::<String>::new()),
                |p| p.tags.any(|tag| tag.not_in(Vec::<String>::new())),
                |p| {
                    p.billing
                        .phones
                        .any(|phone| phone.kind.not_in(Vec::<String>::new()))
                },
            ],
        )
        .await,
        [vec![], vec![1, 2, 3], vec![1, 3], vec![1, 3], vec![1, 2]]
    );
    let (_, sql) = found(
        &database,
        &db,
        Patron::filter(move |p| p.billing.city.is_in(none())),
    )
    .await;
    assert!(sql.contains("is null and null"), "{sql}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_closure_reads_a_related_entity_s_value_objects() {
    let database = database().await;
    let db = scope(&database).await;
    let mut purchases = Vec::new();
    for query in [
        Purchase::filter(|p| p.patron().billing.city.eq("Oslo")),
        Purchase::filter(|p| p.patron().shipping.exists()),
        Purchase::filter(|p| p.patron().tags.any(|tag| tag.eq("rush"))),
        Purchase::filter(|p| p.patron().billing.phones.any(|phone| phone.kind.eq("work"))),
        Purchase::filter(|p| p.patron().exists_where(|patron| patron.shipping.exists())),
    ] {
        let snapshot = db.find(query.order_by(|p| p.id.asc())).await.unwrap();
        purchases.push(
            snapshot
                .iter()
                .map(|purchase| purchase.id)
                .collect::<Vec<_>>(),
        );
    }
    assert_eq!(
        purchases,
        [vec![1, 3], vec![2, 3], vec![1], vec![2], vec![2, 3]]
    );
}
