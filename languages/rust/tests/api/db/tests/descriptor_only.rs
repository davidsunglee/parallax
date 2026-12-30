//! A Serving Model of descriptor-only editions, published from descriptor
//! text while its root serves, answering Wire reads and writes, built or
//! read from documents, alike with a Typed model of the same descriptor,
//! under each Storage Layout.

mod common;

use common::adapter;
use parallax::prelude::*;
use parallax::{
    Database, DomainModel, ModelEdition, ScopedDatabase, ServingModel, Snapshot, Wire, WireInputs,
    WireObjectInput, WireQuery, prepare_model,
};
use parallax_descriptor::{check_drift, from_yaml};
use parallax_fixture_db::{PINNED_POSTGRES, TestDatabase, provisioner};
use parallax_postgres::PostgresBinding;
use serde_json::json;

#[derive(ValueObject, Debug, Clone, PartialEq)]
pub struct Phone {
    pub kind: Option<String>,
    pub number: String,
}

#[derive(ValueObject, Debug, Clone, PartialEq)]
pub struct Address {
    pub street: String,
    pub city: String,
    pub phones: Vec<Phone>,
}

#[derive(Entity, Debug, Clone, PartialEq)]
#[parallax(table = "customers")]
#[parallax(one_to_many(visits: Visit, join(id = customer_id), order_by(id)))]
pub struct Customer {
    #[parallax(primary_key)]
    pub id: i64,
    pub name: String,
    pub billing: Address,
    pub shipping: Option<Address>,
    pub tags: Vec<String>,
    pub previous: Vec<Address>,
}

#[derive(Entity, Debug, Clone, PartialEq)]
#[parallax(table = "visits")]
pub struct Visit {
    #[parallax(primary_key)]
    pub id: i64,
    pub customer_id: i64,
}

#[derive(Entity, Debug, Clone, PartialEq)]
#[parallax(table = "patrons", storage(document(column = "payload")))]
#[parallax(one_to_many(stays: Stay, join(id = patron_id), order_by(id)))]
pub struct Patron {
    #[parallax(primary_key)]
    pub id: i64,
    pub name: String,
    pub billing: Address,
    pub shipping: Option<Address>,
    pub tags: Vec<String>,
    pub previous: Vec<Address>,
}

#[derive(Entity, Debug, Clone, PartialEq)]
#[parallax(table = "stays")]
pub struct Stay {
    #[parallax(primary_key)]
    pub id: i64,
    pub patron_id: i64,
}

/// One layout's entities: a root holding value objects and collections,
/// and the entity its one-to-many relationship reaches.
struct Shape {
    root: &'static str,
    table: &'static str,
    layout: &'static str,
    relationship: &'static str,
    related: &'static str,
    related_table: &'static str,
    key: &'static str,
}

const COLUMNS: Shape = Shape {
    root: "Customer",
    table: "customers",
    layout: "",
    relationship: "visits",
    related: "Visit",
    related_table: "visits",
    key: "customerId",
};

const DOCUMENT: Shape = Shape {
    root: "Patron",
    table: "patrons",
    layout: "    layout: {document: {column: payload}}\n",
    relationship: "stays",
    related: "Stay",
    related_table: "stays",
    key: "patronId",
};

const ADDRESS: &str = "attributes: [{name: street, type: string}, {name: city, type: string}], \
    valueObjects: [{name: phones, multiplicity: many, \
    attributes: [{name: kind, type: string, nullable: true}, {name: number, type: string}]}]";

/// The descriptor text of `shape`'s root alone, and from the second edition
/// on with its relationship and the entity it reaches.
fn descriptor(shape: &Shape, related: bool) -> DomainModel {
    let Shape {
        root,
        table,
        layout,
        relationship,
        related: target,
        related_table,
        key,
    } = shape;
    let relationships = if related {
        format!(
            "    relationships:\n      - name: {relationship}\n        cardinality: one-to-many\n        \
             join: {{source: id, target: {{entity: {target}, attribute: {key}}}}}\n        \
             orderBy: [{{attribute: id}}]\n"
        )
    } else {
        String::new()
    };
    let related_entity = if related {
        format!(
            "  - name: {target}\n    table: {related_table}\n    attributes:\n      \
             - {{name: id, type: int64, primaryKey: true}}\n      - {{name: {key}, type: int64}}\n"
        )
    } else {
        String::new()
    };
    from_yaml(&format!(
        "entities:\n  - name: {root}\n    table: {table}\n{layout}    attributes:\n      \
         - {{name: id, type: int64, primaryKey: true}}\n      - {{name: name, type: string}}\n      \
         - {{name: tags, type: string, multiplicity: many}}\n{relationships}    valueObjects:\n      \
         - {{name: billing, {ADDRESS}}}\n      - {{name: shipping, nullable: true, {ADDRESS}}}\n      \
         - {{name: previous, multiplicity: many, {ADDRESS}}}\n{related_entity}"
    ))
    .unwrap()
}

