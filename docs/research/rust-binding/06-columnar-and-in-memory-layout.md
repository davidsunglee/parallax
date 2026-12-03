# Rust landscape: columnar layouts and in-memory result representation

Gathered 2026-12-03 from primary sources for the design of the Parallax Rust binding. This document is evidence, not a contract: crate versions and feature status go stale.

## Method and caveats

- Versions, dates, feature lists and direct dependencies come from the crates.io API.
- arrow-rs statements were read from the source at the `60.2.0` tag and from docs.rs. Other crates were read from their README, source or docs.rs page. Pages read through a fetch tool that extracts text are quoted "verbatim as extracted".
- Sizes marked "measured" come from one `size_of` program run on the Rust Playground (stable 1.100.1, x86_64 Linux; release and debug builds printed identical numbers) against std, chrono 0.4.45, time 0.3.55, jiff 0.2.43, serde_json 1.0.154, num-bigint 0.4.8, uuid 1.29.2 and bumpalo 3.20.3. No Rust toolchain was available locally, so sizes for crates the Playground does not carry are taken from their documentation or computed from their field layout, and say so.
- The three database papers were read from text extracted from the PDFs; quotes are de-hyphenated.
- Transitive dependency counts are approximate. A small script computed them from crates.io dependency metadata; they are not from a Cargo lockfile.
- Nothing was benchmarked. Cost statements about arrow-rs describe what the code does per access, as read from source.
- All outside queries were generic.

## Where late 2026 differs from 2025

