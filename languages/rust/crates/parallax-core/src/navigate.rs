//! Navigation: how each operation of a predicate reads the related rows it
//! reaches. A to-one navigation proven to reach at most one row is read through
//! a `left join` its scope shares; every other navigation keeps a correlated
//! scalar subquery of its own, and a quantifier or a match tests its related
//! rows with a correlated `exists`.

use std::sync::Arc;

use crate::model::{EntityId, EntityMetadata};
use crate::object_query::{TemporalSelection, TemporalSelections};
use crate::predicate::{
    FieldReference, JoinedPredicate, NavigatedRow, OwnerCell, OwnerResults, PredicateShape,
    Quantifier, ReferenceBase, SharedJoin, Subject, ValueReference,
};
use crate::relationship::RelationshipNavigation;
use crate::temporal_read::axis_fields;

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
/// in the order they are first demanded, the quantifiers it reads from each
/// join's owner results, and how many operands the operations placed so far
/// bind.
struct Scope<'m> {
    entity: EntityMetadata<'m>,
    /// Whether the scope's own operations may share joins, and so may the
    /// scopes its quantifiers and matches open at a row it reads.
    sharing: bool,
    /// The root's Temporal Selections, which every row the read reaches
    /// derives its own from.
    temporal: TemporalSelections<()>,
    joins: Vec<SharedJoin>,
    results: Vec<(usize, Vec<OwnerCell>)>,
    operands: usize,
}

impl<'m> Scope<'m> {
    fn new(entity: EntityMetadata<'m>, sharing: bool, temporal: TemporalSelections<()>) -> Self {
        Self {
            entity,
            sharing,
            temporal,
            joins: Vec::new(),
            results: Vec::new(),
            operands: 0,
        }
    }

    /// `condition` planned at this scope's row. A presence is placed after
    /// every other operation, so it can read a join a later one opens.
    fn planned(mut self, condition: PredicateShape) -> JoinedPredicate {
        let placed = self.place(condition);
        let condition = self.present(placed);
        JoinedPredicate {
            joins: self.joins.into(),
            results: self
                .results
                .into_iter()
                .map(|(join, cells)| OwnerResults {
                    join,
                    cells: cells.into(),
                })
                .collect(),
            predicate: condition,
        }
    }

    /// `shape` with each operation placed, its operands counted where it
    /// is placed.
    fn place(&mut self, shape: PredicateShape) -> PredicateShape {
        use PredicateShape::{And, Group, Narrow, Not, Or};
        match shape {
            And(operands) => And(operands.iter().cloned().map(|op| self.place(op)).collect()),
            Or(operands) => Or(operands.iter().cloned().map(|op| self.place(op)).collect()),
            Not(operand) => Not(Arc::new(self.place(operand.as_ref().clone()))),
            Group(operand) => Group(Arc::new(self.place(operand.as_ref().clone()))),
            Narrow { concretes, operand } => Narrow {
                concretes,
                operand: Arc::new(self.place(operand.as_ref().clone())),
            },
            operation => {
                let operands = operation.operands();
                let placed = self.operation(operation);
                self.operands += operands;
                placed
            }
        }
    }

    /// One operation placed, which reads no other operation of its scope.
    fn operation(&mut self, shape: PredicateShape) -> PredicateShape {
        use PredicateShape::{
            Between, Compare, Elements, EmptyMembership, Match, Membership, NullCheck, Occupied,
            Presence, Quantified, TargetNarrow,
        };
        match shape {
            Compare(operator, subject) => Compare(operator, self.subject(subject)),
            Between(subject) => Between(self.subject(subject)),
            NullCheck { subject, is_null } => NullCheck {
                subject: self.subject(subject),
                is_null,
            },
            Match {
                subject,
                negated,
                case_insensitive,
                escaped,
            } => Match {
                subject: self.subject(subject),
                negated,
                case_insensitive,
                escaped,
            },
            Membership { subject, negated } => Membership {
                subject: self.subject(subject),
                negated,
            },
            EmptyMembership { subject, negated } => EmptyMembership {
                subject: self.subject(subject),
                negated,
            },
            Occupied { reference, negated } => Occupied {
                reference: self.located(reference, true),
                negated,
            },
            Elements {
                quantifier,
                collection,
                condition,
                contained,
            } => {
                let safe = condition
                    .as_deref()
                    .is_none_or(|condition| safe(condition, self.entity));
                let collection = self.located(collection, safe);
                let elements = Elements {
                    quantifier,
                    collection,
                    condition,
                    contained,
                };
                self.collected(elements)
            }
            Quantified {
                quantifier,
                row,
                navigation,
                candidates,
                condition,
            } => self.quantified(quantifier, (row, navigation), candidates, condition),
            TargetNarrow {
                row,
                target,
                concretes,
                condition,
            } => TargetNarrow {
                row: self.share(row, condition.as_deref()),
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
                row,
                navigation,
                condition,
                negated,
                joined,
            } => Presence {
                row: self.share(row, condition.as_deref()),
                navigation,
                condition,
                negated,
                joined,
            },
            shape => shape,
        }
    }

