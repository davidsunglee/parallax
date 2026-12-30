use std::future::Future;

use futures_core::{FusedStream, Stream};
use parallax::prelude::*;
use parallax::{
    EntityRow, Error, FieldValue, Node, NodeIter, NodeList, ReadOnlyTransactionContext, Readable,
    ScopedDatabase, Snapshot, SnapshotPage, SnapshotStream, TransactionContext, Value, Wire,
};

/// No `Debug`: a node prints without it.
#[derive(Entity)]
#[parallax(table = "wallet")]
pub struct Wallet {
    pub owner: String,
    #[parallax(primary_key)]
    pub id: i64,
}

fn readable<R: Readable>() {}

fn send<T: Send>(value: T) -> T {
    value
}

fn share<T: Send + Sync + Clone + std::fmt::Debug>() {}

/// A read helper written once for every reader.
async fn owner_of(db: &impl Readable, id: i64) -> Result<String, Error> {
    let wallet = db.find(Wallet::filter(|w| w.id.eq(id))).one().await?;
    Ok(wallet.owner.clone())
}

/// A page read by a helper written once for every reader.
async fn first_owners(db: &impl Readable, size: usize) -> Result<Vec<String>, Error> {
    let page = db
        .page(Wallet::all().order_by(|w| w.owner.asc()), size)
        .offset(1)
        .await?;
    Ok(page.iter().map(|wallet| wallet.owner.clone()).collect())
}

/// A page whose future is `Send`, as `tokio::spawn` requires.
fn spawnable_page(
    db: &ScopedDatabase,
) -> impl Future<Output = Result<Vec<String>, Error>> + Send + '_ {
    send(first_owners(db, 2))
}

/// A stream read by a helper written once for every reader.
async fn owners(db: &impl Readable) -> Result<Vec<String>, Error> {
    let mut wallets = db.stream(Wallet::all()).page_size(2);
    let mut owners = Vec::new();
    while let Some(wallet) = wallets.try_next().await? {
        owners.push(wallet.owner.clone());
    }
    Ok(owners)
}

/// A scope's stream, which owns the scope it was opened on.
fn owned(db: &ScopedDatabase) -> SnapshotStream<'static, Wallet> {
    db.stream(Wallet::all())
}

/// A stream whose roots and failures a `Stream` consumer takes.
fn streamed<S: Stream<Item = Result<Node<Wallet>, Error>> + FusedStream + Unpin + Send>(
    stream: S,
) -> S {
    stream
}

/// A stream and its `try_next()` future, both `Send`, as `tokio::spawn`
/// requires.
fn spawnable_stream(
    db: &ScopedDatabase,
) -> impl Future<Output = Result<Vec<String>, Error>> + Send + 'static {
    let mut wallets = send(streamed(owned(db)));
    send(async move {
        let mut owners = Vec::new();
        while let Some(wallet) = send(wallets.try_next()).await? {
            owners.push(wallet.owner.clone());
        }
        Ok(owners)
    })
}

/// A stream helper on a transaction, whose future is `Send`.
fn spawnable_transaction_stream(
    db: &ScopedDatabase,
) -> impl Future<Output = Result<Vec<String>, Error>> + Send + '_ {
    send(db.read_only(async |tx| owners(tx).await))
}

/// A transaction whose future is `Send`, as `tokio::spawn` requires.
fn spawnable(db: &ScopedDatabase) -> impl Future<Output = Result<String, Error>> + Send + '_ {
    send(db.transact(async |tx| owner_of(tx, 1).await))
}

#[test]
fn every_reader_shares_one_read_path_and_its_futures_are_send() {
    readable::<ScopedDatabase>();
    readable::<TransactionContext>();
    readable::<ReadOnlyTransactionContext>();
    share::<ScopedDatabase>();
    share::<parallax::Database>();
    share::<Node<Wallet>>();
    share::<NodeList<Wallet>>();
    share::<NodeIter<Wire>>();
    share::<Snapshot<Wire>>();
    share::<SnapshotPage<Wallet>>();
    share::<parallax::ServingModel<TypedModel>>();
    share::<parallax::ModelSelection<parallax::DomainModel>>();
    let _ = spawnable;
    let _ = spawnable_page;
    let _ = spawnable_stream;
    let _ = spawnable_transaction_stream;
}

#[test]
fn a_wire_row_collected_from_options_spans_every_field_it_was_given() {
    let row: EntityRow = [Some(Value::Int32(1)), None].into_iter().collect();
    assert_eq!(
        row.values().collect::<Vec<_>>(),
        [Some(&FieldValue::Scalar(Value::Int32(1))), None]
    );
    assert_ne!(row, [Some(Value::Int32(1))].into_iter().collect());
    let absent: EntityRow = [None::<Value>].into_iter().collect();
    assert_eq!(absent.values().count(), 1);
}
