//! A read's include levels against a scripted connection: the statements
//! each level issues and the edges it attaches, which neither a real
//! database nor the public API can count.

use std::collections::VecDeque;
use std::num::NonZeroUsize;
use std::pin::pin;
use std::sync::Mutex;
use std::task::{Context, Poll, Waker};

use parallax_core::{
    AccessMode, AttributeDeclaration, Bind, Binding, Cardinality, CellError, DatabaseAdapter,
    DatabasePort, Dialect, DomainModel, EntityDeclaration, EntityIdentity, EntityReference, Error,
    ErrorKind, FetchedGraph, IncludePath, Location, NeutralType, ObjectQuery, Origin, Path,
    PortConnection, PortFuture, PositionRows, Predicate, PrimaryKeyGeneration, ReadPlan,
    RelationshipDeclaration, Release, ResultSet, ResultSetRow, Runtime, Statement, TaskId,
    TransactionEnd, Value, form_model,
};

const ORDER: EntityIdentity = EntityIdentity::new(Some("sales"), "Order");
const ITEM: EntityIdentity = EntityIdentity::new(Some("sales"), "Item");

/// Orders, each holding items, which reach their order by a reference that
/// may be null.
fn sales() -> DomainModel {
    let key = || {
        AttributeDeclaration::new("id", NeutralType::Int64, None)
            .primary_key(Some(PrimaryKeyGeneration::ApplicationAssigned))
    };
    form_model(vec![
        EntityDeclaration::new(ORDER)
            .table(Some("orders"))
            .attributes([key()])
            .relationships([RelationshipDeclaration::defining(
                "items",
                Cardinality::OneToMany,
                "id",
                EntityReference::Exact(ITEM),
                "orderId",
                false,
            )]),
        EntityDeclaration::new(ITEM)
            .table(Some("item"))
            .attributes([
                key(),
                AttributeDeclaration::new("orderId", NeutralType::Int64, None).nullable(true),
            ])
            .relationships([RelationshipDeclaration::reverse(
                "order",
                EntityReference::Exact(ORDER),
                "items",
            )]),
    ])
    .unwrap()
}

/// A row of values in projection order.
struct Cells(Vec<Value>);

impl ResultSetRow for Cells {
    fn value(&self, column: usize, _: NeutralType) -> Result<Value, CellError> {
        Ok(self.0[column].clone())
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
}

impl Scripted {
    fn answering(answers: impl IntoIterator<Item = Vec<Vec<Value>>>) -> Self {
        Self {
            answers: Mutex::new(answers.into_iter().map(Some).collect()),
            presented: Mutex::default(),
        }
    }

    /// A connection answering its first statement with more rows than a
    /// snapshot indexes.
    fn countless() -> Self {
        Self {
            answers: Mutex::new(VecDeque::from([None])),
            presented: Mutex::default(),
        }
    }

    fn presented(&self) -> Vec<Statement> {
        self.presented.lock().unwrap().clone()
    }
}

impl PortConnection for Scripted {
    fn begin(&self, _: AccessMode) -> PortFuture<'_, ()> {
        unreachable!("a read begins no transaction")
    }

    fn execute_rows<'a>(&'a self, statement: &'a Statement) -> PortFuture<'a, Box<dyn ResultSet>> {
        self.presented.lock().unwrap().push(statement.clone());
        let rows = self
            .answers
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or(Some(Vec::new()));
        Box::pin(async move {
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
    ReadPlan::new(
        model.entity(entity).unwrap(),
        ObjectQuery {
            includes: vec![IncludePath {
                segments: vec![Path::member(relationship)],
            }],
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

    fn current_task(&self) -> Option<TaskId> {
        None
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
    ready(runtime.read(connection, plan, Origin::Standalone))
}

fn ids(values: &[i64]) -> Vec<Vec<Value>> {
    values.iter().map(|id| vec![Value::Int64(*id)]).collect()
}

fn items(rows: &[(i64, Option<i64>)]) -> Vec<Vec<Value>> {
    rows.iter()
        .map(|(id, order)| vec![Value::Int64(*id), order.map_or(Value::Null, Value::Int64)])
        .collect()
}

#[test]
fn a_to_many_level_fetches_the_targets_of_every_parent_in_one_statement() {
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
    let positions = graph.into_positions();
    let edges = positions[0].edges(0);
    assert_eq!(
        (edges.many(0), edges.many(1), edges.many(2)),
        (0..2, 2..3, 3..3)
    );
    let held: Vec<u32> = (0..3).map(|row| positions[1].row(row)).collect();
    assert_eq!(held, [0, 2, 1], "each parent's targets in fetched order");
}

#[test]
fn a_to_one_level_binds_each_distinct_value_once_and_attaches_its_target_to_every_parent() {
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
    let positions = graph.into_positions();
    let edges = positions[0].edges(0);
    let targets: Vec<Option<u32>> = (0..4)
        .map(|row| edges.one(row).map(|target| positions[1].row(target)))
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
    let positions = graph.into_positions();
    assert_eq!(positions[0].edges(0).one(0), None);
    assert!(positions[1].is_empty());

    let plan = including(&model, &ORDER, "items");
    let connection = Scripted::answering([]);
    let graph = fetched(&model, &plan, &connection).unwrap();
    assert_eq!(connection.presented().len(), 1);
    assert!(graph.into_positions().iter().all(PositionRows::is_empty));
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
fn a_join_value_a_level_cannot_read_fails_the_read_as_invalid_stored_data() {
    let model = sales();
    let invalid = |plan: &ReadPlan, answers: Vec<Vec<Vec<Value>>>| {
        let connection = Scripted::answering(answers);
        let Err(error) = fetched(&model, plan, &connection) else {
            panic!("a null key is refused");
        };
        (error.kind(), error.code(), connection.presented().len())
    };
    let refused = (ErrorKind::InvalidData, "stored-value-invalid");
    let parents = including(&model, &ORDER, "items");
    assert_eq!(
        invalid(&parents, vec![vec![vec![Value::Null]]]),
        (refused.0, refused.1, 1),
        "a parent's join value"
    );
    let targets = including(&model, &ITEM, "order");
    assert_eq!(
        invalid(
            &targets,
            vec![items(&[(100, Some(1))]), vec![vec![Value::Null]]]
        ),
        (refused.0, refused.1, 2),
        "a target's join value"
    );
}
