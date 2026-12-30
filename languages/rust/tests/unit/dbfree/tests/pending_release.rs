//! The two ends of a release under way: whichever of settling it and dropping
//! it comes first, what it established goes to its awaiter or to the reports,
//! and to one of them alone.

use std::collections::BTreeSet;
use std::error::Error;
use std::pin::Pin;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, Wake, Waker};

use parallax_core::{
    CleanupCode, CleanupIssue, CleanupOccasion, CleanupPhase, ConnectionReleaseDisposition,
    ConnectionReleaseOutcome, PendingConnectionRelease, ResourceReport, ResourceReportSink, Route,
    RouteReadiness,
};

type Reports = Arc<Mutex<Vec<ResourceReport>>>;

fn reporting() -> (ResourceReportSink, Reports) {
    let reports = Reports::default();
    let kept = Arc::clone(&reports);
    let sink = ResourceReportSink::new(move |report| kept.lock().unwrap().push(*report));
    (sink, reports)
}

fn made(reports: &Reports) -> Vec<ResourceReport> {
    reports.lock().unwrap().clone()
}

fn in_operation(code: CleanupCode) -> ResourceReport {
    ResourceReport::Cleanup {
        occasion: CleanupOccasion::Operation,
        code,
    }
}

fn disposed() -> ConnectionReleaseOutcome {
    ConnectionReleaseOutcome::invalidated(CleanupCode::Suspect.into())
}

fn told(outcome: &ConnectionReleaseOutcome) -> (ConnectionReleaseDisposition, Vec<CleanupCode>) {
    let codes = outcome.issues().iter().map(CleanupIssue::code);
    (outcome.disposition(), codes.collect())
}

fn polled(release: &mut PendingConnectionRelease, waker: &Waker) -> Poll<ConnectionReleaseOutcome> {
    Pin::new(release).poll(&mut Context::from_waker(waker))
}

#[derive(Default)]
struct Woken(AtomicUsize);

impl Wake for Woken {
    fn wake(self: Arc<Self>) {
        self.0.fetch_add(1, Ordering::SeqCst);
    }
}

#[test]
fn an_awaited_release_gives_its_awaiter_the_outcome_and_reports_nothing() {
    let (sink, reports) = reporting();
    let expected = (
        ConnectionReleaseDisposition::Invalidated,
        vec![CleanupCode::Suspect],
    );

    let mut settled = PendingConnectionRelease::settled(disposed(), &sink);
    let Poll::Ready(outcome) = polled(&mut settled, Waker::noop()) else {
        panic!("a settled release answers at once");
    };
    assert_eq!(told(&outcome), expected);
    drop(settled);

    let (settlement, mut release) = PendingConnectionRelease::running(&sink);
    let (replaced, woken) = (Arc::new(Woken::default()), Arc::new(Woken::default()));
    assert!(polled(&mut release, &Arc::clone(&replaced).into()).is_pending());
    let waker = Arc::clone(&woken).into();
    assert!(polled(&mut release, &waker).is_pending());
    settlement.settle(disposed());
    assert_eq!(
        [replaced, woken].map(|woken| woken.0.load(Ordering::SeqCst)),
        [0, 1]
    );
    let Poll::Ready(outcome) = polled(&mut release, &waker) else {
        panic!("a release answers once it has settled");
    };
    assert_eq!(told(&outcome), expected);
    drop(release);

    assert_eq!(made(&reports), []);
}

#[test]
fn a_release_dropped_unawaited_reports_its_issues_once_in_either_order() {
    let several = || disposed().with_issue(CleanupCode::CloseFailed.into());
    let expected = [CleanupCode::Suspect, CleanupCode::CloseFailed].map(in_operation);

    let (sink, reports) = reporting();
    drop(PendingConnectionRelease::settled(several(), &sink));
    assert_eq!(made(&reports), expected);

    let (sink, reports) = reporting();
    let (settlement, release) = PendingConnectionRelease::running(&sink);
    settlement.settle(several());
    assert_eq!(made(&reports), []);
    drop(release);
    assert_eq!(made(&reports), expected);

    let (sink, reports) = reporting();
    let (settlement, mut release) = PendingConnectionRelease::running(&sink);
    assert!(polled(&mut release, Waker::noop()).is_pending());
    drop(release);
    assert_eq!(made(&reports), []);
    settlement.settle(several());
    assert_eq!(made(&reports), expected);
}

#[test]
fn a_release_that_met_no_problem_is_never_reported() {
    let (sink, reports) = reporting();
    drop(PendingConnectionRelease::settled(
        ConnectionReleaseOutcome::returned(),
        &sink,
    ));
    let unknown = ConnectionReleaseOutcome::unconfirmed(CleanupCode::NotAwaited.into());
    drop(PendingConnectionRelease::settled(unknown, &sink));
    let (settlement, release) = PendingConnectionRelease::running(&sink);
    drop(release);
    settlement.settle(ConnectionReleaseOutcome::returned());
    assert_eq!(made(&reports), []);
}

