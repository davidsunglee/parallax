//! What a provider or a handler that declines, fails, panics or comes back in
//! does to the operation it observes, and to what observes beside it.

mod observed_reads;
mod scripted_port;

use std::any::Any;
use std::error::Error as StdError;
use std::fmt;
use std::future::{Future, pending};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::{Arc, Mutex, OnceLock};
use std::task::{Context, Waker};
use std::thread;

use observed_reads::{
    ORDER, TICKET, answering, orders, page_of, read, read_orders, runtime, stream_orders,
};
use parallax_core::{
    AccessMode, AuthoredPayload, BoxError, CleanupCode, CleanupOccasion, ContextSource,
    DatabaseRuntime, Error, ErrorKind, ExecutionEvent, FailureDiagnostic, LifecycleHandler,
    LifecycleHandlerError, LifecycleProvider, ReadPolicy, ReadPurpose, ResourceReport,
    RootExecution, Route, ScopedDatabaseRuntime, StandaloneRead, StatedKey, StatedRevision,
    StreamRead, TransactionAttempt, TransactionEnd, TransactionOptions, Value, Version, WireInputs,
    WriteEvidence, WriteIntent,
};
use parallax_lifecycle_recorder::{EventField, LifecycleRecorder};
use scripted_port::{Answer, Bare, PortCall, SUSPECT, ScriptedPort, dropped_after, run, suspect};

type Handle = Box<dyn FnMut(&ExecutionEvent<'_>) -> Result<(), BoxError> + Send>;
type Open = dyn Fn() -> Result<Option<Handle>, BoxError> + Send + Sync;

/// A provider that opens what `open` answers and keeps what it is told.
#[derive(Clone)]
struct Scripted {
    open: Arc<Open>,
    errors: Arc<Mutex<Vec<LifecycleHandlerError>>>,
    reports: Arc<Mutex<Vec<ResourceReport>>>,
}

impl Scripted {
    fn opening(
        open: impl Fn() -> Result<Option<Handle>, BoxError> + Send + Sync + 'static,
    ) -> Self {
        Self {
            open: Arc::new(open),
            errors: Arc::default(),
            reports: Arc::default(),
        }
    }

    /// A provider each of whose handlers does what `at` says on receiving the
    /// event at `sequence`, and nothing before it.
    fn acting_at(
        sequence: u64,
        at: impl Fn() -> Result<(), BoxError> + Clone + Send + Sync + 'static,
    ) -> Self {
        Self::opening(move || {
            let at = at.clone();
            Ok(Some(Box::new(move |event: &ExecutionEvent<'_>| {
                if event.sequence() == sequence {
                    at()
                } else {
                    Ok(())
                }
            })))
        })
    }

    fn failing_at(sequence: u64) -> Self {
        Self::acting_at(sequence, || Err("scripted".into()))
    }

    fn errors(&self) -> Vec<LifecycleHandlerError> {
        self.errors.lock().unwrap().clone()
    }

    fn reports(&self) -> Vec<ResourceReport> {
        self.reports.lock().unwrap().clone()
    }
}

struct Named(Handle);

impl LifecycleHandler for Named {
    fn handle(&mut self, event: &ExecutionEvent<'_>) -> Result<(), BoxError> {
        (self.0)(event)
    }
}

impl LifecycleProvider for Scripted {
    fn open(&self, _: &RootExecution) -> Result<Option<Box<dyn LifecycleHandler>>, BoxError> {
        let opened = (self.open)()?;
        Ok(opened.map(|handle| Box::new(Named(handle)) as Box<dyn LifecycleHandler>))
    }

    fn report_handler_error(&self, error: &LifecycleHandlerError) {
        self.errors.lock().unwrap().push(error.clone());
    }

    fn report_resource(&self, report: &ResourceReport) {
        self.reports.lock().unwrap().push(*report);
    }
}

/// A provider that only opens, and so hears nothing else.
struct OpensOnly<P>(P);

impl<P: LifecycleProvider> LifecycleProvider for OpensOnly<P> {
    fn open(&self, root: &RootExecution) -> Result<Option<Box<dyn LifecycleHandler>>, BoxError> {
        self.0.open(root)
    }
}

fn one_order() -> ScriptedPort {
    ScriptedPort::answering([answering([&[&[1]]])])
}

