//! Navigation: how each operation of a predicate reads the related rows it
//! reaches. A to-one navigation proven to reach at most one row is read through
//! a `left join` its scope shares; every other navigation keeps a correlated
//! scalar subquery of its own, and a quantifier or a match tests its related
//! rows with a correlated `exists`.

use std::sync::Arc;

use crate::model::EntityMetadata;
use crate::object_query::{TemporalSelection, TemporalSelections};
use crate::predicate::{Field, Join, JoinedPredicate, PredicateShape, Reach};
use crate::relationship::RelationshipNavigation;
use crate::temporal_read::axis_members;

/// `condition`, resolved at the row of `entity` that a read at `temporal`
/// selects, with each to-one navigation it reads there shared as a join
/// wherever navigation may share it.
pub(crate) fn navigated(
    condition: PredicateShape,
    entity: EntityMetadata<'_>,
    temporal: TemporalSelections<()>,
) -> JoinedPredicate {
    Scope::new(entity, true, temporal).planned(condition)
}

/// One lexical scope's row under planning: the joins its operations share,
/// in the order they are first demanded.
struct Scope<'m> {
    entity: EntityMetadata<'m>,
    /// Whether the scope's own operations may share joins, and so may the
    /// scopes its quantifiers and matches open at a row it reads.
    sharing: bool,
    /// The root's Temporal Selections, which every row the read reaches
    /// derives its own from.
    temporal: TemporalSelections<()>,
    joins: Vec<Join>,
}

impl<'m> Scope<'m> {
    fn new(entity: EntityMetadata<'m>, sharing: bool, temporal: TemporalSelections<()>) -> Self {
        Self {
            entity,
            sharing,
            temporal,
            joins: Vec::new(),
        }
    }

    /// `condition` planned at this scope's row. A presence is placed after
    /// every other operation, so it can read a join a later one opens.
    fn planned(mut self, condition: PredicateShape) -> JoinedPredicate {
        let placed = self.place(condition);
        let condition = self.present(placed);
        JoinedPredicate {
            joins: self.joins.into(),
            predicate: condition,
        }
    }

    fn place(&mut self, shape: PredicateShape) -> PredicateShape {
        use PredicateShape::{
            And, Between, Compare, EmptyMembership, Group, Match, Membership, Narrow, Not,
            NullCheck, Or, Presence, Quantified, TargetNarrow,
        };
        match shape {
            Compare(operator, field) => Compare(operator, self.field(field)),
            Between(field) => Between(self.field(field)),
            NullCheck { field, is_null } => NullCheck {
                field: self.field(field),
                is_null,
            },
            Match {
                field,
                negated,
                case_insensitive,
                escaped,
            } => Match {
                field: self.field(field),
                negated,
                case_insensitive,
                escaped,
            },
            Membership { field, negated } => Membership {
                field: self.field(field),
                negated,
            },
            EmptyMembership { field, negated } => EmptyMembership {
                field: self.field(field),
                negated,
            },
            And(operands) => And(operands.iter().cloned().map(|op| self.place(op)).collect()),
            Or(operands) => Or(operands.iter().cloned().map(|op| self.place(op)).collect()),
            Not(operand) => Not(Arc::new(self.place(operand.as_ref().clone()))),
            Group(operand) => Group(Arc::new(self.place(operand.as_ref().clone()))),
            Quantified {
                quantifier,
                reach,
                navigation,
                candidates,
                condition,
            } => {
                let reach = self.share(reach, condition.as_deref());
                let sharing = self.sharing && at_row(&reach);
                Quantified {
                    quantifier,
                    condition: condition.map(|condition| {
                        Arc::new(
                            Scope::new(self.target(navigation), sharing, self.temporal)
                                .planned(condition.predicate.clone()),
                        )
                    }),
                    reach,
                    navigation,
                    candidates,
                }
            }
            Narrow { concretes, operand } => Narrow {
                concretes,
                operand: Arc::new(self.place(operand.as_ref().clone())),
            },
            TargetNarrow {
                reach,
                target,
                concretes,
                condition,
            } => TargetNarrow {
                reach: self.share(reach, condition.as_deref()),
                condition: condition.map(|condition| {
                    let target = self.entity.entity_by_id(target);
                    Arc::new(
                        Scope::new(target, false, self.temporal)
                            .planned(condition.predicate.clone()),
                    )
                }),
                target,
                concretes,
            },
            Presence {
                reach,
                navigation,
                condition,
                negated,
                joined,
            } => Presence {
                reach: self.share(reach, condition.as_deref()),
                navigation,
                condition,
                negated,
                joined,
            },
            constant @ PredicateShape::Constant(_) => constant,
        }
    }

