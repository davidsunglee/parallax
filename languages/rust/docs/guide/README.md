# Parallax Rust guide

This guide teaches the Rust API in the order a service needs it. It starts from an empty
database and builds one application, a small shop. Read the chapters in order the first
time, because each one uses what the ones before it set up.

1. [Getting started](01-getting-started.md) connects to a database and reads one row.
2. [Modeling](02-modeling.md) declares the shop that the later chapters use.
3. [Reading](03-reading.md) covers queries, related objects, large results and JSON.
4. [Writing](04-writing.md) covers inserts, edits and lost updates.
5. [Transactions](05-transactions.md) covers rollback, options, retries and deadlines.
6. [Execution authority](06-execution-authority.md) runs work as a user of the shop.
7. [Errors](07-errors.md) covers what fails and how to answer it.
8. [Operations](08-operations.md) covers telemetry, readers and startup.

Every Rust example is the code of a test, and those that use the database run against
PostgreSQL there. The [Rust binding](../../spec/rust.md) is the contract behind the guide, and the
chapters link to the part of it that has the details.