fn binding() -> PostgresBinding {
    PostgresBinding::default().default_schema("px")
}

/// A database holding `typed`'s tables, a root serving `typed`, and a root
/// serving the Serving Model, which holds `shape`'s first edition, `a`.
async fn roots(
    typed: TypedModel,
    shape: &Shape,
) -> (
    TestDatabase,
    ScopedDatabase,
    ScopedDatabase,
    ServingModel<DomainModel>,
) {
    let database = provisioner().provision(&PINNED_POSTGRES).await;
    database
        .create_tables(typed.domain_model(), binding())
        .await;
    let serving =
        ServingModel::new(prepare_model(descriptor(shape, false), binding(), "a").unwrap());
    let descriptor_root = Database::connect_serving_model(adapter(&database), &serving)
        .await
        .unwrap()
        .using_database_login();
    let typed_root = Database::connect(adapter(&database), typed, binding())
        .await
        .unwrap()
        .using_database_login();
    (database, typed_root, descriptor_root, serving)
}

fn phone(number: &str) -> parallax::WireValueObjectInput {
    Wire::value_object().set("number", number)
}

/// Grace, written through Wire under `shape`'s root with value objects, a
/// nested list of them and scalar collections.
fn grace(shape: &Shape) -> WireObjectInput {
    Wire::object(shape.root)
        .set("id", 2_i64)
        .set("name", "Grace")
        .set("tags", ["navy", "rush"])
        .set(
            "billing",
            Wire::value_object()
                .set("street", "1 Main St")
                .set("city", "Arlington")
                .set(
                    "phones",
                    vec![phone("555-0199"), phone("555-0198").set("kind", "work")],
                ),
        )
        .set("shipping", None::<parallax::WireValueObjectInput>)
        .set(
            "previous",
            vec![
                Wire::value_object()
                    .set("street", "2 Side St")
                    .set("city", "Boston")
                    .set("phones", Vec::<parallax::WireValueObjectInput>::new()),
            ],
        )
}

fn grace_address() -> Address {
    Address {
        street: "1 Main St".to_owned(),
        city: "Arlington".to_owned(),
        phones: vec![
            Phone {
                kind: None,
                number: "555-0199".to_owned(),
            },
            Phone {
                kind: Some("work".to_owned()),
                number: "555-0198".to_owned(),
            },
        ],
    }
}

fn boston() -> Address {
    Address {
        street: "2 Side St".to_owned(),
        city: "Boston".to_owned(),
        phones: Vec::new(),
    }
}

fn pier() -> Address {
    Address {
        street: "3 Pier".to_owned(),
        city: "Arlington".to_owned(),
        phones: vec![Phone {
            kind: None,
            number: "555-0197".to_owned(),
        }],
    }
}

fn ada_address() -> Address {
    Address {
        street: "Karl Johans gate 1".to_owned(),
        city: "Oslo".to_owned(),
        phones: vec![Phone {
            kind: Some("home".to_owned()),
            number: "555-0100".to_owned(),
        }],
    }
}

/// Every root of `shape`, with what its relationship reaches.
fn graph(shape: &Shape) -> WireQuery {
    serde_json::from_value(json!({
        "target": shape.root,
        "predicate": { "true": {} },
        "orderBy": [{ "attr": format!("{}.id", shape.root), "direction": "asc" }],
        "includes": [{ "segments": [{ "rel": format!("{}.{}", shape.root, shape.relationship) }] }]
    }))
    .unwrap()
}

/// The query document selecting `shape`'s root named `name`.
fn named(shape: &Shape, name: &str) -> WireQuery {
    serde_json::from_value(json!({
        "target": shape.root,
        "predicate": { "eq": { "path": format!("{}.name", shape.root), "value": name } }
    }))
    .unwrap()
}

/// The change document renaming Grace, keeping one of her tags and giving
/// her a shipping address, its phone's nullable kind stated null.
fn renamed() -> WireInputs {
    serde_json::from_value(json!({
        "name": "Grace Hopper",
        "tags": ["navy"],
        "shipping": {
            "street": "3 Pier",
            "city": "Arlington",
            "phones": [{ "number": "555-0197", "kind": null }]
        }
    }))
    .unwrap()
}

/// What `snapshot` serializes to, root by root.
fn serialized(snapshot: &Snapshot<Wire>) -> Vec<serde_json::Value> {
    snapshot
        .iter()
        .map(|node| serde_json::to_value(node.to_wire()).unwrap())
        .collect()
}