    /// Each presence of `shape` placed: read from the join of its target
    /// where another operation shares that target at the row it starts from
    /// and its condition reads that row alone, and otherwise tested with a
    /// correlated `exists` of its own.
    fn present(&self, shape: PredicateShape) -> PredicateShape {
        use PredicateShape::{And, Group, Narrow, Not, Or, Presence};
        match shape {
            And(operands) => And(operands
                .iter()
                .cloned()
                .map(|op| self.present(op))
                .collect()),
            Or(operands) => Or(operands
                .iter()
                .cloned()
                .map(|op| self.present(op))
                .collect()),
            Not(operand) => Not(Arc::new(self.present(operand.as_ref().clone()))),
            Group(operand) => Group(Arc::new(self.present(operand.as_ref().clone()))),
            Narrow { concretes, operand } => Narrow {
                concretes,
                operand: Arc::new(self.present(operand.as_ref().clone())),
            },
            Presence {
                reach,
                navigation,
                condition,
                negated,
                ..
            } => {
                let from = match reach {
                    Reach::Row => Some(None),
                    Reach::Joined(join) => Some(Some(join)),
                    Reach::Navigations { .. } => None,
                };
                let joined = from
                    .and_then(|from| self.found(from, navigation))
                    .filter(|_| condition.as_deref().is_none_or(reads_its_row));
                let sharing = self.sharing && joined.is_none() && at_row(&reach);
                Presence {
                    condition: condition.map(|condition| {
                        Arc::new(
                            Scope::new(self.target(navigation), sharing, self.temporal)
                                .planned(condition.predicate.clone()),
                        )
                    }),
                    reach,
                    navigation,
                    negated,
                    joined,
                }
            }
            shape => shape,
        }
    }

    fn field(&mut self, field: Field) -> Field {
        Field {
            reach: self.share(field.reach, None),
            ..field
        }
    }

    /// `reach` with its leading proven navigations shared as joins of this
    /// scope.
    ///
    /// Where every navigation is proven and the operation reads nothing past
    /// the last target's row, it reads that row's join. Otherwise every proven
    /// navigation it starts with is shared, but never its last, and it
    /// continues through scalar subqueries confined to the last join. Past no
    /// proven navigation it keeps its own scalar subqueries.
    fn share(&mut self, reach: Reach, condition: Option<&JoinedPredicate>) -> Reach {
        let Reach::Navigations {
            from: None,
            navigations,
        } = reach
        else {
            return reach;
        };
        if !self.sharing {
            return Reach::Navigations {
                from: None,
                navigations,
            };
        }
        let proven = navigations
            .iter()
            .take_while(|navigation| self.proven(**navigation))
            .count();
        let shared = if proven == navigations.len() && condition.is_none_or(reads_its_row) {
            navigations.len()
        } else {
            proven.min(navigations.len() - 1)
        };
        let Some(last) = navigations[..shared]
            .iter()
            .fold(None, |from, navigation| Some(self.adopt(from, *navigation)))
        else {
            return Reach::Navigations {
                from: None,
                navigations,
            };
        };
        if shared == navigations.len() {
            Reach::Joined(last)
        } else {
            Reach::Navigations {
                from: Some(last),
                navigations: navigations[shared..].into(),
            }
        }
    }

