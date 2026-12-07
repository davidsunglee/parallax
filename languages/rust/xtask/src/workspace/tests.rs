use std::path::Path;

use serde_json::json;

use super::{Workspace, WorkspaceError};
use crate::test_support::{WORKSPACE_ROOT, metadata, workspace};

#[test]
fn reads_each_member_and_the_declared_test_root() {
    let workspace = workspace(&[
        ("parallax-core", "crates/parallax-core"),
        ("xtask", "xtask"),
    ]);

    let members: Vec<_> = workspace
        .members()
        .iter()
        .map(|member| (member.name(), member.directory()))
        .collect();
    assert_eq!(
        members,
        [
            ("parallax-core", Path::new("crates/parallax-core")),
            ("xtask", Path::new("xtask")),
        ]
    );
    assert_eq!(workspace.root(), Path::new(WORKSPACE_ROOT));
    assert_eq!(workspace.test_root(), Path::new("tests"));
}

#[test]
fn reads_every_spelling_of_one_test_root_alike() {
    for spelling in ["suites", "./suites", "suites/", "././suites/."] {
        let workspace = Workspace::from_metadata(&metadata(&[], &json!({"test-root": spelling})))
            .expect("the metadata declares a test root");

        assert_eq!(workspace.test_root(), Path::new("suites"), "{spelling}");
    }
}

#[test]
fn refuses_a_workspace_declaring_no_test_root() {
    let undeclared = [
        metadata(&[], &json!({})),
        json!({"packages": [], "workspace_root": WORKSPACE_ROOT, "metadata": null}).to_string(),
        json!({"packages": [], "workspace_root": WORKSPACE_ROOT, "metadata": {"other": {}}})
            .to_string(),
    ];

    for metadata in undeclared {
        let refusal = Workspace::from_metadata(&metadata);

        assert!(
            matches!(refusal, Err(WorkspaceError::TestRootUndeclared)),
            "{metadata}: {refusal:?}"
        );
    }
}

#[test]
fn refuses_a_member_outside_the_workspace_root() {
    let metadata = json!({
        "packages": [{"name": "stray", "manifest_path": "/elsewhere/stray/Cargo.toml"}],
        "workspace_root": WORKSPACE_ROOT,
        "metadata": {"parallax": {"test-root": "tests"}},
    })
    .to_string();

    let refusal = Workspace::from_metadata(&metadata);

    assert!(
        matches!(
            &refusal,
            Err(WorkspaceError::MemberOutsideWorkspace { name }) if name == "stray"
        ),
        "{refusal:?}"
    );
}

#[test]
fn refuses_metadata_that_is_not_cargos_document() {
    let refusal = Workspace::from_metadata("{}");

    assert!(
        matches!(refusal, Err(WorkspaceError::Metadata(_))),
        "{refusal:?}"
    );
}