/// Publishes `shape`'s second edition, which adds its relationship and the
/// entity it reaches, writes a visit to Grace through Wire under it and
/// amends her from a change document she is found by a query document for,
/// and answers the graph each root reads, after asserting they are alike.
async fn publish_and_read_alike(
    shape: &Shape,
    typed: &TypedModel,
    typed_root: &ScopedDatabase,
    descriptor_root: &ScopedDatabase,
    serving: &ServingModel<DomainModel>,
) -> Vec<serde_json::Value> {
    let unpublished = descriptor_root
        .find(Wire::query(shape.related))
        .await
        .unwrap_err();
    assert_eq!(
        (
            unpublished.code(),
            unpublished.edition().map(ModelEdition::as_str)
        ),
        ("entity-not-in-model", Some("a"))
    );
    let b = descriptor(shape, true);
    check_drift(typed.domain_model(), &b).unwrap();
    serving
        .publish(
            prepare_model(b, binding(), "b").unwrap(),
            &serving.current(),
        )
        .unwrap();
    descriptor_root
        .transact(async |tx| {
            assert_eq!(tx.edition(), "b");
            tx.insert(
                Wire::object(shape.related)
                    .set("id", 20_i64)
                    .set(shape.key, 2_i64),
            )
            .await?;
            let grace = tx.find(named(shape, "Grace")).one().await?;
            tx.amend(grace.edit(|row| row.set_all(renamed()))).await
        })
        .await
        .unwrap();
    assert_eq!(
        descriptor_root
            .find(named(shape, "Grace Hopper"))
            .await
            .unwrap()
            .len(),
        1
    );
    let published = descriptor_root.find(graph(shape)).await.unwrap();
    let compiled = typed_root.find(graph(shape)).await.unwrap();
    assert_eq!(published.edition(), "b");
    assert_eq!(
        published
            .iter()
            .map(|node| node.to_wire())
            .collect::<Vec<_>>(),
        compiled
            .iter()
            .map(|node| node.to_wire())
            .collect::<Vec<_>>()
    );
    assert_eq!(serialized(&published), serialized(&compiled));
    serialized(&published)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_published_descriptor_under_columns_reads_and_writes_wire_as_its_typed_model_does() {
    let typed = TypedModel::builder()
        .entity::<Customer>()
        .entity::<Visit>()
        .build()
        .unwrap();
    let (_database, typed_root, descriptor_root, serving) = roots(typed.clone(), &COLUMNS).await;
    typed_root
        .transact(async |tx| {
            tx.insert(Customer {
                id: 1,
                name: "Ada".to_owned(),
                billing: ada_address(),
                shipping: Some(boston()),
                tags: Vec::new(),
                previous: Vec::new(),
            })
            .await
            .map(drop)
        })
        .await
        .unwrap();
    descriptor_root
        .transact(async |tx| {
            assert_eq!(tx.edition(), "a");
            tx.insert(grace(&COLUMNS)).await.map(drop)
        })
        .await
        .unwrap();
    let graph =
        publish_and_read_alike(&COLUMNS, &typed, &typed_root, &descriptor_root, &serving).await;
    assert_eq!(graph[1]["visits"], json!([{ "id": 20, "customerId": 2 }]));
    let written = typed_root
        .find(Customer::filter(|c| c.id.eq(2)))
        .one()
        .await
        .unwrap();
    assert_eq!(
        *written,
        Customer {
            id: 2,
            name: "Grace Hopper".to_owned(),
            billing: grace_address(),
            shipping: Some(pier()),
            tags: vec!["navy".to_owned()],
            previous: vec![boston()],
        }
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_published_descriptor_under_a_document_reads_and_writes_wire_as_its_typed_model_does() {
    let typed = TypedModel::builder()
        .entity::<Patron>()
        .entity::<Stay>()
        .build()
        .unwrap();
    let (_database, typed_root, descriptor_root, serving) = roots(typed.clone(), &DOCUMENT).await;
    typed_root
        .transact(async |tx| {
            tx.insert(Patron {
                id: 1,
                name: "Ada".to_owned(),
                billing: ada_address(),
                shipping: Some(boston()),
                tags: Vec::new(),
                previous: Vec::new(),
            })
            .await
            .map(drop)
        })
        .await
        .unwrap();
    descriptor_root
        .transact(async |tx| {
            assert_eq!(tx.edition(), "a");
            tx.insert(grace(&DOCUMENT)).await.map(drop)
        })
        .await
        .unwrap();
    let graph =
        publish_and_read_alike(&DOCUMENT, &typed, &typed_root, &descriptor_root, &serving).await;
    assert_eq!(graph[1]["stays"], json!([{ "id": 20, "patronId": 2 }]));
    let written = typed_root
        .find(Patron::filter(|p| p.id.eq(2)))
        .one()
        .await
        .unwrap();
    assert_eq!(
        *written,
        Patron {
            id: 2,
            name: "Grace Hopper".to_owned(),
            billing: grace_address(),
            shipping: Some(pier()),
            tags: vec!["navy".to_owned()],
            previous: vec![boston()],
        }
    );
}
