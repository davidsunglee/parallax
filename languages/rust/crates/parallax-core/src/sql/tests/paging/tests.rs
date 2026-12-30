use crate::form_model;
use crate::model::{
    AttributeDeclaration, DomainModel, EntityDeclaration, NullPlacement, PrimaryKeyGeneration,
    SortDirection,
};
use crate::object_query::{ObjectQuery, SortKey};
use crate::port::Bind;
use crate::predicate::{FieldPath, Predicate};
use crate::read_planning::{Continuation, ReadPlan};
use crate::row::FetchedCell;
use crate::sql::tests::{SALES, binds, id_is, locked, model, planned, rendered, sort, sql};
use crate::value::{NeutralType, Value};

#[test]
fn a_null_placement_orders_a_nullable_field_alone_and_the_cap_binds_last() {
    let model = model();
    let key = |field, direction, nulls| SortKey {
        attribute: FieldPath::field(field),
        direction: Some(direction),
        nulls: Some(nulls),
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
            binds(&model, &plan),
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
    assert_eq!(first, last, "a field that is never null orders alike");
}

#[test]
fn a_page_orders_by_its_continuation_order_and_binds_its_window_after_its_operands() {
    let model = model();
    let paged = |order_by: Vec<SortKey>, limit, (size, offset)| {
        planned(
            &model,
            ObjectQuery {
                order_by,
                limit,
                ..ObjectQuery::filtered(id_is(1))
            },
        )
        .paged(size, offset)
        .unwrap()
    };
    let note = SortKey {
        attribute: FieldPath::field("note"),
        direction: Some(SortDirection::Descending),
        nulls: Some(NullPlacement::NullsFirst),
    };
    let by_note = paged(vec![note.clone()], None, (2, 4));
    assert_eq!(
        sql(&model, &by_note),
        "select t0.id, t0.note from px.wallet t0 where t0.id = ? \
         order by t0.note desc, t0.id asc limit ? offset ?"
    );
    assert_eq!(
        binds(&model, &by_note),
        [1, 3, 4].map(|value| Bind::Scalar(Value::Int64(value))),
        "the window reads one root past the page"
    );
    let by_key = paged(
        vec![SortKey {
            attribute: FieldPath::field("id"),
            direction: Some(SortDirection::Descending),
            nulls: Some(NullPlacement::NullsLast),
        }],
        Some(5),
        (2, 4),
    );
    assert_eq!(
        sql(&model, &by_key),
        "select t0.id, t0.note from px.wallet t0 where t0.id = ? \
         order by t0.id desc limit ? offset ?",
        "a Sort Key over the primary key already makes the order total"
    );
    assert_eq!(
        binds(&model, &by_key),
        [1, 1, 4].map(|value| Bind::Scalar(Value::Int64(value))),
        "the cap leaves one root past the offset, and no lookahead"
    );
    assert_eq!(
        binds(&model, &paged(Vec::new(), None, (u64::MAX, u64::MAX))),
        [1, i64::MAX, i64::MAX].map(|value| Bind::Scalar(Value::Int64(value))),
        "a window past what a statement binds binds the largest count instead"
    );
    assert_eq!(
        sql(&model, &paged(vec![note], None, (2, 0))),
        sql(&model, &by_note),
        "every page of a query shares one statement text"
    );
}

/// The stream page of `query` after the root whose coordinate is
/// `coordinate`, or its first page.
fn streamed(model: &DomainModel, query: ObjectQuery, coordinate: Option<Vec<Value>>) -> ReadPlan {
    let first = planned(model, query).streamed(2).unwrap();
    match coordinate {
        None => first,
        Some(coordinate) => first.continued(Continuation {
            delivered: 2,
            coordinate: coordinate.into_iter().map(FetchedCell::Value).collect(),
        }),
    }
}

#[test]
fn a_stream_page_captures_each_coordinate_and_seeks_after_the_last_root_kept() {
    let model = model();
    let by_note = |coordinate| {
        streamed(
            &model,
            ObjectQuery {
                order_by: vec![sort(
                    "note",
                    SortDirection::Descending,
                    NullPlacement::NullsFirst,
                )],
                ..ObjectQuery::filtered(Predicate::Constant(true))
            },
            coordinate,
        )
    };
    let first = by_note(None);
    assert_eq!(
        sql(&model, &first),
        "select t0.id, t0.note, t0.note parallax_seek_0, t0.id parallax_seek_1 \
         from px.wallet t0 order by t0.note desc, t0.id asc limit ?"
    );
    assert_eq!(binds(&model, &first), [Bind::Scalar(Value::Int64(3))]);
    let after = by_note(Some(vec![Value::String("b".into()), Value::Int64(4)]));
    assert_eq!(
        sql(&model, &after),
        "select t0.id, t0.note, t0.note parallax_seek_0, t0.id parallax_seek_1 \
         from px.wallet t0 where t0.note <= ? and (t0.note < ? or (t0.note = ? and \
         (t0.id > ? or t0.id is null))) order by t0.note desc, t0.id asc limit ?",
        "a descending term whose nulls come first leaves them behind the coordinate"
    );
    let note = || Bind::Scalar(Value::String("b".into()));
    assert_eq!(
        binds(&model, &after),
        [
            note(),
            note(),
            note(),
            Bind::Scalar(Value::Int64(4)),
            Bind::Scalar(Value::Int64(3))
        ]
    );
    let null = by_note(Some(vec![Value::Null, Value::Int64(4)]));
    assert_eq!(
        sql(&model, &null),
        "select t0.id, t0.note, t0.note parallax_seek_0, t0.id parallax_seek_1 \
         from px.wallet t0 where (t0.note is not null or (t0.note is null and \
         (t0.id > ? or t0.id is null))) order by t0.note desc, t0.id asc limit ?",
        "a null carrier ties as a null test and binds nothing"
    );
    assert_eq!(
        binds(&model, &null),
        [4, 3].map(|value| Bind::Scalar(Value::Int64(value)))
    );
    assert_eq!(
        sql(
            &model,
            &by_note(Some(vec![Value::String("z".into()), Value::Int64(9)]))
        ),
        sql(&model, &after),
        "every page of one null pattern shares one statement text"
    );
}

#[test]
fn a_seek_whose_leading_nulls_come_last_reads_them_in_a_branch_of_their_own() {
    let model = model();
    let after = |predicate, coordinate| {
        streamed(
            &model,
            ObjectQuery {
                order_by: vec![sort(
                    "note",
                    SortDirection::Ascending,
                    NullPlacement::NullsLast,
                )],
                limit: Some(3),
                ..ObjectQuery::filtered(predicate)
            },
            Some(coordinate),
        )
    };
    let either = Predicate::Or(vec![id_is(1), id_is(2)]);
    let page = after(either, vec![Value::String("b".into()), Value::Int64(4)]);
    let branch = |condition: &str| {
        format!(
            "select t0.id, t0.note, t0.note parallax_seek_0, t0.id parallax_seek_1 \
             from px.wallet t0 where (t0.id = ? or t0.id = ?) and {condition} \
             order by t0.note asc, t0.id asc limit ?"
        )
    };
    assert_eq!(
        sql(&model, &page),
        format!(
            "select u.id, u.note, u.parallax_seek_0, u.parallax_seek_1 from (({}) union all \
             ({})) u order by u.parallax_seek_0 asc, u.parallax_seek_1 asc limit ?",
            branch(
                "t0.note >= ? and (t0.note > ? or t0.note is null or (t0.note = ? and \
                 (t0.id > ? or t0.id is null)))"
            ),
            branch("t0.note is null"),
        ),
        "the query's disjunction is grouped beside the seek"
    );
    let int = |value| Bind::Scalar(Value::Int64(value));
    let note = || Bind::Scalar(Value::String("b".into()));
    assert_eq!(
        binds(&model, &page),
        [
            int(1),
            int(2),
            note(),
            note(),
            note(),
            int(4),
            int(1),
            int(1),
            int(2),
            int(1),
            int(1)
        ],
        "each branch binds the query's operands, the second branch after the first, and \
         every cap reads what the limit leaves after the two roots delivered"
    );
    let nested = after(
        Predicate::And(vec![Predicate::Or(vec![id_is(1), id_is(2)]), id_is(3)]),
        vec![Value::Null, Value::Int64(4)],
    );
    assert!(
        sql(&model, &nested).contains(" where (t0.id = ? or t0.id = ? and t0.id = ?) and "),
        "a conjunction holding an ungrouped disjunction is grouped whole: {}",
        sql(&model, &nested)
    );
    let single = after(id_is(1), vec![Value::Null, Value::Int64(4)]);
    assert!(
        sql(&model, &single).contains(" where t0.id = ? and (t0.note is null and "),
        "a single comparison needs no group: {}",
        sql(&model, &single)
    );
    let spent = after(Predicate::Constant(true), vec![Value::Null, Value::Null]);
    assert!(
        sql(&model, &spent).contains(" where 1 = 0 order by "),
        "a coordinate the ordering placed last is followed by nothing"
    );
}

#[test]
fn a_locking_page_or_two_branch_seek_locks_only_the_rows_it_joins_back_on_the_whole_key() {
    let model = model();
    let int = |value| Bind::Scalar(Value::Int64(value));
    let page = planned(&model, ObjectQuery::filtered(id_is(1)))
        .paged(2, 4)
        .unwrap();
    assert_eq!(
        locked(&model, &page),
        (
            "select t0.id, t0.note from (select t0.id from px.wallet t0 where t0.id = ? \
             order by t0.id asc limit ? offset ?) p join px.wallet t0 on p.id = t0.id \
             order by t0.id asc for share of t0"
                .to_owned(),
            vec![int(1), int(3), int(4)]
        ),
        "the offset skips rows in an unlocked candidate relation"
    );
    let everything = || ObjectQuery::filtered(Predicate::Constant(true));
    let first = streamed(&model, everything(), None);
    assert_eq!(
        locked(&model, &first).0,
        format!("{} for share of t0", sql(&model, &first)),
        "a first page locks its one select"
    );
    let by_note = |direction, nulls| {
        streamed(
            &model,
            ObjectQuery {
                order_by: vec![sort("note", direction, nulls)],
                ..everything()
            },
            Some(vec![Value::String("b".into()), Value::Int64(4)]),
        )
    };
    let one_branch = by_note(SortDirection::Descending, NullPlacement::NullsFirst);
    assert_eq!(
        locked(&model, &one_branch).0,
        format!("{} for share of t0", sql(&model, &one_branch)),
        "a one-branch seek locks its one select"
    );
    let two_branches = by_note(SortDirection::Ascending, NullPlacement::NullsLast);
    let (unlocked, unlocked_binds) = rendered(&model, &two_branches);
    let union = unlocked
        .strip_prefix("select u.id, u.note, u.parallax_seek_0, u.parallax_seek_1 from ")
        .and_then(|rest| {
            rest.strip_suffix(" u order by u.parallax_seek_0 asc, u.parallax_seek_1 asc limit ?")
        })
        .unwrap();
    assert_eq!(
        locked(&model, &two_branches),
        (
            format!(
                "select t0.id, t0.note, t0.note parallax_seek_0, t0.id parallax_seek_1 \
                 from {union} u join px.wallet t0 on u.id = t0.id \
                 order by t0.note asc, t0.id asc limit ? for share of t0"
            ),
            unlocked_binds
        ),
        "both branches stay unlocked, and the outer select reads, orders and caps the table's rows"
    );
}

#[test]
fn a_locking_page_joins_back_on_the_key_column_as_its_table_spells_it() {
    let model = form_model(vec![
        EntityDeclaration::new(SALES)
            .table(Some("wallet"))
            .attributes([
                AttributeDeclaration::new("id", NeutralType::Int64, Some("Wallet Id".into()))
                    .primary_key(Some(PrimaryKeyGeneration::ApplicationAssigned)),
                AttributeDeclaration::new("note", NeutralType::String, None).nullable(true),
            ]),
    ])
    .unwrap();
    let page = planned(&model, ObjectQuery::filtered(Predicate::Constant(true)))
        .paged(2, 0)
        .unwrap();
    assert_eq!(
        locked(&model, &page).0,
        "select t0.\"Wallet Id\", t0.note from (select t0.\"Wallet Id\" from px.wallet t0 \
         order by t0.\"Wallet Id\" asc limit ? offset ?) p join px.wallet t0 \
         on p.\"Wallet Id\" = t0.\"Wallet Id\" order by t0.\"Wallet Id\" asc for share of t0"
    );
}

#[test]
fn a_captured_coordinate_takes_an_alias_no_column_of_the_model_spells() {
    let model = form_model(vec![
        EntityDeclaration::new(SALES)
            .table(Some("wallet"))
            .attributes([AttributeDeclaration::new(
                "id",
                NeutralType::Int64,
                Some("parallax_seek_0".into()),
            )
            .primary_key(Some(PrimaryKeyGeneration::ApplicationAssigned))]),
    ])
    .unwrap();
    let plan = streamed(
        &model,
        ObjectQuery::filtered(Predicate::Constant(true)),
        None,
    );
    assert_eq!(
        sql(&model, &plan),
        "select t0.parallax_seek_0, t0.parallax_seek_0 parallax_seek_1 from px.wallet t0 \
         order by t0.parallax_seek_0 asc limit ?"
    );
}
