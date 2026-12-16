//! Statement text: table aliases numbered in source order, qualified
//! columns, orderings, seeks and predicate terms.

use std::borrow::Cow;
use std::cell::{Cell, RefCell};
use std::fmt::Write as _;

use super::temporal::temporal_terms;
use super::{Placeholder, ReadInput};
use crate::database_binding::ResolvedBinding;
use crate::dialect::{Dialect, NullOrder};
use crate::model::{
    DomainModel, EntityId, EntityMetadata, MemberPosition, NullPlacement, SortDirection,
};
use crate::neutral_type::NeutralType;
use crate::object_query::{MemberSortKey, TemporalSelections};
use crate::predicate::{Comparison, Field, JoinedPredicate, PredicateShape, Quantifier, Reach};
use crate::relationship::RelationshipNavigation;

use crate::inheritance::Placement;
use crate::storage_layout::{Column, EntityMapping};
use crate::value::Value;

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
/// select list precedes its own table source, so an alias takes its number
/// only once the whole text exists: `t0`, `t1`, .. in the order the table
/// sources appear.
#[derive(Clone, Copy)]
pub(super) struct Alias(usize);

impl std::fmt::Display for Alias {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "{REFERENCE}{}{CLOSE}", self.0)
    }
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
enum Piece<'s> {
    Text(&'s str),
    Source(&'s str),
    Reference(&'s str),
}

/// `sql` with each alias marker replaced by its number in source order, and
/// each verbatim place by its text.
fn numbered(sql: &str, verbatim: &[Cow<'_, str>]) -> String {
    let mut pieces = Vec::new();
    let mut rest = sql;
    while let Some(start) = rest.find([SOURCE, REFERENCE, VERBATIM]) {
        pieces.push(Piece::Text(&rest[..start]));
        let (marker, after) = rest[start..].split_at(1);
        let (held, tail) = after.split_once(CLOSE).unwrap_or_else(|| unreachable!());
        pieces.push(match marker.chars().next() {
            Some(SOURCE) => Piece::Source(held),
            Some(REFERENCE) => Piece::Reference(held),
            _ => {
                let text = held
                    .parse()
                    .ok()
                    .and_then(|index: usize| verbatim.get(index));
                Piece::Text(text.unwrap_or_else(|| unreachable!()))
            }
        });
        rest = tail;
    }
    pieces.push(Piece::Text(rest));
    let order: Vec<&str> = pieces
        .iter()
        .filter_map(|piece| match piece {
            Piece::Source(alias) => Some(*alias),
            Piece::Text(_) | Piece::Reference(_) => None,
        })
        .collect();
    let mut numbered = String::with_capacity(sql.len());
    for piece in pieces {
        match piece {
            Piece::Text(text) => numbered.push_str(text),
            Piece::Source(alias) | Piece::Reference(alias) => {
                let number = order.iter().position(|source| *source == alias);
                let _ = write!(numbered, "t{}", number.unwrap_or_else(|| unreachable!()));
            }
        }
    }
    numbered
}

/// The mapping a statement reads `entity`'s members through: its own, or
/// for an abstract position whose concretes one table stores its first
/// concrete's, which stores each member the position declares in the column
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

/// The column that stores `member` of `entity`, if it has one of its own.
pub(super) fn member_column(entity: EntityMetadata<'_>, member: MemberPosition) -> Option<&Column> {
    let mapping = stored_through(entity)?;
    mapping
        .column_of(member)
        .map(|position| mapping.table().column(position))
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
fn shares_table(entity: EntityMetadata<'_>) -> bool {
    entity
        .placement()
        .is_some_and(|placement| placement.table_per_hierarchy())
}

/// What a navigation reaching no row answers.
#[derive(Clone, Copy)]
enum Absence<'a> {
    /// A Boolean read's default, which the subquery's `coalesce` applies.
    Default(&'a str),
    /// A field read's unknown, typed as the field, which no default
    /// replaces.
    Unknown(&'a str),
}

impl<'a> Absence<'a> {
    /// The answer of a navigation that has no candidate to read.
    fn answer(self) -> &'a str {
        match self {
            Self::Default(answer) | Self::Unknown(answer) => answer,
        }
    }
}

/// What a row is of a narrowing's concretes: one of them by its table, none
/// of them by its table, or one of them where its tag passes a test.
enum Membership<'m> {
    Always,
    Never,
    Tested(FamilyTags<'m>),
}

/// What `row` is of `concretes`: by its tag in a table its family shares,
/// and otherwise by the one concrete whose table it is read from.
fn membership<'m>(row: Row<'m>, concretes: &[EntityId]) -> Membership<'m> {
    let held = |concrete: EntityMetadata<'_>| concretes.contains(&concrete.id());
    match tag_guard(row.entity, concretes, true) {
        Some(guard) => Membership::Tested(guard),
        None if row.entity.concretes().next().is_some_and(held) => Membership::Always,
        None => Membership::Never,
    }
}

/// How many operands `shape` binds, each where its text writes it.
fn operand_count(shape: &PredicateShape) -> usize {
    match shape {
        PredicateShape::Constant(_)
        | PredicateShape::NullCheck { .. }
        | PredicateShape::EmptyMembership { .. } => 0,
        PredicateShape::Compare(..) | PredicateShape::Membership { .. } => 1,
        PredicateShape::Between(_) => 2,
        PredicateShape::Match { escaped, .. } => 1 + usize::from(*escaped),
        PredicateShape::And(operands) | PredicateShape::Or(operands) => {
            operands.iter().map(operand_count).sum()
        }
        PredicateShape::Not(operand)
        | PredicateShape::Group(operand)
        | PredicateShape::Narrow { operand, .. } => operand_count(operand),
        PredicateShape::Quantified { condition, .. }
        | PredicateShape::Presence { condition, .. }
        | PredicateShape::TargetNarrow { condition, .. } => condition
            .as_ref()
            .map_or(0, |condition| operand_count(&condition.predicate)),
    }
}

/// Each member of `entity`'s physical primary key with the column storing
/// it, in key order: the key members, then each axis end, the
/// Transaction-Time end first. It is the identity of each of its rows, one
/// milestone of an object, which a locking read matches.
pub(super) fn key_columns(
    entity: EntityMetadata<'_>,
) -> impl Iterator<Item = (MemberPosition, &Column)> + '_ {
    let index = entity.primary_key_index();
    index
        .into_iter()
        .flat_map(|index| index.attributes())
        .filter_map(move |attribute| {
            let member = entity.member_named(attribute.name())?;
            Some((member, member_column(entity, member)?))
        })
}

/// The equality of each key column of `entity`, quoted, joining its rows to
/// another relation, in key order: the join a locking read takes on the
/// whole key. `equate` renders each from its place in the key, its member and
/// its column.
pub(super) fn key_join<'c>(
    entity: EntityMetadata<'c>,
    dialect: &Dialect,
    mut equate: impl FnMut(usize, MemberPosition, Cow<'c, str>) -> String,
) -> String {
    key_columns(entity)
        .enumerate()
        .map(|(place, (member, column))| equate(place, member, dialect.quote(column.name())))
        .collect::<Vec<_>>()
        .join(" and ")
}

/// A row a statement reads: the alias of its table source, and its entity.
#[derive(Clone, Copy)]
pub(super) struct Row<'m> {
    pub(super) alias: Alias,
    pub(super) entity: EntityMetadata<'m>,
}

