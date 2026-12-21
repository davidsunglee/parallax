mod common;

use common::{column, database, open};
use parallax_core::{
    Bind, Date, NeutralType, Numeric, PortError, Statement, TemporalBound, Time, Timestamp, Uuid,
    Value,
};

fn numeric(text: &str) -> Value {
    Value::Numeric(text.parse().unwrap())
}

fn numeric_type() -> NeutralType {
    NeutralType::numeric(1000, 100).unwrap()
}

/// Each value bound to a parameter of its server type and read back as its
/// Neutral Type.
fn round_trips() -> Vec<(&'static str, Value, NeutralType)> {
    let wide = format!("{}.{}", "9".repeat(60), "1".repeat(40));
    let timestamp =
        |microseconds| Value::Timestamp(Timestamp::from_unix_microseconds(microseconds).unwrap());
    let date = |year, month, day| Value::Date(Date::from_ymd(year, month, day).unwrap());
    let time = |hour, minute, second, micro| {
        Value::Time(Time::from_hms_micro(hour, minute, second, micro).unwrap())
    };
    let uuid = "0f1e2d3c-4b5a-6978-8796-a5b4c3d2e1f0"
        .parse::<Uuid>()
        .unwrap();
    [
        "0",
        "0.00",
        "-0.5",
        "1",
        "10000",
        "100000000",
        "0.0001",
        "0.00000000000000000000000000000000000000000000000001",
        "-99999999.99",
        "1234.5678",
        "170141183460469231731687303715884105727",
        "-170141183460469231731687303715884105728",
        "170141183460469231731687303715884105728",
        &wide,
        &format!("-{wide}"),
    ]
    .into_iter()
    .map(|text| ("numeric", numeric(text), numeric_type()))
    .chain([
        (
            "bytea",
            Value::Bytes(vec![0, 1, 0x7f, 0x80, 0xff]),
            NeutralType::Bytes,
        ),
        ("bytea", Value::Bytes(Vec::new()), NeutralType::Bytes),
        ("date", Value::Date(Date::MIN), NeutralType::Date),
        ("date", Value::Date(Date::MAX), NeutralType::Date),
        ("date", date(1970, 1, 1), NeutralType::Date),
        ("date", date(2000, 1, 1), NeutralType::Date),
        ("date", date(1999, 12, 31), NeutralType::Date),
        ("date", date(2024, 2, 29), NeutralType::Date),
        ("time", Value::Time(Time::MIN), NeutralType::Time),
        ("time", Value::Time(Time::MAX), NeutralType::Time),
        ("time", time(12, 30, 5, 250), NeutralType::Time),
        (
            "timestamptz",
            Value::Timestamp(Timestamp::MIN),
            NeutralType::Timestamp,
        ),
        (
            "timestamptz",
            Value::Timestamp(Timestamp::MAX),
            NeutralType::Timestamp,
        ),
        ("timestamptz", timestamp(0), NeutralType::Timestamp),
        ("timestamptz", timestamp(-1), NeutralType::Timestamp),
        (
            "timestamptz",
            timestamp(946_684_800_000_000),
            NeutralType::Timestamp,
        ),
        (
            "timestamptz",
            timestamp(1_733_700_000_123_456),
            NeutralType::Timestamp,
        ),
        ("uuid", Value::Uuid(uuid), NeutralType::Uuid),
        ("real", Value::Float32(f32::MAX), NeutralType::Float32),
        (
            "real",
            Value::Float32(f32::MIN_POSITIVE),
            NeutralType::Float32,
        ),
        (
            "double precision",
            Value::Float64(f64::MIN),
            NeutralType::Float64,
        ),
        (
            "double precision",
            Value::Float64(5e-324),
            NeutralType::Float64,
        ),
    ])
    .chain(
        [
            ("numeric", numeric_type()),
            ("bytea", NeutralType::Bytes),
            ("date", NeutralType::Date),
            ("time", NeutralType::Time),
            ("timestamptz", NeutralType::Timestamp),
            ("uuid", NeutralType::Uuid),
        ]
        .map(|(server_type, neutral_type)| (server_type, Value::Null, neutral_type)),
    )
    .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn each_scalar_value_round_trips_exactly_through_its_server_type() {
    let database = database().await;
    let runtime = open(database.endpoint()).await.unwrap();
    let lease = runtime.login_source().acquire(None).await.unwrap();
    let cases = round_trips();
    let mut read = Vec::new();
    for (server_type, value, neutral_type) in &cases {
        let sql = format!("select cast(? as {server_type})");
        read.extend(
            column(lease.as_ref(), &sql, [value.clone()], *neutral_type)
                .await
                .unwrap(),
        );
    }
    let spelled = |values: &[Value]| -> Vec<String> {
        values
            .iter()
            .map(|value| match value {
                Value::Numeric(numeric) => numeric.to_string(),
                other => format!("{other:?}"),
            })
            .collect()
    };
    let expected: Vec<_> = cases.into_iter().map(|(_, value, _)| value).collect();
    assert_eq!(spelled(&read), spelled(&expected));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_bound_value_reaches_the_server_as_its_canonical_text() {
    let database = database().await;
    let runtime = open(database.endpoint()).await.unwrap();
    let lease = runtime.login_source().acquire(None).await.unwrap();
    let read = column(
        lease.as_ref(),
        "select concat_ws(' ', cast(? as numeric), cast(? as timestamptz) at time zone 'UTC', \
         cast(? as date), cast(? as time), cast(? as uuid), encode(cast(? as bytea), 'hex'))",
        [
            numeric("-12.340"),
            Value::Timestamp(Timestamp::MAX),
            Value::Date(Date::MIN),
            Value::Time(Time::from_hms_micro(0, 0, 1, 5).unwrap()),
            Value::Uuid("00000000-0000-0000-0000-0000000000ff".parse().unwrap()),
            Value::Bytes(vec![0xab, 0x01]),
        ],
        NeutralType::String,
    )
    .await
    .unwrap();
    assert_eq!(
        read,
        [Value::String(
            "-12.340 9999-12-31 23:59:59.999999 0001-01-01 00:00:01.000005 \
             00000000-0000-0000-0000-0000000000ff ab01"
                .to_owned()
        )]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_stored_value_no_field_of_its_type_holds_is_a_cell_error() {
    let database = database().await;
    let runtime = open(database.endpoint()).await.unwrap();
    let lease = runtime.login_source().acquire(None).await.unwrap();
    let unsupported = [
        ("'NaN'::numeric", numeric_type()),
        ("'Infinity'::numeric", numeric_type()),
        ("'-Infinity'::numeric", numeric_type()),
        ("'infinity'::timestamptz", NeutralType::Timestamp),
        ("'-infinity'::timestamptz", NeutralType::Timestamp),
        (
            "'10000-01-01T00:00:00Z'::timestamptz",
            NeutralType::Timestamp,
        ),
        (
            "'0001-12-31 23:59:59.999999+00 BC'::timestamptz",
            NeutralType::Timestamp,
        ),
        ("'infinity'::date", NeutralType::Date),
        ("'-infinity'::date", NeutralType::Date),
        ("'10000-01-01'::date", NeutralType::Date),
        ("'0001-12-31 BC'::date", NeutralType::Date),
        ("'24:00:00'::time", NeutralType::Time),
    ];
    let mut refused = Vec::new();
    for (literal, neutral_type) in unsupported {
        let read = column(
            lease.as_ref(),
            &format!("select {literal}"),
            [],
            neutral_type,
        )
        .await;
        refused.push(match read {
            Err(PortError::Cell(error)) => Some((error.column(), error.neutral_type())),
            _ => None,
        });
    }
    let expected: Vec<_> = unsupported
        .iter()
        .map(|(_, neutral_type)| Some((0, *neutral_type)))
        .collect();
    assert_eq!(refused, expected);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_axis_end_round_trips_with_the_open_end_as_the_server_s_infinity() {
    let database = database().await;
    let runtime = open(database.endpoint()).await.unwrap();
    let lease = runtime.login_source().acquire(None).await.unwrap();
    let bounds = [
        TemporalBound::Infinity,
        TemporalBound::At(Timestamp::MIN),
        TemporalBound::At(Timestamp::MAX),
        TemporalBound::At(Timestamp::from_unix_microseconds(-1).unwrap()),
    ];
    let mut read = Vec::new();
    for bound in bounds {
        let statement = Statement::new(
            "select ?::timestamptz, ?::timestamptz = 'infinity'",
            vec![Bind::TemporalBound(bound), Bind::TemporalBound(bound)],
        );
        let rows = lease.execute_rows(&statement).await.unwrap();
        let row = rows.row(0);
        read.push((
            row.temporal_bound(0).unwrap(),
            row.value(1, NeutralType::Boolean).unwrap(),
        ));
    }
    let expected: Vec<_> = bounds
        .iter()
        .map(|bound| (Some(*bound), Value::Boolean(bound.is_infinity())))
        .collect();
    assert_eq!(read, expected);
    let stored = |literal: &str| {
        let statement = Statement::new(format!("select {literal}::timestamptz"), Vec::new());
        let lease = lease.as_ref();
        async move {
            let rows = lease.execute_rows(&statement).await.unwrap();
            rows.row(0)
                .temporal_bound(0)
                .map_err(|error| error.column())
        }
    };
    assert_eq!(stored("null").await, Ok(None));
    assert_eq!(
        stored("'2024-06-01T00:00:00Z'").await,
        Ok(Some(TemporalBound::At(
            "2024-06-01T00:00:00Z".parse().unwrap()
        )))
    );
    for refused in ["'-infinity'", "'10000-01-01T00:00:00Z'"] {
        assert_eq!(stored(refused).await, Err(0), "{refused}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn axis_ends_bound_as_one_array_keep_their_order_and_the_open_end() {
    let database = database().await;
    let runtime = open(database.endpoint()).await.unwrap();
    let lease = runtime.login_source().acquire(None).await.unwrap();
    let bounds = vec![
        TemporalBound::At("2024-06-01T00:00:00Z".parse().unwrap()),
        TemporalBound::Infinity,
        TemporalBound::At(Timestamp::MIN),
    ];
    let statement = Statement::new(
        "select bound, bound = 'infinity' from unnest(?::timestamptz[]) with ordinality \
         as bounds(bound, position) order by position",
        vec![Bind::TemporalBounds(bounds.clone())],
    );
    let rows = lease.execute_rows(&statement).await.unwrap();
    let read: Vec<_> = (0..rows.len())
        .map(|index| {
            let row = rows.row(index);
            (
                row.temporal_bound(0).unwrap(),
                row.value(1, NeutralType::Boolean).unwrap(),
            )
        })
        .collect();
    let expected: Vec<_> = bounds
        .iter()
        .map(|bound| (Some(*bound), Value::Boolean(bound.is_infinity())))
        .collect();
    assert_eq!(read, expected);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_cell_no_value_holds_binds_back_undecoded_as_its_own_server_type_only() {
    let database = database().await;
    let runtime = open(database.endpoint()).await.unwrap();
    let lease = runtime.login_source().acquire(None).await.unwrap();
    let mut matched = Vec::new();
    for literal in [
        "'infinity'::timestamptz",
        "'-infinity'::date",
        "'NaN'::numeric",
    ] {
        let fetched = lease
            .execute_rows(&Statement::new(
                format!("select {literal}, null::date"),
                Vec::new(),
            ))
            .await
            .unwrap();
        let row = fetched.row(0);
        assert_eq!(row.native(1), None, "a null has no undecoded form");
        let cell = row.native(0).unwrap();
        let compared = Statement::new(format!("select {literal} = ?"), vec![Bind::Native(cell)]);
        let rows = lease.execute_rows(&compared).await.unwrap();
        matched.push(rows.row(0).value(0, NeutralType::Boolean).unwrap());
    }
    assert_eq!(matched, vec![Value::Boolean(true); 3]);
    let infinity = lease
        .execute_rows(&Statement::new(
            "select 'infinity'::timestamptz",
            Vec::new(),
        ))
        .await
        .unwrap()
        .row(0)
        .native(0)
        .unwrap();
    let other_type = Statement::new("select ?::date", vec![Bind::Native(infinity)]);
    assert!(lease.execute_rows(&other_type).await.is_err());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_stored_numeric_wider_than_any_inline_coefficient_reads_exactly() {
    let database = database().await;
    let runtime = open(database.endpoint()).await.unwrap();
    let lease = runtime.login_source().acquire(None).await.unwrap();
    let text = format!("-{}.{}", "1234567890".repeat(10), "0987654321".repeat(5));
    let read = column(
        lease.as_ref(),
        &format!("select cast('{text}' as numeric)"),
        [],
        numeric_type(),
    )
    .await
    .unwrap();
    let Value::Numeric(read) = &read[0] else {
        panic!("a numeric column reads as a numeric value");
    };
    assert_eq!(read.to_string(), text);
    assert_eq!(read.scale(), 50);
    assert!(read.coefficient_i128().is_none());
    assert_eq!(*read, text.parse::<Numeric>().unwrap());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_value_its_parameter_s_server_type_cannot_take_fails_its_statement() {
    let database = database().await;
    let runtime = open(database.endpoint()).await.unwrap();
    let lease = runtime.login_source().acquire(None).await.unwrap();
    let refused = [
        ("text", Value::Date(Date::MIN)),
        ("date", Value::Time(Time::MIN)),
        ("time", Value::Timestamp(Timestamp::MIN)),
        ("timestamptz", Value::Uuid(Uuid::from_bytes([0; 16]))),
        ("uuid", numeric("1")),
        ("numeric", Value::Numeric(Numeric::from_i128(1, 70_000))),
    ];
    let mut failed = Vec::new();
    for (server_type, value) in refused {
        let sql = format!("select cast(? as {server_type})");
        failed.push(
            column(lease.as_ref(), &sql, [value], NeutralType::String)
                .await
                .is_err(),
        );
    }
    assert_eq!(failed, [true; 6]);
}
