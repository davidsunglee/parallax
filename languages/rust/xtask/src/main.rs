use std::env;
use std::error::Error;
use std::ffi::OsString;
use std::path::Path;
use std::process::ExitCode;

use xtask::workspace::Workspace;
use xtask::{test_surface, toolchain, topology, untracked_sources};

const USAGE: &str = "\
usage: cargo xtask <command>
  check-topology            the workspace against the binding's §7 and §8 and core's module graph
  check-toolchain           the pinned toolchain against the workspace's rust-version
  check-untracked-sources   every Rust source and manifest is tracked by git
  test-surface <directory>  the test packages of one surface, relative to the workspace root";

fn test_surface(surface: &Path) -> Result<ExitCode, Box<dyn Error>> {
    Ok(test_surface::run(&Workspace::load()?, surface)?)
}

fn main() -> ExitCode {
    let arguments: Vec<OsString> = env::args_os().skip(1).collect();
    let outcome = match arguments.as_slice() {
        [command] if command == "check-topology" => topology::run(),
        [command] if command == "check-toolchain" => toolchain::run(),
        [command] if command == "check-untracked-sources" => untracked_sources::run(),
        [command, surface] if command == "test-surface" => test_surface(Path::new(surface)),
        _ => {
            eprintln!("{USAGE}");
            return ExitCode::from(2);
        }
    };
    outcome.unwrap_or_else(|error| {
        eprintln!("xtask: {error}");
        ExitCode::FAILURE
    })
}
