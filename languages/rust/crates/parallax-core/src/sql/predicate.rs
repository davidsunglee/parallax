//! Predicate text: the joins a scope's predicate shares, each term it
//! writes, its quantifiers and presence tests, and its subtype narrowings.

use std::fmt::Write as _;

use super::text::{
    Alias, AliasedRow, FamilyTags, Read, SelectBuilder, key_columns, shares_table, tag_guard,
};
use super::{Placeholder, ReadInput};
use crate::document_codec::extracted_type;
use crate::model::{EntityId, EntityMetadata};
use crate::predicate::{
    Comparison, JoinedPredicate, NavigatedRow, PredicateShape, Quantifier, ReferenceBase, Subject,
    ValueReference,
};
use crate::relationship::RelationshipNavigation;
use crate::value::{NeutralType, Value};
use crate::wire::orders_as_text;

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
fn membership<'m>(row: AliasedRow<'m>, concretes: &[EntityId]) -> Membership<'m> {
    let held = |concrete: EntityMetadata<'_>| concretes.contains(&concrete.id());
    if row.partitioned() {
        return if held(row.entity) {
            Membership::Always
        } else {
            Membership::Never
        };
    }
    match tag_guard(row.entity, concretes, true) {
        Some(guard) => Membership::Tested(guard),
        None if row.entity.concretes().next().is_some_and(held) => Membership::Always,
        None => Membership::Never,
    }
}

/// The rows one lexical scope's operations read: its own, those its joins
/// reach, the derived relation of each of its owner results, and the
/// element its quantifier binds, where it binds one.
pub(super) struct ScopeRows<'m> {
    row: AliasedRow<'m>,
    joins: Vec<AliasedRow<'m>>,
    results: Vec<(String, Vec<String>)>,
    element: Option<Alias>,
}

impl<'m> ScopeRows<'m> {
    fn reached(&self, from: Option<usize>) -> AliasedRow<'m> {
        from.map_or(self.row, |join| self.joins[join])
    }
}

