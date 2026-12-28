# Python queries and results

Portable meaning belongs to [Object Query](../../../core/spec/m-object-query.md),
[Predicate](../../../core/spec/m-predicate.md),
[Temporal Read](../../../core/spec/m-temporal-read.md), and
[Snapshot Read](../../../core/spec/m-snapshot-read.md). This page owns Python
authoring, carrier, and failure choices that those contracts do not decide.

## Authoring

`Entity.where(*predicates)` requires at least one predicate and conjoins them;
`Entity.where(Entity.all)` is explicitly unfiltered. `Entity.all` takes no
operator, so the constant false has no Typed spelling. Query construction
performs no I/O and returns an opaque immutable `ObjectQuery`. Each fluent
clause returns a new value. Direct construction, semantic equality, serialization, execution,
and state-inspection methods are not public query operations. Independently
authored queries compare by object identity. Truth-testing queries or expressions
raises `TypeError`.

Predicates compose with parenthesized `&`, `|`, and `~`; Python `and`, `or`,
`not`, and chained comparisons cannot express them. Boolean attributes use
`.is_(True)` / `.is_(False)`; these accept exact built-in booleans and serialize
like equality. `case_insensitive=` also requires an exact boolean.
`None` is refused as a comparison, range, string, or membership operand;
`.is_null()` / `.is_not_null()` are the null spellings and require a nullable
leaf. Membership is annotated for a list; at runtime it takes any iterable,
copies the items it yields, and preserves order and duplicates.

Attribute `.set(...)` validates an assignment immediately and raises `EditError`
on refusal. It exists only on the expressions of top-level Entity members —
scalars, scalar collections, and whole Value Object occurrences — so a
relationship, a field reached through an occurrence, and a Value Object Class's
own members offer none, and it refuses a framework-owned member. Assignments use
the same assignability and declared-type rules as `edit`; no value coercion is
performed at this boundary.

The fluent query clauses are `include`, `order_by`, `limit`, `narrow`, `as_of`,
`history`, and `as_of_range`. There is no query `.where` refinement. Include
paths are class-derived `IncludePath` values with no authored depth limit, and a
relationship's `.narrow(...)` returns an `IncludePath` that authors no
predicate. A Sort Key states its direction: `.asc()` or `.desc()` makes one of an
attribute, and a null-placement modifier refines it. `limit` requires a positive
exact built-in integer, excluding `bool`.
`limit`, `narrow`, and a selection for one Temporal Dimension are single-shot: a
second assignment is refused rather than replacing the first. `order_by` and
`include` accumulate.

A member's class access answers the expression of its kind and multiplicity.
Scalar collections, `many` Value Objects, and to-many relationships offer
`.any()` / `.none()` bare and `.any(p)` / `.all(p)` / `.none(p)` over one composed
predicate: `p` is built from the Value Object or target Entity Class for object
elements, and from the collection's `.element` for scalar elements
(`Order.tags.any(Order.tags.element == "urgent")`). A collection offers no
comparison, ordering, null check, or traversal of its own, and comparing one with
`==` raises `UsageError(query-expression-invalid)`. Single Value Objects and to-one relationships
offer `.exists()` / `.not_exists()` and dotted field access. A to-one
relationship's `.exists(p)` / `.not_exists(p)` match its target against one
predicate `p` built from the target Entity Class
(`OrderItem.order.exists(Order.name == "Ada")`), while a single Value Object's
presence methods take no operand. A to-one relationship also offers
`.is_a(*subtypes, where=p)` for a subtype test of the target it reaches, and
`Entity.is_a(...)` tests the current position. An
`Entity.is_a(...)` that is a query's whole filter fills the result narrowing
instead.

A member names the Entity that declares it, namespace included, whichever class it
is read from, and the binding spells that member for the scope it is used in. A
Typed query therefore states neither an ambiguous local name nor an inherited
member of a subtype. Inside a scope, `predicate-subject-outside-scope` refuses a
member that belongs outside it: where the scope binds a related Entity, one whose
Entity shares no inheritance family with it, and where it binds an element, every
Entity member.

