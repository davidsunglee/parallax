# m-predicate — Predicate Algebra

A recursive **Predicate** selects objects. Its surrounding clauses
belong to `m-object-query`. The canonical schema is
[`core/schemas/predicate.schema.json`](../schemas/predicate.schema.json).

## Positioning

The algebra binds to the metamodel. Users name navigations. `m-navigate`
resolves joins and propagates automatically injected temporal predicates.
`m-sql` lowers the algebra and may use an external SQL representation.

## Canonical Predicate encoding (serde seam)

A Predicate is a tree of single-key objects tagged by predicate kind.
The canonical document is format-independent. A language chooses which
text formats it supports and where serde lives under [topology](modules.md).
Serialization and deserialization execute no predicate.

Serialized literals admit only non-null string, number or boolean Wire
Values. The schema checks this carrier shape. Declared-type checks follow
member resolution.

## Predicate set

Every implementation must validate every node in `predicate.schema.json`
and test canonical round trips (`serialize(deserialize(op)) == op`).

### Entity spellings in a reference position

Every predicate position that names an Entity spells it either **bare** — the
Entity's local name alone — or **canonically**, the namespace-qualified
`<namespace>.<Entity>` of `m-metamodel`. The positions are the Entity prefix of an
Entity-qualified `path`, plus each Subtype Selection alternative.
`m-object-query`'s own reference positions — the queried `target`, a Sort Key's
`attr`, an Include Segment's `rel` — carry the identical rule.

A reference that is an Entity's exact canonical spelling names that Entity, so
the bare name of an Entity without a namespace names it even where other Entities
share that local name. Accept any other bare name whenever it identifies exactly
one Entity model-wide.
Serialize resolved Entity references canonically. Split a reference at
its last capitalized segment, the Entity's local name (`m-metamodel`).
A relative path has none.

Reject an ambiguous bare reference with `reference-ambiguous-entity-name`
before checking applicability to the active position. This does not
invalidate either declaration or its qualified references. Query and
write targets beside the predicate use the same resolution rule with
their own refusal vocabulary.

### Paths and scopes

Every operation reads its subject from a **scope**, and the scope decides how a
`path` is spelled:

| Scope | Opened by | Path spelling |
|---|---|---|
| the queried Entity position | the query (or predicate-selected write) itself | **Entity-qualified** (`Order.status`) |
| a related Entity | a quantifier over a to-many relationship, a relationship match (`exists` / `notExists` with `where`), or a path-targeted `narrow` | **relative** to the bound Entity (`sku`) |
| a Value Object element | a quantifier over a `many` value object | **relative** to the element (`type`, `geo.country`) |
| a scalar element | a quantifier over a scalar collection | **none** — the operation omits `path` |

A path follows **single** members only: from its head it may continue through a
`one` value object or a to-one relationship, and it stops at the member it names —
a scalar attribute, a scalar collection, a value object, or a relationship. A
resolver **MUST** reject a path that

- names an undeclared member, or continues past a scalar
  (`path-unknown-member`);
- continues past a `many` value object or a to-many relationship
  (`path-crosses-many`) — every many crossing is an explicit quantifier, and the
  path continues relative to the element it binds;
- ends on a member the operation cannot address (`path-target-kind-mismatch`): a
  scalar operation needs a field, a quantifier a collection, a presence test a
  single value object or to-one relationship, a relationship match a to-one
  relationship, and a path-targeted `narrow` a to-one relationship;
- is spelled for another scope (`predicate-subject-outside-scope`): a relative
  path at the queried position, an Entity-qualified one inside a bound scope, a
  field inside a scalar-element scope, a subjectless operation outside one, or a
  pathless `narrow` in a scalar or Value Object element scope.

Each segment resolves against declared structure: an Entity's applicable members,
a value object's declared members (`m-value-object` — a recursive, typed
composite, never opaque JSON keys), and a relationship's declared target. Because
the structure is declared, a resolved field has a neutral type and every
comparison is **typed**. A subject reached through a to-one relationship is read
at that **related position**, and a quantifier over a collection reached that way
ranges over the related object's collection (*Single-valued traversal*).

### Constants

| Predicate | Encoding | Meaning |
|---|---|---|
| `true` | `{ "true": {} }` | the identity — selects every row (no `WHERE`) |
| `false` | `{ "false": {} }` | the absorbing element — matches nothing |

Constants are subjectless and carry empty bodies; they are not Boolean field
tests. A constant does not bypass a query's other clauses: an unfiltered query is
still positioned, ordered, limited, and temporally selected by them.

### Equality and range

