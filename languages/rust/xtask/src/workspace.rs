//! The workspace as Cargo and its test root describe it.

use std::env;
use std::ffi::OsString;
use std::fmt;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde::Deserialize;

/// The Cargo workspace: its member packages, and the one test root its
/// manifest declares as `workspace.metadata.parallax.test-root`.
#[derive(Debug)]
pub struct Workspace {
    root: PathBuf,
    test_root: PathBuf,
    test_root_directories: Vec<String>,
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
    TestRootUnreadable {
        test_root: PathBuf,
        source: io::Error,
    },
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

fn directories_of(directory: &Path) -> io::Result<Vec<String>> {
    fs::read_dir(directory)?
        .filter_map(|entry| {
            entry
                .map(|entry| {
                    entry
                        .path()
                        .is_dir()
                        .then(|| entry.file_name().to_string_lossy().into_owned())
                })
                .transpose()
        })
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
        Self::from_metadata(&String::from_utf8_lossy(&output.stdout), directories_of)
    }

    /// The workspace `cargo metadata --no-deps` describes in `metadata`, whose
    /// test root holds the directories `list_directories` names for it.
    pub(crate) fn from_metadata(
        metadata: &str,
        list_directories: impl FnOnce(&Path) -> io::Result<Vec<String>>,
    ) -> Result<Self, WorkspaceError> {
        let CargoMetadata {
            packages,
            workspace_root: root,
            metadata,
        } = serde_json::from_str(metadata).map_err(WorkspaceError::Metadata)?;
        let test_root = metadata
            .and_then(|metadata| metadata.parallax)
            .and_then(|parallax| parallax.test_root)
            .ok_or(WorkspaceError::TestRootUndeclared)?;
        let test_root_directories = list_directories(&root.join(&test_root)).map_err(|source| {
            WorkspaceError::TestRootUnreadable {
                test_root: test_root.clone(),
                source,
            }
        })?;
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
            test_root_directories,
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

    /// The name of each directory directly under the test root.
    pub(crate) fn test_root_directories(&self) -> impl Iterator<Item = &str> {
        self.test_root_directories.iter().map(String::as_str)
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
            Self::TestRootUnreadable { test_root, source } => {
                write!(
                    formatter,
                    "the test root `{}` cannot be read: {source}",
                    test_root.display()
                )
            }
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
            Self::TestRootUnreadable { source, .. } => Some(source),
            Self::Cargo(_) | Self::TestRootUndeclared | Self::MemberOutsideWorkspace { .. } => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::io;
    use std::path::Path;

    use serde_json::json;

    use super::{Workspace, WorkspaceError};
    use crate::test_support::{WORKSPACE_ROOT, metadata, workspace};

    #[test]
    fn reads_each_member_and_the_declared_test_root() {
        let workspace = workspace(
            &[
                ("parallax-core", "crates/parallax-core"),
                ("xtask", "xtask"),
            ],
            &["unit", "_support"],
        );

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
        assert_eq!(
            workspace.test_root_directories().collect::<Vec<_>>(),
            ["unit", "_support"]
        );
    }

    #[test]
    fn lists_the_directories_of_the_declared_test_root() {
        let mut listed = None;

        Workspace::from_metadata(
            &metadata(&[], &json!({"test-root": "suites"})),
            |test_root| {
                listed = Some(test_root.to_path_buf());
                Ok(Vec::new())
            },
        )
        .expect("the metadata declares a test root");

        assert_eq!(
            listed.as_deref(),
            Some(Path::new(WORKSPACE_ROOT).join("suites").as_path())
        );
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
            let refusal = Workspace::from_metadata(&metadata, |_| Ok(Vec::new()));

            assert!(
                matches!(refusal, Err(WorkspaceError::TestRootUndeclared)),
                "{metadata}: {refusal:?}"
            );
        }
    }

    #[test]
    fn refuses_a_test_root_it_cannot_list() {
        let refusal =
            Workspace::from_metadata(&metadata(&[], &json!({"test-root": "tests"})), |_| {
                Err(io::Error::from(io::ErrorKind::NotFound))
            });

        assert!(
            matches!(
                &refusal,
                Err(WorkspaceError::TestRootUnreadable { test_root, .. })
                    if test_root == Path::new("tests")
            ),
            "{refusal:?}"
        );
    }

    #[test]
    fn refuses_a_member_outside_the_workspace_root() {
        let metadata = json!({
            "packages": [{"name": "stray", "manifest_path": "/elsewhere/stray/Cargo.toml"}],
            "workspace_root": WORKSPACE_ROOT,
            "metadata": {"parallax": {"test-root": "tests"}},
        })
        .to_string();

        let refusal = Workspace::from_metadata(&metadata, |_| Ok(Vec::new()));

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
        let refusal = Workspace::from_metadata("{}", |_| Ok(Vec::new()));

        assert!(
            matches!(refusal, Err(WorkspaceError::Metadata(_))),
            "{refusal:?}"
        );
    }
}
