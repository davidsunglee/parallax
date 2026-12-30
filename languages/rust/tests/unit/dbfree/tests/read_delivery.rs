//! A read's included tree positions against a scripted port: the
//! statements each fetch issues and the related entries it attaches, which
//! neither a real database nor the public API can count.

mod scripted_port;

use std::sync::Arc;

use parallax_core::{
    AttributeDeclaration, Bind, DatabaseBinding, DatabaseLocation, DatabaseRuntime, Dialect,
    DomainModel, EntityDeclaration, EntityIdentity, EntityReference, Error, ErrorKind,
    FetchedGraph, FieldPath, IncludePath, ModelSelection, NeutralType, ObjectLocation, ObjectQuery,
    Predicate, PrimaryKeyGeneration, ReadPlan, ReadPolicy, ReadPurpose, RelationshipCardinality,
    RelationshipDeclaration, RootOutcomes, Route, ServingModel, StandaloneRead, Statement,
    StoredDataIssue, TreePositionEntries, Value, form_model,
};
use scripted_port::{Answer, PortCall, ScriptedPort, ScriptedRows, run};

const ORDER: EntityIdentity = EntityIdentity::new(Some("sales"), "Order");
const ITEM: EntityIdentity = EntityIdentity::new(Some("sales"), "Item");
const PART: EntityIdentity = EntityIdentity::new(Some("sales"), "Part");

fn key() -> AttributeDeclaration {
    AttributeDeclaration::new("id", NeutralType::Int64, None)
        .primary_key(Some(PrimaryKeyGeneration::ApplicationAssigned))
}

fn held(name: &'static str, target: EntityIdentity, by: &'static str) -> RelationshipDeclaration {
    RelationshipDeclaration::defining(
        name,
        RelationshipCardinality::OneToMany,
        "id",
        EntityReference::Exact(target),
        by,
        false,
    )
}

/// Orders, each holding items, which reach their order by a reference that
/// may be null, and notes, which are items too; and items holding parts.
fn sales() -> DomainModel {
    form_model(vec![
        EntityDeclaration::new(ORDER)
            .table(Some("orders"))
            .attributes([key()])
            .relationships([
                held("items", ITEM, "orderId"),
                held("notes", ITEM, "orderId"),
            ]),
        EntityDeclaration::new(ITEM)
            .table(Some("item"))
            .attributes([
                key(),
                AttributeDeclaration::new("orderId", NeutralType::Int64, None).nullable(true),
                AttributeDeclaration::new("label", NeutralType::String, None).nullable(true),
            ])
            .relationships([
                RelationshipDeclaration::reverse("order", EntityReference::Exact(ORDER), "items"),
                held("parts", PART, "itemId"),
            ]),
        EntityDeclaration::new(PART)
            .table(Some("part"))
            .attributes([
                key(),
                AttributeDeclaration::new("itemId", NeutralType::Int64, None),
            ]),
    ])
    .unwrap()
}

/// Orders holding items and notes, as [`sales`] does, each item weighed by
/// a float.
fn weighed() -> DomainModel {
    form_model(vec![
        EntityDeclaration::new(ORDER)
            .table(Some("orders"))
            .attributes([key()])
            .relationships([
                held("items", ITEM, "orderId"),
                held("notes", ITEM, "orderId"),
            ]),
        EntityDeclaration::new(ITEM)
            .table(Some("item"))
            .attributes([
                key(),
                AttributeDeclaration::new("orderId", NeutralType::Int64, None),
                AttributeDeclaration::new("weight", NeutralType::Float64, None),
            ]),
    ])
    .unwrap()
}

/// `entity`'s objects, each with what `relationship` reaches.
fn including(model: &DomainModel, entity: &EntityIdentity, relationship: &'static str) -> ReadPlan {
    following(model, entity, &[&[relationship]])
}

