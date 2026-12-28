//! A new application that depends on the crates as a service does.

use std::env;
use std::error::Error;
use std::fs;
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};
use std::process::{self, Command};
use std::sync::atomic::{AtomicUsize, Ordering};

use serde::Deserialize;

use crate::guide::regions::regions;
use crate::workspace::cargo;

/// The test that holds the guide's first program, relative to the workspace root.
const GUIDE: &str = "tests/api/db/tests/guide.rs";
const FIRST_PROGRAM: &str = "first-read";
/// The name of the application's own package.
const NAME: &str = "shop";

static WRITTEN: AtomicUsize = AtomicUsize::new(0);

/// A package of its own outside the workspace, removed when dropped.
pub struct Application(PathBuf);

#[derive(Deserialize)]
struct Lockfile {
    package: Vec<Locked>,
}

/// One package of a lockfile.
#[derive(Deserialize)]
pub(crate) struct Locked {
    pub(crate) name: String,
    /// A package named by its path has none.
    pub(crate) source: Option<String>,
}

impl Application {
    /// An empty directory. A path already taken is left to whoever made it.
    fn unused() -> io::Result<Self> {
        loop {
            let written = WRITTEN.fetch_add(1, Ordering::Relaxed);
            let named = format!("parallax-application-{}-{written}", process::id());
            let path = env::temp_dir().join(named);
            match fs::create_dir(&path) {
                Ok(()) => return Ok(Self(path)),
                Err(error) if error.kind() == ErrorKind::AlreadyExists => {}
                Err(error) => return Err(error),
            }
        }
    }

    /// An application whose program is `main` and whose `[dependencies]` hold one
    /// line for each of `dependencies`.
    ///
    /// It starts from the lockfile of `workspace`. Cargo then resolves to the
    /// versions the workspace is tested with, whatever else this host holds or a
    /// registry offers.
    ///
    /// # Errors
    ///
    /// When a file cannot be written, or the lockfile cannot be read.
    pub fn new(workspace: &Path, dependencies: &[String], main: &str) -> io::Result<Self> {
        let application = Self::unused()?;
        let Self(directory) = &application;
        fs::create_dir(directory.join("src"))?;
        let manifest = format!(
            "[package]\nname = \"{NAME}\"\nedition = \"2024\"\n\n[dependencies]\n{}\n",
            dependencies.join("\n")
        );
        fs::write(directory.join("Cargo.toml"), manifest)?;
        fs::write(directory.join("src/main.rs"), main)?;
        fs::copy(workspace.join("Cargo.lock"), directory.join("Cargo.lock"))?;
        Ok(application)
    }

    /// The first program of the usage guide, with the dependencies it needs.
    /// `parallax` answers the line of the manifest for each Parallax crate.
    ///
    /// # Errors
    ///
    /// Those of [`Self::new`], and when no test of `workspace` marks the program.
    pub fn of_the_guide(
        workspace: &Path,
        parallax: impl Fn(&str) -> String,
    ) -> Result<Self, Box<dyn Error>> {
        let program = regions(&fs::read_to_string(workspace.join(GUIDE))?)
            .map_err(|refusals| {
                let refusals: Vec<String> = refusals.iter().map(ToString::to_string).collect();
                format!("{GUIDE}: {}", refusals.join("; "))
            })?
            .into_iter()
            .find(|region| region.id == FIRST_PROGRAM)
            .ok_or_else(|| format!("{GUIDE} marks no example `{FIRST_PROGRAM}`"))?;
        let dependencies = [
            parallax("parallax"),
            parallax("parallax-postgres"),
            "tokio = { version = \"1\", features = [\"macros\", \"rt-multi-thread\"] }".to_owned(),
        ];
        Ok(Self::new(workspace, &dependencies, &program.code)?)
    }

    /// What Cargo answers to `arguments` here. The wrapper that instruments the
    /// workspace's crates for coverage is left out, so a build is the one an
    /// application gets.
    fn cargo(&self, arguments: &[&str]) -> Result<String, Box<dyn Error>> {
        let output = Command::new(cargo())
            .current_dir(&self.0)
            .env_remove("RUSTC_WRAPPER")
            .args(arguments)
            .output()?;
        if !output.status.success() {
            let reason = String::from_utf8_lossy(&output.stderr);
            return Err(format!("cargo {arguments:?}: {reason}").into());
        }
        Ok(String::from_utf8(output.stdout)?)
    }

    /// Downloads what the application depends on for this host. The other methods
    /// work without the network.
    ///
    /// # Errors
    ///
    /// When Cargo does not find all of it.
    pub fn fetch(&self) -> Result<(), Box<dyn Error>> {
        self.cargo(&["fetch", "--target", "host-tuple"]).map(drop)
    }

    /// The packages the application is locked to that are no registry's, without
    /// its own.
    ///
    /// # Errors
    ///
    /// When the lockfile cannot be read.
    pub(crate) fn unregistered(&self) -> Result<Vec<Locked>, Box<dyn Error>> {
        let lockfile: Lockfile = toml::from_str(&fs::read_to_string(self.0.join("Cargo.lock"))?)?;
        Ok(lockfile
            .package
            .into_iter()
            .filter(|Locked { name, source }| {
                let registered = source
                    .as_ref()
                    .is_some_and(|source| source.starts_with("registry+"));
                name != NAME && !registered
            })
            .collect())
    }

    /// Cargo's metadata of the application, resolved for this host alone: the
    /// crates of other platforms may never have been downloaded.
    ///
    /// # Errors
    ///
    /// When Cargo cannot resolve the application.
    pub fn metadata(&self) -> Result<String, Box<dyn Error>> {
        self.cargo(&[
            "metadata",
            "--offline",
            "--format-version",
            "1",
            "--filter-platform",
            "host-tuple",
        ])
    }

    /// Builds the program. The build directory is one for every application of
    /// `workspace`, and keeps what they depend on for the next.
    ///
    /// # Errors
    ///
    /// When the program does not build.
    pub fn build(&self, workspace: &Path) -> Result<(), Box<dyn Error>> {
        let target = workspace.join("target/distribution");
        self.cargo(&[
            "build",
            "--offline",
            "--target-dir",
            &target.to_string_lossy(),
        ])
        .map(drop)
    }
}

impl Drop for Application {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
