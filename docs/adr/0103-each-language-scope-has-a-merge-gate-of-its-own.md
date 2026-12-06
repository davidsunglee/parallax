# Each language scope has a merge gate of its own

A language scope's `<scope>-check` is its merge gate, completed by
`<scope>-check-all` ([language-testing.md](../../core/spec/language-testing.md)
§7, and *Why this shape* for the reason). Before this decision `python-check`
composed every Python class, `cost` and `cloud` included, so no command gated
one language locally: `just check` ran every scope, and `python-check` ran
classes no local run should. Which merge gate a phase completes against is the
testing map's rule ([TESTING.md](../../TESTING.md#workflow)).

Reusing the existing `<scope>-check` name for the language's merge gate keeps
the scope level shaped like the repository level: `check` and `check-all`
above, `<scope>-check` and `<scope>-check-all` below.

The checks outside the scope that its merge gate composes are listed by hand
([TESTING.md](../../TESTING.md#finding-a-command)). Which files a check reads
is not visible in the command graph, so the gate audit cannot derive the list,
and a check missing from it lets a green language gate hide a failure that only
`just check` shows.

Repository-level `check-python` and `check-rust` were rejected: the grammar puts
the scope first, and `check-python` beside `python-check` would give one idea two
names. A merge gate over the language's own recipes alone was rejected: a green
gate would then not mean a green language-only change, and every phase would
have to finish against `just check` regardless. Keeping `python-check` complete
was rejected: a gate that includes `cloud` passes on no local host, and one that
includes `cost` is the slowest command in the repository.
