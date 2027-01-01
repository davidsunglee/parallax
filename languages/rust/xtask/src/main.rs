use std::env;
use std::error::Error;
use std::ffi::OsString;
use std::path::Path;
use std::process::ExitCode;

use xtask::workspace::Workspace;
use xtask::{
    coverage_build, coverage_floor, database_access, guide, release, test_surface, toolchain,
    topology, untracked_sources,
};

const USAGE: &str = "\
usage: cargo xtask <command>
  build-release <url> <tag> <commit>
                            the guide's first application, on the crates of a release tag
  check-database-access     only the db fixture crate reaches the test server
  coverage-floor <percent> <lcov>...
                            the production line coverage the reports measured together
  check-guide               each Rust example of the usage guide against the test it shows
  check-release <owner/repository> <commit>
                            the CI run, the notes and the tag of a release of the commit
  check-topology            the workspace against the binding's §7 and §8 and core's module graph
  check-toolchain           the pinned toolchain against the workspace's rust-version
  check-untracked-sources   every Rust source and manifest is tracked by git
  prepare-coverage-build <directory>
                            the shared coverage build holds only what the workspace builds now
  render-guide              rewrites the usage guide's examples from their tests
  test-surface <directory>  the test packages of one surface, relative to the workspace root";

type Outcome = Result<ExitCode, Box<dyn Error>>;

fn test_surface(surface: &Path) -> Outcome {
    Ok(test_surface::run(&Workspace::load()?, surface)?)
}

fn build_release(url: &OsString, tag: &OsString, commit: &OsString) -> Outcome {
    release::build(text(url)?, text(tag)?, text(commit)?)
}

fn check_release(repository: &OsString, commit: &OsString) -> Outcome {
    release::check(text(repository)?, text(commit)?)
}

fn coverage_floor(arguments: &[OsString]) -> Outcome {
    let arguments = arguments
        .iter()
        .map(|argument| text(argument).map(str::to_owned))
        .collect::<Result<Vec<_>, _>>()?;
    coverage_floor::run(&arguments)
}

/// `argument`, which has to be UTF-8.
fn text(argument: &OsString) -> Result<&str, String> {
    argument
        .to_str()
        .ok_or_else(|| format!("{} is no UTF-8 argument", argument.display()))
}

fn main() -> ExitCode {
    let arguments: Vec<OsString> = env::args_os().skip(1).collect();
    let outcome = match arguments.as_slice() {
        [command, url, tag, commit] if command == "build-release" => {
            build_release(url, tag, commit)
        }
        [command] if command == "check-database-access" => database_access::run(),
        [command] if command == "check-guide" => guide::check(),
        [command, repository, commit] if command == "check-release" => {
            check_release(repository, commit)
        }
        [command] if command == "check-topology" => topology::run(),
        [command] if command == "check-toolchain" => toolchain::run(),
        [command] if command == "check-untracked-sources" => untracked_sources::run(),
        [command, build] if command == "prepare-coverage-build" => {
            coverage_build::run(Path::new(build))
        }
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
