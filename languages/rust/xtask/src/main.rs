use std::env;
use std::error::Error;
use std::path::Path;
use std::process::ExitCode;

use xtask::test_surface;
use xtask::workspace::Workspace;

const USAGE: &str =
    "usage: cargo xtask test-surface <surface directory, relative to the workspace root>";

fn test_surface(surface: &str) -> Result<ExitCode, Box<dyn Error>> {
    Ok(test_surface::run(&Workspace::load()?, Path::new(surface))?)
}

fn main() -> ExitCode {
    let arguments: Vec<String> = env::args().skip(1).collect();
    let arguments: Vec<&str> = arguments.iter().map(String::as_str).collect();
    if let ["test-surface", surface] = arguments[..] {
        test_surface(surface).unwrap_or_else(|error| {
            eprintln!("xtask: {error}");
            ExitCode::FAILURE
        })
    } else {
        eprintln!("{USAGE}");
        ExitCode::from(2)
    }
}
