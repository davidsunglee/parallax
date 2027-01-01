use std::cell::Cell;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;

use super::prepare;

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
