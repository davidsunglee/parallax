//! `prepare-coverage-build`: the build the test classes share for coverage
//! holds nothing that this workspace would not build now.
//!
//! Cargo keeps the artifacts of a target or feature set it no longer builds, and
//! a coverage report reads every artifact it finds, at the lines it was built
//! from. A build that outlives a change to what the workspace builds would
//! therefore report lines that no source has.

use std::error::Error;
use std::ffi::OsStr;
use std::fs::{self, File};
use std::io;
use std::path::Path;
use std::process::{Command, ExitCode};

use crate::workspace::cargo;

/// The files at the workspace root that change what Cargo builds without
/// showing in its metadata.
const BUILD_INPUTS: [&str; 2] = ["Cargo.lock", "Cargo.toml"];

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

/// Everything that decides which artifacts the workspace has: its packages,
/// targets and features, the versions and profiles it builds with, and the tools.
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
    Ok([tools.concat(), inputs.concat()].concat())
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
