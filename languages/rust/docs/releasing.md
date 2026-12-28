# Releasing the Rust crates

A release is a tag `rust-v<version>` and a GitHub release that shows its notes. An
application depends on the tag, so there is nothing to publish to a registry. The
[binding](../spec/rust.md#8-deployable-artifact-topology) says why.

## Versions

All crates share the version in the [workspace manifest](../Cargo.toml).

- Before 1.0, a change that can break an application takes a new minor version. That
  includes a new variant of an enum the binding calls closed, and a higher `rust-version`.
- Every other change takes a new patch version.

## Prepare

In one pull request:

1. Set `version` in the workspace manifest, and run `cargo check` for the lockfile.
2. Put the new tag in every manifest the [guide](guide/README.md) shows.
   `just rust-check-guide` fails until they match the version.
3. In the [release notes](releases.md), rename `## Unreleased` to the version, as in
   `## 0.2.0`. Write for an application's developer: what changes, and what to do about it.
   Links have to be whole URLs, because GitHub shows the section on a page of its own. Point
   them at the new tag. HTML is refused. Keep each paragraph and each list item on one line,
   because GitHub shows every line break of a release's notes.

Merge it, and wait until CI has passed on `main`.

## Release

Dispatch the [workflow](../../../.github/workflows/release-rust.yml) on `main`:

```bash
gh workflow run release-rust.yml --ref main
```

It releases the commit that `main` is at when you dispatch it, and only if CI passed for the
push of that commit. A later push changes nothing. After the release, the workflow builds the
guide's first application from the new tag. The application uses the third-party versions of the
workspace's lockfile, so a failure is about the tag and not about what another crate released
that day.

## When it fails

**`check` failed.** Nothing was released. If CI is still running, wait and dispatch again. If
something has to change, merge the fix and dispatch again.

**`publish` failed.** Look for the release on GitHub.

If it is not there, nothing was released. Run all jobs again, with `gh run rerun <run-id>`.
The failed jobs alone are not enough: `publish` refuses to work with the checks of an
earlier attempt.

If it is there, `verify` never ran, so do its work by hand. Take the commit from the run and
not from the tag, because the tag is what you check:

```bash
commit=$(gh run view <run-id> --json headSha --jq .headSha)
git fetch origin "$commit"
git switch --detach "$commit"
git ls-remote https://github.com/davidsunglee/parallax refs/tags/rust-v<version> | grep "^$commit"
cd languages/rust
cargo xtask build-release https://github.com/davidsunglee/parallax rust-v<version> "$commit"
```

The line with `git ls-remote` has to print the tag, and the last one has to succeed. After a
failure of the network, repeat these commands: this run has no failed `verify` to run again.
If the tag is wrong, see below.

**`verify` failed.** Read what failed. After a failure of the network or the runner, run the
failed jobs again, with `gh run rerun <run-id> --failed`. That repeats `verify` alone. All jobs
together would be refused, because the tag exists.

**The tag is wrong.** It is at another commit, or the application does not build from it. The
tag is published, and applications may already use it. Say so in the notes of the GitHub
release, fix the cause, and release a new patch version.

Never move or delete a published tag to make a run pass. An application that has the tag in
its lockfile would then build something else than one that adds it now, or nothing at all.
