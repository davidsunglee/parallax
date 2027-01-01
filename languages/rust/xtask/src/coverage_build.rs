//! `prepare-coverage-build`: the build the test classes share for coverage
//! holds nothing that this workspace would not build now.
//!
//! Cargo keeps the artifacts of a target or feature set it no longer builds, and
//! a coverage report reads every artifact it finds, at the lines it was built
//! from. A build that outlives a change to what the workspace builds would
//! therefore report lines that no source has.

use std::collections::BTreeMap;
use std::env;
use std::error::Error;
use std::ffi::{OsStr, OsString};
use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

use crate::workspace::cargo;

/// The files at the workspace root that change what Cargo builds without
/// showing in its metadata.
const BUILD_INPUTS: [&str; 2] = ["Cargo.lock", "Cargo.toml"];

/// The tables of a Cargo configuration file that change what Cargo builds.
const BUILD_TABLES: [&str; 3] = ["build", "profile", "target"];

/// How the environment variables that change what Cargo builds start.
const BUILD_VARIABLES: [&str; 6] = [
    "CARGO_BUILD_",
    "CARGO_ENCODED_RUSTFLAGS",
    "CARGO_INCREMENTAL",
    "CARGO_PROFILE_",
    "CARGO_TARGET_",
    "RUSTFLAGS",
];

/// Removes what the shared build in `build` made for the workspace, unless it was
/// made for `described`. `clean` removes the workspace's artifacts and leaves its
/// dependencies'. Of callers racing for one build, one cleans and the rest wait.
fn prepare(
    build: &Path,
    described: &str,
    clean: impl FnOnce() -> Result<(), Box<dyn Error>>,
) -> Result<(), Box<dyn Error>> {
    fs::create_dir_all(build)?;
    let lock = File::create(build.join("prepare.lock"))?;
    lock.lock()?;
    let description = build.join("workspace-description");
    if fs::read_to_string(&description).is_ok_and(|built| built == described) {
        return Ok(());
    }
    // A clean that is cut short leaves a build made for no description.
    fs::write(&description, "")?;
    remove_profiles(build)?;
    clean()?;
    fs::write(description, described)?;
    Ok(())
}

/// Removes every profile under `directory`, those of packages that have left the
/// workspace among them.
fn remove_profiles(directory: &Path) -> io::Result<()> {
    fs::read_dir(directory)?.try_for_each(|entry| {
        let entry = entry?;
        let path = entry.path();
        if entry.file_type()?.is_dir() {
            remove_profiles(&path)
        } else if path.extension() == Some(OsStr::new("profraw")) {
            fs::remove_file(path)
        } else {
            Ok(())
        }
    })
}

/// What `command` prints.
fn printed(command: &mut Command) -> Result<String, String> {
    let output = command
        .output()
        .map_err(|error| format!("{command:?} could not start: {error}"))?;
    if output.status.success() {
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    } else {
        Err(format!(
            "{command:?} failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ))
    }
}

/// The settings among `variables`, and in the Cargo configuration files that
/// `directory` is subject to, that change what Cargo builds. Only these are
/// read out, because either source can also hold credentials.
fn settings(
    variables: impl IntoIterator<Item = (OsString, OsString)>,
    directory: &Path,
    cargo_home: Option<PathBuf>,
) -> Result<String, Box<dyn Error>> {
    let variables: BTreeMap<_, _> = variables
        .into_iter()
        .filter(|(name, _)| {
            let name = name.to_string_lossy();
            BUILD_VARIABLES.iter().any(|start| name.starts_with(start))
        })
        .collect();
    let files = directory
        .ancestors()
        .map(|ancestor| ancestor.join(".cargo"))
        .chain(cargo_home)
        .map(|directory| configured(&directory.join("config.toml")))
        .collect::<Result<Vec<_>, _>>()?;
    Ok(format!("{variables:?}{files:?}"))
}

/// The build tables of the Cargo configuration in `file`, none if it is absent.
fn configured(file: &Path) -> Result<toml::Table, Box<dyn Error>> {
    if !file.exists() {
        return Ok(toml::Table::new());
    }
    let configuration: toml::Table = fs::read_to_string(file)?.parse()?;
    Ok(configuration
        .into_iter()
        .filter(|(table, _)| BUILD_TABLES.contains(&table.as_str()))
        .collect())
}

/// Everything that decides which artifacts the workspace has: its packages,
/// targets and features, the versions, profiles and settings it builds with, and
/// the tools.
fn describe() -> Result<String, Box<dyn Error>> {
    let tools = [
        printed(Command::new(cargo()).args([
            "metadata",
            "--format-version",
            "1",
            "--no-deps",
            "--locked",
        ]))?,
        printed(Command::new("rustc").arg("-vV"))?,
        printed(Command::new(cargo()).args(["llvm-cov", "--version"]))?,
    ];
    let inputs = BUILD_INPUTS
        .iter()
        .map(fs::read_to_string)
        .collect::<io::Result<Vec<_>>>()?;
    let cargo_home = env::var_os("CARGO_HOME")
        .map(PathBuf::from)
        .or_else(|| Some(env::home_dir()?.join(".cargo")));
    let settings = settings(env::vars_os(), &env::current_dir()?, cargo_home)?;
    Ok([tools.concat(), inputs.concat(), settings].concat())
}

/// Prepares the shared build in `build`, relative to the workspace root, which is
/// the current directory.
///
/// # Errors
///
/// When the workspace cannot be described or the build cannot be cleaned.
pub fn run(build: &Path) -> Result<ExitCode, Box<dyn Error>> {
    prepare(build, &describe()?, || {
        printed(
            Command::new(cargo())
                .args(["llvm-cov", "clean", "--workspace"])
                .env("CARGO_BUILD_BUILD_DIR", build)
                .env("CARGO_LLVM_COV_BUILD_DIR", build)
                .env("CARGO_LLVM_COV_TARGET_DIR", build),
        )?;
        Ok(())
    })?;
    Ok(ExitCode::SUCCESS)
}

#[cfg(test)]
mod tests;