const EVENTS_OF_A_READ: usize = 8;

#[test]
fn a_failing_handler_is_dropped_alone_and_reported_to_its_own_provider() {
    let port = one_order();
    let (failing, before, after) = (
        Scripted::failing_at(4),
        LifecycleRecorder::default(),
        LifecycleRecorder::default(),
    );
    let runtime = runtime(
        &port,
        vec![
            Box::new(before.clone()),
            Box::new(failing.clone()),
            Box::new(after.clone()),
        ],
    );
    run(read_orders(&runtime)).unwrap();
    assert_eq!(before.events().len(), EVENTS_OF_A_READ);
    assert_eq!(before.events(), after.events());
    assert_eq!(
        (before.handler_errors(), after.handler_errors()),
        (vec![], vec![])
    );
    let [error] = &failing.errors()[..] else {
        panic!("a handler fails once");
    };
    assert_eq!(error.execution_id(), before.roots()[0].id());
    assert_eq!((error.sequence(), error.activity_id()), (4, 3));
    assert_eq!(error.provider_position(), 1);
    assert_eq!(error.handler_type(), std::any::type_name::<Named>());
    let diagnostic = error.diagnostic();
    assert_eq!(diagnostic.type_name(), "dyn std::error::Error");
    assert_eq!(
        (diagnostic.message(), diagnostic.code()),
        ("scripted", None)
    );
}

#[test]
fn handlers_receive_each_event_in_the_order_their_providers_were_added() {
    let port = one_order();
    let order = Arc::new(Mutex::new(Vec::new()));
    let providers = ["first", "second"].map(|name| {
        let order = Arc::clone(&order);
        Box::new(Scripted::opening(move || {
            let order = Arc::clone(&order);
            order.lock().unwrap().push((name, 0));
            Ok(Some(Box::new(move |event: &ExecutionEvent<'_>| {
                order.lock().unwrap().push((name, event.sequence()));
                Ok(())
            })))
        })) as Box<dyn LifecycleProvider>
    });
    run(read_orders(&runtime(&port, providers.into()))).unwrap();
    let expected: Vec<_> = (0..=EVENTS_OF_A_READ as u64)
        .flat_map(|sequence| [("first", sequence), ("second", sequence)])
        .collect();
    assert_eq!(*order.lock().unwrap(), expected);
}

#[test]
fn a_declining_provider_leaves_the_root_to_the_others_and_all_declining_leaves_none() {
    let declining = Scripted::opening(|| Ok(None));
    let recorder = LifecycleRecorder::default();
    let port = one_order().releasing([Some(suspect())]);
    let runtime = runtime(&port, vec![Box::new(declining.clone())]);
    run(read_orders(&runtime)).unwrap();
    assert_eq!(declining.reports(), [SUSPECT]);

    let port = one_order();
    let runtime =
        observed_reads::runtime(&port, vec![Box::new(declining), Box::new(recorder.clone())]);
    run(read_orders(&runtime)).unwrap();
    assert_eq!(recorder.events().len(), EVENTS_OF_A_READ);
}

#[test]
fn a_provider_that_fails_to_open_refuses_the_read_before_any_work() {
    let handler_dropped = Arc::new(());
    let held = Arc::clone(&handler_dropped);
    let earlier = Scripted::opening(move || {
        let held = Arc::clone(&held);
        Ok(Some(Box::new(move |_: &ExecutionEvent<'_>| {
            unreachable!("a root that failed to open delivers nothing to {held:?}")
        })))
    });
    let failing = Scripted::opening(|| Err("the exporter is gone".into()));
    let asked_last = LifecycleRecorder::default();
    let port = ScriptedPort::answering([]);
    let runtime = runtime(
        &port,
        vec![
            Box::new(earlier),
            Box::new(failing),
            Box::new(asked_last.clone()),
        ],
    );
    let refused = run(read_orders(&runtime)).unwrap_err();
    assert_eq!(
        (refused.kind(), refused.code()),
        (ErrorKind::Usage, "lifecycle-provider-failed")
    );
    assert_eq!(
        refused.source().unwrap().to_string(),
        "the exporter is gone"
    );
    assert_eq!(port.calls(), []);
    assert_eq!(asked_last.roots(), []);
    assert_eq!(Arc::strong_count(&handler_dropped), 2);
}

