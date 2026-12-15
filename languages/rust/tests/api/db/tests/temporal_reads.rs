mod common;

use common::{TestDatabase, binding, failure};
use futures_util::TryStreamExt as _;
use parallax::prelude::*;
use parallax::{
    AsOf, Concurrency, Database, ErrorKind, Latest, TemporalBound, TemporalCoordinate, Timestamp,
    Wire, WireMember, WireQuery,
};
use parallax_fixture_db::{PINNED_POSTGRES, provisioner};
use parallax_postgres::PostgresAdapter;
use serde_json::json;

#[derive(Entity, Debug, Clone, PartialEq)]
#[parallax(table = "balance", temporality = transaction_time)]
#[parallax(reverse_of(holder: Holder.balances))]
pub struct Balance {
    #[parallax(primary_key)]
    pub id: i64,
    pub account: String,
    pub amount: i64,
}

#[derive(Entity, Debug, Clone, PartialEq)]
#[parallax(table = "price", temporality = bitemporal)]
pub struct Price {
    #[parallax(primary_key)]
    pub id: i64,
    pub amount: i64,
}

#[derive(Entity, Debug)]
#[parallax(table = "holder")]
#[parallax(one_to_many(balances: Balance, join(name = account)))]
pub struct Holder {
    #[parallax(primary_key)]
    pub name: String,
}

#[derive(Entity, Debug)]
#[parallax(table = "asset", temporality = transaction_time)]
#[parallax(strategy = table_per_hierarchy, tag(column = "kind"))]
#[parallax(variants(Bond))]
pub struct Asset {
    #[parallax(primary_key)]
    pub id: i64,
}

#[derive(Entity, Debug)]
#[parallax(tag_value = "bond")]
pub struct Bond {
    #[parallax(parent)]
    pub asset: Asset,
    pub coupon: i64,
}

fn model() -> TypedModel {
    TypedModel::builder()
        .entity::<Balance>()
        .entity::<Price>()
        .entity::<Holder>()
        .entity::<Asset>()
        .entity::<Bond>()
        .build()
        .unwrap()
}

fn at(spelled: &str) -> Timestamp {
    spelled.parse().unwrap()
}

/// Account A's balance changed in June; account B's opened in February.
/// Price 1 was known from December at 9, was corrected in January to 10
/// until July and 12 from July on.
async fn database() -> TestDatabase {
    let database = provisioner().provision(&PINNED_POSTGRES).await;
    database
        .create_tables(model().domain_model(), binding())
        .await;
    database
        .query(
            "insert into px.balance (id, account, amount, in_z, out_z) values \
             (1, 'A', 100, '2024-01-01Z', '2024-06-01Z'), \
             (1, 'A', 150, '2024-06-01Z', 'infinity'), \
             (2, 'B', 70, '2024-02-01Z', 'infinity'); \
             insert into px.price (id, amount, from_z, thru_z, in_z, out_z) values \
             (1, 9, '2024-01-01Z', 'infinity', '2023-12-01Z', '2024-01-01Z'), \
             (1, 10, '2024-01-01Z', '2024-07-01Z', '2024-01-01Z', 'infinity'), \
             (1, 12, '2024-07-01Z', 'infinity', '2024-01-01Z', 'infinity')",
        )
        .await;
    database
}

