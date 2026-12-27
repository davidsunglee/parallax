use std::sync::Arc;

use parallax_core::{
    AccessMode, Error, ReadPolicy, Runtime, ScopedRuntime, StandaloneRead, TxnOptions,
};

fn read(runtime: &Arc<Runtime<()>>, other: &ScopedRuntime<()>) -> Result<(), Error> {
    StandaloneRead::begin(runtime, other.authority(), ReadPolicy::WriterOnly).map(drop)
}

async fn transact(runtime: &Arc<Runtime<()>>, other: &ScopedRuntime<()>) -> Result<(), Error> {
    let options = TxnOptions::default();
    let policy = ReadPolicy::WriterOnly;
    runtime
        .run_txn(
            other.authority(),
            AccessMode::ReadWrite,
            policy,
            &options,
            async |attempt| (attempt, Ok(())),
        )
        .await
}

fn main() {}
