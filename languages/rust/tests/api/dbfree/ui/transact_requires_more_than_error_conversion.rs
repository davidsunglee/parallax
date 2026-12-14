use parallax::ScopedDatabase;

#[derive(Debug)]
struct Declined;

impl From<parallax::Error> for Declined {
    fn from(_: parallax::Error) -> Self {
        Self
    }
}

async fn decline(db: &ScopedDatabase) -> Result<(), Declined> {
    db.transact(async |_| Err(Declined)).await
}

fn main() {}
