use std::sync::Arc;

use parallax_core::{
    AccessMode, DatabaseRuntime, Error, ReadPolicy, ScopedDatabaseRuntime, StandaloneRead,
    TransactionOptions,
};

fn read(
    runtime: &Arc<DatabaseRuntime<()>>,
    other: &ScopedDatabaseRuntime<()>,
) -> Result<(), Error> {
    StandaloneRead::begin(runtime, other.authority(), ReadPolicy::WriterOnly).map(drop)
}

async fn transact(
    runtime: &Arc<DatabaseRuntime<()>>,
    other: &ScopedDatabaseRuntime<()>,
) -> Result<(), Error> {
    let options = TransactionOptions::default();
    let policy = ReadPolicy::WriterOnly;
    runtime
        .run_transaction(
            other.authority(),
            AccessMode::ReadWrite,
            policy,
            &options,
            async |_| Ok(()),
        )
        .await
}

fn main() {}
