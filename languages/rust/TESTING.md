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
directly under its surface, at `tests/<surface>/<package>/`; the workspace
manifest admits members at exactly that depth. Shared fixture crates sit under
`tests/_support/`, which is no surface. Crates under `crates/` and `xtask/`
keep no `tests/`, `benches/`, or `examples/` directory of their own.

A test compiled into the crate it tests, in a `#[cfg(test)]` module, belongs to
the unit surface. Use one where the test needs what the crate keeps private;
every other test goes in a test package and reaches the crate through its
public items.

`workspace.metadata.parallax.test-root` in the workspace manifest names the
test root once. `cargo xtask test-surface` and the repository's gate audit both
read it there.

## Entrypoints

- `just rust-test-<surface>` runs one surface; the provider surface is
  `just rust-test-provider-contract`. A surface holding no test package yet
  says so and passes, and `just rust-test-unit` always has the in-crate tests
  to run.
- `just rust-test-dbfree` runs every test that reaches no database, in one
  nextest invocation, and is the only scheduling class so far.
- `just rust-check` is the merge gate for a change confined to
  `languages/rust/`.

## Toolchain

`rustup toolchain install`, run inside `languages/rust/`, installs the pinned
toolchain. The test commands also need `cargo-nextest` on the host.
