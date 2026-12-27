//! A case's oracle compared with what performing it observed
//! (`m-case-format`). Grading reads no file and reaches no database: an oracle
//! that compares by the case's model takes the one the case holds.
//!
//! SQL text is the adapter grade's to compare, so what is graded here of a
//! statement is its binds.

mod boundary;
mod edit;
mod graphs;
mod replay;
mod scenario;
mod statements;
mod values;

use std::collections::BTreeSet;
use std::error::Error;
use std::fmt;

use parallax::DomainModel;
use parallax_yaml_json::JsonValue;

use crate::case::Case;
use crate::corpus::{self, Unassembled};
use crate::json::{index, member, sequence, stated_index, text};
use crate::observations::Observations;

pub use statements::{comparable_binds, fetches_children};
pub use values::canonical;
pub(crate) use values::present;
use values::{same_classified_rows, same_stored_data_issues, same_table_state};

/// Every respect in which a run differs from what its case states, each
/// starting with the observation it concerns.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Disagreements(Vec<String>);

impl Disagreements {
    pub fn iter(&self) -> impl ExactSizeIterator<Item = &str> {
        self.0.iter().map(String::as_str)
    }
}

impl fmt::Display for Disagreements {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0.join("; "))
    }
}

impl Error for Disagreements {}

impl Case {
    /// Reads the model the case's oracle compares by, where it states graphs,
    /// a scenario or a boundary. A case that was set up holds it already.
    ///
    /// # Errors
    ///
    /// The case names no model, or its descriptor is unreadable or forms none.
    pub fn resolve_oracle(&self) -> Result<(), Unassembled> {
        let compares_by_model = matches!(self.shape.as_str(), "scenario" | "boundary")
            || ["graph", "graphs"]
                .iter()
                .any(|key| self.then().get(key).is_some());
        if compares_by_model {
            self.model()?;
        }
        Ok(())
    }

    /// Compares `observations` with everything the case states, and refuses
    /// one the case does not state.
    ///
    /// # Errors
    ///
    /// Each respect in which they differ. An oracle whose model neither
    /// [`set_up`](Case::set_up) nor [`resolve_oracle`](Case::resolve_oracle)
    /// has read is one. A case that states a `tolerance` is refused, since
    /// every comparison here is exact.
    pub fn grade(&self, observations: &Observations) -> Result<(), Disagreements> {
        if self.then().get("tolerance").is_some() {
            let refusal = "tolerance: Rust grades no case by one";
            return Err(Disagreements(vec![refusal.to_owned()]));
        }
        let mut grading = Grading {
            observations,
            graded: BTreeSet::new(),
            found: Vec::new(),
        };
        match self.shape.as_str() {
            "rejected" => grading.refusal(self),
            _ if self.choreographed() => replay::grade(self, &mut grading),
            "read" | "writeSequence" | "scenario" | "conflict" | "error" => {
                grading.modeled(self);
            }
            "edit" => edit::grade(self, &mut grading),
            "boundary" => boundary::grade(self, &mut grading),
            shape => grading
                .found
                .push(format!("shape: Rust grades no {shape} case")),
        }
        grading.verdict()
    }
}

/// The comparisons made of one run so far.
struct Grading<'o> {
    observations: &'o Observations,
    /// The observations compared, or exempt from comparison.
    graded: BTreeSet<&'static str>,
    found: Vec<String>,
}

