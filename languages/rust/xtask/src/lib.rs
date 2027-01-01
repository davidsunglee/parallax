//! Development-only automation for the Parallax Rust workspace, run from the
//! workspace as `cargo xtask <command>`.

pub mod application;
pub mod coverage_build;
pub mod coverage_floor;
pub mod database_access;
pub mod guide;
mod layout;
pub mod release;
pub mod test_surface;
pub mod toolchain;
pub mod topology;
pub mod untracked_sources;
pub mod workspace;

#[cfg(test)]
mod test_support;

use std::fmt::Display;
use std::process::ExitCode;

/// Prints `confirmation` when nothing was found, and otherwise each finding
/// under `heading`, answering the matching exit status.
fn verdict<F: Display>(confirmation: &str, heading: &str, findings: &[F]) -> ExitCode {
    if findings.is_empty() {
        println!("{confirmation}");
        return ExitCode::SUCCESS;
    }
    eprintln!("{heading}");
    for finding in findings {
        eprintln!("  {finding}");
    }
    ExitCode::FAILURE
}
