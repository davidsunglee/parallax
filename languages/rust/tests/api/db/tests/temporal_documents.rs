//! Temporal entities holding value objects, in columns of their own and in a
//! shared document: every successor a write opens carries the keys no field
//! declares outside what it assigns, from a read, a stated target's
//! coverage read or the rows an earlier flush left, and the rows one write
//! produces merge only where they store the same documents. A Locking
//! stated target's call judges its row's Attributes, and its value objects
//! are judged only where the write's range reuses that row.

mod common;

use common::{AppError, adapter, app_failure, log_writes, logged_writes, stored_rows};
use parallax::prelude::*;
use parallax::{
    AsOf, Concurrency, Database, ErrorKind, ScopedDatabase, Timestamp, TypedQuery, Wire,
};
use parallax_fixture_db::{PINNED_POSTGRES, TestDatabase, provisioner};
use parallax_postgres::PostgresBinding;

#[derive(ValueObject, Debug, Clone, PartialEq)]
pub struct Phone {
    pub kind: Option<String>,
    pub number: String,
}

#[derive(ValueObject, Debug, Clone, PartialEq)]
pub struct Geo {
    pub country: String,
}

#[derive(ValueObject, Debug, Clone, PartialEq)]
pub struct Address {
    pub street: String,
    pub geo: Option<Geo>,
    pub phones: Vec<Phone>,
}

#[derive(Entity, Debug, Clone, PartialEq)]
#[parallax(table = "depots", temporality = transaction_time)]
pub struct Depot {
    #[parallax(primary_key)]
    pub id: i64,
    pub name: String,
    pub address: Address,
}

#[derive(Entity, Debug, Clone, PartialEq)]
#[parallax(table = "stores", temporality = transaction_time)]
#[parallax(storage(document(column = "payload")))]
pub struct Store {
    #[parallax(primary_key)]
    pub id: i64,
    pub name: String,
    pub address: Address,
}

#[derive(Entity, Debug, Clone, PartialEq)]
#[parallax(table = "suppliers", temporality = bitemporal)]
pub struct Supplier {
    #[parallax(primary_key)]
    pub id: i64,
    pub name: String,
    pub note: Option<String>,
    pub address: Address,
}

#[derive(Entity, Debug, Clone, PartialEq)]
#[parallax(table = "vendors", temporality = bitemporal)]
#[parallax(storage(document(column = "payload")))]
pub struct Vendor {
    #[parallax(primary_key)]
    pub id: i64,
    pub name: String,
    pub note: Option<String>,
    pub address: Address,
}

/// A bitemporal entity under the document layout whose every field is
/// stored in a column of its own, so its shared document holds no field.
#[derive(Entity, Debug, Clone, PartialEq)]
#[parallax(table = "kiosks", temporality = bitemporal)]
#[parallax(storage(document(column = "payload")))]
pub struct Kiosk {
    #[parallax(primary_key)]
    pub id: i64,
}

fn binding() -> PostgresBinding {
    PostgresBinding::default().default_schema("px")
}

fn model() -> TypedModel {
    TypedModel::builder()
        .entity::<Depot>()
        .entity::<Store>()
        .entity::<Supplier>()
        .entity::<Vendor>()
        .entity::<Kiosk>()
        .build()
        .unwrap()
}

fn at(spelled: &str) -> Timestamp {
    spelled.parse().unwrap()
}

fn month(month: u32) -> Timestamp {
    at(&format!("2024-{month:02}-01T00:00:00Z"))
}

/// An address holding a key no field declares at its top, inside `geo` and
/// inside a phone.
const QUAY: &str = r#"{"street": "3 Quay Road", "dockCode": "Q-7",
    "geo": {"country": "NO", "region": "Vestland"},
    "phones": [{"number": "555-0300", "extension": "12"}]}"#;

/// The address [`QUAY`] spells as its declared fields hold it.
fn quay() -> Address {
    Address {
        street: "3 Quay Road".to_owned(),
        geo: Some(Geo {
            country: "NO".to_owned(),
        }),
        phones: vec![Phone {
            kind: None,
            number: "555-0300".to_owned(),
        }],
    }
}

