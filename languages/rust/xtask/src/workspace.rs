//! The workspace as Cargo describes it.

use std::env;
use std::ffi::OsString;
use std::fmt;
use std::path::{Component, Path, PathBuf};
use std::process::Command;

use serde::Deserialize;

/// The Cargo workspace: its member packages, and the one test root its
/// manifest declares as `workspace.metadata.parallax.test-root`.
#[derive(Debug)]
pub struct Workspace {
    root: PathBuf,
    test_root: PathBuf,
    members: Vec<Member>,
}

/// One workspace member package.
#[derive(Debug)]
pub(crate) struct Member {
    name: String,
    directory: PathBuf,
}

#[derive(Debug)]
pub enum WorkspaceError {
    /// `cargo metadata` could not run, or failed.
    Cargo(String),
    /// Cargo's metadata is not the document this reads.
    Metadata(serde_json::Error),
    TestRootUndeclared,
    MemberOutsideWorkspace {
        name: String,
    },
}

#[derive(Deserialize)]
struct CargoMetadata {
    packages: Vec<CargoPackage>,
    workspace_root: PathBuf,
    metadata: Option<WorkspaceMetadata>,
}

#[derive(Deserialize)]
struct CargoPackage {
    name: String,
    manifest_path: PathBuf,
}

#[derive(Deserialize)]
struct WorkspaceMetadata {
    parallax: Option<ParallaxMetadata>,
}

#[derive(Deserialize)]
struct ParallaxMetadata {
    #[serde(rename = "test-root")]
    test_root: Option<PathBuf>,
}

/// The Cargo that started this process, so a nested invocation uses the same
/// toolchain.
pub(crate) fn cargo() -> OsString {
    env::var_os("CARGO").unwrap_or_else(|| OsString::from("cargo"))
}

/// `path` without its `.` components, so every spelling of one
/// workspace-relative path compares equal.
pub(crate) fn normalized(path: &Path) -> PathBuf {
    path.components()
        .filter(|component| !matches!(component, Component::CurDir))
        .collect()
}

impl Workspace {
    /// The workspace enclosing the current directory.
    pub fn load() -> Result<Self, WorkspaceError> {
        let output = Command::new(cargo())
            .args(["metadata", "--format-version", "1", "--no-deps", "--locked"])
            .output()
            .map_err(|error| WorkspaceError::Cargo(error.to_string()))?;
        if !output.status.success() {
            return Err(WorkspaceError::Cargo(
                String::from_utf8_lossy(&output.stderr).trim().to_owned(),
            ));
        }
        Self::from_metadata(&String::from_utf8_lossy(&output.stdout))
    }

    /// The workspace `cargo metadata --no-deps` describes in `metadata`.
    pub(crate) fn from_metadata(metadata: &str) -> Result<Self, WorkspaceError> {
        let CargoMetadata {
            packages,
            workspace_root: root,
            metadata,
        } = serde_json::from_str(metadata).map_err(WorkspaceError::Metadata)?;
        let test_root = metadata
            .and_then(|metadata| metadata.parallax)
            .and_then(|parallax| parallax.test_root)
            .map(|test_root| normalized(&test_root))
            .ok_or(WorkspaceError::TestRootUndeclared)?;
        let members = packages
            .into_iter()
            .map(|package| {
                package
                    .manifest_path
                    .parent()
                    .and_then(|directory| directory.strip_prefix(&root).ok())
                    .map(Path::to_path_buf)
                    .map(|directory| Member {
                        name: package.name.clone(),
                        directory,
                    })
                    .ok_or(WorkspaceError::MemberOutsideWorkspace { name: package.name })
            })
            .collect::<Result<_, _>>()?;
        Ok(Self {
            root,
            test_root,
            members,
        })
    }

    pub(crate) fn root(&self) -> &Path {
        &self.root
    }

    /// The test root, relative to [`Self::root`].
    pub(crate) fn test_root(&self) -> &Path {
        &self.test_root
    }

    pub(crate) fn members(&self) -> &[Member] {
        &self.members
    }
}

impl Member {
    pub(crate) fn name(&self) -> &str {
        &self.name
    }

    /// The directory holding the member's manifest, relative to the workspace
    /// root.
    pub(crate) fn directory(&self) -> &Path {
        &self.directory
    }
}

impl fmt::Display for WorkspaceError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Cargo(reason) => write!(formatter, "cargo metadata failed: {reason}"),
            Self::Metadata(error) => write!(formatter, "unreadable cargo metadata: {error}"),
            Self::TestRootUndeclared => formatter.write_str(
                "the workspace manifest declares no `workspace.metadata.parallax.test-root`",
            ),
            Self::MemberOutsideWorkspace { name } => {
                write!(formatter, "member `{name}` sits outside the workspace root")
            }
        }
    }
}

impl std::error::Error for WorkspaceError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Metadata(error) => Some(error),
            Self::Cargo(_) | Self::TestRootUndeclared | Self::MemberOutsideWorkspace { .. } => None,
        }
    }
}

#[cfg(test)]
mod tests {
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
            let workspace =
                Workspace::from_metadata(&metadata(&[], &json!({"test-root": spelling})))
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
}
