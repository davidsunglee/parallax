//! Selects and runs the test packages of one semantic surface.

use std::fmt;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

use crate::workspace::{Member, Workspace, cargo};

/// The surface whose tests may also be compiled into the crate they test, so
/// it selects every member outside the test root as well.
const UNIT_SURFACE: &str = "unit";

/// The test root's directory of fixture crates, which is no surface.
const SUPPORT_DIRECTORY: &str = "_support";

#[derive(Debug)]
pub enum SurfaceError {
    /// The path is not a surface directory directly under the test root.
    NotASurface { path: PathBuf, test_root: PathBuf },
    /// The test runner could not be started.
    Runner(io::Error),
}

/// The names of the packages `surface` selects, where `surface` is a surface
/// directory given relative to the workspace root, such as `tests/api`.
fn packages<'w>(workspace: &'w Workspace, surface: &Path) -> Result<Vec<&'w str>, SurfaceError> {
    let test_root = workspace.test_root();
    let name = surface
        .strip_prefix(test_root)
        .ok()
        .and_then(Path::to_str)
        .filter(|name| *name != SUPPORT_DIRECTORY)
        .filter(|name| {
            workspace
                .test_root_directories()
                .any(|directory| directory == *name)
        })
        .ok_or_else(|| SurfaceError::NotASurface {
            path: surface.to_path_buf(),
            test_root: test_root.to_path_buf(),
        })?;
    Ok(workspace
        .members()
        .iter()
        .filter(|member| {
            member.directory().starts_with(surface)
                || (name == UNIT_SURFACE && !member.directory().starts_with(test_root))
        })
        .map(Member::name)
        .collect())
}

/// Runs the tests `surface` selects, answering the runner's own exit status. A
/// surface holding no test package runs nothing and succeeds.
pub fn run(workspace: &Workspace, surface: &Path) -> Result<ExitCode, SurfaceError> {
    let packages = packages(workspace, surface)?;
    if packages.is_empty() {
        println!(
            "{} holds no test package yet, so there is nothing to run.",
            surface.display()
        );
        return Ok(ExitCode::SUCCESS);
    }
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
                "`{}` is not a surface directory directly under the test root `{}`",
                path.display(),
                test_root.display()
            ),
            Self::Runner(error) => write!(formatter, "cargo nextest could not start: {error}"),
        }
    }
}

impl std::error::Error for SurfaceError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Runner(error) => Some(error),
            Self::NotASurface { .. } => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::{SurfaceError, packages};
    use crate::test_support::workspace;
    use crate::workspace::Workspace;

    const SURFACES: [&str; 4] = ["unit", "api", "dialect", "_support"];

    fn populated() -> Workspace {
        workspace(
            &[
                ("parallax", "crates/parallax"),
                ("parallax-core", "crates/parallax-core"),
                ("parallax-fixture-db", "tests/_support/db"),
                ("parallax-test-api-db", "tests/api/db"),
                ("parallax-test-api-dbfree", "tests/api/dbfree"),
                ("parallax-test-unit-dbfree", "tests/unit/dbfree"),
                ("xtask", "xtask"),
            ],
            &SURFACES,
        )
    }

    #[test]
    fn the_unit_surface_selects_its_packages_and_every_member_outside_the_test_root() {
        let workspace = populated();

        let selected = packages(&workspace, Path::new("tests/unit")).expect("a surface");

        assert_eq!(
            selected,
            [
                "parallax",
                "parallax-core",
                "parallax-test-unit-dbfree",
                "xtask"
            ]
        );
    }

    #[test]
    fn the_unit_surface_without_a_package_still_selects_the_members_outside_the_test_root() {
        let scaffold = workspace(
            &[
                ("parallax-core", "crates/parallax-core"),
                ("xtask", "xtask"),
            ],
            &SURFACES,
        );

        let selected = packages(&scaffold, Path::new("tests/unit")).expect("a surface");

        assert_eq!(selected, ["parallax-core", "xtask"]);
    }

    #[test]
    fn another_surface_selects_only_the_packages_beneath_it() {
        let workspace = populated();

        let selected = packages(&workspace, Path::new("tests/api")).expect("a surface");

        assert_eq!(
            selected,
            ["parallax-test-api-db", "parallax-test-api-dbfree"]
        );
    }

    #[test]
    fn a_surface_holding_no_package_selects_nothing() {
        let workspace = populated();

        let selected = packages(&workspace, Path::new("tests/dialect")).expect("a surface");

        assert!(selected.is_empty(), "{selected:?}");
    }

    #[test]
    fn a_surface_does_not_select_a_sibling_directory_sharing_its_prefix() {
        let workspace = workspace(
            &[("parallax-test-api-contract-db", "tests/api_contract/db")],
            &["api", "api_contract"],
        );

        let selected = packages(&workspace, Path::new("tests/api")).expect("a surface");

        assert!(selected.is_empty(), "{selected:?}");
    }

    #[test]
    fn the_support_directory_is_not_a_surface() {
        let workspace = populated();

        let refusal = packages(&workspace, Path::new("tests/_support"));

        assert!(
            matches!(refusal, Err(SurfaceError::NotASurface { .. })),
            "{refusal:?}"
        );
    }

    #[test]
    fn a_path_that_is_no_directory_directly_under_the_test_root_is_refused() {
        let workspace = populated();

        for path in [
            "tests/absent",
            "tests/api/db",
            "tests",
            "crates/parallax",
            "api",
        ] {
            let refusal = packages(&workspace, Path::new(path));

            assert!(
                matches!(refusal, Err(SurfaceError::NotASurface { .. })),
                "{path}: {refusal:?}"
            );
        }
    }
}