fn harbour() -> Address {
    Address {
        street: "1 Harbour Street".to_owned(),
        geo: None,
        phones: Vec::new(),
    }
}

/// Depot 1 and store 1 at [`QUAY`], depot 2 at [`QUAY`] with another dock
/// code, store 1's shared document holding `legacy` at its root; supplier
/// 1 and vendor 1 at [`QUAY`] from January without end, vendor 1's
/// document holding `legacy` too. Every row is known from January.
async fn database() -> TestDatabase {
    let database = provisioner().provision(&PINNED_POSTGRES).await;
    database
        .create_tables(model().domain_model(), binding())
        .await;
    let other_dock = QUAY.replace("Q-7", "Q-8");
    database
        .query(&format!(
            "insert into px.depots (id, name, address, in_z, out_z) values \
             (1, 'North', '{QUAY}', '2024-01-01Z', 'infinity'), \
             (2, 'South', '{other_dock}', '2024-01-01Z', 'infinity'); \
             insert into px.stores (id, payload, in_z, out_z) values \
             (1, jsonb_build_object('name', 'Corner', 'address', '{QUAY}'::jsonb, 'legacy', 7), \
             '2024-01-01Z', 'infinity'); \
             insert into px.suppliers (id, name, address, from_z, thru_z, in_z, out_z) values \
             (1, 'Fjord', '{QUAY}', '2024-01-01Z', 'infinity', '2024-01-01Z', 'infinity'); \
             insert into px.vendors (id, payload, from_z, thru_z, in_z, out_z) values \
             (1, jsonb_build_object('name', 'Fjord', 'address', '{QUAY}'::jsonb, 'legacy', 7), \
             '2024-01-01Z', 'infinity', '2024-01-01Z', 'infinity')"
        ))
        .await;
    database
}

async fn scope(database: &TestDatabase) -> ScopedDatabase {
    Database::connect(adapter(database), model(), binding())
        .await
        .unwrap()
        .using_database_login()
}

/// `text` as the server spells it as `jsonb`.
async fn jsonb(database: &TestDatabase, text: &str) -> String {
    stored_rows(database, &format!("select cast('{text}' as jsonb)::text")).await[0].clone()
}

/// Each current row of `table`'s object `id`, in Valid-Time order where it
/// has Valid Time: `column` as the server spells it, then what `extra`
/// selects.
async fn current(
    database: &TestDatabase,
    table: &str,
    (id, column): (i64, &str),
    extra: &str,
) -> Vec<String> {
    let valid = if ["suppliers", "vendors", "kiosks"].contains(&table) {
        "from_z"
    } else {
        "in_z"
    };
    stored_rows(
        database,
        &format!(
            "select {column}::text, {extra} from px.{table} \
             where id = {id} and out_z = 'infinity' order by {valid}"
        ),
    )
    .await
}

/// The rows of `table`'s object `id`, closed and current.
async fn rows(database: &TestDatabase, table: &str, id: i64) -> usize {
    stored_rows(
        database,
        &format!("select 1 from px.{table} where id = {id}"),
    )
    .await
    .len()
}

