//! What `Telemetry` writes of a report it is given where no operation is told.

use parallax::{LifecycleProvider as _, ResourceReport, Route, RouteReadiness};
use parallax_telemetry::{RESOURCES_TARGET, Telemetry};
use parallax_telemetry_capture::{TraceCapture, fields};
use tracing::Level;

#[test]
fn a_reader_s_readiness_is_told_at_the_level_it_deserves() {
    let capture = TraceCapture::default();
    let _installed = capture.install();
    let telemetry = Telemetry::default();
    let quiet = Telemetry::builder().logs(false).build();
    let states = [
        (RouteReadiness::Pending, Level::WARN),
        (RouteReadiness::Verified, Level::INFO),
        (RouteReadiness::Refused, Level::WARN),
    ];
    for (readiness, level) in states {
        let route = Route::Reader;
        let report = ResourceReport::Readiness { route, readiness };
        telemetry.report_resource(&report);
        quiet.report_resource(&report);
        let record = capture.records().pop().unwrap();
        assert_eq!((record.level, record.target), (level, RESOURCES_TARGET));
        assert_eq!(record.message, report.to_string());
        assert_eq!(
            fields(&record.fields, ["parallax.route", "parallax.readiness"]),
            [Some("reader"), Some(readiness.name())]
        );
    }
    assert_eq!(capture.records().len(), 3);
}
