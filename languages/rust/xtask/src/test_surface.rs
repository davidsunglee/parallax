//! Selects and runs the test packages of one semantic surface.

use std::fmt;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

use crate::layout::{SURFACES, UNIT_SURFACE};
use crate::workspace::{Member, Workspace, cargo, normalized};

#[derive(Debug)]
pub enum SurfaceError {
    /// The path names no semantic surface directly under the test root.
    NotASurface { path: PathBuf, test_root: PathBuf },
    /// The surface holds no package, so no test would run.
    Empty { path: PathBuf },
    /// The test runner could not be started.
    Runner(io::Error),
}

/// The names of the packages `surface` selects, where `surface` is a surface
/// directory given relative to the workspace root, such as `tests/api`.
fn packages<'w>(workspace: &'w Workspace, surface: &Path) -> Result<Vec<&'w str>, SurfaceError> {
    let test_root = workspace.test_root();
    let directory = normalized(surface);
    let name = directory
        .strip_prefix(test_root)
        .ok()
        .filter(|name| SURFACES.iter().any(|known| Path::new(known) == *name))
        .ok_or_else(|| SurfaceError::NotASurface {
            path: surface.to_path_buf(),
            test_root: test_root.to_path_buf(),
        })?;
    let packages: Vec<&str> = workspace
        .members()
        .iter()
        .filter(|member| {
            member.directory().starts_with(&directory)
                || (name == Path::new(UNIT_SURFACE) && !member.directory().starts_with(test_root))
        })
        .map(Member::name)
        .collect();
    if packages.is_empty() {
        return Err(SurfaceError::Empty { path: directory });
    }
    Ok(packages)
}

/// Runs the tests `surface` selects, answering the runner's own exit status.
///
/// # Errors
///
/// When `surface` names no semantic surface or holds no package, or the runner
/// cannot start.
pub fn run(workspace: &Workspace, surface: &Path) -> Result<ExitCode, SurfaceError> {
    let packages = packages(workspace, surface)?;
    let status = Command::new(cargo())
        .current_dir(workspace.root())
        .args(["nextest", "run", "--locked"])
        .args(packages.iter().flat_map(|package| ["--package", package]))
        .status()
        .map_err(SurfaceError::Runner)?;
    Ok(status
        .code()
        .and_then(|code| u8::try_from(code).ok())
        .map_or(ExitCode::FAILURE, ExitCode::from))
}

impl fmt::Display for SurfaceError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotASurface { path, test_root } => write!(
                formatter,
                "`{}` names no semantic surface directly under the test root `{}`",
                path.display(),
                test_root.display()
            ),
            Self::Empty { path } => write!(formatter, "`{}` holds no test package", path.display()),
            Self::Runner(error) => write!(formatter, "cargo nextest could not start: {error}"),
        }
    }
}

impl std::error::Error for SurfaceError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Runner(error) => Some(error),
            Self::NotASurface { .. } | Self::Empty { .. } => None,
        }
    }
}

#[cfg(test)]
mod tests;