Dotted access past a relationship keeps the Python member names it was written
with, offers every candidate operation, and is resolved by the serving model's
Entity Classes when an operation binds the query, before I/O: renamed and
inherited members resolve through their declarations, and an operation the
resolved member cannot take — or a path that crosses a collection — is refused
there. A model built without Entity Classes refuses such a path; the canonical
Wire spelling remains available to it.

Everything a class alone can decide is refused while the query is written: a
first member its class does not declare, an operation the member's kind or type
does not offer, a Value Object given to `include`, and a Subtype Selection
repeating a subtype. Two such refusals answer core's
`temporal-read-dimension-selection-cardinality` and no `query-*` code: a selection
for a dimension the target does not declare, and a Bitemporal target's missing
Valid Time selection, which is decided once an operation takes the query and no
clause can still supply it.

An Include path past its first relationship binds the same way, except that
traversing a to-many relationship is what an Include does rather than something
it refuses. A segment narrowed to one subtype continues through that subtype's
members; any other segment continues through its relationship's target. A path
starts from one class and guards the roots that class admits. No spelling guards
one path by a selection of several subtypes: each takes a path of its own. A name
that is no relationship of the class reached raises
`UsageError(query-path-invalid)`, and a model built without Entity
Classes raises `UsageError(query-expression-invalid)` for a continuation
while still binding a path of one relationship. Binding happens once per
operation, so a stream refuses at entry rather than at the `.stream(...)` call.

The generic expression types bind their source and result Entity positions.
Their variance and overloads are the static contract. Some static rejections
cannot be repeated at runtime because canonical queries erase Python class
spelling and clause order; model-dependent facts instead require execution
preflight. The negative-typing suite pins those distinctions. Variadic narrowing
outside the fixed overloads conservatively retains the original result type.

Python authoring refusals are `UsageError`s whose `query-*` codes name the rule,
with structured context excluding literal values and internal model state.
A query's target absent from the connected model is instead
`UsageError(query-target-not-in-model)` before I/O. Queries hold no model
identity and can be executed against any model that accepts their target.

Each operation consuming a Typed predicate binds it to the model that operation
adopted: an eager read or a predicate-selected write once, a stream once at
entry for all of its pages, and a Typed query handed to a Wire read or a Wire
predicate-selected write under the same Typed operand policy. A literal prepared at authoring is adopted only where
that model declares the member with the identical neutral type — Numeric
precision and scale and float width included — and is otherwise refused with
`UsageError(query-expression-invalid)` before I/O.

## Temporal spelling

`as_of(valid_time=..., tx_time=...)` uses aware datetimes or `LATEST`;
`history(VALID_TIME)` and `history(TX_TIME)` use exported dimension constants,
not strings. `as_of_range` takes an exact built-in pair of finite aware instants
with increasing endpoints. Naive datetimes, `LATEST` range endpoints, and
non-tuple range carriers are refused. A dimension may be selected only once,
and axis-free `as_of` / `as_of_range` calls are errors.

Latest has no `now` alias: an ordinary finite current-clock
datetime is a finite pin. Temporal naming is `valid_time` / `tx_time` on queries,
`Pin`, and `Edge`; mutation keywords are `valid_from`, on inserts and
target writes, and the keyword-only `until` (*Write verbs* in
[execution](execution.md)).

## Eager results