#[test]
fn a_release_problem_goes_to_the_providers_once_no_handler_returned_from_it() {
    let port = one_order().releasing([Some(suspect())]);
    let failing = Scripted::failing_at(7);
    let beside = Scripted::opening(|| Ok(None));
    let observing = runtime(
        &port,
        vec![
            Box::new(failing.clone()),
            Box::new(OpensNothing),
            Box::new(beside.clone()),
        ],
    );
    run(read_orders(&observing)).unwrap();
    assert_eq!(failing.errors().len(), 1);
    assert_eq!(
        (failing.reports(), beside.reports()),
        (vec![SUSPECT], vec![SUSPECT])
    );

    let port = one_order().releasing([Some(suspect())]);
    let recorder = LifecycleRecorder::default();
    let failing = Scripted::failing_at(7);
    let observing = runtime(
        &port,
        vec![Box::new(failing.clone()), Box::new(recorder.clone())],
    );
    run(read_orders(&observing)).unwrap();
    assert_eq!(recorder.events().len(), EVENTS_OF_A_READ);
    assert_eq!(
        (failing.reports(), recorder.resource_reports()),
        (vec![], vec![])
    );
}

struct OpensNothing;

impl LifecycleProvider for OpensNothing {
    fn open(&self, _: &RootExecution) -> Result<Option<Box<dyn LifecycleHandler>>, BoxError> {
        Ok(None)
    }
}

#[test]
fn a_failed_acquisition_s_release_goes_to_the_provider_where_no_handler_returned_from_it() {
    let refused = || {
        let error = parallax_core::ConnectionAcquisitionError::new(
            parallax_core::ConnectionAcquisitionReason::Unavailable,
            None,
        );
        ScriptedPort::answering([Answer::Unacquired(
            parallax_core::PortError::Acquisition(error),
            suspect(),
        )])
    };
    for provider in [
        Scripted::opening(|| Ok(None)),
        Scripted::failing_at(1),
        Scripted::failing_at(3),
    ] {
        let runtime = runtime(&refused(), vec![Box::new(provider.clone())]);
        run(read_orders(&runtime)).unwrap_err();
        assert_eq!(provider.reports(), [SUSPECT]);
    }
}

#[test]
fn a_root_every_handler_of_which_failed_waits_on_no_release() {
    for sequence in 1..=6 {
        let port = one_order().releasing([None]);
        let failing = Scripted::failing_at(sequence);
        let runtime = runtime(&port, vec![Box::new(failing.clone())]);
        run(read_orders(&runtime)).unwrap();
        assert_eq!(failing.errors().len(), 1);
        assert_eq!(failing.reports(), []);
        port.settle(suspect());
        assert_eq!(failing.reports(), [SUSPECT], "failing at {sequence}");
    }
}

/// The events of a stream of two pages of one statement each.
const EVENTS_OF_A_STREAM: u64 = 18;

fn two_pages() -> ScriptedPort {
    ScriptedPort::answering([page_of(&[1, 2]), page_of(&[2])])
}

#[test]
fn a_stream_waits_on_no_release_once_its_last_handler_failed() {
    let recorder = LifecycleRecorder::default();
    let whole = runtime(&two_pages(), vec![Box::new(recorder.clone())]);
    run(stream_orders(&whole, 1)).unwrap();
    assert_eq!(recorder.events().len() as u64, EVENTS_OF_A_STREAM);
    for sequence in 1..=7 {
        let port = two_pages().releasing([None, None]);
        let failing = Scripted::failing_at(sequence);
        let runtime = runtime(&port, vec![Box::new(failing.clone())]);
        run(stream_orders(&runtime, 1)).unwrap();
        assert_eq!(failing.errors().len(), 1);
        for reported in 1..=2 {
            port.settle(suspect());
            assert_eq!(failing.reports(), vec![SUSPECT; reported]);
        }
    }
}

