//! Statement text: table aliases numbered in source order, qualified
//! columns, placeholders, orderings and seeks.

use std::borrow::Cow;
use std::cell::{Cell, RefCell};
use std::fmt::Write as _;

use super::temporal::temporal_terms;
use super::{Placeholder, ReadInput};
use crate::database_binding::ResolvedBinding;
use crate::dialect::{Dialect, NullOrder};
use crate::model::{
    DomainModel, EntityId, EntityMetadata, FieldPosition, NullPlacement, SortDirection,
};
use crate::object_query::{FieldSortKey, TemporalSelections};
use crate::value::{NeutralType, Value};

use crate::document_codec::json_kind;
use crate::inheritance::Placement;
use crate::storage_layout::{Column, EntityMapping, FieldPlacement};

/// The marker opening a table alias where its table source introduces it.
const SOURCE: char = '\u{1}';
/// The marker opening a table alias where a column or a lock names it.
const REFERENCE: char = '\u{2}';
/// The marker opening the place of text joined verbatim: an identifier the
/// binding supplies, or a statement whose own aliases are already numbered.
const VERBATIM: char = '\u{4}';
/// The marker closing any of them.
const CLOSE: char = '\u{3}';

/// A table alias while its statement is written. A scalar subquery's
/// select list precedes its own table source, so a table source's alias
/// takes its number only once the whole text exists: `t0`, `t1`, .. in the
/// order the table sources appear. A partition of a shared table's rows and
/// the union of partitions take names of their own.
#[derive(Clone, Copy)]
pub(super) enum Alias {
    Numbered(usize),
    /// The derived table of one variant's rows, `p1`, `p2`, .. in branch
    /// order.
    Partition(usize),
    /// The union of a read's branches.
    Union,
}

impl Alias {
    /// The table source `relation` introducing it.
    pub(super) fn introducing(self, relation: &str) -> String {
        match self {
            Self::Numbered(alias) => format!("{relation} {SOURCE}{alias}{CLOSE}"),
            Self::Partition(_) | Self::Union => format!("{relation} {self}"),
        }
    }
}

impl std::fmt::Display for Alias {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Numbered(alias) => write!(formatter, "{REFERENCE}{alias}{CLOSE}"),
            Self::Partition(branch) => write!(formatter, "p{branch}"),
            Self::Union => formatter.write_str("u"),
        }
    }
}

/// How an expression reads the value a reference names.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Read {
    /// A document: a value object or a collection.
    Document,
    /// Its text, which a null check and a string operator read.
    Text,
    /// Its value as a comparison of its declared type reads it: a column's
    /// own, a document's text where that type compares as text, and
    /// otherwise the text cast to that type.
    Compared(NeutralType),
}

/// The place of the verbatim text at this index while its statement is
/// written: a raw identifier, or a statement already numbered, may hold any
/// marker character, so it joins the text only as its aliases are numbered.
#[derive(Clone, Copy)]
pub(super) struct Verbatim(usize);

impl std::fmt::Display for Verbatim {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "{VERBATIM}{}{CLOSE}", self.0)
    }
}

