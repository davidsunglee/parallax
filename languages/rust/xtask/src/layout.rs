//! Where a workspace member may sit, and what its place says about it.

use std::path::{Component, Path};

use crate::workspace::Member;

/// The surface whose tests may also be compiled into the crate they test.
pub(crate) const UNIT_SURFACE: &str = "unit";

/// The directory name of each semantic surface. No other entry of the test
/// root is one, whatever it holds.
pub(crate) const SURFACES: [&str; 6] = [
    UNIT_SURFACE,
    "compatibility",
    "api",
    "dialect",
    "provider_contract",
    "distribution",
];

/// The test-root entry holding the fixture crates, which is no surface.
pub(crate) const SUPPORT_DIRECTORY: &str = "_support";

/// The scheduling class whose tests reach no class resource, so no fixture
/// crate provides it.
pub(crate) const RESOURCE_FREE_CLASS: &str = "dbfree";

const CRATES_DIRECTORY: &str = "crates";
const TOOL: &str = "xtask";

/// What a member's directory makes it.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Placement<'m> {
    /// A crate under `crates/`, in the directory named for its package.
    Crate,
    /// The workspace's own automation, `xtask/`.
    Tool,
    /// A test package, `<test root>/<surface>/<class>/`.
    Test { surface: &'m str, class: &'m str },
    /// A fixture crate, `<test root>/_support/<class>/`.
    Fixture { class: &'m str },
    /// Anywhere else, which holds no package.
    Elsewhere,
}

impl Placement<'_> {
    /// Whether the member sits outside the test root.
    pub(crate) fn is_artifact(&self) -> bool {
        matches!(self, Self::Crate | Self::Tool)
    }
}

fn names(path: &Path) -> Option<Vec<&str>> {
    path.components()
        .map(|component| match component {
            Component::Normal(name) => name.to_str(),
            _ => None,
        })
        .collect()
}

/// Where `member` sits, given the workspace's test root.
pub(crate) fn placement<'m>(member: &'m Member, test_root: &Path) -> Placement<'m> {
    let directory = member.directory();
    if let Ok(inside) = directory.strip_prefix(test_root) {
        return match names(inside).as_deref() {
            Some([SUPPORT_DIRECTORY, class]) => Placement::Fixture { class },
            Some([surface, class]) if SURFACES.contains(surface) => {
                Placement::Test { surface, class }
            }
            _ => Placement::Elsewhere,
        };
    }
    match names(directory).as_deref() {
        Some([CRATES_DIRECTORY, name]) if *name == member.name() => Placement::Crate,
        Some([TOOL]) if member.name() == TOOL => Placement::Tool,
        _ => Placement::Elsewhere,
    }
}

/// The package name a test package at `surface` and `class` carries.
pub(crate) fn test_package_name(surface: &str, class: &str) -> String {
    format!("parallax-test-{}-{class}", surface.replace('_', "-"))
}

/// The package name of the fixture crate providing `class`.
pub(crate) fn fixture_name(class: &str) -> String {
    format!("parallax-fixture-{class}")
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::{Placement, fixture_name, placement, test_package_name};
    use crate::test_support::workspace;

    fn placed(name: &str, directory: &str) -> String {
        let workspace = workspace(&[(name, directory)]);
        format!(
            "{:?}",
            placement(&workspace.members()[0], Path::new("tests"))
        )
    }

    #[test]
    fn a_crate_sits_in_the_directory_named_for_its_package() {
        assert_eq!(placed("parallax-core", "crates/parallax-core"), "Crate");
        assert_eq!(placed("parallax-core", "crates/core"), "Elsewhere");
        assert_eq!(
            placed("parallax-core", "crates/x/parallax-core"),
            "Elsewhere"
        );
    }

    #[test]
    fn the_tool_sits_at_xtask_alone() {
        assert_eq!(placed("xtask", "xtask"), "Tool");
        assert_eq!(placed("tool", "xtask"), "Elsewhere");
        assert_eq!(placed("xtask", "tools/xtask"), "Elsewhere");
    }

    #[test]
    fn a_test_package_sits_under_a_surface_in_its_class_directory() {
        assert_eq!(
            placed("p", "tests/provider_contract/db"),
            "Test { surface: \"provider_contract\", class: \"db\" }"
        );
        assert_eq!(placed("p", "tests/scratch/db"), "Elsewhere");
        assert_eq!(placed("p", "tests/api"), "Elsewhere");
        assert_eq!(placed("p", "tests/api/db/deeper"), "Elsewhere");
    }

    #[test]
    fn a_fixture_crate_sits_under_the_support_directory() {
        assert_eq!(
            placed("parallax-fixture-db", "tests/_support/db"),
            "Fixture { class: \"db\" }"
        );
    }

    #[test]
    fn only_crates_and_the_tool_are_artifacts() {
        assert!(Placement::Crate.is_artifact());
        assert!(Placement::Tool.is_artifact());
        assert!(!Placement::Fixture { class: "db" }.is_artifact());
        assert!(!Placement::Elsewhere.is_artifact());
    }

    #[test]
    fn names_follow_the_path() {
        assert_eq!(
            test_package_name("provider_contract", "dbfree"),
            "parallax-test-provider-contract-dbfree"
        );
        assert_eq!(fixture_name("db"), "parallax-fixture-db");
    }
}
