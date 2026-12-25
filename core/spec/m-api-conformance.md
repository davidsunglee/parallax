# m-api-conformance — API Conformance Suite Contract

## Two proof paths

The [adapter](m-conformance-adapter.md) reports wire observations. The
**API Conformance Suite** exercises the language binding against the same
oracles. Its results never change the official adapter grade.

## Required properties

An implementation claiming `m-api-conformance` MUST ship a suite that:

1. Exercises only the idiomatic public API (finders, predicate builders,
   transaction blocks and writes), without internal compilers, runtime seams
   or the adapter CLI.
2. Uses the shipped database adapter against a real database of a claimed
   dialect. Do not bypass the developer surface through grader provisioning.
   For an `api-conformance` boundary case declaring `given.fault`, a thin
   database-port decorator MAY inject that fault
   [where the case format places it](m-case-format.md#boundary-cases-m-auto-retry).
   It MUST delegate every other call to the shipped adapter.
3. Mechanically accounts for every claimed case in every form, on both
   [lanes](m-case-format.md#case-lanes), as
   [The partition](#the-partition) requires.
4. Asserts every exercised case's developer-visible oracles under the corpus
   comparison rules, including rows, graphs, table state, each conflict
   attempt's `affectedRows`, Database Calls and snapshot view preservation. Check `sameObjectAs` by reference identity
   and `expectError` against the error the verb actually raised.
5. For queries, asserts canonical equality of the idiomatic API's query and
   the corpus Object Query. A mismatch MUST fail the build even if rows agree.

The suite MUST NOT assert emitted SQL text. The adapter grade owns that
comparison, including for run-only cases.

## The partition

A developer works in one of two **forms**, Typed and Wire. The suite's
**partition** gives each pair of a claimed case and a form exactly one
placement:

| Placement | Meaning |
|---|---|
| `exercised` | The suite runs the case in this form through the public API and grades it. A run by the binding's own walker or runner counts like a hand-written test. |
| `already-covered` | A proof supplied elsewhere, by the adapter grade or by the case's run in the other form, already shows what this run would. |
| `unreachable` | The public API has no call in this form for a step the case performs. The placement names the recorded difference that explains why. |

The claimed cases are those of the binding's
[effective claim](slices.md#adopting-a-slice). A tag the adapter excludes only
because its run connections lack a transport removes no case from the
partition. A module the binding has not built is unclaimed, so none of its
cases has a placement, and neither `already-covered` nor `unreachable` may
stand for missing work.

**The whole case is the unit of proof.** An `exercised` pair MUST perform every
step in the authored order through that form's public API and grade everything
[Required properties](#required-properties) has the suite assert of the case,
less only a witness role the binding records as inapplicable
([`m-edit`](m-edit.md#language-neutral-witness-roles)). One step with no public
call makes the whole case `unreachable` in that form. A partial run earns no
credit, even where a later step could run independently.

### The partition file

A binding that claims this module MUST commit its partition as
`languages/<language>/api-conformance-partition.yaml`, an instance of the
[partition schema](../schemas/api-conformance-partition.schema.json). A binding
that leaves the module unclaimed commits none.

```yaml
m-auto-retry-006: {typed: exercised, wire: already-covered}
m-unit-work-035: {typed: {unreachable: joins-pass-the-context}, wire: {unreachable: joins-pass-the-context}}
```

The reason an `unreachable` placement carries is an ID in the `differences` of
the binding's [manifest](language-spec-template.md).

Two checks divide the proof, and each MUST fail the build:

- The repository's partition validator checks the declarations: every claimed
  case and no other appears once, in both forms, with a known placement, and
  every reason is a recorded difference.
- The binding's suite and its grader prove what a declaration cannot show: that
  each `exercised` pair ran whole and was graded, and that the file is the one
  the suite's own registrations produce.

## Optional properties

The suite SHOULD check language-specific value shapes, such as managed
scalar carriers and the absence of physical column names in published objects.

## Usage Guide

A language implementation MUST ship a rendered **Usage Guide** teaching
idiomatic usage through selected executable examples. Every shown example
MUST run in the suite. A blocking check MUST fail if a shown example differs
from what executes. Selection MUST NOT affect execution or coverage.
Explanatory prose is non-normative and should focus on usage.

## Mechanism is language-local

Each language chooses its test framework, guards and guide renderer. The
partition's placements and file format are shared.
