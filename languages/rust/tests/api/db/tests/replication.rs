//! What each read sees of the writer's commits when the reader is a standby
//! that may lag: every shape of read, in each representation and under each
//! Storage Layout.

mod common;

use std::sync::Mutex;

use common::{AppError, binding, drained};
use parallax::prelude::*;
use parallax::{
    Database, IsolationLevel, Node, Query, ReadPolicy, Representation, ScopedDatabase, Value, Wire,
};
use parallax_fixture_db::{
    DEFAULT_ROLE, PINNED_POSTGRES, ReplicationPair, TENANT_ROLE, provisioner,
};
use parallax_postgres::{PostgresAdapter, PostgresEndpoint, PostgresRole};

#[derive(Entity, Debug, Clone, PartialEq)]
#[parallax(table = "ledger")]
pub struct Ledger {
    #[parallax(primary_key)]
    pub id: i64,
    pub memo: String,
}

#[derive(Entity, Debug, Clone, PartialEq)]
#[parallax(table = "folio", storage(document(column = "payload")))]
pub struct Folio {
    #[parallax(primary_key)]
    pub id: i64,
    pub memo: String,
}

fn model() -> TypedModel {
    TypedModel::builder()
        .entity::<Ledger>()
        .entity::<Folio>()
        .build()
        .unwrap()
}

/// A pair holding objects 1 and 2 of each entity.
async fn pair() -> ReplicationPair {
    let pair = provisioner().replicate(&PINNED_POSTGRES).await;
    let primary = pair.primary();
    primary
        .create_tables(model().domain_model(), binding())
        .await;
    primary
        .query(
            "insert into px.ledger (id, memo) values (1, 'first'), (2, 'second'); \
             insert into px.folio (id, payload) values \
             (1, '{\"memo\": \"first\"}'), (2, '{\"memo\": \"second\"}')",
        )
        .await;
    for role in [DEFAULT_ROLE, TENANT_ROLE] {
        primary.grant_tables("px", role).await;
    }
    pair
}

const SEEDED: [i64; 2] = [1, 2];
const WITH_ADDED: [i64; 4] = [1, 2, 3, 4];

/// A root that writes through `writer` and reads from the pair's standby.
async fn root(pair: &ReplicationPair, writer: PostgresEndpoint) -> Database {
    let adapter = PostgresAdapter::builder(writer)
        .reader(pair.standby_endpoint())
        .build();
    Database::connect(adapter, model(), binding())
        .await
        .unwrap()
}

/// Adds objects 3 and 4 of each entity.
async fn add(db: &ScopedDatabase) {
    db.transact(async |tx| {
        for id in [3, 4] {
            let memo = format!("added {id}");
            tx.insert(Ledger {
                id,
                memo: memo.clone(),
            })
            .await?;
            tx.insert(Folio { id, memo }).await?;
        }
        Ok::<_, AppError>(())
    })
    .await
    .unwrap();
}

fn keys<R: Representation>(nodes: impl IntoIterator<Item = Node<R>>) -> Vec<i64> {
    nodes
        .into_iter()
        .map(|node| match node.to_wire().get("id") {
            Some(Value::Int64(id)) => *id,
            other => panic!("a key is an integer, not {other:?}"),
        })
        .collect()
}

/// The keys `query` delivers through a stream of one-root pages.
async fn streamed<Q: Query>(reader: &impl Readable, query: Q) -> Vec<i64> {
    let (roots, ended) = drained(&mut reader.stream(query).page_size(1)).await;
    assert!(ended.is_none());
    keys(roots)
}

/// The keys `query` finds.
async fn found<Q: Query>(reader: &impl Readable, query: Q) -> Vec<i64> {
    let mut found = keys(&reader.find(query).await.unwrap());
    found.sort_unstable();
    found
}