#[test]
fn a_handler_s_panic_at_any_event_of_a_stream_gives_back_each_connection() {
    for sequence in 1..=EVENTS_OF_A_STREAM {
        let port = two_pages();
        let recorder = LifecycleRecorder::default();
        let panicking = Scripted::acting_at(sequence, || panic!("scripted"));
        let runtime = runtime(&port, vec![Box::new(panicking), Box::new(recorder.clone())]);
        catch_unwind(AssertUnwindSafe(|| run(stream_orders(&runtime, 1)))).unwrap_err();
        assert_eq!(recorder.events().len() as u64, sequence - 1);
        let calls = port.calls();
        let counted =
            |wanted: fn(&PortCall) -> bool| calls.iter().filter(|call| wanted(call)).count();
        assert_eq!(
            counted(|call| matches!(call, PortCall::Acquire(_))),
            counted(|call| matches!(call, PortCall::Release)),
            "panicking at {sequence}"
        );
        runtime.refuse_reentry().unwrap();
    }
}

#[test]
fn a_handler_s_panic_unwinds_releases_the_connection_and_ends_delivery() {
    for sequence in 1..=EVENTS_OF_A_READ as u64 {
        let port = one_order().releasing([Some(suspect())]);
        let panicking = Scripted::acting_at(sequence, || panic!("scripted"));
        let recorder = LifecycleRecorder::default();
        let runtime = runtime(
            &port,
            vec![Box::new(panicking.clone()), Box::new(recorder.clone())],
        );
        let unwound = catch_unwind(AssertUnwindSafe(|| run(read_orders(&runtime))));
        assert_eq!(
            *unwound.unwrap_err().downcast::<&str>().unwrap(),
            "scripted"
        );
        assert_eq!(recorder.events().len() as u64, sequence - 1);
        assert_eq!(panicking.errors(), []);
        let acquired = port
            .calls()
            .iter()
            .any(|call| matches!(call, PortCall::Acquire(_)));
        let released = port.calls().contains(&PortCall::Release);
        assert_eq!(acquired, released, "panicking at {sequence}");
        // The last event but one lends the release's outcome to the handler
        // that panics on it, so the providers are told in its place.
        let told = usize::from(acquired && sequence < 8);
        assert_eq!(panicking.reports().len(), told, "panicking at {sequence}");
        assert_eq!(recorder.resource_reports().len(), told);
        run(async {
            assert_eq!(
                runtime.refuse_reentry().map_err(|error| error.code()),
                Ok(())
            );
        });
    }
}

#[test]
fn a_release_a_handler_returned_from_is_not_reported_though_a_later_one_panics_on_it() {
    let port = one_order().releasing([Some(suspect())]);
    let recorder = LifecycleRecorder::default();
    let panicking = Scripted::acting_at(7, || panic!("scripted"));
    let runtime = runtime(
        &port,
        vec![Box::new(recorder.clone()), Box::new(panicking.clone())],
    );
    catch_unwind(AssertUnwindSafe(|| run(read_orders(&runtime)))).unwrap_err();
    assert_eq!(recorder.events().len(), 7);
    assert_eq!(
        (recorder.resource_reports(), panicking.reports()),
        (vec![], vec![])
    );
}

#[test]
fn a_panic_as_a_provider_opens_or_is_told_of_a_failure_unwinds() {
    struct Panicking(bool);

    impl LifecycleProvider for Panicking {
        fn open(&self, _: &RootExecution) -> Result<Option<Box<dyn LifecycleHandler>>, BoxError> {
            assert!(self.0, "scripted");
            Ok(Some(Box::new(
                |_: &ExecutionEvent<'_>| Err("failed".into()),
            )))
        }

        fn report_handler_error(&self, _: &LifecycleHandlerError) {
            panic!("scripted")
        }
    }

    for opens in [false, true] {
        let port = one_order();
        let recorder = LifecycleRecorder::default();
        let runtime = runtime(
            &port,
            vec![Box::new(Panicking(opens)), Box::new(recorder.clone())],
        );
        catch_unwind(AssertUnwindSafe(|| run(read_orders(&runtime)))).unwrap_err();
        assert_eq!(recorder.events(), []);
        assert_eq!(port.calls(), []);
        runtime.refuse_reentry().unwrap();
    }
}

#[test]
fn a_publication_that_panics_finishes_its_read_as_abandoned() {
    let port = one_order();
    let recorder = LifecycleRecorder::default();
    let runtime = runtime(&port, vec![Box::new(recorder.clone())]);
    let publishing = read(&runtime, &[], || panic!("scripted"));
    catch_unwind(AssertUnwindSafe(|| run(publishing))).unwrap_err();
    let events = recorder.events();
    assert_eq!(events.last().unwrap().to_string(), "readFinished 1 failed");
    assert_eq!(
        events.last().unwrap().text(EventField::Code),
        Some("read-abandoned")
    );
}

