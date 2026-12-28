//! A new application that depends on the crates as a service does.

use std::env;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::process::{self, Command};
use std::sync::atomic::{AtomicUsize, Ordering};

static WRITTEN: AtomicUsize = AtomicUsize::new(0);

pub(crate) fn workspace() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../..")
        .canonicalize()
        .unwrap()
}

/// A package of its own outside the workspace, removed when dropped.
pub(crate) struct Application(PathBuf);

impl Application {
    /// An empty directory. A path already taken is left to whoever made it.
    fn unused() -> Self {
        loop {
            let written = WRITTEN.fetch_add(1, Ordering::Relaxed);
            let named = format!("parallax-application-{}-{written}", process::id());
            let path = env::temp_dir().join(named);
            match fs::create_dir(&path) {
                Ok(()) => return Self(path),
                Err(error) if error.kind() == ErrorKind::AlreadyExists => {}
                Err(error) => panic!("{}: {error}", path.display()),
            }
        }
    }

    /// An application whose program is `main` and whose `[dependencies]` hold one
    /// line for each of `dependencies`.
    ///
    /// It starts from the workspace's lockfile. Cargo then resolves to the versions
    /// the build of the workspace has downloaded, whatever else this host holds.
    pub(crate) fn new(dependencies: &[String], main: &str) -> Self {
        let application = Self::unused();
        let Self(directory) = &application;
        fs::create_dir(directory.join("src")).unwrap();
        let manifest = format!(
            "[package]\nname = \"shop\"\nedition = \"2024\"\n\n[dependencies]\n{}\n",
            dependencies.join("\n")
        );
        fs::write(directory.join("Cargo.toml"), manifest).unwrap();
        fs::write(directory.join("src/main.rs"), main).unwrap();
        fs::copy(workspace().join("Cargo.lock"), directory.join("Cargo.lock")).unwrap();
        application
    }

    /// What Cargo answers to `arguments` here without the network. The wrapper
    /// that instruments the workspace's crates for coverage is left out, so a
    /// build is the one an application gets.
    fn cargo(&self, arguments: &[&str]) -> String {
        let output = Command::new(env!("CARGO"))
            .current_dir(&self.0)
            .env_remove("RUSTC_WRAPPER")
            .args(arguments)
            .arg("--offline")
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "cargo {arguments:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).unwrap()
    }

    /// Cargo's metadata of the application, resolved for this host alone: the
    /// crates of other platforms may never have been downloaded.
    pub(crate) fn metadata(&self) -> String {
        self.cargo(&[
            "metadata",
            "--format-version",
            "1",
            "--filter-platform",
            "host-tuple",
        ])
    }

    /// Builds the program into `target`, which keeps what it depends on for the
    /// next application built there.
    pub(crate) fn build(&self, target: &Path) {
        self.cargo(&["build", "--target-dir", target.to_str().unwrap()]);
    }
}

impl Drop for Application {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
