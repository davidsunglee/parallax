mod common;

use common::{WriterLeases, database, open};
use parallax_core::{Bind, NeutralType, Statement, Value};

#[tokio::test(flavor = "multi_thread")]
async fn sql_null_and_a_whole_json_null_read_as_no_document_alike() {
    let database = database().await;
    let runtime = open(database.endpoint()).await.unwrap();
    let lease = runtime.login_source().lease(None).await.unwrap();
    let statement = Statement::new(
        "select null::jsonb, 'null'::jsonb, ' null '::json, '{\"a\": [1, null]}'::jsonb, \
         '[]'::json",
        Vec::new(),
    );
    let rows = lease.execute_rows(&statement).await.unwrap();
    let row = rows.row(0);
    let cells: Vec<_> = (0..row.width())
        .map(|cell| row.json(cell).unwrap())
        .collect();
    assert_eq!(
        cells,
        [None, None, None, Some(r#"{"a": [1, null]}"#), Some("[]")]
    );
    assert!(row.json(0).is_ok());
    let text = Statement::new("select 'x'::text", Vec::new());
    let rows = lease.execute_rows(&text).await.unwrap();
    assert!(rows.row(0).json(0).is_err());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_document_binds_as_jsonb_and_sql_null_as_none() {
    let database = database().await;
    let runtime = open(database.endpoint()).await.unwrap();
    let lease = runtime.login_source().lease(None).await.unwrap();
    let document = r#"{"city":"Zürich","tags":["a"]}"#;
    let statement = Statement::new(
        "select ?::jsonb -> 'tags' ->> 0, ?::jsonb is null, ?::json ->> 'city'",
        vec![
            Bind::Json(Some(document.to_owned())),
            Bind::Json(None),
            Bind::Json(Some(document.to_owned())),
        ],
    );
    let rows = lease.execute_rows(&statement).await.unwrap();
    let row = rows.row(0);
    assert_eq!(
        (
            row.value(0, NeutralType::String).unwrap(),
            row.value(1, NeutralType::Boolean).unwrap(),
            row.value(2, NeutralType::String).unwrap(),
        ),
        (
            Value::String("a".to_owned()),
            Value::Boolean(true),
            Value::String("Zürich".to_owned()),
        )
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn documents_bound_as_one_array_keep_their_order_and_their_nulls() {
    let database = database().await;
    let runtime = open(database.endpoint()).await.unwrap();
    let lease = runtime.login_source().lease(None).await.unwrap();
    let statement = Statement::new(
        "select document from unnest(cast(? as jsonb[])) with ordinality \
         as documents(document, position) order by position",
        vec![Bind::JsonArray(vec![
            Some(r#"{"b":1}"#.to_owned()),
            None,
            Some("[]".to_owned()),
        ])],
    );
    let rows = lease.execute_rows(&statement).await.unwrap();
    let read: Vec<_> = (0..rows.len())
        .map(|index| rows.row(index).json(0).unwrap().map(str::to_owned))
        .collect();
    assert_eq!(
        read,
        [Some(r#"{"b": 1}"#.to_owned()), None, Some("[]".to_owned())]
    );
}
