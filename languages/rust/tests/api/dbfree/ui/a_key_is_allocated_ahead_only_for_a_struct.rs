use parallax::{TxnContext, Wire};

async fn allocate(tx: &TxnContext) -> Result<(), parallax::Error> {
    tx.next_key::<Wire>();
    Ok(())
}

fn main() {}
