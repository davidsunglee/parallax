mod common;

use common::{AppError, TestDatabase, adapter, binding, log_writes, logged_writes};
use parallax::prelude::*;
use parallax::{Concurrency, Database, ScopedDatabase, Snapshot, Wire, WireMember, WireQuery};
use parallax_fixture_db::{PINNED_POSTGRES, provisioner};
use std::time::Duration;
use tokio::time::sleep;

#[derive(Entity, Debug, Clone, PartialEq)]
#[parallax(strategy = table_per_concrete_subtype, optimistic_locking(version: i32))]
#[parallax(variants(Invoice, Memo, Receipt))]
pub struct Document {
    #[parallax(primary_key)]
    pub id: i64,
    pub title: String,
    pub folder: Option<i64>,
}

#[derive(Entity, Debug, Clone, PartialEq)]
#[parallax(role = abstract_subtype, variants(Invoice, Receipt))]
pub struct Financial {
    #[parallax(parent)]
    pub document: Document,
    pub currency: String,
}

#[derive(Entity, Debug, Clone, PartialEq)]
#[parallax(table = "invoice")]
pub struct Invoice {
    #[parallax(parent)]
    pub financial: Financial,
    pub due: Option<i64>,
}

#[derive(Entity, Debug, Clone, PartialEq)]
#[parallax(table = "receipt")]
pub struct Receipt {
    #[parallax(parent)]
    pub financial: Financial,
    pub paid: Option<i64>,
}

#[derive(Entity, Debug, Clone, PartialEq)]
#[parallax(table = "memo")]
pub struct Memo {
    #[parallax(parent)]
    pub document: Document,
    pub body: Option<String>,
}

#[derive(Entity, Debug, Clone, PartialEq)]
#[parallax(table = "folder")]
#[parallax(one_to_many(documents: Document, join(id = folder), order_by(id)))]
pub struct Folder {
    #[parallax(primary_key)]
    pub id: i64,
}

#[derive(Entity, Debug, Clone, PartialEq)]
#[parallax(strategy = table_per_concrete_subtype, variants(Circle, Square))]
pub struct Shape {
    #[parallax(primary_key)]
    pub id: i64,
}

#[derive(Entity, Debug, Clone, PartialEq)]
#[parallax(table = "circle")]
pub struct Circle {
    #[parallax(parent)]
    pub shape: Shape,
    pub radius: i32,
}

#[derive(Entity, Debug, Clone, PartialEq)]
#[parallax(table = "square")]
pub struct Square {
    #[parallax(parent)]
    pub shape: Shape,
    pub side: i32,
}

fn model() -> TypedModel {
    TypedModel::builder()
        .entity::<Document>()
        .entity::<Financial>()
        .entity::<Invoice>()
        .entity::<Receipt>()
        .entity::<Memo>()
        .entity::<Folder>()
        .entity::<Shape>()
        .entity::<Circle>()
        .entity::<Square>()
        .build()
        .unwrap()
}

/// A database holding, at version 1, invoices 1 and 3, receipt 2 and memo 4
/// in tables of their own, the folders 10 and 20 the first two are filed
/// in, and circle 1 and square 2 of the unversioned shapes, whose writes
/// are logged.
async fn database() -> TestDatabase {
    let database = provisioner().provision(&PINNED_POSTGRES).await;
    database
        .create_tables(model().domain_model(), binding())
        .await;
    database
        .query(
            "insert into px.invoice (id, title, folder, version, currency, due) values \
             (1, 'rent', 10, 1, 'EUR', 500), (3, 'power', null, 1, 'EUR', 80); \
             insert into px.receipt (id, title, folder, version, currency, paid) values \
             (2, 'lunch', 20, 1, 'USD', 12); \
             insert into px.memo (id, title, folder, version, body) values \
             (4, 'note', null, 1, 'hi'); \
             insert into px.folder (id) values (10), (20); \
             insert into px.circle (id, radius) values (1, 5); \
             insert into px.square (id, side) values (2, 2)",
        )
        .await;
    for table in ["px.invoice", "px.receipt", "px.memo"] {
        log_writes(&database, table).await;
    }
    database
}