/// A piece of a statement's text while its aliases are numbered.
enum TextPiece<'s> {
    /// Text written as it is.
    Literal(&'s str),
    /// The alias a table source introduces.
    AliasSource(&'s str),
    /// The alias a column or a lock names.
    AliasReference(&'s str),
}

/// `sql` with each alias marker replaced by its number in source order, and
/// each verbatim place by its text.
fn numbered(sql: &str, verbatim: &[Cow<'_, str>]) -> String {
    let mut pieces = Vec::new();
    let mut rest = sql;
    while let Some(start) = rest.find([SOURCE, REFERENCE, VERBATIM]) {
        pieces.push(TextPiece::Literal(&rest[..start]));
        let (marker, after) = rest[start..].split_at(1);
        let (held, tail) = after.split_once(CLOSE).unwrap_or_else(|| unreachable!());
        pieces.push(match marker.chars().next() {
            Some(SOURCE) => TextPiece::AliasSource(held),
            Some(REFERENCE) => TextPiece::AliasReference(held),
            _ => {
                let text = held
                    .parse()
                    .ok()
                    .and_then(|index: usize| verbatim.get(index));
                TextPiece::Literal(text.unwrap_or_else(|| unreachable!()))
            }
        });
        rest = tail;
    }
    pieces.push(TextPiece::Literal(rest));
    let order: Vec<&str> = pieces
        .iter()
        .filter_map(|piece| match piece {
            TextPiece::AliasSource(alias) => Some(*alias),
            TextPiece::Literal(_) | TextPiece::AliasReference(_) => None,
        })
        .collect();
    let mut numbered = String::with_capacity(sql.len());
    for piece in pieces {
        match piece {
            TextPiece::Literal(text) => numbered.push_str(text),
            TextPiece::AliasSource(alias) | TextPiece::AliasReference(alias) => {
                let number = order.iter().position(|source| *source == alias);
                let _ = write!(numbered, "t{}", number.unwrap_or_else(|| unreachable!()));
            }
        }
    }
    numbered
}

/// The mapping a statement reads `entity`'s fields through: its own, or
/// for an abstract position whose concretes one table stores its first
/// concrete's, which stores each field the position declares in the column
/// every concrete of the table stores it in.
fn stored_through(entity: EntityMetadata<'_>) -> Option<EntityMapping<'_>> {
    entity.mapping().or_else(|| {
        entity
            .reads_one_table()
            .then(|| entity.concretes().next())
            .flatten()
            .and_then(|concrete| concrete.mapping())
    })
}

/// The column that stores `field` of `entity`, if it has one of its own.
pub(super) fn field_column(entity: EntityMetadata<'_>, field: FieldPosition) -> Option<&Column> {
    stored_through(entity)?.placement(field).column()
}

/// The physical table that stores `entity`'s rows, as the binding places
/// it, or nothing where it stores none.
pub(super) fn table_reference<'b>(
    model: &DomainModel,
    entity: EntityMetadata<'_>,
    binding: &'b ResolvedBinding,
) -> &'b str {
    stored_through(entity)
        .and_then(|mapping| binding.table(model.entity_by_id(mapping.table().mapping_owner())))
        .map_or("", |table| table.sql_reference())
}

/// The tag column of the table a table-per-hierarchy family shares, and the
/// tag of each concrete a statement addresses: at or below the participant
/// a write names, or those a read selects.
pub(super) struct FamilyTags<'m> {
    /// The column's place in table order.
    pub(super) position: usize,
    pub(super) column: &'m Column,
    /// Each concrete's tag, in canonical order.
    pub(super) tags: Box<[&'m Value]>,
}

impl<'m> FamilyTags<'m> {
    /// The tag of the one concrete subtype a write addresses.
    pub(super) fn written(&self) -> &'m Value {
        self.tags[0]
    }
}

/// The tags a write of `entity`'s rows states and tests, where it is a
/// participant of a family sharing one table.
pub(super) fn family_tags(entity: EntityMetadata<'_>) -> Option<FamilyTags<'_>> {
    tagged(entity, entity.placement()?.concretes())
}

/// The tag test a read of `entity`'s rows states for the `concretes` it
/// selects, where its family shares one table: none for an unnarrowed read
/// of the family's root, which spans the table, unless `authored` says a
/// narrowing chose them, and none where it selects no concrete.
pub(super) fn tag_guard<'m>(
    entity: EntityMetadata<'m>,
    concretes: &[EntityId],
    authored: bool,
) -> Option<FamilyTags<'m>> {
    if concretes.is_empty() || !(authored || entity.family_root().id() != entity.id()) {
        return None;
    }
    tagged(
        entity,
        concretes
            .iter()
            .map(|&concrete| entity.entity_by_id(concrete)),
    )
}

/// The tag column of the table `entity`'s family shares and the tags of
/// `concretes`, where the family shares one.
fn tagged<'m>(
    entity: EntityMetadata<'m>,
    concretes: impl Iterator<Item = EntityMetadata<'m>>,
) -> Option<FamilyTags<'m>> {
    entity.placement().filter(Placement::table_per_hierarchy)?;
    let table = stored_through(entity)?.table();
    let position = table.tag_column()?;
    Some(FamilyTags {
        position: position.index(),
        column: table.column(position),
        tags: concretes
            .filter_map(|concrete| concrete.placement()?.tag())
            .collect(),
    })
}

/// Whether `entity`'s rows are read from a table its family shares, whose
/// rows a tag tells apart.
pub(super) fn shares_table(entity: EntityMetadata<'_>) -> bool {
    entity
        .placement()
        .is_some_and(|placement| placement.table_per_hierarchy())
}