    /// A relationship quantifier, the row it reads shared where it can be, and
    /// its condition planned in a scope of the target's own.
    fn quantified(
        &mut self,
        quantifier: Quantifier,
        (row, navigation): (NavigatedRow, RelationshipNavigation),
        candidates: Option<Arc<[EntityId]>>,
        condition: Option<Arc<JoinedPredicate>>,
    ) -> PredicateShape {
        let row = self.share(row, condition.as_deref());
        let sharing = self.sharing && at_row(&row);
        PredicateShape::Quantified {
            quantifier,
            condition: condition.map(|condition| {
                Arc::new(
                    Scope::new(self.target(navigation), sharing, self.temporal)
                        .planned(condition.predicate.clone()),
                )
            }),
            row,
            navigation,
            candidates,
        }
    }

    /// `elements`, read from its owner's results where its collection is a
    /// joined target's own: evaluated there once per row of the target's
    /// table, at that row, its first operand at the place the scope's
    /// operands have reached.
    fn collected(&mut self, elements: PredicateShape) -> PredicateShape {
        let PredicateShape::Elements {
            quantifier,
            collection:
                ValueReference {
                    base:
                        ReferenceBase::Field(FieldReference {
                            row: NavigatedRow::Joined(join),
                            owner,
                            position,
                        }),
                    path,
                },
            condition,
            contained,
        } = elements
        else {
            return elements;
        };
        let operands = elements_operands(condition.as_deref(), contained);
        let at_row = PredicateShape::Elements {
            quantifier,
            collection: ValueReference {
                base: ReferenceBase::Field(FieldReference {
                    row: NavigatedRow::Scope,
                    owner,
                    position,
                }),
                path,
            },
            condition,
            contained,
        };
        let results = self
            .results
            .iter()
            .position(|(owner, _)| *owner == join)
            .unwrap_or_else(|| {
                self.results.push((join, Vec::new()));
                self.results.len() - 1
            });
        let cells = &mut self.results[results].1;
        cells.push(OwnerCell {
            operand: self.operands,
            quantifier: at_row,
        });
        PredicateShape::OwnerResult {
            results,
            cell: cells.len() - 1,
            quantifier,
            operands,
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
                row,
                navigation,
                condition,
                negated,
                ..
            } => {
                let from = match row {
                    NavigatedRow::Scope => Some(None),
                    NavigatedRow::Joined(join) => Some(Some(join)),
                    NavigatedRow::Navigations { .. } => None,
                };
                let joined = from
                    .and_then(|from| self.found(from, navigation))
                    .filter(|_| {
                        let target = self.target(navigation);
                        condition
                            .as_deref()
                            .is_none_or(|condition| safe(&condition.predicate, target))
                    });
                let sharing = self.sharing && joined.is_none() && at_row(&row);
                Presence {
                    condition: condition.map(|condition| {
                        Arc::new(
                            Scope::new(self.target(navigation), sharing, self.temporal)
                                .planned(condition.predicate.clone()),
                        )
                    }),
                    row,
                    navigation,
                    negated,
                    joined,
                }
            }
            shape => shape,
        }
    }

    /// `subject` placed: it reads a joined target's row only where its
    /// value converts no stored text, which a database may evaluate over a
    /// row no scope's row reaches.
    fn subject(&mut self, subject: Subject) -> Subject {
        let safe = !converts(&subject, self.entity);
        Subject {
            reference: self.located(subject.reference, safe),
            ..subject
        }
    }

    /// `reference` with the row of the field it reads shared, which reads a
    /// joined row only where `safe`.
    fn located(&mut self, reference: ValueReference, safe: bool) -> ValueReference {
        let field = reference.field().cloned();
        let base = field.map_or(ReferenceBase::Element, |field| {
            ReferenceBase::Field(FieldReference {
                row: self.shared(field.row, safe),
                ..field
            })
        });
        ValueReference { base, ..reference }
    }

    /// `row` shared by an operation reading that related row, and nothing past
    /// it, alone.
    fn share(&mut self, row: NavigatedRow, condition: Option<&JoinedPredicate>) -> NavigatedRow {
        let safe = condition.is_none_or(|condition| safe(&condition.predicate, self.entity));
        self.shared(row, safe)
    }

    /// `row` with its leading proven navigations shared as joins of this
    /// scope.
    ///
    /// Where every navigation is proven and the operation is `safe` at the
    /// last target's row, it reads that row's join. Otherwise every proven
    /// navigation it starts with is shared, but never its last, and it
    /// continues through scalar subqueries confined to the last join. Past no
    /// proven navigation it keeps its own scalar subqueries.
    fn shared(&mut self, row: NavigatedRow, safe: bool) -> NavigatedRow {
        let NavigatedRow::Navigations {
            from: None,
            navigations,
        } = row
        else {
            return row;
        };
        if !self.sharing {
            return NavigatedRow::Navigations {
                from: None,
                navigations,
            };
        }
        let proven = navigations
            .iter()
            .take_while(|navigation| self.proven(**navigation))
            .count();
        let shared = if proven == navigations.len() && safe {
            navigations.len()
        } else {
            proven.min(navigations.len() - 1)
        };
        let Some(last) = navigations[..shared]
            .iter()
            .fold(None, |from, navigation| Some(self.adopt(from, *navigation)))
        else {
            return NavigatedRow::Navigations {
                from: None,
                navigations,
            };
        };
        if shared == navigations.len() {
            NavigatedRow::Joined(last)
        } else {
            NavigatedRow::Navigations {
                from: Some(last),
                navigations: navigations[shared..].into(),
            }
        }
    }

    /// The join reaching `navigation` from `from`, opened after every earlier
    /// one if no operation shares it yet.
    fn adopt(&mut self, from: Option<usize>, navigation: RelationshipNavigation) -> usize {
        self.found(from, navigation).unwrap_or_else(|| {
            self.joins.push(SharedJoin { from, navigation });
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
        let correlated = target.field(navigation.target_field()).name();
        let reached = self.temporal.reached(target);
        let ends: Vec<(&str, bool)> = axis_fields(target)
            .map(|axis| {
                let latest = reached.get(axis.dimension) == Some(&TemporalSelection::Latest);
                (target.field(axis.end).name(), latest)
            })
            .collect();
        let fixed = |name: &str| {
            name == correlated || ends.iter().any(|&(end, latest)| latest && end == name)
        };
        let keyed = root
            .key_fields()
            .map(|field| root.field(field).name())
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

/// Whether an operation reading `row` is evaluated at a row of its scope,
/// rather than inside a scalar subquery.
fn at_row(row: &NavigatedRow) -> bool {
    matches!(row, NavigatedRow::Scope | NavigatedRow::Joined(_))
}

/// How many operands a quantifier over a document's collection binds.
fn elements_operands(condition: Option<&PredicateShape>, contained: bool) -> usize {
    match condition {
        _ if contained => 1,
        Some(condition) => condition.operands(),
        None => 0,
    }
}

/// Whether `subject` converts stored document text to its declared type.
fn converts(subject: &Subject, entity: EntityMetadata<'_>) -> bool {
    subject.converts(|owner| entity.entity_by_id(owner))
}

/// Whether `shape`, an operand a quantifier, a match or a narrowing reads
/// at the related row, or at an element of a collection it holds, reads
/// only that row or element, through no projection that can fail: no
/// further navigation, quantifier or match, each of which evaluates other
/// rows, and no stored text it converts.
fn safe(shape: &PredicateShape, entity: EntityMetadata<'_>) -> bool {
    match shape {
        PredicateShape::Constant(_) => true,
        PredicateShape::Compare(_, subject)
        | PredicateShape::Between(subject)
        | PredicateShape::Membership { subject, .. }
        | PredicateShape::EmptyMembership { subject, .. } => {
            at_own_row(&subject.reference) && !converts(subject, entity)
        }
        PredicateShape::NullCheck { subject, .. } | PredicateShape::Match { subject, .. } => {
            at_own_row(&subject.reference)
        }
        PredicateShape::Occupied { reference, .. } => at_own_row(reference),
        PredicateShape::And(operands) | PredicateShape::Or(operands) => {
            operands.iter().all(|operand| safe(operand, entity))
        }
        PredicateShape::Not(operand) | PredicateShape::Group(operand) => safe(operand, entity),
        PredicateShape::Narrow { operand, .. } => **operand == PredicateShape::Constant(true),
        PredicateShape::Presence { row, condition, .. } => {
            *row == NavigatedRow::Scope && condition.is_none()
        }
        PredicateShape::Quantified { .. }
        | PredicateShape::Elements { .. }
        | PredicateShape::OwnerResult { .. }
        | PredicateShape::TargetNarrow { .. } => false,
    }
}

/// Whether `reference` is read at its scope's own row or element.
fn at_own_row(reference: &ValueReference) -> bool {
    reference
        .field()
        .is_none_or(|field| field.row == NavigatedRow::Scope)
}
