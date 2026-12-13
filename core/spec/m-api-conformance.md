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
   database-port decorator MAY inject that fault on the chosen attempt.
   It MUST delegate every other call to the shipped adapter.
3. Mechanically asserts that exercised and explicitly skipped ids partition
   exactly the cases selected by the adapter's module, dialect, shape and tag
   claims, including the `api-conformance` lane. Fail the build on a gap,
   overlap, stale id or skip without a non-empty reason.
4. Asserts every exercised case's developer-visible oracles under the corpus
   comparison rules, including rows, graphs, table state, each conflict
   attempt's `affectedRows`, Database Calls and snapshot view preservation. Check `sameObjectAs` by reference identity
   and `expectError` against the error the verb actually raised.
5. For queries, asserts canonical equality of the idiomatic API's query and
   the corpus Object Query. A mismatch MUST fail the build even if rows agree.

The suite MUST NOT assert emitted SQL text. The adapter grade owns that
comparison, including for run-only cases.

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

Each language chooses its test framework, guards and guide renderer.
