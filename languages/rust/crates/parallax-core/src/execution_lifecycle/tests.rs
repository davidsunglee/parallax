//! What activities of one root that overlap tell its handler.

use std::fmt;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use super::activity::{AttemptActivity, CallEnd, FetchActivity, InvocationActivity, ReadActivity};
use super::provider::InstalledProviders;
use super::{
    ActivityFailure, AttemptPhase, BoxError, DatabaseCallOutcome, ExecutionEvent, LifecycleHandler,
    LifecycleProvider, ReadOutcome, ReadPurpose, RootExecution,
};
use crate::auto_retry::RetryPolicy;
use crate::error::{Error, ErrorKind};
use crate::model::EntityIdentity;
use crate::port::{
    AccessMode, CleanupCode, CleanupOccasion, ConnectionReleaseOutcome, IsolationLevel,
    PendingConnectionRelease, ResourceReport, ResourceReportSink, Route, RouteSelection, Statement,
};
use crate::provenance::{ModelEdition, RootId};

static ORDER: EntityIdentity = EntityIdentity::new(None, "Order");

/// A provider whose handler notes each event, and fails on the event at the
/// sequence it holds.
#[derive(Clone)]
struct Noting {
    fails_at: u64,
    noted: Arc<Mutex<Vec<String>>>,
}

impl Noting {
    fn failing_at(sequence: u64) -> Self {
        Self {
            fails_at: sequence,
            noted: Arc::default(),
        }
    }

    fn noted(&self) -> Vec<String> {
        self.noted.lock().unwrap().clone()
    }

    /// A Read this provider alone observes.
    fn read(&self) -> ReadActivity {
        InstalledProviders::new(RootId::next(), vec![Box::new(self.clone())])
            .open_read(&ORDER, ReadPurpose::Typed, &ModelEdition::next_static())
            .unwrap()
    }

    /// A transaction this provider alone observes, and its first attempt.
    fn attempt(&self) -> (InvocationActivity, AttemptActivity) {
        let invocation = InstalledProviders::new(RootId::next(), vec![Box::new(self.clone())])
            .open_invocation(
                AccessMode::ReadWrite,
                IsolationLevel::ReadCommitted,
                RetryPolicy::new(0),
                None,
                failure,
            )
            .unwrap();
        let attempt = invocation.attempt(&ModelEdition::next_static());
        (invocation, attempt)
    }
}

impl LifecycleProvider for Noting {
    fn open(&self, _: &RootExecution) -> Result<Option<Box<dyn LifecycleHandler>>, BoxError> {
        let noting = self.clone();
        Ok(Some(Box::new(move |event: &ExecutionEvent<'_>| {
            noting.noted.lock().unwrap().push(described(event));
            if event.sequence() == noting.fails_at {
                return Err("scripted".into());
            }
            Ok(())
        })))
    }
}

/// The activity of `event`, and how it ended.
fn described(event: &ExecutionEvent<'_>) -> String {
    let ended = match event {
        ExecutionEvent::DatabaseCallFinished(call) => match call.outcome() {
            DatabaseCallOutcome::Failed(_) => "failed",
            _ => "completed",
        }
        .to_owned(),
        ExecutionEvent::ReadFinished(read) => match read.outcome() {
            ReadOutcome::Failed(ActivityFailure::Caused {
                cause_activity_id, ..
            }) => format!("failed by {cause_activity_id}"),
            ReadOutcome::Failed(ActivityFailure::Direct(_)) => "failed".to_owned(),
            ReadOutcome::Completed => "completed".to_owned(),
        },
        _ => "started".to_owned(),
    };
    format!("{} {ended}", event.activity_id())
}

fn statements() -> [Statement; 1] {
    [Statement::new("select 1", Vec::new())]
}

fn failure() -> Error {
    Error::new(ErrorKind::Internal, "scripted", "scripted")
}

/// What a Read is said to end by when two calls overlap, the later started of
/// which finishes first with `later`, then the earlier with `earlier`, and it
/// fails with `ended`.
fn ended_by(later: &Error, earlier: &Error, ended: &Error) -> String {
    let provider = Noting::failing_at(0);
    let read = provider.read();
    let statements = statements();
    let first = read.call_parent().pipeline(&statements, |_| &ORDER);
    let second = read.call_parent().pipeline(&statements, |_| &ORDER);
    second.finished(|_| CallEnd::Failed(later));
    first.finished(|_| CallEnd::Failed(earlier));
    read.finished(&Err::<(), _>(ended.clone()));
    provider.noted().pop().unwrap()
}

#[test]
fn an_activity_holds_the_last_different_failure_and_the_latest_started_child_of_the_same_one() {
    let (one, other) = (failure(), failure());
    assert_eq!(ended_by(&one, &one, &one), "1 failed by 3");
    assert_eq!(ended_by(&one, &other, &other), "1 failed by 2");
    assert_eq!(ended_by(&one, &other, &one), "1 failed");
    assert_eq!(ended_by(&one, &one, &failure()), "1 failed");
}