/// What reading the root `slot` holds comes to, inside a callback of it.
fn read_inside(slot: &OnceLock<Arc<DatabaseRuntime<()>>>) -> Result<(), Error> {
    run(read_orders(slot.get().unwrap()))
}

#[test]
fn a_handler_reading_its_own_database_is_refused_and_quarantined_if_it_fails_with_that() {
    let slot = Arc::new(OnceLock::new());
    let inside = Arc::clone(&slot);
    let reentering = Scripted::acting_at(3, move || Ok(read_inside(&inside)?));
    let port = one_order();
    let observed = runtime(&port, vec![Box::new(reentering.clone())]);
    assert!(slot.set(Arc::clone(&observed)).is_ok());
    run(read_orders(&observed)).unwrap();
    let [error] = &reentering.errors()[..] else {
        panic!("the refused handler fails once");
    };
    assert_eq!(error.diagnostic().type_name(), "parallax::Error");
    assert_eq!(error.diagnostic().code(), Some("lifecycle-reentered"));
    let acquired = |call: &&PortCall| matches!(call, PortCall::Acquire(_));
    assert_eq!(port.calls().iter().filter(acquired).count(), 1);
}

/// What is begun on a root outside its callbacks and kept where one finds it.
struct Begun {
    runtime: Arc<DatabaseRuntime<()>>,
    read: StandaloneRead<()>,
    stream: StreamRead<'static, ()>,
    attempt: Arc<TransactionAttempt<()>>,
}

impl Begun {
    /// What each operation that begins here fails with.
    fn refusals(self) -> [Error; 9] {
        let Self {
            runtime,
            read,
            stream,
            attempt,
        } = &self;
        let plan = orders(runtime, &[]);
        let model = attempt.adopted_selection().model();
        let tickets = model.entity(&TICKET).unwrap();
        let insertion = attempt
            .open(tickets, (None, None), || {
                AuthoredPayload::Wire(WireInputs::default())
            })
            .unwrap();
        let stated = WriteEvidence::Stated {
            entity: model.entity(&ORDER).unwrap(),
            key: StatedKey::Wire(Value::Int64(1)),
            revision: StatedRevision::Version(Version::of(&Value::Int64(1)).unwrap()),
        };
        [
            run(read.read(&plan, ReadPurpose::Wire, |_, _| Ok(()))).unwrap_err(),
            run(stream.page(&plan)).map(drop).unwrap_err(),
            attempt
                .stream(plan.clone(), 1, ReadPurpose::Wire)
                .map(drop)
                .unwrap_err(),
            run(runtime
                .using_database_login()
                .run_transaction::<Bare, _, _>(
                    AccessMode::ReadWrite,
                    ReadPolicy::WriterOnly,
                    &TransactionOptions::default(),
                    async |_| Ok::<_, Error>(()),
                ))
            .unwrap_err(),
            run(attempt.read(&plan, ReadPurpose::Wire, |_, _| Ok(()))).unwrap_err(),
            run(attempt.insert(tickets, insertion))
                .map(drop)
                .unwrap_err(),
            run(attempt.next_key(tickets)).unwrap_err(),
            run(attempt.write(stated, (None, None), WriteIntent::Delete)).unwrap_err(),
            self.read
                .stream(plan, 1, ReadPurpose::Wire)
                .map(drop)
                .unwrap_err(),
        ]
    }
}

/// Lends a transaction's closure its attempt in a hold that a handler shares
/// while the closure runs.
struct Shared;

impl ContextSource<()> for Shared {
    type Context = Arc<TransactionAttempt<()>>;

    fn context_for(attempt: TransactionAttempt<()>) -> Self::Context {
        Arc::new(attempt)
    }

    fn attempt_of(context: Self::Context) -> TransactionAttempt<()> {
        Arc::into_inner(context).unwrap()
    }
}

