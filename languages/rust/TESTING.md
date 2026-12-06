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
public items.

## Entrypoints

- `just rust-test-<surface>` runs one surface; the provider surface is
  `just rust-test-provider-contract`. A selector with no package to run yet
  says so and passes; `just rust-test-unit` always has the in-crate tests.
- `just rust-test-dbfree` runs every test that reaches no database and leaves
  an lcov report named for the tree it measured.
- `just rust-check-coverage` grades changed lines from that report, so run it
  after `just rust-test-dbfree` on the same tree. Stage every new source,
  ignored or not, before either: diff-cover's line inventory counts only what
  git tracks, so the gate refuses an untracked source, and a report measured
  beside one is named for a tree the gate never grades.
- `just rust-format` applies rustfmt.
- `just rust-check` is the merge gate for a change confined to
  `languages/rust/`.

## Toolchain

`rustup toolchain install`, run inside `languages/rust/`, installs the pinned
toolchain. The gates also need `cargo-nextest`, `cargo-llvm-cov` and
`cargo-deny` on the host; Homebrew has a formula of each name, and the CI
workflow pins the versions CI's verdict rests on.