/// Asserts that eager and streamed reads of both entities, Typed and Wire,
/// each deliver the objects `expected` names.
async fn assert_every_read_sees(reader: &impl Readable, expected: &[i64]) {
    for (entity, typed) in [
        ("Ledger", found(reader, Ledger::all()).await),
        ("Ledger", streamed(reader, Ledger::all()).await),
        ("Folio", found(reader, Folio::all()).await),
        ("Folio", streamed(reader, Folio::all()).await),
    ] {
        assert_eq!(typed, expected, "Typed {entity}");
    }
    for entity in ["Ledger", "Folio"] {
        let eager = found(reader, Wire::query(entity)).await;
        let paged = streamed(reader, Wire::query(entity)).await;
        assert_eq!((eager, paged), (expected.to_vec(), expected.to_vec()));
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_commit_that_waits_for_the_standby_is_there_for_every_read_after_it() {
    let pair = pair().await;
    let root = root(&pair, pair.primary().application_endpoint()).await;
    let db = root.using_database_login();
    add(&db).await;
    assert_every_read_sees(&db, &WITH_ADDED).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn every_read_sees_what_its_policy_s_server_has_applied() {
    let pair = pair().await;
    let root = root(&pair, pair.unwaiting_endpoint()).await;
    let login = root.using_database_login();
    let role = PostgresRole::new(TENANT_ROLE).unwrap();
    let principal = root.using_principal("ada", role).unwrap();

    let paused = pair.pause_replay().await;
    add(&login).await;
    for db in [&login, &principal] {
        for (policy, seen) in [
            (ReadPolicy::ReaderOnly, &SEEDED[..]),
            (ReadPolicy::ReaderPreferred, &SEEDED),
            (ReadPolicy::WriterOnly, &WITH_ADDED),
        ] {
            assert_every_read_sees(&db.with_read_policy(policy).unwrap(), seen).await;
        }
    }
    paused.resume().await;
    for db in [&login, &principal] {
        assert_every_read_sees(db, &WITH_ADDED).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_transaction_sees_what_the_server_its_mode_selects_has_applied() {
    let pair = pair().await;
    let root = root(&pair, pair.unwaiting_endpoint()).await;
    let reading = root.using_database_login();
    let preferring = reading
        .with_read_policy(ReadPolicy::ReaderPreferred)
        .unwrap();

    let _paused = pair.pause_replay().await;
    add(&reading).await;
    let written = reading
        .transact(async |tx| Ok::<_, AppError>(found(tx, Ledger::all()).await))
        .await
        .unwrap();
    assert_eq!(written, WITH_ADDED, "a writable transaction");
    for (db, isolation, seen) in [
        (&reading, IsolationLevel::ReadCommitted, &SEEDED[..]),
        (&reading, IsolationLevel::RepeatableRead, &SEEDED),
        (&preferring, IsolationLevel::RepeatableRead, &SEEDED),
        (&preferring, IsolationLevel::Serializable, &WITH_ADDED),
    ] {
        db.with_isolation(isolation)
            .read_only(async |tx| {
                assert_every_read_sees(tx, seen).await;
                Ok::<_, AppError>(())
            })
            .await
            .unwrap();
    }
}

/// Reads `query`'s first root from the lagging standby, then the rest once it
/// has replayed the objects added.
async fn streamed_across_replay<Q: Query + 'static>(query: impl Fn() -> Q) -> Vec<i64> {
    let pair = pair().await;
    let root = root(&pair, pair.unwaiting_endpoint()).await;
    let db = root.using_database_login();
    let paused = pair.pause_replay().await;
    add(&db).await;
    assert_eq!(streamed(&db, query()).await, SEEDED);
    let mut stream = db.stream(query()).page_size(1);
    let first = stream.try_next().await.unwrap().unwrap();
    paused.resume().await;
    let (rest, ended) = drained(&mut stream).await;
    assert!(ended.is_none());
    keys([first].into_iter().chain(rest))
}

#[tokio::test(flavor = "multi_thread")]
async fn a_standalone_stream_s_later_pages_see_what_was_replayed_after_its_first() {
    assert_eq!(streamed_across_replay(Ledger::all).await, WITH_ADDED);
    assert_eq!(streamed_across_replay(Folio::all).await, WITH_ADDED);
    for entity in ["Ledger", "Folio"] {
        let keys = streamed_across_replay(|| Wire::query(entity)).await;
        assert_eq!(keys, WITH_ADDED, "Wire {entity}");
    }
}

/// As [`streamed_across_replay`], in one Repeatable Read transaction on the
/// standby, with what a find then sees in it.
async fn read_across_replay<Q: Query>(query: impl Fn() -> Q) -> (Vec<i64>, Vec<i64>) {
    let pair = pair().await;
    let root = root(&pair, pair.unwaiting_endpoint()).await;
    let db = root
        .using_database_login()
        .with_isolation(IsolationLevel::RepeatableRead);
    let paused = Mutex::new(Some(pair.pause_replay().await));
    add(&db).await;
    let read = db
        .read_only(async |tx| {
            let mut stream = tx.stream(query()).page_size(1);
            let first = stream.try_next().await?.unwrap();
            let replaying = paused.lock().unwrap().take();
            replaying.unwrap().resume().await;
            let (rest, ended) = drained(&mut stream).await;
            assert!(ended.is_none());
            let streamed = keys([first].into_iter().chain(rest));
            Ok::<_, AppError>((streamed, found(tx, query()).await))
        })
        .await
        .unwrap();
    assert_eq!(found(&db, query()).await, WITH_ADDED, "after it");
    read
}

#[tokio::test(flavor = "multi_thread")]
async fn a_repeatable_read_transaction_on_the_standby_keeps_its_first_snapshot() {
    let kept = (SEEDED.to_vec(), SEEDED.to_vec());
    assert_eq!(read_across_replay(Ledger::all).await, kept);
    assert_eq!(read_across_replay(Folio::all).await, kept);
    for entity in ["Ledger", "Folio"] {
        let read = read_across_replay(|| Wire::query(entity)).await;
        assert_eq!(read, kept, "Wire {entity}");
    }
}