#[test]
fn a_handler_runs_nothing_on_what_was_begun_outside_it() {
    let slot = Arc::new(Mutex::new(None::<Begun>));
    let codes = Arc::new(Mutex::new(Vec::new()));
    let (begun, refused) = (Arc::clone(&slot), Arc::clone(&codes));
    let reentering = Scripted::acting_at(1, move || {
        let taken = begun.lock().unwrap().take();
        if let Some(begun) = taken {
            let refusals = begun.refusals().map(|error| error.code());
            refused.lock().unwrap().extend(refusals);
        }
        Ok(())
    });
    let port = ScriptedPort::answering([
        Answer::Proceed,
        Answer::Proceed,
        Answer::Proceed,
        answering([&[&[1]]]),
        Answer::Proceed,
    ]);
    let runtime = runtime(&port, vec![Box::new(reentering)]);
    let scope = runtime.using_database_login();
    run(scope.run_transaction::<Shared, _, _>(
        AccessMode::ReadWrite,
        ReadPolicy::WriterOnly,
        &TransactionOptions::default(),
        async |attempt| {
            let new_read = || StandaloneRead::begin(&scope, ReadPolicy::WriterOnly).unwrap();
            let (stream, _) = new_read()
                .stream(orders(&runtime, &[]), 1, ReadPurpose::Wire)
                .unwrap();
            *slot.lock().unwrap() = Some(Begun {
                runtime: Arc::clone(&runtime),
                read: new_read(),
                stream,
                attempt: Arc::clone(attempt),
            });
            read_orders(&runtime).await.unwrap();
            Ok::<_, Error>(())
        },
    ))
    .unwrap();
    assert_eq!(*codes.lock().unwrap(), ["lifecycle-reentered"; 9]);
    let calls = port.calls();
    assert!(
        matches!(
            calls[..],
            [
                PortCall::Acquire(Route::Writer),
                PortCall::Begin,
                PortCall::Acquire(Route::Writer),
                PortCall::Pipeline(_),
                PortCall::Release,
                PortCall::Finish(TransactionEnd::Commit),
                PortCall::Release,
            ]
        ),
        "{calls:?}"
    );
}

/// A scope of `runtime`, on which the run of a transaction was dropped.
fn scope_past_a_dropped_run(runtime: &Arc<DatabaseRuntime<()>>) -> ScopedDatabaseRuntime<()> {
    let scope = runtime.using_database_login();
    dropped_after(
        1,
        scope.run_transaction::<Bare, _, _>(
            AccessMode::ReadWrite,
            ReadPolicy::WriterOnly,
            &TransactionOptions::default(),
            async |_| pending::<Result<(), Error>>().await,
        ),
    );
    scope
}

#[test]
fn what_a_port_meets_as_it_closes_is_reported_once_the_last_holder_lets_go() {
    type Holding = fn(&Arc<DatabaseRuntime<()>>) -> Box<dyn Any>;
    let holders: [(&str, Holding); 2] = [
        ("the runtime", |runtime| Box::new(Arc::clone(runtime))),
        ("a scope", |runtime| {
            Box::new(scope_past_a_dropped_run(runtime).clone())
        }),
    ];
    for (name, holding) in holders {
        let provider = Scripted::opening(|| Ok(None));
        let port = ScriptedPort::answering([]).closing_to(suspect());
        let observed = runtime(&port, vec![Box::new(provider.clone())]);
        let holder = holding(&observed);
        drop(observed);
        assert_eq!(provider.reports(), [], "{name} keeps it open");
        drop(holder);
        let met = ResourceReport::Cleanup {
            occasion: CleanupOccasion::Shutdown,
            code: CleanupCode::Suspect,
        };
        assert_eq!(provider.reports(), [met], "{name} was its last holder");
    }
}

#[test]
fn a_provider_reading_its_own_database_as_it_opens_fails_with_that_as_its_cause() {
    let slot = Arc::new(OnceLock::new());
    let inside = Arc::clone(&slot);
    let reentering = Scripted::opening(move || {
        read_inside(&inside)?;
        Ok(None)
    });
    let port = ScriptedPort::answering([]);
    let observed = runtime(&port, vec![Box::new(reentering)]);
    assert!(slot.set(Arc::clone(&observed)).is_ok());
    let refused = run(read_orders(&observed)).unwrap_err();
    assert_eq!(refused.code(), "lifecycle-provider-failed");
    let cause = refused.source().unwrap().downcast_ref::<Error>().unwrap();
    assert_eq!(cause.code(), "lifecycle-reentered");
    assert_eq!(port.calls(), []);
}

