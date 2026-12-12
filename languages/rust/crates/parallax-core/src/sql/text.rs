//! Statement text: table aliases numbered in source order, qualified
//! columns, orderings, seeks and predicate terms.

use std::borrow::Cow;
use std::cell::{Cell, RefCell};
use std::fmt::Write as _;

use super::{Placeholder, ReadInput};
use crate::database_binding::ResolvedBinding;
use crate::dialect::{Dialect, NullOrder};
use crate::model::{DomainModel, EntityMetadata, MemberPosition, NullPlacement, SortDirection};
use crate::neutral_type::NeutralType;
use crate::object_query::MemberSortKey;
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
/// for an abstract position of a table-per-hierarchy family its first
/// concrete's, which stores each member the position declares in the column
/// every concrete of the shared table stores it in.
fn stored_through(entity: EntityMetadata<'_>) -> Option<EntityMapping<'_>> {
    entity.mapping().or_else(|| {
        entity
            .placement()
            .filter(Placement::table_per_hierarchy)
            .and_then(|placement| placement.concretes().next())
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
/// tag of each concrete a statement of one participant's rows reads.
#[derive(Clone)]
pub(super) struct FamilyTags<'m> {
    /// The column's place in table order.
    pub(super) position: usize,
    pub(super) column: &'m Column,
    /// Each concrete's tag, in canonical order.
    pub(super) tags: Box<[&'m Value]>,
    /// Whether the statement tests the tag: every participant's does but
    /// the root's, whose read spans the whole table.
    pub(super) guarded: bool,
}

impl<'m> FamilyTags<'m> {
    /// The tag of the one concrete subtype a write addresses.
    pub(super) fn written(&self) -> &'m Value {
        self.tags[0]
    }
}

/// The tags every statement of `entity`'s rows reads and tests, where it
/// is a participant of a family sharing one table: the one place a
/// statement learns its tag column and tags.
pub(super) fn family_tags(entity: EntityMetadata<'_>) -> Option<FamilyTags<'_>> {
    let placement = entity.placement().filter(Placement::table_per_hierarchy)?;
    let table = stored_through(entity)?.table();
    let position = table.tag_column()?;
    let tags = placement
        .concretes()
        .filter_map(|concrete| concrete.placement()?.tag())
        .collect();
    Some(FamilyTags {
        position: position.index(),
        column: table.column(position),
        tags,
        guarded: placement.root().id() != entity.id(),
    })
}

/// The columns of `entity`'s key members, in key order: the identity of
/// each of its rows, which a locking read and a grouped effect both match.
pub(super) fn key_columns(entity: EntityMetadata<'_>) -> impl Iterator<Item = &Column> + '_ {
    entity
        .key_members()
        .filter_map(move |member| member_column(entity, member))
}

/// The equality of each key column of `entity`, quoted, joining its rows to
/// another relation, in key order: the one join a locking read and a grouped
/// effect take on the whole key. `equate` renders each from its place in the
/// key and its column.
pub(super) fn key_join<'c>(
    entity: EntityMetadata<'c>,
    dialect: &Dialect,
    mut equate: impl FnMut(usize, Cow<'c, str>) -> String,
) -> String {
    key_columns(entity)
        .enumerate()
        .map(|(place, column)| equate(place, dialect.quote(column.name())))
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

/// What a read's text is written from: the model, its binding, the aliases
/// handed out so far, the text it joins verbatim, and the placeholder of
/// each `?` written so far, the predicate's operands counted among them.
pub(super) struct Text<'t> {
    model: &'t DomainModel,
    binding: &'t ResolvedBinding,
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
            aliases: Cell::new(0),
            verbatim: RefCell::default(),
            placeholders: RefCell::default(),
            operands: Cell::new(0),
        }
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
                    &self.column(row, term.member),
                    term,
                    row.entity.member(term.member).nullable(),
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
        let column = |term: &MemberSortKey| self.column(row, term.member);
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
            let last = nulls_last(row.entity, term, dialect);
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
            self.column(from, navigation.source_member())
        )
    }

    /// The `left join`s of the joined predicate `joined` from its scope's row
    /// `row`, and the rows of the scope.
    pub(super) fn joins(&self, joined: &JoinedPredicate, row: Row<'t>) -> (String, ScopeRows<'t>) {
        let mut rows = ScopeRows {
            row,
            joins: Vec::with_capacity(joined.joins.len()),
        };
        let text = joined.joins.iter().fold(String::new(), |mut text, join| {
            let from = rows.reached(join.from);
            let target = self.target(join.navigation);
            rows.joins.push(target);
            let _ = write!(
                text,
                " left join {} on {}",
                self.source(target),
                self.correlation(join.navigation, target, from)
            );
            text
        });
        (text, rows)
    }

    /// The `on` terms of the join `join` and every join it continues from,
    /// in join order.
    fn joined_through(&self, scoped: &Scoped<'_, 't>, join: usize) -> String {
        let mut chain = Vec::new();
        let mut next = Some(join);
        while let Some(index) = next {
            let join = scoped.joined.joins[index];
            chain.push(self.correlation(
                join.navigation,
                scoped.rows.joins[index],
                scoped.rows.reached(join.from),
            ));
            next = join.from;
        }
        chain.reverse();
        chain.join(" and ")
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
            } => {
                let subject = self.subject(field, rows);
                let pattern = self.operand();
                let (subject, pattern) = if *case_insensitive {
                    (format!("lower({subject})"), format!("lower({pattern})"))
                } else {
                    (subject, pattern.to_owned())
                };
                let operator = if *negated { "not like" } else { "like" };
                let escape = escaped.then(|| self.operand()).map_or("", |_| " escape ?");
                format!("{subject} {operator} {pattern}{escape}")
            }
            PredicateShape::Membership { field, negated } => {
                let neutral_type = self
                    .reached(field, rows)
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
                condition,
            } => self.quantified(*quantifier, reach, *navigation, condition.as_deref(), rows),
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
                let present =
                    |row: Row<'t>| self.exists(*navigation, row, condition.as_deref(), false);
                let present = self.reaching(reach, rows, &present, Some("false"));
                if *negated {
                    format!("not {present}")
                } else {
                    present
                }
            }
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
        navigation: RelationshipNavigation,
        condition: Option<&JoinedPredicate>,
        rows: &Scoped<'_, 't>,
    ) -> String {
        let quantify = |row: Row<'t>| {
            let exists = self.exists(navigation, row, condition, quantifier == Quantifier::All);
            if quantifier == Quantifier::Any {
                exists
            } else {
                format!("not {exists}")
            }
        };
        let empty = if quantifier == Quantifier::Any {
            "false"
        } else {
            "true"
        };
        self.reaching(reach, rows, &quantify, Some(empty))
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

    fn reached(&self, field: &Field, rows: &Scoped<'_, 't>) -> EntityMetadata<'t> {
        match &field.reach {
            Reach::Row => rows.rows.row.entity,
            Reach::Joined(join) => rows.rows.joins[*join].entity,
            Reach::Navigations { navigations, .. } => self.model.entity_by_id(
                navigations
                    .last()
                    .map_or_else(|| unreachable!(), |navigation| navigation.target_entity()),
            ),
        }
    }

    /// The value an operation compares: its member of the row it reaches.
    fn subject(&self, field: &Field, rows: &Scoped<'_, 't>) -> String {
        self.reaching(
            &field.reach,
            rows,
            &|row| self.column(row, field.member),
            None,
        )
    }

    /// What `at` answers at the row `reach` reaches. Through navigations each
    /// is a correlated scalar subquery selecting the next, so it asserts its
    /// own cardinality where it is evaluated, and a Boolean answer takes
    /// `absent` where a navigation reaches no row.
    fn reaching(
        &self,
        reach: &Reach,
        rows: &Scoped<'_, 't>,
        at: &dyn Fn(Row<'t>) -> String,
        absent: Option<&str>,
    ) -> String {
        match reach {
            Reach::Row => at(rows.rows.row),
            Reach::Joined(join) => at(rows.rows.joins[*join]),
            Reach::Navigations { from, navigations } => {
                let confined = from.map(|join| self.joined_through(rows, join));
                self.scalar(rows.rows.reached(*from), navigations, confined, at, absent)
            }
        }
    }

    /// The correlated scalar subquery of the first of `navigations` from
    /// `from`, selecting what the rest answer at the row the last reaches. A
    /// subquery confined to a join repeats the join's terms after its own.
    fn scalar(
        &self,
        from: Row<'t>,
        navigations: &[RelationshipNavigation],
        confined: Option<String>,
        at: &dyn Fn(Row<'t>) -> String,
        absent: Option<&str>,
    ) -> String {
        let (navigation, rest) = navigations.split_first().unwrap_or_else(|| unreachable!());
        let target = self.target(*navigation);
        let value = if rest.is_empty() {
            at(target)
        } else {
            self.scalar(target, rest, None, at, absent)
        };
        let correlation = self.correlation(*navigation, target, from);
        let terms = confined.map_or(correlation.clone(), |confined| {
            format!("{correlation} and {confined}")
        });
        let subquery = format!(
            "(select {value} from {} where {terms})",
            self.source(target)
        );
        absent.map_or(subquery.clone(), |absent| {
            format!("coalesce({subquery}, {absent})")
        })
    }

    /// A correlated `exists` of a related row of `navigation` from `from`
    /// making `condition` true, or, `counterexample`, not true.
    fn exists(
        &self,
        navigation: RelationshipNavigation,
        from: Row<'t>,
        condition: Option<&JoinedPredicate>,
        counterexample: bool,
    ) -> String {
        let target = self.target(navigation);
        let correlation = self.correlation(navigation, target, from);
        let (joins, interior) = condition.map_or((String::new(), None), |condition| {
            let (joins, rows) = self.joins(condition, target);
            let scoped = Scoped {
                rows: &rows,
                joined: condition,
            };
            let interior = if counterexample {
                format!("not ({}) is true", self.term(&condition.predicate, &scoped))
            } else {
                self.conjunct(&condition.predicate, &scoped)
            };
            (joins, Some(interior))
        });
        let terms = interior.map_or(correlation.clone(), |interior| {
            format!("{correlation} and {interior}")
        });
        format!(
            "exists (select 1 from {}{joins} where {terms})",
            self.source(target)
        )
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
pub(super) fn nulls_last(
    entity: EntityMetadata<'_>,
    term: &MemberSortKey,
    dialect: &Dialect,
) -> bool {
    if entity.member(term.member).nullable() {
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
