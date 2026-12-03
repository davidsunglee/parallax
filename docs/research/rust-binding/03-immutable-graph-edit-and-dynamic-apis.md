# Rust landscape: immutable graphs, edit, and dynamic peer APIs

Gathered 2026-12-03 from primary sources for the design of the Parallax Rust binding. This document is evidence, not a contract: crate versions and feature status go stale.

## Method and caveats

Versions and dates come straight from the crates.io API. Everything else was read from the cited pages through a fetch tool that extracts page text, so code blocks are "verbatim as extracted" and several are excerpts; raw page bytes were not inspected. Statements about how things stood in 2025 are from the researcher's prior knowledge unless a dated source is cited. All outside queries were generic.

## Where late 2026 differs from 2025

- SeaORM 2.0 is stable (2.0.0 on 2026-07-20, now 2.0.4); it was a release candidate through 2025 (<https://www.sea-ql.org/blog/2026-07-27-sea-orm-2.0/>).
- Toasty is on crates.io since 2026-04-03 and is now 0.11.0 (<https://tokio.rs/blog/2026-04-03-toasty-released>).
- diesel-async 0.9.0 (2026-04-30) changed `transaction` to take real async closures (<https://raw.githubusercontent.com/weiznich/diesel_async/main/CHANGELOG.md>).
- Diesel is 2.4.0 (2026-11-13); 2.3.0 (2025-09-12) added `#[diesel(embed)]` and `#[diesel(skip_update)]` for `AsChangeset` (<https://raw.githubusercontent.com/diesel-rs/diesel/master/CHANGELOG.md>).
- SurrealDB SDK is 4.0.2 and uses its own `SurrealValue` trait instead of serde (<https://surrealdb.com/docs/sdk/rust/concepts/rust-after-30>).
- sqlx is 0.9.1; std docs show Rust 1.100.1 (the 2026-11-27 date is inferred from the release-post URL).
- Default field values are still unstable (<https://doc.rust-lang.org/unstable-book/language-features/default-field-values.html>).

## 1. Change tracking and partial updates

**SeaORM 2.0.4** is a mutable active record whose struct doubles as a changeset. Each field is an `ActiveValue`: `Set` is "explicitly set by the application and sent to the database", `Unchanged` is an existing value, `NotSet` sends nothing (<https://docs.rs/sea-orm/latest/sea_orm/entity/enum.ActiveValue.html>). "The generated query will only include the `Set` attributes" (<https://www.sea-ql.org/SeaORM/docs/basic-crud/update/>).

```rust
let pear: Option<fruit::Model> = Fruit::find_by_id(28).one(db).await?;
let mut pear: fruit::ActiveModel = pear.unwrap().into();
pear.name = Set("Sweet pear".to_owned());
// SQL: `UPDATE "fruit" SET "name" = 'Sweet pear' WHERE "id" = 28`
let pear: fruit::Model = pear.update(db).await?;
```

- `Set` records assignment, not difference. `set_ne` (alias `set_if_not_equals`) is the opt-in "only if different" form, and `reset`/`reset_all` force `Unchanged` to `Set`.
- New in 2.0: nested `ActiveModelEx` trees with `ActiveHasOne`/`ActiveHasMany` (`Append` is the default, `Replace` for exact sets), and a consuming builder (`ActiveModel::builder().set_name(..).add_post(..).save(db)`). Change tracking walks the tree to find changed sub-trees. This requires the `#[sea_orm::model]` entity format (<https://www.sea-ql.org/SeaORM/docs/advanced-query/nested-active-model/>).

```rust
let mut bob: user::ActiveModel = ..;
bob.posts[0].title = Set("Lorem ipsum dolor sit amet".into());
bob.posts[0].comments[0].comment = Set("nice post! I learnt a lot".into());
bob.posts[1].comments.push(
    comment::ActiveModel::builder().set_comment("interesting!"));
bob.save(db).await?;
```

**Diesel 2.4.0** uses a changeset struct (derive lines elided in the extracted excerpt):

```rust
struct PostForm<'a> {
    title: Option<&'a str>,
    body: Option<&'a str>,
}
diesel::update(posts::table)
    .set(&PostForm {
        title: None,
        body: Some("My new post"),
    })
    .execute(conn)
```

- "By default, `#[derive(AsChangeset)]` will assume that `None` means that you don't wish to assign that field."
- To assign NULL, use `#[diesel(treat_none_as_null = true)]` or a field of type `Option<Option<T>>`.
- `foo.save_changes(&conn)` is equivalent to `diesel::update(&foo).set(&foo).get_result(&conn)`.
- Sources: <https://diesel.rs/guides/all-about-updates/> and <https://docs.rs/diesel/latest/diesel/query_builder/derive.AsChangeset.html>.

**Toasty 0.11.0** is a generated update builder that borrows the instance mutably:

```rust
user.update()
    .name("Alice Smith")
    .exec(&mut db)
    .await?;
```

- `user.update()` "takes `&mut self`"; "The `UPDATE` statement includes only the fields you set"; "After `.exec()`, the instance reloads with the new values."
- There is also `toasty::update!(user { name: "Alice Smith" })`.
- `#[version]` fields condition the write on the loaded version.
- The maintainers call it "just an early release".
- Sources: <https://tokio-rs.github.io/toasty/0.11.0/guide/updating-records.html> and the Tokio post above.

**Welds 0.5.4** is a mutable active record with an entity-level dirty flag:

```rust
let mut cookies = Product::new();
cookies.name = "cookies".to_owned();
// Creates the product cookie
cookies.save(&client).await?;
cookies.description = "Yum".to_owned();
// Updates the Cookies
cookies.save(&client).await?;
```

- `DbState<T>` implements `DerefMut`; any mutable access flips `NotModified` to `Edited` without comparing values, and `save` is a no-op if nothing was touched (<https://docs.rs/welds/0.5.4/src/welds/state.rs.html>, <https://docs.rs/welds/latest/welds/state/struct.DbState.html>).
- Not verified: whether the UPDATE lists only changed columns. The flag is per entity, not per field.

**ormlite 0.25.0** offers a borrowing builder plus a whole-row update:

```rust
let john = john.update_partial()
    .age(100)
    .update(&mut conn).await?;
```

- `update_partial(&self) -> ModelBuilder<'_>`; the builder exposes `modified_fields()`.
- `update_all_fields(self, db)` exists because models "can't track what fields are updated".
- Sources: <https://docs.rs/ormlite/latest/ormlite/model/trait.Model.html> and <https://docs.rs/ormlite/latest/ormlite/model/trait.ModelBuilder.html>.

**Butane 0.8.1** (last release 2025-06) is a mutable active record:

```rust
let mut post = Post::get(&conn, id).expect(&format!("Unable to find post {}", id));
// Just a normal Rust assignment, no fancy set methods
post.published = true;
post.save(&conn).unwrap();
```

- `save(&mut self, ..)` "will perform an upsert (insert or replace)" (<https://docs.rs/butane/latest/butane/trait.DataObjectOpsSync.html>).
- Not verified: per-column dirty tracking. None is documented.

**rbatis 4.9.11** updates the whole struct, with an optional column list (<https://github.com/rbatis/rbatis>):

```rust
let data = Activity::update_by_map(&rb, &activity, value!{ "id": "1" }).await;
let data = Activity::update_by_map(&rb, &activity, value!{ "id": "1", "column": ["name", "status"] }).await;
```

Not verified: whether `None` fields are skipped.

**sqlx 0.9.1** has no change tracking. You write the SQL by hand; `QueryBuilder` (`push`, `push_bind`, `separated`) assembles a dynamic `SET` list (<https://docs.rs/sqlx/latest/sqlx/struct.QueryBuilder.html>).

| Style | Libraries |
|---|---|
| Mutable active record | SeaORM `ActiveModel`, Welds `DbState`, Butane, rbatis |
| Builder | Toasty `update()` (borrows `&mut self`), ormlite `update_partial()` (borrows `&self`, returns a new model), SeaORM 2.0 `ActiveModel::builder()` (consuming) |
| Changeset struct | Diesel `AsChangeset`; SeaORM `ActiveModel` is effectively a tri-state changeset |

No library surveyed returns a new immutable entity that carries a change record while leaving the source valid. The nearest is ormlite's `update_partial`, which borrows the model and returns a new one after the write.

## 2. Immutable value with edit-returns-new-value

- **Consuming setters / `with_*`.** `derive_setters` 0.1.9 generates chainable setters (`BasicStruct::default().test(30).b(10)`) (<https://docs.rs/derive_setters/latest/derive_setters/>). `bon` 3.10.3 and `typed-builder` 0.23.2 are typestate builders for fresh construction; bon's docs show no "start from an existing value" path (<https://docs.rs/bon/latest/bon/>). None of these record which setters ran.
- **Struct update syntax.** `..base` "moves or copies the remaining fields from the base", and "all of the fields of the struct must be visible, even those not explicitly named" (<https://doc.rust-lang.org/reference/expressions/struct-expr.html>). It therefore cannot be used from outside on a type with a private evidence field, and it records nothing.
- **`Arc::make_mut`.** It clones the inner value only if other `Arc`s exist. If only `Weak`s remain, they "will be dissociated and the inner value will not be cloned" (<https://doc.rust-lang.org/std/sync/struct.Arc.html>). This matters for graphs with weak back-references.
- **Persistent collections.**
  - `im` 15.1.0 has had no release since 2022-04-29. The imbl README says it is "originally a fork of the im crate, which is unmaintained" (<https://github.com/jneem/imbl>).
  - `imbl` 7.0.2 (2026-09-09) is `Arc` by default, has a serde feature, and requires Rust 1.85 or later (<https://docs.rs/imbl/latest/imbl/>).
  - `rpds` 1.2.1 (2026-05-15) is `Rc` by default, with `*Sync` aliases via `archery` (<https://docs.rs/rpds/latest/rpds/>).
- **Lenses and optics.** These are marginal. `lens-rs` was last released in 2021, `pl-lens` in 2020 and `keypath` in 2021; `rust-key-paths` 3.4.0 is active but has about 270 recent downloads (crates.io API). Druid, the best-known `Lens` user, says "The Druid project has been discontinued" (<https://github.com/linebender/druid>).
- **Patch and partial derives.**
  - `struct-patch` 0.14.5 (2026-11-15) generates `ItemPatch` with every field wrapped in `Option`. It has opt-in `#[patch(nesting)]` for nested structs, `#[patch(skip_wrap)]` for fields that are already `Option`, and `is_empty`, `<<` and `+` operators (<https://raw.githubusercontent.com/yanganto/struct-patch/main/README.md>).
  - `optfield` 0.4.0 has a `rewrap` option to produce `Option<Option<T>>` (<https://docs.rs/optfield/latest/optfield/>).
  - `partially` 0.2.1 has had no release since 2024-01.
  - In all of these, `Some` means "assigned" regardless of equality, which matches a record of assignments rather than differences.
- **Immer-style drafts.** No Rust crate was found that implements `produce(draft)` with patch recording. Two searches and a crates.io query returned only JavaScript and Lua libraries. Rust has no proxies or property setters, so a plain `draft.name = x` cannot be intercepted. The nearest mechanisms are:
  - Bevy `Mut<T>`: "change detection is triggered by either DerefMut or AsMut"; `set_if_neq` is the equality-aware opt-out (<https://docs.rs/bevy_ecs/latest/bevy_ecs/change_detection/trait.DetectChangesMut.html>). This is per value, not per field.
  - `tracker` 0.2.3: a per-field bitmask with generated `set_x` and `update_x`. `set_x` skips equal values unless the field is marked `no_eq` (<https://docs.rs/crate/tracker/latest/source/README.md>).
  - automerge 0.12 records explicit operations (`doc.put(&alice, "name", "Alice")`), whereas autosurgeon 0.14 `reconcile` diffs against the document (<https://docs.rs/automerge/latest/automerge/>, <https://docs.rs/autosurgeon/latest/autosurgeon/>).
  - `bevy_reflect` `apply`: named fields of a `DynamicStruct` are applied and "Fields which are not present in both structs are ignored", which makes it a reflection-based patch (<https://docs.rs/bevy_reflect/latest/bevy_reflect/trait.PartialReflect.html>).

**What can record assignment (not a diff), including nested members:** generated setter methods or builders (bitmask or `Option` per field), tri-state fields (SeaORM), `Option`-wrapped patch structs with nesting (struct-patch, Diesel `embed`), and explicit operation lists (automerge). `DerefMut` wrappers record "touched". Struct update syntax, plain `with_*` methods and lenses record nothing unless you add it. For collections, the surveyed prior art uses explicit operations (SeaORM `Append`/`Replace`, `push`, `replace_all`).

## 3. Read-only object graphs

- **`Arc` tree with `Weak` back-references.** This is the standard-library pattern: the parent owns its children and the child holds a `Weak` parent; `upgrade()` returns an `Option` (<https://doc.rust-lang.org/book/ch15-06-reference-cycles.html>). `Arc::new_cyclic` builds such nodes without interior mutability (Arc docs above). Handles are cheap to clone, and `Send + Sync + 'static` when `T` is. The cost for users is a fallible parent accessor.
- **serde and shared nodes.** With the `rc` feature, serialisation "will not attempt to deduplicate these repeated data", and each deserialised pointer ends with a strong count of 1 (<https://serde.rs/feature-flags.html>). Shared nodes are duplicated and identity is lost. Not confirmed in the fetched page: `Weak` is believed to serialise via `upgrade()`, which would recurse forever through a parent/child cycle.
- **Arena or index graphs.**
  - `slotmap` 1.1.1: versioned keys, O(1) operations, named as suitable for "graph nodes", with serde support for keys and maps (<https://docs.rs/slotmap/latest/slotmap/>).
  - `indextree` 4.9.2: a single `Vec`, with no `RefCell`; "The tree can be sent or shared across threads like a `Vec`" (<https://docs.rs/indextree/latest/indextree/>).
  - `petgraph` 0.8.3: index-based, with a `serde-1` feature (<https://docs.rs/petgraph/latest/petgraph/>).
  - An envelope owning an arena serialises naturally as tables plus ids. The cost is that every traversal needs the envelope, as `graph[id]` or `node.parent(&graph)`.
- **Ids plus a context parameter in the wild.**
  - salsa structs are "just a newtyped integer id", read with `file.contents(db)` (<https://salsa-rs.github.io/salsa/overview.html>).
  - Bevy's `Entity` "is just an id, not the entity itself" (<https://docs.rs/bevy_ecs/latest/bevy_ecs/entity/struct.Entity.html>).
  - async-graphql resolves relations lazily: `async fn name(&self, ctx: &Context<'_>)` plus a DataLoader (<https://async-graphql.github.io/async-graphql/en/dataloader.html>).
- **Red/green trees (rowan 0.17).** `GreenNode` is "a purely-functional tree", structurally shared, with "no parent pointers". `SyntaxNode` "adds parent pointers and identity semantics" as cursors. Rowan uses "non thread-safe `Rc`" for the cursors; to cross threads you send the root `GreenNode` plus a range (<https://github.com/rust-lang/rust-analyzer/blob/master/docs/book/src/contributing/syntax.md>). This is the closest precedent for immutable shared data with cheap bidirectional views.
- **Lifetime-bound views (`&'g Node`).** They cost nothing but are not `'static`, so they cannot enter `tokio::spawn` (see section 6). Not fetched: `typed-arena` 2.0.2 (last release 2023), which is understood to hand out arena-lifetime references.
- **Self-referential helpers.**
  - `yoke` 0.8.4: borrowed data "yoked" to an `Rc`/`Arc` cart; `Send`/`Sync` follow the parts (<https://docs.rs/yoke/latest/yoke/struct.Yoke.html>).
  - `self_cell` 1.3.0: its docs say self-referential structs "should only be used when there is no good alternative" (<https://docs.rs/self_cell/latest/self_cell/>).
  - `ouroboros` 0.18.5: access through `with_*` closures (<https://docs.rs/ouroboros/latest/ouroboros/attr.self_referencing.html>).
  - These are tools for zero-copy buffers, not for user-facing entity graphs.
- **ORM precedent.** SeaORM 2.0 returns owned nested `ModelEx` trees (`Option<ModelEx>`, `Vec<ModelEx>`). Its docs show only downward nesting, and no back-references or shared nodes (<https://www.sea-ql.org/SeaORM/docs/relation/entity-loader/>).

## 4. Dynamic peer APIs

### The common shape: generic over a serde type, plus a library value type

- MongoDB 3.10.2: `Collection<T>` "can be parameterized with any type that implements the `Serialize` and `Deserialize` traits", "not limited to just `Document`"; `clone_with_type` switches views (<https://docs.rs/mongodb/latest/mongodb/struct.Collection.html>).
- `bson` 3.1.0: its own `Bson` enum (`Int32`, `Int64`, `Decimal128`, `DateTime`, `Binary`, and so on), plus `RawDocument`/`RawDocumentBuf`, which hold raw bytes that "are not fully validated until trying to access the contained data" (<https://docs.rs/bson/latest/bson/enum.Bson.html>, <https://docs.rs/bson/latest/bson/raw/index.html>).
- Elasticsearch (alpha-only releases): `body<T: Serialize>` and `response.json::<Value>()` (<https://docs.rs/elasticsearch/latest/elasticsearch/>).
- DynamoDB: `AttributeValue` is `#[non_exhaustive]`, with `N(String)` because "Numbers are sent across the network to DynamoDB as strings"; `serde_dynamo` 4.3.0 bridges with `to_item`/`from_item` (<https://docs.rs/aws-sdk-dynamodb/latest/aws_sdk_dynamodb/types/enum.AttributeValue.html>, <https://docs.rs/serde_dynamo/latest/serde_dynamo/>).
- `firestore` 0.67.0: builders accept "a raw `Document`, a serializable Rust object, or transformations only" (<https://docs.rs/firestore/latest/firestore/>).
- SeaORM: `.into_json()` returns `serde_json::Value`, and `ActiveModel::from_json` turns absent keys into `NotSet` (<https://www.sea-ql.org/SeaORM/docs/basic-crud/json/>). Its own `Value` enum has typed variants holding `Option<T>` (<https://docs.rs/sea-orm/latest/sea_orm/entity/prelude/enum.Value.html>).

### Schema-driven dynamic types

- `prost-reflect` 0.16.5: `DynamicMessage` "wraps a MessageDescriptor and the Value for each field", implements `Message`, and converts with `transcode_to`/`transcode_from` (<https://docs.rs/prost-reflect/latest/prost_reflect/struct.DynamicMessage.html>).
- `apache-avro` 0.23.0: a 27-variant `Value` (including `Decimal`, `BigDecimal`, `Timestamp*`, `Uuid`) with `validate(schema)` and `resolve(schema)` (<https://docs.rs/apache-avro/latest/apache_avro/types/enum.Value.html>).
- Arrow 60.2: `ArrayRef` is "a type-alias for `Arc<dyn Array>`", downcast via `AsArray` (<https://docs.rs/arrow/latest/arrow/>).
- `async-graphql::dynamic`: a feature-gated parallel module (<https://docs.rs/async-graphql/latest/async_graphql/dynamic/index.html>).

### A counter-trend

SurrealDB 4.x dropped serde for its own `SurrealValue` derive ("The derive does not read `#[serde(...)]` attributes") and its own `Value`, with conversions to `serde_json::Value` (same SurrealDB page as above). Not verified in this run: that 2.x used serde bounds.

### `serde_json::Value` fidelity pitfalls

- `Number` is i64/u64/f64. Values beyond u64/i64 need `arbitrary_precision` (<https://docs.rs/serde_json/latest/serde_json/struct.Number.html>), and non-finite floats are rejected.
- `arbitrary_precision` and `preserve_order` (which swaps `BTreeMap` for `IndexMap`) are crate-global features (<https://raw.githubusercontent.com/serde-rs/json/master/Cargo.toml>). Any dependency can switch them on for the whole build. The Cargo feature-unification documentation was not fetched.
- Documented breakage: issue "`arbitrary_precision` Breaks Visitors", closed in 2022 (<https://github.com/serde-rs/json/issues/845>). A January 2025 forum thread reports untagged-enum float deserialisation failing once `rust_decimal`'s `serde-arbitrary-precision` was enabled transitively (<https://users.rust-lang.org/t/code-works-on-rust-playground-but-not-in-test-code/124677>). It cites serde-rs/json#1108, whose status was not checked.
- JSON has no bytes or timestamp type; `serde_dynamo` notes that JSON "loses fidelity because JSON doesn't support byte data natively".
- How libraries avoid this: their own `Value` enum with decimal, timestamp and bytes variants (bson, avro, sea-query, SurrealDB), or numbers as strings (DynamoDB `N`; `rust_decimal`'s default string form, <https://docs.rs/rust_decimal/latest/rust_decimal/>).

### Deeply immutable JSON-like values

- `Arc<serde_json::Value>` works because `Value` has no interior mutability (an inference from its definition), but subtrees are stored inline, so there is no sub-document sharing.
- Own enum with shared children: `cel` 0.16.1 uses `List(Arc<Vec<Value>>)`, `String(Arc<String>)`, `Bytes(Arc<Vec<u8>>)` (<https://docs.rs/cel/latest/cel/objects/enum.Value.html>); `jaq-json` uses `Arr(Rc<Vec<Val>>)` and `Obj(Rc<Map<Val, Val>>)` (<https://docs.rs/jaq-json/latest/jaq_json/enum.Val.html>). Persistent maps (`imbl`) are the other route.
- Unparsed forms: `Box<RawValue>`, "a range of bytes encompassing a single valid JSON value", serde_json-specific and feature-gated (<https://docs.rs/serde_json/latest/serde_json/value/struct.RawValue.html>), or bson `RawDocumentBuf`.

## 5. Unforgeable provenance

### Idiomatic

- Private fields with accessors. The API guidelines say a public field "prevents the type from providing any validation or maintaining any invariants" (<https://rust-lang.github.io/api-guidelines/future-proofing.html>). Consequences: no struct literal or `..base` from outside (Reference above), and no exhaustive destructuring.
- Sealed traits (C-SEALED, same page): a private `Sealed` supertrait "cannot be named by downstream crates".
- `#[non_exhaustive]`: outside the crate there is no struct-expression construction "(including with functional update syntax)", and patterns "must include a `..`"; it "has no effect" inside the crate (<https://doc.rust-lang.org/reference/attributes/type_system.html>). It is a semver tool that also blocks construction.
- Opaque `Copy` handles (salsa ids, `Entity`).
- Typestate, "the encoding of information about the current state of an object into the type of that object" (<https://docs.rust-embedded.org/book/static-guarantees/typestate-programming.html>), as used by bon's builders.

### Exotic

- Branded lifetimes: `generativity` 1.2.1, "Generation of unique invariant lifetimes" (<https://docs.rs/generativity/latest/generativity/>), and `ghost-cell` 0.2.6, last released 2024-01, whose core is "proven safe" and which is used through a closure-scoped token (<https://docs.rs/ghost-cell/latest/ghost_cell/>).
- Brands are lifetimes, so branded values are not `'static` and cannot cross `tokio::spawn`. Std's scoped threads use the same closure-scoped lifetime shape (<https://doc.rust-lang.org/std/thread/fn.scope.html>).

### Interactions

The first two points are inference rather than sourced statements.

- `Clone` copies the evidence. That is harmless for immutable evidence such as an observed version, and wrong only for linear capabilities.
- `#[derive(Deserialize)]` is a public constructor from untrusted data. To keep provenance unforgeable, either do not implement `Deserialize` on the evidence-carrying type, or route it through a proxy: `#[serde(try_from = "FromType")]` deserialises "into `FromType`, then converting fallibly", so the result can be an explicitly evidence-free type (<https://serde.rs/container-attrs.html>). The `#[serde(skip)]` field attribute was not fetched.
- A typestate marker (`Entity<Read>` versus `Entity<Detached>`) makes "keyed write needs read evidence" a compile-time bound, where a private `Option<Evidence>` gives a runtime check.

## 6. Borrow-checker fit

- **Connection-bound values are the classic friction.** rusqlite's `Rows` "is not compatible with Rust's `Iterator` trait, because the lifetime of the returned row is tied to the lifetime of `self`" (<https://docs.rs/rusqlite/latest/rusqlite/struct.Rows.html>).
- **`tokio::spawn` needs `F: Future + Send + 'static`.** Non-`Send` values may exist only "between calls to `.await`" (<https://docs.rs/tokio/latest/tokio/task/fn.spawn.html>). `Rc`-based graphs or cursors therefore cannot be held across awaits in spawned tasks.
- **Closure transactions.** SeaORM still documents `Box::pin(async move { .. })` and mentions "an _impossible lifetime_ while trying to capture a reference in the async block", offering `db.begin()` / `txn.commit()` instead (<https://www.sea-ql.org/SeaORM/docs/advanced-query/transaction/>). That page's "`async_closure` is not yet stabilized" is stale: async closures are stable since Rust 1.85, where the returned future can borrow from captures (<https://blog.rust-lang.org/2025/02/20/Rust-1.85.0/>). diesel-async now uses `conn.transaction(async |conn| { .. })` (<https://docs.rs/diesel-async/latest/diesel_async/trait.AsyncConnection.html>).
- **How the successful libraries avoid it.**
  - Entities are owned and carry no lifetime: SeaORM's `ModelTrait: Clone + Send + Debug` (<https://docs.rs/sea-orm/latest/sea_orm/entity/trait.ModelTrait.html>).
  - The context is an explicit parameter on each call: `.save(db)`, `.exec(&mut db)`, `.execute(&mut *tx)`.
  - Handles are `Arc`-backed and `'static`: `Pool::begin() -> Transaction<'static, DB>`, and "Cloning `Pool` is cheap" (<https://docs.rs/sqlx/latest/sqlx/struct.Pool.html>). MongoDB's `Collection` "uses std::sync::Arc internally".
  - Toasty's `update()` taking `&mut self` is the one surveyed design that ties an in-flight builder to the entity borrow.

## Feasibility of "immutable value + `.edit` returning a new value with an assigned-members record"

The pattern is supportable. Each ingredient has precedent (owned or `Arc` entities, generated setters, tri-state or `Option` change records, private evidence fields), but no surveyed library combines them, so the binding would be defining an idiom. The sketches below are illustrative, not from any source. These constraints apply to every strategy:

- Plain field assignment cannot be intercepted.
- `..base` is unavailable once the entity has a private evidence field.
- Diffing with `PartialEq` cannot satisfy "an equal-value assignment still counts".
- `Arc::make_mut` on a uniquely held node silently detaches `Weak` back-references.
- An edited node is a new allocation, so existing neighbours keep pointing at the original.

### A. Generated consuming edit builder

- User writes: `let u2 = user.edit().name("Ann").address(|a| a.city("Oslo")).finish();`
- Recording: each setter sets a bit, or fills an `Option` slot, in a generated mask; nested value objects carry nested masks. Equal values are recorded because nothing is compared.
- Cost: one new `Arc` allocation and a shallow clone of the entity (reference-count bumps for shared relations) at `finish`; the mask is a few words.
- Safety: member names and value types are checked at compile time. A typestate parameter could carry "has read evidence". `&self` keeps the original valid.
- Precedent: Toasty `update()`, ormlite `update_partial()`, SeaORM 2.0 `builder().set_*`.

### B. Closure with a generated draft

- User writes: `let u2 = user.edit(|d| { d.set_name("Ann"); d.address().set_city("Oslo"); });`
- Recording: draft setters record bits. A variant using `DerefMut` field wrappers (`*d.name = ..`) records "touched" rather than "assigned", as Bevy and Welds do.
- Cost: the same as A if the draft holds the base plus sparse overrides. A draft that clones up front pays a full clone even for a one-field edit.
- Safety: typed, but `d.name = x` syntax is not available without wrapper types. Conditional and loop edits read more naturally than builder chains.
- Precedent: no Rust crate found. Mechanisms exist in `tracker` and Bevy's `Mut<T>`.

### C. Changeset or patch struct

- User writes: `let u2 = user.edit(UserChanges { name: Some("Ann".into()), ..Default::default() });`
- Recording: the patch is the record. `Some`/`Set` means assigned; nested patches cover value objects; nullable members need `Option<Option<T>>` or a tri-state enum.
- Cost: the patch is as large as a full struct of options, not sparse; applying it clones the base.
- Safety: fully typed and inspectable, serialisable, and close to the Wire "changes" map. The `None`-versus-`Some(None)` ergonomics are a known wart.
- Precedent: Diesel `AsChangeset` (including `embed`), SeaORM `ActiveValue`, `struct-patch`.

### D. Typed field tokens or a macro producing an assignment list

- User writes: `let u2 = user.edit((User::NAME.set("Ann"), User::ADDRESS.city().set("Oslo")));` or `edit!(user, { name: "Ann", address.city: "Oslo" })`
- Recording: the ordered list of (member path, value) is the record. It maps one-to-one onto a Wire changes map, so both APIs could share one representation.
- Cost: a small vector of path/value pairs. Values are either boxed into the library `Value` enum (allocation and conversion per assignment) or kept in a generic tuple (no allocation, heavier types).
- Safety: tokens check value types at compile time; duplicate assignments are a runtime matter; macros cost IDE and error-message quality.
- Precedent: Diesel `set((col.eq(v), ..))`, SeaORM 2.0 typed `COLUMN`, Toasty `update!`.

### Wire side and graph representation

**For the Wire side,** the surveyed idiom is a library-owned `Value` enum with exact decimal, integer, timestamp and bytes variants and `Arc` or persistent children, rather than `serde_json::Value`. Schema-driven access follows `prost-reflect` and Avro, and serde is the bridge to typed structs (MongoDB, `serde_dynamo`). SurrealDB's `SurrealValue` shows the alternative of a bespoke conversion trait.

**For the graph,** the realistic choices are:

- `Arc` nodes with `Weak` parents: natural field access and `'static + Send`, but serde duplicates shared nodes.
- An envelope-owned arena with id handles: serialises cleanly, but every access needs the envelope.
- A rowan-style split: shared immutable data plus cheap cursor views.