#[test]
fn a_provider_told_of_a_release_may_not_read_the_database_it_observes() {
    struct Reentering(
        Arc<OnceLock<Arc<DatabaseRuntime<()>>>>,
        Arc<Mutex<Vec<&'static str>>>,
    );

    impl LifecycleProvider for Reentering {
        fn open(&self, _: &RootExecution) -> Result<Option<Box<dyn LifecycleHandler>>, BoxError> {
            Ok(None)
        }

        fn report_resource(&self, _: &ResourceReport) {
            let refused = read_inside(&self.0).unwrap_err();
            self.1.lock().unwrap().push(refused.code());
        }
    }

    let (slot, codes) = (Arc::new(OnceLock::new()), Arc::default());
    let port = one_order().releasing([Some(suspect())]);
    let provider = Reentering(Arc::clone(&slot), Arc::clone(&codes));
    let observed = runtime(&port, vec![Box::new(provider)]);
    assert!(slot.set(Arc::clone(&observed)).is_ok());
    run(read_orders(&observed)).unwrap();
    assert_eq!(*codes.lock().unwrap(), ["lifecycle-reentered"]);
}

#[test]
fn a_handler_may_read_another_database_whose_own_callbacks_still_refuse_the_first() {
    let first_slot = Arc::new(OnceLock::new());
    let inside = Arc::clone(&first_slot);
    let second_port = one_order();
    let returning = Scripted::acting_at(1, move || Ok(read_inside(&inside)?));
    let second = runtime(&second_port, vec![Box::new(returning.clone())]);
    let port = one_order();
    let outer = Scripted::acting_at(1, move || {
        run(read_orders(&second)).unwrap();
        Ok(())
    });
    let first = runtime(&port, vec![Box::new(outer.clone())]);
    assert!(first_slot.set(Arc::clone(&first)).is_ok());
    run(read_orders(&first)).unwrap();
    assert_eq!(outer.errors(), []);
    let codes: Vec<_> = returning
        .errors()
        .iter()
        .map(|error| error.diagnostic().code().map(str::to_owned))
        .collect();
    assert_eq!(codes, [Some("lifecycle-reentered".to_owned())]);
}

#[test]
fn an_operation_begun_in_a_handler_and_run_elsewhere_is_accepted() {
    let slot = Arc::new(OnceLock::<Arc<DatabaseRuntime<()>>>::new());
    let inside = Arc::clone(&slot);
    let spawning = Scripted::acting_at(1, move || {
        let runtime = Arc::clone(inside.get().unwrap());
        let operation = async move { read_orders(&runtime).await };
        thread::scope(|scope| scope.spawn(|| run(operation)).join())
            .unwrap()
            .map_err(BoxError::from)
    });
    let port = ScriptedPort::answering([answering([&[]]), answering([&[]])]);
    let recursion = LifecycleRecorder::default();
    let observed = runtime(&port, vec![Box::new(recursion.clone())]);
    assert!(slot.set(Arc::clone(&observed)).is_ok());
    let outer = runtime(&one_order(), vec![Box::new(spawning.clone())]);
    run(read_orders(&outer)).unwrap();
    assert_eq!(spawning.errors(), []);
    assert_eq!(recursion.roots().len(), 1);
}

#[test]
fn a_provider_implementing_only_open_hears_of_nothing_else() {
    let recorder = LifecycleRecorder::default();
    let port = one_order().releasing([Some(suspect())]);
    let failing = Scripted::failing_at(3);
    let runtime = runtime(
        &port,
        vec![
            Box::new(OpensOnly(recorder.clone())),
            Box::new(OpensOnly(failing.clone())),
        ],
    );
    run(read_orders(&runtime)).unwrap();
    assert_eq!(recorder.events().len(), EVENTS_OF_A_READ);
    assert_eq!(failing.errors(), []);
}

/// An error that displays as `display` writes and is caused by `source`.
struct Peculiar {
    display: fn(&mut fmt::Formatter<'_>) -> fmt::Result,
    source: fn(&Peculiar) -> Option<&(dyn StdError + 'static)>,
}

impl fmt::Debug for Peculiar {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("Peculiar")
    }
}

impl fmt::Display for Peculiar {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        (self.display)(formatter)
    }
}

