# Each language scope has a merge gate of its own

A language scope's `<scope>-check` is its merge gate, and `<scope>-check-all` is
its complete aggregate where the scope declares a class the merge gate leaves
out ([language-testing.md](../../core/spec/language-testing.md) §7). Before this
decision `python-check` composed every Python class, `cost` and `cloud`
included, so no command gated one language locally: `just check` ran every
scope, and `python-check` ran classes no local run should. Which merge gate a
phase completes against is the testing map's rule
([TESTING.md](../../TESTING.md#workflow)).

A second implementation makes the gap matter. Its work arrives over many
tickets, most of them confined to its own directory, and each phase would
otherwise wait on every other scope's database lanes for a verdict those lanes
could not change. Reusing the existing `<scope>-check` name for the language's
merge gate keeps the scope level shaped like the repository level: `check` and
`check-all` above, `<scope>-check` and `<scope>-check-all` below.

- **The merge gate includes the repository checks a language-only change can
  fail.** Without them a green language gate would not mean a green
  language-only change, and the first row of the testing map's rule would be
  unsafe.
- **That list is kept by hand.** Which files a check reads is not visible in the
  command graph, so the gate audit cannot derive it.

Repository-level `check-python` and `check-rust` were rejected: the grammar puts
the scope first, and `check-python` beside `python-check` would give one idea two
names. Running a language's class aggregates and coverage by hand was rejected
because it leaves the repository checks out and depends on each author
remembering the set. Keeping `python-check` complete was rejected: a gate
that includes `cloud` passes on no local host, and one that includes `cost` is
the slowest command in the repository.
