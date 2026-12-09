//! `coverage-floor`: the production line coverage the test classes measured
//! together, against a floor.
//!
//! Each class instruments its own build and writes its own lcov report, so a
//! line one class leaves unrun may be run by the other. A line counts as
//! covered when any report saw it run.

use std::collections::{BTreeMap, BTreeSet};
use std::error::Error;
use std::fs;
use std::path::PathBuf;
use std::process::ExitCode;

/// Each instrumented line of each source file, and whether any report saw it
/// run.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Lines(BTreeMap<Line, bool>);

/// A source file and a line number in it.
type Line = (String, u32);

/// A report line that is no lcov record.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Unreadable(pub(crate) String);

impl Lines {
    /// The lines of each lcov report in `reports`, merged.
    pub(crate) fn merge<'r>(
        reports: impl IntoIterator<Item = &'r str>,
    ) -> Result<Self, Unreadable> {
        reports
            .into_iter()
            .map(lines_of)
            .try_fold(BTreeMap::new(), |mut merged, report| {
                report?.into_iter().for_each(|(line, run)| {
                    *merged.entry(line).or_insert(false) |= run;
                });
                Ok(merged)
            })
            .map(Self)
    }

    /// The covered share of the lines, in percent; a report without lines
    /// covers everything it lists.
    pub(crate) fn percent(&self) -> f64 {
        let total = self.0.len();
        let covered = self.0.values().filter(|run| **run).count();
        if total == 0 {
            100.0
        } else {
            #[expect(
                clippy::cast_precision_loss,
                reason = "line counts stay far below f64's exact integer range"
            )]
            let share = covered as f64 / total as f64;
            share * 100.0
        }
    }

    /// The files with lines no report saw run.
    pub(crate) fn uncovered_files(&self) -> BTreeSet<&str> {
        self.0
            .iter()
            .filter(|(_, run)| !**run)
            .map(|((file, _), _)| file.as_str())
            .collect()
    }
}

/// The `DA` lines of one report, each with its source file and whether it
/// ran.
fn lines_of(report: &str) -> Result<Vec<(Line, bool)>, Unreadable> {
    report
        .lines()
        .scan(None::<String>, |file, record| {
            Some(match record.split_once(':') {
                Some(("SF", path)) => {
                    *file = Some(path.to_owned());
                    Ok(None)
                }
                Some(("DA", counts)) => line_record(file.as_deref(), counts, record).map(Some),
                _ => Ok(None),
            })
        })
        .filter_map(Result::transpose)
        .collect()
}

fn line_record(file: Option<&str>, counts: &str, record: &str) -> Result<(Line, bool), Unreadable> {
    let unreadable = || Unreadable(record.to_owned());
    let mut fields = counts.split(',');
    let line = fields.next().and_then(|line| line.parse().ok());
    let hits = fields.next().and_then(|hits| hits.parse::<u64>().ok());
    match (file, line, hits) {
        (Some(file), Some(line), Some(hits)) => Ok(((file.to_owned(), line), hits > 0)),
        _ => Err(unreadable()),
    }
}

/// Grades the reports named in `arguments`, the floor first.
///
/// # Errors
///
/// When the floor is no percentage, no report is named, or a report cannot
/// be read as lcov.
pub fn run(arguments: &[String]) -> Result<ExitCode, Box<dyn Error>> {
    let [floor, reports @ ..] = arguments else {
        return Err("coverage-floor needs a floor and at least one lcov report".into());
    };
    let floor: f64 = floor
        .parse()
        .map_err(|_| format!("the floor `{floor}` is no percentage"))?;
    if reports.is_empty() {
        return Err("coverage-floor needs at least one lcov report".into());
    }
    let texts = reports
        .iter()
        .map(|report| {
            fs::read_to_string(PathBuf::from(report))
                .map_err(|error| format!("cannot read {report}: {error}"))
        })
        .collect::<Result<Vec<_>, _>>()?;
    let lines = Lines::merge(texts.iter().map(String::as_str))
        .map_err(|Unreadable(record)| format!("an lcov record cannot be read: {record}"))?;
    let percent = lines.percent();
    if percent >= floor {
        println!("Production line coverage is {percent:.2}%, at least {floor}%.");
        return Ok(ExitCode::SUCCESS);
    }
    eprintln!("Production line coverage is {percent:.2}%, under {floor}%. Files with unrun lines:");
    lines
        .uncovered_files()
        .iter()
        .for_each(|file| eprintln!("  {file}"));
    Ok(ExitCode::FAILURE)
}

#[cfg(test)]
mod tests;
