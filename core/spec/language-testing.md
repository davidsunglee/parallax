# Language Testing Contract

This document states how an implementation's tests are classified (§3–§5) and this
repository's contract for its verification commands and CI (§1, §2, §6–§9). It fixes
no test framework and no runner mechanism. A target maintained outside this
repository owes §3–§5's outcomes under its own command spelling.

Executable configuration owns quality thresholds, exclusions and CI matrices. An implementation's
testing map explains test placement, fixtures, and how to select checks. It links
to the command graph and CI workflow rather than maintaining their inventories.

## 1. Command grammar

Every public verification command MUST read:

```text
<scope>-<operation>[-<qualifier>]
```

- **scope** — omitted for a repository-wide command; otherwise `core`, `harness`,
  `infra`, or a language name.
- **operation** — exactly one entry from the closed vocabulary in [§2](#2-operation-vocabulary).
- **qualifier** — a scheduling class ([§5](#5-scheduling-classification)), a
  semantic surface ([§3](#3-primary-semantic-surfaces)), or the subject the
  operation acts on. A [build variant](#build-variants) adds its name after
  its base command's.

Language scopes ship implementations. Tooling scopes (`core`, `harness`,
`infra`) validate shared artifacts or maintain tooling. Unscoped commands
compose both. Rules apply to all scopes unless qualified.

Public commands are root `justfile` recipes. Renames MUST NOT retain aliases.

## 2. Operation vocabulary

The vocabulary is closed. A command whose operation is not listed here has no
defined meaning and MUST NOT be introduced.

| Operation | Means |
|---|---|
| `check` | Non-mutating blocking validation, or an aggregate of blocking validation |
| `test` | Test-runner execution only |
| `coverage` | Coverage-policy evaluation over test output |
| `lint` | Lint rules only |
| `typecheck` | Static type analysis only |
| `format-check` | Non-mutating formatting validation |
| `format` | Formatting applied in place |
| `build` | Artifact production |
| `audit` | Dependency or artifact risk checks |
| `report` | Non-blocking diagnostic output |
| `show` | Resolved configuration or graph display |

Only `format` may rewrite tracked sources. `build` and `test` also
produce untracked artifacts and coverage data.

`format`, `report` and `show` are **non-blocking**. They MAY compare
measurements against limits but MUST NOT decide success from what they
find. They MAY fail if unable to produce their output, which can also fail
a dependent aggregate. All other operations are **blocking** gates that
fail on defects in their subject. Only these contribute verdicts.

## 3. Primary semantic surfaces

A semantic surface is *what a test proves*. Its primary classification comes from
its directory, not from an annotation that restates the directory. Every language
scope MUST provide these six surfaces under its test root:

| Surface | Directory | Focused command |
|---|---|---|
| Internal behavior | `unit/` | `<language>-test-unit` |
| Portable specification behavior | `compatibility/` | `<language>-test-compatibility` |
| Idiomatic public API | `api/` | `<language>-test-api` |
| Core `m-dialect` contract | `dialect/` | `<language>-test-dialect` |
| Provider integration contract | `provider_contract/` | `<language>-test-provider-contract` |
| Shipped and installed output | `distribution/` | `<language>-test-distribution` |

A language whose privacy rules let only code compiled into a unit reach that
unit's private items MAY compile unit tests into the unit they test. Such a test
belongs to the `unit` surface, and `<language>-test-unit` selects it together
with `unit/`. Every other test lives under its surface's directory.

An additional surface is permitted only for a distinct contract. Update its
test placement, command selection, and enforcement; update CI only when execution
ownership changes. A language binding needs no edit for a test-layout change.

Tooling scopes have no semantic surfaces or `test-<surface>` commands.
Focused commands (language surface commands and partial tooling suite
selectors) are for iteration and MUST NOT be dependencies of any aggregate.

## 4. Test-root structure

A language scope's test root is closed: every entry under it is a semantic
surface directory, `_support/`, or a file the test runner requires at the root.
Anything else MUST fail enforcement.

- Cross-surface helpers, models, and support code MUST live under `_support/`.
- Support code used by exactly one surface MUST stay inside that surface's
  directory.
- `_support/` is not a semantic surface and gets no `test-*` command.

Tooling roots MAY be flat or group a subject into a directory selected
exactly by one focused test command. Record directories in the testing map.

Test modules MUST NOT import sibling test modules. Put shared symbols in
importable support modules.

## 5. Scheduling classification

Scheduling classes govern execution requirements independently of semantic
surface. Every scope running tests MUST partition all collected tests
into exactly one class each. Scopes without tests declare no class.

- Classify mixed files per item or split them into uniform files.
- Collection or a blocking check MUST reject missing or multiple classes.
  Derivation from required resources (at collection or build time) suffices.
  Check authored classifications against actual requirements.
- Keep aggregate selections disjoint and complete. Each logical gate MUST
  have exactly one execution owner within the complete aggregate.
- Each class execution owner MUST declare its class as structured
  data in the [runtime carrier](#6-runtime-classification). Focused
  selectors MUST NOT declare one.
- A [test variant](#build-variants) declares the class of its base command
  and does not own it. Tests that only its build compiles are outside
  the class owner's collection, and the variant owns them.
- A blocking check MUST confine each class's defining resource to the
  scope's designated entry points.

### The classes

The scheduling classes are `dbfree`, `db`, `cloud`, and `cost`. The vocabulary
is closed the way [§2](#2-operation-vocabulary)'s is: a class named anywhere else
has no defined meaning and MUST NOT be declared.

| Class | A test belongs to it when |
|---|---|
| `db` | Running it requires a live database the run provisions locally |
| `cloud` | Running it requires resources a provider hosts, reached with credentials a local run does not hold |
| `cost` | Running it requires a measurement process no other test shares, or its verdict depends on committed cost evidence |
| `dbfree` | Running it requires none of these |

Declare exactly the populated classes. Reject tests requiring resources
of two classes. Extending the vocabulary requires changing this contract
and the graph check.

`cost` confines whole-process memory measurements to a dedicated process
and uses a separate entry point for committed cost captures and their derivatives, including
limits used for verdicts. `cloud` credentials must stay out of local runs.
Both `cloud` and `db` may open the same kind of connection through their
own entry points. Only `db` provisions locally and only `cloud` reaches
the hosted environment.

For each resource-bearing class one of the scope's class aggregates MUST
run its blocking check: `<scope>-check-database-access` (`db`),
`<scope>-check-cloud-access` (`cloud`) or `<scope>-check-instrument-access`
(`cost`). `dbfree` needs none.

## 6. Runtime classification

Runtime class is relative execution duration: `fast`, `medium`, or `slow`. It is
guidance rather than a timing budget, and it is orthogonal to both surface and
scheduling class — a class that needs no database is not necessarily fast.

- Every public execution command MUST declare exactly one runtime class.
- A command's effective runtime class is the slowest one in its transitive
  dependency closure. Any command that declares a class MUST NOT declare one
  faster than its effective class.
- Graph inspection ([§8](#8-graph-inspection)) MUST report the effective class,
  and MUST signal a declaration that understates it.
- The declaration MUST be structured data on the command itself, readable by
  machine from the orchestrator's own output rather than from a separate table.
  Its carrier MUST NOT be one the orchestrator also uses to organize the command
  listing it presents to a reader. Use the same carrier for scheduling classes.

Measured durations are supporting evidence, never an acceptance threshold.

## 7. Command roles and composition

Every public command is exactly one of two roles:

| Role | Rule |
|---|---|
| Execution | Has a command body that performs one operation — the one its name declares — over one subject. Several invocations are that one operation when each is a step of it, and are not when any performs work another entry in [§2](#2-operation-vocabulary) names. What an invocation does decides that, not what the tool it runs is called. It MAY depend on the commands producing its required inputs. |
| Aggregate | Has at least one dependency and no command body. |

No command may compose others while also carrying an unrelated body. A command
with neither a body nor a dependency is not a third role: it is an aggregate
that composes nothing, and MUST fail enforcement.

For each scheduling class `<class>` a scope declares:

- `<scope>-test-<class>` is the execution command owning exactly one test-runner
  invocation for that class; and
- `<scope>-check-<class>` is a dependency-only aggregate over that test command
  plus the quality execution commands assigned to the class.

Only `<scope>-test-dbfree` may add a documentation test invocation.
A language MAY add exactly one if its toolchain requires a separate
command and the runner cannot reach those examples.

A language MUST expose `<scope>-check` as its merge gate for changes confined to its
directory. Aggregate the same local classes as `check`, their coverage
commands and all other blocking checks reading the language's files,
excluding the classes and the build variants `check` omits. If the scope declares any excluded
class or any build variant, it MUST expose the aggregate `<scope>-check-all` composing
`<scope>-check`, those class aggregates and `<scope>-check-variants`. Repository aggregates reach language classes
through class aggregates, never through either language gate.
Other scopes MAY expose `<scope>-check`.

A `coverage` command reading more than one class's test output belongs to no
class. It composes none of their test commands, and `<scope>-check` and `check`
compose it after the aggregates it reads.

A scope that declares no scheduling class exposes `<scope>-check` as a
dependency-only aggregate over its execution commands directly.

The repository-wide commands follow the same shape one level up. `check-<class>`
is a dependency-only aggregate over each scope's aggregate for that class, the
complete check aggregate of each scope that declares no class, and the
repository-wide execution commands assigned to the class.

`check-all` is the complete aggregate over every class aggregate and
`check-variants`, plus repository-wide blocking commands outside any single
class. The merge gate `check` composes the same commands except `cost`,
`cloud` and the build variants. Only this contract may exclude anything
from it. CI covers all three under
[its own rules](#9-continuous-integration-contract).

Never describe a gate omitting classes or variants as complete. Explain the distinction
once in the repository testing map. Other documents may link there.

Composition rules cover blocking commands. Non-blocking commands may be
unreachable or supply output to aggregates. Express ordering constraints
as dependencies, never as adjacent lines in a body.

### Build variants

A **build variant** is a named build or dependency resolution, or a named set
of them, that its base command does not use: a feature switched on, a
dependency at its declared floor, another build of a driver, every combination
of a package's features. A variant command repeats the validation its **base**
performs, on the same subject, under one variant. Its base MUST be a blocking
execution command of the same scope that is not itself a variant and that the
repository's complete aggregate reaches independently of `check-variants`.

- It is named `<base>-<variant>` and performs the operation its base performs.
- It declares `variant:<name>` in the
  [runtime carrier](#6-runtime-classification), which is what identifies it,
  and its description starts `Variant:`.
- It has a build directory of its own where the toolchain would otherwise
  rebuild or overwrite what another command built.

A **test variant** is one whose base is a class command, so it is named
`<scope>-test-<class>-<variant>`. The class vocabulary is closed, so what
follows a class in a `test` command's name is always a variant.

- It declares its base's class beside its variant.
- It MAY select a subset of the class, MUST select no other class, and holds
  one test-runner invocation.
- It MAY own tests that only its build compiles.

Any other variant declares no scheduling class and invokes no test runner.

A command without an eligible base MUST NOT declare a variant. A scope that
declares no scheduling class declares no variant.

`<scope>-check-variants` is a dependency-only aggregate over every variant of the
scope and nothing else, and `check-variants` one over every scope's. `check-all`
and `<scope>-check-all` compose them. No other command composes a variant: the
merge gates and the class aggregates leave variants out, since each costs another
build of what its base already ran. A change can therefore pass its merge
gate and fail a variant in CI. A change to what a variant builds differently, or
to tests that only it compiles, MUST run that variant directly before it is called
ready.

### Declaration order

Enforce this declaration order in the command file:

- **Top level.** The repository-wide blocking commands
  ([§2](#2-operation-vocabulary)), then the repository-wide non-blocking ones,
  then one section per scope — the tooling scopes, then the language scopes, each
  kind alphabetically.
- **Within a section.** Aggregates, the scheduling-class test commands
  ([§5](#5-scheduling-classification)), the [build variants](#build-variants), the
  semantic-surface commands
  ([§3](#3-primary-semantic-surfaces)), the remaining focused selectors, the
  remaining execution commands, then the mutating helpers.

The orchestrator's own default entry point sits outside this order and
the public interface.

## 8. Graph inspection

The orchestrator's command graph is the single authoritative description of what
verification runs. A second gate manifest MUST NOT be introduced.

- Inspection MUST read the orchestrator's own structured output, so the
  description cannot disagree with what executes.
- The repository MUST provide a `show` command that displays the resolved
  graph: dependencies, execution owners, scheduling classes, build variants,
  prerequisites, and runtime classes.
- Display MUST flag violations that otherwise look ordinary, including
  empty aggregates and understated runtime. It does not gate them.
- `check` MUST depend on a blocking graph `check` command that fails on naming,
  declaration-order, role, scheduling-composition, declared-metadata,
  test-layout, runner-configuration, documentation and CI drift.

Documentation checks validate commands that navigation and binding documents
actually cite. They MUST NOT require those documents to enumerate commands, CI
jobs, matrices, or tool settings. CI coverage is checked directly against the
command graph, independently of prose.

## 9. Continuous integration contract

CI MUST use the same interface as local verification.

- A job's identifier matches the command it executes.
- The job's primary verification step invokes that command directly.
- A job MAY expand one command across a declared language-version, database,
  provider, or shard matrix; the expansion MUST be recognizable as intentional
  rather than as duplicate ownership. A shard matrix's cells partition one
  scheduling class's selection: each cell runs its part exactly once, their
  union is the whole class, and the partition MUST be enforced mechanically. A
  provider matrix gives each cell an explicit, deterministic display name, so
  the set of cells a run owes is readable from the workflow itself.
- A job MUST NOT embed a raw test, lint, build, coverage, or audit command when a
  canonical command owns that gate.
- Setup, dependency installation, secret scanning, and event-specific checks MAY
  remain native CI steps, because they are not repository verification gates.
- The union of jobs MUST cover the complete required repository check graph, even
  when CI parallelizes its dependencies instead of invoking the top aggregate.

### Relevance-gated classes

A class whose environment CI provisions at a cost — `cloud` — MAY run only for
changes that could affect it, plus scheduled and manual runs. Its jobs are then
skipped on every other change, and a branch protection rule reads a job skipped
by its condition, or by a dependency that failed, as passing. Such a job
therefore MUST NOT be the required status itself. Three jobs carry the class:

- a **relevance** job deciding, from the change, whether the class runs, and
  reporting that answer as an explicit output;
- the **class** job, which depends on the relevance job, runs only when it
  answered relevant, and owns the class's command across its provider matrix;
  and
- a **verdict** job, which is the required status. It depends on the relevance
  job alone, runs whatever that job's outcome, and MUST NOT depend on the class
  job, nor the class job on it: a verdict waiting on the class job's terminal
  state would wait as long as that job's runner never arrives.

The verdict passes in exactly two cases: the relevance job succeeded and
answered not relevant, or every cell the class job's matrix owes this run
attempt completed successfully. It observes the cells through the run's own
record, bounded by deadlines of its own for a cell to appear and start and for
it to finish, and it fails on anything else — a failed or cancelled relevance
job, a cell absent or unstarted at its deadline, a cell that did not succeed, a
cell recorded twice, or a record it cannot read. A cell's success in an earlier
attempt of the run is not this attempt's. The verdict needs no permission to
change the run. A manual run triggers only the class's path. A scheduled run
may additionally exercise database compatibility checks and their preparation
jobs when each job explicitly selects the scheduled event. Other jobs remain
restricted to push and pull-request events; an absent condition does not select
a scheduled compatibility check.

## Why this shape

Surface selectors can overlap even with distinct commands. Scheduling
partitions give each test one owner, and the orchestrator graph makes
that ownership inspectable without a second inventory.
