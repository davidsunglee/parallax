use std::future::Future;

use parallax::prelude::*;
use parallax::{
    Error, Node, NodeIter, NodeList, ReadOnlyTxnContext, Readable, ScopedDatabase, Snapshot,
    SnapshotPage, TxnContext, Wire,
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

/// A transaction whose future is `Send`, as `tokio::spawn` requires.
fn spawnable(db: &ScopedDatabase) -> impl Future<Output = Result<String, Error>> + Send + '_ {
    send(db.transact(async |tx| owner_of(tx, 1).await))
}

#[test]
fn every_reader_shares_one_read_path_and_its_futures_are_send() {
    readable::<ScopedDatabase>();
    readable::<TxnContext>();
    readable::<ReadOnlyTxnContext>();
    share::<ScopedDatabase>();
    share::<parallax::Database>();
    share::<Node<Wallet>>();
    share::<NodeList<Wallet>>();
    share::<NodeIter<Wire>>();
    share::<Snapshot<Wire>>();
    share::<SnapshotPage<Wallet>>();
    let _ = spawnable;
    let _ = spawnable_page;
}
