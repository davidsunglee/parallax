//! A read's included tree positions against a scripted connection: the
//! statements each fetch issues and the related entries it attaches, which
//! neither a real database nor the public API can count.

use std::borrow::Cow;
use std::collections::VecDeque;
use std::future::poll_fn;
use std::num::NonZeroUsize;
use std::pin::{Pin, pin};
use std::sync::Mutex;
use std::task::{Context, Poll, Waker};
use std::time::Duration;

use parallax_core::{
    AttributeDeclaration, Bind, Binding, Cardinality, CellError, DatabaseAdapter, DatabasePort,
    Dialect, DomainModel, EntityDeclaration, EntityIdentity, EntityReference, Error, ErrorKind,
    FetchedGraph, IncludePath, Inheritance, InheritanceStrategy, Location, NeutralType,
    ObjectLocation, ObjectQuery, Path, PortConnection, PortFuture, Predicate, PrimaryKeyGeneration,
    ReadPlan, RelationshipDeclaration, Release, ResultSet, ResultSetRow, RootOutcomes, Runtime,
    Statement, StoredDataIssue, TaskId, TransactionEnd, TreePositionEntries, TxnMode, Value,
    form_model,
};

const ORDER: EntityIdentity = EntityIdentity::new(Some("sales"), "Order");
const ITEM: EntityIdentity = EntityIdentity::new(Some("sales"), "Item");
const PART: EntityIdentity = EntityIdentity::new(Some("sales"), "Part");
const GADGET: EntityIdentity = EntityIdentity::new(Some("sales"), "Gadget");
const WIDGET: EntityIdentity = EntityIdentity::new(Some("sales"), "Widget");

fn key() -> AttributeDeclaration {
    AttributeDeclaration::new("id", NeutralType::Int64, None)
        .primary_key(Some(PrimaryKeyGeneration::ApplicationAssigned))
}

fn held(name: &'static str, target: EntityIdentity, by: &'static str) -> RelationshipDeclaration {
    RelationshipDeclaration::defining(
        name,
        Cardinality::OneToMany,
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

/// Orders holding items and notes, as [`sales`] does, each item a gadget
/// or a widget its family tag names.
fn tagged() -> DomainModel {
    let concrete = |identity, tag| {
        EntityDeclaration::new(identity).inheritance(Some(Inheritance::ConcreteSubtype {
            parent: EntityReference::Exact(ITEM),
            tag_value: Some(Cow::Borrowed(tag)),
        }))
    };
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
                AttributeDeclaration::new("label", NeutralType::String, None),
            ])
            .inheritance(Some(Inheritance::Root(
                InheritanceStrategy::TablePerHierarchy {
                    tag_column: Cow::Borrowed("kind"),
                },
            ))),
        concrete(GADGET, "gadget"),
        concrete(WIDGET, "widget"),
    ])
    .unwrap()
}

/// A row of values in projection order, each read as a provider reads a
/// cell: a value of another type than the one asked for cannot be read.
struct Cells(Vec<Value>);

impl ResultSetRow for Cells {
    fn width(&self) -> usize {
        self.0.len()
    }

    fn value(&self, column: usize, neutral_type: NeutralType) -> Result<Value, CellError> {
        let value = &self.0[column];
        let readable = matches!(
            (value, neutral_type),
            (Value::Null, _)
                | (Value::Int64(_), NeutralType::Int64)
                | (Value::Float64(_), NeutralType::Float64)
                | (Value::String(_), NeutralType::String)
        );
        readable
            .then(|| value.clone())
            .ok_or_else(|| CellError::new(column, neutral_type, "not a value of the type"))
    }
}

/// The rows of an answer, or a count of rows no snapshot indexes.
enum Rows {
    Held(Vec<Cells>),
    Countless,
}

impl ResultSet for Rows {
    fn len(&self) -> usize {
        match self {
            Self::Held(rows) => rows.len(),
            Self::Countless => usize::try_from(u64::from(u32::MAX) + 1).unwrap(),
        }
    }

    fn row(&self, index: usize) -> &dyn ResultSetRow {
        match self {
            Self::Held(rows) => &rows[index],
            Self::Countless => unreachable!("a countless answer is refused before a row is read"),
        }
    }
}

