use std::num::NonZeroUsize;

use super::{StatementCache, StatementShape};
use crate::concurrency::ReadLock;
use crate::database_binding::{Binding, Location, resolve};
use crate::dialect::Dialect;
use crate::form_model;
use crate::model::{
    AttributeDeclaration, DomainModel, EntityDeclaration, EntityIdentity, NullPlacement,
    PrimaryKeyGeneration, SortDirection,
};
use crate::neutral_type::NeutralType;
use crate::object_query::{ObjectQuery, SortKey};
use crate::port::Bind;
use crate::predicate::{Comparison, Operand, Path, Predicate};
use crate::read_planning::ReadPlan;
use crate::value::Value;

const SALES: EntityIdentity = EntityIdentity::new(Some("sales"), "Wallet");

fn model() -> DomainModel {
    form_model(vec![
        EntityDeclaration::new(SALES)
            .table(Some("wallet"))
            .attributes([
                AttributeDeclaration::new("id", NeutralType::Int64, None)
                    .primary_key(Some(PrimaryKeyGeneration::ApplicationAssigned)),
                AttributeDeclaration::new("note", NeutralType::String, None).nullable(true),
            ]),
    ])
    .unwrap()
}

fn planned(model: &DomainModel, query: ObjectQuery) -> ReadPlan {
    ReadPlan::new(model.entity(&SALES).unwrap(), query).unwrap()
}

fn id_is(value: i64) -> Predicate {
    Predicate::Compare {
        operator: Comparison::Eq,
        subject: Path::member("id"),
        operand: Operand::Managed(Value::Int64(value)),
    }
}

/// The statement text `plan` renders, unlocked.
fn sql(model: &DomainModel, plan: &ReadPlan) -> String {
    let binding = Binding::new(
        &Dialect::POSTGRES,
        "schema",
        Some(Location::new(vec!["px".to_owned()])),
        [],
        [],
        [],
    );
    let resolved = resolve(&binding, model).unwrap();
    StatementCache::new(NonZeroUsize::MIN)
        .template(
            &StatementShape::read(plan, ReadLock::None),
            model,
            &resolved,
        )
        .sql()
        .to_string()
}

#[test]
fn a_junction_joins_its_operands_as_authored_and_only_a_group_or_a_negation_parenthesizes() {
    let model = model();
    let query = Predicate::And(vec![
        Predicate::Or(vec![id_is(1), id_is(2)]),
        Predicate::Not(Box::new(Predicate::And(vec![
            id_is(3),
            Predicate::Constant(true),
        ]))),
        Predicate::Group(Box::new(Predicate::Or(vec![
            id_is(4),
            Predicate::Constant(false),
        ]))),
    ]);
    let plan = planned(&model, ObjectQuery::filtered(query));
    assert_eq!(
        sql(&model, &plan),
        "select t0.id, t0.note from px.wallet t0 \
         where t0.id = ? or t0.id = ? and not (t0.id = ? and 1 = 1) and (t0.id = ? or 1 = 0)"
    );
    assert_eq!(
        plan.binds(),
        [1, 2, 3, 4].map(|id| Bind::Scalar(Value::Int64(id)))
    );
    let or = planned(
        &model,
        ObjectQuery::filtered(Predicate::Or(vec![
            id_is(1),
            Predicate::And(vec![id_is(2), id_is(3)]),
        ])),
    );
    assert!(
        sql(&model, &or).ends_with("where t0.id = ? or t0.id = ? and t0.id = ?"),
        "a conjunction binds tighter than the disjunction around it"
    );
}

#[test]
fn a_null_placement_orders_a_nullable_member_alone_and_the_cap_binds_last() {
    let model = model();
    let key = |member, direction, nulls| SortKey {
        attribute: Path::member(member),
        direction,
        nulls,
    };
    let ordered = |keys: Vec<SortKey>, limit| {
        planned(
            &model,
            ObjectQuery {
                order_by: keys,
                limit,
                ..ObjectQuery::filtered(id_is(1))
            },
        )
    };
    for (direction, nulls, term) in [
        (
            SortDirection::Ascending,
            NullPlacement::NullsFirst,
            "t0.note asc nulls first",
        ),
        (
            SortDirection::Descending,
            NullPlacement::NullsLast,
            "t0.note desc nulls last",
        ),
        (
            SortDirection::Descending,
            NullPlacement::NullsFirst,
            "t0.note desc",
        ),
    ] {
        let plan = ordered(
            vec![
                key("note", direction, nulls),
                key("id", SortDirection::Descending, NullPlacement::NullsLast),
            ],
            Some(5),
        );
        assert_eq!(
            sql(&model, &plan),
            format!(
                "select t0.id, t0.note from px.wallet t0 where t0.id = ? \
                 order by {term}, t0.id desc limit ?"
            )
        );
        assert_eq!(
            plan.binds(),
            [Bind::Scalar(Value::Int64(1)), Bind::Scalar(Value::Int64(5))]
        );
    }
    let first = ordered(
        vec![key(
            "id",
            SortDirection::Ascending,
            NullPlacement::NullsFirst,
        )],
        None,
    );
    let last = ordered(
        vec![key(
            "id",
            SortDirection::Ascending,
            NullPlacement::NullsLast,
        )],
        None,
    );
    assert_eq!(first, last, "a member that is never null orders alike");
}