/// Each field of `entity`'s physical primary key with the column storing
/// it, in key order: the key fields, then each axis end, the
/// Transaction-Time end first. It is the identity of each of its rows, one
/// milestone of an object, which a locking read matches.
pub(super) fn key_columns(
    entity: EntityMetadata<'_>,
) -> impl Iterator<Item = (FieldPosition, &Column)> + '_ {
    let index = entity.primary_key_index();
    index
        .into_iter()
        .flat_map(|index| index.attributes())
        .filter_map(move |attribute| {
            let field = entity.field_named(attribute.name())?;
            Some((field, field_column(entity, field)?))
        })
}

/// The equality of each key column of `entity`, quoted, joining its rows to
/// another relation, in key order: the join a locking read takes on the
/// whole key. `equate` renders each from its place in the key, its field and
/// its column.
pub(super) fn key_join<'c>(
    entity: EntityMetadata<'c>,
    dialect: &Dialect,
    mut equate: impl FnMut(usize, FieldPosition, Cow<'c, str>) -> String,
) -> String {
    key_columns(entity)
        .enumerate()
        .map(|(place, (field, column))| equate(place, field, dialect.quote(column.name())))
        .collect::<Vec<_>>()
        .join(" and ")
}

/// A row a statement reads: the alias of its table source, and its entity.
#[derive(Clone, Copy)]
pub(super) struct AliasedRow<'m> {
    pub(super) alias: Alias,
    pub(super) entity: EntityMetadata<'m>,
}

impl AliasedRow<'_> {
    /// Whether its concrete is known from where it is read, a partition of
    /// one variant's rows, rather than from its tag.
    pub(super) fn partitioned(&self) -> bool {
        matches!(self.alias, Alias::Partition(_))
    }
}

/// What one `select` of a read, and each nested one numbering its aliases
/// with it, is written from: the model, its binding, the Temporal Selections
/// of the row whose predicate it writes, the aliases handed out so far, the
/// text it joins verbatim, and each placeholder registered with it so far,
/// the predicate's operands counted among them. A `?` in verbatim text, or
/// one its caller writes itself, is the caller's to account for.
pub(super) struct SelectBuilder<'t> {
    pub(super) model: &'t DomainModel,
    pub(super) binding: &'t ResolvedBinding,
    temporal: TemporalSelections<()>,
    aliases: Cell<usize>,
    verbatim: RefCell<Vec<Cow<'t, str>>>,
    placeholders: RefCell<Vec<Placeholder<ReadInput>>>,
    pub(super) operands: Cell<usize>,
    /// How many `not`s enclose the text written now with no `exists` body
    /// between, where an unknown answer could be observed as other than
    /// false.
    pub(super) negations: Cell<usize>,
    /// How many derived relations of owner results the text has named.
    pub(super) relations: Cell<usize>,
}

impl<'t> SelectBuilder<'t> {
    pub(super) fn new(model: &'t DomainModel, binding: &'t ResolvedBinding) -> Self {
        Self {
            model,
            binding,
            temporal: TemporalSelections::default(),
            aliases: Cell::new(0),
            verbatim: RefCell::default(),
            placeholders: RefCell::default(),
            operands: Cell::new(0),
            negations: Cell::new(0),
            relations: Cell::new(0),
        }
    }

    /// This builder writing the predicate of a row read at `temporal`, from
    /// which every row the predicate reaches derives its own selections.
    pub(super) fn reading_at(self, temporal: TemporalSelections<()>) -> Self {
        Self { temporal, ..self }
    }

    /// The temporal terms of `row`, a row the predicate reaches, at the
    /// selections the read reaches its entity at.
    pub(super) fn reached_terms(&self, row: AliasedRow<'t>) -> Vec<String> {
        temporal_terms(self, row, self.temporal.reached(row.entity))
    }

