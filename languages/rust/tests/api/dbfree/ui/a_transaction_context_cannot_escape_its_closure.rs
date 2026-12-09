use parallax::{ScopedDatabase, TxnContext};

async fn escape(db: &ScopedDatabase) {
    let mut kept: Option<&TxnContext> = None;
    let _ = db
        .transact(async |tx| {
            kept = Some(tx);
            Ok::<_, parallax::Error>(())
        })
        .await;
    drop(kept);
}

fn main() {}
