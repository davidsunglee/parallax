//! The pure dialect layer: each database's answers to the decisions core's
//! `m-dialect` catalog lists. It performs no I/O and names no driver.

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::ops::RangeInclusive;
use std::sync::LazyLock;

use crate::value::NeutralType;

/// One database's answers, declared by the adapter that executes its SQL.
#[derive(Debug, PartialEq, Eq)]
pub struct Dialect {
    name: &'static str,
    quote: char,
    /// The longest identifier the backend keeps whole, in bytes.
    identifier_bytes: usize,
    native_error_code: NativeErrorCode,
    array_cast: ArrayCast,
    null_order: NullOrder,
    /// What a select ends with to take a shared row lock on the rows of the
    /// table source whose alias follows.
    shared_lock: &'static str,
    sequences: NativeSequences,
    /// The native code an exclusion constraint refuses a row under.
    exclusion_violated: &'static str,
}

/// What a dialect's native sequences hold and how a block is reserved from
/// one (`m-dialect` *Native sequences*).
#[derive(Debug, PartialEq, Eq)]
struct NativeSequences {
    /// The values every native sequence can hold, inclusive.
    bounds: (i64, i64),
    /// One statement that advances the sequence its one `?` names, resolved
    /// as written, and reads back its live definition: the block's first
    /// value, then the increment, minimum, maximum, whether it cycles, and
    /// its data type. A name no sequence holds answers no row.
    reservation: &'static str,
    /// The native code a sequence past its bound is refused under.
    exhausted: &'static str,
}

/// Where a dialect's `order by` sorts a null when a term states no
/// placement.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum NullOrder {
    /// As the largest value: last ascending and first descending.
    Largest,
}

/// How a dialect spells the cast of an array parameter to the array of its
/// elements' type.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ArrayCast {
    Postgres,
}

/// Which native code a database reports a failure under, which is what
/// `m-db-error` classifies.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NativeErrorCode {
    Sqlstate,
}

/// `text` as a string literal, each quote doubled.
fn literal(text: &str) -> String {
    format!("'{}'", text.replace('\'', "''"))
}

/// Each dialect's curated keywords, read from core's artifact: a JSON object
/// mapping a dialect identifier to an array of lowercase words.
static RESERVED_WORDS: LazyLock<BTreeMap<&'static str, BTreeSet<&'static str>>> =
    LazyLock::new(|| {
        include_str!("../../../../../core/schemas/dialect-reserved-words.json")
            .split(']')
            .filter_map(|entry| {
                let mut strings = entry.split('"').skip(1).step_by(2);
                strings
                    .next()
                    .map(|dialect| (dialect, strings.collect::<BTreeSet<_>>()))
            })
            .collect()
    });

impl Dialect {
    pub const POSTGRES: Self = Self {
        name: "postgres",
        quote: '"',
        identifier_bytes: 63,
        native_error_code: NativeErrorCode::Sqlstate,
        array_cast: ArrayCast::Postgres,
        null_order: NullOrder::Largest,
        shared_lock: "for share of",
        sequences: NativeSequences {
            bounds: (i64::MIN, i64::MAX),
            reservation: "select pg_catalog.nextval(t0.seqrelid) first_key, \
                t0.seqincrement increment, t0.seqmin minimum, t0.seqmax maximum, \
                t0.seqcycle cycles, pg_catalog.format_type(t0.seqtypid, null) data_type \
                from pg_catalog.pg_sequence t0 where t0.seqrelid = pg_catalog.to_regclass(?)",
            exhausted: "2200H",
        },
        exclusion_violated: "23P01",
    };

    /// A dialect of a backend no adapter speaks, which a test of a
    /// mismatched backend declares.
    #[cfg(test)]
    pub(crate) const UNSPOKEN: Self = Self {
        name: "unspoken",
        ..Self::POSTGRES
    };

