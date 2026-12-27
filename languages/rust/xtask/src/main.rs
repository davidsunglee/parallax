use std::env;
use std::error::Error;
use std::ffi::OsString;
use std::path::Path;
use std::process::ExitCode;

use xtask::workspace::Workspace;
use xtask::{
    coverage_floor, database_access, guide, test_surface, toolchain, topology, untracked_sources,
};

const USAGE: &str = "\
usage: cargo xtask <command>
  check-database-access     only the db fixture crate reaches the test server
  coverage-floor <percent> <lcov>...
                            the production line coverage the reports measured together
  check-guide               each Rust example of the usage guide against the test it shows
  check-topology            the workspace against the binding's §7 and §8 and core's module graph
  check-toolchain           the pinned toolchain against the workspace's rust-version
  check-untracked-sources   every Rust source and manifest is tracked by git
  render-guide              rewrites the usage guide's examples from their tests
  test-surface <directory>  the test packages of one surface, relative to the workspace root";

fn test_surface(surface: &Path) -> Result<ExitCode, Box<dyn Error>> {
    Ok(test_surface::run(&Workspace::load()?, surface)?)
}

fn coverage_floor(arguments: &[OsString]) -> Result<ExitCode, Box<dyn Error>> {
    let arguments = arguments
        .iter()
        .map(|argument| {
            argument
                .to_str()
                .map(str::to_owned)
                .ok_or_else(|| format!("{} is no UTF-8 argument", argument.display()))
        })
        .collect::<Result<Vec<_>, _>>()?;
    coverage_floor::run(&arguments)
}

fn main() -> ExitCode {
    let arguments: Vec<OsString> = env::args_os().skip(1).collect();
    let outcome = match arguments.as_slice() {
        [command] if command == "check-database-access" => database_access::run(),
        [command] if command == "check-guide" => guide::check(),
        [command] if command == "check-topology" => topology::run(),
        [command] if command == "check-toolchain" => toolchain::run(),
        [command] if command == "check-untracked-sources" => untracked_sources::run(),
        [command] if command == "render-guide" => guide::render(),
        [command, surface] if command == "test-surface" => test_surface(Path::new(surface)),
        [command, rest @ ..] if command == "coverage-floor" => coverage_floor(rest),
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
