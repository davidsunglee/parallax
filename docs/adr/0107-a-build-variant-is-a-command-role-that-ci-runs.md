# A build variant is a command role that CI runs

Some tests have to run under a build or a resolution their class command does not
use: the declared Pydantic floor, psycopg's C build, a Cargo feature that would
otherwise be unified into every test. The testing contract
([language-testing.md](../../core/spec/language-testing.md#build-variants) §7) gives
those commands a role of their own, the build variant.

Before this decision each was a focused selector, which the contract keeps out of
every aggregate because a surface selector would run part of a class twice. A
variant repeats nothing, since its build is what it grades. As selectors they were
in no gate, so nothing required CI to run them, and the comments beside the recipes
and the jobs were all that said it did. Two of the four crossed two scheduling
classes. The Rust telemetry tests that need the `log` feature compile in no other
build, so no gate knew of them at all.

A variant is composed into `check-all`, and the rule that CI covers `check-all`
then requires a job for each. [ADR 0103](0103-each-language-scope-has-a-merge-gate-of-its-own.md)
gave each language a merge gate and a complete aggregate. Variants join only the
second, so Rust, which declares no excluded class, gains `rust-check-all`.

- **Composing variants into their class aggregates** was rejected. It adds two full
  Rust builds and a host's libpq headers to every local merge gate. The cost of
  leaving them out is that a change can pass `just check` and fail a variant in CI,
  so a change that touches a variant's subject runs that variant by hand.
- **A variant parameter on the class command, with a CI matrix,** was rejected. It
  reruns a whole class under every variant, or needs a second way to select tests.
- **A `-variant-` marker in the name** was rejected. The class vocabulary is closed,
  so what follows a class in a name can only be a variant, and the graph check reads
  the role from metadata and holds the name to it.
