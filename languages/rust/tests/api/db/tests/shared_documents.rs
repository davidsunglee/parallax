//! Fields laid out in a shared document: inserted whole, read back as
//! declared, amended by merging the assigned fields, and judged against
//! the document's shape on the way out; and value objects of a family's
//! concrete subtypes in either layout.

mod common;

use common::{
    AppError, adapter, drained_checked, failure, log_writes, logged_writes, store_literal,
};
use parallax::prelude::*;
use parallax::{
    Concurrency, Database, ErrorKind, InvalidRoot, Numeric, RejectedValue, ScopedDatabase,
    StoredValuePathStep, TypedQuery, Value, Version, Wire, WireField, WireValueObjectInput,
};
use parallax_fixture_db::{PINNED_POSTGRES, TestDatabase, provisioner};
use parallax_postgres::PostgresBinding;

#[derive(ValueObject, Debug, Clone, PartialEq)]
pub struct Address {
    pub street: String,
    pub city: Option<String>,
}

#[derive(Entity, Debug, Clone, PartialEq)]
#[parallax(table = "travelers", storage(document(column = "payload")))]
#[parallax(optimistic_locking(version: i32))]
pub struct Traveler {
    #[parallax(primary_key)]
    pub id: i64,
    pub display_name: String,
    pub score: Option<i32>,
    pub note: Option<String>,
    pub address: Option<Address>,
    pub tags: Vec<String>,
}

#[derive(Entity, Debug, Clone, PartialEq)]
#[parallax(table = "payments", storage(document(column = "payload")))]
#[parallax(strategy = table_per_hierarchy, tag(column = "kind"))]
#[parallax(variants(CardPayment, CashPayment))]
pub struct Payment {
    #[parallax(primary_key)]
    pub id: i64,
    pub amount: i64,
}

#[derive(Entity, Debug, Clone, PartialEq)]
#[parallax(tag_value = "card")]
pub struct CardPayment {
    #[parallax(parent)]
    pub payment: Payment,
    pub detail: String,
}

#[derive(Entity, Debug, Clone, PartialEq)]
#[parallax(tag_value = "cash")]
pub struct CashPayment {
    #[parallax(parent)]
    pub payment: Payment,
    #[parallax(numeric(18, 2))]
    pub detail: Numeric,
}

#[derive(Entity, Debug, Clone, PartialEq)]
#[parallax(table = "variant_records", strategy = table_per_hierarchy, tag(column = "kind"))]
#[parallax(variants(Profiled, Plain))]
pub struct Record {
    #[parallax(primary_key)]
    pub id: i64,
}

#[derive(Entity, Debug, Clone, PartialEq)]
#[parallax(tag_value = "profiled")]
pub struct Profiled {
    #[parallax(parent)]
    pub record: Record,
    #[parallax(column = "variantProfile")]
    pub profile: Address,
}

#[derive(Entity, Debug, Clone, PartialEq)]
#[parallax(tag_value = "plain")]
pub struct Plain {
    #[parallax(parent)]
    pub record: Record,
}

#[derive(Entity, Debug, Clone, PartialEq)]
#[parallax(strategy = table_per_concrete_subtype, variants(Book, Pamphlet))]
pub struct Publication {
    #[parallax(primary_key)]
    pub id: i64,
}

#[derive(Entity, Debug, Clone, PartialEq)]
#[parallax(table = "books")]
pub struct Book {
    #[parallax(parent)]
    pub publication: Publication,
    pub annotation: Option<Address>,
}

#[derive(Entity, Debug, Clone, PartialEq)]
#[parallax(table = "pamphlets")]
pub struct Pamphlet {
    #[parallax(parent)]
    pub publication: Publication,
}

#[derive(Entity, Debug, Clone, PartialEq)]
#[parallax(strategy = table_per_concrete_subtype, variants(Flat, Lot))]
#[parallax(storage(document(column = "payload")))]
pub struct Listing {
    #[parallax(primary_key)]
    pub id: i64,
    pub title: String,
}

