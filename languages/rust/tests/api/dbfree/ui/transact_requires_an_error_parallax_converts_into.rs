use parallax::ScopedDatabase;

#[derive(Debug)]
struct Declined;

async fn decline(db: &ScopedDatabase) -> Result<(), Declined> {
    db.transact(async |_| Err(Declined)).await
}

fn main() {}