/// A connection answering each statement with the next of its scripted row
/// lists, and keeping every statement presented to it.
#[derive(Default)]
struct Scripted {
    /// Each answer's rows, or none for a countless answer.
    answers: Mutex<VecDeque<Option<Vec<Vec<Value>>>>>,
    presented: Mutex<Vec<Statement>>,
    /// How many statements must be presented before any but the first is
    /// answered.
    gate: usize,
}

impl Scripted {
    fn answering(answers: impl IntoIterator<Item = Vec<Vec<Value>>>) -> Self {
        Self {
            answers: Mutex::new(answers.into_iter().map(Some).collect()),
            ..Self::default()
        }
    }

    /// A connection answering its first statement with more rows than a
    /// snapshot indexes.
    fn countless() -> Self {
        Self {
            answers: Mutex::new(VecDeque::from([None])),
            ..Self::default()
        }
    }

    /// A connection that answers no statement after the first until `gate`
    /// statements are presented to it.
    fn gated(self, gate: usize) -> Self {
        Self { gate, ..self }
    }

    fn presented(&self) -> Vec<Statement> {
        self.presented.lock().unwrap().clone()
    }
}

impl PortConnection for Scripted {
    fn begin(&self, _: TxnMode) -> PortFuture<'_, ()> {
        unreachable!("a read begins no transaction")
    }

    fn execute_rows<'a>(&'a self, statement: &'a Statement) -> PortFuture<'a, Box<dyn ResultSet>> {
        let first = {
            let mut presented = self.presented.lock().unwrap();
            presented.push(statement.clone());
            presented.len() == 1
        };
        let rows = self
            .answers
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or(Some(Vec::new()));
        Box::pin(async move {
            poll_fn(|_| {
                if first || self.presented.lock().unwrap().len() >= self.gate {
                    Poll::Ready(())
                } else {
                    Poll::Pending
                }
            })
            .await;
            let rows = match rows {
                Some(rows) => Rows::Held(rows.into_iter().map(Cells).collect()),
                None => Rows::Countless,
            };
            Ok(Box::new(rows) as Box<dyn ResultSet>)
        })
    }

    fn execute_count<'a>(&'a self, _: &'a Statement) -> PortFuture<'a, u64> {
        unreachable!("a read counts no rows")
    }

    fn release(self: Box<Self>) -> Release {
        Release::Returned
    }

    fn finish(self: Box<Self>, _: TransactionEnd) -> PortFuture<'static, Release> {
        unreachable!("a read finishes no transaction")
    }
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
                    segments: path.iter().map(|name| Path::member(name).into()).collect(),
                })
                .collect(),
            ..ObjectQuery::filtered(Predicate::Constant(true))
        },
    )
    .unwrap()
}

/// A port whose connections the tests hand to a read themselves.
struct Unconnected;

impl DatabaseAdapter for Unconnected {
    fn dialect(&self) -> &'static Dialect {
        &Dialect::POSTGRES
    }

    fn open(&self, _: NonZeroUsize) -> PortFuture<'_, Box<dyn DatabasePort>> {
        Box::pin(async { Ok(Box::new(Unconnected) as Box<dyn DatabasePort>) })
    }
}

impl DatabasePort for Unconnected {
    fn dialect(&self) -> &'static Dialect {
        &Dialect::POSTGRES
    }

    fn acquire(&self) -> PortFuture<'_, Box<dyn PortConnection>> {
        unreachable!("each test hands its read a scripted connection")
    }

    fn acquire_for_reservation(&self) -> PortFuture<'_, Box<dyn PortConnection>> {
        unreachable!("a read allocates no key")
    }

    fn current_task(&self) -> Option<TaskId> {
        None
    }

    fn wait(&self, _: Duration) -> Pin<Box<dyn Future<Output = ()> + Send + '_>> {
        unreachable!("a read waits for nothing")
    }

    fn close(&self) {}
}

/// The output of `future`, which completes at its first poll.
fn ready<F: Future>(future: F) -> F::Output {
    match pin!(future).poll(&mut Context::from_waker(Waker::noop())) {
        Poll::Ready(output) => output,
        Poll::Pending => unreachable!("nothing a scripted read awaits is pending"),
    }
}

