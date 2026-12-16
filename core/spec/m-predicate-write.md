# m-predicate-write — Readless Predicate Writes

Readless-target policy depends only on model facts and preparation
refusals. `m-unit-work` owns the instruction and buffered collapse.

## A predicate-selected write is readless, or refused

A predicate-selected statement requires an **unversioned, non-temporal**
Entity. After target resolution and persistence admission (`m-unit-work`),
before judging predicate, inheritance family or payload, refuse any
temporal target or family declaring `optimisticLocking` as
`set-based-write-target-unsupported` under either strategy. Read and
flush nothing. The attempt remains usable. The refusal **SHOULD**
suggest reading and writing each object by key or stating the revision
in a target write, with termination for temporal deletion.

## Predicate-selected readless forms

The verbs are `amend`, `replace` and `delete`, without windows.
Assign each Value Object occurrence or scalar collection whole at its
path, including nested collections. Never read stored values, route by
authored content or update individual elements.

Apply SQL set semantics without equality elimination. Use `m-sql` Table
Layout order for assigned columns and corresponding binds, followed by
predicate binds. A `true` predicate selects every target row without
further opt-in. Omit the `where` clause.

Where a demand of the predicate reads a shared to-one join (`m-sql` *Shared
to-one joins*), the `where` instead tests the membership of the target's physical
primary key in a selection of the rows the predicate matches, `<key> in (select
t0.<key> from <table> t0 <joins> where <predicate>)`, inside the same statement:
the write still reads nothing back and returns no key, and the selection's binds
still follow the assignment binds.

The selection is part of the statement's own read, not a re-test of each target
row as it is written. Under Read Committed (`m-db-port`), a target row that a
concurrent transaction changes and commits while the statement waits for it may
therefore still be written even where the committed version's own columns, the
correlation columns its joins read included, no longer match. Read Committed
permits that outcome without requiring it, so nothing may depend on either
result. Which one occurs is engine behavior: PostgreSQL writes the row, because
it re-tests the newer version only for key membership in the selection its
snapshot already read; MariaDB reads a `delete`'s selection with a locking read
that waits for the concurrent commit and then excludes the row. Under
PostgreSQL's Repeatable Read the same race raises the snapshot conflict
`m-db-error` classifies as retryable, whichever form the write takes.

Complete `replace` per `m-unit-work` *Source-authorized replacement*
and lower as an amendment assigning every writable member. Accept a
stated primary key as payload without using it to address or update rows.
Under Relational Document Layout write completed nulls as JSON null at
the member's path and preserve undeclared document keys.

Matching zero rows succeeds and returns zero.

An `amend` whose assignment list is empty is the **empty amendment**. It is
judged exactly as any other predicate-selected write is — its target, including
the refusal above, its predicate, and its inheritance family, and the attempt's
lifetime — and its verb then returns `0`: it emits no statement, makes no
database call, opens no Flush, and leaves every buffered write pending. A keyed
amendment expressing no member is empty in the same way (`m-unit-work`).
A `replace` of an Entity whose only writable
member is its key writes nothing either, since the key is never written, and
returns `0` the same way. An amendment assigning a member the value it already
stores is not empty.

### A predicate-selected write executes at its call

At the call, open one `predicate-write` Flush for a nonempty write.
Execute and complete all earlier buffered Write Groups first, then
run the predicate statement once. Plan it separately. It is never
buffered, claims nothing and joins no Write Group. No later write
may move ahead of it.

The verb returns the **affected-row count** of that one statement as an integer:

- an `amend` or `replace` counts every row its predicate matched, including a
  matched row whose stored values it left unchanged;
- a `delete` counts the target rows it deleted;
- a statement matching nothing counts `0`.

The count is the outer statement's own result as the configured driver reports
it (`m-db-port`, `m-dialect` *Unchanged-row count*), not a count of value
transitions, of separately selected keys, or of rows a cascade or trigger
changed. A Postgres `UPDATE` a `BEFORE UPDATE` trigger skips for a row writes and
counts nothing for it. The key-selecting form's isolation differences above are
unchanged: a normalized count does not normalize which rows a concurrent
transaction leaves the selection to match.

Preparation judges the write — its target, predicate, inheritance family,
payload, and the attempt's lifetime — before anything buffered executes, and a
refusal there executes nothing. A refusal planning the buffered writes' first
stage fails the Flush and leaves them pending in a usable attempt, and a refusal
settling a later stage, or a failure executing them, dooms the attempt before the
predicate's statement is built (`m-unit-work` *Flush stages*). Once they
completed, a refusal building or auditing the predicate's own statement fails
the Flush without dooming the attempt or returning the completed writes to the
buffer, while a failure lowering, executing, or enforcing it dooms the attempt
(`m-unit-work` *Abort*). A statement error therefore surfaces at the verb; a
constraint the database defers still fails at commit.
