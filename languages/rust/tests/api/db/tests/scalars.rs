mod common;

use common::{
    AppError, TestDatabase, adapter, app_failure, binding, failure, retype_column, store_literal,
};
use parallax::prelude::*;
use parallax::{
    Database, Date, ErrorKind, Numeric, ScopedDatabase, Time, Timestamp, Uuid, Value, Wire,
};
use parallax_fixture_db::{PINNED_POSTGRES, provisioner};

/// An entity with a field of each Parallax value type, required and
/// nullable, keyed by a UUID.
#[derive(Entity, Debug, Clone, PartialEq)]
#[parallax(table = "sample")]
pub struct Sample {
    #[parallax(primary_key)]
    pub id: Uuid,
    #[parallax(numeric(60, 20))]
    pub amount: Numeric,
    #[parallax(numeric(9, 3))]
    pub rate: Option<Numeric>,
    pub payload: Vec<u8>,
    pub digest: Option<Vec<u8>>,
    pub day: Date,
    pub due: Option<Date>,
    pub at: Time,
    pub until: Option<Time>,
    pub stamp: Timestamp,
    pub seen: Option<Timestamp>,
    pub other: Option<Uuid>,
    pub ratio: f32,
    pub measure: Option<f64>,
}

/// An entity whose fields are the community types the features convert.
#[derive(Entity, Debug, Clone, PartialEq)]
#[parallax(table = "community")]
pub struct Community {
    #[parallax(primary_key)]
    pub id: uuid::Uuid,
    #[parallax(numeric(18, 4))]
    pub price: rust_decimal::Decimal,
    pub stamp: jiff::Timestamp,
    pub day: Option<jiff::civil::Date>,
    pub at: Option<jiff::civil::Time>,
}

/// An entity holding an instant natively, beside one whose field is the
/// narrower `jiff::Timestamp`.
#[derive(Entity, Debug, Clone, PartialEq)]
#[parallax(table = "native_event")]
pub struct NativeEvent {
    #[parallax(primary_key)]
    pub id: i32,
    pub at: Timestamp,
}

#[derive(Entity, Debug, Clone, PartialEq)]
#[parallax(table = "jiff_event")]
pub struct JiffEvent {
    #[parallax(primary_key)]
    pub id: i32,
    pub at: jiff::Timestamp,
}

