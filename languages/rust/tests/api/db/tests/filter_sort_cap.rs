//! A flat read filtered by the scalar Predicate algebra, ordered and capped,
//! in its Typed and document spellings.

mod common;

use common::{Wallet, WalletFields, database, failure, scope};
use parallax::prelude::*;
use parallax::{
    ErrorKind, Predicate, ScopedDatabase, Snapshot, TypedQuery, Value, Wire, WireQuery,
};
use serde_json::{Value as Json, json};

/// A database holding four wallets: ada, grace, lin with a note of mixed
/// case, and mo with no note.
async fn wallets() -> (common::TestDatabase, ScopedDatabase) {
    let database = database().await;
    database
        .query(
            "insert into px.wallet (id, owner, balance, note) values \
             (3, 'lin', 250, 'Rainy 50% Day'), (4, 'mo', 75, null)",
        )
        .await;
    let db = scope(&database).await;
    (database, db)
}

fn document(query: &Json) -> WireQuery {
    serde_json::from_value(query.clone()).unwrap()
}

fn typed_ids(snapshot: &Snapshot<Wallet>) -> Vec<i64> {
    snapshot.iter().map(|wallet| wallet.id).collect()
}

fn wire_ids(snapshot: &Snapshot<Wire>) -> Vec<i64> {
    snapshot
        .iter()
        .map(|node| match node.to_wire().get("id") {
            Some(Value::Int64(id)) => *id,
            other => panic!("a wallet's key is an int64, not {other:?}"),
        })
        .collect()
}

fn sorted(mut ids: Vec<i64>) -> Vec<i64> {
    ids.sort_unstable();
    ids
}

/// The predicate node of kind `kind` with body `body`.
fn node(kind: &str, body: &Json) -> Json {
    over(&json!({ kind: body }))
}

/// The query document over wallets with `predicate`.
fn over(predicate: &Json) -> Json {
    json!({ "target": "Wallet", "predicate": predicate })
}

/// Each operator on a value, its Typed and document spellings, and the
/// wallets they select.
fn value_operators() -> Vec<(Predicate<Wallet>, Json, Vec<i64>)> {
    let w = &Wallet::FIELDS;
    let at = |kind: &str, body: Json| node(kind, &body);
    let compare =
        |kind: &str, value: i64| at(kind, json!({ "path": "Wallet.balance", "value": value }));
    vec![
        (w.balance.ne(250), compare("notEq", 250), vec![1, 4]),
        (w.balance.lt(100), compare("lessThan", 100), vec![4]),
        (
            w.balance.le(100),
            compare("lessThanEquals", 100),
            vec![1, 4],
        ),
        (w.balance.gt(100), compare("greaterThan", 100), vec![2, 3]),
        (
            w.balance.ge(250),
            compare("greaterThanEquals", 250),
            vec![2, 3],
        ),
        (
            w.balance.between(75, 100),
            at(
                "between",
                json!({ "path": "Wallet.balance", "lower": 75, "upper": 100 }),
            ),
            vec![1, 4],
        ),
        (
            w.balance.between(250, 250),
            at(
                "between",
                json!({ "path": "Wallet.balance", "lower": 250, "upper": 250 }),
            ),
            vec![2, 3],
        ),
        (
            w.id.not_in([1_i64, 2]),
            at("notIn", json!({ "path": "Wallet.id", "values": [1, 2] })),
            vec![3, 4],
        ),
        (
            w.note.is_in(Vec::<String>::new()),
            at("in", json!({ "path": "Wallet.note", "values": [] })),
            vec![],
        ),
        (
            w.note.not_in(Vec::<String>::new()),
            at("notIn", json!({ "path": "Wallet.note", "values": [] })),
            vec![2, 3],
        ),
        (
            w.note.is_null(),
            at("isNull", json!({ "path": "Wallet.note" })),
            vec![1, 4],
        ),
        (
            w.note.is_not_null(),
            at("isNotNull", json!({ "path": "Wallet.note" })),
            vec![2, 3],
        ),
    ]
}