async fn connect(database: &TestDatabase) -> Database {
    let adapter = PostgresAdapter::builder(database.endpoint().max_size(2)).build();
    Database::connect(adapter, model(), binding())
        .await
        .unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_balance_reads_its_current_milestone_unless_a_selection_names_an_instant() {
    let database = database().await;
    let db = connect(&database).await.using_database_login();
    let amounts = async |query: parallax::TypedQuery<Balance>| {
        let read = db.find(query).await.unwrap();
        read.iter()
            .map(|balance| (balance.id, balance.amount, balance.tx_end()))
            .collect::<Vec<_>>()
    };
    let june = TemporalBound::At(at("2024-06-01T00:00:00Z"));
    let by_id = || Balance::all().order_by(|b| b.id.asc());
    assert_eq!(
        amounts(by_id()).await,
        [
            (1, 150, TemporalBound::Infinity),
            (2, 70, TemporalBound::Infinity)
        ]
    );
    assert_eq!(
        amounts(by_id().tx_time(AsOf(at("2024-03-01T00:00:00Z")))).await,
        [(1, 100, june), (2, 70, TemporalBound::Infinity)]
    );
    assert_eq!(
        amounts(by_id().tx_time(AsOf(at("2024-05-31T23:59:59.999999Z")))).await,
        [(1, 100, june), (2, 70, TemporalBound::Infinity)],
        "an interval holds every instant before its end"
    );
    assert_eq!(
        amounts(by_id().tx_time(AsOf(at("2024-06-01T00:00:00Z")))).await,
        [
            (1, 150, TemporalBound::Infinity),
            (2, 70, TemporalBound::Infinity)
        ],
        "and its end belongs to the next"
    );
    assert_eq!(
        amounts(by_id().tx_time(AsOf(at("2024-01-15T00:00:00Z")))).await,
        [(1, 100, june)],
        "an object not yet recorded reads no milestone"
    );
    let current = db
        .find(Balance::filter(|b| b.account.eq("A")))
        .one()
        .await
        .unwrap();
    assert_eq!(current.tx_start(), at("2024-06-01T00:00:00Z"));
}

#[tokio::test(flavor = "multi_thread")]
async fn two_pins_that_select_one_stored_row_still_say_where_each_read_stood() {
    let database = database().await;
    let db = connect(&database).await.using_database_login();
    let july = at("2024-07-01T00:00:00Z");
    let latest = db
        .find(Balance::filter(|b| b.id.eq(1)).tx_time(Latest))
        .one()
        .await
        .unwrap();
    let in_july = db
        .find(Balance::filter(|b| b.id.eq(1)).tx_time(AsOf(july)))
        .one()
        .await
        .unwrap();
    assert_eq!(*latest, *in_july);
    assert_eq!(latest.tx_start(), in_july.tx_start());
    assert_eq!(latest.temporal_pin().tx_time(), TemporalCoordinate::Latest);
    assert_eq!(latest.temporal_pin().valid_time(), None);
    assert_eq!(
        in_july.temporal_pin().tx_time(),
        TemporalCoordinate::At(july)
    );
    let march = at("2024-03-01T00:00:00Z");
    let earlier = db
        .find(Balance::filter(|b| b.id.eq(1)).tx_time(AsOf(march)))
        .one()
        .await
        .unwrap();
    let again = db
        .find(Balance::filter(|b| b.id.eq(1)).at_pin(earlier.temporal_pin()))
        .one()
        .await
        .unwrap();
    assert_eq!(
        (again.amount, again.temporal_pin()),
        (100, earlier.temporal_pin())
    );
    let overridden = db
        .find(
            Balance::filter(|b| b.id.eq(1))
                .at_pin(earlier.temporal_pin())
                .tx_time(Latest),
        )
        .one()
        .await
        .unwrap();
    assert_eq!(
        overridden.amount, 150,
        "a selection named after the pin stands over the pin's"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_price_reads_the_milestone_holding_both_instants() {
    let database = database().await;
    let db = connect(&database).await.using_database_login();
    let march = at("2024-03-01T00:00:00Z");
    let in_march = db
        .find(Price::all().valid_time(AsOf(march)))
        .one()
        .await
        .unwrap();
    assert_eq!(
        (
            in_march.amount,
            in_march.valid_start(),
            in_march.valid_end()
        ),
        (
            10,
            at("2024-01-01T00:00:00Z"),
            TemporalBound::At(at("2024-07-01T00:00:00Z"))
        )
    );
    let pin = in_march.temporal_pin();
    assert_eq!(
        (pin.valid_time(), pin.tx_time()),
        (
            Some(TemporalCoordinate::At(march)),
            TemporalCoordinate::Latest
        )
    );
    let current = db
        .find(Price::all().valid_time(Latest))
        .one()
        .await
        .unwrap();
    assert_eq!(
        (current.amount, current.valid_end(), current.tx_end()),
        (12, TemporalBound::Infinity, TemporalBound::Infinity)
    );
    let as_first_recorded = db
        .find(
            Price::all()
                .valid_time(AsOf(march))
                .tx_time(AsOf(at("2023-12-15T00:00:00Z"))),
        )
        .one()
        .await
        .unwrap();
    assert_eq!(
        (as_first_recorded.amount, as_first_recorded.tx_end()),
        (9, TemporalBound::At(at("2024-01-01T00:00:00Z")))
    );
    let audit = db
        .find(Balance::filter(|b| b.id.eq(1)).tx_time(AsOf(march)))
        .one()
        .await
        .unwrap();
    let pinned = db
        .find(Price::all().at_pin(audit.temporal_pin()))
        .one()
        .await
        .unwrap();
    assert_eq!(
        (pinned.amount, pinned.temporal_pin().valid_time()),
        (12, Some(TemporalCoordinate::Latest)),
        "a pin holding no Valid Time reads the latest there"
    );
    let balance = db
        .find(Balance::filter(|b| b.id.eq(1)).at_pin(pin))
        .one()
        .await
        .unwrap();
    assert_eq!(
        (balance.amount, balance.temporal_pin().valid_time()),
        (150, None),
        "a pin's Valid Time reads nothing on an entity that declares none"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_page_and_a_stream_read_one_milestone_per_object() {
    let database = database().await;
    let root = connect(&database).await;
    let db = root.using_database_login();
    let as_of = || {
        Balance::all()
            .order_by(|b| b.id.asc())
            .tx_time(AsOf(at("2024-03-01T00:00:00Z")))
    };
    let page = db.page(as_of(), 1).offset(1).await.unwrap();
    assert_eq!(
        page.iter().map(|b| (b.id, b.amount)).collect::<Vec<_>>(),
        [(2, 70)]
    );
    let streamed: Vec<_> = db
        .stream(as_of())
        .page_size(1)
        .map_ok(|b| (b.id, b.amount))
        .try_collect()
        .await
        .unwrap();
    assert_eq!(streamed, [(1, 100), (2, 70)]);
    let locking = root
        .with_concurrency_preference(Concurrency::Locking)
        .using_database_login();
    let locked = locking
        .transact(async |tx| {
            let page = tx.page(Balance::all().order_by(|b| b.id.asc()), 1).await?;
            Ok::<_, parallax::Error>(page.iter().map(|b| (b.id, b.amount)).collect::<Vec<_>>())
        })
        .await
        .unwrap();
    assert_eq!(
        locked,
        [(1, 150)],
        "a locking page joins back on the milestone, never its object's other rows"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_wire_row_holds_each_endpoint_as_a_bound_beside_its_values() {
    let database = database().await;
    let db = connect(&database).await.using_database_login();
    let balance = db
        .find(Wire::query("Balance").eq("id", 1_i64))
        .one()
        .await
        .unwrap();
    assert_eq!(
        balance.temporal_pin().map(|pin| pin.tx_time()),
        Some(TemporalCoordinate::Latest)
    );
    let wire = balance.to_wire();
    let june = TemporalBound::At(at("2024-06-01T00:00:00Z"));
    assert_eq!(wire.get("amount"), Some(&parallax::Value::Int64(150)));
    assert_eq!(wire.get("txStart"), None);
    assert_eq!(wire.temporal_bound("txStart"), Some(june));
    assert_eq!(wire.temporal_bound("txEnd"), Some(TemporalBound::Infinity));
    assert_eq!(wire.temporal_bound("amount"), None);
    assert_eq!(
        wire.member("txEnd"),
        Some(WireMember::TemporalBound(TemporalBound::Infinity))
    );
    assert_eq!(
        wire.iter().map(|(name, _)| name).collect::<Vec<_>>(),
        ["id", "account", "amount", "txStart", "txEnd"]
    );
    assert_eq!(
        serde_json::to_value(&wire).unwrap(),
        json!({
            "id": 1,
            "account": "A",
            "amount": 150,
            "txStart": "2024-06-01T00:00:00.000000Z",
            "txEnd": "infinity",
        })
    );
    let typed = db
        .find(Balance::filter(|b| b.id.eq(1)))
        .one()
        .await
        .unwrap();
    assert_eq!(typed.to_wire(), wire, "a struct projects as its row does");
    assert!(format!("{typed:?}").contains("txEnd: TemporalBound(Infinity)"));
    let march = at("2024-03-01T00:00:00Z");
    let price = db
        .find(Wire::query("Price").valid_time(AsOf(march)))
        .one()
        .await
        .unwrap();
    assert_eq!(
        price.to_wire().temporal_bound("validEnd"),
        Some(TemporalBound::At(at("2024-07-01T00:00:00Z")))
    );
    let typed_price = db
        .find(Price::all().valid_time(AsOf(march)))
        .one()
        .await
        .unwrap();
    assert_eq!(typed_price.to_wire(), price.to_wire());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_wire_query_fluent_or_document_reads_where_a_pin_stood() {
    let database = database().await;
    let db = connect(&database).await.using_database_login();
    let march = at("2024-03-01T00:00:00Z");
    let recorded = db
        .find(Wire::query("Balance").eq("id", 1_i64).tx_time(AsOf(march)))
        .one()
        .await
        .unwrap();
    assert_eq!(
        recorded.to_wire().get("amount"),
        Some(&parallax::Value::Int64(100))
    );
    let pin = recorded.temporal_pin().unwrap();
    let again = db
        .find(Wire::query("Balance").eq("id", 1_i64).at_pin(pin))
        .one()
        .await
        .unwrap();
    assert_eq!(
        (again.to_wire(), again.temporal_pin()),
        (recorded.to_wire(), Some(pin))
    );
    let latest: WireQuery = serde_json::from_value(json!({
        "target": "Balance",
        "predicate": { "true": {} },
        "temporal": { "transaction-time": { "asOf": "latest" } },
        "orderBy": [{ "attr": "Balance.id" }],
    }))
    .unwrap();
    let pinned = db.find(latest.at_pin(pin)).await.unwrap();
    assert_eq!(
        pinned
            .iter()
            .map(|row| row.to_wire().get("amount").cloned())
            .collect::<Vec<_>>(),
        [
            Some(parallax::Value::Int64(100)),
            Some(parallax::Value::Int64(70))
        ],
        "a document's pin replaces the selections it named"
    );
    let nontemporal: WireQuery = serde_json::from_value(json!({
        "target": "Holder",
        "predicate": { "true": {} },
    }))
    .unwrap();
    assert_eq!(
        failure(db.find(nontemporal.at_pin(pin)).await),
        (
            ErrorKind::Usage,
            "temporal-read-dimension-selection-cardinality"
        ),
        "a pin is refused on a document of a nontemporal entity"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_wire_query_is_completed_against_its_entity_s_axes_when_it_is_read() {
    let database = database().await;
    let db = connect(&database).await.using_database_login();
    let document =
        |temporal| -> WireQuery { serde_json::from_value(document_json(&temporal)).unwrap() };
    let cardinality = (
        ErrorKind::Usage,
        "temporal-read-dimension-selection-cardinality",
    );
    database.query("drop table px.balance, px.price").await;
    assert_eq!(
        failure(db.find(Wire::query("Price")).await),
        cardinality,
        "a fluent read of a bitemporal entity names its Valid Time"
    );
    assert_eq!(
        failure(db.find(Wire::query("Balance").valid_time(Latest)).await),
        cardinality
    );
    let undeclared: WireQuery = serde_json::from_value(json!({
        "target": "Balance",
        "predicate": { "true": {} },
    }))
    .unwrap();
    assert_eq!(
        failure(db.find(undeclared).await),
        cardinality,
        "a document names every selection itself"
    );
    for (instant, code) in [
        ("June", "neutral-literal-type-mismatch"),
        (
            "2024-06-01T00:00:00.0000001Z",
            "neutral-literal-type-mismatch",
        ),
        ("2024-02-30T00:00:00Z", "neutral-literal-out-of-space"),
    ] {
        let query = document(json!({ "transaction-time": { "asOf": instant } }));
        assert_eq!(
            failure(db.find(query).await),
            (ErrorKind::Usage, code),
            "{instant}"
        );
    }
    let scan = document(json!({ "transaction-time": { "history": {} } }));
    assert_eq!(
        failure(db.find(scan).await),
        (ErrorKind::Usage, "query-feature-unsupported")
    );
    let by_end: WireQuery = serde_json::from_value(json!({
        "target": "Balance",
        "predicate": { "true": {} },
        "temporal": { "transaction-time": { "asOf": "latest" } },
        "orderBy": [{ "attr": "Balance.txEnd" }],
    }))
    .unwrap();
    assert_eq!(
        failure(db.find(by_end).await),
        (ErrorKind::Usage, "query-feature-unsupported")
    );
    let now: Result<WireQuery, _> = serde_json::from_value(document_json(
        &json!({ "transaction-time": { "asOf": "now" } }),
    ));
    assert!(now.unwrap_err().to_string().contains("`now`"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_document_is_diagnosed_then_its_selections_judged_before_any_row_is_read() {
    let database = database().await;
    let db = connect(&database).await.using_database_login();
    let document =
        |temporal| -> WireQuery { serde_json::from_value(document_json(&temporal)).unwrap() };
    let cardinality = (
        ErrorKind::Usage,
        "temporal-read-dimension-selection-cardinality",
    );
    database.query("drop table px.balance, px.price").await;
    for (target, temporal) in [
        ("Holder", json!({ "transaction-time": { "asOf": "June" } })),
        ("Price", json!({ "valid-time": { "asOf": "latest" } })),
    ] {
        let query: WireQuery = serde_json::from_value(json!({
            "target": target,
            "predicate": { "true": {} },
            "temporal": temporal,
        }))
        .unwrap();
        assert_eq!(
            failure(db.find(query).await),
            cardinality,
            "{target} {temporal}: before any instant is decoded"
        );
    }
    let undiagnosed: WireQuery = serde_json::from_value(json!({
        "target": "Balance",
        "predicate": { "isNull": { "path": "Balance.owner" } },
    }))
    .unwrap();
    assert_eq!(
        failure(db.find(undiagnosed).await),
        (ErrorKind::Usage, "path-unknown-member"),
        "the query is diagnosed before its selections are completed"
    );
    for (start, end) in [
        ("2024-06-01T00:00:00Z", "2024-06-01T00:00:00Z"),
        ("2024-07-01T00:00:00Z", "2024-06-01T00:00:00Z"),
    ] {
        let range = document(json!({
            "transaction-time": { "asOfRange": { "start": start, "end": end } }
        }));
        assert_eq!(
            failure(db.find(range).await),
            (ErrorKind::Usage, "query-clause-invalid"),
            "[{start}, {end})"
        );
    }
}

fn document_json(temporal: &serde_json::Value) -> serde_json::Value {
    json!({
        "target": "Balance",
        "predicate": { "true": {} },
        "temporal": temporal,
    })
}

#[tokio::test(flavor = "multi_thread")]
async fn a_stored_start_at_infinity_is_no_milestone_s() {
    let database = database().await;
    let db = connect(&database).await.using_database_login();
    database
        .query(
            "do $$ declare checked record; begin \
             for checked in select conname from pg_constraint \
             where conrelid = 'px.balance'::regclass and contype = 'c' loop \
             execute format('alter table px.balance drop constraint %I', checked.conname); \
             end loop; end $$; \
             update px.balance set in_z = 'infinity' where id = 2",
        )
        .await;
    let checked = db
        .find(Balance::all().order_by(|b| b.id.asc()))
        .checked()
        .await
        .unwrap();
    let outcomes: Vec<_> = checked
        .iter()
        .map(|root| {
            root.map(|b| b.id)
                .map_err(|invalid| invalid.issues()[0].code())
        })
        .collect();
    assert_eq!(outcomes, [Ok(1), Err("stored-data-leaf-undecodable")]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_temporal_entity_is_read_and_inserted_only_standing_alone() {
    let database = database().await;
    let db = connect(&database).await.using_database_login();
    let read = db
        .find(Balance::filter(|b| b.id.eq(2)))
        .one()
        .await
        .unwrap();
    database
        .query("drop table px.balance, px.price, px.holder, px.asset")
        .await;
    let unsupported = (ErrorKind::Usage, "entity-shape-unsupported");
    assert_eq!(
        failure(db.find(Balance::all().include(BalanceFields::holder)).await),
        unsupported
    );
    assert_eq!(
        failure(db.find(Holder::all().include(HolderFields::balances)).await),
        unsupported
    );
    assert_eq!(
        failure(db.find(Holder::filter(|h| h.balances().not_empty())).await),
        unsupported
    );
    assert_eq!(failure(db.find(Asset::all()).await), unsupported);
    assert_eq!(failure(db.find(Bond::all()).await), unsupported);
    db.transact(async |tx| {
        let bond = Bond {
            asset: Asset { id: 3 },
            coupon: 5,
        };
        assert_eq!(failure(tx.insert(bond).await), unsupported);
        let inserted = tx
            .insert(Balance {
                id: 3,
                account: "C".to_owned(),
                amount: 0,
            })
            .await?;
        assert_eq!(
            failure(tx.amend(inserted.edit(|b| b.amount.set(1))).await),
            unsupported
        );
        assert_eq!(
            failure(tx.amend(read.edit(|b| b.amount.set(1))).await),
            unsupported
        );
        assert_eq!(failure(tx.delete(&read).await), unsupported);
        Ok::<_, parallax::Error>(())
    })
    .await
    .unwrap_err();
}
