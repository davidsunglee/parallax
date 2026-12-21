mod common;

use common::{WriterLeases, database, open};
use parallax_core::{
    Bind, Date, NeutralType, PortConnection, PortError, Statement, Time, Timestamp, Uuid, Value,
};

/// `values` bound as one array of `element`s to a parameter of the server
/// type `array_type`'s array, and read back in order.
async fn elements(
    lease: &dyn PortConnection,
    array_type: &str,
    element: NeutralType,
    values: Vec<Value>,
) -> Result<Vec<Value>, PortError> {
    let statement = Statement::new(
        format!(
            "select element from unnest(cast(? as {array_type}[])) \
             with ordinality as bound(element, position) order by position"
        ),
        vec![Bind::Array(element, values)],
    );
    let rows = lease.execute_rows(&statement).await?;
    (0..rows.len())
        .map(|row| rows.row(row).value(0, element).map_err(PortError::Cell))
        .collect()
}

/// An array of each Neutral Type, a null among its elements, with the
/// server type its cast names.
fn arrays() -> Vec<(&'static str, NeutralType, Vec<Value>)> {
    let numeric = |text: &str| Value::Numeric(text.parse().unwrap());
    vec![
        (
            "boolean",
            NeutralType::Boolean,
            vec![Value::Boolean(true), Value::Null, Value::Boolean(false)],
        ),
        (
            "int",
            NeutralType::Int32,
            vec![Value::Int32(i32::MIN), Value::Null, Value::Int32(7)],
        ),
        (
            "bigint",
            NeutralType::Int64,
            vec![Value::Int64(i64::MAX), Value::Int64(-1), Value::Null],
        ),
        (
            "real",
            NeutralType::Float32,
            vec![Value::Null, Value::Float32(0.5)],
        ),
        (
            "double precision",
            NeutralType::Float64,
            vec![Value::Float64(f64::MIN), Value::Null],
        ),
        (
            "decimal",
            NeutralType::numeric(40, 4).unwrap(),
            vec![
                numeric("100.00"),
                Value::Null,
                numeric("-123456789012345678901234567890.1234"),
            ],
        ),
        (
            "text",
            NeutralType::String,
            vec![
                Value::from("Mira"),
                Value::from(""),
                Value::Null,
                Value::from("a,{b}\"c"),
            ],
        ),
        (
            "bytea",
            NeutralType::Bytes,
            vec![Value::Bytes(vec![0, 0xff]), Value::Null],
        ),
        (
            "date",
            NeutralType::Date,
            vec![Value::Date(Date::MIN), Value::Null, Value::Date(Date::MAX)],
        ),
        (
            "time",
            NeutralType::Time,
            vec![Value::Time(Time::MAX), Value::Null],
        ),
        (
            "timestamptz",
            NeutralType::Timestamp,
            vec![
                Value::Timestamp(Timestamp::MIN),
                Value::Null,
                Value::Timestamp(Timestamp::MAX),
            ],
        ),
        (
            "uuid",
            NeutralType::Uuid,
            vec![Value::Uuid(Uuid::from_bytes([7; 16])), Value::Null],
        ),
    ]
}

#[tokio::test(flavor = "multi_thread")]
async fn an_array_of_each_neutral_type_binds_its_elements_in_order_nulls_included() {
    let database = database().await;
    let runtime = open(database.endpoint()).await.unwrap();
    let lease = runtime.login_source().lease(None).await.unwrap();
    for (array_type, element, values) in arrays() {
        let read = elements(lease.as_ref(), array_type, element, values.clone())
            .await
            .unwrap();
        assert_eq!(read, values, "an array of {array_type}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn an_empty_array_binds_an_array_of_no_elements() {
    let database = database().await;
    let runtime = open(database.endpoint()).await.unwrap();
    let lease = runtime.login_source().lease(None).await.unwrap();
    let statement = Statement::new(
        "select cardinality(cast(? as bigint[])), cast(? as bigint) = any(cast(? as bigint[]))",
        vec![
            Bind::Array(NeutralType::Int64, Vec::new()),
            Bind::Scalar(Value::Int64(1)),
            Bind::Array(NeutralType::Int64, Vec::new()),
        ],
    );
    let rows = lease.execute_rows(&statement).await.unwrap();
    assert_eq!(
        (
            rows.row(0).value(0, NeutralType::Int32).unwrap(),
            rows.row(0).value(1, NeutralType::Boolean).unwrap()
        ),
        (Value::Int32(0), Value::Boolean(false))
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn an_array_its_parameter_s_server_type_cannot_take_fails_its_statement() {
    let database = database().await;
    let runtime = open(database.endpoint()).await.unwrap();
    let lease = runtime.login_source().lease(None).await.unwrap();
    let refused = [
        ("text[]", NeutralType::Int64, vec![Value::Int64(1)]),
        ("bigint[]", NeutralType::Int64, vec![Value::from("1")]),
        ("bigint", NeutralType::Int64, vec![Value::Int64(1)]),
    ];
    let mut failed = Vec::new();
    for (server_type, element, values) in refused {
        let statement = Statement::new(
            format!("select cast(? as {server_type}) is null"),
            vec![Bind::Array(element, values)],
        );
        failed.push(matches!(
            lease.execute_rows(&statement).await.err(),
            Some(PortError::Database(_))
        ));
    }
    assert_eq!(failed, [true; 3]);
}