/// Each string operator and constant, its Typed and document spellings, and
/// the wallets they select.
fn text_operators() -> Vec<(Predicate<Wallet>, Json, Vec<i64>)> {
    let w = &Wallet::FIELDS;
    let at = |kind: &str, body: Json| node(kind, &body);
    let text = |kind: &str, value: &str, case_insensitive: bool| {
        at(
            kind,
            json!({ "path": "Wallet.note", "value": value, "caseInsensitive": case_insensitive }),
        )
    };
    vec![
        (w.note.like("%a%"), text("like", "%a%", false), vec![2, 3]),
        (w.note.not_like("s%"), text("notLike", "s%", false), vec![3]),
        (
            w.note.starts_with("Rain"),
            text("startsWith", "Rain", false),
            vec![3],
        ),
        (
            w.note.ends_with("% Day"),
            text("endsWith", "% Day", false),
            vec![3],
        ),
        (
            w.note.contains("50%"),
            text("contains", "50%", false),
            vec![3],
        ),
        (w.owner.contains("_"), text("contains", "_", false), vec![]),
        (
            w.note.ignoring_case().starts_with("rAIN"),
            text("startsWith", "rAIN", true),
            vec![3],
        ),
        (
            w.note.ignoring_case().like("SAV%"),
            text("like", "SAV%", true),
            vec![2],
        ),
        (
            w.note.ignoring_case().not_like("sav%"),
            text("notLike", "sav%", true),
            vec![3],
        ),
        (
            w.note.ignoring_case().ends_with("DAY"),
            text("endsWith", "DAY", true),
            vec![3],
        ),
        (
            w.note.ignoring_case().contains("INGS"),
            text("contains", "INGS", true),
            vec![2],
        ),
        (
            w.balance.eq(250).not(),
            at(
                "not",
                json!({ "operand": { "eq": { "path": "Wallet.balance", "value": 250 } } }),
            ),
            vec![1, 4],
        ),
        (Predicate::always(), at("true", json!({})), vec![1, 2, 3, 4]),
        (Predicate::never(), at("false", json!({})), vec![]),
    ]
}