impl StdError for Peculiar {
    fn source(&self) -> Option<&(dyn StdError + 'static)> {
        (self.source)(self)
    }
}

/// The diagnostic of a handler that fails with `failure`, whose read is
/// unaffected.
fn diagnosed(failure: impl Fn() -> Peculiar + Clone + Send + Sync + 'static) -> FailureDiagnostic {
    let failing = Scripted::acting_at(2, move || Err(failure().into()));
    let port = one_order();
    let runtime = runtime(&port, vec![Box::new(failing.clone())]);
    run(read_orders(&runtime)).unwrap();
    failing.errors()[0].diagnostic().clone()
}

#[test]
fn a_formatter_that_fails_or_panics_leaves_its_text_unavailable() {
    let displays: [fn(&mut fmt::Formatter<'_>) -> fmt::Result; 2] = [
        |_| Err(fmt::Error),
        |formatter| {
            formatter.write_str("half")?;
            panic!("scripted")
        },
    ];
    for display in displays {
        let diagnostic = diagnosed(move || Peculiar {
            display,
            source: |_| None,
        });
        assert_eq!(diagnostic.message(), "<unavailable>");
        assert_eq!(diagnostic.cause_chain(), "<unavailable>");
        assert!(!diagnostic.message_truncated() && !diagnostic.cause_chain_truncated());
    }
}

#[test]
fn a_source_that_panics_ends_the_chain() {
    let diagnostic = diagnosed(|| Peculiar {
        display: |formatter| formatter.write_str("outer"),
        source: |_| panic!("scripted"),
    });
    assert_eq!(diagnostic.message(), "outer");
    assert_eq!(diagnostic.cause_chain(), "outer\ncaused by: <unavailable>");
}

#[test]
fn a_chain_that_leads_back_to_itself_is_cut() {
    let diagnostic = diagnosed(|| Peculiar {
        display: |formatter| formatter.write_str("again"),
        source: |error| Some(error),
    });
    assert!(diagnostic.cause_chain_truncated());
    assert_eq!(diagnostic.cause_chain().lines().count(), 129);
    assert!(!diagnostic.message_truncated());
}

#[test]
fn a_message_and_a_chain_are_cut_at_whole_characters() {
    let diagnostic = diagnosed(|| Peculiar {
        display: |formatter| {
            for _ in 0..40_000 {
                formatter.write_str("\u{20ac}")?;
            }
            Ok(())
        },
        source: |error| Some(error),
    });
    assert!(diagnostic.message_truncated() && diagnostic.cause_chain_truncated());
    assert_eq!(diagnostic.message().len(), 8 * 1024 / 3 * 3);
    assert_eq!(diagnostic.cause_chain().len(), 64 * 1024 / 3 * 3);
    assert!(diagnostic.message().chars().all(|kept| kept == '\u{20ac}'));
}

#[test]
fn a_formatter_that_carries_on_past_a_refused_write_adds_nothing() {
    let diagnostic = diagnosed(|| Peculiar {
        display: |formatter| {
            let _ = formatter.write_str(&"\u{20ac}".repeat(8 * 1024));
            let _ = formatter.write_str("a");
            Ok(())
        },
        source: |_| None,
    });
    assert!(diagnostic.message_truncated());
    assert!(!diagnostic.message().contains('a'));
}

#[test]
fn a_handler_panicking_as_a_dropped_read_releases_still_has_its_connection_released() {
    let port =
        ScriptedPort::answering([Answer::Proceed, Answer::Never]).releasing([Some(suspect())]);
    let panicking = Scripted::acting_at(6, || panic!("scripted"));
    let runtime = runtime(&port, vec![Box::new(panicking.clone())]);
    let mut reading = Box::pin(read_orders(&runtime));
    let mut context = Context::from_waker(Waker::noop());
    assert!(reading.as_mut().poll(&mut context).is_pending());
    catch_unwind(AssertUnwindSafe(|| drop(reading))).unwrap_err();
    assert_eq!(port.calls().last(), Some(&PortCall::Release));
    assert_eq!(panicking.reports(), [SUSPECT]);
}