#[derive(Entity, Debug, Clone, PartialEq)]
#[parallax(table = "flats")]
pub struct Flat {
    #[parallax(parent)]
    pub listing: Listing,
    pub rooms: i32,
}

#[derive(Entity, Debug, Clone, PartialEq)]
#[parallax(table = "lots")]
pub struct Lot {
    #[parallax(parent)]
    pub listing: Listing,
    pub area: Option<i32>,
}

#[derive(ValueObject, Debug, Clone, PartialEq)]
pub struct Badge {
    pub label: String,
}

#[derive(Entity, Debug, Clone, PartialEq)]
#[parallax(table = "members", storage(document(column = "payload")))]
#[parallax(strategy = table_per_hierarchy, tag(column = "kind"))]
#[parallax(variants(Guest, Host))]
#[parallax(many_to_one(sponsor: Traveler, join(sponsor_id = id)))]
pub struct Member {
    #[parallax(primary_key)]
    pub id: i64,
    pub sponsor_id: i64,
}

#[derive(Entity, Debug, Clone, PartialEq)]
#[parallax(tag_value = "guest")]
pub struct Guest {
    #[parallax(parent)]
    pub member: Member,
    pub badge: Option<Badge>,
    pub passes: Vec<String>,
}

#[derive(Entity, Debug, Clone, PartialEq)]
#[parallax(tag_value = "host")]
pub struct Host {
    #[parallax(parent)]
    pub member: Member,
    pub passes: i32,
}

/// Two relationships to one traveler, so that one read fetches its row
/// twice and compares the two observations of it.
#[derive(Entity, Debug, Clone, PartialEq)]
#[parallax(table = "trips")]
#[parallax(many_to_one(driver: Traveler, join(driver_id = id)))]
#[parallax(many_to_one(guide: Traveler, join(guide_id = id)))]
pub struct Trip {
    #[parallax(primary_key)]
    pub id: i64,
    pub driver_id: i64,
    pub guide_id: i64,
}

fn binding() -> PostgresBinding {
    PostgresBinding::default().default_schema("px")
}

fn model() -> TypedModel {
    TypedModel::builder()
        .entity::<Traveler>()
        .entity::<Trip>()
        .entity::<Payment>()
        .entity::<CardPayment>()
        .entity::<CashPayment>()
        .entity::<Record>()
        .entity::<Profiled>()
        .entity::<Plain>()
        .entity::<Publication>()
        .entity::<Book>()
        .entity::<Pamphlet>()
        .entity::<Listing>()
        .entity::<Flat>()
        .entity::<Lot>()
        .entity::<Member>()
        .entity::<Guest>()
        .entity::<Host>()
        .build()
        .unwrap()
}

async fn database() -> TestDatabase {
    let database = provisioner().provision(&PINNED_POSTGRES).await;
    database
        .create_tables(model().domain_model(), binding())
        .await;
    database
}

async fn scope(database: &TestDatabase) -> ScopedDatabase {
    Database::connect(adapter(database), model(), binding())
        .await
        .unwrap()
        .using_database_login()
}

/// Whether the rows of `table`, by key, store in `column` what `expected`
/// spells, each as the server compares documents, none for SQL NULL.
async fn stores(
    database: &TestDatabase,
    table: &str,
    column: &str,
    expected: &[Option<&str>],
) -> bool {
    let expected = expected
        .iter()
        .enumerate()
        .map(|(index, document)| {
            let document = document.map_or_else(|| "null".to_owned(), |text| format!("'{text}'"));
            format!("({}, cast({document} as jsonb))", index + 1)
        })
        .collect::<Vec<_>>()
        .join(", ");
    let agrees = database
        .query(&format!(
            "with expected(ord, document) as (values {expected}), \
             stored(ord, document) as \
             (select row_number() over (order by id), {column} from px.{table}) \
             select coalesce(bool_and(stored.ord is not null and expected.ord is not null \
             and stored.document is not distinct from expected.document), true) \
             from stored full join expected on stored.ord = expected.ord"
        ))
        .await;
    agrees[0][0].as_deref() == Some("t")
}

