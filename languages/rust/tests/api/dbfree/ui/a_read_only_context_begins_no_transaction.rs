use parallax::ScopedDatabase;

async fn nest(db: &ScopedDatabase) -> Result<(), parallax::Error> {
    db.read_only(async |tx| tx.transact(async |_| Ok::<_, parallax::Error>(())).await)
        .await
}

fn main() {}
