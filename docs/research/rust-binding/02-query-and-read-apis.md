# Rust landscape: query and read APIs

Gathered 2026-12-03 from primary sources for the design of the Parallax Rust binding. It is evidence, not a contract. Crate versions and feature status go stale.

## Method

Primary sources only: crates.io, docs.rs, official repositories, guides and blogs, Rust std docs and tracking issues. Code is verbatim unless marked "comments elided". **[2026]** marks state that differs from 2025. **[unverified]** marks claims that could not be confirmed from a primary source.

## Versions

Versions and dates are from crates.io.

| Crate | Latest | Note |
|---|---|---|
| diesel / diesel-async | 2.4.0 / 0.10.0 (both 2026-11-13) | **[2026]** 2.3.0 was 2025-09-12 ([changelog](https://github.com/diesel-rs/diesel/blob/master/CHANGELOG.md)) |
| sea-orm / sea-query | 2.0.4 (2026-09-27) / 1.0.2 | **[2026]** 2.0 went stable July 2026 ([announcement](https://www.sea-ql.org/blog/2026-07-27-sea-orm-2.0/)); sea-query 1.0.0 on 2026-05-28 |
| toasty | 0.11.0 (2026-09-25) | **[2026]** releases roughly monthly since 0.2.0 on 2026-03-30 ([changelog](https://github.com/tokio-rs/toasty/blob/main/crates/toasty/CHANGELOG.md)) |
| sqlx | 0.9.1 (2026-11-18) | **[2026]** 0.9.0 on 2026-05-21 |
| welds / ormlite / rbatis | 0.5.4 / 0.25.0 / 4.9.11 | welds 0.5 builds on sqlx 0.9 ([README](https://github.com/weldsorm/welds)) |
| cornucopia / clorinde | 1.0.1 / 2.0.0 | **[2026]** Clorinde was merged back into Cornucopia 1.0 and is no longer maintained ([Clorinde README](https://github.com/halcyonnouveau/clorinde), [Cornucopia README](https://github.com/cornucopia-rs/cornucopia)) |
| polars / datafusion | 0.55.2 / 56.0.0 | |
| mongodb / surrealdb | 3.10.2 / 4.0.2 (2026-12-02) | **[2026]** SurrealDB 4.0.0 on 2026-11-03 |
| aws-sdk-dynamodb / google-cloud-gax | 1.141.0 / 1.15.0 | |
| futures-core | 0.3.34 | still 0.x |
| Rust stable | 1.100.1 (2026-11-27) | [Rust blog](https://blog.rust-lang.org/) |

## 1. Query builder styles

### Diesel

Type-level DSL over generated unit structs ([README](https://github.com/diesel-rs/diesel/blob/master/README.md)).

```rust
let versions = Version::belonging_to(krate)
  .select(id)
  .order(num.desc())
  .limit(5);
let downloads = version_downloads
  .filter(date.gt(now - 90.days()))
  .filter(version_id.eq_any(versions))
  .order(date)
  .load::<Download>(&mut conn)?;
```

The current guide starts from a model-rooted entry, `Post::query().filter(published.eq(true)).limit(5).load(connection)`, using `#[derive(HasQuery)]` ([guide](https://diesel.rs/guides/getting-started.html), [derive docs](https://docs.rs/diesel/latest/diesel/prelude/derive.HasQuery.html)). Which release introduced it could not be confirmed.

### SeaORM

The 1.x style is an entity finder plus a `Column` enum, with dynamically typed values ([docs](https://www.sea-ql.org/SeaORM/docs/basic-crud/select/)).

```rust
let chocolate: Vec<cake::Model> = Cake::find()
    .filter(cake::Column::Name.contains("chocolate"))
    .order_by_asc(cake::Column::Name)
    .all(db)
    .await?;
```

**SeaORM 2.x [2026]** keeps that style and adds four things ([README](https://github.com/SeaQL/sea-orm/blob/master/README.md)):

- typed column constants (`Cake::COLUMN.name.contains("chocolate")`);
- relations declared as model fields (`HasOne<E>`, `HasMany<E>`, `BelongsTo<E>`);
- nested selects through `DerivePartialModel` with `#[sea_orm(nested)]`;
- an entity loader, shown below.

```rust
let smart_user = user::Entity::load()
    .filter_by_id(42) // shorthand for .filter(user::COLUMN.id.eq(42))
    .with(profile::Entity) // 1-1 uses join
    .with((post::Entity, tag::Entity)) // 1-N uses data loader
    .one(db)
    .await?
    .unwrap();
```

### Toasty

Generated finders plus typed field-path methods ([guide](https://tokio-rs.github.io/toasty/0.11.0/guide/sorting-limits-and-pagination.html)).

```rust
let items = Item::filter(Item::fields().category().eq("books"))
    .order_by(Item::fields().order().desc())
    .exec(&mut db)
    .await?;
```

It also generates `get_by_*` and `filter_by_*` for keys and indexes ([querying](https://tokio-rs.github.io/toasty/0.11.0/guide/querying-records.html)). A `query!` macro expands to the same builder: `query!(User { todos } FILTER .name == "Carl" ORDER BY .created_at DESC LIMIT 10)` ([design doc](https://github.com/tokio-rs/toasty/blob/main/docs/dev/design/query-macro.md)).

### sqlx

SQL strings, optionally checked at compile time ([README](https://github.com/launchbadge/sqlx/blob/main/README.md)).

```rust
let countries = sqlx::query_as!(Country,
        "
SELECT country, COUNT(*) as count
FROM users
GROUP BY country
WHERE organization = ?
        ",
        organization
    )
    .fetch_all(&pool) // -> Vec<Country>
    .await?;
```

The runtime string builder ([source docs](https://github.com/launchbadge/sqlx/blob/main/sqlx-core/src/query_builder.rs), comments elided):

```rust
let mut query_builder: QueryBuilder<MySql> = QueryBuilder::new(
    "SELECT * from food where name in ("
);
let mut separated = query_builder.separated(", ");
for value_type in foods.iter() {
  separated.push_bind(value_type);
}
separated.push_unseparated(") ");
let mut query = query_builder.build();
```

**[2026]** In 0.9 all `query*()` functions take `impl SqlSafeStr`, implemented only for `&'static str` and `AssertSqlSafe` ([changelog](https://github.com/launchbadge/sqlx/blob/main/CHANGELOG.md)).

### Welds

Closures over a typed schema proxy ([example](https://github.com/weldsorm/welds/blob/main/welds/examples/crud.rs)).

```rust
let order_query = Product::all()
    .order_by_asc(|p| p.id)
    .limit(1)
    .map_query(|p| p.orders)
    .where_col(|x| x.id.lte(2));
```

### ormlite

SQL fragments on a model-rooted builder ([README](https://github.com/kurtbuilds/ormlite)).

```rust
let people = Person::select()
    .where_("age > ?")
    .bind(50i32)
    .fetch_all(&mut conn)
    .await?;
```

### rbatis

Macro-generated CRUD with operator-in-key maps, plus `py_sql` and `html_sql` templates ([README](https://github.com/rbatis/rbatis)).

```rust
let data = Activity::select_by_map(&rb, value!{"name like ":"%Activity%"}).await;
let data = Activity::select_by_map(&rb, value!{"id > ":"2"}).await;
```

### sea-query standalone

Dynamic SQL AST builder ([README](https://github.com/SeaQL/sea-query)).

```rust
let query = Query::select()
    .column("char_code")
    .column(("font", "name"))
    .from("character")
    .left_join("font", Expr::col(("character", "font_id")).equals(("font", "id")))
    .and_where(Expr::col("size_w").is_in([3, 4]))
    .and_where(Expr::col("char_code").like("A%"))
    .to_owned();
```

### Cornucopia

SQL-first: it generates one function per annotated query ([README](https://github.com/cornucopia-rs/cornucopia)).

```rust
let all_authors = authors().bind(&mut client).all().unwrap();
```

The source is `--! authors` followed by `SELECT first_name, last_name, country FROM authors;`.

### Non-SQL APIs

Polars 0.55 uses string-named columns and method operators ([docs](https://docs.rs/polars/latest/polars/docs/lazy/index.html)).

```rust
let filtered = df.lazy()
    .filter(col("a").gt(lit(2)))
    .collect()?;
```

DataFusion 56 ([docs](https://docs.rs/datafusion/latest/datafusion/dataframe/struct.DataFrame.html)).

```rust
let df = df.filter(col("a").lt_eq(col("b")))?
           .aggregate(vec![col("a")], vec![min(col("b"))])?
           .limit(0, Some(100))?;
```

MongoDB 3.x takes a document literal filter, fluent options, and is awaited through `IntoFuture` ([docs](https://www.mongodb.com/docs/drivers/rust/current/crud/query/specify-documents/)).

```rust
let mut cursor = my_coll
    .find(doc! { "cuisine": "Italian" })
    .sort(doc! { "name": 1 })
    .skip(10)
    .limit(5)
    .await?;
```

The AWS SDK uses a fluent operation builder ([docs](https://docs.aws.amazon.com/sdk-for-rust/latest/dg/paginating.html)).

```rust
let mut paginator = s3.list_objects_v2()
    .bucket("my-bucket")
    .into_paginator()
    // customize the page size (max results per/response)
    .page_size(10)
    .send();
```

The SurrealDB SDK has resource methods plus a query-string escape hatch ([README](https://github.com/surrealdb/surrealdb/blob/main/surrealdb/README.md)).

```rust
let people: Vec<Person> = db.select("person").await?;
let groups = db.query(query)
    .bind(("table", "person"))
    .await?;
```

## 2. Typed field paths

| Mechanism | Library | How operands are checked |
|---|---|---|
| Generated module of unit structs per column (`table!`) | Diesel ([docs](https://docs.rs/diesel/latest/diesel/macro.table.html)) | `fn eq<T>(self, other: T) where T: AsExpression<Self::SqlType>` ([docs](https://docs.rs/diesel/latest/diesel/expression_methods/trait.ExpressionMethods.html)) |
| `Column` enum variants | SeaORM 1.x, sea-query `#[derive(Iden)]` | Values convert to a dynamic `Value`. sea-query also accepts plain strings |
| Associated const struct with one typed wrapper per field | SeaORM 2 `COLUMN` ([blog](https://www.sea-ql.org/blog/2025-11-11-sea-orm-2.0/)) | Wrappers are `StringColumn`, `NumericColumn`, `BoolColumn`, `JsonColumn` and others. `user::COLUMN.name.like(2)` fails with "the trait `From<{integer}>` is not implemented for `String`" |
| `fields()` struct with one method per field, returning `Path<T, U>` | Toasty ([docs](https://docs.rs/toasty/latest/toasty/stmt/struct.Path.html)) | `fn eq(self, rhs: impl IntoExpr<U>) -> Expr<bool>` |
| Closure receiving a typed schema value | Welds | Per-kind clause types `Basic`, `Numeric`, `Text` and `*Opt` variants ([docs](https://docs.rs/welds/latest/welds/query/clause/index.html)) |
| Macro field syntax | Toasty `.name`, Butane `query!(Post, published == true)` ([README](https://github.com/Electron100/butane)), Cot `$id` ([docs](https://docs.rs/cot/latest/cot/db/macro.query.html)), Kosame SQL-like blocks ([repo](https://github.com/pikaju/kosame)) | Checked after expansion |
| Strings | Polars and DataFusion `col("x")`, Iceberg `Reference::new("a")`, Mongo `doc!`, ormlite, rbatis | Checked at run or plan time |

### Nullability

- Diesel encodes it in the SQL type (`favorite_color -> Nullable<VarChar>`) and offers `.nullable()` and `assume_not_null()` ([docs](https://docs.rs/diesel/latest/diesel/expression_methods/trait.NullableExpressionMethods.html)).
- SeaORM 2 has separate `StringColumnNullable` and `NumericColumnNullable` wrappers whose operands are bounded by `IntoOption<String>` ([docs](https://docs.rs/sea-orm/latest/sea_orm/entity/struct.StringColumnNullable.html)). `is_null()` exists on the non-nullable wrappers too.
- Toasty offers `.is_none()` and `.is_some()` only on `Option<T>` paths: "Calling `.is_none()` on a non-optional field is a compile error" ([guide](https://tokio-rs.github.io/toasty/0.11.0/guide/filtering-with-expressions.html)).

### Relationship traversal in predicates

- Toasty chains paths through to-one relations (`User::fields().profile().score().gt(50)`), which becomes a subquery. Has-many uses `.any(expr)` and `.all(expr)` (same guide).
- SeaORM 2 has `.has_related(filling::Entity, filling::Column::Name.eq("Marmalade"))`, which produces `EXISTS` ([docs](https://www.sea-ql.org/SeaORM/docs/advanced-query/conditional-expression/)).
- Diesel uses explicit joins or subselects, such as `eq_any(subquery)` above.
- Welds uses `map_query(|p| p.seller)` and `where_relation(|o| o.product, product_query)` ([docs](https://docs.rs/welds/latest/welds/query/builder/struct.QueryBuilder.html)).

### Embedded and JSON documents

- Toasty uses the same path syntax for embedded structs and `#[document]` (JSONB on PostgreSQL) fields: `User::fields().address().city().eq("Seattle")`. Newtypes use `.inner()` ([embedded types](https://tokio-rs.github.io/toasty/0.11.0/guide/embedded-types.html), [document fields](https://tokio-rs.github.io/toasty/0.11.0/guide/document-fields.html)).
- Diesel has JSONB operator methods: `contains`, `has_key`, `remove_by_path` and others ([docs](https://docs.rs/diesel/latest/diesel/expression_methods/trait.PgJsonbExpressionMethods.html)).
- SeaORM's `JsonColumn` exposes only equality and null checks ([docs](https://docs.rs/sea-orm/latest/sea_orm/entity/struct.JsonColumn.html)).
- DataFusion has `FieldAccessor::field(name)`.

## 3. Operators and combinators

| Library | Comparison, set, string, null | AND / OR / NOT |
|---|---|---|
| Diesel | `eq ne gt ge lt le between not_between eq_any ne_all is_null is_not_null like not_like`; Pg `ilike` | `.and() .or()` ([docs](https://docs.rs/diesel/latest/diesel/expression_methods/trait.BoolExpressionMethods.html)), `diesel::dsl::not` |
| SeaORM | `eq ne gt gte lt lte between is_in is_not_in like ilike starts_with ends_with contains is_null is_not_null in_subquery` ([docs](https://docs.rs/sea-orm/latest/sea_orm/entity/trait.ColumnTrait.html)) | `Condition::all()/any().add(..)`; chained `.filter()` is AND |
| sea-query | `Expr::col(..).eq/is_in/like/is_null` | `Cond::all()/any()`, `any![]`, `all![]` |
| Toasty | `eq ne gt ge lt le in_list is_none is_some starts_with like ilike` | `.and() .or() .not()` and `!expr` |
| Welds | `equal not_equal gt gte lt lte like ilike in_list not_in_list` | `and`, `or`, `not` functions and an and/or extension trait |
| Polars | `eq neq gt gt_eq lt lt_eq is_in is_null is_not_null is_between` | `.and() .or() .not() .xor()` |
| DataFusion | `eq not_eq gt gt_eq lt lt_eq in_list between like ilike is_null is_not_null` | `.and() .or()`, plus the `&`, `\|` and `!` operators |
| Iceberg | `equal_to less_than greater_than_or_equal_to is_in starts_with is_null` | `.and() .or()`, `!` |

Names are not uniform. Greater-or-equal is `ge`, `gte` or `gt_eq`; not-equal is `ne`, `neq`, `not_eq` or `not_equal`; membership is `eq_any`, `is_in`, `in_list` or `in_list` with a negation flag.

### Operator overloading

The research question assumed that Polars and Diesel overload `&`, `|` and `!` for boolean expressions. The Rust APIs do not:

- Diesel overloads only arithmetic (`Add/Sub/Mul/Div`) on numeric columns, not `&`, `|` or `!`. The macro comment says "Rust disallows us from automatically implementing `Add` ... under its orphan rules" ([source](https://github.com/diesel-rs/diesel/blob/master/diesel/src/macros/ops.rs)).
- The Rust Polars `Expr` implements `Add Sub Mul Div Rem Neg` but not `BitAnd`, `BitOr` or `Not` ([docs](https://docs.rs/polars/latest/polars/prelude/enum.Expr.html)).
- DataFusion `Expr` implements `BitAnd`, `BitOr`, `BitXor`, `Not`, `Shl`, `Shr` and the arithmetic traits: `col("a").eq(lit(5)) & col("b").eq(lit(6))` ([docs](https://docs.rs/datafusion/latest/datafusion/logical_expr/enum.Expr.html)).
- Toasty and Iceberg implement `Not` only.

### Language limits

- `PartialEq::eq` is `fn eq(&self, other: &Rhs) -> bool` and backs `==` and `!=` ([std](https://doc.rust-lang.org/stable/std/cmp/trait.PartialEq.html)), so `==` cannot build an expression. `<` goes through `PartialOrd` in the same way (page not fetched).
- "the `&&` and `||` operators are currently not supported for overloading"; the docs point to macros for custom syntax ([std::ops](https://doc.rust-lang.org/stable/std/ops/index.html)).
- Polars and DataFusion `Expr` both implement structural `PartialEq`, so `a == b` compiles and yields a `bool`. That is an inference from the trait lists.

### Macro predicate DSLs and reception

- Toasty `query!`, Butane `query!`, Cot `query!` and Kosame `pg_query!` exist (links above). Kosame calls itself "an early prototype".
- The only reception found in a primary source is Toasty issue [#808](https://github.com/tokio-rs/toasty/issues/808), opened 2026-05-01. One commenter asked for dynamic queries ("It's be nice if the `query!` macro can handle dynamic queries"). Another preferred a closure builder for "pure rust syntax" and "better IDE support for errors". A third supported it, with emphasis on compiler diagnostics.
- Broader community reception is **[unverified]**.

## 4. Loading related objects

| Library | API | Result type | Touching an unloaded relation |
|---|---|---|---|
| Diesel | `Page::belonging_to(&x)`, `.grouped_by(&parents)`, zip; joins ([guide](https://diesel.rs/guides/relations.html)) | Tuples: `Vec<(Author, Vec<Book>)>`, `(Book, Option<Page>)`. Models have no relation fields | Not representable |
| SeaORM 1.x style | `find_also_related`, `find_with_related`, `load_one`, `load_many` | `Vec<(cake::Model, Vec<fruit::Model>)>`, or parallel `Vec<Vec<_>>` | Not representable |
| SeaORM 2 **[2026]** | `Entity::load().with(A).with((B, C))`; uses a join for 1-1 and a data loader for 1-N and M-N | Generated `ModelEx` with `HasOne<E> { Unloaded, Loaded(Option<Box<ModelEx>>) }` and `HasMany<E> { Unloaded, Loaded(Vec<ModelEx>) }` ([HasOne](https://docs.rs/sea-orm/latest/sea_orm/entity/compound/enum.HasOne.html), [HasMany](https://docs.rs/sea-orm/latest/sea_orm/entity/compound/enum.HasMany.html)) | Runtime state. `HasMany::is_empty()` is true when unloaded. `HasOne::as_ref()` returns `None`. `HasOne::unwrap()` panics. `is_loaded()` tells the cases apart |
| SeaORM partial models | `DerivePartialModel` with `#[sea_orm(nested)]` | A separate user-declared struct per shape | Not representable |
| Toasty | `.include(User::fields().posts())`, nested paths, chainable ([guide](https://tokio-rs.github.io/toasty/0.11.0/guide/preloading-associations.html)) | `Deferred<Vec<T>>`, `Deferred<T>`, `Deferred<Option<T>>` field wrappers. A plain `Vec<T>` or `T` relation field is always eager | `.get()` panics; `.try_get()` returns `Option`; `.is_unloaded()`. The lazy path is explicit: `user.posts().exec(&mut db).await?` |
| Welds | `.include(\|t\| t.players)` ([example](https://github.com/weldsorm/welds/blob/main/welds/examples/includes.rs)) | A separate dataset; read with `team_data.get(\|t\| t.players)` | **[unverified]** |
| ormlite | `Join<T>` field, `.join(Person::organization())`, `.load(db).await` | Wrapper over `NotQueried / QueryResult / Modified` | Mutable deref panics: "Tried to deref_mut a joined object, but it has not been queried." ([source](https://github.com/kurtbuilds/ormlite/blob/master/core/src/join.rs)). The README calls joins alpha and many-to-one only |

Observations:

- None of the surveyed libraries encodes loaded relations with typestate or generic parameters. The options in use are tuples, separate shape structs, or a runtime-state wrapper.
- Toasty states its rule as "if you `.await` it, it hits the database."
- Toasty also uses `Deferred<T>` for lazily loaded scalar columns. The published 0.11.0 preloading chapter already uses `Deferred<_>`, but the Deferred Fields chapter exists only on main ([main guide](https://github.com/tokio-rs/toasty/blob/main/docs/guide/src/deferred-fields.md)).

## 5. Delivery shapes

### Eager

Every library returns a `Vec<T>` or a single item: `fetch_all`, `load`, `.all(db)`, `.exec()`.

### Streaming

- sqlx: `fetch<'e, 'c: 'e, E: Executor<'c>>(self, executor: E) -> Pin<Box<dyn Stream<Item = Result<Row, Error>> + Send + 'e>>` ([docs](https://docs.rs/sqlx/latest/sqlx/query/struct.Query.html)). A transaction rolls back on drop ([docs](https://docs.rs/sqlx/latest/sqlx/struct.Transaction.html)).
- diesel-async: `load_stream<'conn, 'query, U>(self, conn: &'conn mut Conn)`. The docs say "You should normally prefer to use `RunQueryDsl::load` instead" ([docs](https://docs.rs/diesel-async/latest/diesel_async/trait.RunQueryDsl.html)).
- SeaORM: `StreamTrait` has a generic associated type `type Stream<'a>: Stream<Item = Result<QueryResult, DbErr>> + Send` ([docs](https://docs.rs/sea-orm/latest/sea_orm/trait.StreamTrait.html)). `QueryStream` is an owned self-referencing struct, and `TransactionStream<'a>` borrows the transaction. "the stream object will exclusively hold onto the connection until dropped" ([docs](https://www.sea-ql.org/SeaORM/docs/advanced-query/streaming/)).
- tokio-postgres: `query_raw(..) -> Result<RowStream, Error>`. `RowStream` has no lifetime parameter, and the doc example pins it with `pin!` ([docs](https://docs.rs/tokio-postgres/latest/tokio_postgres/struct.Client.html)). Its behaviour when dropped mid-stream is **[unverified]**.
- MongoDB: `Cursor<T>` is owned and implements `Stream`. On drop it is closed "via an asynchronous `killCursors` command". A transaction-bound `SessionCursor` takes the session on every call, `cursor.next(&mut session)`, or borrows it with `cursor.stream(&mut session)` ([docs](https://docs.rs/mongodb/latest/mongodb/struct.SessionCursor.html)).
- Toasty: no stream type in 0.11. "Streaming query results" is a roadmap item ([roadmap](https://github.com/tokio-rs/toasty/blob/main/docs/dev/roadmap.md)).

### Pagination

- SeaORM: `.paginate(db, 50)` with `fetch_and_next()`; `cursor_by(col).after(1).before(100).first(10)`; the entity loader also has `paginate` ([docs](https://www.sea-ql.org/SeaORM/docs/basic-crud/select/)).
- Toasty: `.paginate(10)` requires `.order_by()` and returns a `Page`. `Page` has `.next(&mut db)`, `.prev(&mut db)`, `has_next()`, and `.after(value)`. It appends primary-key ordering for determinism ([guide](https://tokio-rs.github.io/toasty/0.11.0/guide/sorting-limits-and-pagination.html)).
- AWS: `into_paginator().page_size(n).send()` and `.items()` for a flattened stream ([docs](https://docs.rs/aws-sdk-dynamodb/latest/aws_sdk_dynamodb/operation/query/paginator/struct.QueryPaginator.html)).
- google-cloud-rust: `Paginator` and `ItemPaginator` with `next().await` ([docs](https://docs.rs/google-cloud-gax/latest/google_cloud_gax/paginator/index.html)).

### Standard library status in Rust 1.100.1

Unchanged since 2025.

- `AsyncIterator` is "a nightly-only experimental API" (`async_iterator`, [#79024](https://github.com/rust-lang/rust/issues/79024)). `poll_next` versus `async fn next` is unresolved, and an RFC adding `poll_progress` was filed in October 2026 ([std docs](https://doc.rust-lang.org/stable/std/async_iter/trait.AsyncIterator.html)).
- `gen` blocks are unstable (`gen_blocks`, [#117078](https://github.com/rust-lang/rust/issues/117078)). The keyword is reserved in the 2024 edition ([edition guide](https://doc.rust-lang.org/edition-guide/rust-2024/gen-keyword.html)).
- `for await` is unstable (`async_for_loop`, [#118898](https://github.com/rust-lang/rust/issues/118898)).
- `async gen` exists only on nightly; details are **[unverified]**.
- There is no `Stream` trait in std. The 2026 project-goal highlights do not list generators or `AsyncIterator` among items expected to reach stable ([goals](https://goals.rust-lang.org/2026/highlights.html)).

### What libraries expose today

Two conventions coexist:

- `futures_core::Stream`: sqlx, tokio-postgres, SeaORM, diesel-async, MongoDB.
- An inherent `next().await` type with an opt-in `Stream` adapter. AWS: "`PaginationStream` does not implement the `futures::stream::Stream` trait because the `futures` crate is 0.x, and we cannot expose 0.x dependencies in a 1.0 library" ([docs](https://docs.rs/aws-smithy-async/latest/aws_smithy_async/future/pagination_stream/struct.PaginationStream.html)). google-cloud-gax gates `into_stream` behind an `unstable-stream` feature ([docs](https://docs.rs/google-cloud-gax/latest/google_cloud_gax/paginator/trait.ItemPaginator.html)).

## 6. Polymorphism and temporal

### Polymorphism

- Toasty is the only surveyed ORM with first-class support, built on embedded enums ([guide](https://tokio-rs.github.io/toasty/0.11.0/guide/embedded-types.html)):
  - generated variant predicates: `Task::fields().status().is_active()`;
  - variant-scoped predicates: `.contact().email().matches(|e| e.address().eq("alice@example.com"))`;
  - variant-rooted paths that imply the discriminant check;
  - polymorphic ownership through `#[belongs_to]` fields inside enum variants, loaded with `.include(Object::fields().owner().human().human())`. The design doc says: "The set of possible owners is a closed Rust enum, so exhaustiveness checking comes from `match`" ([design](https://github.com/tokio-rs/toasty/blob/main/docs/dev/design/polymorphic-relations.md)).
- This is variant-of-a-field polymorphism, not entity inheritance.
- No single-table-inheritance or subtype-narrowing query API was found in the Diesel or SeaORM docs. This is an absence claim and **[unverified]** as exhaustive. Diesel 2.4 added `#[derive(diesel::Enum)]` for column enums only.
- A `rustrails-record` crate with a discriminator column appeared in search results only and was not evaluated.

### Temporal

- No `.as_of(...)` or system-versioned or bitemporal query API was found in any surveyed Rust ORM (**[unverified]** as exhaustive).
- Adjacent builder prior art outside ORMs:
  - `deltalake`: `DeltaTableBuilder::with_version(u64)`, `with_timestamp(DateTime<Utc>)`, `with_datestring(..)` ([docs](https://docs.rs/deltalake/latest/deltalake/struct.DeltaTableBuilder.html));
  - `iceberg`: `TableScanBuilder::snapshot_id(i64)` ([docs](https://docs.rs/iceberg/latest/iceberg/scan/struct.TableScanBuilder.html));
  - `google-cloud-spanner`: a `TimestampBound` type on read-only transactions ([docs](https://docs.rs/google-cloud-spanner/latest/google_cloud_spanner/all.html)).
- Diesel 2.3 added PostgreSQL range and multirange operators, which are usable for period predicates (changelog).
- The crates `bitemporal-runtime` 0.1.0 and `azof` appeared in search results only and were not evaluated.

## 7. Serializable query documents

- **sea-query: not serializable.** Its `serde` feature covers `Value` only, and `SelectStatement` has no `Serialize` impl ([docs](https://docs.rs/sea-query/latest/sea_query/query/struct.SelectStatement.html), [Cargo.toml](https://github.com/SeaQL/sea-query/blob/master/Cargo.toml)).
- **Toasty: not serializable.** The statement AST sources contain no serde derives; only schema types do ([toasty-core](https://github.com/tokio-rs/toasty/tree/main/crates/toasty-core/src/stmt)).
- **DataFusion: yes, with two formats.**
  - `datafusion-proto` gives `expr.to_bytes()` / `Expr::from_bytes(&bytes)` and `logical_plan_to_bytes` / `logical_plan_from_bytes`. Caveats: "not guaranteed to be compatible across DataFusion versions" and "Serialized plans are treated as trusted input" ([docs](https://docs.rs/datafusion-proto/latest/datafusion_proto/)).
  - `datafusion-substrait` gives `to_substrait_plan` / `from_substrait_plan`, for running "Substrait plans created by other systems". Substrait "does not (yet) support the full range" ([docs](https://docs.rs/datafusion-substrait/latest/datafusion_substrait/)).
  - This is the clearest precedent for accepting a document in place of the builder.
- **Polars.** `Expr` implements `Serialize` and `Deserialize`, and there is a `serde-lazy` feature for plans ([features](https://docs.rs/crate/polars/latest/features)).
- **Iceberg.** `Predicate` implements `Serialize`, `Deserialize` and `Not`, and is built with `Reference::new("a").less_than(Datum::long(10)).and(..)` ([docs](https://docs.rs/iceberg/latest/iceberg/expr/enum.Predicate.html)).
- **elasticsearch-dsl 0.4.26.** A typed builder, `Search::new().query(Query::bool().must(..).filter(Query::terms("tags", ["elasticsearch"])))`, that "maps one to one with the official Elasticsearch query DSL" and "can be used as a standalone library with any HTTP client" ([README](https://github.com/vinted/elasticsearch-dsl-rs)).
- **cynic 3.14 (GraphQL).** Derives produce `Operation { query: String, variables }`, which "can be serialized into JSON with `serde::Serialize`" ([docs](https://docs.rs/cynic/latest/cynic/struct.Operation.html)).
- **MongoDB.** The document is the API: `find(&self, filter: Document)` ([docs](https://docs.rs/mongodb/latest/mongodb/struct.Collection.html)).

## Comparison of builder styles

Compile-time cost is an assessment except where a source is cited.

| Style (examples) | Compile-time type safety | IDE discoverability | Runtime-defined schemas | Compile-time cost |
|---|---|---|---|---|
| Type-level DSL over unit structs (Diesel) | Highest: operand SQL types, nullability, table membership | Good on columns; long types and errors | Poor; needs boxed or dynamic escape hatches | High. Docs: wide tables "substantially increase the compile time" |
| Typed column constants (SeaORM 2 `COLUMN`) | Operand kind per column wrapper | Good: `Entity::COLUMN.` completes fields, then methods | Partial: the enum and `Value` layer remains underneath | Low. Vendor claims cost is about the same for 1 or 100 columns ([blog](https://www.sea-ql.org/blog/2025-11-11-sea-orm-2.0/)) |
| Column enum plus dynamic values (SeaORM 1.x style, sea-query) | Column existence only | Good on enum variants | Good: sea-query accepts strings | Low |
| Generated path methods `fields().a().b()` returning `Path<T, U>` (Toasty) | Operand type, optionality, relation and embedded traversal | Good: method completion at each hop; verbose | Poor | Moderate (derive output per model) |
| Closure over a typed proxy (Welds) | Per-kind operand and nullability | Good inside the closure | Poor | Moderate |
| Macro predicate DSL (Toasty, Butane, Cot, Kosame) | Same as the builder it expands to | Depends on tooling inside macros; flagged in Toasty #808 | Poor; dynamic queries requested in #808 | Proc-macro cost |
| Compile-time-checked SQL strings (sqlx `query!`) | Against a live database or cached metadata | None inside the string | None (static SQL only) | Needs database or offline data at build time |
| SQL-first codegen (Cornucopia) | Against a live database at generation time | Good on generated functions and row structs | None | Separate codegen step |
| SQL fragments or runtime string builder (ormlite, sqlx `QueryBuilder`, rbatis) | None on predicates | None on fields | Full | Low |
| String-named expression tree (Polars, DataFusion, Iceberg) | None on names or types; checked at plan time | Methods only | Full | Low for the user |
| Document literal (Mongo `doc!`, elasticsearch-dsl) | Structure only | Low for `doc!`; good for the typed DSL | Full | Low |

## Gaps and unverified items

- Community reception of macro DSLs beyond Toasty issue #808.
- Absence of STI or inheritance and of temporal APIs in Diesel and SeaORM: based on docs and search, not exhaustive.
- What Welds does when a relation that was not included is read.
- Drop and cancellation behaviour mid-stream for sqlx and tokio-postgres.
- The Diesel release that introduced `HasQuery`.
- `async gen` details on nightly.
- The `PartialOrd` page was not fetched; the `<` claim rests on the `PartialEq` page and general knowledge.
- Niche crates seen only in search results: `bitemporal-runtime`, `azof`, `rustrails-record`.
- AWS DynamoDB expression-string filters were not quoted; the AWS snippet is the S3 paginator.
- No verbatim Polars sample combining filter, sort and limit was found; the Polars snippet shows filter only.