    /// The `?` of `placeholder`, which the text binds next.
    pub(super) fn placeholder(&self, placeholder: Placeholder<ReadInput>) -> &'static str {
        self.placeholders.borrow_mut().push(placeholder);
        "?"
    }

    /// The predicate's next operand.
    pub(super) fn next_operand(&self) -> ReadInput {
        let operand = self.operands.get();
        self.operands.set(operand + 1);
        ReadInput::Operand(operand)
    }

    /// The `?` of the predicate's next operand, a scalar.
    pub(super) fn operand(&self) -> &'static str {
        self.placeholder(Placeholder::Scalar(self.next_operand()))
    }

    /// The text written, its aliases numbered, and the placeholders
    /// registered with this builder, in registration order.
    pub(super) fn finish(self, sql: &str) -> (String, Vec<Placeholder<ReadInput>>) {
        (
            numbered(sql, &self.verbatim.borrow()),
            self.placeholders.into_inner(),
        )
    }

    pub(super) fn row(&self, entity: EntityMetadata<'t>) -> AliasedRow<'t> {
        AliasedRow {
            alias: self.alias(),
            entity,
        }
    }

    /// A table alias of its own, for a table source that reads no entity's
    /// rows.
    pub(super) fn alias(&self) -> Alias {
        let alias = self.aliases.get();
        self.aliases.set(alias + 1);
        Alias::Numbered(alias)
    }

    pub(super) fn verbatim(&self, text: Cow<'t, str>) -> Verbatim {
        let mut verbatim = self.verbatim.borrow_mut();
        verbatim.push(text);
        Verbatim(verbatim.len() - 1)
    }

    /// The table source introducing `row`.
    pub(super) fn source(&self, row: AliasedRow<'_>) -> String {
        let table = table_reference(self.model, row.entity, self.binding);
        let table = self.verbatim(Cow::Borrowed(table));
        row.alias.introducing(&table.to_string())
    }

    /// `column` of `row`'s table, qualified by its alias.
    pub(super) fn qualified(&self, row: AliasedRow<'t>, column: &'t Column) -> String {
        let column = self.binding.dialect().quote(column.name());
        format!("{}.{}", row.alias, self.verbatim(column))
    }

    pub(super) fn column(&self, row: AliasedRow<'t>, field: FieldPosition) -> String {
        field_column(row.entity, field)
            .map_or_else(String::new, |column| self.qualified(row, column))
    }

    /// The column of `row`'s table storing `field` of `owner`'s
    /// attributes: read as the row's own concrete declares it, or for a row
    /// of an abstract position as `owner` does, which a table shared by
    /// every concrete at or below it stores in one column.
    pub(super) fn owned_column(
        &self,
        row: AliasedRow<'t>,
        owner: EntityId,
        field: FieldPosition,
    ) -> String {
        let entity = if row.entity.is_abstract() {
            self.model.entity_by_id(owner)
        } else {
            row.entity
        };
        field_column(entity, field).map_or_else(String::new, |column| self.qualified(row, column))
    }

    /// Where `row`'s table stores `field` of `owner`'s fields: read as the
    /// row's own concrete declares it, or for a row of an abstract position
    /// as `owner` does, the field found by its name where the two index
    /// their fields apart.
    fn placement(
        &self,
        row: AliasedRow<'t>,
        owner: EntityId,
        field: FieldPosition,
    ) -> Option<FieldPlacement<'t>> {
        let owner = self.model.entity_by_id(owner);
        let (entity, field) = if row.entity.is_abstract() || row.entity.id() == owner.id() {
            (owner, field)
        } else {
            (
                row.entity,
                row.entity.any_field_named(owner.field_at(field).name())?,
            )
        };
        Some(stored_through(entity)?.placement(field))
    }

    /// The value `row` holds for `field` of `owner`'s fields, then at
    /// `path` into the document it holds, as `read` says.
    pub(super) fn field_value(
        &self,
        row: AliasedRow<'t>,
        (owner, field): (EntityId, FieldPosition),
        path: &[Box<str>],
        read: Read,
    ) -> String {
        let path = path.iter().map(AsRef::as_ref);
        self.placement(row, owner, field)
            .map_or_else(String::new, |placement| {
                let (column, segments): (_, Vec<&str>) = match placement {
                    FieldPlacement::Column(column) => (column, path.collect()),
                    FieldPlacement::DocumentKey { column, key } => {
                        (column, std::iter::once(key).chain(path).collect())
                    }
                };
                self.document_value(&self.qualified(row, column), &segments, read)
            })
    }

    /// The value at `segments` into the document `base` holds, as `read`
    /// says; `base` itself where `segments` is empty, a column read as
    /// itself.
    pub(super) fn document_value(&self, base: &str, segments: &[&str], read: Read) -> String {
        let dialect = self.dialect();
        match read {
            _ if segments.is_empty() => base.to_owned(),
            Read::Document => dialect.document_path(base, segments),
            Read::Text => dialect.text_path(base, segments),
            Read::Compared(neutral_type) => {
                dialect.typed_cast(&dialect.text_path(base, segments), neutral_type)
            }
        }
    }

    /// The scalar element `element` binds, of `neutral_type`, as `read`
    /// says: projected only where its JSON kind is the one its type's
    /// canonical encoding takes, binding that kind and then the empty path.
    pub(super) fn scalar_element(
        &self,
        element: Alias,
        neutral_type: NeutralType,
        read: Read,
    ) -> String {
        debug_assert!(read != Read::Document, "a scalar element is no document");
        let value = format!("{element}.value");
        let cast = match read {
            Read::Compared(neutral_type) => Some(neutral_type),
            Read::Document | Read::Text => None,
        };
        let (projection, [kind, path]) =
            self.dialect()
                .scalar_element(&value, json_kind(neutral_type), cast);
        self.placeholder(Placeholder::Fixed(Value::String(kind.to_owned())));
        self.placeholder(Placeholder::Fixed(Value::String(path.to_owned())));
        projection
    }

    /// The value `term` orders `row` by, as `read` says.
    pub(super) fn sorted(&self, row: AliasedRow<'t>, term: &FieldSortKey, read: Read) -> String {
        self.field_value(row, (term.entity, term.field), &[], read)
    }

    /// The value `term` orders by, as an ordering and a seek compare it.
    pub(super) fn sort_value(&self, row: AliasedRow<'t>, term: &FieldSortKey) -> String {
        let neutral_type = self
            .model
            .entity_by_id(term.entity)
            .field(term.field)
            .neutral_type();
        self.sorted(row, term, Read::Compared(neutral_type))
    }

    /// The test of `row`'s tag against `guard`'s tags.
    pub(super) fn tag_test(&self, row: AliasedRow<'t>, guard: &FamilyTags<'t>) -> String {
        let column = self.qualified(row, guard.column);
        let tags: Vec<&str> = guard
            .tags
            .iter()
            .map(|&tag| self.placeholder(Placeholder::Fixed(tag.clone())))
            .collect();
        match tags[..] {
            [tag] => format!("{column} = {tag}"),
            _ => format!("{column} in ({})", tags.join(", ")),
        }
    }

    /// Passes over `count` operands of a term the text leaves out.
    pub(super) fn skip(&self, count: usize) {
        self.operands.set(self.operands.get() + count);
    }

    /// The `order by` clause sorting `row` by `order`, with its leading
    /// space, or nothing for no term.
    pub(super) fn order_by(&self, row: AliasedRow<'t>, order: &[FieldSortKey]) -> String {
        if order.is_empty() {
            return String::new();
        }
        let terms = order
            .iter()
            .map(|term| {
                ordering(
                    &self.sort_value(row, term),
                    term,
                    self.model
                        .entity_by_id(term.entity)
                        .field(term.field)
                        .nullable(),
                    self.binding.dialect(),
                )
            })
            .collect::<Vec<_>>()
            .join(", ");
        format!(" order by {terms}")
    }

    pub(super) fn dialect(&self) -> &'t Dialect {
        self.binding.dialect()
    }

    /// The seek admitting the rows `order` places after a coordinate whose
    /// carriers are null where `nulls` says, as `m-sql` expands it: a range
    /// over a non-null leading carrier where `ranged`, then one branch per
    /// term, tying
    /// with every term before it and passing its own, each measured against
    /// where the emitted ordering placed nulls. A branch admitting nothing
    /// is left out, and a seek left with none admits no row. Each carrier
    /// it compares binds where it is written.
    pub(super) fn seek(
        &self,
        row: AliasedRow<'t>,
        order: &[FieldSortKey],
        nulls: &[bool],
        ranged: bool,
    ) -> String {
        let dialect = self.binding.dialect();
        let column = |term: &FieldSortKey| self.sort_value(row, term);
        let read = |term: &FieldSortKey| self.sorted(row, term, Read::Text);
        let absent = |term: &FieldSortKey| format!("{} is null", read(term));
        let strict = |term: &FieldSortKey, ranged: bool| match (term.direction, ranged) {
            (SortDirection::Ascending, false) => ">",
            (SortDirection::Ascending, true) => ">=",
            (SortDirection::Descending, false) => "<",
            (SortDirection::Descending, true) => "<=",
        };
        let carrier = |term| self.placeholder(Placeholder::Scalar(ReadInput::Carrier(term)));
        let mut parts = Vec::with_capacity(2);
        if !nulls[0] && ranged {
            parts.push(format!(
                "{} {} {}",
                column(&order[0]),
                strict(&order[0], true),
                carrier(0)
            ));
        }
        let mut branches = Vec::with_capacity(order.len());
        let mut loose = false;
        for (depth, term) in order.iter().enumerate() {
            let last = nulls_last(self.model, term, dialect);
            if nulls[depth] && last {
                continue;
            }
            let mut conjuncts = Vec::with_capacity(depth + 1);
            for (at, tied) in order[..depth].iter().enumerate() {
                if nulls[at] {
                    conjuncts.push(absent(tied));
                } else {
                    conjuncts.push(format!("{} = {}", column(tied), carrier(at)));
                }
            }
            let spans = !nulls[depth] && last;
            let after = if nulls[depth] {
                format!("{} is not null", read(term))
            } else {
                let passed = format!(
                    "{} {} {}",
                    column(term),
                    strict(term, false),
                    carrier(depth)
                );
                if spans {
                    format!("{passed} or {}", absent(term))
                } else {
                    passed
                }
            };
            if depth == 0 {
                loose = spans;
                branches.push(after);
            } else {
                conjuncts.push(if spans { format!("({after})") } else { after });
                branches.push(format!("({})", conjuncts.join(" and ")));
            }
        }
        if branches.is_empty() {
            return "1 = 0".to_owned();
        }
        let disjunction = branches.join(" or ");
        parts.push(if branches.len() > 1 || loose {
            format!("({disjunction})")
        } else {
            disjunction
        });
        parts.join(" and ")
    }

    /// `subject` among the values of an array of `element`s that
    /// `placeholder` binds.
    pub(super) fn membership(
        &self,
        subject: &str,
        element: NeutralType,
        placeholder: Placeholder<ReadInput>,
    ) -> String {
        self.placeholder(placeholder);
        let parameter = self.binding.dialect().array_parameter(element);
        format!("{subject} = any({parameter})")
    }

    /// The text `write` writes where an unknown answer reads as false, such
    /// as an `exists` body's `where`, whatever `not` encloses it.
    pub(super) fn unknown_as_false<R>(&self, write: impl FnOnce() -> R) -> R {
        let negations = self.negations.replace(0);
        let written = write();
        self.negations.set(negations);
        written
    }
}