/// What reading `plan` on `connection` fetches.
fn fetched(
    model: &DomainModel,
    plan: &ReadPlan,
    connection: &Scripted,
) -> Result<FetchedGraph, Error> {
    let binding = Binding::new(
        &Dialect::POSTGRES,
        "schema",
        Some(Location::new(vec!["px".to_owned()])),
        [],
        [],
        [],
    );
    let runtime = ready(Runtime::open(&Unconnected, model.clone(), &binding, 1)).unwrap();
    ready(runtime.read(connection, plan, None))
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
    let connection = Scripted::answering([
        ids(&[1, 2, 3]),
        items(&[(100, Some(1)), (102, Some(2)), (101, Some(1))]),
    ]);
    let graph = fetched(&model, &plan, &connection).unwrap();
    let presented = connection.presented();
    assert_eq!(presented.len(), 2);
    assert_eq!(
        presented[1].binds(),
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
    let connection = Scripted::answering([
        items(&[(100, Some(2)), (101, None), (102, Some(1)), (103, Some(2))]),
        ids(&[1, 2]),
    ]);
    let graph = fetched(&model, &plan, &connection).unwrap();
    assert_eq!(
        connection.presented()[1].binds(),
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
    let connection = Scripted::answering([items(&[(101, None)])]);
    let graph = fetched(&model, &plan, &connection).unwrap();
    assert_eq!(connection.presented().len(), 1);
    let entries = graph.into_position_entries();
    assert_eq!(entries[0].related_entries(0).one(0), None);
    assert!(entries[1].is_empty());

    let plan = including(&model, &ORDER, "items");
    let connection = Scripted::answering([]);
    let graph = fetched(&model, &plan, &connection).unwrap();
    assert_eq!(connection.presented().len(), 1);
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
    let connection = Scripted::answering([ids(&[1, 2])]);
    let Err(error) = fetched(&model, &plan, &connection) else {
        panic!("several roots of a read of at most one are refused");
    };
    assert_eq!(
        (error.kind(), error.code()),
        (ErrorKind::TooManyResults, "too-many-results-found")
    );
    assert_eq!(connection.presented().len(), 1);
}

#[test]
fn a_page_drops_its_lookahead_root_before_fetching_what_its_roots_include() {
    let model = sales();
    let plan = including(&model, &ORDER, "items").paged(2, 0).unwrap();
    let connection = Scripted::answering([ids(&[1, 2, 3]), items(&[(100, Some(2))])]);
    let graph = fetched(&model, &plan, &connection).unwrap();
    let presented = connection.presented();
    assert_eq!(presented[1].binds(), int64s(&[1, 2]));
    assert!(graph.has_next());
    let entries = graph.into_position_entries();
    assert_eq!((entries[0].len(), entries[1].len()), (2, 1));

    let connection = Scripted::answering([ids(&[1, 2])]);
    let graph = fetched(&model, &plan, &connection).unwrap();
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
                segments: vec![Path::member("items").into()],
            }],
            ..ObjectQuery::filtered(Predicate::Constant(true))
        },
    )
    .unwrap()
    .paged(2, 2)
    .unwrap();
    let connection = Scripted::answering([]);
    let graph = fetched(&model, &plan, &connection).unwrap();
    assert_eq!(connection.presented(), []);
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
    let Err(error) = fetched(&model, &plan, &Scripted::countless()) else {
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
    let connection =
        Scripted::answering([items(&[(100, Some(1))]), vec![vec![Value::Boolean(true)]]]);
    let Err(error) = fetched(&model, &targets, &connection) else {
        panic!("an unreadable join value no object is charged with is refused");
    };
    assert_eq!(
        (error.kind(), error.code(), connection.presented().len()),
        (ErrorKind::InvalidData, "stored-value-invalid", 2)
    );
}