    /// The stable identifier a case keys its per-dialect statements by.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        self.name
    }

    #[must_use]
    pub const fn native_error_code(&self) -> NativeErrorCode {
        self.native_error_code
    }

    /// The placeholder of one array parameter of `element` values, cast to
    /// the array of the unmodified type a column of `element` compares in.
    #[must_use]
    pub fn array_parameter(&self, element: NeutralType) -> String {
        let element = match self.array_cast {
            ArrayCast::Postgres => match element {
                NeutralType::Boolean => "boolean",
                NeutralType::Int32 => "int",
                NeutralType::Int64 => "bigint",
                NeutralType::Float32 => "real",
                NeutralType::Float64 => "double precision",
                NeutralType::Numeric(_) => "decimal",
                NeutralType::String => "text",
                NeutralType::Bytes => "bytea",
                NeutralType::Date => "date",
                NeutralType::Time => "time",
                NeutralType::Timestamp => "timestamptz",
                NeutralType::Uuid => "uuid",
            },
        };
        format!("cast(? as {element}[])")
    }

    /// What ends a derived table's select so the planner evaluates the
    /// derived table's own condition before any condition over its rows.
    pub(crate) fn optimizer_fence(&self) -> &'static str {
        match self.array_cast {
            ArrayCast::Postgres => "offset 0",
        }
    }

    /// The document at `segments` into the document `base` holds: each
    /// segment a literal, never a bind, so an expression index over the
    /// same path serves the statement.
    pub(crate) fn document_path(&self, base: &str, segments: &[&str]) -> String {
        match self.array_cast {
            ArrayCast::Postgres => segments.iter().fold(base.to_owned(), |path, segment| {
                format!("{path} -> {}", literal(segment))
            }),
        }
    }

    /// The text at `segments`, which are not empty, into the document
    /// `base` holds: SQL NULL where any segment is missing, a JSON null, or
    /// below a value that is no object.
    pub(crate) fn text_path(&self, base: &str, segments: &[&str]) -> String {
        let (last, leading) = segments.split_last().unwrap_or_else(|| unreachable!());
        match self.array_cast {
            ArrayCast::Postgres => {
                format!(
                    "{} ->> {}",
                    self.document_path(base, leading),
                    literal(last)
                )
            }
        }
    }

    /// `text`, a document's extracted text, as a value of `neutral_type`
    /// compares: itself where that type compares as text, and otherwise
    /// cast to the type it compares in.
    pub(crate) fn typed_cast(&self, text: &str, neutral_type: NeutralType) -> String {
        let target = match self.array_cast {
            ArrayCast::Postgres => match neutral_type {
                NeutralType::Boolean => Cow::Borrowed("boolean"),
                NeutralType::Int32 | NeutralType::Int64 => Cow::Borrowed("bigint"),
                NeutralType::Float32 => Cow::Borrowed("real"),
                NeutralType::Float64 => Cow::Borrowed("double precision"),
                NeutralType::Numeric(numeric) => Cow::Owned(format!(
                    "decimal({}, {})",
                    numeric.precision(),
                    numeric.scale()
                )),
                NeutralType::String
                | NeutralType::Bytes
                | NeutralType::Date
                | NeutralType::Time
                | NeutralType::Timestamp
                | NeutralType::Uuid => return text.to_owned(),
            },
        };
        format!("cast({text} as {target})")
    }

    /// The array `document` holds, or an empty one where it holds anything
    /// else, and the kind and the empty array its two `?`s bind.
    pub(crate) fn array_guard(&self, document: &str) -> (String, [&'static str; 2]) {
        match self.array_cast {
            ArrayCast::Postgres => (
                format!(
                    "case when jsonb_typeof({document}) = ? then {document} else cast(? as jsonb) \
                     end"
                ),
                ["array", "[]"],
            ),
        }
    }

    /// The relation of the elements of the array `array` holds.
    pub(crate) fn array_elements(&self, array: &str) -> String {
        match self.array_cast {
            ArrayCast::Postgres => format!("jsonb_array_elements({array})"),
        }
    }

    /// Whether the array `document` holds contains the document its `?`
    /// binds: unknown where it holds none.
    pub(crate) fn containment(&self, document: &str) -> String {
        format!("{document} @> {}", self.document_parameter())
    }

    /// Whether `document` holds an object, never unknown, and the kind its
    /// `?` binds.
    pub(crate) fn object_presence(&self, document: &str) -> (String, &'static str) {
        match self.array_cast {
            ArrayCast::Postgres => (
                format!("coalesce(jsonb_typeof({document}) = ?, false)"),
                "object",
            ),
        }
    }

    /// The scalar an unnested element `value` holds where its JSON kind is
    /// `kind`, its text as a value of `cast` compares where it names one,
    /// and otherwise SQL NULL; with the kind and the empty path its two
    /// `?`s bind.
    pub(crate) fn scalar_element(
        &self,
        value: &str,
        kind: &'static str,
        cast: Option<NeutralType>,
    ) -> (String, [&'static str; 2]) {
        match self.array_cast {
            ArrayCast::Postgres => {
                let text = format!("{value} #>> ?");
                let projection = cast.map_or_else(
                    || text.clone(),
                    |neutral_type| self.typed_cast(&text, neutral_type),
                );
                (
                    format!("case when jsonb_typeof({value}) = ? then {projection} end"),
                    [kind, "{}"],
                )
            }
        }
    }

    /// The placeholder of one array parameter of documents, cast to the
    /// array of the type a structured column is declared in.
    #[must_use]
    pub fn document_array_parameter(&self) -> String {
        match self.array_cast {
            ArrayCast::Postgres => "cast(? as jsonb[])".to_owned(),
        }
    }

    /// A null cast to the type a column of `neutral_type` is declared in,
    /// a string column at most `max_length` characters long where one is
    /// given: what a branch of a union projects for a column its table does
    /// not store, so the union's column takes a type of its own.
    pub(crate) fn typed_null(&self, neutral_type: NeutralType, max_length: Option<u32>) -> String {
        let target = match self.array_cast {
            ArrayCast::Postgres => match (neutral_type, max_length) {
                (NeutralType::Boolean, _) => Cow::Borrowed("boolean"),
                (NeutralType::Int32, _) => Cow::Borrowed("int"),
                (NeutralType::Int64, _) => Cow::Borrowed("bigint"),
                (NeutralType::Float32, _) => Cow::Borrowed("real"),
                (NeutralType::Float64, _) => Cow::Borrowed("double precision"),
                (NeutralType::Numeric(numeric), _) => Cow::Owned(format!(
                    "decimal({}, {})",
                    numeric.precision(),
                    numeric.scale()
                )),
                (NeutralType::String, Some(length)) => Cow::Owned(format!("varchar({length})")),
                (NeutralType::String, None) => Cow::Borrowed("text"),
                (NeutralType::Bytes, _) => Cow::Borrowed("bytea"),
                (NeutralType::Date, _) => Cow::Borrowed("date"),
                (NeutralType::Time, _) => Cow::Borrowed("time"),
                (NeutralType::Timestamp, _) => Cow::Borrowed("timestamptz"),
                (NeutralType::Uuid, _) => Cow::Borrowed("uuid"),
            },
        };
        format!("cast(null as {target})")
    }

    /// The expression an update assigns a shared structured column: the
    /// stored document `column` holds merged with the object of assigned
    /// fields `object` reads, the keys `removed` reads removed first where
    /// a nullable field is assigned, since a merge never removes a key.
    pub(crate) fn document_merge(
        &self,
        column: &str,
        removed: Option<&str>,
        object: &str,
    ) -> String {
        match (self.array_cast, removed) {
            (ArrayCast::Postgres, None) => format!("{column} || {object}"),
            (ArrayCast::Postgres, Some(removed)) => format!("({column} - {removed}) || {object}"),
        }
    }

    /// The placeholder of one document parameter where an expression reads
    /// it as a document rather than storing it in a structured column.
    pub(crate) fn document_parameter(&self) -> &'static str {
        match self.array_cast {
            ArrayCast::Postgres => "cast(? as jsonb)",
        }
    }

    /// A null cast to the type a structured column is declared in: what a
    /// branch of a union projects for a document column its table does not
    /// store.
    pub(crate) fn document_null(&self) -> String {
        match self.array_cast {
            ArrayCast::Postgres => "cast(null as jsonb)".to_owned(),
        }
    }

    /// The Boolean result envelope holding `boolean`: what a scalar
    /// subquery selects where it must keep an unknown answer apart from an
    /// absent row, which its default stands for.
    pub(crate) fn boolean_envelope(&self, boolean: &str) -> String {
        match self.array_cast {
            ArrayCast::Postgres => format!("array [ {boolean} ]"),
        }
    }

    /// The Boolean answer the envelope `enveloped` holds.
    pub(crate) fn boolean_unenveloped(&self, enveloped: &str) -> String {
        match self.array_cast {
            ArrayCast::Postgres => format!("({enveloped}) [ 1 ]"),
        }
    }

    /// The clause a select ends with to take a shared row lock, held until
    /// the transaction ends, on the rows of the table source `alias` names
    /// alone.
    pub(crate) fn shared_lock_clause(&self, alias: impl std::fmt::Display) -> String {
        format!("{} {alias}", self.shared_lock)
    }

    /// Where the dialect's `order by` sorts a null when a term states no
    /// placement.
    #[must_use]
    pub(crate) fn null_order(&self) -> NullOrder {
        self.null_order
    }

    /// The keys a native sequence can hand out for a key of `key_type`, an
    /// `Int32` or an `Int64` as every key-sequence key is: the type's values
    /// intersected with what the dialect's sequences hold.
    pub(crate) fn key_range(&self, key_type: NeutralType) -> RangeInclusive<i64> {
        let (low, high) = match key_type {
            NeutralType::Int32 => (i64::from(i32::MIN), i64::from(i32::MAX)),
            _ => (i64::MIN, i64::MAX),
        };
        let (floor, ceiling) = self.sequences.bounds;
        low.max(floor)..=high.min(ceiling)
    }

    /// Whether a native sequence for a key of `key_type` can step by `step`,
    /// a value it holds that spans no more than the key range, and start at
    /// `start`, a key inside that range.
    pub(crate) fn holds_sequence(&self, key_type: NeutralType, step: i128, start: i64) -> bool {
        let range = self.key_range(key_type);
        let span = i128::from(*range.end()) - i128::from(*range.start());
        step <= i128::from(self.sequences.bounds.1) && step <= span && range.contains(&start)
    }

    /// The statement that reserves a block from the native sequence its one
    /// `?` names and reads back the live definition it was reserved under.
    pub(crate) fn reservation(&self) -> &'static str {
        self.sequences.reservation
    }

    /// Whether native `code` reports a row an exclusion constraint refused.
    pub(crate) fn reports_exclusion_violation(&self, code: &str) -> bool {
        code == self.exclusion_violated
    }

    /// Whether native `code` reports a sequence that reached its bound.
    pub(crate) fn reports_sequence_exhaustion(&self, code: &str) -> bool {
        code == self.sequences.exhausted
    }

    /// Whether the backend keeps `identifier` whole: one holding a NUL it
    /// cannot carry, and one past its length limit it cuts to another name.
    #[must_use]
    pub fn keeps_whole(&self, identifier: &str) -> bool {
        !identifier.contains('\0') && identifier.len() <= self.identifier_bytes
    }

    /// `identifier` as SQL: bare when it is a simple lowercase name outside
    /// the dialect's keywords, and otherwise quoted with every quote character
    /// inside it doubled.
    #[must_use]
    pub fn quote<'i>(&self, identifier: &'i str) -> Cow<'i, str> {
        let simple = identifier.starts_with(|first: char| first.is_ascii_lowercase())
            && identifier
                .chars()
                .all(|rest| rest.is_ascii_lowercase() || rest.is_ascii_digit() || rest == '_');
        let reserved = RESERVED_WORDS
            .get(self.name)
            .is_some_and(|words| words.contains(identifier));
        if simple && !reserved {
            Cow::Borrowed(identifier)
        } else {
            let quote = self.quote;
            let doubled = identifier.replace(quote, &format!("{quote}{quote}"));
            Cow::Owned(format!("{quote}{doubled}{quote}"))
        }
    }
}
