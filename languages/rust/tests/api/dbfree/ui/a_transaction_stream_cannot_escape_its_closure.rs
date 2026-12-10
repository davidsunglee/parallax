use parallax::prelude::*;
use parallax::ScopedDatabase;

#[derive(Entity)]
#[parallax(table = "wallet")]
pub struct Wallet {
    #[parallax(primary_key)]
    pub id: i64,
}

async fn escape(db: &ScopedDatabase) {
    let _ = db
        .transact(async |tx| Ok::<_, parallax::Error>(tx.stream(Wallet::all())))
        .await;
}

fn main() {}