#[test]
fn activities_outliving_the_last_handler_say_nothing() {
    let provider = Noting::failing_at(4);
    let read = provider.read();
    let statements = statements();
    let first = read.call_parent().pipeline(&statements, |_| &ORDER);
    let second = read.call_parent().pipeline(&statements, |_| &ORDER);
    let sink = ResourceReportSink::inert();
    let failed = failure();
    first.finished(|_| CallEnd::Failed(&failed));
    let acquisition = read.connection_owner().acquisition(None, &sink);
    second.finished(|_| CallEnd::Failed(&failed));
    drop(acquisition);
    drop(read);
    assert_eq!(
        provider.noted(),
        ["1 started", "2 started", "3 started", "2 failed"]
    );
}

#[test]
fn an_acquisition_under_way_as_the_last_handler_fails_says_nothing_more() {
    let provider = Noting::failing_at(3);
    let read = provider.read();
    let statements = statements();
    let sink = ResourceReportSink::inert();
    let acquisition = read.connection_owner().acquisition(None, &sink);
    let call = read.call_parent().pipeline(&statements, |_| &ORDER);
    drop((acquisition, call));
    drop(read);
    assert_eq!(provider.noted(), ["1 started", "2 started", "3 started"]);
}

#[test]
fn a_release_under_way_as_the_last_handler_fails_is_reported_to_the_sink() {
    let provider = Noting::failing_at(5);
    let read = provider.read();
    let statements = statements();
    let reports = Arc::new(Mutex::new(Vec::new()));
    let sink = {
        let reports = Arc::clone(&reports);
        ResourceReportSink::new(move |report| reports.lock().unwrap().push(*report))
    };
    let mut acquisition = read.connection_owner().acquisition(None, &sink);
    let hold = acquisition.hold();
    acquisition.acquired(RouteSelection {
        route: Route::Writer,
        fallback: None,
    });
    let suspect = ConnectionReleaseOutcome::invalidated(CleanupCode::Suspect.into());
    let release = hold.release(|| PendingConnectionRelease::settled(suspect, &sink));
    drop(read.call_parent().pipeline(&statements, |_| &ORDER));
    drop(release);
    assert_eq!(provider.noted().len(), 5);
    assert_eq!(
        *reports.lock().unwrap(),
        [ResourceReport::Cleanup {
            occasion: CleanupOccasion::Operation,
            code: CleanupCode::Suspect,
        }]
    );
}

/// A cause that counts how often it is rendered.
#[derive(Debug, Clone, Default)]
struct Counted(Arc<AtomicUsize>);

impl Counted {
    fn rendered(&self) -> usize {
        self.0.load(Ordering::Relaxed)
    }
}

impl fmt::Display for Counted {
    fn fmt(&self, _: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fetch_add(1, Ordering::Relaxed);
        Ok(())
    }
}

impl std::error::Error for Counted {}

#[test]
fn calls_left_as_the_last_handler_fails_are_not_described() {
    let statements = [(); 3].map(|()| Statement::new("select 1", Vec::new()));
    for (fails_at, rendered) in [(0, 1), (5, 0)] {
        let cause = Counted::default();
        let failed = &failure().caused_by(cause.clone());
        let read = Noting::failing_at(fails_at).read();
        let calls = read.call_parent().pipeline(&statements, |_| &ORDER);
        calls.finished(|index| match index {
            0 => CallEnd::Settled(DatabaseCallOutcome::ReadCompleted { returned_rows: 0 }),
            1 => CallEnd::Failed(failed),
            _ => CallEnd::Unconfirmed(failed),
        });
        assert_eq!(cause.rendered(), rendered, "failing at {fails_at}");
    }

    let targeted = AtomicUsize::new(0);
    let read = Noting::failing_at(2).read();
    drop(read.call_parent().pipeline(&statements, |_| {
        targeted.fetch_add(1, Ordering::Relaxed);
        &ORDER
    }));
    assert_eq!(targeted.into_inner(), 1);
}

#[test]
fn a_failed_rollback_is_described_only_while_a_handler_is_left() {
    for (fails_at, rendered) in [(0, 1), (3, 0)] {
        let cause = Counted::default();
        let (_invocation, mut attempt) = Noting::failing_at(fails_at).attempt();
        attempt.entered(AttemptPhase::Callback);
        drop(attempt.read(&ORDER, ReadPurpose::Typed));
        attempt.failed("scripted", None, false);
        attempt.rollback_failed(&failure().caused_by(cause.clone()));
        drop(attempt);
        assert_eq!(cause.rendered(), rendered, "failing at {fails_at}");
    }
}

#[test]
fn a_failure_marked_while_shared_is_still_the_one_its_call_reported() {
    let reported = failure();
    let marked = reported
        .clone()
        .transient()
        .with_edition(&ModelEdition::next_static());
    assert!(marked.same_failure(&reported));
    assert_eq!(ended_by(&reported, &reported, &marked), "1 failed by 3");
    assert!(!failure().same_failure(&reported));
}
