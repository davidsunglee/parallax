use std::error::Error;
use std::future::{self, Future};

use parallax_core::{
    Category, CellError, CleanupCode, ConfigurationError, CredentialSource, Credentials,
    DatabaseAuthorization, DriverManaged, NeutralType, Password, PendingRelease, PoolObservation,
    PortError, ReleaseDisposition, ReleaseOutcome, ResourceReportSink, Route, RouteFailure,
    StartupError, StartupPhase,
};

struct Vault;

impl CredentialSource for Vault {
    fn password(
        &self,
    ) -> impl Future<Output = Result<Password, Box<dyn Error + Send + Sync>>> + Send {
        future::ready(Ok(Password::new("secret")))
    }
}

#[test]
fn credentials_never_show_their_secret() {
    let rendered: Vec<String> = [
        format!("{:?}", Password::new("secret")),
        format!("{:?}", Credentials::from(Password::new("secret"))),
        format!("{:?}", Credentials::from(Vault)),
        format!("{:?}", Credentials::from(DriverManaged)),
    ]
    .into();
    assert_eq!(
        rendered,
        [
            "Password(..)",
            "Credentials::Password",
            "Credentials::Source",
            "Credentials::DriverManaged",
        ]
    );
}

#[test]
fn an_authorization_never_shows_its_content() {
    let authorization = DatabaseAuthorization::new("tenant-secret");
    assert_eq!(format!("{authorization:?}"), "DatabaseAuthorization(..)");
    let refused = authorization.downcast::<u8>().unwrap_err();
    assert_eq!(refused.downcast::<&str>().unwrap(), "tenant-secret");
}

#[test]
fn a_pool_observation_never_shows_what_the_provider_registered() {
    let observation = PoolObservation::new("tenant-secret");
    assert_eq!(format!("{observation:?}"), "PoolObservation(..)");
}

#[test]
fn a_release_reports_nothing_until_it_is_awaited() {
    let sink = ResourceReportSink::new(|_| {});
    let release = PendingRelease::settled(ReleaseOutcome::returned(), &sink);
    let (settlement, _) = PendingRelease::running(&sink);
    assert_eq!(
        [
            format!("{release:?}"),
            format!("{settlement:?}"),
            format!("{sink:?}"),
            format!("{:?}", ResourceReportSink::inert()),
        ],
        [
            "PendingRelease(..)",
            "ReleaseSettlement(..)",
            "ResourceReportSink::Live",
            "ResourceReportSink::Inert",
        ]
    );
}

#[test]
fn a_failed_probe_names_its_route_phase_cause_and_release() {
    let cause = PortError::Cell(CellError::new(0, NeutralType::Int64, "a different value"));
    let startup = StartupError::new(
        Route::Reader,
        StartupPhase::Probe,
        RouteFailure {
            error: cause,
            release: Some(ReleaseOutcome::invalidated(CleanupCode::Suspect.into())),
            lost_unused: false,
        },
    );
    let error = PortError::Startup(startup.clone());
    assert_eq!(
        (
            startup.route(),
            startup.phase(),
            startup.release().map(ReleaseOutcome::disposition),
            error.to_string(),
            error.source().map(ToString::to_string),
        ),
        (
            Route::Reader,
            StartupPhase::Probe,
            Some(ReleaseDisposition::Invalidated),
            "the database's reader did not become ready while probing the connection".to_owned(),
            Some("column 0 cannot be read as Int64: a different value".to_owned()),
        )
    );
}

#[test]
fn a_configuration_error_reads_as_its_fixed_reason_alone() {
    let error = PortError::Configuration(ConfigurationError::new("max_size must be at least 1"));
    assert_eq!(
        (error.to_string(), error.source().is_none()),
        (
            "the database configuration is invalid: max_size must be at least 1".to_owned(),
            true
        )
    );
}

#[test]
fn each_category_is_named_as_m_db_error_spells_it() {
    let named = [
        Category::UniqueViolation,
        Category::ConstraintViolation,
        Category::Deadlock,
        Category::LockWaitTimeout,
    ]
    .map(Category::name);
    assert_eq!(
        named,
        [
            "uniqueViolation",
            "constraintViolation",
            "deadlock",
            "lockWaitTimeout"
        ]
    );
}
