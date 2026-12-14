# m-pk-gen — Primary-Key Generation

A primary-key Attribute MAY specify how its key is allocated.

| `pkGeneration` | Meaning |
|---|---|
| omitted or `application-assigned` | The application supplies the key. See [eligible types](m-metamodel.md#attributes-and-primary-keys). |
| `key-sequence` | Pool blocks of Int32 or Int64 keys from a named sequence. Defaults are `batchSize` 100, `initialValue` 1 and `incrementSize` 1. |

Resolve defaults before the Unresolved Metamodel. A non-key cannot carry
`pkGeneration`. The descriptor schema and native declaration boundaries
reject invalid combinations before normalized Attribute construction.

## Logical allocators

A sequence's `name` is an exact, case-sensitive key across the model,
independent of namespace, table and physical placement. Declarations with
the same name share an allocator and MUST agree on batch size, initial
value, increment and key type. Compare in canonical Entity order, then
declaration order. Report `pk-gen-key-sequence-conflict` at every
disagreeing Attribute, relating the first declaration.

Count the inherited declaration once per family, even across separate
concrete tables. Reject a subtype's own sequence with
`pk-gen-key-sequence-subtype-override` at the subtype Attribute with no
related locations, even when the family also has multiple keys. This Rule
Set reads declarations only, consults no database and contributes no facet.

## Native key sequences

A `key-sequence` allocator hands keys out of blocks reserved from one native
database sequence, which the database binding places (`m-database-binding`).
The sequence advances by `batchSize × incrementSize` per reservation; a
reservation's first value is its block's first key, and later keys of the block
follow `incrementSize` apart. Every positive batch size, `1` included, uses the
same allocator. Keys never leave the effective key range — the key type's
values intersected with what the backend's sequences hold — and never wrap: a
final block is clipped to the range, its remaining keys are handed out, and the
next reservation reports exhaustion. `initialValue` is where a newly created
sequence starts; it is never a requirement on a live sequence's position.

A supplied key, including zero, is used as given without checking
reservations. An explicit null is invalid even if the Attribute is
declared nullable. Only an insert using a key sequence can omit the key.
The deployment must keep supplied keys and existing sequence positions
safe from collisions with future allocations.

An insert of a row whose key is omitted allocates the key **at the insert
call**, after the row's preparation has admitted it and before the row is
buffered under the object its key names: a refused row spends no key, and a
failed allocation buffers nothing. Each such insert allocates a fresh key,
including a repeated insert of one draft. A key handed out once is never handed
out again, a rolled-back insert does not return it, and keys that a root
reserved but never handed out are abandoned when the root closes or its process
ends; gaps are expected, and keys promise neither commit order nor consecutive
numbering.

A binding MAY allocate one sequence key ahead of an insert under the same
rules, inserting nothing. A later insert treats that key as supplied.

Each Database root holds at most one reservation per physical sequence and
allocation settings, shared by everything the root runs. Handing out a key the
reservation still holds runs no statement and takes no connection. Refilling
runs one statement on its own writer acquisition, outside the application's
transaction and committed on its own, under the deployment's database login
(`m-execution-authority`); that statement reserves the block and reads back the
live sequence's increment, bounds, cycling, and type, and the block is handed
out only once the live definition matches the declaration: the increment equals
`batchSize × incrementSize`, the bounds lie within the key range, and the
sequence does not cycle. A reservation that finds no sequence is refused as
`key-sequence-missing`, one whose live definition differs as
`key-sequence-mismatch`, and one past the key range as `key-sequence-exhausted`;
none is retried, and none hands out a key. A refill that cannot finish within the
provider's acquisition budget, or whose outcome is uncertain, publishes no key
and leaves the next reservation to start anew.
