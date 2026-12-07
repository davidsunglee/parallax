//! `check-untracked-sources`: no Rust source or manifest under `crates/`,
//! the test root or `xtask/` exists on disk but outside git.
//!
//! Changed-line coverage takes its line inventory from git, so a source git
//! does not know scores no changed line and passes vacuously, while Cargo
//! still builds and tests it from disk. Ignored files count as untracked for
//! the same reason.

use std::error::Error;
use std::path::Path;
use std::process::{Command, ExitCode};

use crate::workspace::Workspace;

/// The directories, relative to the workspace root, whose sources are guarded
/// beside the test root.
const GUARDED: [&str; 2] = ["crates", "xtask"];

/// Whether `path` is a Rust source or a Cargo manifest.
fn is_guarded(path: &str) -> bool {
    Path::new(path)
        .extension()
        .is_some_and(|extension| extension == "rs")
        || Path::new(path)
            .file_name()
            .is_some_and(|name| name == "Cargo.toml")
}

/// Every guarded path under `root` and its `test_root` that git does not
/// track, ignored or not.
fn untracked(root: &Path, test_root: &Path) -> Result<Vec<String>, String> {
    let output = Command::new("git")
        .current_dir(root)
        .args(["ls-files", "--others", "-z", "--"])
        .args(GUARDED)
        .arg(test_root)
        .output()
        .map_err(|error| format!("git could not start: {error}"))?;
    if !output.status.success() {
        return Err(format!(
            "`git ls-files` failed in {}: {}",
            root.display(),
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    let mut paths: Vec<String> = String::from_utf8_lossy(&output.stdout)
        .split('\0')
        .filter(|path| is_guarded(path))
        .map(str::to_owned)
        .collect();
    paths.sort();
    Ok(paths)
}

/// Checks the workspace enclosing the current directory.
///
/// # Errors
///
/// When the workspace cannot be read or git cannot list its files.
pub fn run() -> Result<ExitCode, Box<dyn Error>> {
    let workspace = Workspace::load()?;
    let paths = untracked(workspace.root(), workspace.test_root())?;
    Ok(crate::verdict(
        "Every Rust source and manifest is tracked.",
        "These Rust sources and manifests are outside git, so changed-line coverage cannot see them; `git add` each:",
        &paths,
    ))
}

#[cfg(test)]
mod tests;