Use the [scalar operator forms](m-sql.md#per-operator-sql-emission).
Bind each literal. `between` remains a single inclusive range evaluated
on one subject. Resolve that subject, decode lower then upper, then
reject `lower > upper` with `between-bounds-inverted`. Equal bounds
are legal.

After resolving the subject, a resolver decodes each typed literal with
`m-wire.decodeWire(member.neutralType, literal)`. Wire failures map to
`neutral-literal-type-mismatch`, `neutral-literal-noncanonical`, or
`neutral-literal-out-of-space`, with the canonical resolved member and literal
location.

### Null

`isNull` / `isNotNull` take `{ "path" }` — always a field: a scalar element is
never null to the algebra, so a subjectless null check is refused
(`predicate-subject-outside-scope`). Per SQL three-valued logic, `isNotNull`
excludes NULL rows; `notLike`/`notIn`/`notEq` against a NULL subject likewise
yield NULL (not true) and so exclude that row.

A null check is meaningful only where the declared member admits null. A
model-aware resolver **MUST** reject a null check over a non-nullable member
(`null-check-non-nullable-member`, `m-case-format` rejected vocabulary) before
emitting SQL. This is checked at the resolved member in every scope; physical
Columns or Document placement does not change the verdict. A scalar collection is
never nullable, so a null check over one is refused by this rule.

### Scalar collections

A scalar collection (`m-metamodel`) is a sequence of values rather than one
value, and no operation reaches its elements implicitly. A model-aware resolver
**MUST** reject a comparison, range, membership, or string predicate whose `path`
resolves to a scalar collection (`scalar-collection-unquantified`, `m-case-format`
rejected vocabulary). The subject is judged before any literal is decoded, so the
rule is named rather than a literal mismatch against the element type. The
elements are reached only through a quantifier (*Quantifiers*).

### String

The string predicates take `{ "path"?, "value", "caseInsensitive"? }`
(`caseInsensitive` defaults to `false`).

| Predicate | Pattern semantics |
|---|---|
| `like` / `notLike` | `value` **is** the SQL pattern: `%` and `_` are wildcards |
| `startsWith` | `value` is a **literal** prefix ⇒ pattern `value%` |
| `endsWith` | `value` is a **literal** suffix ⇒ pattern `%value` |
| `contains` | `value` is a **literal** infix ⇒ pattern `%value%` |

**Wildcard / escape rule.** For the affix forms (`startsWith`/`endsWith`/
`contains`) the implementation **MUST** escape any `%`, `_`, or escape character
occurring in the literal `value` before wrapping it with the affix wildcards, so
the literal matches literally. The canonical escape character is the backslash
(`\`), rendered with an explicit `escape ?` (or `escape '\'`) clause whenever the
pattern contains an escape sequence. `like`/`notLike` do **not** escape — their
`value` is already a pattern.

**Case-insensitive rule.** When `caseInsensitive` is `true`, both the subject and
the pattern are folded with `lower(...)`: `lower(<subject>) like lower(?)`. The
pattern binds as authored — an affix form's escaped, wrapped literal keeps its
case — so the database's `lower` is the only fold either side receives.

**Non-string-member rule.** In every scope, resolve the subject and
reject a declared type other than `String` with
`string-predicate-non-string-member` before checking the pattern.

### Membership

`in` / `notIn` take `{ "path"?, "values": [ … ] }`. The values bind in
list order; `m-sql` owns their SQL form. The `in(subquery)` form is not part of
this schema revision.

`values` **MAY** be empty. Over an empty list `in` is false and `notIn` is true
for every subject that is not null. A null subject yields unknown, as it does over
any list (*Null*), so `notIn` excludes it and `not` over `in` does too.

### Value-object fields

Address a value-object field by dotted `path`, relative inside a
quantifier. `m-dialect` determines extraction and typed casts.

#### Absence-collapse rule

A value-object field is in exactly one of two observable conditions: **present** —
the extraction yields a non-NULL, non-JSON-`null` scalar — or **not present**. Four
distinguishable storage states all collapse to **not present**, uniformly, for
every operation over the field:

- the value-object **column is SQL `NULL`** (the whole value object is absent);
- a **path segment is missing** from the stored document (no such key);
- the selected value is an explicit **JSON `null`**;
- an **intermediate segment is a non-object** (a scalar or array blocks descent).

Each yields SQL `NULL` at any depth. Comparisons, ranges, membership
and string predicates, including negative forms, yield unknown.
`isNull` matches all four states and `isNotNull` matches none.

Predicate extraction creates no Logical Judging Cursor. Publication
still judges requested positions under `m-document-codec`, including
missing required members and malformed carriers, under either layout.

### Quantifiers

Scalar collections, `many` value objects, and to-many relationships share one
quantifier vocabulary. Each quantifier names its collection by a required `path`,
reached through single members from the scope it is written in; the collection's
canonical kind decides what its `where` binds — a scalar element, a value-object
element, or a related Entity.

| Predicate | Encoding | Meaning |
|---|---|---|
| `any` | `{ "any": { "path", "where"? } }` | some element makes `where` true; bare, the collection is non-empty |
| `none` | `{ "none": { "path", "where"? } }` | no element makes `where` true; bare, the collection is empty |
| `all` | `{ "all": { "path", "where" } }` | every element makes `where` true; it has no bare form |

`where` is evaluated once per element, as **one complete predicate** binding that
one element: every operation inside it — both bounds of a range, a negated
comparison, a whole Boolean compound — reads the same element. Its truth decides
the quantifier:

```text
one element's where   any   none   all
true                  true  false  true
false                 false true   false
unknown               false true   false
empty collection      false true   true
```

`all` fails on unknown, so it differs from `none(not p)`.
Separate quantifiers can match different elements. A nested quantifier
addresses its collection relative to the enclosing element. Negation
stays where authored and never moves across a quantifier.

**Carriers.** A collection stored as SQL `NULL`, a missing key, an explicit JSON
`null`, a JSON scalar, or a JSON object holds **zero elements** to a quantifier, as
does a collection reached through an absent single value object or to-one
relationship. This is a predicate observation only: a malformed carrier remains
invalid stored data that publication refuses (`m-document-codec`). An actual array
keeps every position.

**Scalar elements keep their declared encoding kind.** Before a scalar element is
compared, its JSON kind is checked against the kind its declared type encodes as
(`m-wire`): a Boolean collection expects JSON booleans, the integer and float types
JSON numbers, and Numeric and the text-encoded types JSON strings. An element of
another kind, and a JSON `null` element, remain candidates but supply no value, so
every operation over them is **unknown** — an integer collection holding the JSON
string `"42"` does not satisfy `eq 42`, and that element fails `all`. A
correct-kind element is compared through the ordinary typed projection; the kind
check is not canonical stored-data validation, and a conversion the database
cannot perform fails the statement through the execution error route.

### Presence

| Predicate | Encoding | Meaning |
|---|---|---|
| `exists` | `{ "exists": { "path", "where"? } }` | the single value object or to-one related Entity at `path` is present; with `where`, some visible candidate of the related Entity makes `where` true |
| `notExists` | `{ "notExists": { "path", "where"? } }` | the complement: it is absent, or with `where`, no visible candidate makes `where` true |

A presence test is always true or false. Presence of a value object is an object
at its path — SQL `NULL`, a missing key, JSON `null`, and a non-object are all
absent; a value object's presence carries no `where`. Presence of a related
Entity is a visible candidate target at the read's temporal coordinates
(`m-navigate`). A collection has no presence of its own: bare `any` / `none` test
its occupancy.

**Relationship matching.** With `where`, `exists` matches a to-one relationship's
target against **one complete predicate**, as `any` matches one element: `where`
binds the related Entity, its paths are relative to it, and it is tested whole
for **true** — false and unknown do not match. The match is existential over the
visible candidates the relationship declares (correlation, propagated temporal
visibility, and the target's family), so several candidates are inputs to match,
not an error, and an operand-local `narrow` may decide which candidates match.
`notExists` complements the complete match, including when every operand
is unknown. A dotted path inside `where` and a dotted prefix
before the matched relationship remain single-valued traversals with their own
cardinality rule; an absent prefix reaches nothing to match, so `exists` is false
and `notExists` true.

### Single-valued traversal

A path continues through a to-one relationship exactly as through a single value
object: `Order.customer.active` reads the `active` field of the one customer the
order reaches. Traversal is by canonical Relationship Identity and keeps every
relationship rule — join, temporal visibility (`m-navigate`), direction, and the
target's family.

A dotted field keeps nullable-field truth: when no target is reached, the field
supplies no value and ordinary comparisons — negative ones included — are unknown,
never matches. A presence test, not a negated comparison, distinguishes an absent
target from a present one with a null field. A dotted operation never multiplies
the queried rows and is never an existential match: it evaluates the declared
target's candidates at the propagated temporal coordinates — before any subtype
selection or field condition could hide one — and **zero** candidates supply no
value, **one** supplies the demanded result, and **more than one** fail the
statement when it is evaluated, through the database execution route (`m-sql`,
`m-db-error` assigns the failure no neutral category). A temporal target reached
by its logical key at one coordinate on every axis has at most one candidate by
the full-history non-overlap invariant (`m-temporal-write` *Milestones of one
object never overlap*), so that traversal is trusted rather than checked: over
storage that breaks the invariant it may answer once per overlapping milestone
instead of failing, and no read promises to detect the breach. A collection reached
through an absent target is empty: bare `any` is false, `none` and `all` are true.
Loaded relationships and deep fetch, which take the first related target, are not
dotted traversal and are unchanged.

### Boolean combinators

| Predicate | Encoding |
|---|---|
| `and` | `{ "and": { "operands": [ op, op, … ] } }` (≥2 operands) |
| `or` | `{ "or": { "operands": [ op, op, … ] } }` (≥2 operands) |
| `not` | `{ "not": { "operand": op } }` |
| `group` | `{ "group": { "operand": op } }` |

Preserve operand order through serde and binding. Every surface must
serialize explicit grouping as `group`. Since `and` binds tighter than
`or`, `(a or b) and c` requires a group and `a or b and c` does not.

## Relationships

Traverse by canonical Relationship Identity. Quantify to-many
relationships. To-one relationships support dotted traversal, presence,
matching and target-local narrowing. `m-navigate` owns join behavior.

## Subtype narrowing

A `narrow` filters within its own scope. `m-inheritance` owns Subtype
Selection and `m-object-query` owns result narrowing.

| Predicate | Encoding | Meaning |
|---|---|---|
| `narrow` | `{ "narrow": { "path"?, "to": [ … ], "operand" } }` | the Entity at the active position — or, with `path`, the to-one target `path` reaches — belongs to the Subtype Selection `to`, and `operand` holds there |

Without `path`, the containing structure supplies the position: at the top of a
query's `predicate` it is the query's own result position (its `target`, narrowed
by its `narrowTo` clause), a Boolean term uses that Boolean expression's active
position, a quantifier over a to-many relationship uses the Entity it binds, and a
`narrow` inside another `narrow`'s operand uses the enclosing selection's resolved
position. The position is never repeated in the node. `operand` is evaluated over
the selection's resolved position, so a concrete-subtype-declared attribute
becomes referenceable there. A subtype test alone carries the constant `true`
operand.

**Target-local narrowing.** With `path`, resolve the selection against
the to-one target reached through single members. Evaluate `operand`
with relative paths. Absent or unselected targets give false. A
selected target preserves the operand's truth, including unknown,
which stays unknown under negation.

The selection is a filter over one reached target, not a request for a narrowed
Include view or a narrowing of the returned roots, and it applies the cardinality
assertion of single-valued traversal to every declared candidate before the
selection is consulted. Inside a quantifier over a to-many relationship a `narrow`
needs no `path`: it tests the element, and it does not restrict which elements the
quantifier ranges over — `all` over a subtype test requires every element to pass
it.

Apply `m-inheritance` resolution at the active position.

- Redundant narrowing is legal and still lowers to tag or branch
  selection. Reject broadening, including inside a nested `narrow`,
  with `narrow-outside-position`, and an empty resolved set with
  `narrow-empty-effective-set`.
- An Attribute applies only if the active position's effective set is
  a subset of the referenced Entity's within the same family. Reject
  failure as `subtype-attribute-outside-narrow-scope` within a family
  and `attribute-outside-active-position` outside it.
- Check Sort Keys against the result position after `narrowTo`.
  Predicate-scoped narrowing cannot change that position.
- **Serde writes canonical selection order.** Two selections are equal regardless
  of authored order, and serialization orders alternatives by
  `EntityIdentity.sort_key`. Distinct selections that resolve to the same effective
  set (`to: [Pet]` versus `to: [Cat, Dog]`) remain distinct canonical nodes.

`m-sql` owns tag and branch lowering.

## Semantic elaboration boundary

Public Wire predicate nodes are untrusted serialized syntax. Elaboration against the
accepted model happens before SQL generation (`m-object-query`). For each operation
it resolves the subject and operator first and decodes a typed literal only then, so
a subject or operator failure wins over a literal failure. It adds no existential
scope a node did not author, and resolves a node at each semantic position it
occupies. A `narrow` whose operand is the constant `true` is a bare subtype test.

A language frontend may hand elaboration its own authored predicate rather than a
canonical node. The same subject, operator, quantifier, and narrowing rules apply at
the same stage. An operand the frontend prepared under a declared neutral type is
adopted only where the resolved member declares that identical type, Numeric
precision and scale and float width included, and is never normalized for another
type. Programmatic predicates keep their language-owned type mismatch behavior and
expose no Wire failure names.

## Forward map of the rest of the algebra

For orientation, this schema revision leaves membership `in(subquery)` out of the
required predicate set. Temporal Selection is a clause of `m-object-query`, whose
observable behavior `m-temporal-read` specifies. Public truth-testing operations
— a node or method that turns an unknown into true or false — are not part of the
algebra; the complete-predicate truth test strict `all` requires is internal to
its lowering.