    /// The join reaching `navigation` from `from`, opened after every earlier
    /// one if no operation shares it yet.
    fn adopt(&mut self, from: Option<usize>, navigation: RelationshipNavigation) -> usize {
        self.found(from, navigation).unwrap_or_else(|| {
            self.joins.push(Join { from, navigation });
            self.joins.len() - 1
        })
    }

    fn found(&self, from: Option<usize>, navigation: RelationshipNavigation) -> Option<usize> {
        self.joins
            .iter()
            .position(|join| join.from == from && join.navigation == navigation)
    }

    /// Whether `navigation` reaches at most one row: its target's rows are
    /// one table's, and at the selections the read reaches them at either
    /// its correlation fixes the family's logical primary key, which one
    /// coordinate on every As-Of Axis narrows to one milestone, or its
    /// correlation and the open end of each axis read at Latest fix every
    /// column of a unique key of that table, which on a temporal table ends
    /// with every axis end. A strict equality never matches a null.
    fn proven(&self, navigation: RelationshipNavigation) -> bool {
        let target = self.target(navigation);
        if !target.reads_one_table() || target.concretes().next().is_none() {
            return false;
        }
        let root = target.family_root();
        let correlated = target.member(navigation.target_member()).name();
        let reached = self.temporal.reached(target);
        let ends: Vec<(&str, bool)> = axis_members(target)
            .map(|axis| {
                let latest = reached.get(axis.dimension) == Some(&TemporalSelection::Latest);
                (target.member(axis.end).name(), latest)
            })
            .collect();
        let fixed = |name: &str| {
            name == correlated || ends.iter().any(|&(end, latest)| latest && end == name)
        };
        let keyed = root
            .key_members()
            .map(|member| root.member(member).name())
            .eq([correlated]);
        // An index names only its declaring entity's own attributes, so the
        // target and its ancestors declare every one over attributes it has.
        let lineage = std::iter::successors(Some(target), |entity| {
            entity
                .inheritance()
                .and_then(|inheritance| inheritance.parent())
        });
        keyed
            || lineage.flat_map(|entity| entity.indices()).any(|index| {
                index.unique()
                    && index
                        .attributes()
                        .map(|attribute| attribute.name())
                        .chain(ends.iter().map(|&(end, _)| end))
                        .all(fixed)
            })
    }

    fn target(&self, navigation: RelationshipNavigation) -> EntityMetadata<'m> {
        self.entity.entity_by_id(navigation.target_entity())
    }
}

/// Whether an operation through `reach` is evaluated at a row of its scope,
/// rather than inside a scalar subquery.
fn at_row(reach: &Reach) -> bool {
    matches!(reach, Reach::Row | Reach::Joined(_))
}

/// Whether a quantifier's or a match's condition reads only the related row it
/// tests: no further navigation, quantifier or match, each of which evaluates
/// other rows.
fn reads_its_row(condition: &JoinedPredicate) -> bool {
    fn reads(shape: &PredicateShape) -> bool {
        match shape {
            PredicateShape::Constant(_) => true,
            PredicateShape::Compare(_, field)
            | PredicateShape::Between(field)
            | PredicateShape::NullCheck { field, .. }
            | PredicateShape::Match { field, .. }
            | PredicateShape::Membership { field, .. }
            | PredicateShape::EmptyMembership { field, .. } => field.reach == Reach::Row,
            PredicateShape::And(operands) | PredicateShape::Or(operands) => {
                operands.iter().all(reads)
            }
            PredicateShape::Not(operand) | PredicateShape::Group(operand) => reads(operand),
            PredicateShape::Narrow { operand, .. } => **operand == PredicateShape::Constant(true),
            PredicateShape::Presence {
                reach, condition, ..
            } => *reach == Reach::Row && condition.is_none(),
            PredicateShape::Quantified { .. } | PredicateShape::TargetNarrow { .. } => false,
        }
    }
    reads(&condition.predicate)
}
