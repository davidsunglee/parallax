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

### What a suite owes

A suite owes the runs no other proof supplies. Which those are follows from the
case documents and their models alone, never from a binding's judgment.

On the `api-conformance` lane only the suite can run a case:

- A case that states an Object Query, a write input or an edit MUST be
  `exercised` in every form it is not `unreachable` in, because no run in one
  form shows what the other form writes and receives.
- Any other case, such as a `boundary` case, states nothing the forms differ in.
  It MUST be `exercised` in one form, unless it is `unreachable` in both.

On the `harness` lane the adapter grades the Wire form of every claimed case. The
suite's `exercised` Typed cases, on either lane, MUST between them carry every
[representation feature](#representation-features) of the claimed harness-lane
cases. A feature that only cases `unreachable` in Typed carry is not owed.

A suite MAY exercise more than it owes. The rule does not see differences in
data alone, such as an included relationship that is empty.

### Representation features

A **representation feature** is one thing a developer writes or receives in a
form. A case carries the features of every input it states: its top-level query,
each query, write and action of a scenario, each step of a write sequence, and
an edit's source and assignments. A case that states only SQL sessions, a
boundary, an evolution, or a refused model or binding carries none, and neither
do conflict attempts, whose rows name no verb and no Entity. Transaction options,
actors and faults are beneath the forms and add none.

An input the case expects to be refused carries the refusal alone, by the kind of
input and the rule. An edit refused inside a scenario is a refused write.

| Key | Carried by |
|---|---|
| `predicate.<constant or connective>` | each `true`, `false`, `and`, `or`, `not` and `group` |
| `predicate.<operator>.<operand>` | each scalar operation, by the type it reads; a case-insensitive match adds `.caseInsensitive` |
| `predicate.<operator>.<operand>.<bare or where>` | each quantifier or presence test, by what it ranges over and whether it states a `where` |
| `predicate.element` | an operation on the element a scalar-collection quantifier binds |
| `predicate.through.<operand>` | each single object a path passes through |
| `predicate.narrow.<position or path>` | each predicate narrowing |
| `query.target.<role>` | the target's inheritance role, or `standalone` |
| `query.temporal.<temporality>.<dimension>.<selection>` | each selection: `asOf.latest`, `asOf.instant`, `asOfRange` or `history` |
| `query.order.direction.<direction>`, `query.order.nulls.<placement>`, `query.order.multiple-keys` | the Sort Keys; `nulls` where authored |
| `query.narrowTo`, `query.limit` | the clause |
| `query.include.<operand>` | each segment, by the relationship it follows |
| `query.include.nested`, `query.include.appliesTo`, `query.include.narrowTo` | a path of several segments, a source guard, a narrowed segment |
| `query.delivery.<delivery>` | `page`, `stream`, or else `list` |
| `value.<operand>`, `value.nullable`, `value.nullable-value-object` | each member of each Entity the query or its includes can publish |
| `value.version`, `value.temporality.<temporality>`, `value.layout.<strategy>` | the same Entities' version, temporality, and inheritance strategy or `standalone` |
| `value.access.<operand>` | each relationship an `access` step follows |
| `write.<verb>`, `write.<verb>.<operand>` | each keyed write, and each member it states |
| `write.target.<verb>`, `write.target.<verb>.<operand>` | the same of a target write |
| `write.where.<verb>`, `write.where.<verb>.<operand>` | the same of a predicate-selected write, which also carries its predicate's features |
| `write.<verb>.null`, `write.<verb>.null-value-object` | a stated null; `write.target.<verb>` and `write.where.<verb>` likewise |
| `write.key.<strategy>.<stated or omitted>` | an insert's primary key, by its generation strategy |
| `write.target.<revision>`, `write.target.key.<operand>` | a target write's `ifVersion` or `ifTxStart`, and the key it names |
| `write.source.<read or insertion>` | the source a submission's `on` names |
| `write.window.<open or bounded>` | `validFrom` alone, or with `until` |
| `write.temporality.<temporality>`, `write.entity.<role>` | the Entity a keyed or target write names |
| `edit.source.<source>` | `constructed`, `read`, or the action whose result is edited |
| `edit.of.<entity or value-object>` | the edited position |
| `edit.<operand>`, `edit.null`, `edit.null-value-object`, `edit.change-free` | each assigned member, or no assignment |
| `<value, write or edit>.member.<operand>` | each member inside a published or stated Value Object, nested ones included; its null and nullable keys follow the outer ones |
| `refused.<query or write>.<rule>` | each refused input |

An `<operand>` is a scalar's neutral type without precision and scale,
`value-object`, `to-one-relationship` or `to-many-relationship`. A scalar
collection and a `many` Value Object add `[]`. Members, operators, verbs and rules
keep the spelling of the schema or case that states them.

A stated member is one the caller gives a value. A primary key that addresses an
existing object, and a flush-time observation, are not. Framework temporal
endpoints are published as the Entity's temporality. A narrowed query or include
publishes only the Entities the narrowing leaves.

Every reference a feature is read through MUST resolve against the case's model.
One that does not is a failure, never a missing feature.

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
  case and no other appears once, in both forms, with a known placement, every
  reason is a recorded difference, and the `exercised` pairs are what
  [the suite owes](#what-a-suite-owes).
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
