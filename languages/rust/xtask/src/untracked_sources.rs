//! `check-untracked-sources`: no Rust source or manifest under `crates/`,
//! the test root or `xtask/` exists on disk but outside git.
//!
//! Changed-line coverage takes its line inventory from git, so a source git
//! does not know scores no changed line and passes vacuously, while Cargo
//! still builds and tests it from disk. Ignored files count as untracked for
//! the same reason.

use std::error::Error;
use std::path::Path;
use std::process::{Command, ExitCode};

use crate::workspace::Workspace;

/// The directories, relative to the workspace root, whose sources are guarded
/// beside the test root.
const GUARDED: [&str; 2] = ["crates", "xtask"];

/// Whether `path` is a Rust source or a Cargo manifest.
fn is_guarded(path: &str) -> bool {
    Path::new(path)
        .extension()
        .is_some_and(|extension| extension == "rs")
        || Path::new(path)
            .file_name()
            .is_some_and(|name| name == "Cargo.toml")
}

/// Every guarded path under `root` and its `test_root` that git does not
/// track, ignored or not.
fn untracked(root: &Path, test_root: &Path) -> Result<Vec<String>, String> {
    let output = Command::new("git")
        .current_dir(root)
        .args(["ls-files", "--others", "-z", "--"])
        .args(GUARDED)
        .arg(test_root)
        .output()
        .map_err(|error| format!("git could not start: {error}"))?;
    if !output.status.success() {
        return Err(format!(
            "`git ls-files` failed in {}: {}",
            root.display(),
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    let mut paths: Vec<String> = String::from_utf8_lossy(&output.stdout)
        .split('\0')
        .filter(|path| is_guarded(path))
        .map(str::to_owned)
        .collect();
    paths.sort();
    Ok(paths)
}

/// Checks the workspace enclosing the current directory.
///
/// # Errors
///
/// When the workspace cannot be read or git cannot list its files.
pub fn run() -> Result<ExitCode, Box<dyn Error>> {
    let workspace = Workspace::load()?;
    let paths = untracked(workspace.root(), workspace.test_root())?;
    Ok(crate::verdict(
        "Every Rust source and manifest is tracked.",
        "These Rust sources and manifests are outside git, so changed-line coverage cannot see them; `git add` each:",
        &paths,
    ))
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::process::Command;

    use super::untracked as untracked_under;

    fn untracked(root: &Path) -> Result<Vec<String>, String> {
        untracked_under(root, Path::new("tests"))
    }

    /// A scratch git repository, removed when dropped.
    struct Repository(PathBuf);

    impl Repository {
        fn new(name: &str) -> Self {
            let root =
                std::env::temp_dir().join(format!("xtask-untracked-{}-{name}", std::process::id()));
            let _ = fs::remove_dir_all(&root);
            fs::create_dir_all(&root).expect("a scratch directory");
            let repository = Self(root);
            repository.git(&["init", "--quiet"]);
            repository
        }

        fn git(&self, arguments: &[&str]) {
            let status = Command::new("git")
                .current_dir(&self.0)
                .args(arguments)
                .status()
                .expect("git runs");
            assert!(status.success(), "git {arguments:?}");
        }

        fn write(&self, path: &str) {
            let file = self.0.join(path);
            fs::create_dir_all(file.parent().expect("a parent")).expect("a directory");
            fs::write(file, "").expect("a file");
        }

        fn root(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for Repository {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn reports_each_untracked_source_and_manifest_under_the_guarded_directories() {
        let repository = Repository::new("guarded");
        for path in [
            "crates/parallax-core/src/lib.rs",
            "crates/parallax-core/src/sql.rs",
            "crates/parallax-core/Cargo.toml",
            "tests/api/dbfree/src/lib.rs",
            "xtask/src/check.rs",
            "crates/parallax-core/README.md",
            "docs/notes.rs",
            "build.rs",
        ] {
            repository.write(path);
        }
        repository.git(&["add", "crates/parallax-core/src/lib.rs"]);

        let found = untracked(repository.root()).expect("git lists the files");

        assert_eq!(
            found,
            [
                "crates/parallax-core/Cargo.toml",
                "crates/parallax-core/src/sql.rs",
                "tests/api/dbfree/src/lib.rs",
                "xtask/src/check.rs",
            ]
        );
    }

    #[test]
    fn staging_a_source_is_enough() {
        let repository = Repository::new("staged");
        repository.write("crates/parallax/src/lib.rs");
        repository.git(&["add", "crates"]);

        assert_eq!(untracked(repository.root()), Ok(vec![]));
    }

    #[test]
    fn the_declared_test_root_is_guarded() {
        let repository = Repository::new("test-root");
        repository.write("suites/api/dbfree/src/lib.rs");

        assert_eq!(
            untracked_under(repository.root(), Path::new("suites")),
            Ok(vec!["suites/api/dbfree/src/lib.rs".to_owned()])
        );
    }

    #[test]
    fn an_ignored_source_is_still_reported() {
        let repository = Repository::new("ignored");
        repository.write("xtask/src/generated.rs");
        fs::write(repository.root().join(".gitignore"), "generated.rs\n").expect("an ignore file");

        assert_eq!(
            untracked(repository.root()),
            Ok(vec!["xtask/src/generated.rs".to_owned()])
        );
    }

    #[test]
    fn a_directory_outside_git_is_refused_rather_than_passed() {
        let scratch = std::env::temp_dir().join(format!("xtask-not-git-{}", std::process::id()));
        fs::create_dir_all(&scratch).expect("a scratch directory");

        let refusal = untracked(&scratch);
        let _ = fs::remove_dir_all(&scratch);

        assert!(refusal.is_err(), "{refusal:?}");
    }
}
