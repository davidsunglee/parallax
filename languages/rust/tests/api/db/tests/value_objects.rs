//! Value objects and scalar collections stored in columns of their own:
//! written whole, read back as declared, and judged against their shape
//! on the way in and on the way out.

mod common;

use common::{AppError, adapter, failure, log_writes, logged_writes};
use parallax::prelude::*;
use parallax::{
    Database, ErrorKind, Numeric, RejectedValue, ScopedDatabase, StoredDataIssue,
    StoredValuePathStep, TypedQuery, Value, Wire, WireField,
};
use parallax_fixture_db::{PINNED_POSTGRES, TestDatabase, provisioner};
use parallax_postgres::PostgresBinding;
use serde_json::json;

#[derive(ValueObject, Debug, Clone, PartialEq)]
pub struct Phone {
    pub kind: Option<String>,
    pub number: String,
}

#[derive(ValueObject, Debug, Clone, PartialEq)]
pub struct Geo {
    pub lat: f64,
    pub lon: f64,
}

/// A nested value object declared between its scalars, so the struct's
/// order differs from the document's.
#[derive(ValueObject, Debug, Clone, PartialEq)]
pub struct Address {
    pub street: String,
    pub geo: Option<Geo>,
    pub city: String,
    pub phones: Vec<Phone>,
    #[parallax(numeric(9, 2))]
    pub fee: Option<Numeric>,
    pub opens: Option<jiff::civil::Time>,
}

#[derive(Entity, Debug, Clone, PartialEq)]
#[parallax(table = "customers")]
#[parallax(one_to_many(orders: Order, join(id = customer_id), order_by(id)))]
pub struct Customer {
    #[parallax(primary_key)]
    pub id: i64,
    pub billing: Address,
    pub name: String,
    pub shipping: Option<Address>,
    pub tags: Vec<String>,
    pub previous: Vec<Address>,
}

#[derive(Entity, Debug, Clone, PartialEq)]
#[parallax(table = "customer_orders")]
#[parallax(reverse_of(customer: Customer.orders))]
pub struct Order {
    #[parallax(primary_key)]
    pub id: i64,
    pub customer_id: i64,
}

#[derive(Entity, Debug, Clone, PartialEq)]
#[parallax(table = "branches")]
pub struct Branch {
    #[parallax(primary_key)]
    pub id: i64,
    pub address: Address,
}

/// Two relationships to one entity, so that one read fetches a branch
/// twice and compares the two observations of its row.
#[derive(Entity, Debug, Clone, PartialEq)]
#[parallax(table = "transfers")]
#[parallax(many_to_one(source: Branch, join(source_id = id)))]
#[parallax(many_to_one(target: Branch, join(target_id = id)))]
pub struct Transfer {
    #[parallax(primary_key)]
    pub id: i64,
    pub source_id: i64,
    pub target_id: i64,
}

fn binding() -> PostgresBinding {
    PostgresBinding::default().default_schema("px")
}

