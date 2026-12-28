//! The workflow that releases the crates, run against a `gh` that answers from
//! files and Git repositories on this host.

mod workflow;

use std::collections::BTreeMap;
use std::env;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::{Value, json};

use workflow::{Failure, Host, Workflow};

const REPOSITORY: &str = "owner/project";
const COMMIT: &str = "1111111111111111111111111111111111111111";
const OTHER: &str = "2222222222222222222222222222222222222222";

const NOTES: &str = "\
# Release notes

## 0.2.0

What comes next.

## 0.1.0

The first \"release\" of $HOME.

```text
## 0.1.0
```

> ## 0.1.0
>
> - ## What was asked for

### Upgrading

See [the guide](https://example.com/guide).

## 0.0.9

What came before.
";
const SECTION: &str = "\
The first \"release\" of $HOME.

```text
## 0.1.0
```

> ## 0.1.0
>
> - ## What was asked for

### Upgrading

See [the guide](https://example.com/guide).";

/// Logs its arguments beside `$0`, separated by `|`.
const LOGGED: &str = "#!/bin/sh
IFS='|'; echo \"${0##*/}|$*\" >> \"${0%/*}/log\"; unset IFS
";
/// Answers with the file named for what is asked, and with the status a second
/// file holds.
const GH: &str = r#"
[ -n "$GH_TOKEN" ] || exit 4
case "$1 $2" in
  "api "*/workflows/*) answer=runs ;;
  "api "*/matching-refs/*) answer=tags ;;
  "release create") answer=created ;;
esac
cat "${0%/*}/$answer"
exit "$(cat "${0%/*}/$answer.status")"
"#;
const JUST: &str = "exit \"$(cat \"${0%/*}/just.status\")\"\n";

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../../..")
        .canonicalize()
        .unwrap()
}

fn workflow() -> Workflow {
    Workflow::read(&fs::read_to_string(root().join(".github/workflows/release-rust.yml")).unwrap())
}

/// A directory of the test's own, empty, at the path every run of it uses.
fn directory(name: &str) -> PathBuf {
    let directory = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join("release-workflow")
        .join(name);
    if directory.exists() {
        fs::remove_dir_all(&directory).unwrap();
    }
    fs::create_dir_all(&directory).unwrap();
    directory
}

fn run(
    id: u64,
    commit: &str,
    event: &str,
    branch: &str,
    status: &str,
    conclusion: &Value,
) -> Value {
    json!({
        "id": id, "head_sha": commit, "event": event, "head_branch": branch,
        "status": status, "conclusion": conclusion,
    })
}

fn passed(id: u64) -> Value {
    run(id, COMMIT, "push", "main", "completed", &json!("success"))
}

fn runs(runs: &[Value]) -> String {
    json!({"workflow_runs": runs}).to_string()
}

fn tags(tags: &[&str]) -> String {
    let references: Vec<Value> = tags
        .iter()
        .map(|tag| json!({"ref": format!("refs/tags/{tag}")}))
        .collect();
    json!(references).to_string()
}

/// A checkout of `COMMIT` that may be released, beside the programs its
/// workflow calls.
struct Release(Host);

impl Release {
    fn new(name: &str) -> Self {
        let directory = directory(name);
        let checkout = directory.join("checkout");
        fs::create_dir_all(checkout.join("languages/rust/docs")).unwrap();
        fs::write(
            checkout.join("languages/rust/Cargo.toml"),
            "[workspace]\nmembers = []\n\n[workspace.package]\nversion = \"0.1.0\"\n\n\
             [workspace.metadata.parallax]\ntest-root = \"tests\"\n",
        )
        .unwrap();
        let release = Self(host(&directory, checkout, COMMIT.to_owned()));
        release.state("notes", NOTES);
        release.state("runs", &runs(&[passed(7)]));
        release.state("tags", &tags(&["rust-v0.1.0-rc.1", "rust-v0.1.01"]));
        release
    }

    fn state(&self, what: &str, text: &str) {
        let Host {
            checkout, programs, ..
        } = &self.0;
        let file = match what {
            "notes" => checkout.join("languages/rust/docs/releases.md"),
            _ => programs.join(what),
        };
        fs::write(file, text).unwrap();
    }

    /// Runs the workflow up to the release, and answers its first failure.
    fn cut(&self) -> Result<(), Failure> {
        self.cut_in(&mut workflow())
    }

    /// Runs the jobs up to the release in the present attempt of `workflow`.
    fn cut_in(&self, workflow: &mut Workflow) -> Result<(), Failure> {
        let checked = workflow.run("check", &self.0);
        let published = workflow.run("publish", &self.0);
        checked.and(published)
    }

    fn log(&self) -> String {
        fs::read_to_string(self.0.programs.join("log")).unwrap_or_default()
    }

    /// Asserts that `step` refuses the release for `reason`, and none is created.
    fn is_refused(&self, step: &str, reason: &str) {
        let refusal = self.cut().expect_err(reason);

        assert_eq!(refusal.step, step, "{}", refusal.reason);
        assert!(refusal.reason.contains(reason), "{}", refusal.reason);
        assert!(!self.log().contains("release|create"), "{reason}");
    }
}

fn program(path: &Path, script: &str) {
    fs::write(path, script).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

/// A host whose programs are the workflow's tools. Its `cargo` runs the
/// workspace's own commands and does nothing else.
fn host(directory: &Path, checkout: PathBuf, commit: String) -> Host {
    let programs = directory.join("programs");
    fs::create_dir(&programs).unwrap();
    let xtask = format!(
        "[ \"$1\" = xtask ] || exit 0\nshift\nexec {:?} \"$@\"\n",
        env!("CARGO_BIN_EXE_xtask-under-test"),
    );
    for (name, script) in [
        ("cargo", &*xtask),
        ("gh", GH),
        ("just", JUST),
        ("rustup", ""),
    ] {
        program(&programs.join(name), &format!("{LOGGED}{script}"));
    }
    fs::write(programs.join("created"), "").unwrap();
    for status in [
        "created.status",
        "just.status",
        "runs.status",
        "tags.status",
    ] {
        fs::write(programs.join(status), "0").unwrap();
    }
    Host {
        checkout,
        programs,
        output: directory.join("output"),
        commit,
        variables: vec![
            ("GITHUB_REF", "refs/heads/main".to_owned()),
            ("GITHUB_REPOSITORY", REPOSITORY.to_owned()),
            (
                "GITHUB_SERVER_URL",
                format!("file://{}", directory.display()),
            ),
            // Refuses every connection. What a build needs beside the Git
            // repositories was downloaded for the workspace.
            ("CARGO_HTTP_PROXY", "http://127.0.0.1:9".to_owned()),
        ],
    }
}

const CHECK: &str = "Require CI, release notes and an unused tag";

#[test]
fn a_commit_that_passes_the_checks_is_released_under_its_version_with_its_notes() {
    let release = Release::new("released");

    release.cut().unwrap();

    let ci = format!(
        "gh|api|repos/{REPOSITORY}/actions/workflows/ci.yml/runs?event=push&head_sha={COMMIT}&per_page=100\n"
    );
    assert_eq!(
        release.log(),
        format!(
            "rustup|toolchain|install\n\
             cargo|xtask|check-release|{REPOSITORY}|{COMMIT}\n\
             {ci}\
             gh|api|repos/{REPOSITORY}/git/matching-refs/tags/rust-v0.1.0\n\
             cargo|fetch|--locked\n\
             just|rust-test-distribution\n\
             gh|release|create|rust-v0.1.0|--repo|{REPOSITORY}|--target|{COMMIT}|\
             --title|Parallax Rust 0.1.0|--notes|{SECTION}\n"
        )
    );
}

#[test]
fn a_release_that_failed_is_created_only_after_its_checks_run_again() {
    let release = Release::new("again");
    let mut workflow = workflow();
    release.state("created.status", "1");
    let failed = release.cut_in(&mut workflow).unwrap_err();
    assert_eq!(failed.step, "Create the release and its tag");
    release.state("created.status", "0");
    release.state("log", "");

    workflow.run_again();
    let alone = workflow.run("publish", &release.0).unwrap_err();
    assert_eq!(alone.step, "Require the checks of this attempt");
    assert_eq!(release.log(), "");

    workflow.run_again();
    release.cut_in(&mut workflow).unwrap();
    assert!(release.log().contains("gh|release|create|rust-v0.1.0|"));
}

#[test]
fn another_branch_than_main_is_not_released() {
    let mut release = Release::new("branch");
    release.0.variables[0].1 = "refs/heads/release/0.1".to_owned();

    release.is_refused("Refuse any ref but main", "");
}

#[test]
fn a_commit_without_a_successful_ci_run_of_its_push_to_main_is_not_released() {
    let release = Release::new("ci");
    let success = json!("success");
    let ended =
        |id, conclusion: &str| run(id, COMMIT, "push", "main", "completed", &json!(conclusion));
    let running = run(8, COMMIT, "push", "main", "in_progress", &Value::Null);
    for (answered, reason) in [
        (vec![], "CI never ran"),
        (
            vec![run(7, OTHER, "push", "main", "completed", &success)],
            "CI never ran",
        ),
        (
            vec![run(
                7,
                COMMIT,
                "workflow_dispatch",
                "main",
                "completed",
                &success,
            )],
            "CI never ran",
        ),
        (
            vec![run(7, COMMIT, "push", "release/0.1", "completed", &success)],
            "CI never ran",
        ),
        (vec![ended(7, "failure")], "its conclusion is failure"),
        (vec![ended(7, "cancelled")], "its conclusion is cancelled"),
        (vec![running.clone()], "is in_progress"),
        (vec![running, passed(7)], "CI run 8"),
        (vec![passed(7), ended(8, "failure")], "CI run 8"),
    ] {
        release.state("runs", &runs(&answered));

        release.is_refused(CHECK, reason);
    }
}

#[test]
fn a_version_without_one_section_of_notes_of_its_own_is_not_released() {
    let release = Release::new("notes");
    for (notes, reason) in [
        (
            NOTES.replace("\n## 0.1.0\n\nThe", "\n## Unreleased\n\nThe"),
            "has 0 sections",
        ),
        (NOTES.replace("## 0.0.9", "## 0.1.0"), "has 2 sections"),
        (
            "## 0.1.0\n\n## 0.0.9\n\nWhat came before.\n".to_owned(),
            "says nothing",
        ),
        (
            NOTES.replace("https://example.com/guide", "guide/README.md"),
            "`guide/README.md`",
        ),
        (
            NOTES.replace(
                "[the guide](https://example.com/guide)",
                "<a href=\"guide/README.md\">the guide</a>",
            ),
            "hold HTML",
        ),
        (
            NOTES.replace("### Upgrading", "<img src=\"guide.png\">"),
            "hold HTML",
        ),
    ] {
        release.state("notes", &notes);

        release.is_refused(CHECK, reason);
    }
}

#[test]
fn a_version_that_has_a_tag_is_not_released_again() {
    let release = Release::new("tag");
    release.state("tags", &tags(&["rust-v0.1.0-rc.1", "rust-v0.1.0"]));

    release.is_refused(CHECK, "the tag `rust-v0.1.0` exists already");
}

#[test]
fn an_answer_github_did_not_give_is_no_permission() {
    let release = Release::new("answers");
    let mut of_no_branch = run(8, COMMIT, "push", "main", "completed", &json!("failure"));
    of_no_branch.as_object_mut().unwrap().remove("head_branch");
    let of_no_branch = runs(&[passed(7), of_no_branch]);
    for (question, usual, unusable) in [
        (
            "runs",
            runs(&[passed(7)]),
            [
                ("", "answered something else"),
                ("{}", "missing field `workflow_runs`"),
                (&*of_no_branch, "missing field `head_branch`"),
            ],
        ),
        (
            "tags",
            tags(&[]),
            [
                ("", "answered something else"),
                (r#"[{"name": "rust-v0.1.0"}]"#, "missing field `ref`"),
                (r#"[{"ref": ""}]"#, "GitHub answered ``"),
            ],
        ),
    ] {
        for (answer, reason) in unusable {
            release.state(question, answer);
            release.is_refused(CHECK, reason);
        }

        release.state(question, &usual);
        release.state(&format!("{question}.status"), "1");
        release.is_refused(CHECK, "gh api");
        release.state(&format!("{question}.status"), "0");
    }
    release.cut().unwrap();
}

#[test]
fn a_commit_whose_distribution_tests_fail_is_not_released() {
    let release = Release::new("distribution");
    release.state("just.status", "1");

    release.is_refused("just rust-test-distribution", "");
}

#[test]
fn only_the_job_that_releases_may_write_and_one_release_runs_at_a_time() {
    let document = workflow().document;

    let stated: Vec<(&str, &Value)> = document["jobs"]
        .as_object()
        .unwrap()
        .iter()
        .map(|(job, stated)| (&**job, &stated["permissions"]))
        .chain([("every job", &document["permissions"])])
        .collect();
    let beyond_reading: Vec<(&str, &str, &Value)> = stated
        .iter()
        .flat_map(|(job, permissions)| {
            let permissions = permissions.as_object().expect("each scope is stated");
            permissions
                .iter()
                .filter(|(_, access)| *access != "read")
                .map(|(scope, access)| (*job, &**scope, access))
        })
        .collect();
    assert_eq!(beyond_reading, [("publish", "contents", &json!("write"))]);
    assert_eq!(document["on"], json!({"workflow_dispatch": null}));
    assert_eq!(
        document["concurrency"],
        json!({"group": "release-rust", "cancel-in-progress": false})
    );
}

/// A Git repository of files as this checkout holds them.
struct Source(PathBuf);

impl Source {
    fn new(directory: &Path) -> Self {
        let path = directory.join(REPOSITORY);
        fs::create_dir_all(&path).unwrap();
        let source = Self(path);
        source.git(&["init", "--quiet", "--bare"]);
        source
    }

    /// Runs `git` on the repository, whose commits differ only by what they
    /// hold. Neither the environment of this process nor the host's
    /// configuration reaches it: they could name another index, sign or run
    /// hooks.
    fn git(&self, arguments: &[&str]) -> String {
        let output = Command::new("git")
            .current_dir(root())
            .env_clear()
            .envs(env::var_os("PATH").map(|path| ("PATH", path)))
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_DIR", &self.0)
            .envs(["AUTHOR", "COMMITTER"].into_iter().flat_map(|role| {
                [
                    ("NAME", "Release test"),
                    ("EMAIL", "release@example.invalid"),
                    ("DATE", "2026-01-01T00:00:00Z"),
                ]
                .map(|(what, value)| (format!("GIT_{role}_{what}"), value))
            }))
            .args(arguments)
            .output()
            .unwrap();
        assert!(output.status.success(), "{arguments:?}: {output:?}");
        String::from_utf8(output.stdout).unwrap().trim().to_owned()
    }

    fn commit(&self, message: &str, sources: &[&str]) -> String {
        let work_tree = format!("--work-tree={}", root().display());
        self.git(&[&[&*work_tree, "add", "--"], sources].concat());
        self.git(&[
            &work_tree,
            "commit",
            "--quiet",
            "--allow-empty",
            "-m",
            message,
        ]);
        self.git(&["rev-parse", "HEAD"])
    }
}

/// What the crates are built from.
const SOURCES: [&str; 4] = [
    "languages/rust/Cargo.toml",
    "languages/rust/README.md",
    "languages/rust/crates",
    "core/schemas",
];

/// The workflow whose first attempt created the release `tag`.
fn released(tag: &str) -> Workflow {
    workflow()
        .after("check", &[("attempt", "1"), ("tag", tag)])
        .after("publish", &[])
}

#[test]
fn a_tag_is_verified_only_once_it_is_released() {
    let host = host(&directory("unreleased"), root(), COMMIT.to_owned());

    let skipped = workflow()
        .after("check", &[("tag", "rust-v0.1.0")])
        .run("verify", &host)
        .unwrap_err();

    assert_eq!((&*skipped.step, &*skipped.reason), ("needs", "publish"));
}

#[test]
fn a_verification_that_failed_runs_again_alone_and_builds_from_the_tag() {
    let directory = directory("verified");
    let source = Source::new(&directory);
    let commit = source.commit("Release", &SOURCES);
    let host = host(&directory, root(), commit);
    let mut workflow = released("rust-v0.1.0");
    workflow.run("verify", &host).unwrap_err();
    source.git(&["tag", "rust-v0.1.0"]);
    source.commit("Go on", &SOURCES);

    workflow.run_again();

    workflow.run("verify", &host).unwrap();
}

#[test]
fn a_tag_of_another_commit_is_not_verified() {
    let directory = directory("misplaced");
    let source = Source::new(&directory);
    let earlier = source.commit("Someone's", &SOURCES[..1]);
    let commit = source.commit("Release", &SOURCES[..1]);
    source.git(&["tag", "misplaced", &earlier]);
    source.git(&[
        "tag",
        "--annotate",
        "--message",
        "Annotated",
        "annotated",
        &commit,
    ]);
    let host = host(&directory, root(), commit);
    for tag in ["misplaced", "annotated", "absent"] {
        let refusal = released(tag).run("verify", &host).unwrap_err();

        assert_eq!(
            refusal.step, "Require the tag at the checked commit",
            "{tag}"
        );
    }
}

#[test]
fn a_tag_whose_crates_do_not_build_is_not_verified() {
    let directory = directory("incomplete");
    let source = Source::new(&directory);
    let commit = source.commit("Release without a file the crates include", &SOURCES[..3]);
    source.git(&["tag", "rust-v0.1.0"]);

    let refusal = released("rust-v0.1.0")
        .run("verify", &host(&directory, root(), commit))
        .unwrap_err();

    assert_eq!(refusal.step, "Build an application from the tag");
    assert!(
        refusal.reason.contains("parallax-core"),
        "{}",
        refusal.reason
    );
}

#[test]
fn an_application_that_resolves_the_tag_to_another_commit_is_not_verified() {
    let directory = directory("resolved");
    let source = Source::new(&directory);
    let resolved = source.commit("Release", &SOURCES);
    source.git(&["tag", "rust-v0.1.0"]);
    let host = host(&directory, root(), OTHER.to_owned());

    let refusal = host
        .command(
            "build",
            "cargo xtask build-release \"$GITHUB_SERVER_URL/$GITHUB_REPOSITORY\" rust-v0.1.0 \"$GITHUB_SHA\"",
            "languages/rust",
            &BTreeMap::new(),
        )
        .unwrap_err();

    for expected in [
        format!("?tag=rust-v0.1.0#{resolved}, "),
        format!("?tag=rust-v0.1.0#{OTHER}\n"),
    ] {
        assert!(refusal.reason.contains(&expected), "{}", refusal.reason);
    }
}

#[test]
fn an_application_that_takes_one_crate_from_elsewhere_is_not_verified() {
    let directory = directory("mixed");
    let source = Source::new(&directory);
    let commit = source.commit("Release", &SOURCES);
    source.git(&["tag", "rust-v0.1.0"]);
    let mut host = host(&directory, root(), commit);
    let configuration = directory.join("config.toml");
    let patch = format!(
        "[patch.\"file://{}\"]\nparallax-macros = {{ path = {:?} }}\n",
        source.0.display(),
        root().join("languages/rust/crates/parallax-macros"),
    );
    fs::write(&configuration, patch).unwrap();
    let cargo = env::var("CARGO").unwrap();
    let configured = host.programs.join("configured-cargo");
    program(
        &configured,
        &format!("#!/bin/sh\nexec {cargo:?} --config {configuration:?} \"$@\"\n"),
    );
    host.variables
        .push(("CARGO", configured.to_str().unwrap().to_owned()));

    let refusal = released("rust-v0.1.0").run("verify", &host).unwrap_err();

    assert_eq!(refusal.step, "Build an application from the tag");
    assert!(
        refusal
            .reason
            .contains("xtask: parallax-macros from a path rather than from git+"),
        "{}",
        refusal.reason
    );
}