impl<'o> Grading<'o> {
    /// The observation `key`, which counts as graded.
    fn observed(&mut self, key: &'static str) -> Option<&'o JsonValue> {
        self.graded.insert(key);
        self.observations.observed().get(key)
    }

    /// Holds the observation `key` to `agrees`.
    fn compare(&mut self, key: &'static str, agrees: impl FnOnce(Option<&JsonValue>) -> bool) {
        let observed = self.observed(key);
        if !agrees(observed) {
            self.found.push(format!("{key}: observed {observed:?}"));
        }
    }

    /// Holds the observation `key` to `stated`, compared canonically.
    fn equal(&mut self, key: &'static str, stated: Option<&JsonValue>) {
        self.compare(key, |observed| {
            observed.map(canonical) == stated.map(canonical)
        });
    }

    /// Holds the observation `key` to the count `stated`, where that is one.
    fn counts(&mut self, key: &'static str, stated: Option<usize>) {
        self.compare(key, |observed| {
            stated.is_some() && index(observed) == stated
        });
    }

    /// Holds the Database Calls made to those `case` costs.
    fn calls(&mut self, case: &Case) {
        match case.database_calls() {
            Ok(calls) => self.counts("databaseCalls", Some(calls)),
            Err(message) => {
                self.graded.insert("databaseCalls");
                self.found.push(message);
            }
        }
    }

    /// The model `case` holds, whose absence is a disagreement.
    fn model<'c>(&mut self, case: &'c Case) -> Option<&'c DomainModel> {
        let model = case.held_model();
        if model.is_none() {
            self.found
                .push("model: the oracle compares by a model the case never read".to_owned());
        }
        model
    }

    /// What was found, with each observation nothing compared.
    fn verdict(self) -> Result<(), Disagreements> {
        let unstated = self
            .observations
            .observed()
            .iter()
            .filter(|(key, _)| !self.graded.contains(key))
            .map(|(key, value)| {
                format!("{key}: observed {value:?}, which the case does not state")
            });
        let found: Vec<String> = self.found.into_iter().chain(unstated).collect();
        if found.is_empty() {
            Ok(())
        } else {
            Err(Disagreements(found))
        }
    }

    /// Grades a rejected input: the one refusal the case states, ahead of any
    /// statement.
    fn refusal(&mut self, case: &Case) {
        let presented = self.observations.emissions.len();
        if presented != 0 {
            self.found
                .push(format!("statements: a refused input presented {presented}"));
        }
        self.counts("databaseCalls", Some(0));
        let then = case.then();
        match (then.get("rejectedRule"), then.get("rejectedIssues")) {
            (Some(rule @ JsonValue::String(_)), None) => self.equal("rejectedRule", Some(rule)),
            (None, Some(issues @ JsonValue::Sequence(records))) if records.len() >= 2 => {
                self.equal("rejectedIssues", Some(issues));
            }
            _ => self
                .found
                .push("rejection: the case states neither one rule nor several issues".to_owned()),
        }
    }

    fn modeled(&mut self, case: &Case) {
        let then = case.then();
        statements::grade(case, self);
        if case.state_graded() {
            // Reported whatever their number (`m-conformance-adapter` *Unit
            // fates*).
            self.compare("databaseCalls", |observed| index(observed).is_some());
        } else {
            self.calls(case);
        }
        if case.shape == "conflict" {
            let last = sequence(case.when().get("attempts")).last();
            let affected = last.and_then(|attempt| member(attempt, "affectedRows"));
            self.counts("affectedRows", stated_index(affected));
        }
        if let Some(stated) = then.get("rows") {
            let issues = then.get("storedDataIssues");
            self.compare("rows", |observed| {
                same_classified_rows(observed, stated, issues)
            });
        }
        self.graphs(case);
        if let Some(stated) = then.get("storedDataIssues") {
            self.compare("storedDataIssues", |observed| {
                same_stored_data_issues(observed, stated)
            });
        }
        for key in ["page", "executionLifecycle"] {
            if let Some(stated) = then.get(key) {
                self.equal(key, Some(stated));
            }
        }
        if let Some(stated) = then.get("tableState") {
            self.compare("tableState", |observed| same_table_state(observed, stated));
        }
        if case.shape == "scenario" {
            scenario::grade(case, self);
        }
        if let Some(class) = then.get("errorClass") {
            self.equal("errorClass", Some(class));
            self.equal("nativeCode", native_code(case));
        }
    }

    /// Grades the graph a read states, or the graph at each milestone pin.
    fn graphs(&mut self, case: &Case) {
        let graded: [(&'static str, graphs::Agrees); 2] = [
            ("graph", graphs::same_result_graph),
            ("graphs", graphs::same_graphs),
        ];
        for (key, agrees) in graded {
            let Some(stated) = case.then().get(key) else {
                continue;
            };
            self.graded.insert(key);
            let Some(model) = self.model(case) else {
                continue;
            };
            let query = case.when().get("objectQuery");
            let target = text(query.and_then(|query| member(query, "target")));
            let ordered = graphs::ordered_roots(case.when());
            match corpus::entity(model, target) {
                Ok(target) => {
                    self.compare(key, |observed| agrees(target, ordered, observed, stated));
                }
                Err(message) => self.found.push(format!("{key}: {message}")),
            }
        }
    }
}

/// The native code the case states the server raises.
fn native_code(case: &Case) -> Option<&JsonValue> {
    case.then()
        .get("nativeCode")
        .and_then(|codes| member(codes, "postgres"))
}

#[cfg(test)]
mod tests;
