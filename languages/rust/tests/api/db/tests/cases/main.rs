//! Each pair the suite runs, performed on a database of its own and graded on
//! everything its case states.

#[path = "../../../cases/registry.rs"]
mod registry;

use std::process::ExitCode;

use parallax_case_runner::perform;
use parallax_fixture_db::provisioner;

fn main() -> ExitCode {
    registry::run(|case, calls| {
        let observations = perform::run(case, calls, &provisioner())?;
        Ok(case.grade(&observations)?)
    })
}
