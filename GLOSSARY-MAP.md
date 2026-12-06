# Glossary Map

## Contexts

- [Parallax Core](./GLOSSARY.md) - language-neutral ORM contract, runtime semantics, and shared vocabulary.
- [Parallax Python](./languages/python/GLOSSARY.md) - Python-specific class-first authoring, snapshot-lifecycle API surface, and idioms.
- [Parallax Rust](./languages/rust/GLOSSARY.md) - Rust-specific derive authoring, asynchronous snapshot-lifecycle API surface, and the words where Rust and core could be confused.

## Relationships

- **Parallax Python -> Parallax Core**: The Python implementation realizes the
  core contract through a class-backed Typed interface and a class-independent
  Wire interface over one Domain Model and transaction. The optional Descriptor
  Frontend translates canonical descriptor input and output at the context seam
  without making interchange a runtime-model responsibility.
- **Parallax Rust -> Parallax Core**: The Rust binding realizes the core
  contract through derived structs with a Typed interface and a Wire interface
  under the same verbs, over one Domain Model. Its declarations use the
  descriptor's words in Rust's grammar, and it renames a core term only where
  Rust already owns the word, as `TemporalPin` for Pin.
- **Parallax Rust <-> Parallax Python**: Peer bindings that serve the same
  tables at once. The shared descriptor is the contract between them, and Rust
  keeps Python's public names where it has no reason to differ.
