# Rust testing map

The [root testing guide](../../TESTING.md) owns the verification workflow and
the [root justfile](../../justfile) owns commands. [Cargo.toml](Cargo.toml)
owns the workspace's members and its test root,
[.config/nextest.toml](.config/nextest.toml) the scheduling classes, and
[rust-toolchain.toml](rust-toolchain.toml) the toolchain. This map explains
placement without duplicating those inventories.

## Placement

| Surface | Directory | Subject |
|---|---|---|
| Internal | `tests/unit/` | Internal seams, diagnostics, and tool checks |
| Compatibility | `tests/compatibility/` | Portable corpus compilation and execution |
| API | `tests/api/` | Idiomatic public behavior |
| Dialect | `tests/dialect/` | Pure dialect strategy |
| Provider | `tests/provider_contract/` | Database provider contract and shipped adapter |
| Distribution | `tests/distribution/` | Shipped crates and clean dependency resolution |

`tests/` is the workspace's one test root: a directory of test packages, each a
workspace member, and no crate's own test directory. A test package sits
directly under its surface, in a directory named for its scheduling class, as
in `tests/api/dbfree/`. Shared fixture crates sit under `tests/_support/`,
which is no surface, each in a directory named for the scheduling class whose
resource it provides. Crates under `crates/` and `xtask/` keep no `tests/`,
`benches/`, or `examples/` directory of their own.

A test compiled into the crate it tests, in a `#[cfg(test)]` module, belongs to
the unit surface. Use one where the test needs what the crate keeps private;
every other test goes in a test package and reaches the crate through its
public items. Declare the module as `#[cfg(test)] mod tests;` and write it in
a file of its own, `tests.rs` in the parent module's directory, never inline:
the coverage report leaves out every `tests.rs`, so it measures production
lines alone.

## Where a test goes

Prove a behavior at the most public seam that can observe it:

1. **A compatibility case** for portable behavior. The corpus is the
   binding-neutral oracle, and it grades Rust on the cases the binding's
   [effective claim](../../core/spec/slices.md#adopting-a-slice) selects.
2. **`tests/api`** for public Rust behavior, through the public API and the
   shipped adapter. Provider-specific behavior goes to
   `tests/provider_contract`. A case of the `api-conformance` lane is
   registered once in `tests/api/cases/`, as described
   [below](#the-cases-of-the-api-surface).
3. **The unit surface** for what neither can show: an input space too large to
   spell case by case, a failure a real database cannot provoke, and the
   grading logic of `parallax-case-runner`, `parallax-conformance` and `xtask`,
   where a bug makes a check silently stop checking.
   A call of `parallax_core` that the compiler rules out is attempted by a
   fixture of `tests/unit/dbfree/ui/`, since no test of `tests/api` names that
   crate.

### Grading ahead of the claim

The compatibility surface asks `parallax-conformance` what an external runner
would: `run` answers every case the claim selects on the harness lane, refers
one on the `api-conformance` lane to its suite, and calls every other case
`unsupported`, so passing cases never widen what `describe` advertises. The
surface also grades the slice's model rejections whose every module is an
owner in the
[formation manifest](../../core/spec/m-model-formation.md#authoritative-formation-manifest),
`m-model-formation` itself, or `m-descriptor`, the door a case's model enters
by. It grades them claimed or not, through the same model diagnosis `run` answers
with. Formation's rules are then graded before the concept
modules that own them leave `unclaimed`.

### The cases of the API surface

`tests/api/cases/` is source both API packages compile by path, and no package
of its own: a registry of the cases the surface answers for, the structs that
mirror their models, and the calls that perform them. Its harness makes one
test of each case in each form, named as in `typed::m-snapshot-read-011`, so a
runner schedules, selects and reports each alone. One registration gives a
case both of its tests: the `dbfree` package holds the structs to the case's
model, each query to its Object Query, each read a write resolves its objects
by to their keys and what a rejected insertion builds to its row, and the `db`
package performs the case's steps in order on a database of its own and grades
what they observed. A Typed query is held as its author stated it, so a
rejected one is held too, and one the model admits must also be the document
`ModelSelection::wire_query` writes. A boundary case names no row for its
actions to read and amend, so the case runner has one for each model and holds
the reads to it. The fault one states is injected over the shipped adapter,
which answers whatever the fault does not meet. A form of a case that a
difference [the binding page](spec/rust.md) records rules out is registered as
left out, with that difference. A database-free test reads what each
case claimed or registered states: one that no Typed call can state is left out
of that form, and one left out of that form alone states what its difference
names. Where the compiler is what rules a Typed call out, a fixture of
`dbfree/ui/` attempts it.

[api-conformance-partition.yaml](api-conformance-partition.yaml) is
[the partition](../../core/spec/m-api-conformance.md#the-partition) of the
claimed cases as the registry renders it, a form it does not place being
`already-covered`. When a registration or the claim changes, a test of
`tests/api/dbfree/tests/case_registry.rs` writes the new file under `target/`,
fails, and prints the copy that accepts it. Read the difference first.

### The examples of the usage guide

A page of `docs/guide/` names each of its Rust examples between
`<!-- example: <id> -->` and `<!-- /example -->`, and a test under `tests/api/`
holds the code between `// example: <id>` and `// /example`.
`cargo xtask render-guide` copies the code into the pages, and
`just rust-check-guide` fails where the two differ and where a page shows code
that is neither an example nor fenced as another language. Rendering replaces
all that stands between a page's markers, which has to be the `rust` block it
writes, or nothing in a new example. If any page holds something else there, or
a marker inside a code block, it writes no page. An example is whole statements
of one test function, in the root file of a test target. The check
refuses what it knows could keep them from running: an attribute it does not
admit on the test, and an earlier `return`. It does not see whether the test
calls a function the example declares, so the test has to, and has to assert
what the call does. An example no page shows is still a test. Set-up stays
outside the markers, so what is between them compiles in an application with
the dependencies the page names. A whole program is an example too: its test in
`tests/api/db/tests/guide.rs` runs it once for each case, as a process of its
own, and compares all that it prints.

The chapters share one shop. A page shows its declarations from a test in
`tests/api/db/tests/guide_modeling.rs`, and the tests of every other chapter use
those of `tests/api/db/tests/shop/model.rs`, the reader's `src/shop.rs`. Two more
tests of that file hold this module, line for line, to the examples the first one
marks, and the script a reader runs, `shop/tables.sql`, to the tables the model
maps to. An example names the module as `crate::shop`, so that it compiles
wherever a reader puts it. No test reads a page: which examples a page shows, and
in what form, is for `check-guide` alone.

`just rust-check-guide` also follows each link of a page that names no scheme,
to a file and to a heading of it. Such a link is a relative path that stays in
the repository, without a query or a percent escape, and a reference has to be
defined on its page. The check holds every Parallax dependency in a `toml` block
to one `git` and to the tag that releases the workspace's version, and refuses
one written in another form than `parallax = { git = "..", tag = ".." }` under
`[dependencies]` or no header.
Rendering checks none of this, so a page can be rendered while the chapter it
links to is not written yet.

### The applications of the distribution surface

`tests/distribution/dbfree/` writes new applications in the host's temporary
directory, outside the workspace, whose manifests name the crates by path. Cargo's
metadata of each gives the packages it would build for that application. The tests
hold these to what
[the binding page](spec/rust.md#8-deployable-artifact-topology) lets each
installation contain, and one test builds the guide's first program.

Each application starts from a copy of the workspace's `Cargo.lock`, and Cargo runs
with `--offline`. It needs only crates that building the workspace for the same host
has downloaded, so CI prepares nothing for it. The versions are therefore the
workspace's, not the newest an application would resolve for itself. The build
keeps its output in `target/distribution/`, so the first run compiles every
dependency and a later one only what changed.

`xtask::application` writes these applications, and `cargo xtask build-release` uses it
too: it builds the guide's first program from a release tag. Only then does it download
anything, with a `cargo fetch` before the build.

### The release workflow

`tests/unit/dbfree/tests/release_workflow.rs` runs the commands of
[release-rust.yml](../../.github/workflows/release-rust.yml) as the workflow file states
them, with a `gh` that answers from files and Git repositories on the host. Cargo reaches no
registry there, and needs only what building the workspace downloaded. It is a unit test
and not one of the distribution surface, because the workflow runs that surface. What
an action does, and the installation of tools, is taken as done.

## Scheduling classes

A test's class follows from what its package depends on
([ADR 0003](docs/adr/0003-a-test-class-follows-from-package-dependencies-and-unit-tests-may-sit-in-their-crate.md)).
A class with a resource has one fixture crate, `parallax-fixture-<class>` in
`tests/_support/<class>/`, and that crate is the only route to the resource. A
test package depends on the fixture crate of the class its directory names and
is named for its path, with hyphens for a surface directory's underscores:
`parallax-test-provider-contract-db` in `tests/provider_contract/db/`.
`dbfree` has no resource and no fixture crate, and tests compiled into a crate
are `dbfree`. A surface with tests of two classes holds two packages.

A class is one profile in [.config/nextest.toml](.config/nextest.toml). Its
filter selects packages by name: a class with a resource selects its fixture
crate and the test packages named for it, and `dbfree` selects the rest. A
filter by dependency would reach too far, since a package that depends on a
crate depending on the fixture crate is no test of the class.
`just rust-check-topology` holds a package's directory, name and fixture
dependency and each profile's filter to one another, so a new class arrives as
its fixture crate and its profile together.

### The `db` class

`parallax-fixture-db` finds or starts one Postgres server, the image pinned in
[core/compatibility/postgres-image](../../core/compatibility/postgres-image),
and shares it with every test process and worktree on the host; nothing stops
it after a run. On macOS it runs `docker` on OrbStack's `orbstack` context and
on no other engine; elsewhere it uses the default context. Each test asks it
for a database of its own, which is dropped when the value is, and takes its
endpoint from that database rather than spelling one, as
`just rust-check-database-access` holds. A program the usage guide shows spells
its own, from the connection string that database issues.

The server offers TLS under a certificate for `SERVER_NAME`, which the fixture
makes with its authority as it first starts the server, fetching the `openssl`
package from Alpine's mirror to do so. The server's container is named for its
image and its set-up, so a checkout that sets it up otherwise starts its own.

A proof that needs physical replication asks for a pair instead: a primary and
the standby that streams from it, on two more servers shared the same way and
made anew when either does not answer. Neither offers TLS. The primary's commits wait until the
standby has applied them. A test may pause the standby's replay, which would
hold up or mislead any other test on the pair, so one test on the host has it
at a time and nextest schedules no second one meanwhile. Its test binaries are
named `replication`, which is what that scheduling selects.

## Entrypoints

- `just rust-test-<surface>` runs one surface; the provider surface is
  `just rust-test-provider-contract`. `just rust-test-unit` runs the in-crate
  tests too.
- `just rust-test-dbfree` runs every test that reaches no database, leaves an
  lcov report named for the tree it measured, and then runs the documentation
  examples, as the
  [testing contract](../../core/spec/language-testing.md#7-command-roles-and-composition)
  admits. The examples add nothing to the report.
- `just rust-test-db` runs every test that reaches a database and leaves an lcov
  report named for the tree it measured.
- The two classes share one instrumented build, in `target/coverage-build/`, so the
  second to run compiles nothing, and they can run at once. A change to a manifest, to
  the lockfile, to a tool, to the list of targets or to a build setting in Cargo's
  environment variables or configuration files makes the next run rebuild the
  workspace's crates.
- Four [build variants](../../TESTING.md#build-variants) build with features their base
  commands leave as they are, each into a target directory it has to itself. The three
  that run tests turn a feature on through one of the test packages that hold tests for
  that build. `just rust-check` runs none, so a change to what one covers runs it by
  hand.
  - `just rust-test-dbfree-arbitrary-precision` runs the `dbfree` class again with
    serde_json's `arbitrary_precision` on, as Cargo builds Parallax for an application
    that enables it. A test whose oracle is serde_json without the feature carries
    `#[cfg(not(feature = "arbitrary-precision"))]`.
  - `just rust-test-dbfree-log-bridge` and `just rust-test-db-log-bridge` run the
    telemetry tests of one test package each with the `log` feature of
    `parallax-telemetry` on, those that only this build compiles among them. The second
    needs Docker.
  - `just rust-lint-feature-powerset` lints every crate alone under every combination of
    its features. A change to code under a `cfg(feature …)`, to a `[features]` table, or
    to an optional dependency runs it.
- `just rust-lint` lints the workspace as a whole, then each production crate that
  declares features alone with them off. That second step is what fails, before CI,
  when ungated code starts to use an item a feature gates. The crates are
  `rust_feature_crates` in the justfile: add one there when it gains its first feature.
- `just rust-check-coverage` grades changed lines and the production line
  floor from both reports, so run it after both classes on the same tree.
  Stage every new source, ignored or not, before any of them: diff-cover's
  line inventory counts only what git tracks, so the gate refuses an untracked
  source, and a report measured beside one is named for a tree the gate never
  grades.
- `just rust-check-public-api` compares each production crate's public API,
  every feature on, with its listing in [public-api/](public-api/), and leaves the API it read
  under `target/public-api/`. To accept a change, copy those files over the
  listings. A new production crate starts as an empty listing named for it.
- `just rust-check-dependency-floor` builds the workspace with each direct
  dependency at the lowest version its requirement admits. A failure means a
  requirement admits a version the workspace does not build with: raise the
  requirement in the workspace manifest.
- `just rust-format` applies rustfmt.
- `just rust-check` is the merge gate for a change confined to
  `languages/rust/`.

## Host tools

`rustup toolchain install`, run inside `languages/rust/`, installs the pinned
toolchain. The public API check and the dependency-floor check also need the
dated nightly the root justfile's `rust_nightly` names:

```bash
rustup toolchain install "$(just --evaluate rust_nightly)" --profile minimal
```

The Postgres adapter's TLS compiles C, so a build needs a C compiler too.

The gates also need `cargo-nextest`, `cargo-llvm-cov`, `cargo-deny` and
`cargo-public-api` on the host, and `just check` runs those gates, so every
host that runs it needs them. `just rust-lint-feature-powerset` needs `cargo-hack`.
`cargo-expand` prints what a derive generates.
Homebrew has a formula of each name and of `rustup`. The
[CI workflow](../../.github/workflows/ci.yml) pins the versions CI's verdict
rests on; a local run uses whatever the host has.

Homebrew does not link `rustup` into its prefix, so a shell that has not
sourced a profile needs it on `PATH` in each command:

```bash
export PATH="$(brew --prefix rustup)/bin:$HOME/.cargo/bin:$PATH"
```
