//! Workspaces for tests, built from the document `cargo metadata` prints.

use serde_json::{Value, json};

use crate::workspace::Workspace;

pub(crate) const WORKSPACE_ROOT: &str = "/workspace";

/// `cargo metadata --no-deps` output for members given as `(name, directory)`,
/// whose `workspace.metadata.parallax` table is `parallax`.
pub(crate) fn metadata(members: &[(&str, &str)], parallax: &Value) -> String {
    let packages: Vec<_> = members
        .iter()
        .map(|(name, directory)| {
            json!({
                "name": name,
                "manifest_path": format!("{WORKSPACE_ROOT}/{directory}/Cargo.toml"),
            })
        })
        .collect();
    json!({
        "packages": packages,
        "workspace_root": WORKSPACE_ROOT,
        "metadata": {"parallax": parallax},
    })
    .to_string()
}

/// A workspace of `members`, whose test root `tests` holds `directories`.
pub(crate) fn workspace(members: &[(&str, &str)], directories: &[&str]) -> Workspace {
    Workspace::from_metadata(&metadata(members, &json!({"test-root": "tests"})), |_| {
        Ok(directories.iter().map(ToString::to_string).collect())
    })
    .expect("the metadata describes a workspace")
}