/// `entity`'s objects, each with what each of `paths` reaches.
fn following(model: &DomainModel, entity: &EntityIdentity, paths: &[&[&'static str]]) -> ReadPlan {
    ReadPlan::new(
        model.entity(entity).unwrap(),
        ObjectQuery {
            includes: paths
                .iter()
                .map(|path| IncludePath {
                    applies_to: None,
                    segments: path
                        .iter()
                        .map(|name| FieldPath::field(name).into())
                        .collect(),
                })
                .collect(),
            ..ObjectQuery::filtered(Predicate::Constant(true))
        },
    )
    .unwrap()
}

/// What reading `plan` on `port` fetches.
fn fetched(
    model: &DomainModel,
    plan: &ReadPlan,
    port: &ScriptedPort,
) -> Result<FetchedGraph, Error> {
    let binding = DatabaseBinding::new(
        &Dialect::POSTGRES,
        "schema",
        Some(DatabaseLocation::new(vec!["px".to_owned()])),
        [],
        [],
        [],
    );
    let selection = ModelSelection::prepare(model.clone(), &binding, "scripted", ()).unwrap();
    let opening = DatabaseRuntime::open(
        port,
        Arc::new(ServingModel::new(selection)),
        1,
        Box::new(parallax_core::Timestamp::now),
        Vec::new(),
    );
    let scope = Arc::new(run(opening).unwrap()).using_database_login();
    let read = StandaloneRead::begin(&scope, ReadPolicy::WriterOnly);
    run(read
        .unwrap()
        .read(plan, ReadPurpose::Wire, |fetched, _| Ok(fetched)))
}

/// The answer of a pipeline whose statements answer `rows`, a list each.
fn answering(rows: impl IntoIterator<Item = Vec<Vec<Value>>>) -> Answer {
    Answer::Pipeline(rows.into_iter().map(ScriptedRows::Held).collect())
}

/// The statements of each pipeline presented to `port`, in order.
fn pipelines(port: &ScriptedPort) -> Vec<Vec<Statement>> {
    port.calls()
        .into_iter()
        .filter_map(|call| match call {
            PortCall::Pipeline(statements) => Some(statements),
            _ => None,
        })
        .collect()
}

fn ids(values: &[i64]) -> Vec<Vec<Value>> {
    values.iter().map(|id| vec![Value::Int64(*id)]).collect()
}

fn items(rows: &[(i64, Option<i64>)]) -> Vec<Vec<Value>> {
    rows.iter()
        .map(|(id, order)| {
            vec![
                Value::Int64(*id),
                order.map_or(Value::Null, Value::Int64),
                Value::Null,
            ]
        })
        .collect()
}

fn labelled(rows: &[(i64, i64, &str)]) -> Vec<Vec<Value>> {
    rows.iter()
        .map(|(id, order, label)| {
            vec![
                Value::Int64(*id),
                Value::Int64(*order),
                Value::String((*label).into()),
            ]
        })
        .collect()
}

fn parts(rows: &[(i64, i64)]) -> Vec<Vec<Value>> {
    rows.iter()
        .map(|(id, item)| vec![Value::Int64(*id), Value::Int64(*item)])
        .collect()
}

fn int64s(values: &[i64]) -> Vec<Bind> {
    vec![Bind::Array(
        NeutralType::Int64,
        values.iter().copied().map(Value::Int64).collect(),
    )]
}

#[test]
fn a_to_many_tree_position_fetches_the_targets_of_every_parent_in_one_statement() {
    let model = sales();
    let plan = including(&model, &ORDER, "items");
    let port = ScriptedPort::answering([
        answering([ids(&[1, 2, 3])]),
        answering([items(&[(100, Some(1)), (102, Some(2)), (101, Some(1))])]),
    ]);
    let graph = fetched(&model, &plan, &port).unwrap();
    let presented = pipelines(&port);
    assert_eq!(presented.len(), 2);
    assert_eq!(
        presented[1][0].binds(),
        [Bind::Array(
            NeutralType::Int64,
            vec![Value::Int64(1), Value::Int64(2), Value::Int64(3)]
        )]
    );
    let entries = graph.into_position_entries();
    let related = entries[0].related_entries(0);
    assert_eq!(
        (related.many(0), related.many(1), related.many(2)),
        (&[0, 1][..], &[2][..], &[][..])
    );
    let held: Vec<u32> = (0..3).map(|row| entries[1].location(row).object).collect();
    assert_eq!(held, [0, 2, 1], "each parent's targets in fetched order");
}

#[test]
fn a_to_one_tree_position_binds_each_distinct_value_once_and_attaches_its_target_to_every_parent() {
    let model = sales();
    let plan = including(&model, &ITEM, "order");
    let port = ScriptedPort::answering([
        answering([items(&[
            (100, Some(2)),
            (101, None),
            (102, Some(1)),
            (103, Some(2)),
        ])]),
        answering([ids(&[1, 2])]),
    ]);
    let graph = fetched(&model, &plan, &port).unwrap();
    assert_eq!(
        pipelines(&port)[1][0].binds(),
        [Bind::Array(
            NeutralType::Int64,
            vec![Value::Int64(2), Value::Int64(1)]
        )]
    );
    let entries = graph.into_position_entries();
    let related = entries[0].related_entries(0);
    let targets: Vec<Option<u32>> = (0..4)
        .map(|row| {
            related
                .one(row)
                .map(|target| entries[1].location(target).object)
        })
        .collect();
    assert_eq!(targets, [Some(1), None, Some(0), Some(1)]);
}

#[test]
fn a_parent_set_joining_on_no_value_issues_no_child_statement() {
    let model = sales();
    let plan = including(&model, &ITEM, "order");
    let port = ScriptedPort::answering([answering([items(&[(101, None)])])]);
    let graph = fetched(&model, &plan, &port).unwrap();
    assert_eq!(pipelines(&port).len(), 1);
    let entries = graph.into_position_entries();
    assert_eq!(entries[0].related_entries(0).one(0), None);
    assert!(entries[1].is_empty());

    let plan = including(&model, &ORDER, "items");
    let port = ScriptedPort::answering([answering([ids(&[])])]);
    let graph = fetched(&model, &plan, &port).unwrap();
    assert_eq!(pipelines(&port).len(), 1);
    assert!(
        graph
            .into_position_entries()
            .iter()
            .all(TreePositionEntries::is_empty)
    );
}

#[test]
fn a_read_of_at_most_one_root_refuses_several_before_fetching_what_they_include() {
    let model = sales();
    let plan = including(&model, &ORDER, "items").at_most_one();
    let port = ScriptedPort::answering([answering([ids(&[1, 2])])]);
    let Err(error) = fetched(&model, &plan, &port) else {
        panic!("several roots of a read of at most one are refused");
    };
    assert_eq!(
        (error.kind(), error.code()),
        (ErrorKind::TooManyResults, "too-many-results-found")
    );
    assert_eq!(pipelines(&port).len(), 1);
}

#[test]
fn a_page_drops_its_lookahead_root_before_fetching_what_its_roots_include() {
    let model = sales();
    let plan = including(&model, &ORDER, "items").paged(2, 0).unwrap();
    let port = ScriptedPort::answering([
        answering([ids(&[1, 2, 3])]),
        answering([items(&[(100, Some(2))])]),
    ]);
    let graph = fetched(&model, &plan, &port).unwrap();
    assert_eq!(pipelines(&port)[1][0].binds(), int64s(&[1, 2]));
    assert!(graph.has_next());
    let entries = graph.into_position_entries();
    assert_eq!((entries[0].len(), entries[1].len()), (2, 1));

    let port = ScriptedPort::answering([answering([ids(&[1, 2])]), answering([items(&[])])]);
    let graph = fetched(&model, &plan, &port).unwrap();
    assert!(
        !graph.has_next(),
        "a page the result ends within has none after it"
    );
}

#[test]
fn a_page_starting_at_its_query_s_cap_issues_no_statement() {
    let model = sales();
    let plan = ReadPlan::new(
        model.entity(&ORDER).unwrap(),
        ObjectQuery {
            limit: Some(2),
            includes: vec![IncludePath {
                applies_to: None,
                segments: vec![FieldPath::field("items").into()],
            }],
            ..ObjectQuery::filtered(Predicate::Constant(true))
        },
    )
    .unwrap()
    .paged(2, 2)
    .unwrap();
    let port = ScriptedPort::answering([]);
    let graph = fetched(&model, &plan, &port).unwrap();
    assert_eq!(pipelines(&port), <[Vec<Statement>; 0]>::default());
    assert!(!graph.has_next());
    assert!(
        graph
            .into_position_entries()
            .iter()
            .all(TreePositionEntries::is_empty)
    );
}

#[test]
fn a_read_fetching_more_rows_than_a_snapshot_indexes_is_refused() {
    let model = sales();
    let plan = including(&model, &ORDER, "items");
    let port = ScriptedPort::answering([Answer::Pipeline(vec![ScriptedRows::Countless])]);
    let Err(error) = fetched(&model, &plan, &port) else {
        panic!("a countless answer is refused");
    };
    assert_eq!(
        (error.kind(), error.code()),
        (ErrorKind::Usage, "read-too-large")
    );
}

#[test]
fn a_related_row_s_join_value_a_fetch_cannot_read_fails_the_read_as_invalid_stored_data() {
    let model = sales();
    let targets = including(&model, &ITEM, "order");
    let port = ScriptedPort::answering([
        answering([items(&[(100, Some(1))])]),
        answering([vec![vec![Value::Boolean(true)]]]),
    ]);
    let Err(error) = fetched(&model, &targets, &port) else {
        panic!("an unreadable join value no object's decoding covers is refused");
    };
    assert_eq!(
        (error.kind(), error.code(), pipelines(&port).len()),
        (ErrorKind::InvalidData, "stored-value-invalid", 2)
    );
}

#[test]
fn a_parent_s_join_value_a_fetch_cannot_read_reaches_nothing() {
    let model = sales();
    let parents = including(&model, &ORDER, "items");
    let port = ScriptedPort::answering([answering([vec![vec![Value::Boolean(true)]]])]);
    let graph = fetched(&model, &parents, &port).unwrap();
    assert_eq!(pipelines(&port).len(), 1);
    let entries = graph.into_position_entries();
    assert_eq!(entries[0].related_entries(0).many(0), &[] as &[u32]);
}

#[test]
fn a_multi_parent_one_to_many_to_many_graph_costs_three_statements_however_its_paths_overlap() {
    let model = sales();
    let plan = following(
        &model,
        &ORDER,
        &[&["items", "parts"], &["items"], &["items", "parts"]],
    );
    let port = ScriptedPort::answering([
        answering([ids(&[1, 2])]),
        answering([items(&[(10, Some(1)), (20, Some(2)), (11, Some(1))])]),
        answering([parts(&[(100, 10), (200, 20), (101, 11), (102, 10)])]),
    ]);
    let graph = fetched(&model, &plan, &port).unwrap();
    let presented = pipelines(&port);
    assert_eq!(
        presented.iter().map(Vec::len).collect::<Vec<_>>(),
        [1, 1, 1]
    );
    assert_eq!(presented[2][0].binds(), int64s(&[10, 11, 20]));
    let entries = graph.into_position_entries();
    let items = entries[0].related_entries(0);
    assert_eq!((items.many(0), items.many(1)), (&[0, 1][..], &[2][..]));
    let parts = entries[1].related_entries(0);
    let reached = |item: u32| -> Vec<u32> {
        parts
            .many(item)
            .iter()
            .map(|&part| entries[2].location(part).object)
            .collect()
    };
    assert_eq!(
        (reached(0), reached(1), reached(2)),
        (vec![0, 3], vec![2], vec![1]),
        "item 10, then item 11 of order 1, then item 20 of order 2"
    );
}

#[test]
fn ready_sibling_fetches_share_one_pipeline_in_plan_order() {
    let model = sales();
    let plan = following(&model, &ORDER, &[&["notes"], &["items", "parts"]]);
    let port = ScriptedPort::answering([
        answering([ids(&[1])]),
        answering([labelled(&[(10, 1, "item")]), labelled(&[(11, 1, "note")])]),
        answering([parts(&[(100, 10)])]),
    ]);
    let graph = fetched(&model, &plan, &port).unwrap();
    let calls = port.calls();
    let [
        PortCall::Acquire(Route::Writer),
        PortCall::Pipeline(roots),
        PortCall::Pipeline(siblings),
        PortCall::Pipeline(descendants),
        PortCall::Release,
    ] = &calls[..]
    else {
        panic!("a depth is one pipeline, not {calls:?}");
    };
    assert_eq!((roots.len(), siblings.len()), (1, 2));
    let [descendant] = &descendants[..] else {
        panic!("only items hold parts, not {descendants:?}");
    };
    assert_eq!(
        descendant.binds(),
        int64s(&[10]),
        "items is presented before notes, and parts joins what items answered"
    );
    let entries = graph.into_position_entries();
    assert_eq!(
        (
            entries[1].location(0).object,
            entries[2].location(0).object,
            entries[3].len()
        ),
        (0, 1, 1)
    );
}

#[test]
fn a_back_reference_reaches_the_row_its_path_arrived_from_without_a_statement() {
    let model = sales();
    let plan = following(&model, &ORDER, &[&["items", "order"]]);
    let port = ScriptedPort::answering([
        answering([ids(&[1, 2])]),
        answering([items(&[(10, Some(1)), (20, Some(2)), (11, Some(1))])]),
    ]);
    let graph = fetched(&model, &plan, &port).unwrap();
    assert_eq!(pipelines(&port).len(), 2);
    let entries = graph.into_position_entries();
    assert_eq!(entries[2].location(0).arena, entries[0].location(0).arena);
    let order = entries[1].related_entries(0);
    let reached: Vec<Option<u32>> = (0..entries[1].len())
        .map(|item| {
            order
                .one(item)
                .map(|order| entries[2].location(order).object)
        })
        .collect();
    assert_eq!(reached, [Some(0), Some(0), Some(1)]);
}

#[test]
fn equal_observations_of_one_row_at_two_tree_positions_are_one_object() {
    let model = sales();
    let plan = following(&model, &ORDER, &[&["items"], &["notes"]]);
    let port = ScriptedPort::answering([
        answering([ids(&[1])]),
        answering([
            labelled(&[(10, 1, "a")]),
            labelled(&[(11, 1, "b"), (10, 1, "a")]),
        ]),
    ]);
    let graph = fetched(&model, &plan, &port).unwrap();
    let held: Vec<usize> = graph
        .concrete_rows()
        .map(|rows| rows.rows().count())
        .collect();
    assert_eq!(held, [1, 2]);
    let entries = graph.into_position_entries();
    assert_eq!(entries[1].location(0).object, entries[2].location(1).object);
    assert_eq!(entries[2].location(0).object, 1);
}

#[test]
fn unequal_observations_one_root_reaches_fail_that_root_naming_no_stored_value() {
    let model = sales();
    let refusal = |paths: &[&[&'static str]], related: [Vec<Vec<Value>>; 2]| {
        let plan = following(&model, &ORDER, paths);
        let port = ScriptedPort::answering([answering([ids(&[1])]), answering(related)]);
        let mut graph = fetched(&model, &plan, &port).unwrap();
        let Some(error) = graph.resolve_roots(Vec::new()).failure else {
            panic!("unequal observations one root reaches fail it");
        };
        assert_eq!(
            (error.kind(), error.code()),
            (ErrorKind::InvalidData, "snapshot-fetched-row-conflict")
        );
        error.to_string()
    };
    let message = refusal(
        &[&["items"], &["notes"]],
        [
            labelled(&[(11, 1, "same"), (10, 1, "first")]),
            labelled(&[(10, 1, "second"), (12, 1, "third")]),
        ],
    );
    assert!(
        message.contains("sales.Item [Int64(10)]")
            && message.contains("(1, 1) and (2, 0)")
            && message.ends_with("for label"),
        "{message}"
    );
    assert!(
        !message.contains("first") && !message.contains("second"),
        "{message}"
    );
    let reversed = refusal(
        &[&["notes"], &["items"]],
        [
            labelled(&[(10, 1, "first"), (11, 1, "same")]),
            labelled(&[(12, 1, "third"), (10, 1, "second")]),
        ],
    );
    assert_eq!(
        reversed.replace("(1, 0) and (2, 1)", "(1, 1) and (2, 0)"),
        message,
        "the same rows, fetched at other ordinals"
    );
}

#[test]
fn unequal_observations_only_separate_roots_reach_each_stand_in_their_own_roots_graph() {
    let model = sales();
    let plan = following(&model, &ORDER, &[&["items"], &["notes"]]);
    let port = ScriptedPort::answering([
        answering([ids(&[1, 2])]),
        answering([labelled(&[(10, 1, "a")]), labelled(&[(10, 2, "b")])]),
    ]);
    let graph = fetched(&model, &plan, &port).unwrap();
    let held: Vec<usize> = graph
        .concrete_rows()
        .map(|rows| rows.rows().count())
        .collect();
    assert_eq!(held, [2, 2]);
    let entries = graph.into_position_entries();
    assert_eq!(
        (
            entries[0].related_entries(0).many(0),
            entries[0].related_entries(1).many(1)
        ),
        (&[0][..], &[0][..])
    );
    assert_ne!(entries[1].location(0).object, entries[2].location(0).object);
}

#[test]
fn a_row_whose_key_holds_a_null_or_whose_field_is_unreadable_is_an_object_of_its_own() {
    let model = sales();
    let plan = following(&model, &ORDER, &[&["items"], &["notes"]]);
    for notes in [
        vec![vec![Value::Null, Value::Int64(1), Value::Null]],
        vec![vec![
            Value::Int64(10),
            Value::Int64(1),
            Value::Boolean(true),
        ]],
    ] {
        let port = ScriptedPort::answering([
            answering([ids(&[1])]),
            answering([labelled(&[(10, 1, "a")]), notes]),
        ]);
        let graph = fetched(&model, &plan, &port).unwrap();
        let held: Vec<usize> = graph
            .concrete_rows()
            .map(|rows| rows.rows().count())
            .collect();
        assert_eq!(held, [1, 2]);
        let entries = graph.into_position_entries();
        assert_ne!(entries[1].location(0), entries[2].location(0));
    }
}

#[test]
fn equal_observations_of_one_row_holding_a_float_that_is_not_a_number_are_one_object() {
    let model = weighed();
    let plan = following(&model, &ORDER, &[&["items"], &["notes"]]);
    let weighed = || {
        vec![vec![
            Value::Int64(10),
            Value::Int64(1),
            Value::Float64(f64::NAN),
        ]]
    };
    let port = ScriptedPort::answering([answering([ids(&[1])]), answering([weighed(), weighed()])]);
    let graph = fetched(&model, &plan, &port).unwrap();
    let entries = graph.into_position_entries();
    assert_eq!(entries[1].location(0), entries[2].location(0));
}

/// The index and issue codes of each root `outcomes` classifies, and the
/// code its failure carries.
fn resolved(outcomes: &RootOutcomes) -> (Vec<(u32, Vec<&'static str>)>, Option<&'static str>) {
    let classified = outcomes
        .classified
        .iter()
        .map(|root| {
            (
                root.index,
                root.root
                    .issues()
                    .iter()
                    .map(StoredDataIssue::code)
                    .collect(),
            )
        })
        .collect();
    (classified, outcomes.failure.as_ref().map(Error::code))
}

/// A decoding failure the binding reports for an object whose row holds
/// nothing its fields do not admit.
fn out_of_range() -> Error {
    Error::new(
        ErrorKind::Usage,
        "field-value-out-of-range",
        "a field's type cannot hold the value",
    )
}

#[test]
fn a_root_reaching_an_issue_and_another_decode_failure_is_classified_and_the_next_one_fails() {
    let model = sales();
    let plan = including(&model, &ITEM, "order");
    let port = ScriptedPort::answering([
        answering([vec![
            vec![Value::Int64(100), Value::Int64(1), Value::Boolean(true)],
            vec![Value::Int64(101), Value::Int64(1), Value::Null],
        ]]),
        answering([ids(&[1])]),
    ]);
    let mut graph = fetched(&model, &plan, &port).unwrap();
    let [unreadable_label, order] =
        [(0, 0), (1, 0)].map(|(arena, object)| ObjectLocation { arena, object });
    let outcomes = graph.resolve_roots(vec![
        (order, out_of_range()),
        (unreadable_label, out_of_range()),
    ]);
    assert_eq!(
        resolved(&outcomes),
        (
            vec![(0, vec!["stored-data-leaf-undecodable"])],
            Some("field-value-out-of-range")
        ),
        "item 100 reaches its own issue and order 1; item 101 reaches order 1 alone"
    );
    assert!(graph.into_position_entries()[0].is_empty());
}
