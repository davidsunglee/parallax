//! Development-only automation for the Parallax Rust workspace, run from the
//! workspace as `cargo xtask <command>`.

pub mod test_surface;
pub mod workspace;

#[cfg(test)]
mod test_support;
