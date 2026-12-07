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