/// The rows one lexical scope's operations read: its own, and those its
/// joins reach.
pub(super) struct ScopeRows<'m> {
    row: Row<'m>,
    joins: Vec<Row<'m>>,
}

impl<'m> ScopeRows<'m> {
    fn reached(&self, from: Option<usize>) -> Row<'m> {
        from.map_or(self.row, |join| self.joins[join])
    }
}

/// What a read's text is written from: the model, its binding, the
/// Temporal Selections of the row whose predicate it writes, the aliases
/// handed out so far, the text it joins verbatim, and the placeholder of
/// each `?` written so far, the predicate's operands counted among them.
pub(super) struct Text<'t> {
    model: &'t DomainModel,
    binding: &'t ResolvedBinding,
    temporal: TemporalSelections<()>,
    aliases: Cell<usize>,
    verbatim: RefCell<Vec<Cow<'t, str>>>,
    placeholders: RefCell<Vec<Placeholder<ReadInput>>>,
    operands: Cell<usize>,
}

impl<'t> Text<'t> {
    pub(super) fn new(model: &'t DomainModel, binding: &'t ResolvedBinding) -> Self {
        Self {
            model,
            binding,
            temporal: TemporalSelections::default(),
            aliases: Cell::new(0),
            verbatim: RefCell::default(),
            placeholders: RefCell::default(),
            operands: Cell::new(0),
        }
    }

    /// This text writing the predicate of a row read at `temporal`, from
    /// which every row the predicate reaches derives its own selections.
    pub(super) fn reading_at(self, temporal: TemporalSelections<()>) -> Self {
        Self { temporal, ..self }
    }

    /// The temporal terms of `row`, a row the predicate reaches, at the
    /// selections the read reaches its entity at.
    fn reached_terms(&self, row: Row<'t>) -> Vec<String> {
        temporal_terms(self, row, self.temporal.reached(row.entity))
    }

