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
    dependencies: Vec<Dependency>,
    targets: Vec<Target>,
    library: Option<String>,
    rust_version: Option<String>,
}

/// One target Cargo builds of a member.
#[derive(Debug)]
pub(crate) struct Target {
    name: String,
    kinds: Vec<String>,
    root: PathBuf,
    tested: bool,
}

/// One dependency a member's manifest declares.
#[derive(Debug, Deserialize)]
pub(crate) struct Dependency {
    name: String,
    kind: Option<DependencyKind>,
    path: Option<PathBuf>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum DependencyKind {
    Dev,
    Build,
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
    #[serde(default)]
    dependencies: Vec<Dependency>,
    #[serde(default)]
    targets: Vec<CargoTarget>,
    rust_version: Option<String>,
}

#[derive(Deserialize)]
struct CargoTarget {
    name: String,
    kind: Vec<String>,
    src_path: PathBuf,
    test: bool,
    /// Cargo leaves this out where the target requires none.
    #[serde(default, rename = "required-features")]
    required_features: Vec<String>,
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

/// `path` relative to `root` when it lies inside it.
fn within(root: &Path, path: PathBuf) -> PathBuf {
    path.strip_prefix(root)
        .map(Path::to_path_buf)
        .unwrap_or(path)
}

impl Workspace {
    /// The workspace enclosing the current directory.
    ///
    /// # Errors
    ///
    /// When `cargo metadata` fails, or its document is not the workspace this
    /// reads.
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
                    .ok_or_else(|| WorkspaceError::MemberOutsideWorkspace {
                        name: package.name.clone(),
                    })
                    .map(|directory| Member {
                        directory,
                        library: package
                            .targets
                            .iter()
                            .find(|target| {
                                target
                                    .kind
                                    .iter()
                                    .any(|kind| matches!(kind.as_str(), "lib" | "proc-macro"))
                            })
                            .map(|target| target.name.clone()),
                        targets: package
                            .targets
                            .into_iter()
                            .map(|target| Target {
                                name: target.name,
                                kinds: target.kind,
                                root: within(&root, target.src_path),
                                tested: target.test && target.required_features.is_empty(),
                            })
                            .collect(),
                        name: package.name,
                        dependencies: package
                            .dependencies
                            .into_iter()
                            .map(|dependency| Dependency {
                                path: dependency.path.map(|path| within(&root, path)),
                                ..dependency
                            })
                            .collect(),
                        rust_version: package.rust_version,
                    })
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

    pub(crate) fn dependencies(&self) -> &[Dependency] {
        &self.dependencies
    }

    /// The kind of each of the member's targets, such as `lib` or `test`.
    pub(crate) fn target_kinds(&self) -> impl Iterator<Item = &str> {
        self.targets
            .iter()
            .flat_map(|target| target.kinds.iter().map(String::as_str))
    }

    pub(crate) fn targets(&self) -> &[Target] {
        &self.targets
    }

    /// The name Rust source imports the member's library by, if it has one.
    pub(crate) fn library(&self) -> Option<&str> {
        self.library.as_deref()
    }

    pub(crate) fn rust_version(&self) -> Option<&str> {
        self.rust_version.as_deref()
    }
}

impl Target {
    pub(crate) fn name(&self) -> &str {
        &self.name
    }

    /// The target's root source, relative to the workspace root when it lies
    /// inside it.
    pub(crate) fn root(&self) -> &Path {
        &self.root
    }

    /// Whether this is an integration test `cargo test` builds with no feature
    /// asked for.
    pub(crate) fn is_test(&self) -> bool {
        self.tested && self.kinds.iter().any(|kind| kind == "test")
    }
}

impl Dependency {
    pub(crate) fn name(&self) -> &str {
        &self.name
    }

    /// Whether only the member's own tests, examples and benchmarks use it.
    pub(crate) fn is_development(&self) -> bool {
        self.kind == Some(DependencyKind::Dev)
    }

    /// Whether the member's own code uses it when it runs, rather than only
    /// its tests or its build script.
    pub(crate) fn is_runtime(&self) -> bool {
        self.kind.is_none()
    }

    /// The directory of a path dependency, relative to the workspace root
    /// when it lies inside it.
    pub(crate) fn path(&self) -> Option<&Path> {
        self.path.as_deref()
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
mod tests;
