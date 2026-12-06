# Rust binding

Rust names the canonical slice below and lists what it has not built as
`unclaimed`. [slices.md](../../../core/spec/slices.md#adopting-a-slice) owns
the claim and how that list narrows it, and core owns portable behavior. This
page records the dependency and artifact topology Rust declares for the whole
slice, whatever it leaves unclaimed.

```language-binding
{
  "slice": "slice-snapshot-1",
  "unclaimed": [
    "m-api-conformance", "m-auto-retry", "m-case-format", "m-concurrency",
    "m-conformance-adapter", "m-core", "m-database-binding", "m-db-error",
    "m-descriptor", "m-dialect", "m-document-codec", "m-edit", "m-execution",
    "m-execution-authority", "m-execution-lifecycle", "m-inheritance",
    "m-metamodel", "m-model-evolution", "m-model-formation", "m-navigate",
    "m-object-query", "m-pk-gen", "m-planned-step", "m-predicate",
    "m-predicate-write", "m-read-delivery", "m-read-planning", "m-relationship",
    "m-schema-delta", "m-snapshot-read", "m-sql", "m-storage-layout",
    "m-temporal-read", "m-temporal-write", "m-unit-work", "m-value-object",
    "m-wire", "m-write-payload"
  ]
}
```

## Dependency and artifact contracts

The following two sections are independent specification inputs to dependency
enforcement. A change to a crate boundary, a first-party or restricted external
grant, or a deployable artifact updates them together with the Cargo manifests
that realize it.

## 7. Source-enforcement topology

An enforcement scope is a crate, named as Rust source imports it. The
[core template](../../../core/spec/language-spec-template.md) fixes the four
relations below and the form of their cells; `(none)` spells the empty grant.

The first table maps every module of the canonical claim, and `m-db-port`, the
one prerequisite outside it, to the scope that owns it. `parallax_test_api` is
the API test surface: the test packages under `tests/api/`, whose crate names
share that prefix. A scope that owns modules, all of them unclaimed, may name a
crate, test package or child module the workspace does not hold yet.

| Behavioral module | Enforcement scope |
|---|---|
| `m-api-conformance` | `parallax_test_api` |
| `m-auto-retry` | `parallax_core` |
| `m-case-format` | `parallax_conformance` |
| `m-concurrency` | `parallax_core` |
| `m-conformance-adapter` | `parallax_conformance` |
| `m-core` | `parallax_core` |
| `m-database-binding` | `parallax_core` |
| `m-db-error` | `parallax_core` |
| `m-db-port` | `parallax_core` |
| `m-descriptor` | `parallax_descriptor` |
| `m-dialect` | `parallax_core` |
| `m-document-codec` | `parallax_core` |
| `m-edit` | `parallax_core` |
| `m-execution` | `parallax_core` |
| `m-execution-authority` | `parallax_core` |
| `m-execution-lifecycle` | `parallax_core` |
| `m-inheritance` | `parallax_core` |
| `m-metamodel` | `parallax_core` |
| `m-model-evolution` | `parallax_evolution` |
| `m-model-formation` | `parallax_core` |
| `m-navigate` | `parallax_core` |
| `m-object-query` | `parallax_core` |
| `m-pk-gen` | `parallax_core` |
| `m-planned-step` | `parallax_core` |
| `m-predicate` | `parallax_core` |
| `m-predicate-write` | `parallax_core` |
| `m-read-delivery` | `parallax_core` |
| `m-read-planning` | `parallax_core` |
| `m-relationship` | `parallax_core` |
| `m-schema-delta` | `parallax_evolution` |
| `m-snapshot-read` | `parallax` |
| `m-sql` | `parallax_core` |
| `m-storage-layout` | `parallax_core` |
| `m-temporal-read` | `parallax_core` |
| `m-temporal-write` | `parallax_core` |
| `m-unit-work` | `parallax_core` |
| `m-value-object` | `parallax_core` |
| `m-wire` | `parallax_core` |
| `m-write-payload` | `parallax_core` |

The second table declares only the edges no module tag carries. A scope the
first table gives no module has no edge in
[`modules.md`](../../../core/spec/modules.md), so its row is everything it is
allowed. Every other row is the Rust supplement to its modules' edges there,
which are not restated. A scope's allowed direct first-party dependencies are
the scopes its row names and the scopes that own the targets of its modules'
edges. Every scope has a row, `(none)` where it adds nothing. The allowance is
direct only: reaching a crate through another permits nothing, since Rust
source can name only the crates its own manifest declares.
A manifest may declare fewer than it is allowed, and
[§8](#8-deployable-artifact-topology) lists what each artifact's manifest
declares.

| Enforcement scope | Allowed direct first-party dependencies |
|---|---|
| `parallax` | `parallax_macros` |
| `parallax_conformance` | `parallax`, `parallax_descriptor`, `parallax_postgres` |
| `parallax_core` | (none) |
| `parallax_descriptor` | (none) |
| `parallax_evolution` | (none) |
| `parallax_macros` | (none) |
| `parallax_postgres` | `parallax_core` |
| `parallax_test_api` | `parallax`, `parallax_postgres` |
| `xtask` | (none) |

The third table names the database driver by its import name; its Cargo package
is `tokio-postgres`. A grant names a crate, the grain at which a manifest
declares the package. It permits the dependency; a manifest declares it only
once its crate uses the driver.

| Restricted external package | Granted enforcement scopes |
|---|---|
| `tokio_postgres` | `parallax_postgres`, `parallax_conformance` |

The fourth table has no row: no scope is nested inside another. A module-path
scope such as `parallax_core::sql` is a child of its crate's scope and is
declared here. The import-policy vocabulary is one word, `ordinary`: every
`crate::` path in the child's files names the child itself or one of its
allowed dependencies, each path counted as the most specific declared scope
holding it, so a nested scope is never allowed through its parent. The check
reads source tokens and grades that spelling alone. It finds a child's files by
Rust's default module layout, `<path>.rs` or `<path>/mod.rs` under `src/`, and
not a module declared inline or through `#[path]`. A path spelled through
`self::` or `super::`, or built by a macro, can name a sibling module ungraded:
the edge is as forbidden as before, and only review holds it. A boundary that
must hold against those spellings is drawn in types, by item visibility or by a
crate of its own.

| Child enforcement scope | Parent enforcement scope | Import policy |
|---|---|---|

- **Dependency-analysis tool.** Cargo. A scope declares its dependencies in its
  own `Cargo.toml`, the [workspace manifest](../Cargo.toml) holds their shared
  paths and versions, and `Cargo.lock` commits the resolution. A crate can name
  only the crates its manifest declares, and Cargo refuses a cycle, so a
  forbidden direction, an illegal non-edge between two crates, and an import of
  a restricted package by a crate without that dependency each fail
  compilation in every command that builds the workspace. Cargo cannot tell
  whether the manifests still match these tables, or the tables `modules.md`.
  That comparison is an independent check in the workspace's `xtask` crate,
  `just rust-check-topology`, which `just rust-check-static` runs locally and
  in CI. It reads Cargo's own metadata, these four tables, §8, the
  `dependency-graph` fence of `modules.md` and the slice's claim in
  [`slices.md`](../../../core/spec/slices.md), and shares no code with the
  reference harness. A manifest declares crates, so the check compares at that
  grain and counts a child scope as the crate it is nested in: each manifest's
  first-party dependencies fall within the allowed ones of its scope and of
  that scope's children, each artifact's §8 row lists exactly its first-party
  non-development dependencies under *Depends on artifacts* and the external
  packages of its `[dependencies]` table under *External runtime
  dependencies*, and a restricted package is a dependency only of the scopes
  granted it. Fixture crates under
  `tests/_support/` belong to no scope and stay outside the first comparison.
  The check holds the test root to rules of its own: a test package depends on
  the fixture crates of the class its directory names and on no others, no
  crate depends on a fixture crate, and no package depends on a test package,
  as [TESTING.md](../TESTING.md#placement) places them.
- **Scopes sharing one artifact.** None do: each scope is one crate, or one
  surface's test packages, and Cargo's graph separates them. What a crate can
  blur is two modules inside it, and two rules over the declared scopes, which
  the topology check holds, keep them apart. A scope owns at most one claimed
  module. In a crate with a child scope, every claimed module is owned by a
  child scope. No two claimed modules then share a boundary, and none stays in
  the crate-wide scope, whose files `ordinary` does not grade.
- **Database seam scopes.** The pure dialect strategy, the abstract
  `m-db-port`, and error classification belong to `parallax_core`, which is
  granted no driver. `parallax_postgres` is the concrete adapter. The
  composition root is application or test code that depends on `parallax` and
  on `parallax_postgres`. Two scopes are granted the adapter to compose it that
  way, `parallax_conformance` to harness it and `parallax_test_api` to test the
  public API over it. No production scope is granted the adapter, and none may
  depend on `parallax_conformance`.

## 8. Deployable artifact topology

A Cargo workspace under `languages/rust/`, one crate per artifact. No crate is
published to crates.io: an application depends on each crate it uses as a Git
dependency on this repository at a release tag `rust-v<version>`, and Cargo
finds the crate there by name
([ADR 0002](../docs/adr/0002-crates-keep-the-parallax-names-and-ship-by-release-tag.md)).
Test packages under the test root are workspace members and no artifact.

| Artifact/package | Production or development-only | Included source scopes | External runtime dependencies | Depends on artifacts | Public exports/entry points |
|---|---|---|---|---|---|
| `parallax-core` (the common runtime) | production | `parallax_core` | (none) | (none) | `parallax_core`: the engine the other crates build on |
| `parallax` (snapshot lifecycle extension) | production | `parallax` | (none) | `parallax-core`, `parallax-macros` | `parallax`: the API an application calls, and the derives it re-exports |
| `parallax-macros` (derive macros) | production, compile-time only | `parallax_macros` | (none) | (none) | the derive macros, which an application reaches through `parallax` |
| `parallax-descriptor` (descriptor interchange) | production, optional | `parallax_descriptor` | (none) | `parallax-core` | `parallax_descriptor`: descriptor ingestion and export |
| `parallax-postgres` (Postgres database adapter) | production | `parallax_postgres` | (none) | `parallax-core` | `parallax_postgres`: the adapter an application constructs |
| `parallax-conformance` | development-only | `parallax_conformance` | (none) | `parallax`, `parallax-descriptor`, `parallax-postgres` | the compatibility corpus adapter |
| `xtask` | development-only | `xtask` | `proc-macro2`, `serde`, `serde_json`, `toml` | (none) | `cargo xtask`, the workspace's own automation |

- **Common runtime manifest proof.** `parallax-core`'s manifest declares no
  first-party crate and no driver, which is all §7 allows it: its row is
  empty, no edge of its modules leaves the scope, and the restricted table
  does not name it. Cargo builds a crate against only the packages its
  manifest declares, so the manifest is the proof.
- **Lifecycle extension manifest proof.** `parallax` declares `parallax-core`
  and `parallax-macros` and nothing else first-party. No sibling lifecycle
  crate exists, and §7 grants it neither an adapter nor the driver.
- **Adapter manifest proof.** `parallax-postgres` is the only production
  artifact §7 grants the driver, so it is the only production manifest that
  may declare it. The driver-free dialect strategy ships in `parallax-core`.
- **Composition root.** An application's own manifest names `parallax` and
  `parallax-postgres` side by side. No umbrella crate depends on both, and
  neither depends on the other.
- **Clean-install and runtime-load checks.** The only packages Cargo builds
  into a program are those in the dependency closure it resolves from
  manifests, so that closure is the production graph of an installation. Each
  required topology is therefore a property of one closure: `parallax-core`
  alone; with `parallax`; and with `parallax` and `parallax-postgres`. A
  proc-macro crate in a closure, as `parallax-macros` is in the second and
  third, runs in the compiler and is linked into no program. The checks that
  resolve each closure from the packaged crates and prove absent from it
  everything the
  [required artifact topology](../../../core/spec/modules.md#required-production-artifact-topology)
  keeps out of that installation belong to the `distribution` test surface.

## Development configuration

[TESTING.md](../TESTING.md) routes verification. The workspace and crate
manifests, [`rust-toolchain.toml`](../rust-toolchain.toml),
[`clippy.toml`](../clippy.toml), [`deny.toml`](../deny.toml), and the root
justfile own tool versions, dependencies, settings, and commands.