impl<'t> SelectBuilder<'t> {
    fn target(&self, navigation: RelationshipNavigation) -> AliasedRow<'t> {
        self.row(self.model.entity_by_id(navigation.target_entity()))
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
    ) -> Vec<(AliasedRow<'t>, Option<FamilyTags<'t>>)> {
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

    /// The correlation of the row `navigation` reaches, `target`, with the row
    /// it starts from.
    fn correlation(
        &self,
        navigation: RelationshipNavigation,
        target: AliasedRow<'t>,
        from: AliasedRow<'t>,
    ) -> String {
        format!(
            "{} = {}",
            self.column(target, navigation.target_field()),
            self.owned_column(from, navigation.source_entity(), navigation.source_field())
        )
    }

    /// The `left join`s of the joined predicate `joined` from its scope's row
    /// `row`, and the rows of the scope. A join from a concrete's own table
    /// through a relationship another concrete declares is left out, with
    /// every join continuing from it and the owner results of each, which
    /// name no relation: only a narrowing this branch answers false reads
    /// them.
    pub(super) fn joins(
        &self,
        joined: &JoinedPredicate,
        row: AliasedRow<'t>,
    ) -> (String, ScopeRows<'t>) {
        let mut rows = ScopeRows {
            row,
            joins: Vec::with_capacity(joined.joins.len()),
            results: Vec::with_capacity(joined.results.len()),
            element: None,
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
        let text = joined.results.iter().fold(text, |mut text, results| {
            if omitted[results.join] {
                rows.results.push((String::new(), Vec::new()));
                return text;
            }
            let owner = rows.joins[results.join];
            let (relation, joined) = self.owner_results(owner, results);
            rows.results.push(relation);
            text.push_str(&joined);
            text
        });
        (text, rows)
    }

    /// The `left join` of the owner results `results` of `owner`, a joined
    /// target's row, and the derived relation's name: a relation reading the
    /// target's table again, one row per stored row, projecting its key
    /// columns and each quantifier evaluated at that row, joined to the
    /// target's row on the whole key, so a missing target reads no result.
    /// Each quantifier binds its operands where it is written, which is
    /// before the scope's own condition, at the place its first operand
    /// takes among the scope's.
    fn owner_results(
        &self,
        owner: AliasedRow<'t>,
        results: &crate::predicate::OwnerResults,
    ) -> ((String, Vec<String>), String) {
        let row = self.row(owner.entity);
        let keys: Vec<_> = key_columns(owner.entity).collect();
        let names = result_columns(
            &keys
                .iter()
                .map(|(_, column)| column.name())
                .collect::<Vec<_>>(),
            results.cells.len(),
        );
        let rows = ScopeRows {
            row,
            joins: Vec::new(),
            results: Vec::new(),
            element: None,
        };
        let base = self.operands.get();
        let cells: Vec<String> = keys
            .iter()
            .map(|(_, column)| self.qualified(row, column))
            .chain(results.cells.iter().zip(&names).map(|(cell, name)| {
                let name = self.verbatim(name.clone().into());
                self.operands.set(base + cell.operand);
                let joined = JoinedPredicate::unjoined(cell.quantifier.clone());
                let scope = AliasedScope {
                    rows: &rows,
                    joined: &joined,
                };
                let value = self.unknown_as_false(|| self.term(&cell.quantifier, &scope));
                format!("{value} {name}")
            }))
            .collect();
        self.operands.set(base);
        let relation = format!("r{}", self.relations.get());
        self.relations.set(self.relations.get() + 1);
        let on = keys
            .iter()
            .map(|(_, column)| {
                let quoted = self.verbatim(self.dialect().quote(column.name()).into_owned().into());
                format!("{relation}.{quoted} = {}", self.qualified(owner, column))
            })
            .collect::<Vec<_>>()
            .join(" and ");
        let joined = format!(
            " left join (select {} from {}) {relation} on {on}",
            cells.join(", "),
            self.source(row)
        );
        ((relation, names), joined)
    }

    /// The `on` terms of the join `join` and every join it continues from,
    /// in join order: each one's correlation and its temporal terms.
    fn joined_through(&self, scope: &AliasedScope<'_, 't>, join: usize) -> String {
        let mut chain = Vec::new();
        let mut next = Some(join);
        while let Some(index) = next {
            chain.push(index);
            next = scope.joined.joins[index].from;
        }
        chain
            .into_iter()
            .rev()
            .flat_map(|index| {
                let join = scope.joined.joins[index];
                let target = scope.rows.joins[index];
                std::iter::once(self.correlation(
                    join.navigation,
                    target,
                    scope.rows.reached(join.from),
                ))
                .chain(self.reached_terms(target))
            })
            .collect::<Vec<_>>()
            .join(" and ")
    }

    /// `shape` as one term of a junction, where a constant reads as a
    /// comparison that is always or never true.
    pub(super) fn term(&self, shape: &PredicateShape, scope: &AliasedScope<'_, 't>) -> String {
        match shape {
            PredicateShape::Constant(true) => "1 = 1".to_owned(),
            PredicateShape::Constant(false) => "1 = 0".to_owned(),
            PredicateShape::Compare(operator, subject) => self.compare(*operator, subject, scope),
            PredicateShape::Between(subject) => self.between(subject, scope),
            PredicateShape::NullCheck { subject, is_null } => {
                self.null_check(subject, *is_null, scope)
            }
            PredicateShape::Match {
                subject,
                negated,
                case_insensitive,
                escaped,
            } => self.matched(subject, *negated, *case_insensitive, *escaped, scope),
            PredicateShape::Membership { subject, negated } => self.is_in(subject, *negated, scope),
            PredicateShape::EmptyMembership { subject, negated } => {
                self.is_in_none(subject, *negated, scope)
            }
            PredicateShape::Elements {
                quantifier,
                collection,
                condition,
                contained,
            } => self.elements(
                *quantifier,
                collection,
                (condition.as_deref(), *contained),
                scope,
            ),
            PredicateShape::Occupied { reference, negated } => {
                self.occupied(reference, *negated, scope)
            }
            PredicateShape::OwnerResult {
                results,
                cell,
                quantifier,
                operands,
            } => {
                self.skip(*operands);
                let (relation, columns) = &scope.rows.results[*results];
                format!(
                    "coalesce({relation}.{}, {})",
                    columns[*cell],
                    vacuous(*quantifier)
                )
            }
            PredicateShape::And(operands) => operands
                .iter()
                .map(|operand| self.term(operand, scope))
                .collect::<Vec<_>>()
                .join(" and "),
            PredicateShape::Or(operands) => operands
                .iter()
                .map(|operand| self.term(operand, scope))
                .collect::<Vec<_>>()
                .join(" or "),
            PredicateShape::Not(operand) => {
                self.negations.set(self.negations.get() + 1);
                let negated = format!("not {}", self.whole(operand, scope));
                self.negations.set(self.negations.get() - 1);
                negated
            }
            PredicateShape::Group(operand) => format!("({})", self.term(operand, scope)),
            PredicateShape::Quantified {
                quantifier,
                row: navigated,
                navigation,
                candidates,
                condition,
            } => self.quantified(
                *quantifier,
                navigated,
                (*navigation, candidates.as_deref()),
                condition.as_deref(),
                scope,
            ),
            PredicateShape::Narrow { concretes, operand } => {
                self.narrow(concretes, operand, scope, true)
            }
            PredicateShape::TargetNarrow {
                row: navigated,
                concretes,
                condition,
                ..
            } => self.target_narrow(navigated, concretes, condition.as_deref(), scope),
            PredicateShape::Presence {
                row: navigated,
                navigation,
                condition,
                negated,
                joined,
            } => {
                let condition = condition.as_deref();
                if let Some(join) = joined {
                    return self.joined_presence(scope.rows.joins[*join], condition, *negated);
                }
                self.presence(navigated, *navigation, condition, *negated, scope)
            }
        }
    }

    /// Whether the single value object `reference` names is present, or where
    /// `negated` absent: an object there, never unknown.
    fn occupied(
        &self,
        reference: &ValueReference,
        negated: bool,
        scope: &AliasedScope<'_, 't>,
    ) -> String {
        let present = self.referenced(
            reference,
            scope,
            Absence::Default("false"),
            0,
            &|value| {
                let (present, kind) = self.dialect().object_presence(value);
                self.placeholder(Placeholder::Fixed(Value::String(kind.to_owned())));
                present
            },
            Read::Document,
        );
        if negated {
            format!("not {present}")
        } else {
            present
        }
    }
    /// `subject` compared to its operand by `operator`.
    fn compare(
        &self,
        operator: Comparison,
        subject: &Subject,
        scope: &AliasedScope<'_, 't>,
    ) -> String {
        let value = self.subject(subject, Read::Compared(subject.neutral_type), scope);
        let operand = self.compared_operand(subject);
        // A value object's field keeps the negated equality an inequality of
        // its value is.
        match operator {
            Comparison::NotEq if !subject.reference.path.is_empty() => {
                format!("not {value} = {operand}")
            }
            _ => format!("{value} {} {operand}", comparator(operator)),
        }
    }

    /// `subject` between its two operands.
    fn between(&self, subject: &Subject, scope: &AliasedScope<'_, 't>) -> String {
        let value = self.subject(subject, Read::Compared(subject.neutral_type), scope);
        let lower = self.compared_operand(subject);
        format!(
            "{value} between {lower} and {}",
            self.compared_operand(subject)
        )
    }

    /// Whether `subject` is null, or where `is_null` is false not null.
    fn null_check(&self, subject: &Subject, is_null: bool, scope: &AliasedScope<'_, 't>) -> String {
        let check = format!("{} is null", self.subject(subject, Read::Text, scope));
        if is_null {
            check
        } else {
            format!("not {check}")
        }
    }

    /// Whether `subject` is one of its operand's values, or where `negated`
    /// none of them.
    fn is_in(&self, subject: &Subject, negated: bool, scope: &AliasedScope<'_, 't>) -> String {
        let value = self.subject(subject, Read::Compared(subject.neutral_type), scope);
        let (element, operand) = self.compared(subject);
        let membership = self.membership(&value, element, Placeholder::Array(element, operand));
        if negated {
            format!("not {membership}")
        } else {
            membership
        }
    }

    /// Membership of `subject` in no value, or where `negated` its negation.
    /// An empty array would be false for a null subject too, and its
    /// negation would select that row.
    fn is_in_none(&self, subject: &Subject, negated: bool, scope: &AliasedScope<'_, 't>) -> String {
        let value = self.subject(subject, Read::Compared(subject.neutral_type), scope);
        let membership = format!("({value} is null and null)");
        if negated {
            format!("not {membership}")
        } else {
            membership
        }
    }

    /// The `like` match of `field` against the pattern bound next, with
    /// the escape character bound after it where `escaped`.
    fn matched(
        &self,
        subject: &Subject,
        negated: bool,
        case_insensitive: bool,
        escaped: bool,
        scope: &AliasedScope<'_, 't>,
    ) -> String {
        let subject = self.subject(subject, Read::Text, scope);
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
    /// row `navigated` names, making `condition` true where it states one,
    /// or, `negated`, that it reaches none.
    fn presence(
        &self,
        navigated: &NavigatedRow,
        navigation: RelationshipNavigation,
        condition: Option<&JoinedPredicate>,
        negated: bool,
        scope: &AliasedScope<'_, 't>,
    ) -> String {
        let present = |row: AliasedRow<'t>| {
            let exists = self.exists(navigation, row, None, condition, false);
            exists.unwrap_or_else(|| "1 = 0".to_owned())
        };
        let binds = condition.map_or(0, |condition| condition.predicate.operands());
        let present = self.reaching(navigated, scope, &present, Absence::Default("false"), binds);
        match (negated, present.as_str()) {
            (true, "1 = 0") => "1 = 1".to_owned(),
            (true, _) => format!("not {present}"),
            (false, _) => present,
        }
    }

    /// A quantifier: `any` asks for a related row making its condition
    /// true, `none` for none, and `all` for none leaving it false or
    /// unknown. Through a navigation reaching no row, no related row exists.
    fn quantified(
        &self,
        quantifier: Quantifier,
        navigated: &NavigatedRow,
        (navigation, candidates): (RelationshipNavigation, Option<&[EntityId]>),
        condition: Option<&JoinedPredicate>,
        scope: &AliasedScope<'_, 't>,
    ) -> String {
        let quantify = |row: AliasedRow<'t>| {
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
        let binds = condition.map_or(0, |condition| condition.predicate.operands());
        self.reaching(navigated, scope, &quantify, Absence::Default(empty), binds)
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
        scope: &AliasedScope<'_, 't>,
        grouped: bool,
    ) -> String {
        let unconditional = *operand == PredicateShape::Constant(true);
        match membership(scope.rows.row, concretes) {
            Membership::Tested(guard) if !unconditional => {
                let operand = self.conjunct(operand, scope);
                let narrowed = format!("{operand} and {}", self.tag_test(scope.rows.row, &guard));
                if grouped {
                    format!("({narrowed})")
                } else {
                    narrowed
                }
            }
            Membership::Tested(guard) => self.tag_test(scope.rows.row, &guard),
            Membership::Always if unconditional => "1 = 1".to_owned(),
            Membership::Always if grouped => self.whole(operand, scope),
            Membership::Always => self.term(operand, scope),
            Membership::Never => {
                self.skip(operand.operands());
                "1 = 0".to_owned()
            }
        }
    }

    /// The narrowing of the to-one target `navigated` names: present, one of
    /// `concretes`, and making `condition` true where it states one. A
    /// joined target is tested at its row; otherwise each navigation's subquery
    /// selects the test, which an absent target answers false, and with a
    /// condition carries it in the Boolean result envelope, so a selected
    /// target's unknown stays apart from an absent one.
    fn target_narrow(
        &self,
        navigated: &NavigatedRow,
        concretes: &[EntityId],
        condition: Option<&JoinedPredicate>,
        scope: &AliasedScope<'_, 't>,
    ) -> String {
        let dialect = self.binding.dialect();
        let operand = |row: AliasedRow<'t>, condition: &JoinedPredicate| {
            let rows = ScopeRows {
                row,
                joins: Vec::new(),
                results: Vec::new(),
                element: None,
            };
            let scope = AliasedScope {
                rows: &rows,
                joined: condition,
            };
            self.term(&condition.predicate, &scope)
        };
        if let NavigatedRow::Joined(join) = navigated {
            let row = scope.rows.joins[*join];
            let key = row.entity.key_fields().next();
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
        let at = |row: AliasedRow<'t>| {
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
                    self.skip(condition.predicate.operands());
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
        let Some(binds) = condition.map(|condition| condition.predicate.operands()) else {
            return self.reaching(navigated, scope, &at, Absence::Default("false"), 0);
        };
        let absent = dialect.boolean_envelope("false");
        dialect.boolean_unenveloped(&self.reaching(
            navigated,
            scope,
            &at,
            Absence::Default(&absent),
            binds,
        ))
    }

    /// `shape` as the whole condition of a select, where a narrowing needs
    /// no parentheses of its own.
    pub(super) fn top(&self, shape: &PredicateShape, scope: &AliasedScope<'_, 't>) -> String {
        match shape {
            PredicateShape::Narrow { concretes, operand } => {
                self.narrow(concretes, operand, scope, false)
            }
            shape => self.term(shape, scope),
        }
    }

    /// `shape` as one term that no neighbouring operator re-associates: a
    /// junction in parentheses.
    fn whole(&self, shape: &PredicateShape, scope: &AliasedScope<'_, 't>) -> String {
        match shape {
            PredicateShape::And(_) | PredicateShape::Or(_) => {
                format!("({})", self.term(shape, scope))
            }
            shape => self.term(shape, scope),
        }
    }

    /// `shape` conjoined beside another term: a disjunction in parentheses,
    /// so the conjunction cannot re-associate into its last branch.
    fn conjunct(&self, shape: &PredicateShape, scope: &AliasedScope<'_, 't>) -> String {
        match shape {
            PredicateShape::Or(_) => format!("({})", self.term(shape, scope)),
            shape => self.term(shape, scope),
        }
    }

    /// The value `subject`'s reference names, read as `read` says: of the
    /// row it reaches, and past a navigation without candidates a null of its
    /// type; or of the element its quantifier binds.
    fn subject(&self, subject: &Subject, read: Read, scope: &AliasedScope<'_, 't>) -> String {
        let unknown = match (&subject.reference.base, read) {
            (ReferenceBase::Field(field), _)
                if subject.reference.path.is_empty() && !self.resident(&subject.reference) =>
            {
                let attribute = self.model.entity_by_id(field.owner).field(field.position);
                self.dialect()
                    .typed_null(attribute.neutral_type(), attribute.max_length())
            }
            (_, Read::Compared(neutral_type)) if !orders_as_text(neutral_type) => {
                self.dialect().typed_null(neutral_type, None)
            }
            _ => self.dialect().typed_null(NeutralType::String, None),
        };
        if subject.reference.base == ReferenceBase::Element && subject.reference.path.is_empty() {
            let element = scope.rows.element.unwrap_or_else(|| unreachable!());
            return self.scalar_element(element, subject.neutral_type, read);
        }
        self.referenced(
            &subject.reference,
            scope,
            Absence::Unknown(&unknown),
            0,
            &|value| value.to_owned(),
            read,
        )
    }

    /// What `at` answers of the value `reference` names, read as `read` says:
    /// at its field's row, as [`reaching`](Self::reaching) says, answering as
    /// `absence` says past a navigation reaching no row, or at the element its
    /// quantifier binds. `at` binds `binds` operands.
    fn referenced(
        &self,
        reference: &ValueReference,
        scope: &AliasedScope<'_, 't>,
        absence: Absence<'_>,
        binds: usize,
        at: &dyn Fn(&str) -> String,
        read: Read,
    ) -> String {
        match &reference.base {
            ReferenceBase::Element => {
                let element = scope.rows.element.unwrap_or_else(|| unreachable!());
                let value = format!("{element}.value");
                let segments: Vec<&str> = reference.path.iter().map(AsRef::as_ref).collect();
                at(&self.document_value(&value, &segments, read))
            }
            ReferenceBase::Field(field) => {
                self.reaching(
                    &field.row,
                    scope,
                    &|row| {
                        at(&self.field_value(
                            row,
                            (field.owner, field.position),
                            &reference.path,
                            read,
                        ))
                    },
                    absence,
                    binds,
                )
            }
        }
    }

    /// Whether `reference` names a value a document holds.
    fn resident(&self, reference: &ValueReference) -> bool {
        reference.resident(|owner| self.model.entity_by_id(owner))
    }

    /// The type the next operand, compared with `subject`, binds in, and
    /// the operand: the type a document's stored leaf is read in where
    /// `subject` reads one, its declared type otherwise.
    fn compared(&self, subject: &Subject) -> (NeutralType, ReadInput) {
        match self.next_operand() {
            ReadInput::Operand(operand) if self.resident(&subject.reference) => (
                extracted_type(subject.neutral_type),
                ReadInput::Extracted(operand),
            ),
            operand => (subject.neutral_type, operand),
        }
    }

    /// The `?` of the next operand, compared with `subject`.
    fn compared_operand(&self, subject: &Subject) -> &'static str {
        let (_, operand) = self.compared(subject);
        self.placeholder(Placeholder::Scalar(operand))
    }

    /// A quantifier over the collection a document holds at `collection`:
    /// where `contained`, whether the collection contains the document it
    /// binds, coalesced to false where `none` negates it or a `not` could
    /// observe its unknown; otherwise an `exists` over its elements, an
    /// array's and none of anything else's, where `any` asks for an
    /// element making `condition` true, `none` for none, and `all` for none
    /// leaving it false or unknown. Past a navigation reaching no row, the
    /// collection holds no element.
    fn elements(
        &self,
        quantifier: Quantifier,
        collection: &ValueReference,
        (condition, contained): (Option<&PredicateShape>, bool),
        scope: &AliasedScope<'_, 't>,
    ) -> String {
        let dialect = self.dialect();
        let quantify = |document: &str| {
            if contained {
                let contains = dialect.containment(document);
                self.placeholder(Placeholder::Json(self.next_operand()));
                return match quantifier {
                    Quantifier::None => format!("not coalesce({contains}, false)"),
                    _ if self.negations.get() > 0 => format!("coalesce({contains}, false)"),
                    _ => contains,
                };
            }
            let (guard, [kind, empty]) = dialect.array_guard(document);
            self.placeholder(Placeholder::Fixed(Value::String(kind.to_owned())));
            self.placeholder(Placeholder::Fixed(Value::String(empty.to_owned())));
            let element = self.alias();
            let source = element.introducing(&dialect.array_elements(&guard));
            let interior = condition.map(|condition| {
                let rows = ScopeRows {
                    row: scope.rows.row,
                    joins: Vec::new(),
                    results: Vec::new(),
                    element: Some(element),
                };
                let joined = JoinedPredicate::unjoined(condition.clone());
                let scope = AliasedScope {
                    rows: &rows,
                    joined: &joined,
                };
                self.unknown_as_false(|| self.term(condition, &scope))
            });
            match (quantifier, interior) {
                (Quantifier::All, Some(interior)) => {
                    format!("not exists (select 1 from {source} where not ({interior}) is true)")
                }
                (Quantifier::None, interior) => format!(
                    "not exists (select 1 from {source}{})",
                    interior.map_or_else(String::new, |interior| format!(" where {interior}"))
                ),
                (_, interior) => format!(
                    "exists (select 1 from {source}{})",
                    interior.map_or_else(String::new, |interior| format!(" where {interior}"))
                ),
            }
        };
        let default = vacuous(quantifier);
        let binds = if contained {
            1
        } else {
            condition.map_or(0, PredicateShape::operands)
        };
        let start = self.operands.get();
        let answer = self.referenced(
            collection,
            scope,
            Absence::Default(default),
            binds,
            &|document| {
                self.operands.set(start);
                quantify(document)
            },
            Read::Document,
        );
        self.operands.set(start + binds);
        answer
    }

    /// What `at` answers at the row `navigated` names. Through navigations each
    /// is a correlated scalar subquery selecting the next, so it asserts its
    /// own cardinality where it is evaluated, and answers as `absence` says
    /// where a navigation reaches no row. The text then continues past the
    /// `binds` operands `at` binds, which a navigation without candidates
    /// leaves unwritten.
    fn reaching(
        &self,
        navigated: &NavigatedRow,
        scope: &AliasedScope<'_, 't>,
        at: &dyn Fn(AliasedRow<'t>) -> String,
        absence: Absence<'_>,
        binds: usize,
    ) -> String {
        let start = self.operands.get();
        let answer = match navigated {
            NavigatedRow::Scope => at(scope.rows.row),
            NavigatedRow::Joined(join) => at(scope.rows.joins[*join]),
            NavigatedRow::Navigations { from, navigations } => {
                let confined = from.map(|join| move || self.joined_through(scope, join));
                let confined = confined.as_ref().map(|terms| terms as &dyn Fn() -> String);
                let from = scope.rows.reached(*from);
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
        from: AliasedRow<'t>,
        navigations: &[RelationshipNavigation],
        confined: Option<&dyn Fn() -> String>,
        at: &dyn Fn(AliasedRow<'t>) -> String,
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
        from: AliasedRow<'t>,
        candidates: Option<&[EntityId]>,
        condition: Option<&JoinedPredicate>,
        counterexample: bool,
    ) -> Option<String> {
        let start = self.operands.get();
        let count = condition.map_or(0, |condition| condition.predicate.operands());
        let branches: Vec<String> = self
            .candidates(navigation, candidates)
            .into_iter()
            .map(|(target, guard)| {
                self.operands.set(start);
                let correlation = self.correlation(navigation, target, from);
                let interior = |condition: &JoinedPredicate| {
                    let (joins, rows) = self.joins(condition, target);
                    let scope = AliasedScope {
                        rows: &rows,
                        joined: condition,
                    };
                    let interior = if counterexample {
                        format!("not ({}) is true", self.top(&condition.predicate, &scope))
                    } else if let PredicateShape::Narrow { .. } = condition.predicate {
                        self.top(&condition.predicate, &scope)
                    } else {
                        self.conjunct(&condition.predicate, &scope)
                    };
                    (joins, Some(interior))
                };
                let (joins, interior) = condition.map_or((String::new(), None), |condition| {
                    self.unknown_as_false(|| interior(condition))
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
        target: AliasedRow<'t>,
        condition: Option<&JoinedPredicate>,
        negated: bool,
    ) -> String {
        let key = target.entity.key_fields().next();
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
            results: Vec::new(),
            element: None,
        };
        let scope = AliasedScope {
            rows: &rows,
            joined: condition,
        };
        let present = format!(
            "case when {absent} then false else ({}) is true end",
            self.term(&condition.predicate, &scope)
        );
        if negated {
            format!("not {present}")
        } else {
            present
        }
    }
}

/// What `quantifier` answers of a collection holding no element.
fn vacuous(quantifier: Quantifier) -> &'static str {
    if quantifier == Quantifier::Any {
        "false"
    } else {
        "true"
    }
}

/// The name of each of `count` result columns of owner results, `q0`,
/// `q1`, .., skipping any a key column of the same relation spells.
fn result_columns(keys: &[&str], count: usize) -> Vec<String> {
    (0..)
        .map(|index| format!("q{index}"))
        .filter(|name| !keys.contains(&name.as_str()))
        .take(count)
        .collect()
}

/// A scope's rows beside the joined predicate whose joins reach them.
pub(super) struct AliasedScope<'r, 'm> {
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