fn model() -> TypedModel {
    TypedModel::builder()
        .entity::<Sample>()
        .entity::<Community>()
        .entity::<NativeEvent>()
        .entity::<JiffEvent>()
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

async fn connect(database: &TestDatabase) -> Database {
    Database::connect(adapter(database), model(), binding())
        .await
        .unwrap()
}

async fn scope(database: &TestDatabase) -> ScopedDatabase {
    connect(database).await.using_database_login()
}

fn uuid(text: &str) -> Uuid {
    text.parse().unwrap()
}

fn numeric(text: &str) -> Numeric {
    text.parse().unwrap()
}

/// A sample at each type's upper boundary, with every nullable field set.
fn full() -> Sample {
    Sample {
        id: uuid("6a1f0c9e-35b2-4d87-9e60-0b7c2f4d1a35"),
        amount: numeric(&format!("{}.{}", "9".repeat(40), "9".repeat(20))),
        rate: Some(numeric("-123456.789")),
        payload: vec![0, 0xff, 0x10],
        digest: Some(Vec::new()),
        day: Date::MAX,
        due: Some(Date::MIN),
        at: Time::MAX,
        until: Some(Time::MIN),
        stamp: Timestamp::MAX,
        seen: Some(Timestamp::MIN),
        other: Some(uuid("ffffffff-ffff-ffff-ffff-ffffffffffff")),
        ratio: f32::MIN_POSITIVE,
        measure: Some(f64::MAX),
    }
}

/// A sample with every nullable field null.
fn sparse() -> Sample {
    Sample {
        id: uuid("00000000-0000-0000-0000-000000000000"),
        amount: numeric("-0.00000000000000000001"),
        rate: None,
        payload: Vec::new(),
        digest: None,
        day: Date::from_ymd(2024, 2, 29).unwrap(),
        due: None,
        at: Time::from_hms_micro(12, 0, 0, 1).unwrap(),
        until: None,
        stamp: Timestamp::from_unix_microseconds(-1).unwrap(),
        seen: None,
        other: None,
        ratio: -0.0,
        measure: None,
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn every_parallax_value_type_round_trips_through_a_typed_entity() {
    let database = database().await;
    let db = scope(&database).await;
    db.transact(async |tx| {
        tx.insert(full()).await?;
        tx.insert(sparse()).await?;
        Ok::<_, AppError>(())
    })
    .await
    .unwrap();
    let read = db
        .transact(async |tx| {
            let full = tx
                .find(Sample::filter(|s| s.id.eq(full().id)))
                .one()
                .await?;
            let sparse = tx
                .find(Sample::filter(|s| s.amount.eq(sparse().amount)))
                .one()
                .await?;
            Ok::<_, AppError>(((*full).clone(), (*sparse).clone()))
        })
        .await
        .unwrap();
    assert_eq!(
        read,
        (
            full(),
            Sample {
                ratio: 0.0,
                ..sparse()
            }
        )
    );
    assert_eq!(read.0.amount.to_string(), full().amount.to_string());
    assert_eq!(
        database
            .query(
                "select amount, rate, encode(payload, 'hex'), day, due, at, stamp at time zone 'UTC' \
                 from px.sample where id = '6a1f0c9e-35b2-4d87-9e60-0b7c2f4d1a35'"
            )
            .await,
        [[
            Some(full().amount.to_string()),
            Some("-123456.789".to_owned()),
            Some("00ff10".to_owned()),
            Some("9999-12-31".to_owned()),
            Some("0001-01-01".to_owned()),
            Some("23:59:59.999999".to_owned()),
            Some("9999-12-31 23:59:59.999999".to_owned()),
        ]]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_numeric_compares_only_with_a_value_its_declared_precision_holds() {
    let database = database().await;
    let db = scope(&database).await;
    let invalid = (ErrorKind::Usage, "operand-invalid");
    assert_eq!(
        failure(db.find(Wire::query("Sample").eq("rate", 1_i64)).await),
        invalid
    );
    assert_eq!(
        failure(
            db.find(Wire::query("Sample").eq("rate", numeric("1234567.000")))
                .await
        ),
        invalid
    );
    let document = serde_json::json!({
        "target": "Sample",
        "predicate": { "eq": { "path": "Sample.rate", "value": "1234567.000" } }
    });
    let document: parallax::WireQuery = serde_json::from_value(document).unwrap();
    assert_eq!(
        failure(db.find(document).await),
        (ErrorKind::Usage, "neutral-literal-out-of-space")
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_numeric_takes_its_declared_scale_and_refuses_one_it_cannot_hold() {
    let database = database().await;
    let db = scope(&database).await;
    let rate = db
        .transact(async |tx| {
            let inserted = tx
                .insert(Sample {
                    rate: Some(numeric("1.5")),
                    ..sparse()
                })
                .await?;
            tx.amend(inserted.edit(|s| s.amount.set(numeric("2"))))
                .await?;
            Ok::<_, AppError>(inserted.to_wire().get("rate").cloned())
        })
        .await
        .unwrap();
    assert_eq!(rate, Some(Value::Numeric(numeric("1.500"))));
    assert_eq!(
        database.query("select amount, rate from px.sample").await,
        [[
            Some(format!("2.{}", "0".repeat(20))),
            Some("1.500".to_owned())
        ]]
    );
    let finer = db
        .transact(async |tx| {
            tx.insert(Sample {
                rate: Some(numeric("1.2345")),
                ..full()
            })
            .await?;
            Ok::<_, AppError>(())
        })
        .await;
    assert_eq!(
        app_failure(finer),
        (ErrorKind::Usage, "field-value-unstorable")
    );
    let wider = db
        .transact(async |tx| {
            tx.insert(Sample {
                rate: Some(numeric("1234567")),
                ..full()
            })
            .await?;
            Ok::<_, AppError>(())
        })
        .await;
    assert_eq!(
        app_failure(wider),
        (ErrorKind::Usage, "field-value-unstorable")
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_uuid_key_selects_amends_and_deletes_its_object() {
    let database = database().await;
    let db = scope(&database).await;
    db.transact(async |tx| {
        tx.insert(full()).await?;
        tx.insert(sparse()).await?;
        Ok::<_, AppError>(())
    })
    .await
    .unwrap();
    db.transact(async |tx| {
        let full = tx
            .find(Wire::query("Sample").eq("id", full().id))
            .one()
            .await?;
        tx.amend(full.edit(|s| s.set("payload", Value::Bytes(vec![1, 2]))))
            .await?;
        let sparse = tx
            .find(Sample::filter(|s| s.id.eq(sparse().id)))
            .one()
            .await?;
        tx.delete(&sparse).await?;
        Ok::<_, AppError>(())
    })
    .await
    .unwrap();
    assert_eq!(
        database
            .query("select id, encode(payload, 'hex') from px.sample")
            .await,
        [[
            Some("6a1f0c9e-35b2-4d87-9e60-0b7c2f4d1a35".to_owned()),
            Some("0102".to_owned())
        ]]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_wire_value_serializes_each_scalar_in_its_canonical_spelling() {
    let database = database().await;
    let db = scope(&database).await;
    let wire = db
        .transact(async |tx| {
            let inserted = tx.insert(sparse()).await?;
            Ok::<_, AppError>(inserted.to_wire())
        })
        .await
        .unwrap();
    let json = serde_json::to_value(&wire).unwrap();
    assert_eq!(
        json,
        serde_json::json!({
            "id": "00000000-0000-0000-0000-000000000000",
            "amount": "-0.00000000000000000001",
            "rate": null,
            "payload": "",
            "digest": null,
            "day": "2024-02-29",
            "due": null,
            "at": "12:00:00.000001",
            "until": null,
            "stamp": "1969-12-31T23:59:59.999999Z",
            "seen": null,
            "other": null,
            "ratio": 0.0,
            "measure": null,
        })
    );
    let full = db
        .transact(async |tx| {
            let inserted = tx.insert(full()).await?;
            Ok::<_, AppError>(serde_json::to_value(inserted.to_wire()).unwrap())
        })
        .await
        .unwrap();
    assert_eq!(full["payload"], "00ff10");
    assert_eq!(full["at"], "23:59:59.999999");
    assert_eq!(full["until"], "00:00:00");
    assert_eq!(full["stamp"], "9999-12-31T23:59:59.999999Z");
}

#[tokio::test(flavor = "multi_thread")]
async fn community_field_types_round_trip_through_parallax_values() {
    let database = database().await;
    let db = scope(&database).await;
    let community = Community {
        id: uuid::Uuid::from_u128(0x1234_5678_9abc_def0_1234_5678_9abc_def0),
        price: rust_decimal::Decimal::new(-123_456_789, 4),
        stamp: jiff::Timestamp::from_microsecond(1_733_700_000_123_456).unwrap(),
        day: Some(jiff::civil::date(1, 1, 1)),
        at: Some(jiff::civil::time(23, 59, 59, 999_999_000)),
    };
    let expected = community.clone();
    db.transact(async |tx| {
        tx.insert(community.clone()).await?;
        Ok::<_, AppError>(())
    })
    .await
    .unwrap();
    let read = db
        .transact(async |tx| {
            let read = tx
                .find(Community::filter(|c| c.stamp.eq(expected.stamp)))
                .one()
                .await?;
            Ok::<_, AppError>((*read).clone())
        })
        .await
        .unwrap();
    assert_eq!(read, expected);
    assert_eq!(
        database
            .query("select price, stamp at time zone 'UTC', day, at from px.community")
            .await,
        [[
            Some("-12345.6789".to_owned()),
            Some("2024-12-08 23:20:00.123456".to_owned()),
            Some("0001-01-01".to_owned()),
            Some("23:59:59.999999".to_owned()),
        ]]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_community_value_parallax_cannot_store_is_refused_where_it_is_given() {
    let database = database().await;
    let db = scope(&database).await;
    let community = |stamp, day| Community {
        id: uuid::Uuid::nil(),
        price: rust_decimal::Decimal::ONE,
        stamp,
        day,
        at: None,
    };
    let finer = jiff::Timestamp::from_nanosecond(1).unwrap();
    let whole = jiff::Timestamp::UNIX_EPOCH;
    let refusals = [
        community(finer, None),
        community(whole, Some(jiff::civil::date(0, 12, 31))),
    ];
    for refused in refusals {
        let result = db
            .transact(async |tx| {
                tx.insert(refused.clone()).await?;
                Ok::<_, AppError>(())
            })
            .await;
        assert_eq!(
            app_failure(result),
            (ErrorKind::Usage, "field-value-unstorable")
        );
    }
    let amended = db
        .transact(async |tx| {
            let inserted = tx.insert(community(whole, None)).await?;
            tx.amend(inserted.edit(|c| c.stamp.set(finer))).await?;
            Ok::<_, AppError>(())
        })
        .await;
    assert_eq!(
        app_failure(amended),
        (ErrorKind::Usage, "field-value-unstorable")
    );
    let compared = db
        .transact(async |tx| {
            tx.find(Community::filter(|c| c.stamp.eq(finer))).await?;
            Ok::<_, AppError>(())
        })
        .await;
    assert_eq!(app_failure(compared), (ErrorKind::Usage, "operand-invalid"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_value_parallax_cannot_store_is_refused_in_admission_order() {
    let database = database().await;
    let db = scope(&database).await;
    let finer = jiff::Timestamp::from_nanosecond(1).unwrap();
    let finer_time = jiff::civil::time(1, 0, 0, 1);
    let too_wide = rust_decimal::Decimal::from(10_i64.pow(15));
    let whole = Community {
        id: uuid::Uuid::nil(),
        price: rust_decimal::Decimal::ONE,
        stamp: jiff::Timestamp::UNIX_EPOCH,
        day: None,
        at: None,
    };
    db.transact(async |tx| tx.insert(whole.clone()).await.map(drop))
        .await
        .unwrap();
    let refused_field = |error: parallax::Error| {
        assert_eq!(
            (error.kind(), error.code()),
            (ErrorKind::Usage, "field-value-unstorable")
        );
        ["price", "stamp", "at"]
            .into_iter()
            .find(|field| error.to_string().contains(&format!("the field {field} ")))
            .unwrap()
    };
    let standalone = db.find(Community::all()).one().await.unwrap();
    db.transact(async |tx| {
        // The value is judged before the evidence a standalone read lacks.
        let unbacked = tx.amend(standalone.edit(|c| c.stamp.set(finer))).await;
        assert_eq!(refused_field(unbacked.unwrap_err()), "stamp");
        let earlier_invalid = Community {
            id: uuid::Uuid::max(),
            price: too_wide,
            stamp: finer,
            ..whole.clone()
        };
        assert_eq!(
            refused_field(tx.insert(earlier_invalid).await.unwrap_err()),
            "price"
        );
        let read = tx.find(Community::all()).one().await?;
        let refused = |edit| async { refused_field(tx.amend(edit).await.unwrap_err()) };
        assert_eq!(
            refused(read.edit(|c| {
                c.price.set(too_wide);
                c.stamp.set(finer);
            }))
            .await,
            "price"
        );
        assert_eq!(
            refused(read.edit(|c| {
                c.at.set(Some(finer_time));
                c.stamp.set(finer);
            }))
            .await,
            "at"
        );
        Ok::<_, AppError>(())
    })
    .await
    .unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn the_upper_bound_instant_reads_natively_and_refuses_a_narrower_field() {
    let database = database().await;
    database
        .query(
            "insert into px.native_event values (1, '9999-12-31T23:59:59.999999Z'); \
             insert into px.jiff_event values (1, '9999-12-31T23:59:59.999999Z')",
        )
        .await;
    let db = scope(&database).await;
    let native = db
        .transact(async |tx| {
            let event = tx.find(NativeEvent::all()).one().await?;
            Ok::<_, AppError>(event.at)
        })
        .await
        .unwrap();
    assert_eq!(native, Timestamp::MAX);
    let wire = db
        .transact(async |tx| {
            let event = tx.find(Wire::query("JiffEvent")).one().await?;
            Ok::<_, AppError>(event.to_wire().get("at").cloned())
        })
        .await
        .unwrap();
    assert_eq!(wire, Some(Value::Timestamp(Timestamp::MAX)));
    let narrower = db
        .transact(async |tx| {
            tx.find(JiffEvent::all()).await?;
            Ok::<_, AppError>(())
        })
        .await;
    let Err(AppError::Parallax(error)) = narrower else {
        panic!("expected a Parallax failure, got {narrower:?}");
    };
    assert_eq!(
        (error.kind(), error.code()),
        (ErrorKind::Usage, "field-value-out-of-range")
    );
    assert!(error.to_string().contains("the field at"));
    let checked = db
        .transact(async |tx| {
            tx.find(JiffEvent::all()).checked().await?;
            Ok::<_, AppError>(())
        })
        .await;
    assert_eq!(
        app_failure(checked),
        (ErrorKind::Usage, "field-value-out-of-range"),
        "a value the field's type cannot hold is no stored-data issue"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_stored_value_its_field_does_not_admit_is_classified_and_a_numeric_reads_as_stored() {
    let database = database().await;
    database
        .query(
            "insert into px.native_event values (1, '2024-01-01T00:00:00Z'); \
             insert into px.sample (id, amount, rate, payload, day, at, stamp, ratio) values \
             ('00000000-0000-0000-0000-000000000001', 1, null, '', '2024-01-01', '00:00', \
             '2024-01-01T00:00:00Z', 1), \
             ('00000000-0000-0000-0000-000000000002', 1, null, '', '2024-01-01', '00:00', \
             '2024-01-01T00:00:00Z', 1)",
        )
        .await;
    retype_column(&database, "sample", "rate", "numeric").await;
    store_literal(&database, "native_event", "at", 1, "'infinity'").await;
    let [off_scale, not_finite] = [
        "'00000000-0000-0000-0000-000000000001'",
        "'00000000-0000-0000-0000-000000000002'",
    ];
    store_literal(&database, "sample", "rate", off_scale, "1.2345").await;
    store_literal(&database, "sample", "ratio", not_finite, "'NaN'").await;
    let db = scope(&database).await;
    let infinite = db
        .transact(async |tx| {
            tx.find(NativeEvent::all()).await?;
            Ok::<_, AppError>(())
        })
        .await;
    let undecodable = (ErrorKind::InvalidData, "stored-data-leaf-undecodable");
    assert_eq!(app_failure(infinite), undecodable);
    let sample = |id: &'static str| {
        db.transact(async move |tx| {
            let sample = tx
                .find(Wire::query("Sample").eq("id", uuid(id)))
                .one()
                .await?;
            Ok::<_, AppError>(sample.to_wire().get("rate").cloned())
        })
    };
    assert_eq!(
        sample("00000000-0000-0000-0000-000000000001")
            .await
            .unwrap(),
        Some(Value::Numeric(numeric("1.2345")))
    );
    assert_eq!(
        app_failure(sample("00000000-0000-0000-0000-000000000002").await),
        undecodable
    );
}
