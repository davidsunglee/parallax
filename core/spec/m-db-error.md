# m-db-error — Database Error Classification

`m-db-error` alone interprets native codes for database error
classification. Higher layers use neutral categories.

## Neutral categories

The categories are a closed set: `uniqueViolation` (duplicate key / unique-index
violation), `constraintViolation` (a row refused by a check or exclusion
constraint), `deadlock` (a true deadlock **or** a serialization failure — both
retriable), `lockWaitTimeout` (blocked past the lock-wait budget), plus
`connectionDead` (reserved).

Never map acquisition failures to these categories or pass them to
retry classification (`m-db-port`). The insert path recognizes
`uniqueViolation` and the lock path `lockWaitTimeout`.

`m-auto-retry` defines retriability. A `constraintViolation` alone never
qualifies. Execution can recognize a temporal exclusion conflict at the
failing statement without changing the error or category.

## The violated constraint name

For every category, forward the violated constraint name from structured
driver diagnostics without interpretation. Absent or empty means no
name. Never parse messages.

The error likewise carries the **constraint's physical table** — its schema or
database and its local name, as structured components — when those diagnostics
report both, and nothing otherwise. The pair `(physical table, constraint name)`
is what identifies a violated constraint: equal names on tables in different
locations are different constraints.

Expose that name as the **violated Physical Index Name** only on
`uniqueViolation`. Any nonempty physical identifier qualifies, including
database-generated names. Only the host correlates the table and name
with its Schema Delta's created-index provenance. No match is ordinary.

## Per-dialect native codes

Match Postgres `SQLSTATE` strings and MariaDB vendor errnos.
MariaDB SQLSTATE alone cannot distinguish categories.

| Category | Postgres (`SQLSTATE`) | MariaDB (errno) |
|---|---|---|
| `uniqueViolation` | `23505` | `1062`, `1022`, `1169`, `1859` |
| `constraintViolation` | `23514`, `23P01` | `4025` |
| `deadlock` | `40P01`, `40001` | `1213`, `1020` |
| `lockWaitTimeout` | `55P03` | `1205` |

Postgres `23514` and MariaDB `4025` identify checks. Postgres
`23P01` identifies exclusions. Snapshot conflicts (Postgres `40001`,
MariaDB `1020`) classify like deadlocks.

MariaDB `1586` is a message template for `1062`. Exclude `1761` and
`1762`, duplicates a foreign-key action would cause on another table.

## What the suite pins down

MariaDB duplicate cases exercise `1062`. The remaining duplicate errnos
require the same classification without dedicated compatibility cases.