fn dagny() -> Traveler {
    Traveler {
        id: 6,
        display_name: "Dagny".to_owned(),
        score: None,
        note: Some("window seat".to_owned()),
        address: Some(Address {
            street: "Storgata 1".to_owned(),
            city: None,
        }),
        tags: Vec::new(),
    }
}

fn the_traveler(id: i64) -> TypedQuery<Traveler> {
    Traveler::filter(move |t| t.id.eq(id))
}

#[tokio::test(flavor = "multi_thread")]
async fn a_document_entity_inserts_and_reads_its_fields_through_one_shared_document() {
    let database = database().await;
    let db = scope(&database).await;
    db.transact(async |tx| tx.insert(dagny()).await.map(drop))
        .await
        .unwrap();
    assert!(
        stores(
            &database,
            "travelers",
            "payload",
            &[Some(
                r#"{"displayName": "Dagny", "note": "window seat",
                    "address": {"street": "Storgata 1"}, "tags": []}"#
            )]
        )
        .await
    );
    assert_eq!(*db.find(the_traveler(6)).one().await.unwrap(), dagny());
    let node = db.find(Wire::query("Traveler")).one().await.unwrap();
    let wire = node.to_wire();
    assert_eq!(
        (wire.field("displayName"), wire.field("score")),
        (
            Some(WireField::Scalar(&Value::String("Dagny".to_owned()))),
            Some(WireField::Scalar(&Value::Null))
        )
    );
    let Some(WireField::ValueObject(Some(address))) = wire.field("address") else {
        panic!("{wire:?}")
    };
    assert_eq!(
        (
            wire.get("address"),
            address.get("street"),
            address.field("city")
        ),
        (None, Some(&Value::from("Storgata 1")), None)
    );
    db.transact(async |tx| {
        let traveler = tx.find(Wire::query("Traveler")).one().await?;
        tx.amend(traveler.edit(|t| t.set("address", None::<WireValueObjectInput>)))
            .await?;
        Ok::<_, AppError>(())
    })
    .await
    .unwrap();
    let node = db.find(Wire::query("Traveler")).one().await.unwrap();
    let wire = node.to_wire();
    assert_eq!(
        (wire.field("address"), wire.get("address")),
        (Some(WireField::ValueObject(None)), None)
    );
    assert_eq!(
        serde_json::to_value(&wire).unwrap()["address"],
        serde_json::Value::Null
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn an_amend_merges_the_assigned_fields_and_removes_a_nullable_one_assigned_no_value() {
    let database = database().await;
    let db = scope(&database).await;
    db.transact(async |tx| tx.insert(dagny()).await.map(drop))
        .await
        .unwrap();
    database
        .query("update px.travelers set payload = payload || '{\"legacy\": 7}'")
        .await;
    log_writes(&database, "px.travelers").await;
    db.transact(async |tx| {
        let traveler = tx.find(the_traveler(6)).one().await?;
        tx.amend(traveler.edit(|t| {
            t.display_name.set("Dagny T.");
            t.score.set(Some(21));
            t.note.set(None);
        }))
        .await?;
        let traveler = tx.find(the_traveler(6)).one().await?;
        tx.amend(traveler.edit(|t| t.tags.set(vec!["rail".to_owned()])))
            .await?;
        Ok::<_, AppError>(())
    })
    .await
    .unwrap();
    assert_eq!(
        logged_writes(&database).await,
        [
            "update px.travelers set payload = (payload - cast($1 as text[])) \
             || cast($2 as jsonb), version = $3 where id = $4 and version = $5",
            "update px.travelers set payload = payload || cast($1 as jsonb), version = $2 \
             where id = $3 and version = $4",
        ]
    );
    assert!(
        stores(
            &database,
            "travelers",
            "payload",
            &[Some(
                r#"{"displayName": "Dagny T.", "score": 21, "address": {"street": "Storgata 1"},
                    "tags": ["rail"], "legacy": 7}"#
            )]
        )
        .await
    );
    assert_eq!(
        *db.find(the_traveler(6)).one().await.unwrap(),
        Traveler {
            display_name: "Dagny T.".to_owned(),
            score: Some(21),
            note: None,
            tags: vec!["rail".to_owned()],
            ..dagny()
        }
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn like_amends_of_several_rows_merge_in_one_grouped_statement() {
    let database = database().await;
    let db = scope(&database).await;
    db.transact(async |tx| {
        tx.insert(dagny()).await?;
        tx.insert(Traveler { id: 7, ..dagny() }).await.map(drop)
    })
    .await
    .unwrap();
    log_writes(&database, "px.travelers").await;
    db.transact(async |tx| {
        for traveler in &tx.find(Traveler::all()).await? {
            tx.amend(traveler.edit(|t| {
                t.note.set(None);
                t.score.set(Some(30));
            }))
            .await?;
        }
        Ok::<_, AppError>(())
    })
    .await
    .unwrap();
    let logged = logged_writes(&database).await;
    assert_eq!(logged.len(), 1, "{logged:?}");
    assert!(
        logged[0].starts_with(
            "update px.travelers t set payload = (t.payload - cast($1 as text[])) || v.c4, \
             version = v.c3 from unnest("
        ),
        "{logged:?}"
    );
    assert!(
        stores(
            &database,
            "travelers",
            "payload - 'address'",
            &[
                Some(r#"{"displayName": "Dagny", "score": 30, "tags": []}"#),
                Some(r#"{"displayName": "Dagny", "score": 30, "tags": []}"#)
            ]
        )
        .await
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_checked_read_reports_each_invalid_field_of_a_shared_document_at_its_path() {
    let database = database().await;
    let db = scope(&database).await;
    db.transact(async |tx| {
        tx.insert(dagny()).await?;
        tx.insert(Traveler { id: 7, ..dagny() }).await.map(drop)
    })
    .await
    .unwrap();
    database
        .query(
            "update px.travelers set payload = '{\"displayName\": 5, \
             \"address\": {\"city\": \"Oslo\"}, \"tags\": [\"a\", 2]}' where id = 7",
        )
        .await;
    let checked = db
        .find(Traveler::all().order_by(|t| t.id.asc()))
        .checked()
        .await
        .unwrap();
    assert_eq!(*checked.get(0).unwrap().unwrap(), dagny());
    let invalid = checked.get(1).unwrap().unwrap_err();
    let field = |name: &str| StoredValuePathStep::Field(name.into());
    let found: Vec<_> = invalid
        .issues()
        .iter()
        .map(|issue| {
            (
                issue.code(),
                issue.field().unwrap(),
                issue.path().to_vec(),
                issue.rejected_value(),
            )
        })
        .collect();
    assert_eq!(
        found,
        [
            (
                "stored-data-leaf-undecodable",
                "displayName",
                vec![],
                Some(RejectedValue::Json("5"))
            ),
            (
                "stored-data-leaf-undecodable",
                "tags",
                vec![field("tags"), StoredValuePathStep::Index(1)],
                Some(RejectedValue::Json("2"))
            ),
            (
                "stored-data-required-member-absent",
                "address.street",
                vec![field("address"), field("street")],
                Some(RejectedValue::MissingField)
            ),
        ]
    );
    assert_eq!(
        failure(db.find(Traveler::all()).await),
        (ErrorKind::InvalidData, "stored-data-leaf-undecodable")
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_checked_read_reports_a_missing_or_null_scalar_of_a_shared_document_as_its_null() {
    let database = database().await;
    let db = scope(&database).await;
    db.transact(async |tx| {
        tx.insert(dagny()).await?;
        tx.insert(Traveler { id: 7, ..dagny() }).await.map(drop)
    })
    .await
    .unwrap();
    database
        .query(
            "update px.travelers set payload = payload - 'displayName' where id = 6; \
             update px.travelers set payload = payload || '{\"displayName\": null}' where id = 7",
        )
        .await;
    let checked = db
        .find(Traveler::all().order_by(|t| t.id.asc()))
        .checked()
        .await
        .unwrap();
    let invalid: Vec<_> = (0..2)
        .map(|root| checked.get(root).unwrap().unwrap_err())
        .collect();
    let found: Vec<_> = invalid
        .iter()
        .flat_map(InvalidRoot::issues)
        .map(|issue| {
            (
                issue.code(),
                issue.field().unwrap(),
                issue.path().to_vec(),
                issue.rejected_value(),
            )
        })
        .collect();
    assert_eq!(
        found,
        [
            (
                "stored-data-attribute-null",
                "displayName",
                vec![],
                Some(RejectedValue::MissingField)
            ),
            (
                "stored-data-attribute-null",
                "displayName",
                vec![],
                Some(RejectedValue::Scalar(&Value::Null))
            ),
        ]
    );
    assert_eq!(
        failure(db.find(Traveler::all()).await),
        (ErrorKind::InvalidData, "stored-data-attribute-null")
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_row_two_relationships_reach_is_compared_by_each_field_its_document_holds() {
    let database = database().await;
    let db = scope(&database).await;
    db.transact(async |tx| {
        tx.insert(dagny()).await?;
        tx.insert(Trip {
            id: 10,
            driver_id: 6,
            guide_id: 6,
        })
        .await
        .map(drop)
    })
    .await
    .unwrap();
    database
        .query("update px.travelers set payload = payload || '{\"legacy\": 7}'")
        .await;
    let trip = db
        .find(
            Trip::all()
                .include(TripFields::driver)
                .include(TripFields::guide),
        )
        .one()
        .await
        .unwrap();
    assert_eq!(*trip.driver().unwrap().unwrap(), dagny());
    assert_eq!(*trip.guide().unwrap().unwrap(), dagny());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_shared_column_holding_no_object_is_refused_as_an_unreadable_cell() {
    let database = database().await;
    let db = scope(&database).await;
    db.transact(async |tx| tx.insert(dagny()).await.map(drop))
        .await
        .unwrap();
    let check = database
        .query(
            "select conname from pg_constraint \
             where conrelid = 'px.travelers'::regclass and contype = 'c'",
        )
        .await;
    let check = check[0][0].as_deref().unwrap();
    database
        .query(&format!(
            "alter table px.travelers drop constraint {check}; \
             update px.travelers set payload = '[]'"
        ))
        .await;
    let error = db.find(Traveler::all()).await.unwrap_err();
    assert!(error.to_string().contains("no JSON object"), "{error}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_locking_stated_write_judges_the_attributes_its_shared_document_holds_and_no_value_object()
 {
    let database = database().await;
    let db = scope(&database).await;
    db.transact(async |tx| {
        tx.insert(dagny()).await?;
        tx.insert(Traveler { id: 7, ..dagny() }).await?;
        tx.insert(Traveler { id: 8, ..dagny() }).await.map(drop)
    })
    .await
    .unwrap();
    let check = database
        .query(
            "select conname from pg_constraint \
             where conrelid = 'px.travelers'::regclass and contype = 'c'",
        )
        .await;
    let check = check[0][0].as_deref().unwrap();
    database
        .query(&format!(
            "alter table px.travelers drop constraint {check}; \
             update px.travelers set payload = payload || '{{\"address\": 7}}' where id = 6; \
             update px.travelers set payload = payload || '{{\"displayName\": 5}}' where id = 7; \
             update px.travelers set payload = '[]' where id = 8"
        ))
        .await;
    let locking = db.with_concurrency_preference(Concurrency::Locking);
    let version: Version = "1".parse().unwrap();
    let renamed = |id| {
        let locking = locking.clone();
        async move {
            locking
                .transact(async |tx| {
                    tx.amend(Traveler::if_version(id, version).edit(|t| t.note.set(None)))
                        .await
                })
                .await
        }
    };
    renamed(6).await.unwrap();
    assert_eq!(
        failure(renamed(7).await),
        (ErrorKind::InvalidData, "stored-data-leaf-undecodable")
    );
    let error = renamed(8).await.unwrap_err();
    assert!(error.to_string().contains("no JSON object"), "{error}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_filter_and_a_sort_read_a_field_a_document_holds_where_it_is_stored() {
    let database = database().await;
    let db = scope(&database).await;
    let scored = |id, name: &str, score| Traveler {
        id,
        display_name: name.to_owned(),
        score,
        ..dagny()
    };
    db.transact(async |tx| {
        tx.insert(scored(1, "Ann", Some(9))).await?;
        tx.insert(scored(2, "Bo", None)).await?;
        tx.insert(scored(3, "Cy", Some(10))).await?;
        tx.insert(CardPayment {
            payment: Payment { id: 1, amount: 5 },
            detail: "4242".to_owned(),
        })
        .await?;
        tx.insert(CashPayment {
            payment: Payment { id: 2, amount: 7 },
            detail: "12.5".parse().unwrap(),
        })
        .await
        .map(drop)
    })
    .await
    .unwrap();
    let named = db
        .find(Traveler::filter(|t| t.display_name.eq("Bo")))
        .one()
        .await
        .unwrap();
    assert_eq!(named.id, 2);
    let by_score: Vec<i64> = db
        .find(Traveler::all().order_by(|t| t.score.desc()))
        .await
        .unwrap()
        .iter()
        .map(|traveler| traveler.id)
        .collect();
    assert_eq!(
        by_score,
        [3, 1, 2],
        "10 sorts above 9 as a number, not text"
    );
    let paid = db
        .find(Payment::filter(|p| p.amount.eq(7)))
        .one()
        .await
        .unwrap();
    assert_eq!(paid.id, 2);
}

/// The keys of the roots a checked stream of `query` delivers page by
/// page, an invalid root as `None`, once the stream ends without error.
async fn streamed<T: Entity>(
    db: &ScopedDatabase,
    query: TypedQuery<T>,
    key: impl Fn(&T) -> i64,
) -> Vec<Option<i64>> {
    let (roots, ended) = drained_checked(&mut db.stream(query).page_size(1).checked()).await;
    assert!(ended.is_none(), "{ended:?}");
    roots
        .iter()
        .map(|root| root.as_ref().ok().map(|node| key(node)))
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_stream_sorted_by_a_document_field_continues_past_a_root_it_cannot_decode() {
    let database = database().await;
    let db = scope(&database).await;
    db.transact(async |tx| {
        for (id, name) in [(1, "Bo"), (2, "Cy"), (3, "Di")] {
            tx.insert(Traveler {
                id,
                display_name: name.to_owned(),
                ..dagny()
            })
            .await?;
        }
        for (id, detail) in [(4, "10.25"), (5, "7.50"), (6, "8.00")] {
            tx.insert(CashPayment {
                payment: Payment { id, amount: 1 },
                detail: detail.parse().unwrap(),
            })
            .await?;
        }
        Ok::<_, parallax::Error>(())
    })
    .await
    .unwrap();
    store_literal(
        &database,
        "travelers",
        "payload",
        3,
        "jsonb_set(payload, '{displayName}', '1')",
    )
    .await;
    store_literal(
        &database,
        "payments",
        "payload",
        4,
        r#"jsonb_set(payload, '{detail}', '"1.500"')"#,
    )
    .await;
    assert_eq!(
        streamed(
            &db,
            Traveler::all().order_by(|t| t.display_name.asc()),
            |traveler| traveler.id
        )
        .await,
        [None, Some(1), Some(2)],
        "the number 1, read as text, sorts first"
    );
    assert_eq!(
        streamed(
            &db,
            CashPayment::all().order_by(|c| c.detail.asc()),
            |cash| cash.payment.id
        )
        .await,
        [None, Some(5), Some(6)],
        "1.500 casts to 1.50, the smallest amount, and no decoding admits it"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn siblings_of_a_shared_table_read_one_key_by_their_own_shapes() {
    let database = database().await;
    let db = scope(&database).await;
    db.transact(async |tx| {
        tx.insert(CardPayment {
            payment: Payment { id: 1, amount: 5 },
            detail: "4242".to_owned(),
        })
        .await?;
        tx.insert(CashPayment {
            payment: Payment { id: 2, amount: 7 },
            detail: "12.5".parse().unwrap(),
        })
        .await
        .map(drop)
    })
    .await
    .unwrap();
    assert!(
        stores(
            &database,
            "payments",
            "payload",
            &[
                Some(r#"{"amount": 5, "detail": "4242"}"#),
                Some(r#"{"amount": 7, "detail": "12.50"}"#)
            ]
        )
        .await
    );
    db.transact(async |tx| {
        let cash = tx.find(CashPayment::all()).one().await?;
        tx.amend(cash.edit(|c| c.detail.set("3".parse::<Numeric>().unwrap())))
            .await?;
        Ok::<_, AppError>(())
    })
    .await
    .unwrap();
    let payments = db
        .find(Payment::all().order_by(|p| p.id.asc()))
        .await
        .unwrap();
    let details: Vec<String> = payments
        .iter()
        .map(|payment| match payment.variant() {
            PaymentVariant::CardPayment(card) => format!("card {}", card.detail),
            PaymentVariant::CashPayment(cash) => format!("cash {}", cash.detail),
        })
        .collect();
    assert_eq!(details, ["card 4242", "cash 3.00"]);
}

fn home() -> Address {
    Address {
        street: "Storgata 1".to_owned(),
        city: Some("Oslo".to_owned()),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_hierarchy_keeps_an_occurrence_in_its_renamed_column_and_a_sibling_leaves_it_null() {
    let database = database().await;
    let db = scope(&database).await;
    db.transact(async |tx| {
        tx.insert(Profiled {
            record: Record { id: 1 },
            profile: home(),
        })
        .await?;
        tx.insert(Plain {
            record: Record { id: 2 },
        })
        .await
        .map(drop)
    })
    .await
    .unwrap();
    db.transact(async |tx| {
        let profiled = tx.find(Profiled::all()).one().await?;
        tx.amend(profiled.edit(|p| {
            p.profile.set(Address {
                city: None,
                ..home()
            });
        }))
        .await?;
        Ok::<_, AppError>(())
    })
    .await
    .unwrap();
    assert!(
        stores(
            &database,
            "variant_records",
            "\"variantProfile\"",
            &[Some(r#"{"street": "Storgata 1"}"#), None]
        )
        .await
    );
    let records = db
        .find(Record::all().order_by(|r| r.id.asc()))
        .await
        .unwrap();
    let read: Vec<Option<Address>> = records
        .iter()
        .map(|record| match record.variant() {
            RecordVariant::Profiled(profiled) => Some(profiled.profile.clone()),
            RecordVariant::Plain(_) => None,
        })
        .collect();
    assert_eq!(
        read,
        [
            Some(Address {
                city: None,
                ..home()
            }),
            None
        ]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_concrete_table_family_reads_an_occurrence_beside_a_sibling_without_it() {
    let database = database().await;
    let db = scope(&database).await;
    db.transact(async |tx| {
        tx.insert(Book {
            publication: Publication { id: 1 },
            annotation: None,
        })
        .await?;
        tx.insert(Pamphlet {
            publication: Publication { id: 2 },
        })
        .await
        .map(drop)
    })
    .await
    .unwrap();
    db.transact(async |tx| {
        let book = tx.find(Book::all()).one().await?;
        tx.amend(book.edit(|b| b.annotation.set(Some(home()))))
            .await?;
        Ok::<_, AppError>(())
    })
    .await
    .unwrap();
    let publications = db
        .find(Publication::all().order_by(|p| p.id.asc()))
        .await
        .unwrap();
    let read: Vec<String> = publications
        .iter()
        .map(|publication| match publication.variant() {
            PublicationVariant::Book(book) => format!("book {:?}", book.annotation),
            PublicationVariant::Pamphlet(pamphlet) => format!("pamphlet {}", pamphlet.id),
        })
        .collect();
    assert_eq!(
        read,
        [format!("book {:?}", Some(home())), "pamphlet 2".to_owned()]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_concrete_table_family_lays_each_concrete_s_fields_out_in_its_own_document() {
    let database = database().await;
    let db = scope(&database).await;
    db.transact(async |tx| {
        tx.insert(Flat {
            listing: Listing {
                id: 1,
                title: "attic".to_owned(),
            },
            rooms: 2,
        })
        .await?;
        tx.insert(Lot {
            listing: Listing {
                id: 2,
                title: "meadow".to_owned(),
            },
            area: Some(900),
        })
        .await
        .map(drop)
    })
    .await
    .unwrap();
    db.transact(async |tx| {
        let lot = tx.find(Lot::all()).one().await?;
        tx.amend(lot.edit(|l| l.area.set(None))).await?;
        Ok::<_, AppError>(())
    })
    .await
    .unwrap();
    assert!(
        stores(
            &database,
            "flats",
            "payload",
            &[Some(r#"{"title": "attic", "rooms": 2}"#)]
        )
        .await
    );
    assert!(
        stores(
            &database,
            "lots",
            "payload",
            &[Some(r#"{"title": "meadow"}"#)]
        )
        .await
    );
    let listings = db
        .find(Listing::all().order_by(|l| l.id.asc()))
        .await
        .unwrap();
    let read: Vec<String> = listings
        .iter()
        .map(|listing| match listing.variant() {
            ListingVariant::Flat(flat) => format!("{} with {} rooms", flat.title, flat.rooms),
            ListingVariant::Lot(lot) => format!("{} of {:?}", lot.title, lot.area),
        })
        .collect();
    assert_eq!(read, ["attic with 2 rooms", "meadow of None"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_read_of_a_variant_s_own_document_fields_reads_only_that_variant_s_rows() {
    let database = database().await;
    let db = scope(&database).await;
    let guest = |id, sponsor_id, badge: Option<&str>, passes: &[&str]| Guest {
        member: Member { id, sponsor_id },
        badge: badge.map(|label| Badge {
            label: label.to_owned(),
        }),
        passes: passes.iter().map(|&pass| pass.to_owned()).collect(),
    };
    db.transact(async |tx| {
        tx.insert(Traveler {
            tags: vec!["patron".to_owned()],
            ..dagny()
        })
        .await?;
        tx.insert(Traveler {
            id: 7,
            display_name: "Hugo".to_owned(),
            ..dagny()
        })
        .await?;
        for member in [
            guest(1, 6, Some("gold"), &["vip", "day"]),
            guest(2, 7, Some("gold"), &["vip"]),
            guest(3, 6, None, &["vip"]),
            guest(4, 6, Some("gold"), &["day"]),
            guest(5, 6, Some("gold"), &["vip"]),
        ] {
            tx.insert(member).await?;
        }
        tx.insert(Host {
            member: Member {
                id: 9,
                sponsor_id: 6,
            },
            passes: 3,
        })
        .await
        .map(drop)
    })
    .await
    .unwrap();
    let query = || {
        Guest::filter(|g| {
            g.badge
                .exists()
                .and(g.passes.any(|pass| pass.starts_with("v")))
                .and(g.member.sponsor().display_name.eq("Dagny"))
                .and(g.member.sponsor().tags.any(|tag| tag.eq("patron")))
        })
        .order_by(|g| g.member.id.asc())
    };
    let found = db.find(query()).await.unwrap();
    let ids: Vec<i64> = found.iter().map(|guest| guest.member.id).collect();
    assert_eq!(ids, [1, 5]);
    let streamed = db
        .with_concurrency_preference(Concurrency::Locking)
        .transact(async |tx| {
            let mut stream = tx.stream(query()).page_size(1);
            let mut streamed = Vec::new();
            while let Some(guest) = stream.try_next().await? {
                streamed.push(guest.member.id);
            }
            Ok::<_, AppError>(streamed)
        })
        .await
        .unwrap();
    assert_eq!(
        streamed,
        [1, 5],
        "each page locks the variant's rows past the last"
    );
}
