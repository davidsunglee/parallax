# The crates keep the `parallax` names and ship by release tag

The Rust crates are named `parallax` and `parallax-*`, none is published to
crates.io, and an application depends on them as Git dependencies on this
repository at a release tag. The [Rust binding](../../spec/rust.md) §8 states
the artifacts and the tag form; the [workspace manifest](../../Cargo.toml)
refuses publication for every member.

On crates.io, `parallax` and a large `parallax-*` family belong to an unrelated
framework. Keeping the names anyway gives the shortest call sites,
`use parallax::prelude::*;`, the `parallax` naming the Python distributions
share
([Python ADR 0006](../../../python/docs/adr/0006-distributions-share-the-parallax-namespace.md)),
and no crate whose package name differs from its import name. Refusing
publication also means a stray `cargo publish` of a sibling name that happens
to be free cannot succeed.

Four consequences are accepted:

- A tag is an exact pin. An application gets no version ranges.
- A crate that depends on Parallax cannot itself be published to crates.io.
- `cargo add parallax` installs the unrelated framework, so the usage guide has
  to say how to depend.
- An application that also uses the unrelated `parallax` renames that one in
  its manifest, because the derives emit `::parallax::` paths.

A `parallax-orm*` prefix was rejected because every call site and manifest
would carry the longer name to avoid a registry the crates do not use. A
package named `parallax-orm` whose library is renamed to `parallax` was
rejected because each crate would then have two names.

A static registry whose index points at `.crate` files attached to releases
would restore version ranges and change one manifest line per crate. It is left
to the packaging work, as is any rename.