#[test]
fn a_settlement_dropped_unsettled_leaves_the_release_unconfirmed() {
    let (sink, reports) = reporting();
    let (settlement, mut release) = PendingConnectionRelease::running(&sink);
    drop(settlement);
    let Poll::Ready(outcome) = polled(&mut release, Waker::noop()) else {
        panic!("a release whose settlement is gone has settled");
    };
    assert_eq!(
        told(&outcome),
        (
            ConnectionReleaseDisposition::Unconfirmed,
            vec![CleanupCode::HandoffFailed]
        )
    );
    drop(release);
    assert_eq!(made(&reports), []);

    let (settlement, release) = PendingConnectionRelease::running(&sink);
    drop(release);
    drop(settlement);
    assert_eq!(made(&reports), [in_operation(CleanupCode::HandoffFailed)]);
}

#[test]
fn a_report_may_look_at_the_release_that_made_it() {
    let (sink, reports) = reporting();
    let nested = ResourceReportSink::new(move |_| {
        drop(PendingConnectionRelease::settled(disposed(), &sink));
    });
    let (settlement, release) = PendingConnectionRelease::running(&nested);
    drop(release);
    settlement.settle(disposed());
    assert_eq!(made(&reports), [in_operation(CleanupCode::Suspect)]);
}

#[test]
fn each_condition_is_met_in_one_phase_and_both_are_named_as_m_db_port_spells_them() {
    let named = [
        CleanupCode::StateUnreadable,
        CleanupCode::NotIdle,
        CleanupCode::Suspect,
        CleanupCode::NotAwaited,
        CleanupCode::AuthorizationRestoreFailed,
        CleanupCode::CloseFailed,
        CleanupCode::HandoffFailed,
    ]
    .map(|code| (code.phase(), code.phase().name(), code.name()));
    assert_eq!(
        named,
        [
            (CleanupPhase::Inspect, "inspect", "state-unreadable"),
            (CleanupPhase::Inspect, "inspect", "not-idle"),
            (CleanupPhase::Inspect, "inspect", "suspect"),
            (CleanupPhase::Inspect, "inspect", "not-awaited"),
            (
                CleanupPhase::Restore,
                "restore",
                "authorization-restore-failed"
            ),
            (CleanupPhase::Dispose, "dispose", "close-failed"),
            (CleanupPhase::Return, "return", "handoff-failed"),
        ]
    );
}

#[test]
fn a_report_reads_as_fixed_text_and_leaves_an_issue_s_cause_out() {
    let (sink, reports) = reporting();
    let native: Arc<dyn Error + Send + Sync> = Arc::from(Box::from("role tenant-secret"));
    let issue = CleanupIssue::from(CleanupCode::AuthorizationRestoreFailed).caused_by(native);
    assert_eq!(
        issue.cause().map(ToString::to_string).as_deref(),
        Some("role tenant-secret")
    );
    sink.report_cleanup(
        CleanupOccasion::Operation,
        &ConnectionReleaseOutcome::invalidated(issue),
    );
    let [report] = made(&reports)[..] else {
        panic!("one issue makes one report");
    };
    assert_eq!(
        report.to_string(),
        "a database operation could not cleanly release the connection it held \
         [restore/authorization-restore-failed: restoring the connection's authorization \
         failed, so it was not offered for reuse]"
    );
}

#[test]
fn each_occasion_and_each_condition_reads_as_a_text_of_its_own() {
    let read = |occasion, code| ResourceReport::Cleanup { occasion, code }.to_string();
    let occasions = [
        CleanupOccasion::Startup,
        CleanupOccasion::Operation,
        CleanupOccasion::Shutdown,
    ]
    .map(|occasion| read(occasion, CleanupCode::Suspect));
    assert_eq!(BTreeSet::from(occasions).len(), 3);
    let conditions = [
        CleanupCode::StateUnreadable,
        CleanupCode::NotIdle,
        CleanupCode::Suspect,
        CleanupCode::NotAwaited,
        CleanupCode::AuthorizationRestoreFailed,
        CleanupCode::CloseFailed,
        CleanupCode::HandoffFailed,
    ]
    .map(|code| {
        let text = read(CleanupOccasion::Operation, code);
        let (_, condition) = text.split_once(&format!("/{}: ", code.name())).unwrap();
        condition.to_owned()
    });
    assert_eq!(BTreeSet::from(conditions).len(), 7);
}

#[test]
fn a_readiness_names_its_route_and_what_becomes_of_its_work() {
    let (sink, reports) = reporting();
    for readiness in [
        RouteReadiness::Pending,
        RouteReadiness::Verified,
        RouteReadiness::Refused,
    ] {
        sink.report_readiness(Route::Reader, readiness);
    }
    assert_eq!(
        made(&reports)
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>(),
        [
            "the database runtime's reader route started unverified because it was unavailable, \
             so work that requires it fails until one of its connections is verified",
            "the database runtime's reader route was verified and now serves its work",
            "the database runtime's reader route was refused when one of its connections was \
             verified, so work that asks for it fails for the rest of the runtime's life",
        ]
    );
}

#[test]
fn a_readiness_is_spelled_as_core_spells_it() {
    let readinesses = [
        RouteReadiness::Pending,
        RouteReadiness::Verified,
        RouteReadiness::Refused,
    ];
    assert_eq!(
        readinesses.map(RouteReadiness::name),
        ["pending", "verified", "refused"]
    );
}

#[test]
#[should_panic(expected = "a release answers its outcome once")]
fn a_release_polled_after_it_answered_panics() {
    let mut release = PendingConnectionRelease::settled(disposed(), &ResourceReportSink::inert());
    assert!(polled(&mut release, Waker::noop()).is_ready());
    let _ = polled(&mut release, Waker::noop());
}