`scope.find` and `tx.find` return `Snapshot[T]`. Nodes are frozen instances of
the authored Entity classes; loaded to-many relationships and Many Value Objects
are tuples. Accessing an unloaded relationship raises `UnloadedRelationshipError`;
loaded-null is `None`. Inspection uses `is_view_loaded`, `view`, `pin_of`, and
`edge_of`, including on edited materialized values. Narrowed views are distinct
from broad relationship fields. A temporal node's end members read as
[declared](declarations.md#classes-and-names): the instant that closed the
interval, or `TemporalBound.INFINITY` while that axis is current.

`edge_of` answers a temporal node's milestone `Edge`. The answer is stable: a node
and every edit of it answer equal `Edge` values, however often they are inspected.

Typed and Wire `find`, `page`, and `stream` take a keyword-only `sharing_scope`, a
`SharingScope` of `"root"`, the default, or `"page"`, which selects the read's
Sharing Scope (`m-snapshot-read` *Node sharing*). Any other value raises `ValueError`
as the call evaluates its arguments, before the query is judged, before any I/O, and
ahead of the re-entry check a transaction's read makes and the scalar checks below. `Snapshot.wire` and `SnapshotStream.wire` take no option: they render the
published values through the read's include shape.

The envelope is not iterable, indexable, or sized, and exposes no lazy behavior.
`result()` requires exactly one root; `result_or_none()` permits zero or one;
`results()` returns a fresh list. Arity errors are `NoResultFound` and
`TooManyResultsFound`. Each envelope retains its adopted `edition` and `pin`.
Node hashing is conditional on all traversed field values being hashable;
back-reference cycles can make hashing non-terminating.

Default accessors check arity first, then raise `InvalidDataError` for invalid
roots. Its `invalid_data` contains all invalid roots in result order. `checked()`
shares storage and arity rules and returns `InvalidData` in band. Delayed
failures retain the result edition and perform no execution. Stored-data issue evidence
freezes arrays as tuples, objects as `MappingProxyType` over detached copies,
byte-like values as bytes, null as `None`, and absent stored members as
`MISSING_STORED_VALUE`. Evidence is excluded from automatic error/log output.

Inspection first requires a published Snapshot node; a plain Entity value raises
`UsageError(snapshot-node-required)` before path validation.
Failure during graph construction becomes
`InternalError(snapshot-materialization-failed)` once, preserving
its cause and withholding the graph. Other read failures keep their owner's
classification. Fetched rows of one logical row with unequal stored values use
`InvalidDataError(snapshot-fetched-row-conflict)`, whose message names the
object, the differing members, and the two fetched row positions, without raw
payload evidence. Its whole
eager result is withheld; a stream preserves earlier roots and withholds the
conflicting root. These read failures remain subject to the
[execution failure boundary](execution.md#transactions-and-failure-boundaries).

## Wire results and projection

`scope.wire` and `tx.wire` select Wire representation; no `format=` argument
exists. Wire queries accept canonical mappings, `ObjectQueryNode`, and a typed
Object Query. `WireEntity` is an immutable mapping published by the runtime,
not directly constructible. Nested collections remain immutable; copying
returns the same value and pickling produces plain domain data. A Wire node's one
framework key is `_type`, carried by every node of an inheritance
participant ([`m-inheritance`](../../../core/spec/m-inheritance.md)); a Typed result
has no such key. Typed and Wire results use the same invalid data verdicts and
envelope edition.

No operation edits a Wire node or answers an edited copy. `tx.wire.amend` takes the
node and its assignments and writes them, and `tx.wire.editable_data` answers plain
data.

A keyed write verb recognizes a value by the Snapshot runtime that published it, not
by the database it was read from, so it takes every Wire node a read published to be
its own source's. A node read from another database belongs to
[another managed source](../../../core/spec/m-unit-work.md#write-value-provenance).
The write is refused before any SQL. Unless an earlier check refuses it, such as that of
a finite Transaction-Time pin, its code is not core's `write-value-foreign-lifecycle`:
`tx.wire.insert` raises `write-value-already-stored` and `tx.wire.amend`
`write-evidence-unavailable`. A Typed value read from another database is refused alike.

`pin_of` and `edge_of` are the inspection operations that also accept a Wire
node. Any node a Wire read published answers, direct or projected, root or
included, eager or streamed.
`pin_of` returns the `Pin` retained at publication, on either representation: a
milestone-set root's holds its own milestone's instants, or is the empty `Pin()`
where a milestone start did not decode. `edge_of` returns the node's own
milestone `Edge`, decoded from its published starts; repeated calls return equal
`Edge` values, not necessarily one object. A non-temporal node raises
`UsageError` with `snapshot-pin-unavailable` from `pin_of` and
`snapshot-edge-unavailable` from `edge_of`. The node an insert returned, plain
or unpickled data, a nested Value Object mapping, and an `InvalidData` record
raise `snapshot-node-required`; a record states its own `edge` instead.
Inspection performs no I/O and grants no write authority. A caller may state the
`Edge`'s `tx_time` as a target write's `tx_start`, which applies only while that
milestone still stands.

A Typed Snapshot supports whole-result `wire()` and element
`wire(value, at=...)` projection without I/O or revalidation of stored data.
Projection preserves read provenance and invalid verdicts; it ignores Pydantic
computed fields, defaults, serializers, and private state. An omitted `at` or
`None` selects the original root position; a supplied relationship path must be
an exact requested prefix and admit the concrete value. Compatible published
nodes need not have been delivered by that envelope. Edited inputs are refused,
even for empty edits. Whole-result projection takes no position override, and
Wire envelopes cannot project again.

## Pages

`scope.page`, `rtx.page`, `tx.page`, and their Wire peers read one page of a
query's Continuation Order (`m-read-delivery` *Paged delivery*) and return a
`SnapshotPage[T]`. `size` is required and keyword-only; `offset` is keyword-only
and defaults to `0`. Each requires an exact built-in integer — `bool` and integer
subclasses included in the refusal — `size` a positive one and `offset` a
nonnegative one, and a refusal raises `ValueError` naming the parameter. The
binding sets no ceiling on either. A stream's keyword-only `page_size` follows
`size`'s rule. Both verbs judge `sharing_scope`, then re-entry, then their scalar
options — `size` before `offset` — and only then capture the query, so an invalid
option wins over a malformed Wire query and reaches no I/O.

`SnapshotPage` is a sibling of `Snapshot`, not a subclass: the same `results()`,
`checked()`, Typed whole-result and element `wire()`, `pin`, and `edition`, under
the eager envelope rules above, plus `has_next`, and no `result()` or
`result_or_none()`. Its checked view, `CheckedSnapshotPage`, shares the page's
roots and forwards `has_next`, `pin`, and `edition`. A whole-result `wire()` of a
Typed page is a Wire page with the same `has_next`.

## Streams

`scope.stream`, `tx.stream`, and their Wire peers return context-managed,
single-pass `SnapshotStream` values. Construction validates model-independent
arguments; entry adopts the model and performs model-dependent preflight.
Unentered streams perform no I/O or model adoption. A standalone stream keeps
its selection across all pages; a transactional one inherits the transaction's.

Exactly one default or checked iterator may be selected. Entering twice,
selecting another view, repeating iteration, advancing after scope exit, or
reading `pin` / `edition` outside the entered scope raises
`UsageError(stream-state-invalid)`. The default iterator raises at invalid roots;
the checked iterator returns their records. There are no arity accessors or
whole-stream projection.

`page_size` counts root positions and is a per-call option only. Under `sharing_scope="page"`
each page is its own sharing boundary, so it also changes which roots share an
object and what a shared Typed instance incidentally loaded. Core determines page
stability and continuation ordering. A non-total continuation raises
`InvalidDataError` with code `snapshot-stream-continuation-order-not-total`,
whose message names the Continuation Order and the ordinal; its `coordinate` is
diagnostic data excluded from the message, the default repr, and default
logging.

Typed stream `wire(value, at=...)` is available only while delivery is paused
at a yielded root, including the final yielded root before the next advance.
Before the first yield, during advance, after exhaustion or failure, and after
scope exit it raises `UsageError(stream-state-invalid)`. It neither advances nor reads.
Its input and requested-position rules are the eager projection rules.
