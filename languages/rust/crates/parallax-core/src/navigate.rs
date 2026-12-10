//! Navigation: how each operation of a predicate reads the related rows it
//! reaches. A to-one hop proven to reach at most one row is read through a
//! `left join` its scope shares; every other hop keeps a correlated scalar
//! subquery of its own, and a quantifier or a match tests its related rows
//! with a correlated `exists`.

use std::sync::Arc;

use crate::model::EntityMetadata;
use crate::predicate::{Field, Join, PredicateShape, Reach, Selection};
use crate::relationship::Direction;

/// `condition`, resolved at the row of `entity`, with each to-one hop it
/// reads there shared as a join wherever navigation may share it.
pub(crate) fn navigated(condition: PredicateShape, entity: EntityMetadata<'_>) -> Selection {
    Scope::new(entity, true).planned(condition)
}

/// One lexical scope's row under planning: the joins its operations share,
/// in the order they are first demanded.
struct Scope<'m> {
    entity: EntityMetadata<'m>,
    /// Whether the scope's own operations may share joins, and so may the
    /// scopes its quantifiers and matches open at a row it reads.
    sharing: bool,
    joins: Vec<Join>,
}

impl<'m> Scope<'m> {
    fn new(entity: EntityMetadata<'m>, sharing: bool) -> Self {
        Self {
            entity,
            sharing,
            joins: Vec::new(),
        }
    }

    /// `condition` planned at this scope's row. A presence is placed after
    /// every other operation, so it can read a join a later one opens.
    fn planned(mut self, condition: PredicateShape) -> Selection {
        let placed = self.place(condition);
        let condition = self.present(placed);
        Selection {
            joins: self.joins.into(),
            condition,
        }
    }

    fn place(&mut self, shape: PredicateShape) -> PredicateShape {
        use PredicateShape::{
            And, Between, Compare, Group, Match, Membership, Not, NullCheck, Or, Presence,
            Quantified,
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
            And(operands) => And(operands.iter().cloned().map(|op| self.place(op)).collect()),
            Or(operands) => Or(operands.iter().cloned().map(|op| self.place(op)).collect()),
            Not(operand) => Not(Arc::new(self.place(operand.as_ref().clone()))),
            Group(operand) => Group(Arc::new(self.place(operand.as_ref().clone()))),
            Quantified {
                quantifier,
                reach,
                hop,
                condition,
            } => {
                let reach = self.share(reach, condition.as_deref());
                let sharing = self.sharing && at_row(&reach);
                Quantified {
                    quantifier,
                    condition: condition.map(|condition| {
                        Arc::new(
                            Scope::new(self.target(hop), sharing)
                                .planned(condition.condition.clone()),
                        )
                    }),
                    reach,
                    hop,
                }
            }
            Presence {
                reach,
                hop,
                condition,
                negated,
                joined,
            } => Presence {
                reach: self.share(reach, condition.as_deref()),
                hop,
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
        use PredicateShape::{And, Group, Not, Or, Presence};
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
            Presence {
                reach,
                hop,
                condition,
                negated,
                ..
            } => {
                let from = match reach {
                    Reach::Row => Some(None),
                    Reach::Joined(join) => Some(Some(join)),
                    Reach::Hops { .. } => None,
                };
                let joined = from
                    .and_then(|from| self.found(from, hop))
                    .filter(|_| condition.as_deref().is_none_or(reads_its_row));
                let sharing = self.sharing && joined.is_none() && at_row(&reach);
                Presence {
                    condition: condition.map(|condition| {
                        Arc::new(
                            Scope::new(self.target(hop), sharing)
                                .planned(condition.condition.clone()),
                        )
                    }),
                    reach,
                    hop,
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
            member: field.member,
        }
    }

    /// `reach` with its leading proven hops shared as joins of this scope.
    ///
    /// Where every hop is proven and the operation reads nothing past the
    /// last target's row, it reads that row's join. Otherwise every proven
    /// hop it starts with is shared, but never its last, and it continues
    /// through scalar subqueries confined to the last join. Past no proven
    /// hop it keeps its own scalar subqueries.
    fn share(&mut self, reach: Reach, condition: Option<&Selection>) -> Reach {
        let Reach::Hops { from: None, hops } = reach else {
            return reach;
        };
        if !self.sharing {
            return Reach::Hops { from: None, hops };
        }
        let proven = hops.iter().take_while(|hop| self.proven(**hop)).count();
        let shared = if proven == hops.len() && condition.is_none_or(reads_its_row) {
            hops.len()
        } else {
            proven.min(hops.len() - 1)
        };
        let Some(last) = hops[..shared]
            .iter()
            .fold(None, |from, hop| Some(self.adopt(from, *hop)))
        else {
            return Reach::Hops { from: None, hops };
        };
        if shared == hops.len() {
            Reach::Joined(last)
        } else {
            Reach::Hops {
                from: Some(last),
                hops: hops[shared..].into(),
            }
        }
    }

    /// The join reaching `hop` from `from`, opened after every earlier one
    /// if no operation shares it yet.
    fn adopt(&mut self, from: Option<usize>, hop: Direction) -> usize {
        self.found(from, hop).unwrap_or_else(|| {
            self.joins.push(Join { from, hop });
            self.joins.len() - 1
        })
    }

    fn found(&self, from: Option<usize>, hop: Direction) -> Option<usize> {
        self.joins
            .iter()
            .position(|join| join.from == from && join.hop == hop)
    }

    /// Whether `hop` reaches at most one row: its correlation fixes every
    /// column of a unique key of the target's one table, which a strict
    /// equality never matches with a null.
    fn proven(&self, hop: Direction) -> bool {
        let target = self.target(hop);
        let correlated = target.member(hop.target_member()).name();
        target.indices().any(|index| {
            index.unique() && {
                let mut attributes = index.attributes();
                attributes
                    .next()
                    .is_some_and(|attribute| attribute.name() == correlated)
                    && attributes.next().is_none()
            }
        })
    }

    fn target(&self, hop: Direction) -> EntityMetadata<'m> {
        self.entity.entity_by_id(hop.target())
    }
}

/// Whether an operation through `reach` is evaluated at a row of its scope,
/// rather than inside a scalar subquery.
fn at_row(reach: &Reach) -> bool {
    matches!(reach, Reach::Row | Reach::Joined(_))
}

/// Whether a quantifier's or a match's condition reads only the related row
/// it tests: no further hop, quantifier or match, each of which evaluates
/// other rows.
fn reads_its_row(condition: &Selection) -> bool {
    fn reads(shape: &PredicateShape) -> bool {
        match shape {
            PredicateShape::Constant(_) => true,
            PredicateShape::Compare(_, field)
            | PredicateShape::Between(field)
            | PredicateShape::NullCheck { field, .. }
            | PredicateShape::Match { field, .. }
            | PredicateShape::Membership { field, .. } => field.reach == Reach::Row,
            PredicateShape::And(operands) | PredicateShape::Or(operands) => {
                operands.iter().all(reads)
            }
            PredicateShape::Not(operand) | PredicateShape::Group(operand) => reads(operand),
            PredicateShape::Presence {
                reach, condition, ..
            } => *reach == Reach::Row && condition.is_none(),
            PredicateShape::Quantified { .. } => false,
        }
    }
    reads(&condition.condition)
}