#[test]
fn a_parent_s_join_value_a_fetch_cannot_read_reaches_nothing() {
    let model = sales();
    let parents = including(&model, &ORDER, "items");
    let connection = Scripted::answering([vec![vec![Value::Boolean(true)]]]);
    let graph = fetched(&model, &parents, &connection).unwrap();
    assert_eq!(connection.presented().len(), 1);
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
    let connection = Scripted::answering([
        ids(&[1, 2]),
        items(&[(10, Some(1)), (20, Some(2)), (11, Some(1))]),
        parts(&[(100, 10), (200, 20), (101, 11), (102, 10)]),
    ]);
    let graph = fetched(&model, &plan, &connection).unwrap();
    let presented = connection.presented();
    assert_eq!(presented.len(), 3);
    assert_eq!(presented[2].binds(), int64s(&[10, 11, 20]));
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
fn ready_sibling_fetches_are_polled_together_on_the_one_connection_in_plan_order() {
    let model = sales();
    let plan = following(&model, &ORDER, &[&["notes"], &["items", "parts"]]);
    let connection = Scripted::answering([
        ids(&[1]),
        labelled(&[(10, 1, "item")]),
        labelled(&[(11, 1, "note")]),
        parts(&[(100, 10)]),
    ])
    .gated(3);
    let graph = fetched(&model, &plan, &connection).unwrap();
    let presented = connection.presented();
    assert_eq!(presented.len(), 4);
    assert_eq!(
        presented[3].binds(),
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
    let connection = Scripted::answering([
        ids(&[1, 2]),
        items(&[(10, Some(1)), (20, Some(2)), (11, Some(1))]),
    ]);
    let graph = fetched(&model, &plan, &connection).unwrap();
    assert_eq!(connection.presented().len(), 2);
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
    let connection = Scripted::answering([
        ids(&[1]),
        labelled(&[(10, 1, "a")]),
        labelled(&[(11, 1, "b"), (10, 1, "a")]),
    ]);
    let graph = fetched(&model, &plan, &connection).unwrap();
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
    let refusal = |paths: &[&[&'static str]], answers: [Vec<Vec<Value>>; 3]| {
        let plan = following(&model, &ORDER, paths);
        let mut graph = fetched(&model, &plan, &Scripted::answering(answers)).unwrap();
        let Some(error) = graph.charge_to_roots(Vec::new()).failure else {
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
            ids(&[1]),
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
            ids(&[1]),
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
    let connection = Scripted::answering([
        ids(&[1, 2]),
        labelled(&[(10, 1, "a")]),
        labelled(&[(10, 2, "b")]),
    ]);
    let graph = fetched(&model, &plan, &connection).unwrap();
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
fn a_row_whose_key_holds_a_null_or_whose_member_is_unreadable_is_an_object_of_its_own() {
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
        let connection = Scripted::answering([ids(&[1]), labelled(&[(10, 1, "a")]), notes]);
        let graph = fetched(&model, &plan, &connection).unwrap();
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
    let connection = Scripted::answering([ids(&[1]), weighed(), weighed()]);
    let graph = fetched(&model, &plan, &connection).unwrap();
    let entries = graph.into_position_entries();
    assert_eq!(entries[1].location(0), entries[2].location(0));
}

/// The ordinal and issue codes of each root `outcomes` classifies, and the
/// code its failure carries.
fn charged(outcomes: &RootOutcomes) -> (Vec<(u32, Vec<&'static str>)>, Option<&'static str>) {
    let classified = outcomes
        .classified
        .iter()
        .map(|root| {
            (
                root.ordinal,
                root.issues.iter().map(StoredDataIssue::code).collect(),
            )
        })
        .collect();
    (classified, outcomes.failure.as_ref().map(Error::code))
}

/// A decoding failure the binding reports for an object whose row holds
/// nothing its members do not admit.
fn out_of_range() -> Error {
    Error::new(
        ErrorKind::Usage,
        "field-value-out-of-range",
        "a field's type cannot hold the value",
    )
}

#[test]
fn the_first_root_reaching_unequal_observations_fails_after_the_roots_before_it() {
    let model = sales();
    let plan = following(&model, &ORDER, &[&["items"], &["notes"]]);
    let connection = Scripted::answering([
        ids(&[1, 2, 3]),
        labelled(&[(10, 1, "a"), (20, 2, "b"), (30, 3, "c")]),
        labelled(&[(20, 2, "other"), (31, 3, "d")]),
    ]);
    let mut graph = fetched(&model, &plan, &connection).unwrap();
    let outcomes = graph.charge_to_roots(Vec::new());
    assert_eq!(
        charged(&outcomes),
        (vec![], Some("snapshot-fetched-row-conflict"))
    );
    let entries = graph.into_position_entries();
    assert_eq!(entries[0].len(), 1, "only order 1 precedes the conflict");
    assert_eq!(entries[0].related_entries(0).many(0).len(), 1);
}

#[test]
fn a_root_reaching_unequal_observations_and_a_stored_data_issue_fails_with_the_conflict() {
    let model = weighed();
    let plan = following(&model, &ORDER, &[&["items"], &["notes"]]);
    let item =
        |id: i64, weight: f64| vec![Value::Int64(id), Value::Int64(1), Value::Float64(weight)];
    let outcomes = |note_weight: f64| {
        let connection = Scripted::answering([
            ids(&[1]),
            vec![item(10, f64::NAN), item(11, 1.0)],
            vec![item(11, note_weight)],
        ]);
        let mut graph = fetched(&model, &plan, &connection).unwrap();
        let not_a_number = ObjectLocation {
            arena: 1,
            object: 0,
        };
        charged(&graph.charge_to_roots(vec![(not_a_number, out_of_range())]))
    };
    assert_eq!(
        outcomes(2.0),
        (vec![], Some("snapshot-fetched-row-conflict"))
    );
    assert_eq!(
        outcomes(1.0),
        (vec![(0, vec!["stored-data-leaf-undecodable"])], None),
        "with equal observations the issue classifies the root"
    );
}

#[test]
fn a_root_reaching_an_issue_and_another_decode_failure_is_classified_and_the_next_one_fails() {
    let model = sales();
    let plan = including(&model, &ITEM, "order");
    let connection = Scripted::answering([
        vec![
            vec![Value::Int64(100), Value::Int64(1), Value::Boolean(true)],
            vec![Value::Int64(101), Value::Int64(1), Value::Null],
        ],
        ids(&[1]),
    ]);
    let mut graph = fetched(&model, &plan, &connection).unwrap();
    let [unreadable_label, order] =
        [(0, 0), (1, 0)].map(|(arena, object)| ObjectLocation { arena, object });
    let outcomes = graph.charge_to_roots(vec![
        (order, out_of_range()),
        (unreadable_label, out_of_range()),
    ]);
    assert_eq!(
        charged(&outcomes),
        (
            vec![(0, vec!["stored-data-leaf-undecodable"])],
            Some("field-value-out-of-range")
        ),
        "item 100 reaches its own issue and order 1; item 101 reaches order 1 alone"
    );
    assert!(graph.into_position_entries()[0].is_empty());
}

#[test]
fn a_root_reaching_unequal_observations_and_an_unknown_tag_fails_with_the_conflict() {
    let model = tagged();
    let plan = following(&model, &ORDER, &[&["items"], &["notes"]]);
    let item = |id: i64, kind: &str, order: i64, label: &str| {
        vec![
            Value::Int64(id),
            Value::String(kind.into()),
            Value::Int64(order),
            Value::String(label.into()),
        ]
    };
    let outcomes = |note: &str| {
        let connection = Scripted::answering([
            ids(&[1, 2]),
            vec![
                item(10, "gadget", 1, "a"),
                item(20, "gadget", 2, "b"),
                item(21, "bus", 2, "c"),
            ],
            vec![item(20, "gadget", 2, note)],
        ]);
        let mut graph = fetched(&model, &plan, &connection).unwrap();
        let outcomes = graph.charge_to_roots(Vec::new());
        (charged(&outcomes), graph.into_position_entries()[0].len())
    };
    assert_eq!(
        outcomes("other"),
        ((vec![], Some("snapshot-fetched-row-conflict")), 1)
    );
    assert_eq!(
        outcomes("b"),
        ((vec![(1, vec!["stored-data-family-tag-unknown"])], None), 1),
        "with equal observations the tag classifies order 2"
    );
}
