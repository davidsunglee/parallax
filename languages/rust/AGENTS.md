# Rust Target Instructions

- `spec/rust.md` is the binding entrypoint. Read the linked binding page and core module relevant to the change; a private refactor needs no binding edit unless it changes an enforced source boundary.
- Preserve the spec's §7 and §8 declarations and the independent reading `cargo xtask check-topology` makes of them, of Cargo's metadata and of core's module graph. Changes to that enforcement mechanism require explicit design review.
- The Cargo manifests, `rust-toolchain.toml`, `clippy.toml`, `deny.toml` and `.config/nextest.toml` own versions, dependencies, lint policy and scheduling classes. Do not repeat those settings in prose.
- Before writing or reviewing Rust code, read `CODING_STANDARDS.md`: the judgment rules no lint enforces, trait naming, and the two Rust API Guidelines exceptions.
- Before adding, moving or retiring a test, or running a Rust command on a new host, read `TESTING.md`: where a test goes, how its class follows from its package, and host tool setup. Root `justfile` recipes and `just show-gates <recipe>` describe verification ownership.
- ADRs record consequential Rust-specific decisions and alternatives; ordinary internal refactors need no ADR. `GLOSSARY.md` is a terminology index, not another binding specification.