/// `name` and `address` as a shared document of the stores' and vendors'
/// shape holds them, beside `legacy`.
fn shared(name: &str, address: &str) -> String {
    format!(r#"{{"name": "{name}", "address": {address}, "legacy": 7}}"#)
}

fn supplier_at(id: i64, instant: Timestamp) -> TypedQuery<Supplier> {
    Supplier::filter(move |s| s.id.eq(id)).valid_time(AsOf(instant))
}

fn vendor_at(id: i64, instant: Timestamp) -> TypedQuery<Vendor> {
    Vendor::filter(move |v| v.id.eq(id)).valid_time(AsOf(instant))
}

#[tokio::test(flavor = "multi_thread")]
async fn an_amend_of_another_field_carries_every_undeclared_key_into_its_successor() {
    let database = database().await;
    let db = scope(&database).await;
    db.transact(async |tx| {
        let depot = tx.find(Depot::filter(|d| d.id.eq(1))).one().await?;
        assert_eq!(depot.address, quay(), "a struct holds only declared fields");
        tx.amend(depot.edit(|d| d.name.set("North Pier".to_owned())))
            .await?;
        let store = tx.find(Wire::query("Store").eq("id", 1_i64)).one().await?;
        tx.amend(store.edit(|row| row.set("name", "Corner Shop")))
            .await?;
        Ok::<_, AppError>(())
    })
    .await
    .unwrap();
    assert_eq!(
        current(&database, "depots", (1, "address"), "name").await,
        [format!("{} North Pier", jsonb(&database, QUAY).await)]
    );
    assert_eq!(
        current(&database, "stores", (1, "payload"), "1").await,
        [format!(
            "{} 1",
            jsonb(&database, &shared("Corner Shop", QUAY)).await
        )]
    );
    assert_eq!(rows(&database, "depots", 1).await, 2);
}

#[tokio::test(flavor = "multi_thread")]
async fn each_piece_of_a_range_split_carries_the_undeclared_keys_its_predecessor_held() {
    let database = database().await;
    let db = scope(&database).await;
    db.transact(async |tx| {
        let supplier = tx.find(supplier_at(1, month(3))).one().await?;
        tx.amend(supplier.edit(|s| s.name.set("Fjord Group".to_owned())))
            .until(month(5))
            .await?;
        tx.amend(Vendor::if_tx_start(1, month(1)).edit(|v| v.name.set("Fjord Group".to_owned())))
            .valid_from(month(3))
            .until(month(5))
            .await?;
        Ok::<_, AppError>(())
    })
    .await
    .unwrap();
    let quay = jsonb(&database, QUAY).await;
    let window = "name, (from_z at time zone 'UTC')::date, (thru_z at time zone 'UTC')::date";
    assert_eq!(
        current(&database, "suppliers", (1, "address"), window).await,
        [
            format!("{quay} Fjord 2024-01-01 2024-03-01"),
            format!("{quay} Fjord Group 2024-03-01 2024-05-01"),
            format!("{quay} Fjord 2024-05-01 infinity"),
        ]
    );
    let window = "(from_z at time zone 'UTC')::date, (thru_z at time zone 'UTC')::date";
    assert_eq!(
        current(&database, "vendors", (1, "payload"), window).await,
        [
            format!(
                "{} 2024-01-01 2024-03-01",
                jsonb(&database, &shared("Fjord", QUAY)).await
            ),
            format!(
                "{} 2024-03-01 2024-05-01",
                jsonb(&database, &shared("Fjord Group", QUAY)).await
            ),
            format!(
                "{} 2024-05-01 infinity",
                jsonb(&database, &shared("Fjord", QUAY)).await
            ),
        ],
        "a stated target's coverage read carries the keys too"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn assigning_a_value_object_replaces_it_whole_and_keeps_the_document_s_other_keys() {
    let database = database().await;
    let db = scope(&database).await;
    db.transact(async |tx| {
        let depot = tx.find(Depot::filter(|d| d.id.eq(1))).one().await?;
        tx.amend(depot.edit(|d| d.address.set(harbour()))).await?;
        let store = tx.find(Store::filter(|s| s.id.eq(1))).one().await?;
        tx.amend(store.edit(|s| s.address.set(harbour()))).await?;
        Ok::<_, AppError>(())
    })
    .await
    .unwrap();
    let harbour = r#"{"street": "1 Harbour Street", "phones": []}"#;
    assert_eq!(
        current(&database, "depots", (1, "address"), "1").await,
        [format!("{} 1", jsonb(&database, harbour).await)]
    );
    assert_eq!(
        current(&database, "stores", (1, "payload"), "1").await,
        [format!(
            "{} 1",
            jsonb(&database, &shared("Corner", harbour)).await
        )]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn writing_back_what_was_read_opens_no_history() {
    let database = database().await;
    let db = scope(&database).await;
    db.transact(async |tx| {
        let supplier = tx.find(supplier_at(1, month(3))).one().await?;
        let address = supplier.address.clone();
        tx.amend(supplier.edit(|s| {
            s.name.set("Fjord".to_owned());
            s.address.set(address);
        }))
        .await?;
        let vendor = tx.find(vendor_at(1, month(3))).one().await?;
        let address = vendor.address.clone();
        tx.amend(vendor.edit(|v| v.address.set(address))).await?;
        Ok::<_, AppError>(())
    })
    .await
    .unwrap();
    assert_eq!(rows(&database, "suppliers", 1).await, 1);
    assert_eq!(rows(&database, "vendors", 1).await, 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn adjacent_periods_differing_only_in_their_documents_stay_apart() {
    let database = database().await;
    let other_dock = QUAY.replace("Q-7", "Q-8");
    database
        .query(&format!(
            "insert into px.suppliers (id, name, address, from_z, thru_z, in_z, out_z) values \
             (2, 'Fjord', '{QUAY}', '2024-01-01Z', '2024-06-01Z', '2024-01-01Z', 'infinity'), \
             (2, 'Fjord', '{other_dock}', '2024-06-01Z', 'infinity', '2024-01-01Z', \
             'infinity'), \
             (3, 'Fjord', '{QUAY}', '2024-01-01Z', '2024-06-01Z', '2024-01-01Z', 'infinity'), \
             (3, 'Fjord', '{}', '2024-06-01Z', 'infinity', '2024-01-01Z', 'infinity'); \
             insert into px.vendors (id, payload, from_z, thru_z, in_z, out_z) values \
             (2, jsonb_build_object('name', 'Fjord', 'address', '{QUAY}'::jsonb), \
             '2024-01-01Z', '2024-06-01Z', '2024-01-01Z', 'infinity'), \
             (2, jsonb_build_object('name', 'Fjord', 'address', '{QUAY}'::jsonb, 'legacy', 7), \
             '2024-06-01Z', 'infinity', '2024-01-01Z', 'infinity')",
            r#"{"street": "1 Harbour Street", "phones": []}"#
        ))
        .await;
    let db = scope(&database).await;
    db.transact(async |tx| {
        for id in [2, 3] {
            tx.amend(
                Supplier::if_tx_start(id, month(1))
                    .edit(|s| s.note.set(Some("checked".to_owned()))),
            )
            .valid_from(month(1))
            .await?;
        }
        tx.amend(Vendor::if_tx_start(2, month(1)).edit(|v| v.note.set(Some("checked".to_owned()))))
            .valid_from(month(1))
            .await?;
        Ok::<_, AppError>(())
    })
    .await
    .unwrap();
    let window = "note, (from_z at time zone 'UTC')::date, (thru_z at time zone 'UTC')::date";
    assert_eq!(
        current(&database, "suppliers", (2, "1"), window).await,
        [
            "1 checked 2024-01-01 2024-06-01",
            "1 checked 2024-06-01 infinity"
        ],
        "an undeclared key inside a value object keeps two periods apart"
    );
    assert_eq!(
        current(&database, "suppliers", (3, "1"), window).await,
        [
            "1 checked 2024-01-01 2024-06-01",
            "1 checked 2024-06-01 infinity"
        ],
        "a declared field of a value object keeps two periods apart"
    );
    let window = "(from_z at time zone 'UTC')::date, (thru_z at time zone 'UTC')::date";
    assert_eq!(
        current(&database, "vendors", (2, "payload ->> 'note'"), window).await,
        [
            "checked 2024-01-01 2024-06-01",
            "checked 2024-06-01 infinity"
        ],
        "an undeclared key of the shared document keeps two periods apart"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_later_flush_continues_from_the_rows_the_first_left_with_their_undeclared_keys() {
    let database = database().await;
    let db = scope(&database).await;
    db.transact(async |tx| {
        let supplier = tx.find(supplier_at(1, month(3))).one().await?;
        let vendor = tx.find(vendor_at(1, month(3))).one().await?;
        tx.amend(supplier.edit(|s| s.name.set("Fjord Group".to_owned())))
            .until(month(9))
            .await?;
        tx.amend(vendor.edit(|v| v.name.set("Fjord Group".to_owned())))
            .until(month(9))
            .await?;
        tx.find(Depot::all()).await?;
        tx.amend(supplier.edit(|s| s.note.set(Some("checked".to_owned()))))
            .until(month(7))
            .await?;
        tx.amend(vendor.edit(|v| v.note.set(Some("checked".to_owned()))))
            .until(month(7))
            .await?;
        Ok::<_, AppError>(())
    })
    .await
    .unwrap();
    let quay = jsonb(&database, QUAY).await;
    let window = "name, note, (from_z at time zone 'UTC')::date, (thru_z at time zone 'UTC')::date";
    assert_eq!(
        current(&database, "suppliers", (1, "address"), window).await,
        [
            format!("{quay} Fjord null 2024-01-01 2024-03-01"),
            format!("{quay} Fjord Group checked 2024-03-01 2024-07-01"),
            format!("{quay} Fjord Group null 2024-07-01 2024-09-01"),
            format!("{quay} Fjord null 2024-09-01 infinity"),
        ]
    );
    let window = "payload ->> 'note', (from_z at time zone 'UTC')::date";
    assert_eq!(
        current(&database, "vendors", (1, "payload - 'note'"), window).await,
        [
            format!(
                "{} null 2024-01-01",
                jsonb(&database, &shared("Fjord", QUAY)).await
            ),
            format!(
                "{} checked 2024-03-01",
                jsonb(&database, &shared("Fjord Group", QUAY)).await
            ),
            format!(
                "{} null 2024-07-01",
                jsonb(&database, &shared("Fjord Group", QUAY)).await
            ),
            format!(
                "{} null 2024-09-01",
                jsonb(&database, &shared("Fjord", QUAY)).await
            ),
        ]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn like_amends_open_their_successors_in_one_insert_each_with_its_own_keys() {
    let database = database().await;
    log_writes(&database, "px.depots").await;
    let db = scope(&database).await;
    db.transact(async |tx| {
        for depot in &tx.find(Depot::all()).await? {
            let name = format!("{} Pier", depot.name);
            tx.amend(depot.edit(|d| d.name.set(name))).await?;
        }
        Ok::<_, AppError>(())
    })
    .await
    .unwrap();
    let statements = logged_writes(&database).await;
    assert_eq!(statements.len(), 2, "{statements:?}");
    assert!(statements[1].contains("jsonb[]"), "{}", statements[1]);
    assert_eq!(
        current(&database, "depots", (1, "address"), "name").await,
        [format!("{} North Pier", jsonb(&database, QUAY).await)]
    );
    assert_eq!(
        current(&database, "depots", (2, "address"), "name").await,
        [format!(
            "{} South Pier",
            jsonb(&database, &QUAY.replace("Q-7", "Q-8")).await
        )]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_struct_carries_an_undeclared_key_only_a_collection_element_holds() {
    let database = database().await;
    let address =
        r#"{"street": "3 Quay Road", "phones": [{"number": "555-0300", "extension": "12"}]}"#;
    database
        .query(&format!(
            "insert into px.depots (id, name, address, in_z, out_z) values \
             (3, 'East', '{address}', '2024-01-01Z', 'infinity')"
        ))
        .await;
    let db = scope(&database).await;
    db.transact(async |tx| {
        let depot = tx.find(Depot::filter(|d| d.id.eq(3))).one().await?;
        tx.amend(depot.edit(|d| d.name.set("East Pier".to_owned())))
            .await?;
        Ok::<_, AppError>(())
    })
    .await
    .unwrap();
    assert_eq!(
        current(&database, "depots", (3, "address"), "name").await,
        [format!("{} East Pier", jsonb(&database, address).await)]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_reinsertion_after_a_termination_starts_from_its_own_payload() {
    let database = database().await;
    let db = scope(&database).await;
    db.transact(async |tx| {
        let store = tx.find(Store::filter(|s| s.id.eq(1))).one().await?;
        tx.terminate(&store).await?;
        tx.insert(Store {
            id: 1,
            name: "Corner".to_owned(),
            address: quay(),
        })
        .await?;
        Ok::<_, AppError>(())
    })
    .await
    .unwrap();
    assert_eq!(
        current(&database, "stores", (1, "payload"), "1").await,
        [format!(
            "{} 1",
            jsonb(
                &database,
                r#"{"name": "Corner", "address": {"street": "3 Quay Road",
                    "geo": {"country": "NO"}, "phones": [{"number": "555-0300"}]}}"#
            )
            .await
        )]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_shared_document_holding_no_field_carries_its_undeclared_keys_into_each_residual() {
    let database = database().await;
    database
        .query(
            "insert into px.kiosks (id, payload, from_z, thru_z, in_z, out_z) values \
             (1, '{\"legacy\": 7}', '2024-01-01Z', 'infinity', '2024-01-01Z', 'infinity'), \
             (2, '{\"legacy\": 7}', '2024-01-01Z', 'infinity', '2024-01-01Z', 'infinity'), \
             (3, '{\"legacy\": 7}', '2024-01-01Z', 'infinity', '2024-01-01Z', 'infinity')",
        )
        .await;
    let db = scope(&database).await;
    db.transact(async |tx| {
        let kiosk = tx
            .find(Kiosk::filter(|k| k.id.eq(1)).valid_time(AsOf(month(3))))
            .one()
            .await?;
        tx.terminate(&kiosk).until(month(5)).await?;
        let kiosk = tx
            .find(
                Wire::query("Kiosk")
                    .eq("id", 2_i64)
                    .valid_time(AsOf(month(3))),
            )
            .one()
            .await?;
        tx.terminate(&kiosk).until(month(5)).await?;
        tx.terminate(Kiosk::if_tx_start(3, month(1)))
            .valid_from(month(3))
            .until(month(5))
            .await?;
        Ok::<_, AppError>(())
    })
    .await
    .unwrap();
    let legacy = jsonb(&database, r#"{"legacy": 7}"#).await;
    let window = "(from_z at time zone 'UTC')::date, (thru_z at time zone 'UTC')::date";
    for id in [1, 2, 3] {
        assert_eq!(
            current(&database, "kiosks", (id, "payload"), window).await,
            [
                format!("{legacy} 2024-01-01 2024-03-01"),
                format!("{legacy} 2024-05-01 infinity"),
            ],
            "kiosk {id}"
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_locking_stated_write_judges_a_value_object_only_where_its_range_reuses_the_row() {
    let database = database().await;
    database
        .query(
            "update px.suppliers set address = '{\"street\": 7}' where id = 1; \
             update px.vendors set payload = payload || '{\"address\": {\"street\": 7}}' \
             where id = 1",
        )
        .await;
    let locking = scope(&database)
        .await
        .with_concurrency_preference(Concurrency::Locking);
    let supplier =
        || Supplier::if_tx_start(1, month(1)).edit(|s| s.name.set("Fjord Group".to_owned()));
    let vendor = || Vendor::if_tx_start(1, month(1)).edit(|v| v.name.set("Fjord Group".to_owned()));
    let abandoned = locking
        .transact(async |tx| {
            tx.amend(supplier())
                .valid_from(month(3))
                .until(month(5))
                .await?;
            tx.amend(vendor())
                .valid_from(month(3))
                .until(month(5))
                .await?;
            Err::<(), _>(AppError::Declined)
        })
        .await;
    assert!(
        matches!(abandoned, Err(AppError::Declined)),
        "the calls judge no value object: {abandoned:?}"
    );
    let flushed = locking
        .transact(async |tx| {
            tx.amend(supplier())
                .valid_from(month(3))
                .until(month(5))
                .await?;
            Ok::<_, AppError>(())
        })
        .await;
    assert_eq!(
        app_failure(flushed),
        (ErrorKind::InvalidData, "stored-data-leaf-undecodable")
    );
    let flushed = locking
        .transact(async |tx| {
            tx.amend(vendor())
                .valid_from(month(3))
                .until(month(5))
                .await?;
            Ok::<_, AppError>(())
        })
        .await;
    assert_eq!(
        app_failure(flushed),
        (ErrorKind::InvalidData, "stored-data-leaf-undecodable")
    );
}
