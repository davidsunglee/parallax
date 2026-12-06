use std::env;
use std::error::Error;
use std::ffi::OsString;
use std::path::Path;
use std::process::ExitCode;

use xtask::test_surface;
use xtask::workspace::Workspace;

const USAGE: &str =
    "usage: cargo xtask test-surface <surface directory, relative to the workspace root>";

fn test_surface(surface: &Path) -> Result<ExitCode, Box<dyn Error>> {
    Ok(test_surface::run(&Workspace::load()?, surface)?)
}

fn main() -> ExitCode {
    let arguments: Vec<OsString> = env::args_os().skip(1).collect();
    match arguments.as_slice() {
        [command, surface] if command == "test-surface" => test_surface(Path::new(surface))
            .unwrap_or_else(|error| {
                eprintln!("xtask: {error}");
                ExitCode::FAILURE
            }),
        _ => {
            eprintln!("{USAGE}");
            ExitCode::from(2)
        }
    }
}
