//! Statement text: table aliases numbered in source order, qualified
//! columns, orderings, seeks and predicate terms.

use std::borrow::Cow;
use std::cell::{Cell, RefCell};
use std::fmt::Write as _;

use crate::database_binding::ResolvedBinding;
use crate::dialect::{Dialect, NullOrder};
use crate::model::{DomainModel, EntityMetadata, MemberPosition, NullPlacement, SortDirection};
use crate::object_query::MemberSortKey;
use crate::predicate::{Comparison, Field, JoinedPredicate, PredicateShape, Quantifier, Reach};
use crate::read_planning::RootBind;
use crate::relationship::RelationshipNavigation;
use crate::storage_layout::SlotPosition;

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
pub(super) fn numbered(sql: &str, verbatim: &[Cow<'_, str>]) -> String {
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

/// The equality of each key column of `entity`, quoted, joining its rows to
/// another relation, in key order: the one join a locking read and a grouped
/// effect take on the whole key. `equate` renders each from its place in the
/// key and its column.
pub(super) fn key_join<'c>(
    entity: EntityMetadata<'c>,
    dialect: &Dialect,
    mut equate: impl FnMut(usize, Cow<'c, str>) -> String,
) -> String {
    let layout = entity.layout();
    let columns = layout.map_or(&[][..], |layout| layout.columns());
    entity
        .key_members()
        .filter_map(|member| layout?.slot_of(member))
        .enumerate()
        .map(|(place, slot)| equate(place, dialect.quote(columns[slot.index()].column())))
        .collect::<Vec<_>>()
        .join(" and ")
}

/// A row a statement reads: the alias of its table source, and its entity.
#[derive(Clone, Copy)]
pub(super) struct Row<'m> {
    pub(super) alias: Alias,
    entity: EntityMetadata<'m>,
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
/// handed out so far, and the text it joins verbatim.
pub(super) struct Text<'t> {
    model: &'t DomainModel,
    binding: &'t ResolvedBinding,
    aliases: Cell<usize>,
    pub(super) verbatim: RefCell<Vec<Cow<'t, str>>>,
}

impl<'t> Text<'t> {
    pub(super) fn new(model: &'t DomainModel, binding: &'t ResolvedBinding) -> Self {
        Self {
            model,
            binding,
            aliases: Cell::new(0),
            verbatim: RefCell::default(),
        }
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
        let table = self
            .binding
            .table(row.entity)
            .map_or("", |table| table.sql_reference());
        let table = self.verbatim(Cow::Borrowed(table));
        format!("{table} {SOURCE}{}{CLOSE}", row.alias.0)
    }

    fn slot(&self, row: Row<'t>, slot: SlotPosition) -> String {
        let columns = row
            .entity
            .layout()
            .map_or(&[][..], |layout| layout.columns());
        let column = self.binding.dialect().quote(columns[slot.index()].column());
        format!("{}.{}", row.alias, self.verbatim(column))
    }

    pub(super) fn column(&self, row: Row<'t>, member: MemberPosition) -> String {
        row.entity
            .layout()
            .and_then(|layout| layout.slot_of(member))
            .map_or_else(String::new, |slot| self.slot(row, slot))
    }

    /// Every column of `row`'s layout in table order, then the coordinate of
    /// each term of `order` under the alias `captures` gives it.
    pub(super) fn cells(
        &self,
        row: Row<'t>,
        order: &[MemberSortKey],
        captures: &[String],
    ) -> String {
        let columns = row
            .entity
            .layout()
            .map_or(&[][..], |layout| layout.columns());
        (0..columns.len())
            .map(|slot| self.slot(row, SlotPosition::new(slot)))
            .chain(
                order
                    .iter()
                    .zip(captures)
                    .map(|(term, alias)| format!("{} {alias}", self.column(row, term.member))),
            )
            .collect::<Vec<_>>()
            .join(", ")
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

    /// The join of the relation `source` names to `row` on every key
    /// column, where the relation projects each key column under its own
    /// name.
    pub(super) fn key_join(&self, row: Row<'t>, source: &str) -> String {
        key_join(row.entity, self.binding.dialect(), |_, column| {
            let column = self.verbatim(column);
            format!("{source}.{column} = {}.{column}", row.alias)
        })
    }

    /// The seek admitting the rows `order` places after a coordinate whose
    /// carriers are null where `nulls` says, as `m-sql` expands it: a range
    /// over a non-null leading carrier, then one branch per term, tying
    /// with every term before it and passing its own, each measured against
    /// where the emitted ordering placed nulls. A branch admitting nothing
    /// is left out, and a seek left with none admits no row. Each carrier
    /// it compares is pushed onto `binds` in text order.
    pub(super) fn seek(
        &self,
        row: Row<'t>,
        order: &[MemberSortKey],
        nulls: &[bool],
        binds: &mut Vec<RootBind>,
    ) -> String {
        let dialect = self.binding.dialect();
        let column = |term: &MemberSortKey| self.column(row, term.member);
        let strict = |term: &MemberSortKey, ranged: bool| match (term.direction, ranged) {
            (SortDirection::Ascending, false) => ">",
            (SortDirection::Ascending, true) => ">=",
            (SortDirection::Descending, false) => "<",
            (SortDirection::Descending, true) => "<=",
        };
        let mut parts = Vec::with_capacity(2);
        if !nulls[0] {
            parts.push(format!(
                "{} {} ?",
                column(&order[0]),
                strict(&order[0], true)
            ));
            binds.push(RootBind::Carrier(0));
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
                    conjuncts.push(format!("{} = ?", column(tied)));
                    binds.push(RootBind::Carrier(at));
                }
            }
            let spans = !nulls[depth] && last;
            let after = if nulls[depth] {
                format!("{} is not null", column(term))
            } else {
                binds.push(RootBind::Carrier(depth));
                let passed = format!("{} {} ?", column(term), strict(term, false));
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
                format!("{} {} ?", self.subject(field, rows), comparator(*operator))
            }
            PredicateShape::Between(field) => {
                format!("{} between ? and ?", self.subject(field, rows))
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
                let (subject, pattern) = if *case_insensitive {
                    (format!("lower({subject})"), "lower(?)")
                } else {
                    (subject, "?")
                };
                let operator = if *negated { "not like" } else { "like" };
                let escape = if *escaped { " escape ?" } else { "" };
                format!("{subject} {operator} {pattern}{escape}")
            }
            PredicateShape::Membership { field, negated } => {
                let neutral_type = self
                    .reached(field, rows)
                    .member(field.member)
                    .neutral_type();
                let membership = format!(
                    "{} = any({})",
                    self.subject(field, rows),
                    self.binding.dialect().array_parameter(neutral_type)
                );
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
