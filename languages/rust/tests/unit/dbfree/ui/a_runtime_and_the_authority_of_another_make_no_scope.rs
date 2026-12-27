use std::sync::Arc;

use parallax_core::{Runtime, ScopedRuntime};

fn cross(runtime: &Arc<Runtime<()>>, other: &ScopedRuntime<()>) -> ScopedRuntime<()> {
    ScopedRuntime {
        runtime: Arc::clone(runtime),
        authority: other.authority().clone(),
    }
}

fn main() {}
