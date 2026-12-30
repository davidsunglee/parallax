use parallax::{ScopedDatabase, TransactionContext};

async fn escape(db: &ScopedDatabase) {
    let mut kept: Option<&TransactionContext> = None;
    let _ = db
        .transact(async |tx| {
            kept = Some(tx);
            Ok::<_, parallax::Error>(())
        })
        .await;
    drop(kept);
}

fn main() {}
