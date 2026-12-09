//! `parallax-conformance`: the adapter of the checkout it was built in.

use std::io::Write;
use std::path::Path;
use std::process::ExitCode;

fn main() -> ExitCode {
    let arguments: Vec<_> = std::env::args_os().skip(1).collect();
    let answer = parallax_conformance::command_line(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../.."),
        &arguments,
        Some(parallax_fixture_db::provisioner()),
    );
    let written = std::io::stdout()
        .write_all(answer.stdout.as_bytes())
        .and_then(|()| std::io::stderr().write_all(answer.stderr.as_bytes()));
    match written {
        Ok(()) => ExitCode::from(answer.exit_code),
        Err(_) => ExitCode::FAILURE,
    }
}
