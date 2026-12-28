use std::path::Path;

use super::{SurfaceError, packages};
use crate::test_support::workspace;
use crate::workspace::Workspace;

fn populated() -> Workspace {
    workspace(&[
        ("parallax", "crates/parallax"),
        ("parallax-core", "crates/parallax-core"),
        ("parallax-fixture-db", "tests/_support/db"),
        ("parallax-test-api-db", "tests/api/db"),
        ("parallax-test-api-dbfree", "tests/api/dbfree"),
        ("parallax-test-unit-dbfree", "tests/unit/dbfree"),
        ("xtask", "xtask"),
    ])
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
    let scaffold = workspace(&[
        ("parallax-core", "crates/parallax-core"),
        ("xtask", "xtask"),
    ]);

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
fn every_spelling_of_one_surface_directory_selects_the_same_packages() {
    let workspace = populated();

    for spelling in [
        "./tests/api",
        "tests/api/",
        "tests/./api",
        "././tests/api/.",
    ] {
        let selected = packages(&workspace, Path::new(spelling)).expect("a surface");

        assert_eq!(
            selected,
            ["parallax-test-api-db", "parallax-test-api-dbfree"],
            "{spelling}"
        );
    }
}

#[test]
fn a_surface_holding_no_package_is_refused() {
    let workspace = populated();

    let refusal = packages(&workspace, Path::new("tests/dialect"));

    assert!(
        matches!(refusal, Err(SurfaceError::Empty { .. })),
        "{refusal:?}"
    );
}

#[test]
fn a_surface_does_not_select_a_sibling_directory_sharing_its_prefix() {
    let workspace = workspace(&[("parallax-test-api-contract-db", "tests/api_contract/db")]);

    let refusal = packages(&workspace, Path::new("tests/api"));

    assert!(
        matches!(refusal, Err(SurfaceError::Empty { .. })),
        "{refusal:?}"
    );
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
fn a_directory_under_the_test_root_that_is_no_surface_is_refused() {
    let workspace = workspace(&[("parallax-test-scratch-dbfree", "tests/scratch/dbfree")]);

    for path in ["tests/scratch", "tests/.scratch"] {
        let refusal = packages(&workspace, Path::new(path));

        assert!(
            matches!(refusal, Err(SurfaceError::NotASurface { .. })),
            "{path}: {refusal:?}"
        );
    }
}

#[test]
fn a_path_that_is_no_directory_directly_under_the_test_root_is_refused() {
    let workspace = populated();

    for path in [
        "tests/api/db",
        "tests/../tests/api",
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