/// Whether a column of its own holds the value `term` orders by, where an
/// index over it can serve a range.
pub(super) fn direct(model: &DomainModel, term: &FieldSortKey) -> bool {
    !model
        .entity_by_id(term.entity)
        .document_resident(term.field)
}

/// Whether the ordering a read emits places the nulls of `term` last: its
/// authored placement for a nullable field, whose term states it where it
/// differs from the dialect's, and the dialect's own for any other field,
/// whose term states none whatever the storage holds.
pub(super) fn nulls_last(model: &DomainModel, term: &FieldSortKey, dialect: &Dialect) -> bool {
    if model.entity_by_id(term.entity).field(term.field).nullable() {
        return term.nulls == NullPlacement::NullsLast;
    }
    match dialect.null_order() {
        NullOrder::Largest => term.direction == SortDirection::Ascending,
    }
}

/// The `order by` term sorting `column` as `term` says. It states a Null
/// Placement only for a `nullable` field, and only where the dialect's own
/// placement differs.
pub(super) fn ordering(
    column: &str,
    term: &FieldSortKey,
    nullable: bool,
    dialect: &Dialect,
) -> String {
    let direction = match term.direction {
        SortDirection::Ascending => "asc",
        SortDirection::Descending => "desc",
    };
    let placement = match (nullable, dialect.null_order(), term.direction, term.nulls) {
        (true, NullOrder::Largest, SortDirection::Ascending, NullPlacement::NullsFirst) => {
            " nulls first"
        }
        (true, NullOrder::Largest, SortDirection::Descending, NullPlacement::NullsLast) => {
            " nulls last"
        }
        (false, ..)
        | (true, NullOrder::Largest, SortDirection::Ascending, NullPlacement::NullsLast)
        | (true, NullOrder::Largest, SortDirection::Descending, NullPlacement::NullsFirst) => "",
    };
    format!("{column} {direction}{placement}")
}
