use std::sync::Arc;

use parallax_core::{DatabaseRuntime, ScopedDatabaseRuntime};

fn cross(
    runtime: &Arc<DatabaseRuntime<()>>,
    other: &ScopedDatabaseRuntime<()>,
) -> ScopedDatabaseRuntime<()> {
    ScopedDatabaseRuntime {
        runtime: Arc::clone(runtime),
        authority: other.authority().clone(),
    }
}

fn main() {}