- arrow-rs is 60.2.0 (2026-11-21); 57.0.0 shipped 2025-10-23 (crates.io).
- The Arrow columnar format has a minor version 1.5 that "Expanded Decimal type bit widths to allow 32-bit and 64-bit types" (<https://arrow.apache.org/docs/format/Versioning.html>). Its date was not checked.
- jiff is 1.1.0 (published 2026-12-02); 1.0.0 is dated 2026-11-15 and "marks an indefinite commitment to 1.x.y" (<https://github.com/BurntSushi/jiff/blob/master/CHANGELOG.md>).
- SeaORM 2.0.4 has a `with-arrow` feature (<https://www.sea-ql.org/SeaORM/docs/data-science/arrow-parquet/>).
- soa-rs reached 1.0.0 on 2026-05-24 and is 1.0.1.
- tokio-postgres 0.7.19 and postgres-types 0.2.15 were published 2026-12-03; sqlx is 0.9.1 (2026-11-18).

## 1. arrow-rs facts

### Version, cadence and API stability

- `arrow` and every `arrow-*` crate are 60.2.0, published 2026-11-21, with MSRV 1.88 (crates.io).
- Policy: "The Arrow Rust project releases approximately monthly and follows Semantic Versioning", and "We release new major versions (with potentially breaking API changes) at most once a quarter, and release incremental minor versions in the intervening months" (<https://github.com/apache/arrow-rs/blob/main/README.md>).
- Observed major releases (crates.io):

| Version | Published | Gap |
|---|---|---|
| 53.0.0 | 2024-09-03 | |
| 54.0.0 | 2024-12-23 | 3.6 months |
| 55.0.0 | 2025-04-11 | 3.6 months |
| 56.0.0 | 2025-08-01 | 3.7 months |
| 57.0.0 | 2025-10-23 | 2.7 months |
| 58.0.0 | 2026-02-23 | 4.0 months |
| 59.0.0 | 2026-06-09 | 3.5 months |
| 60.0.0 | 2026-09-15 | 3.2 months |

- The README on `main` plans 61.0.0 for January 2027 and 62.0.0 for April 2027.
- Deprecation: "deprecated APIs will remain in the codebase for at least two major releases after they were deprecated (typically between 6 - 9 months later)", and "may be removed earlier or later than these guidelines at the discretion of the maintainers" (same README).
- MSRV: "a rolling MSRV ... that can only be updated in major releases"; "The new MSRV if selected will be at least 6 months old" (same README).
- Older lines still receive patch releases: 57.3.3, 58.4.2 and 59.3.3 were all published 2026-11-17 (crates.io).
- The crate README explains the numbering: "for historical reasons, this crate uses versions with major numbers greater than `0.x`"; "Minor arrow releases contain only compatible changes, while major releases may contain breaking API changes" (<https://github.com/apache/arrow-rs/blob/60.2.0/arrow/README.md>).
- The format is versioned separately and is stable: "The Arrow columnar format and protocol is considered stable, and we intend to make only backwards-compatible changes" (<https://arrow.apache.org/faq/>). Since format 1.0.0 "There have been five new minor versions and zero new major versions" (Versioning page above). The memory layout is stable; the Rust API is what moves.
- Because arrays from two arrow majors are different Rust types, downstream crates couple to a major:
  - connector_arrow 0.13.0 tells users to use its re-export or match its exact arrow version (<https://docs.rs/connector_arrow/latest/connector_arrow/>).
  - serde_arrow 0.15.1 has one feature per major, `arrow-53` to `arrow-60`, and says they are not additive (<https://docs.rs/serde_arrow/latest/serde_arrow/>).
  - The ADBC Rust workspace accepts `>=59, <61` (<https://github.com/apache/arrow-adbc/blob/main/rust/Cargo.toml>).
  - datafusion-table-providers 0.15.1 builds against arrow 59.2 and DataFusion 55.2 while arrow is 60.2.0 and DataFusion 56.0.0 (<https://github.com/datafusion-contrib/datafusion-table-providers/blob/main/Cargo.toml>).
- The `Array` trait is not an extension point: "it is likely impossible to correctly implement the trait for a third party type", and "This trait might be sealed in the future" (<https://github.com/apache/arrow-rs/blob/60.2.0/arrow-array/src/array/mod.rs>).

### Crate split and what a minimal dependency pulls in

Roles are from the crate topology on <https://docs.rs/arrow/latest/arrow/>; dependencies are the non-optional ones crates.io lists for 60.2.0.

| Crate | Role | Direct dependencies |
|---|---|---|
| `arrow-schema` | Logical types (`DataType`, `Field`, `Schema`) | None; `serde` and `bitflags` are optional |
| `arrow-buffer` | Buffer abstractions | `bytes`, `half`, `num-bigint`, `num-traits` |
| `arrow-data` | Underlying data of arrays | `arrow-buffer`, `arrow-schema`, `half`, `num-integer`, `num-traits` |
| `arrow-array` | Typed arrays and builders | The three above, `ahash`, `chrono` (`clock` only), `half`, `hashbrown`, `num-complex`, `num-integer`, `num-traits` |
| `arrow-row` | Comparable row format | `arrow-array`, `arrow-buffer`, `arrow-data`, `arrow-schema`, `half` |
| `arrow-ipc` | IPC stream and file format | The four core crates, `arrow-select`, `flatbuffers`; `lz4_flex` and `zstd` optional |
| `arrow-flight` | Flight RPC | The core crates, `arrow-cast`, `arrow-ipc`, `tonic =0.14.9`, `tonic-prost =0.14.9`, `prost`, `prost-types`, `futures`, `bytes`, `base64` |
| `arrow` | Umbrella re-export | `arrow-arith`, `-array`, `-buffer`, `-cast`, `-data`, `-ord`, `-row`, `-schema`, `-select`, `-string`; `csv`, `ipc`, `json` are default features |

- Approximate transitive totals: `arrow-schema` alone is 1 crate; `arrow-array` about 23, plus `ahash` and its dependencies, which the script did not count because they are target-conditional; `arrow-ipc` about 29; `arrow` without default features about 46 and with them about 62; `arrow-flight` about 101 (tonic, hyper, h2, tokio, prost, axum).
- `chrono` and `num-bigint` arrive with `arrow-array` whichever date-time and decimal libraries the application itself uses.

### Per-value access and its cost model

Columns are held type-erased. "`ArrayRef` is a type-alias for `Arc<dyn Array>`", and reading a value needs the concrete array type, through `as_any().downcast_ref()` or the `AsArray` extension trait (docs.rs page above).

```rust
let col = Arc::new(Int32Array::from(vec![1, 2, 3])) as ArrayRef;
assert_eq!(col.as_primitive::<Int32Type>().values(), &[1, 2, 3]);
```

- `AsArray::as_primitive` is `self.as_primitive_opt().expect("primitive array")`, and the `_opt` form is `self.as_any().downcast_ref()`: a virtual call plus a dynamic type check, panicking on mismatch (<https://github.com/apache/arrow-rs/blob/60.2.0/arrow-array/src/cast.rs>).
- `PrimitiveArray::value(i) -> T::Native` asserts `i < self.len()` and then reads unchecked. "This method does not check for nulls and the value is arbitrary if `is_null` returns true for the index." `value_unchecked` is `unsafe` (<https://github.com/apache/arrow-rs/blob/60.2.0/arrow-array/src/array/primitive_array.rs>).
- `GenericByteArray::value(i) -> &str` asserts the bound, reads two offsets and builds a slice into the shared data buffer. The result borrows from the array, so nothing is allocated, but an owned `String` needs a copy (<https://github.com/apache/arrow-rs/blob/60.2.0/arrow-array/src/array/byte_array.rs>).
- `GenericByteViewArray::value(i)` reads a 16-byte view, branches on length, and for long values indexes a list of buffers (<https://github.com/apache/arrow-rs/blob/60.2.0/arrow-array/src/array/byte_view_array.rs>).
- `GenericListArray::value(i) -> ArrayRef` returns `self.values.slice(start, end - start)`: a new `Arc<dyn Array>` on every call (<https://github.com/apache/arrow-rs/blob/60.2.0/arrow-array/src/array/list_array.rs>).
- `StructArray::column(pos) -> &ArrayRef` gives a child that needs its own downcast. Lookup by name is a linear scan: `Fields::find` is `self.0.iter().enumerate().find(|(_, b)| b.name() == name)`, and `RecordBatch::column_by_name` and `Schema::index_of` go through it (<https://github.com/apache/arrow-rs/blob/60.2.0/arrow-schema/src/fields.rs>).
- Nulls are a separate read: `NullBuffer::is_valid(idx)` tests one bit and panics if `idx >= self.len()` (<https://github.com/apache/arrow-rs/blob/60.2.0/arrow-buffer/src/buffer/null.rs>).

Reading k members of one row therefore costs k column lookups, k downcasts unless the typed column references are cached, k null tests and k bounds-checked reads, across at least k separate memory regions (more for strings: bitmap, offsets, data). The library points users the other way: "the optimized kernels in `arrow_compute` are likely the easiest and fastest way to work with this data", and Arrow "relies heavily on LLVM auto-vectorisation" (byte-view source and crate README above).

### Validity bitmaps

- Format: one bit per slot, set means valid, least-significant-bit numbering; "Arrays having a 0 null count may choose to not allocate the validity bitmap" (<https://arrow.apache.org/docs/format/Columnar.html>).
- arrow-rs: `NullBuffer { buffer: BooleanBuffer, null_count: usize }`, optional per array; "it is more efficient to not set the null buffer if it is known to be all valid" (null-buffer source above).
- "A struct array has its own validity bitmap that is independent of its child arrays' validity bitmaps"; a child slot is valid only if both bits are set (format page).
- A null slot still occupies its value slot, with unspecified but defined content (array source above).

### Immutability and builders

- Neither the format page nor the arrow-rs files read state "arrays are immutable" in those words. The format "provides analytical performance and data locality guarantees in exchange for comparatively more expensive mutation operations" and says "issues such as coordinating mutation of data structures are left to be handled by implementations" (format page).
- In arrow-rs, arrays expose no value setters. `Buffer` is "A contiguous memory region that can be shared with other buffers and across thread boundaries" and "can be sliced and cloned without copying the underlying data" (<https://github.com/apache/arrow-rs/blob/60.2.0/arrow-buffer/src/buffer/immutable.rs>).
- In-place change is possible only when buffers are unshared: `unary_mut` returns `Err(self)` otherwise, and `into_builder` likewise (<https://docs.rs/arrow-array/latest/arrow_array/array/struct.PrimitiveArray.html>).
- Arrays are built with `PrimitiveBuilder`, `StringBuilder`, `ListBuilder` and similar (`append_value`, `append_null`, `finish`), or from a `Vec` without copying (<https://github.com/apache/arrow-rs/blob/60.2.0/arrow-array/src/builder/mod.rs>).
- `MutableBuffer` rounds capacity up to a multiple of 64 bytes and aligns allocations to `ALIGNMENT`, which is 128 on x86_64 and 64 on aarch64 (<https://github.com/apache/arrow-rs/blob/60.2.0/arrow-buffer/src/buffer/mutable.rs>, <https://github.com/apache/arrow-rs/blob/60.2.0/arrow-buffer/src/alloc/alignment.rs>). The format suggests "64-byte alignment and padding".
- Slices of arrays and `RecordBatch::slice` are zero-copy (byte-array source above; <https://github.com/apache/arrow-rs/blob/60.2.0/arrow-array/src/record_batch.rs>).

### Data types that matter

| PostgreSQL | Arrow type | Fit |
|---|---|---|
| `text`, `varchar` | `Utf8` (32-bit offsets), `LargeUtf8` (64-bit), `Utf8View` | Direct. "A single Utf8 array can store up to `i32::MAX` bytes of string data in total." |
| `numeric` | `Decimal128(p, s)`, `Decimal256(p, s)` | Lossy; see below |
| `timestamptz` | `Timestamp(Microsecond, Some(tz))` | Same unit; no infinities |
| `json`, `jsonb` | `Utf8`, optionally tagged `arrow.json` | Text only |
| arrays, composites | `List`, `Struct` | Direct for supported element types |

- **Decimal.** `DECIMAL128_MAX_PRECISION` is 38 and `DECIMAL256_MAX_PRECISION` is 76; `Decimal32` and `Decimal64` allow 9 and 18 (<https://github.com/apache/arrow-rs/blob/60.2.0/arrow-schema/src/datatype.rs>). Precision and scale are part of the column type, so every value in a column shares one scale.
- **PostgreSQL `numeric`.** Range "up to 131072 digits before the decimal point; up to 16383 digits after the decimal point"; an unconstrained column "will not coerce input values to any particular scale"; and `NaN`, `Infinity` and `-Infinity` are values (<https://www.postgresql.org/docs/18/datatype-numeric.html>).
- The ADBC PostgreSQL driver draws the conclusion: "NUMERIC types are read as the string representation of the value, because the PostgreSQL NUMERIC type cannot be losslessly converted to the Arrow decimal types" (<https://github.com/apache/arrow-adbc/blob/main/docs/source/driver/postgresql.rst>).
- **Timestamp.** A signed 64-bit count since the Unix epoch. With a non-empty time zone the values are instants and "can be compared and ordered directly"; "It is not possible to interpret an unset or empty timezone as the same as "UTC"". Without the `chrono-tz` feature only fixed offsets parse (<https://docs.rs/arrow-schema/latest/arrow_schema/enum.DataType.html>).
- PostgreSQL `timestamptz` is 8 bytes, 4713 BC to 294276 AD at 1 microsecond, and accepts `infinity` and `-infinity` (<https://www.postgresql.org/docs/18/datatype-datetime.html>). Arrow has no slot for the two special values.
- **`Utf8View`.** "Each view is a `u128` value"; "Strings with length <= 12 ... are stored directly in the view"; longer ones keep a 4-byte prefix, a buffer index and an offset. Offsets may be "out of order, non continuous and overlapping" (byte-view source above).
- **`Struct` and `List`.** One child array per struct field; a list is an offsets buffer over one child array (format page).
- **Dictionary.** A `keys` array of indexes into a `values` array, "mostly used to represent strings or a limited set of primitive types as integers" (<https://github.com/apache/arrow-rs/blob/60.2.0/arrow-array/src/array/dictionary_array.rs>).

### The `arrow-row` row format

- "A comparable row-oriented representation of a collection of `Array`." Rows "are normalized for sorting, and can therefore be very efficiently compared, using `memcmp` under the hood", which "makes the row format ideal for implementing efficient multi-column sorting, grouping, aggregation, windowing and more" (<https://github.com/apache/arrow-rs/blob/60.2.0/arrow-row/src/lib.rs>).
- `Row<'a>` exposes only `owned()` and `data() -> &'a [u8]`. Values come back through `RowConverter::convert_rows`, as columns. "Rows must be generated by the same RowConverter for the comparison to be meaningful", and dictionaries are flattened on the way in.
- It is a key encoding for sorts and groupings, not a record layout with member access.
- The post that introduced it says a comparator over columns "performs a large number of unpredictable conditional branches" and "a large number of reads of memory at unpredictable locations", uses "dynamic dispatch", and that the row-format sort is "more than 3x faster than an alternate comparator based approach" (<https://arrow.apache.org/blog/2022/11/07/multi-column-sorts-in-arrow-rust-part-1/>, 2022-11-07). This is the Arrow project's own account of row-wise work across several columns.

## 2. PostgreSQL to Arrow in Rust

| Path | Version | What it is | Maturity and limits |
|---|---|---|---|
| ADBC PostgreSQL driver | ADBC Libraries 25 (2026-10-21) | C/C++ driver that "wraps libpq" and "executes queries with COPY for best performance" | Badge "Status: Stable". Not Rust. |
| `adbc_core`, `adbc_driver_manager` | 0.25.0 (2026-10-26) | Rust traits plus a manager that loads C drivers by `dlopen` or static link | Synchronous. The repository's `rust/driver` holds only a `dummy` driver. |
| ConnectorX | 0.4.6 (2026-09-18) | Rust core for bulk loads; Postgres through the blocking `postgres` crate and `r2d2` | Protocols: binary COPY, CSV COPY, cursor. Partitioned, parallel, issues extra `LIMIT 0` and `COUNT` queries. |
| `connector_arrow` | 0.13.0 (2026-11-05) | "A flexible database client that converts data into Apache Arrow format" over `postgres`, `rusqlite`, `duckdb` | Reader "implements `Iterator<Item = Result<RecordBatch, _>>`". Blocking. |
| `datafusion-table-providers` | 0.15.1 (2026-10-29) | DataFusion `TableProvider` over `tokio-postgres` and `bb8` | `rows_to_arrow(rows: &[Row], projected_schema: &Option<SchemaRef>) -> Result<RecordBatch>` on `main`. Pulls in DataFusion. |
| `pgpq` | 0.12.0 (2026-08-15) | "Encode Apache Arrow `RecordBatch`es to Postgres' native binary format" | Arrow to PostgreSQL only. |
| `arrow-pg` | 0.16.0 (2026-10-20) | "Arrow data mapping and encoding/decoding for Postgres" for pgwire servers | Arrow to PostgreSQL wire. |
| `rs-pgcopy2rbat` | 0.1.0 (2026-11-05) | "Convert PostgreSQL binary COPY to Arrow RecordBatch" | 27 recent downloads; not examined. |

Details that bear on type fidelity:

- ADBC maps `NUMERIC` to utf8, `JSON` and `JSONB` to utf8 with the `arrow.json` extension, `TIMESTAMP WITH TIME ZONE` to `timestamp[unit, UTC]`, and unknown types to binary holding "the raw bytes as provided by the PostgreSQL wire protocol" (driver page above). `Statement::execute(&mut self) -> Result<Box<dyn RecordBatchReader + Send + 'static>>` (<https://github.com/apache/arrow-adbc/blob/main/rust/core/src/sync.rs>).
- ConnectorX routes `NUMERIC` through `rust_decimal::Decimal` (<https://github.com/sfu-db/connector-x/blob/main/connectorx/src/transports/postgres_arrow.rs>); its documentation says NUMERIC "cannot support precision larger than 28" (<https://sfu-db.github.io/connector-x/databases/postgres.html>).
- The DataFusion provider decodes `NUMERIC` to `Decimal128(38, scale)` and has explicit errors for a value that "overflows 128 bits" or "has more decimal places than the column scale"; `JSON` and `JSONB` become `Utf8` (<https://github.com/datafusion-contrib/datafusion-table-providers/blob/main/crates/postgres/src/arrow_sql_gen/mod.rs>).
- Each path reads row-shaped input, COPY tuples or decoded `Row`s, and transposes it through builders. tokio-postgres's own COPY reader is row-oriented too: `BinaryCopyOutStream` is "A stream of rows deserialized from the PostgreSQL binary copy format" (<https://docs.rs/tokio-postgres/latest/tokio_postgres/binary_copy/index.html>).

**Does any Rust driver or ORM return Arrow natively?**

- Not for PostgreSQL. sqlx 0.9.1, tokio-postgres 0.7.19, Diesel 2.4.0, diesel-async 0.10.0, Toasty 0.11.0, Welds 0.5.4, ormlite 0.25.0 and rbatis 4.9.11 have no Arrow feature flag (crates.io feature lists).
- Columnar engines do. duckdb 1.20001.0 has `Statement::query_arrow` and a lazy `stream_arrow` (<https://docs.rs/duckdb/latest/duckdb/struct.Statement.html>). ADBC drivers return Arrow by definition.
- SeaORM 2.0.4 is the one ORM with Arrow support, and it is a conversion over materialised models, not its internal layout (section 5).

## 3. Columnar layout for application objects

### Evidence on the layout trade-off

- **PAX (Ailamaki, DeWitt, Hill, Skounakis, VLDB 2001).** Comparing row pages (NSM) with fully decomposed columns (DSM): "DSM's performance is very sensitive to the number of attributes used in the query. When the query involves one or two attributes from R, DSM actually performs well because the record reconstruction cost is low. However, as the number of attributes involved increases, DSM's performance deteriorates rapidly" (<https://www.vldb.org/conf/2001/P169.pdf>). DSM there joins sub-relations on a surrogate key; positional in-memory columns avoid the join but not the separate memory access per column.
- **Harizopoulos, Liang, Abadi, Madden (VLDB 2006).** "We expect queries that select increasingly more attributes, up to the entire tuple, to exhibit a convergence in the performance of column and row stores." Their measured crossover: the column store "starts performing worse than the row store ... when selecting more than 85% of a tuple's size". They also report "some conditions (low selectivity, narrow tuples) where row stores outperform column stores" (<https://www.vldb.org/conf/2006/p487-harizopoulos.pdf>). These are disk-based scans.
- **Abadi, Madden, Hachem (SIGMOD 2008).** Column stores win on analytical workloads, but "most database output standards (e.g., ODBC and JDBC) access database results entity-at-a-time (not column-at-a-time). Thus, at some point in most query plans, data from multiple columns must be combined together into 'rows' of information about an entity. Consequently, this join-like materialization of tuples (also called 'tuple construction') is an extremely common operation in a column store" (<https://www.cs.umd.edu/~abadi/papers/abadi-sigmod08.pdf>).
- **Intel, "Memory Layout Transformations" (updated 2019-03-26).** Struct-of-arrays "helps the compiler vectorize loops that iterate over the array", but "The SOA form does come at the cost of reducing locality between accesses to multiple fields" (<https://www.intel.com/content/www/us/en/developer/articles/technical/memory-layout-transformations.html>).
- **Arrow format.** Its stated features are "Data adjacency for sequential access (scans)", "O(1) (constant-time) random access" and "SIMD and vectorization-friendly" (format page above).
- **`columnar` crate.** "Columnar containers may remove locality. Containers for `(S, T)` store `S` and `T` separately, and if you wanted to operate on both of them at the same time, you would need to perform two memory accesses rather than one" (<https://github.com/frankmcsherry/columnar/blob/master/README.md>).
- **soa-rs.** "SoA is most appropriate when either sequential access is the common access pattern" or "you are frequently accessing or modifying only a subset of the fields" (<https://github.com/tim-harding/soa-rs/blob/main/README.md>).
- **Polars 0.55.2.** `DataFrame::get_row`: "Use of this is discouraged as it will likely be slow"; `get`: "Beware this is slow" (<https://docs.rs/polars/latest/polars/frame/struct.DataFrame.html>).

The sources agree on direction: columns win when a pass touches few members of many records, and the advantage shrinks to nothing or reverses as one access touches most members of one record.

### Rust struct-of-arrays crates

**soa_derive 0.14.0** (2025-03-19) turns a derive on the struct into a container with one `Vec` per field (<https://github.com/lumol-org/soa-derive/blob/master/README.md>):

```rust
pub struct CheeseVec {
    pub smell: Vec<f64>,
    pub color: Vec<(f64, f64, f64)>,
    pub with_mushrooms: Vec<bool>,
    pub name: Vec<String>,
}
```

- It also generates `CheeseSlice`, `CheeseSliceMut`, `CheeseRef` and `CheeseRefMut`, "corresponding respectivly to `&[Cheese]`, `&mut [Cheese]`, `&Cheese` and `&mut Cheese`", plus `CheesePtr` and `CheesePtrMut`.
- Iterating yields a `CheeseRef`, a struct of references: "when iterating over a CheeseVec, we load all members from memory in a CheeseRef".

**soa-rs 1.0.1** (2026-07-27) has one generic `Soa<T>` with a single allocation; the derive generates `FooRef` and per-field slice getters. `tuple.idx(3)` returns `TupleRef(&7, &8)`. The README notes that `push` and `pop` "are usually slower than for `Vec` since the memory for each field is far apart".

**columnar 0.13.3** (2026-10-29) derives containers for product, sum and list types, backed by "only a small number of Rust allocations" of primitive types that convert to and from `&[u8]` without copying. Access returns generated reference types such as `GroupReference`.

Adoption is small: crates.io reports about 114,000 recent downloads for soa_derive, 158,000 for columnar and 6,600 for soa-rs.

### ECS archetype storage as precedent

- hecs 0.11.2 "internally tracks groups of entities which all have the same components. Each group has a dense, contiguous array for each type of component"; "This is effectively a columnar database". It adds that "ECS may be overkill for games that don't call for batch processing of entities" (<https://github.com/Ralith/hecs/blob/master/README.md>).
- bevy_ecs 0.20.1: a `Table` is "A column-oriented structure-of-arrays based storage for Components of entities in a World". `StorageType::Table` "Provides fast and cache-friendly iteration, but slower addition and removal of components", while sparse sets are "optimized for random lookup and regular insertion/removal of components" (<https://docs.rs/bevy_ecs/latest/bevy_ecs/storage/index.html>, <https://docs.rs/bevy_ecs/latest/bevy_ecs/component/enum.StorageType.html>).
- The column unit is the component type, not the field. Each column stores whole component structs, so `world.get::<&T>(entity)` is a real `&T`, and a query over several components yields a tuple of references such as `(&mut i32, &bool)` (hecs README example). An ECS table whose only component is the entity struct is one `Vec<T>` per type.

### Can a columnar store hand out `&T` without materialising it?

No. Three sourced reasons:

- `Deref` must return a reference: `fn deref(&self) -> &Self::Target` (<https://doc.rust-lang.org/std/ops/trait.Deref.html>).
- "A reference or `Box<T>` must be aligned and non-null, it cannot be dangling, and it must point to a valid value", and a reference is dangling "if not all of the bytes it points to are part of the same live allocation" (<https://doc.rust-lang.org/reference/behavior-considered-undefined.html>). A `T` whose fields sit in separate column buffers does not exist as contiguous bytes.
- The crates say so. soa_derive "can not implement `Deref<Target=CheeseSlice>`, because `Deref` is required to return a reference, and `CheeseSlice` is not a reference. The same applies to `Index` and `IndexMut` trait, that can not return `CheeseRef/CheeseRefMut`." The columnar README: "A container for `(S, T)` provides access to elements using a type `(&S, &T)`, rather than through a `&(S, T)` ... This can make the resulting types inoperable for many use cases (for example, as keys in a map)."

Ownership adds a fourth, as an inference from the APIs: a plain struct with a `String` field owns its heap buffer, while an Arrow string column yields `&str` borrowed from the column, so building the struct allocates and copies every string again.

A columnar store that must still give `&T` to a user-written struct therefore has to build the `T` somewhere: eagerly per page (the columns become a second copy), lazily per entity behind a cache slot, or per access into a temporary. The alternative is to drop `&T` and expose a generated view type.

### What row views over columnar data look like

| Shape | Examples |
|---|---|
| Generated struct of references | soa_derive `CheeseRef<'a>`, soa-rs `FooRef`, columnar `GroupReference` |
| Tuple of references | ECS queries: `(&A, &B)` |
| Accessor per column plus an index | arrow-rs `value(i)`, `ArrayAccessor`, `ArrayIter` yielding `Option` |
| Dynamic row of tagged values | Polars `Row<'_>` and `Vec<AnyValue>`, documented as slow |
| Copy out into owned structs | arrow_convert 0.12.1, serde_arrow 0.15.1, SeaORM `from_arrow` |
| Opaque row bytes | `arrow-row` |

arrow_convert is explicit about the copy: "Deserialization performs a copy from arrow to the destination", and "In-place deserialization is theoretically possible but currently not supported" (<https://docs.rs/arrow_convert/latest/arrow_convert/>).

## 4. Compact row-oriented building blocks

All sizes are for a 64-bit target.

### Strings

| Type | Handle bytes | Inline capacity | Clone | Source |
|---|---|---|---|---|
| `String` | 24 | 0 | Copies | Measured |
| `Box<str>` | 16 | 0 | Copies | Measured |
| `Arc<str>` | 16, plus a 16-byte header in the allocation | 0 | Reference count | Measured; `ArcInner` holds `strong` and `weak` |
| `&str` | 16 | n/a | Copy | Measured |
| `CompactString` (compact_str 0.10.0) | 24 | 24 | Copies | README |
| `SmolStr` (smol_str 0.3.7) | 24 | 23 | "`Clone` is `O(1)`" | README |
| `EcoString` (ecow 0.3.1) | 16 | 15 | Reference count | README and source |
| Arrow `Utf8View` slot | 16 per value | 12 | n/a | Format |
| Arrow `Utf8` slot | 4 per value plus bytes | n/a | n/a | Format |

- `ArcInner` is `{ strong, weak, data }` (<https://github.com/rust-lang/rust/blob/stable/library/alloc/src/sync.rs>).
- compact_str: "`size_of::<CompactString>() == size_of::<String>()`", "Stores up to 24 bytes on the stack", and "`size_of::<CompactString>() == size_of::<Option<CompactString>>()`" (<https://github.com/ParkMyCar/compact_str/blob/main/compact_str/README.md>).
- smol_str: "`size_of::<SmolStr>() == 24`", stack-allocated "Up to 23 bytes long", and "Unlike `String`, however, `SmolStr` is immutable" (<https://github.com/rust-lang/rust-analyzer/blob/master/lib/smol_str/README.md>). postgres-types 0.2.15 lists `smol_str::SmolStr` among its `FromSql` types (<https://docs.rs/postgres-types/latest/postgres_types/trait.FromSql.html>).
- ecow: `EcoString` "takes up 16 bytes of space. It has 15 bytes of inline storage and starting from 16 bytes it becomes an `EcoVec<u8>`"; the counter is atomic, so it is `Send` and `Sync` (<https://github.com/typst/ecow/blob/main/src/string.rs>).

### Decimals and PostgreSQL `numeric`

| Type | Version | Representation | Inline bytes | Finite range | `NaN`, `±Infinity` |
|---|---|---|---|---|---|
| `rust_decimal::Decimal` | 1.43.0 | Four `u32`: 96-bit mantissa, scale 0 to 28, sign | 16 (computed) | About 28 digits | No; decoding them is an error |
| `bigdecimal::BigDecimal` | 0.4.11 | `BigInt` plus `i64` scale | 40 plus heap digits | Arbitrary | No |
| fastnum `D128`, `D256`, ... | 0.7.5 | N-bit unsigned integer plus a 64-bit control block | 24, 40, ... (computed) | Fixed per type | Yes |
| Arrow `Decimal128` / `Decimal256` | 60.2.0 | `i128` / `i256`, scale on the column | 16 / 32 | 38 / 76 digits | No |
| Diesel `PgNumeric` | 2.4.0 | `Positive`/`Negative { weight, scale, digits: Vec<i16> }`, `NaN` | Not measured | Arbitrary | `NaN` only |
| Text (`Box<str>`) | n/a | The server's text form | 16 plus bytes | Everything | Yes |

- rust_decimal: values are "m / 10^e, where m is an integer such that -2^96 < m < 2^96, and e is an integer between 0 and 28 inclusive" (<https://github.com/paupino/rust-decimal/blob/master/src/decimal.rs>). Its PostgreSQL decoder returns a conversion error for `NaN`, `Infinity` and `-Infinity`, and `ExceedsMaximumPossibleValue` out of range (<https://github.com/paupino/rust-decimal/blob/master/src/postgres/driver.rs>).
- bigdecimal: `pub struct BigDecimal { int_val: BigInt, scale: i64 }` (<https://github.com/akubera/bigdecimal-rs/blob/trunk/src/lib.rs>). `(BigInt, i64)` measured 40 bytes with num-bigint 0.4.8. sqlx: "`BigDecimal` should be able to decode any `NUMERIC` value except `NaN`, for which it has no representation", and "`NUMERIC` can actually represent every possible value of `rust_decimal::Decimal`, but not the other way around" (<https://docs.rs/sqlx/latest/sqlx/postgres/types/index.html>).
- fastnum describes itself as "Fixed-size decimal numbers": "an N-bit big unsigned integer, paired with a 64-bit signaling block", supporting "`±0`, `±Infinity` and `NaN`", with "Precision is arbitrary but fixed". It has `sqlx`, `diesel` and `tokio-postgres` features (<https://github.com/neogenie/fastnum/blob/master/README.md>).
- Diesel's `PgNumeric` is "closely mirroring the PG wire protocol representation", with digits "stored in base 10000", and has no infinity variant (<https://docs.rs/diesel/latest/diesel/pg/data_types/enum.PgNumeric.html>).
- postgres-types 0.2.15 has no `NUMERIC` mapping in its own tables; decimal crates supply it through their features.

No off-the-shelf decimal value type surveyed represents every PostgreSQL `numeric`. `BigDecimal` covers every finite value; the three special values need an enum around it, or the text or wire form.

### Timestamps

| Type | Version | Bytes | `Option` bytes | Range |
|---|---|---|---|---|
| `chrono::DateTime<Utc>` | 0.4.45 | 12 | 12 | About 262,145 BCE to 262,143 CE |
| `time::OffsetDateTime` | 0.3.55 | 16 | 16 | ±9999 years; ±999,999 with `large-dates` |
| `time::UtcDateTime` | 0.3.55 | 12 | 12 | Same |
| `jiff::Timestamp` | 0.2.43 | 16 | 24 | -9999-01-01 to 9999-12-31 |
| `std::time::SystemTime` | std 1.100.1 | 16 | 16 | Platform |
| `i64` microseconds | n/a | 8 | 16 | The PostgreSQL and Arrow physical form |

- All sizes are measured. jiff 1.1.0 was not on the Playground; its `jiff-core` timestamp holds `second: i64, nanosecond: i32`, and a test in the `jiff` crate asserts `size_of::<Timestamp>() == 16` (<https://github.com/BurntSushi/jiff/blob/master/crates/jiff-core/src/timestamp.rs>, <https://github.com/BurntSushi/jiff/blob/master/crates/jiff/src/timestamp.rs>).
- Ranges are from source: chrono's `NaiveDate` (<https://github.com/chronotope/chrono/blob/main/src/naive/date/mod.rs>), time's `Date` (<https://github.com/time-rs/time/blob/main/time/src/date.rs>) and jiff's `Timestamp::MIN` and `MAX`.
- None represents PostgreSQL's `infinity` and `-infinity`; jiff and default-feature time stop at year 9999, and chrono stops short of 294276 AD.
- postgres-types 0.2.15 maps `TIMESTAMP WITH TIME ZONE` to `chrono::DateTime<Utc>`, `time::OffsetDateTime`, `time::UtcDateTime`, `jiff::Timestamp` and `SystemTime` (page above).

### `Option<T>` niche optimisation

The guarantee covers `Box<U>`, `&U`, `&mut U`, function pointers, `num::NonZero*`, `ptr::NonNull<U>` and `#[repr(transparent)]` wrappers of those (<https://doc.rust-lang.org/std/option/index.html>). Everything else is an observation, measured here:

| `T` | `T` bytes | `Option<T>` bytes |
|---|---|---|
| `i32` | 4 | 8 |
| `i64`, `f64` | 8 | 16 |
| `i128` | 16 | 32 |
| `bool` | 1 | 1 |
| `uuid::Uuid` | 16 | 17 |
| `String`, `Vec<u8>` | 24 | 24 |
| `Box<str>`, `Arc<str>` | 16 | 16 |
| `chrono::DateTime<Utc>`, `time::OffsetDateTime` | 12, 16 | 12, 16 |
| `jiff::Timestamp` | 16 | 24 |
| `serde_json::Value` | 32 | 32 |

Nullable integers and floats double in a plain struct, where a validity bitmap costs one bit.

### Arenas and one `Vec<T>` per type

- bumpalo 3.20.4 (2026-11-13) is "well-suited for phase-oriented allocations", "a group of objects that will all be allocated during the same program phase, used, and then can all be deallocated together as a group". Its stated limits: "there is no general way to deallocate individual objects", and "allocated objects' `Drop` implementations are not invoked" unless wrapped in `bumpalo::boxed::Box` (<https://github.com/fitzgen/bumpalo/blob/main/README.md>).
- Its `collections::Vec` and `String` allocate in the arena and "cannot outlive its backing arena". `Bump` is `Send` but holds `Cell`s, and "the returned references to allocations borrow the `Bump` and therefore prevent sending the `Bump` across threads until the borrows end" (<https://github.com/fitzgen/bumpalo/blob/main/src/lib.rs>).
- Arena references are lifetime-bound, which collides with the `'static` bound of `tokio::spawn` recorded in [file 03](03-immutable-graph-edit-and-dynamic-apis.md), section 6. Holding the arena and its references in one value needs a self-referential helper or index handles (inference).
- A user-written struct with `String` fields cannot use arena strings; each string is a global-allocator allocation unless the field type changes (inference).
- One `Vec<T>` per entity type per page keeps whole records contiguous, makes `&T` simply `&vec[i]`, and costs one allocation per type plus each record's out-of-line data. It is the ECS table shape from section 3 with the entity as the only component (inference).

### Dynamic values

| Type | Version | Bytes | Notes |
|---|---|---|---|
| `serde_json::Value` | 1.0.154 | 32 (measured) | `Number` 16 and `Map` 24, consistent with default features |
| `Box<RawValue>` | 1.0.154 | 16 (measured) | Unparsed JSON text |
| Own enum, `Box<str>` and `Box<[T]>` payloads | n/a | 24 (measured) | `Option` also 24 |
| Own enum, `Arc<String>` and `Arc<Vec<T>>` payloads | n/a | 16 (measured) | `Option` also 16; shares subtrees |
| simd-json `BorrowedValue<'v>` | 0.19.0 | 24 (source comment) | Borrows strings from the input buffer |
| ijson `IValue` | 0.1.7 | 8 | "guaranteed to be pointer-sized and has a niche" |

- simd-json: `Static(StaticNode) | String(Cow<'value, str>) | Array(Box<Vec<Value>>) | Object(Box<Object>)` (<https://github.com/simd-lite/simd-json/blob/main/src/value/borrowed.rs>).
- ijson "will typically use half as much memory as `serde-json` when deserializing a value" (<https://github.com/Diggsey/ijson/blob/master/README.md>).
- sonic-rs 0.5.12 "uses a memory arena for the whole document" and offers `LazyValue`, "a wrapper of a raw valid JSON slice" (<https://github.com/cloudwego/sonic-rs/blob/main/README.md>).
- Fidelity limits of `serde_json::Value`, and the library-owned `Value` enums that avoid them, are in [file 03](03-immutable-graph-edit-and-dynamic-apis.md), section 4.

## 5. Arrow as a delivery format rather than the internal layout

### IPC and Flight

- `arrow-ipc` 60.2.0 implements the IPC streaming format (`StreamWriter`, `StreamReader`) and file format (`FileWriter`, `FileReader`) (<https://github.com/apache/arrow-rs/blob/60.2.0/arrow-ipc/src/lib.rs>).
- Flight is "an RPC framework for high-performance data services based on Arrow data", "built on top of gRPC and the IPC format". A client calls `GetFlightInfo`, receives endpoints carrying tickets, and calls `DoGet` for "a stream of Arrow record batches" (<https://arrow.apache.org/docs/format/Flight.html>).
- `arrow-flight` 60.2.0 is "a Rust implementation of the Flight.proto gRPC protocol" built on tonic, with Flight SQL behind the `flight-sql` feature (<https://github.com/apache/arrow-rs/blob/60.2.0/arrow-flight/README.md>). It pins `tonic =0.14.9` and `tonic-prost =0.14.9` exactly (crates.io), so the application's tonic version is tied to the arrow release.
- A server returns batches with an encoder (<https://github.com/apache/arrow-rs/blob/60.2.0/arrow-flight/src/encode.rs>):

```rust
let flight_data_stream = FlightDataEncoderBuilder::new().build(input_stream);
let response = tonic::Response::new(flight_data_stream);
```

- The input is a `Stream` of `Result<RecordBatch, FlightError>` so that "an error may occur even after several have already been successfully produced". All batches must share one schema. The default target message size is 2,097,152 bytes: "this value would normally be 4MB, but the size calculation is somewhat inexact, so we set it to 2MB".
- ADBC states the positioning this implies: it "is focused on bulk columnar data retrieval and ingestion through an Arrow-based API rather than attempting to replace JDBC/ODBC in all use cases" (<https://github.com/apache/arrow-adbc/blob/main/README.md>).

### Optional record-batch output in existing Rust libraries

**SeaORM 2.0.4** gates Arrow behind `with-arrow` and converts models that are already in memory (SeaORM page above):

```rust
let schema = measurement::Entity::arrow_schema();
let batch = measurement::ActiveModel::to_arrow(&models, &schema)?;
let models = measurement::ActiveModel::from_arrow(&batch)?;
```

- The value conversions live in a separate crate, `sea-orm-arrow` 2.0.0-rc.5, which depends on `arrow ^60` and re-exports it (<https://docs.rs/sea-orm-arrow/latest/sea_orm_arrow/>).
- Its mapping: `Decimal` to `Decimal128(p, s)`, `DateTime<Utc>` to `Timestamp(Microsecond, Some("UTC"))`, `Json` to `Utf8`, `String` to `LargeUtf8`, with per-field overrides such as `arrow_precision` and `arrow_timestamp_unit`.

**duckdb 1.20001.0** puts Arrow on the statement type: `query_arrow<P: Params>(&mut self, params: P) -> Result<Arrow<'_>>` loads the whole result, and `stream_arrow` fetches chunks lazily (duckdb page above).

**connector_arrow 0.13.0**: `stmt.start([])?` returns a reader with `get_schema()` that iterates `RecordBatch`es.

**ADBC**: `Statement::execute` returns a boxed `RecordBatchReader`.

Shapes these share:

- Arrow output is a feature flag or a separate crate, not the default path.
- The result is an iterator or stream of `RecordBatch` with a schema available up front.
- The library re-exports `arrow`, or documents the exact version, because of the major-version coupling in section 1.
- For PostgreSQL the batches are built from rows through builders.

## How the evidence lines up against the situation

This section restates findings against the stated workload. It is a reading aid, not a recommendation, and the points marked as inference in the sections above remain inferences.

Findings that count against Arrow, or per-member columns, as the internal layout:

- The workload is whole-entity and navigational. The layout sources in section 3 put that on the row side of the crossover.
- A handle that dereferences to a plain user struct needs a real `T` in memory, so the columns would be an extra copy or a staging area.
- `numeric` does not fit `Decimal128` or `Decimal256`; the ADBC PostgreSQL driver falls back to strings.
- Per-value access costs a downcast, a null test and a bounds check per member; list access allocates; lookup by member name is a linear scan.
- A new arrow major every three to four months would reach users through any public type that exposes arrow.
- Pages of tens to a few thousand rows give column kernels little to amortise, while per-buffer rounding and alignment are fixed costs. This was not measured.

Findings that count for it:

- Validity bitmaps cost one bit where `Option<i64>` and `Option<f64>` cost eight extra bytes.
- `Utf8View` stores a string in 16 bytes with 12 inline, and longer strings in one shared buffer per column, against 24 bytes and an allocation per `String`.
- Buffers are shareable across threads, reference-counted and sliced without copying, and a page is a fixed number of allocations per column rather than per value (inference).
- A page held as a `RecordBatch` goes to IPC, Flight or an analytics library with no conversion, and the format is stable even though the Rust API is not.
- Dynamic nodes read by member name need no user struct, so a schema plus column lookup serves them without materialising anything (inference).

Intermediate shapes with precedent:

- One `Vec<T>` per entity type: the ECS table shape, contiguous and able to hand out `&T`.
- Row structs with an optional, feature-gated conversion to `RecordBatch`: SeaORM.
- No surveyed library keeps typed entities row-wise and dynamic nodes column-wise over the same result.

## Not verified

- Any performance claim. No benchmark was run; arrow-rs access costs are read from source, and nothing here measures row against columnar access for pages of the stated size.
- Per-array and per-batch memory overhead in arrow-rs for small pages. Only the buffer rounding and alignment constants were read.
- Sizes of `CompactString`, `SmolStr` and `EcoString` beyond what their READMEs state, `Option<SmolStr>` and `Option<EcoString>`, and that cloning a heap `CompactString` copies its bytes.
- Sizes of `rust_decimal::Decimal` (16) and fastnum `D128` and `D256` (24 and 40). They are computed from the field layouts, not measured.
- `size_of::<BigDecimal>()` itself. The 40 bytes is `(BigInt, i64)` with num-bigint 0.4.8; bigdecimal 0.4.11's own num-bigint version was not checked.
- jiff 1.1.0 sizes. `Timestamp` at 16 bytes is asserted by a test in its source; `Option<Timestamp>` at 24 bytes was measured on 0.2.43 only.
- simd-json's `BorrowedValue` size. The 24 bytes is a commented-out assertion in its source.
- The `aarch64` sizes of anything. All measurements are x86_64 Linux.
- Whether rust_decimal's PostgreSQL decoder rounds or rejects a `numeric` with more fractional digits than fit. The source appears to round; this was not tested.
- The cost of the `downcast_ref` type check in arrow-rs access. It was not read or measured.
- The exact year range of Arrow `Timestamp(Microsecond)`. That it has no infinities is an inference from the type being a plain signed 64-bit count.
- ADBC PostgreSQL driver behaviour, its Rust loading path and its performance. Only documentation and trait signatures were read. Its "Stable" status is a README badge.
- connector_arrow's PostgreSQL type mapping for `numeric`, `json` and timestamps, and `rs-pgcopy2rbat` entirely.
- The `rows_to_arrow` signature and numeric handling in datafusion-table-providers were read on `main`, not at the 0.15.1 tag. The same applies to the ConnectorX and ADBC sources cited from `main`.
- Why arrow-rs published 57.3.3, 58.4.2 and 59.3.3 on 2026-11-17.
- Whether SeaORM's `to_arrow` is ever fed directly by a query. Its documentation shows conversion over in-memory `ActiveModel`s only.
- pg_bigdecimal 0.1.5 (last release 2022-09-07), decimal-rs 0.2.0 and dashu 0.6.2 as `numeric` carriers; none was read.
- Transitive dependency counts. They are script estimates, and the `arrow-array` figure omits `ahash` and its dependencies.
- Quotes from pages read through the text-extracting fetch tool are as extracted, not checked against raw page bytes: the Arrow format, FAQ, Versioning, Flight and blog pages, the PostgreSQL manual, the Intel article, the SeaORM and ConnectorX documentation, the Rust std and Reference pages, and every docs.rs page. GitHub-hosted READMEs and source files were read raw.
- That connector_arrow is blocking. This is inferred from its use of the `postgres` crate.
- Flight SQL, Arrow's C Data Interface and the `arrow.json` canonical extension type were not read beyond the mentions cited.