fn model() -> TypedModel {
    TypedModel::builder()
        .entity::<Customer>()
        .entity::<Order>()
        .entity::<Branch>()
        .entity::<Transfer>()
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

fn oslo() -> Address {
    Address {
        street: "Karl Johans gate 1".to_owned(),
        geo: Some(Geo {
            lat: 59.9139,
            lon: 10.7522,
        }),
        city: "Oslo".to_owned(),
        phones: vec![
            Phone {
                kind: Some("home".to_owned()),
                number: "555-0100".to_owned(),
            },
            Phone {
                kind: None,
                number: "555-0101".to_owned(),
            },
        ],
        fee: Some("7".parse().unwrap()),
        opens: Some(jiff::civil::time(9, 30, 0, 0)),
    }
}

fn bare(city: &str) -> Address {
    Address {
        street: "1 Main St".to_owned(),
        geo: None,
        city: city.to_owned(),
        phones: Vec::new(),
        fee: None,
        opens: None,
    }
}

fn ada() -> Customer {
    Customer {
        id: 1,
        billing: oslo(),
        name: "Ada".to_owned(),
        shipping: None,
        tags: vec!["gift".to_owned(), "rush".to_owned()],
        previous: vec![bare("Bergen"), bare("Tromsø")],
    }
}

async fn stored(database: &TestDatabase, columns: &str) -> Vec<Option<String>> {
    database
        .query(&format!("select {columns} from px.customers order by id"))
        .await
        .into_iter()
        .flatten()
        .collect()
}

fn the_customer(id: i64) -> TypedQuery<Customer> {
    Customer::filter(move |c| c.id.eq(id))
}

#[tokio::test(flavor = "multi_thread")]
async fn a_typed_struct_round_trips_its_value_objects_and_collections() {
    let database = database().await;
    let db = scope(&database).await;
    db.transact(async |tx| tx.insert(ada()).await.map(drop))
        .await
        .unwrap();
    assert_eq!(*db.find(the_customer(1)).one().await.unwrap(), ada());
    assert_eq!(
        stored(
            &database,
            "billing -> 'fee', billing ? 'geo', billing -> 'phones' -> 1 ? 'kind', \
             shipping is null, tags, jsonb_array_length(previous), previous -> 0 -> 'phones'"
        )
        .await,
        [
            Some(r#""7.00""#.to_owned()),
            Some("t".to_owned()),
            Some("f".to_owned()),
            Some("t".to_owned()),
            Some(r#"["gift", "rush"]"#.to_owned()),
            Some("2".to_owned()),
            Some("[]".to_owned()),
        ]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn wire_reads_a_value_object_with_no_value_as_none_and_omits_its_fields_with_no_value() {
    let database = database().await;
    let db = scope(&database).await;
    db.transact(async |tx| tx.insert(ada()).await.map(drop))
        .await
        .unwrap();
    database
        .query(
            "update px.customers set billing = billing || '{\"legacy\": {\"since\": 1999}}', \
             previous = '[{\"street\": \"s\", \"city\": \"c\", \"x\": 1}]'",
        )
        .await;
    let node = db
        .find(Wire::query("Customer").eq("id", 1_i64))
        .one()
        .await
        .unwrap();
    let wire = node.to_wire();
    let Some(WireField::ValueObject(Some(billing))) = wire.field("billing") else {
        panic!("{wire:?}")
    };
    assert_eq!(wire.get("billing"), None);
    assert_eq!(billing.get("city"), Some(&Value::from("Oslo")));
    assert_eq!(
        billing.get("fee"),
        Some(&Value::Numeric("7.00".parse().unwrap()))
    );
    assert_eq!(billing.get("legacy"), None);
    assert_eq!(billing.get("cty"), None);
    assert_eq!(billing.get("phones"), None);
    let Some(WireField::ValueObjects(phones)) = billing.field("phones") else {
        panic!("{billing:?}")
    };
    assert_eq!(phones.get(1).unwrap().field("kind"), None);
    assert_eq!(
        phones
            .get(1)
            .unwrap()
            .iter()
            .map(|(name, _)| name)
            .collect::<Vec<_>>(),
        ["number"]
    );
    assert_eq!(
        (phones.len(), phones.is_empty(), format!("{phones:?}")),
        (
            2,
            false,
            r#"[{"kind": Scalar(String("home")), "number": Scalar(String("555-0100"))}, {"number": Scalar(String("555-0101"))}]"#.to_owned()
        )
    );
    assert_eq!(
        (wire.field("shipping"), wire.get("shipping")),
        (Some(WireField::ValueObject(None)), None)
    );
    let Some(WireField::ValueObjects(previous)) = wire.field("previous") else {
        panic!("{wire:?}")
    };
    assert_eq!(previous.get(0).unwrap().field("geo"), None);
    assert_eq!(
        wire.field("tags"),
        Some(WireField::Scalars(&[
            Value::from("gift"),
            Value::from("rush")
        ]))
    );
    assert_eq!(
        serde_json::to_value(&wire).unwrap(),
        json!({
            "id": 1,
            "name": "Ada",
            "tags": ["gift", "rush"],
            "billing": {
                "street": "Karl Johans gate 1",
                "city": "Oslo",
                "fee": "7.00",
                "opens": "09:30:00",
                "geo": { "lat": 59.9139, "lon": 10.7522 },
                "phones": [
                    { "kind": "home", "number": "555-0100" },
                    { "number": "555-0101" },
                ],
            },
            "shipping": null,
            "previous": [{ "street": "s", "city": "c", "phones": [] }],
        })
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_typed_node_and_a_wire_node_render_the_same_value() {
    let database = database().await;
    let db = scope(&database).await;
    db.transact(async |tx| tx.insert(ada()).await.map(drop))
        .await
        .unwrap();
    let typed = db.find(the_customer(1)).one().await.unwrap();
    let wire = db
        .find(Wire::query("Customer").eq("id", 1_i64))
        .one()
        .await
        .unwrap();
    assert_eq!(typed.to_wire(), wire.to_wire());
    assert_eq!(
        serde_json::to_value(typed.to_wire()).unwrap(),
        serde_json::to_value(wire.to_wire()).unwrap()
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn wire_input_states_value_objects_by_name_and_omits_what_holds_no_value() {
    let database = database().await;
    let db = scope(&database).await;
    let phone = |number: &str| Wire::value_object().set("number", number);
    db.transact(async |tx| {
        tx.insert(
            Wire::object("Customer")
                .set("id", 2_i64)
                .set("name", "Grace")
                .set("tags", ["navy"])
                .set("shipping", None::<parallax::WireValueObjectInput>)
                .set(
                    "billing",
                    Wire::value_object()
                        .set("street", "1 Main St")
                        .set("city", "Arlington")
                        .set("phones", vec![phone("555-0199")])
                        .set("fee", Value::Null),
                ),
        )
        .await
        .map(drop)
    })
    .await
    .unwrap();
    let grace = db.find(the_customer(2)).one().await.unwrap();
    assert_eq!(
        (
            grace.billing.city.as_str(),
            grace.billing.phones.len(),
            grace.shipping.is_none()
        ),
        ("Arlington", 1, true)
    );
    assert_eq!(grace.previous, []);
    assert_eq!(
        stored(&database, "previous, billing ? 'fee'").await,
        [Some("[]".to_owned()), Some("f".to_owned())]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn malformed_wire_input_is_refused_before_any_statement() {
    let database = database().await;
    log_writes(&database, "px.customers").await;
    let db = scope(&database).await;
    let row = || {
        Wire::object("Customer")
            .set("id", 3_i64)
            .set("name", "Linus")
    };
    let billing = || Wire::value_object().set("street", "s").set("city", "c");
    let refusals = [
        (
            row().set("billing", "New York"),
            "write-value-type-mismatch",
        ),
        (
            row()
                .set("billing", billing())
                .set("previous", vec![Value::from(1)]),
            "write-value-type-mismatch",
        ),
        (
            row().set("billing", billing().set("region", "x")),
            "write-name-undeclared",
        ),
        (
            row().set("billing", Wire::value_object().set("city", "c")),
            "write-required-attribute-missing",
        ),
        (row(), "write-required-value-object-missing"),
        (
            row().set("billing", billing()).set("previous", Value::Null),
            "write-required-value-object-missing",
        ),
        (
            row().set(
                "billing",
                billing().set("geo", Wire::value_object().set("lat", "north")),
            ),
            "neutral-literal-type-mismatch",
        ),
        (
            row()
                .set("billing", billing())
                .set("tags", vec![Value::from(1)]),
            "neutral-literal-type-mismatch",
        ),
        (
            row()
                .set("billing", billing())
                .set("tags", vec![Value::Null]),
            "write-required-attribute-missing",
        ),
        (
            row().set("billing", billing()).set("name", vec!["Linus"]),
            "neutral-literal-type-mismatch",
        ),
        (
            row().set("billing", billing().set("city", Value::Null)),
            "write-required-attribute-missing",
        ),
        (
            row().set("billing", billing()).set("tags", Value::Null),
            "write-required-attribute-missing",
        ),
        (
            row().set("billing", billing()).set("tags", "navy"),
            "neutral-literal-type-mismatch",
        ),
        (
            row()
                .set("billing", billing())
                .set("tags", vec![vec!["navy"]]),
            "neutral-literal-type-mismatch",
        ),
    ];
    for (row, code) in refusals {
        let refused = db
            .transact(async |tx| tx.insert(row.clone()).await.map(drop))
            .await;
        assert_eq!(failure(refused), (ErrorKind::Usage, code));
    }
    assert_eq!(logged_writes(&database).await, Vec::<String>::new());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_typed_value_object_holding_a_value_parallax_cannot_store_is_refused() {
    let database = database().await;
    let db = scope(&database).await;
    let mut ada = ada();
    ada.billing.opens = Some(jiff::civil::time(9, 30, 0, 1));
    let refused = db
        .transact(async |tx| tx.insert(ada.clone()).await.map(drop))
        .await;
    assert_eq!(
        failure(refused),
        (ErrorKind::Usage, "field-value-unstorable")
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn an_unchanged_edit_writes_nothing_and_another_field_keeps_the_stored_document() {
    let database = database().await;
    let db = scope(&database).await;
    db.transact(async |tx| tx.insert(ada()).await.map(drop))
        .await
        .unwrap();
    database
        .query("update px.customers set billing = billing || '{\"legacy\": 7}'")
        .await;
    log_writes(&database, "px.customers").await;
    db.transact(async |tx| {
        let customer = tx.find(the_customer(1)).one().await?;
        tx.amend(customer.edit(|_| {})).await?;
        Ok::<_, AppError>(())
    })
    .await
    .unwrap();
    assert_eq!(logged_writes(&database).await, Vec::<String>::new());
    db.transact(async |tx| {
        let customer = tx.find(the_customer(1)).one().await?;
        tx.amend(customer.edit(|c| c.name.set("Ada L."))).await?;
        Ok::<_, AppError>(())
    })
    .await
    .unwrap();
    assert_eq!(
        stored(&database, "name, billing -> 'legacy'").await,
        [Some("Ada L.".to_owned()), Some("7".to_owned())]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn assigning_a_value_object_replaces_its_whole_document() {
    let database = database().await;
    let db = scope(&database).await;
    db.transact(async |tx| tx.insert(ada()).await.map(drop))
        .await
        .unwrap();
    database
        .query(
            "update px.customers set billing = billing || '{\"legacy\": 7}', \
             shipping = '{\"street\": \"s\", \"city\": \"c\", \"legacy\": 8}'",
        )
        .await;
    db.transact(async |tx| {
        let customer = tx.find(the_customer(1)).one().await?;
        tx.amend(customer.edit(|c| {
            c.billing.set(bare("Bergen"));
            c.shipping.set(None);
            c.previous.set(vec![oslo()]);
            c.tags.set(Vec::new());
        }))
        .await?;
        Ok::<_, AppError>(())
    })
    .await
    .unwrap();
    assert_eq!(
        stored(
            &database,
            "billing ? 'legacy', billing ->> 'city', shipping is null, \
             previous -> 0 -> 'geo' ->> 'lat', tags"
        )
        .await,
        [
            Some("f".to_owned()),
            Some("Bergen".to_owned()),
            Some("t".to_owned()),
            Some("59.9139".to_owned()),
            Some("[]".to_owned()),
        ]
    );
    db.transact(async |tx| {
        let customer = tx.find(the_customer(1)).one().await?;
        tx.replace(customer.edit(|c| {
            let ada = ada();
            c.billing.set(ada.billing);
            c.name.set(ada.name);
            c.shipping.set(ada.shipping);
            c.tags.set(ada.tags);
            c.previous.set(ada.previous);
        }))
        .await?;
        Ok::<_, AppError>(())
    })
    .await
    .unwrap();
    assert_eq!(*db.find(the_customer(1)).one().await.unwrap(), ada());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_checked_read_reports_each_invalid_position_of_a_stored_document() {
    let database = database().await;
    let db = scope(&database).await;
    db.transact(async |tx| {
        tx.insert(ada()).await?;
        tx.insert(Customer { id: 2, ..ada() }).await.map(drop)
    })
    .await
    .unwrap();
    database
        .query(
            "update px.customers set \
             billing = '{\"street\": 5, \"city\": \"c\", \"phones\": [{\"kind\": null}]}', \
             tags = '[\"a\", 2]', shipping = '\"elsewhere\"', \
             previous = '{\"street\": \"s\"}' where id = 2",
        )
        .await;
    let checked = db.find(Customer::all()).checked().await.unwrap();
    assert_eq!(*checked.get(0).unwrap().unwrap(), ada());
    let invalid = checked.get(1).unwrap().unwrap_err();
    let field = |name: &str| StoredValuePathStep::Field(name.into());
    let found: Vec<_> = invalid
        .issues()
        .iter()
        .map(|issue| (issue.code(), issue.field().unwrap(), issue.path().to_vec()))
        .collect();
    assert_eq!(
        found,
        [
            (
                "stored-data-leaf-undecodable",
                "tags",
                vec![field("tags"), StoredValuePathStep::Index(1)]
            ),
            (
                "stored-data-leaf-undecodable",
                "billing.street",
                vec![field("billing"), field("street")]
            ),
            (
                "stored-data-required-member-absent",
                "billing.phones.number",
                vec![
                    field("billing"),
                    field("phones"),
                    StoredValuePathStep::Index(0),
                    field("number")
                ]
            ),
            (
                "stored-data-one-wrong-kind",
                "shipping",
                vec![field("shipping")]
            ),
            (
                "stored-data-many-wrong-kind",
                "previous",
                vec![field("previous")]
            ),
        ]
    );
    let rejected: Vec<_> = invalid
        .issues()
        .iter()
        .map(StoredDataIssue::rejected_value)
        .collect();
    assert_eq!(
        rejected,
        [
            Some(RejectedValue::Json("2")),
            Some(RejectedValue::Json("5")),
            Some(RejectedValue::MissingField),
            Some(RejectedValue::Json(r#""elsewhere""#)),
            Some(RejectedValue::Json(r#"{"street": "s"}"#)),
        ]
    );
    let printed = invalid.to_string();
    assert!(printed.contains("billing.phones[0].number"), "{printed}");
    let refusal = db.find(Customer::all()).await.unwrap_err();
    assert_eq!(
        (refusal.kind(), refusal.code()),
        (ErrorKind::InvalidData, "stored-data-leaf-undecodable")
    );
    let recovered = refusal.as_invalid_root().unwrap();
    assert_eq!(recovered.issues(), invalid.issues());
    for printed in [
        printed,
        format!("{invalid:?}"),
        format!("{refusal}"),
        format!("{refusal:?}"),
        format!("{recovered:?}"),
    ] {
        assert!(!printed.contains("elsewhere"), "{printed}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_required_field_stored_as_null_and_a_column_the_provider_cannot_read_are_classified() {
    let database = database().await;
    let db = scope(&database).await;
    db.transact(async |tx| tx.insert(ada()).await.map(drop))
        .await
        .unwrap();
    database
        .query(
            "update px.customers set \
             billing = jsonb_set(billing, '{phones,0,number}', 'null')",
        )
        .await;
    let checked = db.find(Customer::all()).checked().await.unwrap();
    let invalid = checked.get(0).unwrap().unwrap_err();
    let issue = &invalid.issues()[0];
    assert_eq!(
        (issue.code(), issue.rejected_value()),
        (
            "stored-data-required-member-null",
            Some(RejectedValue::Scalar(&Value::Null))
        )
    );
    database
        .query(
            "update px.customers set billing = billing #- '{phones,0}'; \
             alter table px.customers alter column tags type text using tags::text",
        )
        .await;
    let db = scope(&database).await;
    let checked = db.find(Customer::all()).checked().await.unwrap();
    let invalid = checked.get(0).unwrap().unwrap_err();
    let issue = &invalid.issues()[0];
    assert_eq!(
        (issue.code(), issue.field(), issue.rejected_value()),
        ("stored-data-leaf-undecodable", Some("tags"), None)
    );
    assert_eq!(
        failure(db.find(Customer::all()).await),
        (ErrorKind::InvalidData, "stored-data-leaf-undecodable")
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_customer_read_twice_through_a_back_reference_is_one_object() {
    let database = database().await;
    let db = scope(&database).await;
    db.transact(async |tx| {
        tx.insert(ada()).await?;
        tx.insert(Order {
            id: 10,
            customer_id: 1,
        })
        .await
        .map(drop)
    })
    .await
    .unwrap();
    let customer = db
        .find(Customer::all().include(|c| c.orders().customer()))
        .one()
        .await
        .unwrap();
    let orders = customer.orders().unwrap();
    let order = orders.iter().next().unwrap();
    assert_eq!(*order.customer().unwrap().unwrap(), ada());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_row_two_relationships_reach_is_compared_by_its_stored_document() {
    let database = database().await;
    let db = scope(&database).await;
    let branch = Branch {
        id: 1,
        address: oslo(),
    };
    db.transact(async |tx| {
        tx.insert(branch.clone()).await?;
        tx.insert(Transfer {
            id: 10,
            source_id: 1,
            target_id: 1,
        })
        .await
        .map(drop)
    })
    .await
    .unwrap();
    let transfer = db
        .find(
            Transfer::all()
                .include(TransferFields::source)
                .include(TransferFields::target),
        )
        .one()
        .await
        .unwrap();
    assert_eq!(*transfer.source().unwrap().unwrap(), branch);
    assert_eq!(*transfer.target().unwrap().unwrap(), branch);
}
