# A bytes cell crosses the port as octets

A `bytes` Column is now selected as itself, under its own result key, and its
cell crosses the port as octets like every other Neutral Type's
([`m-db-port`](../../core/spec/m-db-port.md)). An adapter turns its driver's
buffer, such as psycopg's `memoryview` or a MariaDB driver's `bytearray`, into
the octets before the value leaves it. This supersedes the `bytes` part of
[ADR 0087](0087-the-dialect-seam-is-a-decision-catalog-and-the-port-is-a-behavior-contract.md),
which projected the cell as hexadecimal text under `<column>_hex` and decoded
it above the port.

The hex projection doubled the bytes each cell transferred, added an encode in
the database and a decode in every binding, and gave each dialect a spelling,
a select-list bind and a result key of its own. Native transfer needs none of
them. ADR 0087 rejected it because the port carries no per-cell type, but an
adapter needs none to normalize a buffer, whose type the driver's value already
states. The Rust binding
read `bytea` natively from the start, and its first `bytes` cases found the
projection only in their statement goldens.

The uppercase spelling MariaDB's `hex()` returns, which ADR 0087 resolved by
decoding the dialect's text loosely, no longer reaches a binding. A case still
authors a `bytes` cell in `m-wire`'s lowercase spelling and compares octets
([`m-case-format`](../../core/spec/m-case-format.md)), and `m-core-011` still
witnesses octets whose spelling has letters.

Keeping the projection and building it in Rust was rejected: it would have
added the transfer and decoding cost to a second binding to preserve goldens
that described no behavior an application observes.
