use std::cell::Cell;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;

use super::{prepare, settings};

/// A scratch build directory, removed when dropped.
struct Build(PathBuf);

impl Build {
    fn new(name: &str) -> Self {
        let root = std::env::temp_dir().join(format!(
            "xtask-coverage-build-{}-{name}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&root);
        Self(root)
    }

    fn write(&self, path: &str) -> PathBuf {
        let file = self.0.join(path);
        fs::create_dir_all(file.parent().expect("a parent")).expect("a directory");
        fs::write(&file, "").expect("a file");
        file
    }

    /// The settings of a build under this directory, whose Cargo configuration
    /// is `configuration`, with `variable` set.
    fn settings(&self, configuration: &str, variable: (&str, &str)) -> String {
        fs::write(self.write(".cargo/config.toml"), configuration).expect("a configuration");
        let (name, value) = variable;
        settings(
            [(name.into(), value.into())],
            &self.0.join("workspace"),
            None,
        )
        .expect("readable settings")
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for Build {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Whether preparing `build` for `described` cleans it.
fn cleans(build: &Build, described: &str) -> bool {
    let cleaned = Cell::new(false);
    prepare(build.path(), described, || {
        cleaned.set(true);
        Ok(())
    })
    .expect("a prepared build");
    cleaned.get()
}

#[test]
fn a_build_is_cleaned_once_for_each_description() {
    let build = Build::new("described");
    let observed =
        ["one", "one", "another", "another", "one"].map(|described| cleans(&build, described));
    assert_eq!(observed, [true, false, true, false, true]);
}

#[test]
fn a_clean_that_fails_is_tried_again() {
    let build = Build::new("failed");
    assert!(prepare(build.path(), "one", || Err("no clean".into())).is_err());
    assert!(cleans(&build, "one"));
}

#[test]
fn a_build_whose_clean_was_cut_short_is_prepared_for_no_description() {
    let build = Build::new("cut-short");
    cleans(&build, "one");
    assert!(prepare(build.path(), "another", || Err("no clean".into())).is_err());
    assert!(cleans(&build, "one"));
}

#[test]
fn only_a_changed_description_removes_the_profiles_and_nothing_else() {
    let build = Build::new("profiles");
    cleans(&build, "one");
    let profile = build.write("debug/build/departed/0a/out/departed-0a.profraw");
    let artifact = build.write("debug/build/dependency/0b/out/libdependency-0b.rlib");

    cleans(&build, "one");
    assert!(profile.exists());

    cleans(&build, "another");
    assert!(!profile.exists());
    assert!(artifact.exists());
}

#[test]
fn callers_racing_for_one_build_clean_it_once() {
    let build = Build::new("raced");
    let cleaned = AtomicUsize::new(0);
    thread::scope(|scope| {
        (0..8).for_each(|_| {
            scope.spawn(|| {
                prepare(build.path(), "one", || {
                    cleaned.fetch_add(1, Ordering::Relaxed);
                    Ok(())
                })
                .expect("a prepared build");
            });
        });
    });
    assert_eq!(cleaned.into_inner(), 1);
}

#[test]
fn a_setting_that_changes_the_build_changes_its_settings() {
    let build = Build::new("settings");
    let unset = build.settings("", ("TERM", "dumb"));
    let changed = [
        ("", ("RUSTFLAGS", "-C debug-assertions=no")),
        ("", ("CARGO_PROFILE_DEV_DEBUG_ASSERTIONS", "false")),
        ("[build]\nrustflags = ['--cfg=other']", ("TERM", "dumb")),
        ("[profile.dev]\ndebug-assertions = false", ("TERM", "dumb")),
    ]
    .map(|(configuration, variable)| build.settings(configuration, variable) != unset);
    assert_eq!(changed, [true; 4]);
}

#[test]
fn a_credential_is_no_build_setting() {
    let build = Build::new("credentials");
    let unset = build.settings("", ("TERM", "dumb"));
    let held = build.settings(
        "[registry]\ntoken = 'secret'",
        ("CARGO_REGISTRY_TOKEN", "secret"),
    );
    assert_eq!(held, unset);
}

#[test]
fn a_wrapped_compiler_gets_a_variable_no_shell_can_spell() {
    let wrapper = concat!(env!("CARGO_MANIFEST_DIR"), "/keep-macro-profile.sh");
    let compiled = Command::new(wrapper)
        .arg("env")
        .env("CARGO_BIN_EXE_with-hyphen", "program")
        .output()
        .expect("a wrapped program");
    let environment = String::from_utf8(compiled.stdout).expect("a UTF-8 environment");
    assert!(environment.contains("CARGO_BIN_EXE_with-hyphen=program"));
}