    /// The `?` of `placeholder`, which this text binds next.
    pub(super) fn placeholder(&self, placeholder: Placeholder<ReadInput>) -> &'static str {
        self.placeholders.borrow_mut().push(placeholder);
        "?"
    }

    /// The predicate's next operand.
    fn next_operand(&self) -> ReadInput {
        let operand = self.operands.get();
        self.operands.set(operand + 1);
        ReadInput::Operand(operand)
    }

    /// The `?` of the predicate's next operand, a scalar.
    fn operand(&self) -> &'static str {
        self.placeholder(Placeholder::Scalar(self.next_operand()))
    }

    /// The text written, its aliases numbered, and the placeholder of each
    /// `?` in it.
    pub(super) fn finish(self, sql: &str) -> (String, Vec<Placeholder<ReadInput>>) {
        (
            numbered(sql, &self.verbatim.borrow()),
            self.placeholders.into_inner(),
        )
    }

    pub(super) fn row(&self, entity: EntityMetadata<'t>) -> Row<'t> {
        let alias = self.aliases.get();
        self.aliases.set(alias + 1);
        Row {
            alias: Alias(alias),
            entity,
        }
    }

    fn target(&self, navigation: RelationshipNavigation) -> Row<'t> {
        self.row(self.model.entity_by_id(navigation.target_entity()))
    }

    pub(super) fn verbatim(&self, text: Cow<'t, str>) -> Verbatim {
        let mut verbatim = self.verbatim.borrow_mut();
        verbatim.push(text);
        Verbatim(verbatim.len() - 1)
    }

    /// The table source introducing `row`.
    pub(super) fn source(&self, row: Row<'_>) -> String {
        let table = table_reference(self.model, row.entity, self.binding);
        let table = self.verbatim(Cow::Borrowed(table));
        format!("{table} {SOURCE}{}{CLOSE}", row.alias.0)
    }

    /// `column` of `row`'s table, qualified by its alias.
    pub(super) fn qualified(&self, row: Row<'t>, column: &'t Column) -> String {
        let column = self.binding.dialect().quote(column.name());
        format!("{}.{}", row.alias, self.verbatim(column))
    }

    pub(super) fn column(&self, row: Row<'t>, member: MemberPosition) -> String {
        member_column(row.entity, member)
            .map_or_else(String::new, |column| self.qualified(row, column))
    }

    /// The column of `row`'s table storing `member` of `owner`'s
    /// attributes: read as the row's own concrete declares it, or for a row
    /// of an abstract position as `owner` does, which a table shared by
    /// every concrete at or below it stores in one column.
    pub(super) fn owned_column(
        &self,
        row: Row<'t>,
        owner: EntityId,
        member: MemberPosition,
    ) -> String {
        let entity = if row.entity.is_abstract() {
            self.model.entity_by_id(owner)
        } else {
            row.entity
        };
        member_column(entity, member).map_or_else(String::new, |column| self.qualified(row, column))
    }

    /// The test of `row`'s tag against `guard`'s tags.
    pub(super) fn tag_test(&self, row: Row<'t>, guard: &FamilyTags<'t>) -> String {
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
    fn skip(&self, count: usize) {
        self.operands.set(self.operands.get() + count);
    }

    /// The rows a statement reads for the target of `navigation`, of the
    /// concretes `candidates` selects or of every concrete at or below it:
    /// one row of a table the family shares, with the tag test of what it
    /// selects where that is not the whole table, or one row of each
    /// selected concrete's own table. None where it selects no concrete.
    fn candidates(
        &self,
        navigation: RelationshipNavigation,
        candidates: Option<&[EntityId]>,
    ) -> Vec<(Row<'t>, Option<FamilyTags<'t>>)> {
        let target = self.model.entity_by_id(navigation.target_entity());
        let whole: Vec<EntityId>;
        let concretes = if let Some(candidates) = candidates {
            candidates
        } else {
            whole = target.concretes().map(|concrete| concrete.id()).collect();
            &whole
        };
        if concretes.is_empty() {
            return Vec::new();
        }
        if shares_table(target) || target.placement().is_none() {
            let guard = tag_guard(target, concretes, candidates.is_some());
            return vec![(self.row(target), guard)];
        }
        concretes
            .iter()
            .map(|&concrete| (self.row(self.model.entity_by_id(concrete)), None))
            .collect()
    }

    /// The `order by` clause sorting `row` by `order`, with its leading
    /// space, or nothing for no term.
    pub(super) fn order_by(&self, row: Row<'t>, order: &[MemberSortKey]) -> String {
        if order.is_empty() {
            return String::new();
        }
        let terms = order
            .iter()
            .map(|term| {
                ordering(
                    &self.owned_column(row, term.entity, term.member),
                    term,
                    self.model
                        .entity_by_id(term.entity)
                        .member(term.member)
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
    /// over a non-null leading carrier, then one branch per term, tying
    /// with every term before it and passing its own, each measured against
    /// where the emitted ordering placed nulls. A branch admitting nothing
    /// is left out, and a seek left with none admits no row. Each carrier
    /// it compares binds where it is written.
    pub(super) fn seek(&self, row: Row<'t>, order: &[MemberSortKey], nulls: &[bool]) -> String {
        let dialect = self.binding.dialect();
        let column = |term: &MemberSortKey| self.owned_column(row, term.entity, term.member);
        let strict = |term: &MemberSortKey, ranged: bool| match (term.direction, ranged) {
            (SortDirection::Ascending, false) => ">",
            (SortDirection::Ascending, true) => ">=",
            (SortDirection::Descending, false) => "<",
            (SortDirection::Descending, true) => "<=",
        };
        let carrier = |term| self.placeholder(Placeholder::Scalar(ReadInput::Carrier(term)));
        let mut parts = Vec::with_capacity(2);
        if !nulls[0] {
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
                    conjuncts.push(format!("{} is null", column(tied)));
                } else {
                    conjuncts.push(format!("{} = {}", column(tied), carrier(at)));
                }
            }
            let spans = !nulls[depth] && last;
            let after = if nulls[depth] {
                format!("{} is not null", column(term))
            } else {
                let passed = format!(
                    "{} {} {}",
                    column(term),
                    strict(term, false),
                    carrier(depth)
                );
                if spans {
                    format!("{passed} or {} is null", column(term))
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

    /// The correlation of the row `navigation` reaches, `target`, with the row
    /// it starts from.
    fn correlation(
        &self,
        navigation: RelationshipNavigation,
        target: Row<'t>,
        from: Row<'t>,
    ) -> String {
        format!(
            "{} = {}",
            self.column(target, navigation.target_member()),
            self.owned_column(from, navigation.source_entity(), navigation.source_member())
        )
    }

    /// The `left join`s of the joined predicate `joined` from its scope's row
    /// `row`, and the rows of the scope. A join from a concrete's own table
    /// through a relationship another concrete declares is left out, with
    /// every join continuing from it: only a narrowing this branch answers
    /// false reads it.
    pub(super) fn joins(&self, joined: &JoinedPredicate, row: Row<'t>) -> (String, ScopeRows<'t>) {
        let mut rows = ScopeRows {
            row,
            joins: Vec::with_capacity(joined.joins.len()),
        };
        let mut omitted = vec![false; joined.joins.len()];
        let text = joined
            .joins
            .iter()
            .enumerate()
            .fold(String::new(), |mut text, (at, join)| {
                let from = rows.reached(join.from);
                let target = self.target(join.navigation);
                rows.joins.push(target);
                let declared_elsewhere = !from.entity.is_abstract()
                    && !self
                        .model
                        .entity_by_id(join.navigation.source_entity())
                        .concretes()
                        .any(|concrete| concrete.id() == from.entity.id());
                if declared_elsewhere || join.from.is_some_and(|from| omitted[from]) {
                    omitted[at] = true;
                    return text;
                }
                let concretes: Vec<EntityId> = target
                    .entity
                    .concretes()
                    .map(|concrete| concrete.id())
                    .collect();
                let terms: Vec<String> =
                    std::iter::once(self.correlation(join.navigation, target, from))
                        .chain(self.reached_terms(target))
                        .chain(
                            tag_guard(target.entity, &concretes, false)
                                .map(|guard| self.tag_test(target, &guard)),
                        )
                        .collect();
                let _ = write!(
                    text,
                    " left join {} on {}",
                    self.source(target),
                    terms.join(" and ")
                );
                text
            });
        (text, rows)
    }

    /// The `on` terms of the join `join` and every join it continues from,
    /// in join order: each one's correlation and its temporal terms.
    fn joined_through(&self, scoped: &Scoped<'_, 't>, join: usize) -> String {
        let mut chain = Vec::new();
        let mut next = Some(join);
        while let Some(index) = next {
            chain.push(index);
            next = scoped.joined.joins[index].from;
        }
        chain
            .into_iter()
            .rev()
            .flat_map(|index| {
                let join = scoped.joined.joins[index];
                let target = scoped.rows.joins[index];
                std::iter::once(self.correlation(
                    join.navigation,
                    target,
                    scoped.rows.reached(join.from),
                ))
                .chain(self.reached_terms(target))
            })
            .collect::<Vec<_>>()
            .join(" and ")
    }

    /// `shape` as one term of a junction, where a constant reads as a
    /// comparison that is always or never true.
    pub(super) fn term(&self, shape: &PredicateShape, rows: &Scoped<'_, 't>) -> String {
        match shape {
            PredicateShape::Constant(true) => "1 = 1".to_owned(),
            PredicateShape::Constant(false) => "1 = 0".to_owned(),
            PredicateShape::Compare(operator, field) => {
                let subject = self.subject(field, rows);
                format!("{subject} {} {}", comparator(*operator), self.operand())
            }
            PredicateShape::Between(field) => {
                let subject = self.subject(field, rows);
                let lower = self.operand();
                format!("{subject} between {lower} and {}", self.operand())
            }
            PredicateShape::NullCheck { field, is_null } => {
                let check = format!("{} is null", self.subject(field, rows));
                if *is_null {
                    check
                } else {
                    format!("not {check}")
                }
            }
            PredicateShape::Match {
                field,
                negated,
                case_insensitive,
                escaped,
            } => self.matched(field, *negated, *case_insensitive, *escaped, rows),
            PredicateShape::Membership { field, negated } => {
                let neutral_type = self
                    .model
                    .entity_by_id(field.owner)
                    .member(field.member)
                    .neutral_type();
                let subject = self.subject(field, rows);
                let operand = Placeholder::Array(neutral_type, self.next_operand());
                let membership = self.membership(&subject, neutral_type, operand);
                if *negated {
                    format!("not {membership}")
                } else {
                    membership
                }
            }
            // An empty array would be false for a null subject too, and its
            // negation would select that row.
            PredicateShape::EmptyMembership { field, negated } => {
                let membership = format!("({} is null and null)", self.subject(field, rows));
                if *negated {
                    format!("not {membership}")
                } else {
                    membership
                }
            }
            PredicateShape::And(operands) => operands
                .iter()
                .map(|operand| self.term(operand, rows))
                .collect::<Vec<_>>()
                .join(" and "),
            PredicateShape::Or(operands) => operands
                .iter()
                .map(|operand| self.term(operand, rows))
                .collect::<Vec<_>>()
                .join(" or "),
            PredicateShape::Not(operand) => format!("not {}", self.whole(operand, rows)),
            PredicateShape::Group(operand) => format!("({})", self.term(operand, rows)),
            PredicateShape::Quantified {
                quantifier,
                reach,
                navigation,
                candidates,
                condition,
            } => self.quantified(
                *quantifier,
                reach,
                (*navigation, candidates.as_deref()),
                condition.as_deref(),
                rows,
            ),
            PredicateShape::Narrow { concretes, operand } => {
                self.narrow(concretes, operand, rows, true)
            }
            PredicateShape::TargetNarrow {
                reach,
                concretes,
                condition,
                ..
            } => self.target_narrow(reach, concretes, condition.as_deref(), rows),
            PredicateShape::Presence {
                reach,
                navigation,
                condition,
                negated,
                joined,
            } => {
                if let Some(join) = joined {
                    return self.joined_presence(
                        rows.rows.joins[*join],
                        condition.as_deref(),
                        *negated,
                    );
                }
                self.presence(reach, *navigation, condition.as_deref(), *negated, rows)
            }
        }
    }

    /// The `like` match of `field` against the pattern bound next, with
    /// the escape character bound after it where `escaped`.
    fn matched(
        &self,
        field: &Field,
        negated: bool,
        case_insensitive: bool,
        escaped: bool,
        rows: &Scoped<'_, 't>,
    ) -> String {
        let subject = self.subject(field, rows);
        let pattern = self.operand();
        let (subject, pattern) = if case_insensitive {
            (format!("lower({subject})"), format!("lower({pattern})"))
        } else {
            (subject, pattern.to_owned())
        };
        let operator = if negated { "not like" } else { "like" };
        let escape = escaped.then(|| self.operand()).map_or("", |_| " escape ?");
        format!("{subject} {operator} {pattern}{escape}")
    }

    /// The test that the relationship `navigation` reaches a row from the
    /// row `reach` leads to, making `condition` true where it states one,
    /// or, `negated`, that it reaches none.
    fn presence(
        &self,
        reach: &Reach,
        navigation: RelationshipNavigation,
        condition: Option<&JoinedPredicate>,
        negated: bool,
        rows: &Scoped<'_, 't>,
    ) -> String {
        let present = |row: Row<'t>| {
            let exists = self.exists(navigation, row, None, condition, false);
            exists.unwrap_or_else(|| "1 = 0".to_owned())
        };
        let binds = condition.map_or(0, |condition| operand_count(&condition.predicate));
        let present = self.reaching(reach, rows, &present, Absence::Default("false"), binds);
        match (negated, present.as_str()) {
            (true, "1 = 0") => "1 = 1".to_owned(),
            (true, _) => format!("not {present}"),
            (false, _) => present,
        }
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

    /// A quantifier: `any` asks for a related row making its condition
    /// true, `none` for none, and `all` for none leaving it false or
    /// unknown. Through a navigation reaching no row, no related row exists.
    fn quantified(
        &self,
        quantifier: Quantifier,
        reach: &Reach,
        (navigation, candidates): (RelationshipNavigation, Option<&[EntityId]>),
        condition: Option<&JoinedPredicate>,
        rows: &Scoped<'_, 't>,
    ) -> String {
        let quantify = |row: Row<'t>| {
            let exists = self.exists(
                navigation,
                row,
                candidates,
                condition,
                quantifier == Quantifier::All,
            );
            match (quantifier, exists) {
                (Quantifier::Any, Some(exists)) => exists,
                (Quantifier::Any, None) => "1 = 0".to_owned(),
                (_, Some(exists)) => format!("not {exists}"),
                (_, None) => "1 = 1".to_owned(),
            }
        };
        let empty = if quantifier == Quantifier::Any {
            "false"
        } else {
            "true"
        };
        let binds = condition.map_or(0, |condition| operand_count(&condition.predicate));
        self.reaching(reach, rows, &quantify, Absence::Default(empty), binds)
    }

    /// The narrowing of the scope's row to `concretes` where `operand`
    /// holds: in a table its family shares, the operand beside the row's
    /// tag test, in parentheses where `grouped` keeps it one term; in one
    /// concrete's table the operand alone, where that concrete is selected,
    /// and otherwise a term never true.
    fn narrow(
        &self,
        concretes: &[EntityId],
        operand: &PredicateShape,
        rows: &Scoped<'_, 't>,
        grouped: bool,
    ) -> String {
        let unconditional = *operand == PredicateShape::Constant(true);
        match membership(rows.rows.row, concretes) {
            Membership::Tested(guard) if !unconditional => {
                let operand = self.conjunct(operand, rows);
                let narrowed = format!("{operand} and {}", self.tag_test(rows.rows.row, &guard));
                if grouped {
                    format!("({narrowed})")
                } else {
                    narrowed
                }
            }
            Membership::Tested(guard) => self.tag_test(rows.rows.row, &guard),
            Membership::Always if unconditional => "1 = 1".to_owned(),
            Membership::Always if grouped => self.whole(operand, rows),
            Membership::Always => self.term(operand, rows),
            Membership::Never => {
                self.skip(operand_count(operand));
                "1 = 0".to_owned()
            }
        }
    }

    /// The narrowing of the to-one target `reach` leads to: present, one of
    /// `concretes`, and making `condition` true where it states one. A
    /// joined target is tested at its row; otherwise each navigation's subquery
    /// selects the test, which an absent target answers false, and with a
    /// condition carries it in the Boolean result envelope, so a selected
    /// target's unknown stays apart from an absent one.
    fn target_narrow(
        &self,
        reach: &Reach,
        concretes: &[EntityId],
        condition: Option<&JoinedPredicate>,
        rows: &Scoped<'_, 't>,
    ) -> String {
        let dialect = self.binding.dialect();
        let operand = |row: Row<'t>, condition: &JoinedPredicate| {
            let scope = ScopeRows {
                row,
                joins: Vec::new(),
            };
            let scoped = Scoped {
                rows: &scope,
                joined: condition,
            };
            self.term(&condition.predicate, &scoped)
        };
        if let Reach::Joined(join) = reach {
            let row = rows.rows.joins[*join];
            let key = row.entity.key_members().next();
            let key = key.unwrap_or_else(|| unreachable!());
            let present = format!("not {} is null", self.column(row, key));
            // A joined target is one table holding every concrete the
            // narrowing selects, so its rows are tested by tag or not at all.
            let selected = match membership(row, concretes) {
                Membership::Tested(guard) => {
                    format!("{present} and {}", self.tag_test(row, &guard))
                }
                Membership::Always | Membership::Never => present,
            };
            return match condition {
                None => format!("({selected})"),
                Some(condition) => format!(
                    "case when {selected} then {} else false end",
                    operand(row, condition)
                ),
            };
        }
        let at = |row: Row<'t>| {
            let membership = membership(row, concretes);
            let Some(condition) = condition else {
                return match membership {
                    Membership::Always => "true".to_owned(),
                    Membership::Never => "false".to_owned(),
                    Membership::Tested(guard) => self.tag_test(row, &guard),
                };
            };
            let answer = match membership {
                Membership::Always => operand(row, condition),
                Membership::Never => {
                    self.skip(operand_count(&condition.predicate));
                    "false".to_owned()
                }
                Membership::Tested(guard) => format!(
                    "case when {} then {} else false end",
                    self.tag_test(row, &guard),
                    operand(row, condition)
                ),
            };
            dialect.boolean_envelope(&answer)
        };
        let Some(binds) = condition.map(|condition| operand_count(&condition.predicate)) else {
            return self.reaching(reach, rows, &at, Absence::Default("false"), 0);
        };
        let absent = dialect.boolean_envelope("false");
        dialect.boolean_unenveloped(&self.reaching(
            reach,
            rows,
            &at,
            Absence::Default(&absent),
            binds,
        ))
    }

    /// `shape` as the whole condition of a select, where a narrowing needs
    /// no parentheses of its own.
    pub(super) fn top(&self, shape: &PredicateShape, rows: &Scoped<'_, 't>) -> String {
        match shape {
            PredicateShape::Narrow { concretes, operand } => {
                self.narrow(concretes, operand, rows, false)
            }
            shape => self.term(shape, rows),
        }
    }

    /// `shape` as one term that no neighbouring operator re-associates: a
    /// junction in parentheses.
    fn whole(&self, shape: &PredicateShape, rows: &Scoped<'_, 't>) -> String {
        match shape {
            PredicateShape::And(_) | PredicateShape::Or(_) => {
                format!("({})", self.term(shape, rows))
            }
            shape => self.term(shape, rows),
        }
    }

    /// `shape` conjoined beside another term: a disjunction in parentheses,
    /// so the conjunction cannot re-associate into its last branch.
    fn conjunct(&self, shape: &PredicateShape, rows: &Scoped<'_, 't>) -> String {
        match shape {
            PredicateShape::Or(_) => format!("({})", self.term(shape, rows)),
            shape => self.term(shape, rows),
        }
    }

    /// The value an operation compares: its member of the row it reaches,
    /// and past a navigation without candidates a null of its type.
    fn subject(&self, field: &Field, rows: &Scoped<'_, 't>) -> String {
        let attribute = self.model.entity_by_id(field.owner).member(field.member);
        let unknown = self
            .binding
            .dialect()
            .typed_null(attribute.neutral_type(), attribute.max_length());
        self.reaching(
            &field.reach,
            rows,
            &|row| self.owned_column(row, field.owner, field.member),
            Absence::Unknown(&unknown),
            0,
        )
    }

    /// What `at` answers at the row `reach` reaches. Through navigations each
    /// is a correlated scalar subquery selecting the next, so it asserts its
    /// own cardinality where it is evaluated, and answers as `absence` says
    /// where a navigation reaches no row. The text then continues past the
    /// `binds` operands `at` binds, which a navigation without candidates
    /// leaves unwritten.
    fn reaching(
        &self,
        reach: &Reach,
        rows: &Scoped<'_, 't>,
        at: &dyn Fn(Row<'t>) -> String,
        absence: Absence<'_>,
        binds: usize,
    ) -> String {
        let start = self.operands.get();
        let answer = match reach {
            Reach::Row => at(rows.rows.row),
            Reach::Joined(join) => at(rows.rows.joins[*join]),
            Reach::Navigations { from, navigations } => {
                let confined = from.map(|join| move || self.joined_through(rows, join));
                let confined = confined.as_ref().map(|terms| terms as &dyn Fn() -> String);
                let from = rows.rows.reached(*from);
                self.scalar(from, navigations, confined, at, absence)
            }
        };
        self.operands.set(start + binds);
        answer
    }

    /// The correlated scalar subquery of the first of `navigations` from
    /// `from`, selecting what the rest answer at the row the last reaches,
    /// each candidate after its correlation at its temporal terms. A
    /// subquery confined to a join repeats the join's terms after its own,
    /// written where each candidate binds them.
    fn scalar(
        &self,
        from: Row<'t>,
        navigations: &[RelationshipNavigation],
        confined: Option<&dyn Fn() -> String>,
        at: &dyn Fn(Row<'t>) -> String,
        absence: Absence<'_>,
    ) -> String {
        let (navigation, rest) = navigations.split_first().unwrap_or_else(|| unreachable!());
        let candidates = self.candidates(*navigation, None);
        if candidates.is_empty() {
            return absence.answer().to_owned();
        }
        let start = self.operands.get();
        let mut end = start;
        let selects: Vec<String> = candidates
            .into_iter()
            .map(|(target, guard)| {
                self.operands.set(start);
                let value = if rest.is_empty() {
                    at(target)
                } else {
                    self.scalar(target, rest, None, at, absence)
                };
                end = end.max(self.operands.get());
                let terms: Vec<String> =
                    std::iter::once(self.correlation(*navigation, target, from))
                        .chain(self.reached_terms(target))
                        .chain(confined.map(|confined| confined()))
                        .chain(guard.map(|guard| self.tag_test(target, &guard)))
                        .collect();
                format!(
                    "select {value} from {} where {}",
                    self.source(target),
                    terms.join(" and ")
                )
            })
            .collect();
        self.operands.set(end);
        let subquery = format!("({})", selects.join(" union all "));
        match absence {
            Absence::Default(absent) => format!("coalesce({subquery}, {absent})"),
            Absence::Unknown(_) => subquery,
        }
    }

    /// A correlated `exists` of a related row of `navigation` from `from`,
    /// of the concretes `candidates` selects or of any concrete of its
    /// target, making `condition` true or, `counterexample`, not true, at
    /// its temporal terms: one `exists` of a shared table, or the grouped
    /// disjunction of one per selected concrete's table. None where it
    /// selects no concrete.
    fn exists(
        &self,
        navigation: RelationshipNavigation,
        from: Row<'t>,
        candidates: Option<&[EntityId]>,
        condition: Option<&JoinedPredicate>,
        counterexample: bool,
    ) -> Option<String> {
        let start = self.operands.get();
        let count = condition.map_or(0, |condition| operand_count(&condition.predicate));
        let branches: Vec<String> = self
            .candidates(navigation, candidates)
            .into_iter()
            .map(|(target, guard)| {
                self.operands.set(start);
                let correlation = self.correlation(navigation, target, from);
                let (joins, interior) = condition.map_or((String::new(), None), |condition| {
                    let (joins, rows) = self.joins(condition, target);
                    let scoped = Scoped {
                        rows: &rows,
                        joined: condition,
                    };
                    let interior = if counterexample {
                        format!("not ({}) is true", self.top(&condition.predicate, &scoped))
                    } else if let PredicateShape::Narrow { .. } = condition.predicate {
                        self.top(&condition.predicate, &scoped)
                    } else {
                        self.conjunct(&condition.predicate, &scoped)
                    };
                    (joins, Some(interior))
                });
                let terms: Vec<String> = std::iter::once(correlation)
                    .chain(interior)
                    .chain(self.reached_terms(target))
                    .chain(guard.map(|guard| self.tag_test(target, &guard)))
                    .collect();
                format!(
                    "exists (select 1 from {}{joins} where {})",
                    self.source(target),
                    terms.join(" and ")
                )
            })
            .collect();
        self.operands.set(start + count);
        match &branches[..] {
            [] => None,
            [exists] => Some(exists.clone()),
            _ => Some(format!("({})", branches.join(" or "))),
        }
    }

    /// Presence, or a match, read from its target's joined row: the target
    /// is there exactly where its first key column, which no row holds null,
    /// is not null, and a match is tested for truth beneath that presence.
    fn joined_presence(
        &self,
        target: Row<'t>,
        condition: Option<&JoinedPredicate>,
        negated: bool,
    ) -> String {
        let key = target.entity.key_members().next();
        let key = key.unwrap_or_else(|| unreachable!());
        let absent = format!("{} is null", self.column(target, key));
        let Some(condition) = condition else {
            return if negated {
                absent
            } else {
                format!("not {absent}")
            };
        };
        let rows = ScopeRows {
            row: target,
            joins: Vec::new(),
        };
        let scoped = Scoped {
            rows: &rows,
            joined: condition,
        };
        let present = format!(
            "case when {absent} then false else ({}) is true end",
            self.term(&condition.predicate, &scoped)
        );
        if negated {
            format!("not {present}")
        } else {
            present
        }
    }
}

/// A scope's rows beside the joined predicate whose joins reach them.
pub(super) struct Scoped<'r, 'm> {
    pub(super) rows: &'r ScopeRows<'m>,
    pub(super) joined: &'r JoinedPredicate,
}

fn comparator(operator: Comparison) -> &'static str {
    match operator {
        Comparison::Eq => "=",
        Comparison::NotEq => "<>",
        Comparison::GreaterThan => ">",
        Comparison::GreaterThanEquals => ">=",
        Comparison::LessThan => "<",
        Comparison::LessThanEquals => "<=",
    }
}

/// Whether the ordering a read emits places the nulls of `term` last: its
/// authored placement for a nullable member, whose term states it where it
/// differs from the dialect's, and the dialect's own for any other member,
/// whose term states none whatever the storage holds.
pub(super) fn nulls_last(model: &DomainModel, term: &MemberSortKey, dialect: &Dialect) -> bool {
    if model
        .entity_by_id(term.entity)
        .member(term.member)
        .nullable()
    {
        return term.nulls == NullPlacement::NullsLast;
    }
    match dialect.null_order() {
        NullOrder::Largest => term.direction == SortDirection::Ascending,
    }
}

/// The `order by` term sorting `column` as `term` says. It states a Null
/// Placement only for a `nullable` member, and only where the dialect's own
/// placement differs.
pub(super) fn ordering(
    column: &str,
    term: &MemberSortKey,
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
