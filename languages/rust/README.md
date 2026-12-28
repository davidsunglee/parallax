# Parallax for Rust

Parallax for asynchronous Rust services on tokio and PostgreSQL. You declare your domain
as plain structs, and Parallax reads and writes them.

- [Getting started](docs/guide/01-getting-started.md) goes from an empty database to a
  first read, and shows how to depend on the crates. They are not on crates.io, so
  `cargo add parallax` installs an unrelated framework.
- [The guide](docs/guide/README.md) goes on from there to modeling, reading, writing and
  running a service.
- [The binding](spec/rust.md) is the contract of the API.
- [Release notes](docs/releases.md) say what each release changes for an application.
- [The testing map](TESTING.md) and [the release procedure](docs/releasing.md) are for
  contributors.