async fn agree(cases: Vec<(Predicate<Wallet>, Json, Vec<i64>)>) {
    let (_database, db) = wallets().await;
    for (typed, documented, expected) in cases {
        let read = sorted(typed_ids(
            &db.find(Wallet::filter(|_| typed)).await.unwrap(),
        ));
        assert_eq!(read, expected, "{documented}");
        let spelled = sorted(wire_ids(&db.find(document(&documented)).await.unwrap()));
        assert_eq!(spelled, expected, "{documented}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn each_value_operator_selects_the_same_rows_typed_and_documented() {
    agree(value_operators()).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn each_string_operator_selects_the_same_rows_typed_and_documented() {
    agree(text_operators()).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_match_ignoring_case_folds_its_pattern_as_the_database_folds_the_text() {
    let (database, db) = wallets().await;
    database
        .query("insert into px.wallet (id, owner, balance, note) values (5, 'kim', 10, 'ΟΣ')")
        .await;
    let typed = db
        .find(Wallet::filter(|w| w.note.ignoring_case().contains("ΟΣ")))
        .await
        .unwrap();
    assert_eq!(
        typed_ids(&typed),
        [5],
        "a final sigma folds as its text does"
    );
    let documented = node(
        "contains",
        &json!({ "path": "Wallet.note", "value": "ΟΣ", "caseInsensitive": true }),
    );
    assert_eq!(
        wire_ids(&db.find(document(&documented)).await.unwrap()),
        [5]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_method_chain_groups_a_disjunction_it_conjoins_in_the_order_it_was_written() {
    let (_database, db) = wallets().await;
    let read = async |predicate: fn(&WalletFields) -> Predicate<Wallet>| {
        sorted(typed_ids(
            &db.find(Wallet::filter(predicate)).await.unwrap(),
        ))
    };
    let grouped = read(|w| w.id.eq(1).or(w.id.eq(2)).and(w.balance.gt(100))).await;
    let nested = read(|w| w.id.eq(1).or(w.id.eq(2).and(w.balance.gt(100)))).await;
    let flattened = read(|w| w.id.eq(1).or(w.id.eq(2)).or(w.id.eq(4))).await;
    let conjoined = read(|w| {
        w.balance
            .ge(75)
            .and(w.balance.le(250))
            .and(w.id.eq(1).or(w.id.eq(3)))
    })
    .await;
    assert_eq!(
        [grouped, nested, flattened, conjoined],
        [vec![2], vec![1, 2], vec![1, 2, 4], vec![1, 3]]
    );
    let documented = over(&json!({ "and": { "operands": [
        { "group": { "operand": { "or": { "operands": [
            { "eq": { "path": "Wallet.id", "value": 1 } },
            { "eq": { "path": "Wallet.id", "value": 2 } },
        ] } } } },
        { "greaterThan": { "path": "Wallet.balance", "value": 100 } },
    ] } }));
    assert_eq!(
        wire_ids(&db.find(document(&documented)).await.unwrap()),
        [2]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn an_ordering_sorts_by_each_key_in_turn_with_nulls_where_it_places_them() {
    let (_database, db) = wallets().await;
    let typed = async |query: TypedQuery<Wallet>| typed_ids(&db.find(query).await.unwrap());
    assert_eq!(
        typed(Wallet::all().order_by(|w| (w.balance.desc(), w.id.asc()))).await,
        [2, 3, 1, 4]
    );
    assert_eq!(
        typed(Wallet::all().order_by(|w| (w.note.asc(), w.id.desc()))).await,
        [3, 2, 4, 1]
    );
    assert_eq!(
        typed(Wallet::all().order_by(|w| (w.note.asc().nulls_first(), w.id.asc()))).await,
        [1, 4, 3, 2]
    );
    assert_eq!(
        typed(Wallet::all().order_by(|w| (w.note.desc().nulls_last(), w.id.asc()))).await,
        [2, 3, 1, 4]
    );
    assert_eq!(
        typed(Wallet::all().order_by(|w| (w.note.desc(), w.id.asc()))).await,
        [2, 3, 1, 4],
        "a key sorts its nulls last unless told otherwise"
    );
    assert_eq!(
        typed(
            Wallet::all()
                .order_by(|w| w.id.asc())
                .order_by(|w| w.id.desc())
        )
        .await,
        [4, 3, 2, 1],
        "a later ordering replaces an earlier one"
    );
    let documented = json!({
        "target": "Wallet",
        "predicate": { "true": {} },
        "orderBy": [
            { "attr": "Wallet.note", "direction": "asc", "nulls": "first" },
            { "attr": "Wallet.id", "direction": "desc" },
        ],
    });
    assert_eq!(
        wire_ids(&db.find(document(&documented)).await.unwrap()),
        [4, 1, 3, 2]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_cap_returns_the_first_rows_of_the_ordering_and_strict_cardinality_honours_it() {
    let (_database, db) = wallets().await;
    let by_balance = || Wallet::all().order_by(|w| (w.balance.desc(), w.id.asc()));
    assert_eq!(
        typed_ids(&db.find(by_balance().limit(3)).await.unwrap()),
        [2, 3, 1]
    );
    assert_eq!(
        typed_ids(&db.find(by_balance().limit(9).limit(2)).await.unwrap()),
        [2, 3],
        "a later cap replaces an earlier one"
    );
    let first = db.find(by_balance().limit(1)).one().await.unwrap();
    assert_eq!(first.id, 2);
    let optional = db.find(by_balance().limit(1)).optional().await.unwrap();
    assert_eq!(optional.map(|wallet| wallet.id), Some(2));
    assert_eq!(
        failure(db.find(by_balance().limit(2)).one().await),
        (ErrorKind::TooManyResults, "too-many-results-found")
    );
    let documented = json!({
        "target": "Wallet",
        "predicate": { "greaterThanEquals": { "path": "Wallet.balance", "value": 100 } },
        "orderBy": [{ "attr": "Wallet.id", "direction": "desc" }],
        "limit": 2,
    });
    assert_eq!(
        wire_ids(&db.find(document(&documented)).await.unwrap()),
        [3, 2]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_query_the_model_refuses_fails_before_any_statement() {
    let (database, db) = wallets().await;
    database.query("drop table px.wallet").await;
    let usage = |code| (ErrorKind::Usage, code);
    let typed = [
        (
            Wallet::filter(|w| w.balance.between(100, 99)),
            "between-bounds-inverted",
        ),
        (Wallet::all().limit(0), "query-clause-invalid"),
        (
            Wallet::all().order_by(|w| (w.id.asc(), w.balance.desc(), w.id.desc())),
            "sort-key-duplicate-attribute",
        ),
    ];
    for (query, code) in typed {
        assert_eq!(failure(db.find(query).await), usage(code), "{code}");
    }
    let refused = [
        (
            over(&json!({ "between": { "path": "Wallet.balance", "lower": 9, "upper": 1 } })),
            "between-bounds-inverted",
        ),
        (
            over(&json!({ "isNull": { "path": "Wallet.owner" } })),
            "null-check-non-nullable-member",
        ),
        (
            over(&json!({ "startsWith": { "path": "Wallet.balance", "value": "1" } })),
            "string-predicate-non-string-member",
        ),
        (
            over(&json!({ "greaterThan": { "value": 1 } })),
            "predicate-subject-outside-scope",
        ),
        (
            over(&json!({ "lessThan": { "path": "Wallet.balance", "value": "low" } })),
            "neutral-literal-type-mismatch",
        ),
        (
            over(&json!({ "eq": { "path": "Wallet.balance.cents", "value": 1 } })),
            "path-unknown-member",
        ),
        (
            json!({
                "target": "Wallet",
                "predicate": { "true": {} },
                "orderBy": [{ "attr": "Wallet.purse" }],
            }),
            "path-unknown-member",
        ),
        (
            json!({
                "target": "Wallet",
                "predicate": { "true": {} },
                "orderBy": [{ "attr": "Reading.id" }],
            }),
            "attribute-outside-active-position",
        ),
        (
            json!({
                "target": "Wallet",
                "predicate": { "true": {} },
                "orderBy": [
                    { "attr": "Wallet.note", "direction": "desc" },
                    { "attr": "Wallet.note", "nulls": "first" },
                ],
            }),
            "sort-key-duplicate-attribute",
        ),
    ];
    for (spelled, code) in refused {
        assert_eq!(
            failure(db.find(document(&spelled)).await),
            usage(code),
            "{spelled}"
        );
    }
}
