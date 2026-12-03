# Implementing Parallax

Use this guide to find the contract owners for a change. It is not a second
specification or a required reading sequence for every task.

## A shared specification, tested against real databases

Behind the ORM is a language-neutral behavioral specification and an executable
compatibility corpus. They make the difficult parts — temporal corrections,
transaction boundaries, SQL generation, and object materialization — explicit and
testable. Parallax is informed by the bitemporal ORM
[Reladomo](https://github.com/goldmansachs/reladomo); adopted semantics are
expressed independently of Java or any other host language.

The Python implementation proves the
[`slice-snapshot-1`](core/spec/slices.md#snapshot-conformance-slice) capability
set against PostgreSQL. Shared cases check emitted SQL, returned graphs, final
table state, errors, and concurrency observations. A separate API suite drives
the idiomatic Python interface and supplies the README's and the guide's
executable examples. The reference harness validates the corpus against real
databases; it is not the ORM implementation. Inspect the Python capability set
with:

```bash
just core-show-slice slice-snapshot-1
```

This foundation lets other language implementations offer their own idiomatic
APIs while sharing behavioral contracts. It does not imply that every language
or database described by the core has a shipped ORM adapter.

- The [core overview](core/spec/00-overview.md),
  [module catalog](core/spec/modules.md), and
  [slice catalog](core/spec/slices.md) describe the behavior and capability
  boundaries.
- [Schemas](core/schemas/) and [compatibility cases](core/compatibility/) hold
  serialized forms and concrete expected observations.

## Changing an existing implementation

1. Identify the affected public surface or internal module. Read its binding
   page and owning core contract only as needed.
2. For a portable behavior change, update the owning core rule and relevant
   schemas and conformance expectations. Keep independent expected results;
   never derive an oracle from the implementation being graded.
3. For a language-specific public change, update the relevant binding contract
   only where types and executable examples do not express the decision.
4. For an internal change, update code and appropriate tests. No specification
   or ADR is required unless an actual contract or enforced boundary changes.
5. Verify using [TESTING.md](TESTING.md).

Keep the core graph and language source/artifact topology enforcement intact.
Dependency changes follow [modules.md](core/spec/modules.md) and the target's
declared topology; changes to the enforcement mechanism require design review.

## Adding a language target

Select a lifecycle-complete claim from [slices.md](core/spec/slices.md).
Start a binding entrypoint at `languages/<target>/spec/<target>.md` using
[the template](core/spec/language-spec-template.md). Reference the canonical
claim instead of copying its envelope. Record unresolved public decisions before
implementing the affected surface; unrelated decisions need not block progress.

Read the [core overview](core/spec/00-overview.md), the
[module graph](core/spec/modules.md), and the
[conformance-adapter contract](core/spec/m-conformance-adapter.md). Implement
prerequisites in graph order, using the selected lifecycle.

Study the Python implementation before designing a target's internals. Several
rounds of runtime and memory optimization shaped its canonical data structures,
its processing paths, its batching algorithms, and its lightweight in-memory
representations. Understand each decision and the measurement or constraint
behind it, and give it strong weight. Then improve on it wherever the target
can: propose and build a more direct design where one exists, such as a single
pass in place of a chain of intermediate representations, or a layout the
target's type system makes smaller, and keep whatever the Python decision was
protecting. Express the result in the target's own idioms.

The core specification, schemas, and compatibility corpus remain the authority
for behavior, and the public API is each target's own decision, recorded in its
binding. Where the Python implementation and a core contract disagree, resolve
the disagreement explicitly.

The reference harness supplies no implementation design: it exists to validate
the corpus, and its internals are no guide to building an ORM.

A useful first vertical slice parses a corpus descriptor and query, compiles
SQL, executes it through the shipped adapter, and compares the observations.
Then expand by intersecting the canonical slice's tags and capability tags.
Filename prefixes are navigation aids, not capability selection.

Maintain the template's required source and deployable topology declarations
and enforce them against the implementation. Package manifests, tool
configuration, and the command graph own their executable settings.

## Proof and user documentation

The compatibility adapter proves the portable claim. The
[API Conformance Suite](core/spec/m-api-conformance.md) proves that developers
can reach that behavior through the public API; its coverage partition and
query drift checks remain required.

Build the usage guide from a curated set of executed examples. A guide
teaches common operations; it need not publish every case or repeat the core
specification. Keep the full conformance suite regardless of guide selection.

The [language testing contract](core/spec/language-testing.md) owns test
organization and command composition. Each target's `TESTING.md` explains its
test placement and fixtures. Resolve the actual verification graph through
`just show-gates <command>`.

## Decisions and records

A consequential new contract may need an ADR explaining its rationale and
alternatives. Ordinary refactors do not. Once a decision is incorporated into
its contract owner, the ADR is historical evidence rather than another document
to keep synchronized. Research and task records have the same non-normative role.