async fn scope(database: &TestDatabase) -> ScopedDatabase {
    Database::connect(adapter(database), model(), binding())
        .await
        .unwrap()
        .using_database_login()
}

/// Each row of `table`, its columns joined in table order.
async fn rows(database: &TestDatabase, table: &str) -> Vec<String> {
    database
        .query(&format!(
            "select concat_ws(' ', variadic array(select coalesce(value, '-') from \
             json_each_text(row_to_json(t)))) from px.{table} t order by id"
        ))
        .await
        .into_iter()
        .filter_map(|row| row.into_iter().next().flatten())
        .collect()
}

/// Each node's variant, with the member only that variant holds.
fn variants(nodes: &Snapshot<Document>) -> Vec<(i64, String)> {
    nodes
        .iter()
        .map(|document| match document.variant() {
            DocumentVariant::Invoice(invoice) => {
                (invoice.id, format!("invoice due {:?}", invoice.due))
            }
            DocumentVariant::Memo(memo) => (memo.id, format!("memo {:?}", memo.body)),
            DocumentVariant::Receipt(receipt) => {
                (receipt.id, format!("receipt paid {:?}", receipt.paid))
            }
        })
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_concrete_subtype_writes_its_own_table_and_leaves_a_sibling_row_of_its_key() {
    let database = database().await;
    database
        .query(
            "insert into px.memo (id, title, version, body) values (1, 'aside', 1, null); \
             delete from px.write_log",
        )
        .await;
    let db = scope(&database).await;
    db.transact(async |tx| {
        let rent = tx.find(Invoice::filter(|i| i.id.eq(1))).one().await?;
        tx.delete(&rent).await?;
        let aside = tx.find(Memo::filter(|m| m.id.eq(1))).one().await?;
        tx.amend(aside.edit(|m| m.body.set(Some("kept".to_owned()))))
            .await?;
        tx.insert(Receipt {
            financial: Financial {
                document: Document {
                    id: 5,
                    title: "taxi".to_owned(),
                    folder: None,
                },
                currency: "EUR".to_owned(),
            },
            paid: Some(30),
        })
        .await?;
        Ok::<_, AppError>(())
    })
    .await
    .unwrap();
    assert_eq!(
        logged_writes(&database).await,
        [
            "delete from px.invoice where id = $1 and version = $2",
            "insert into px.receipt(id, title, folder, version, currency, paid) values \
             ($1, $2, $3, $4, $5, $6)",
            "update px.memo set version = $1, body = $2 where id = $3 and version = $4",
        ],
        "no write names a tag"
    );
    assert_eq!(rows(&database, "invoice").await, ["3 power - 1 EUR 80"]);
    assert_eq!(
        rows(&database, "memo").await,
        ["1 aside - 2 kept", "4 note - 1 hi"]
    );
    assert_eq!(
        rows(&database, "receipt").await,
        ["2 lunch 20 1 USD 12", "5 taxi - 1 EUR 30"]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn an_abstract_position_reads_each_concrete_table_as_nodes_of_its_variants() {
    let database = database().await;
    let db = scope(&database).await;
    let documents = db
        .find(Document::all().order_by(|d| d.id.asc()))
        .await
        .unwrap();
    assert_eq!(
        variants(&documents),
        [
            (1, "invoice due Some(500)".to_owned()),
            (2, "receipt paid Some(12)".to_owned()),
            (3, "invoice due Some(80)".to_owned()),
            (4, r#"memo Some("hi")"#.to_owned()),
        ]
    );
    assert!(
        documents
            .iter()
            .all(|document| document.version() == "1".parse().unwrap())
    );
    let euros = db
        .find(Financial::filter(|f| f.currency.eq("EUR")).order_by(|f| f.id.desc()))
        .await
        .unwrap();
    assert_eq!(
        euros
            .iter()
            .map(|financial| match financial.variant() {
                FinancialVariant::Invoice(invoice) => (invoice.title.clone(), invoice.due),
                FinancialVariant::Receipt(receipt) => (receipt.title.clone(), receipt.paid),
            })
            .collect::<Vec<_>>(),
        [
            ("power".to_owned(), Some(80)),
            ("rent".to_owned(), Some(500))
        ]
    );
    let wire = db.find(Wire::query("Document")).await.unwrap();
    let mut shown = wire
        .iter()
        .map(|node| {
            let wire = node.to_wire();
            [
                "id",
                "_type",
                "currency",
                "due",
                "paid",
                "body",
                "family_variant",
            ]
            .map(|name| match wire.member(name) {
                Some(WireMember::Value(value)) => format!("{value:?}"),
                _ => "absent".to_owned(),
            })
        })
        .collect::<Vec<_>>();
    shown.sort();
    assert_eq!(
        shown[1],
        [
            "Int64(2)",
            r#"String("Receipt")"#,
            r#"String("USD")"#,
            "absent",
            "Int64(12)",
            "absent",
            "absent"
        ]
    );
    assert_eq!(
        shown[3],
        [
            "Int64(4)",
            r#"String("Memo")"#,
            "absent",
            "absent",
            "absent",
            r#"String("hi")"#,
            "absent"
        ]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn an_abstract_page_and_stream_window_the_union_of_every_concrete_table() {
    let database = database().await;
    let db = scope(&database).await;
    let page = db
        .page(Document::all().order_by(|d| d.title.asc()), 2)
        .offset(1)
        .await
        .unwrap();
    assert_eq!(
        (
            page.iter()
                .map(|document| document.title.clone())
                .collect::<Vec<_>>(),
            page.has_next()
        ),
        (vec!["note".to_owned(), "power".to_owned()], true)
    );
    for size in [1, 2, 3] {
        let mut stream = db
            .stream(Document::all().order_by(|d| d.folder.asc()))
            .page_size(size);
        let mut streamed = Vec::new();
        while let Some(document) = stream.try_next().await.unwrap() {
            streamed.push(document.id);
        }
        assert_eq!(
            streamed,
            [1, 2, 3, 4],
            "pages of {size} read the nulls each seek past a folder leaves out"
        );
    }
    let mut stream = db
        .stream(Financial::all().order_by(|f| f.folder.asc().nulls_first()))
        .page_size(1);
    let mut financial = Vec::new();
    while let Some(document) = stream.try_next().await.unwrap() {
        financial.push(document.id);
    }
    assert_eq!(financial, [3, 1, 2]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_window_deep_in_one_concrete_table_bounds_each_branch_past_its_offset() {
    let database = database().await;
    install_writable(&database).await;
    database
        .query(
            "insert into px.invoice (id, title, folder, version, currency, due) values \
             (5, 'alpha', null, 1, 'EUR', null), (6, 'beta', null, 1, 'EUR', null), \
             (7, 'gamma', null, 1, 'EUR', null)",
        )
        .await;
    let db = scope(&database).await;
    let by_title = || Document::all().order_by(|d| d.title.asc());
    let page = db.page(by_title(), 1).offset(4).await.unwrap();
    let titles: Vec<String> = page.iter().map(|d| d.title.clone()).collect();
    assert_eq!(
        (titles, page.has_next()),
        (vec!["note".to_owned()], true),
        "the invoices before the window still leave each branch the rows the window reaches"
    );
    let capped = db
        .find(Document::all().order_by(|d| d.title.desc()).limit(3))
        .await
        .unwrap();
    let titles: Vec<String> = capped.iter().map(|d| d.title.clone()).collect();
    assert_eq!(titles, ["rent", "power", "note"]);
    db.with_concurrency_preference(Concurrency::Locking)
        .transact(async |tx| {
            let page = tx.page(by_title(), 1).offset(4).await?;
            let titles: Vec<String> = page.iter().map(|d| d.title.clone()).collect();
            assert_eq!((titles, page.has_next()), (vec!["note".to_owned()], true));
            assert_eq!(
                [
                    writable(&database, "memo", 4).await,
                    writable(&database, "invoice", 3).await,
                    writable(&database, "invoice", 5).await,
                    writable(&database, "invoice", 7).await,
                    writable(&database, "receipt", 2).await,
                    writable(&database, "invoice", 1).await,
                ],
                [false, false, true, true, true, true],
                "the bounded candidates lock the delivered row and its lookahead alone"
            );
            Ok::<_, AppError>(())
        })
        .await
        .unwrap();
}

/// Installs `px.writable`, which runs a statement on the control connection
/// under a short lock timeout and answers whether it ran rather than waited
/// on a lock another session holds.
async fn install_writable(database: &TestDatabase) {
    database
        .query(
            "create function px.writable(statement text) returns boolean language plpgsql as \
             $$ begin perform set_config('lock_timeout', '200ms', true); execute statement; \
             return true; exception when lock_not_available then return false; end $$",
        )
        .await;
}

/// Whether the control connection can update the row of `table` keyed `id`
/// while the sessions reading it hold their locks.
async fn writable(database: &TestDatabase, table: &str, id: i64) -> bool {
    let answer = database
        .query(&format!(
            "select px.writable('update px.{table} set id = id where id = {id}')"
        ))
        .await;
    answer[0][0].as_deref() == Some("t")
}

/// Waits until a session waits on a lock, failing the test after ten
/// seconds.
async fn a_statement_waits(database: &TestDatabase) {
    for _ in 0..200 {
        let waiting = database
            .query(
                "select count(*) from pg_stat_activity \
                 where datname = current_database() and wait_event_type = 'Lock'",
            )
            .await;
        if waiting[0][0].as_deref() != Some("0") {
            return;
        }
        sleep(Duration::from_millis(50)).await;
    }
    panic!("no statement waited on the uncommitted write");
}

/// The text of the last statement the session idle in its transaction ran.
async fn last_statement(database: &TestDatabase) -> String {
    let rows = database
        .query(
            "select query from pg_stat_activity where datname = current_database() \
             and state = 'idle in transaction'",
        )
        .await;
    rows[0][0].clone().unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_locking_read_over_several_concrete_tables_locks_exactly_the_rows_it_returns() {
    let database = database().await;
    install_writable(&database).await;
    database
        .query("insert into px.memo (id, title, folder, version, body) values (5, 'aside', null, 1, null)")
        .await;
    let db = scope(&database).await;
    let locking = db.with_concurrency_preference(Concurrency::Locking);
    locking
        .transact(async |tx| {
            let filed = tx.find(Document::filter(|d| d.folder.gt(0))).await?;
            let mut ids: Vec<i64> = filed.iter().map(|document| document.id).collect();
            ids.sort_unstable();
            assert_eq!(ids, [1, 2]);
            assert_eq!(
                [
                    writable(&database, "invoice", 1).await,
                    writable(&database, "receipt", 2).await,
                    writable(&database, "invoice", 3).await,
                    writable(&database, "memo", 5).await,
                ],
                [false, false, true, true],
                "each branch locks its selected rows and leaves the rows it skips writable"
            );
            Ok::<_, AppError>(())
        })
        .await
        .unwrap();
    locking
        .transact(async |tx| {
            let page = tx
                .page(Document::all().order_by(|d| d.title.asc()), 1)
                .offset(1)
                .await?;
            let titles: Vec<String> = page.iter().map(|d| d.title.clone()).collect();
            assert_eq!((titles, page.has_next()), (vec!["lunch".to_owned()], true));
            assert_eq!(
                [
                    writable(&database, "receipt", 2).await,
                    writable(&database, "memo", 4).await,
                    writable(&database, "memo", 5).await,
                    writable(&database, "invoice", 1).await,
                ],
                [false, false, true, true],
                "a page locks the rows it delivers and its lookahead, never a skipped or later row"
            );
            let capped = tx
                .find(Document::all().order_by(|d| d.title.desc()).limit(2))
                .await?;
            let titles: Vec<String> = capped.iter().map(|d| d.title.clone()).collect();
            assert_eq!(titles, ["rent", "power"]);
            assert!(!writable(&database, "invoice", 3).await);
            let wire = tx.find(Wire::query("Financial")).await?;
            assert_eq!(wire.len(), 3);
            let mut stream = tx
                .stream(Document::all().order_by(|d| d.title.asc()))
                .page_size(2);
            let mut streamed = Vec::new();
            while let Some(document) = stream.try_next().await? {
                streamed.push(document.id);
            }
            assert_eq!(streamed, [5, 2, 4, 3, 1]);
            Ok::<_, AppError>(())
        })
        .await
        .unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_locking_union_read_waits_for_a_writer_returns_its_commit_and_licenses_a_write() {
    let database = database().await;
    let db = scope(&database).await;
    let locking = db.with_concurrency_preference(Concurrency::Locking);
    database
        .query("begin; update px.memo set body = 'later' where id = 4")
        .await;
    let (uncapped, ()) = tokio::join!(
        locking.transact(async |tx| {
            let documents = tx.find(Document::all()).await?;
            Ok::<_, AppError>(variants(&documents))
        }),
        async {
            a_statement_waits(&database).await;
            database.query("commit").await;
        }
    );
    assert!(
        uncapped
            .unwrap()
            .contains(&(4, r#"memo Some("later")"#.to_owned())),
        "a branch that waited reads the committed row"
    );
    database
        .query("begin; update px.receipt set paid = 99 where id = 2")
        .await;
    let (capped, ()) = tokio::join!(
        locking.transact(async |tx| {
            let documents = tx
                .find(Document::all().order_by(|d| d.id.asc()).limit(3))
                .await?;
            let read = last_statement(&database).await;
            let receipt = documents.iter().find(|d| d.id == 2).unwrap();
            let DocumentVariant::Receipt(receipt) = receipt.variant() else {
                return Err(AppError::Declined);
            };
            let paid = receipt.paid;
            database.query("delete from px.write_log").await;
            tx.amend(receipt.edit(|r| r.paid.set(Some(7)))).await?;
            Ok::<_, AppError>((variants(&documents), paid, read))
        }),
        async {
            a_statement_waits(&database).await;
            database.query("commit").await;
        }
    );
    let (documents, paid, read) = capped.unwrap();
    assert_eq!(
        (documents.len(), paid),
        (3, Some(99)),
        "the capped read returns the locked row's committed state"
    );
    assert!(
        read.starts_with("with p as (") && read.contains("limit $1) union all ("),
        "the read is one statement, selecting its candidates in bounded branches: {read}"
    );
    assert_eq!(
        logged_writes(&database).await,
        ["update px.receipt set version = $1, paid = $2 where id = $3"],
        "the row the read locked takes an ungated write"
    );
    assert_eq!(rows(&database, "receipt").await, ["2 lunch 20 2 USD 7"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_subtype_test_reads_the_tables_of_the_concretes_it_selects_and_answers_false_elsewhere() {
    let database = database().await;
    let db = scope(&database).await;
    let find = async |predicate: fn(&DocumentFields) -> parallax::Predicate<Document>| {
        let documents = db.find(Document::filter(predicate)).await.unwrap();
        let mut ids: Vec<i64> = documents.iter().map(|document| document.id).collect();
        ids.sort_unstable();
        ids
    };
    assert_eq!(find(DocumentFields::is_a::<Financial>).await, [1, 2, 3]);
    assert_eq!(
        find(|d| d
            .is_a_where::<Invoice>(|i| i.due.gt(100))
            .or(d.is_a::<Memo>()))
        .await,
        [1, 4]
    );
    assert_eq!(
        find(|d| d
            .title
            .eq("note")
            .or(d.is_a_where::<Receipt>(|r| r.paid.eq(12))))
        .await,
        [2, 4],
        "each table's branch binds what its own text writes"
    );
    assert_eq!(find(|d| d.is_a::<Financial>().not()).await, [4]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_narrowed_navigation_over_concrete_tables_quantifies_and_includes_its_selection_alone() {
    let database = database().await;
    let db = scope(&database).await;
    let folders = async |predicate: fn(&FolderFields) -> parallax::Predicate<Folder>| {
        let folders = db.find(Folder::filter(predicate)).await.unwrap();
        let mut ids: Vec<i64> = folders.iter().map(|folder| folder.id).collect();
        ids.sort_unstable();
        ids
    };
    assert_eq!(
        folders(|f| f.documents().narrow::<Invoice>().any(|i| i.due.gt(100))).await,
        [10]
    );
    assert_eq!(
        folders(|f| f.documents().narrow::<Financial>().not_empty()).await,
        [10, 20]
    );
    assert_eq!(
        folders(|f| f.documents().narrow::<Memo>().is_empty()).await,
        [10, 20]
    );
    assert_eq!(
        folders(|f| f.documents().narrow::<Invoice>().all(|i| i.due.gt(100))).await,
        [10, 20],
        "a folder whose documents hold no invoice satisfies what every invoice satisfies"
    );
    let snapshot = db
        .find(Folder::all().include(|f| f.documents().narrow::<Receipt>()))
        .await
        .unwrap();
    let receipts: Vec<(i64, Vec<i64>)> = snapshot
        .iter()
        .map(|folder| {
            let receipts = folder.view(|f| f.documents().narrow::<Receipt>()).unwrap();
            (
                folder.id,
                receipts.iter().map(|receipt| receipt.id).collect(),
            )
        })
        .collect();
    assert_eq!(receipts, [(10, vec![]), (20, vec![2])]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_locking_result_narrowed_to_one_concrete_reads_its_table_alone_and_two_their_union() {
    let database = database().await;
    let db = scope(&database).await;
    let narrowed = |to: serde_json::Value| -> WireQuery {
        serde_json::from_value(serde_json::json!({
            "target": "Document",
            "predicate": { "true": {} },
            "narrowTo": to,
            "orderBy": [{ "attr": "Document.title", "direction": "asc" }],
        }))
        .unwrap()
    };
    let titles = |snapshot: Snapshot<Wire>| -> Vec<String> {
        snapshot
            .iter()
            .map(|node| match node.to_wire().member("title") {
                Some(WireMember::Value(value)) => format!("{value:?}"),
                other => format!("{other:?}"),
            })
            .collect()
    };
    assert_eq!(
        titles(
            db.find(narrowed(serde_json::json!(["Invoice", "Memo"])))
                .await
                .unwrap()
        ),
        [
            r#"String("note")"#,
            r#"String("power")"#,
            r#"String("rent")"#
        ]
    );
    db.with_concurrency_preference(Concurrency::Locking)
        .transact(async |tx| {
            assert_eq!(
                titles(tx.find(narrowed(serde_json::json!(["Memo"]))).await?),
                [r#"String("note")"#]
            );
            assert_eq!(
                titles(
                    tx.find(narrowed(serde_json::json!(["Invoice", "Memo"])))
                        .await?
                ),
                [
                    r#"String("note")"#,
                    r#"String("power")"#,
                    r#"String("rent")"#
                ],
                "a narrowing to two tables locks its union"
            );
            Ok::<_, AppError>(())
        })
        .await
        .unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn an_unversioned_family_over_concrete_tables_reads_locked_in_any_writable_transaction() {
    let database = database().await;
    install_writable(&database).await;
    let db = scope(&database).await;
    db.transact(async |tx| {
        let shapes = tx.find(Shape::all()).await?;
        assert_eq!(shapes.len(), 2);
        assert!(!writable(&database, "circle", 1).await);
        let square = shapes.iter().find_map(|shape| match shape.variant() {
            ShapeVariant::Square(square) => Some(square),
            ShapeVariant::Circle(_) => None,
        });
        let square = square.ok_or(AppError::Declined)?;
        tx.amend(square.edit(|s| s.side.set(3))).await?;
        Ok::<_, AppError>(())
    })
    .await
    .unwrap();
    assert_eq!(rows(&database, "square").await, ["2 3"]);
    assert_eq!(rows(&database, "circle").await, ["1 5"]);
}
