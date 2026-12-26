//! A corpus case with its text changed, so that a test shows what follows from
//! what a case states and not from which case it is.

use std::fs;
use std::io::ErrorKind;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

use parallax_case_runner::case::Case;

static CHANGED: AtomicUsize = AtomicUsize::new(0);

/// The checkout a changed case is read from, removed when dropped. A case reads
/// its model and fixtures from it as they are first needed.
pub struct Checkout(PathBuf);

impl Checkout {
    /// An empty checkout. A path already taken is left to whoever made it.
    fn unused() -> Self {
        let shared = std::env::temp_dir().canonicalize().unwrap();
        loop {
            let changed = CHANGED.fetch_add(1, Ordering::Relaxed);
            let named = format!("parallax-altered-{}-{changed}", std::process::id());
            let path = shared.join(named);
            match fs::create_dir(&path) {
                Ok(()) => return Self(path),
                Err(error) if error.kind() == ErrorKind::AlreadyExists => {}
                Err(error) => panic!("{}: {error}", path.display()),
            }
        }
    }
}

impl Drop for Checkout {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// The corpus case `id` as `change` rewrites it, in a checkout of its own whose
/// models, fixtures and bindings are the corpus's.
pub fn altered(id: &str, change: impl FnOnce(&str) -> String) -> (Case, Checkout) {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../../..")
        .canonicalize()
        .unwrap();
    let authored = root.join(Case::identified(&root, id).unwrap().reference);
    let checkout = Checkout::unused();
    let scratch = &checkout.0;
    let cases = scratch.join("core/compatibility/cases");
    fs::create_dir_all(&cases).unwrap();
    for shared in ["models", "fixtures", "bindings"] {
        let shared = Path::new("core/compatibility").join(shared);
        symlink(root.join(&shared), scratch.join(&shared)).unwrap();
    }
    let path = cases.join(authored.file_name().unwrap());
    fs::write(&path, change(&fs::read_to_string(&authored).unwrap())).unwrap();
    (Case::read(scratch, &path).unwrap(), checkout)
}

/// `text` with its one `stated` replaced by `changed`.
pub fn once(text: &str, stated: &str, changed: &str) -> String {
    assert_eq!(text.matches(stated).count(), 1, "{stated} in {text}");
    text.replacen(stated, changed, 1)
}

/// `text` less the lifecycle it states last.
pub fn without_lifecycle(text: &str) -> String {
    let (kept, _) = text.split_once("  executionLifecycle:\n").unwrap();
    kept.to_owned()
}
