//! The jobs of a GitHub Actions workflow, whose commands run on this host.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::PathBuf;
use std::process::Command;

use parallax_yaml_json::parse_yaml;
use serde_json::Value;

/// Values by the name an expression or a step's `id` gives them.
type Values = BTreeMap<String, String>;

/// Where a workflow's commands run, and what GitHub tells them.
pub struct Host {
    pub checkout: PathBuf,
    /// Searched for programs before the `PATH` of this process.
    pub programs: PathBuf,
    /// The file GitHub reads a step's outputs from.
    pub output: PathBuf,
    pub commit: String,
    pub variables: Vec<(&'static str, String)>,
}

/// The step that failed and what it wrote to standard error, or `needs` and the
/// job that did not succeed.
#[derive(Debug)]
pub struct Failure {
    pub step: String,
    pub reason: String,
}

pub struct Workflow {
    pub document: Value,
    /// Which attempt of the run this is, from 1.
    attempt: u32,
    /// The outputs of each job that succeeded, in this attempt or an earlier one.
    passed: BTreeMap<String, Values>,
}

fn texts(value: &Value) -> Vec<&str> {
    match value {
        Value::Null => Vec::new(),
        Value::String(text) => vec![text],
        Value::Array(texts) => texts.iter().map(|text| text.as_str().unwrap()).collect(),
        _ => panic!("{value} is no text"),
    }
}

/// `text`, or the value of the one expression it is.
fn resolved(text: &str, values: &Values) -> String {
    let expression = text
        .strip_prefix("${{ ")
        .and_then(|text| text.strip_suffix(" }}"));
    let Some(name) = expression else {
        assert!(!text.contains("${{"), "{text}");
        return text.to_owned();
    };
    values
        .get(name)
        .unwrap_or_else(|| panic!("nothing here is called `{name}`"))
        .clone()
}

/// The outputs a step wrote, one to a line or between two delimiters.
fn outputs(written: &str) -> Values {
    let mut lines = written.lines();
    let mut outputs = Values::new();
    while let Some(line) = lines.next() {
        let (name, value) = if let Some((name, delimiter)) = line.split_once("<<") {
            let length = lines
                .clone()
                .position(|line| line == delimiter)
                .unwrap_or_else(|| panic!("no line `{delimiter}` ends `{name}`"));
            let value: Vec<&str> = lines.by_ref().take(length).collect();
            lines.next();
            (name, value.join("\n"))
        } else {
            let (name, value) = line.split_once('=').unwrap();
            (name, value.to_owned())
        };
        outputs.insert(name.to_owned(), value);
    }
    outputs
}

/// Refuses a key of `object` that would change how it runs and is not followed
/// here, such as `if` or `continue-on-error`.
fn holds_only(object: &Value, keys: &[&str]) {
    let found: BTreeSet<&str> = object
        .as_object()
        .unwrap()
        .keys()
        .map(|key| &**key)
        .collect();
    let known = keys.iter().copied().collect();
    assert!(found.is_subset(&known), "{found:?}");
}

impl Workflow {
    pub fn read(text: &str) -> Self {
        Self {
            document: serde_json::to_value(parse_yaml(text).unwrap()).unwrap(),
            attempt: 1,
            passed: BTreeMap::new(),
        }
    }

    /// The workflow after `job` succeeded with `outputs`.
    pub fn after(mut self, job: &str, outputs: &[(&str, &str)]) -> Self {
        let outputs = outputs
            .iter()
            .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
            .collect();
        self.passed.insert(job.to_owned(), outputs);
        self
    }

    /// Starts the next attempt of the run. A job that is not run in it keeps the
    /// outputs it has.
    pub fn run_again(&mut self) {
        self.attempt += 1;
    }

    /// Runs the commands of `job` as GitHub does: each step after the one before
    /// it succeeded, and none unless every job that `job` needs did.
    pub fn run(&mut self, job: &str, host: &Host) -> Result<(), Failure> {
        self.passed.remove(job);
        let stated = &self.document["jobs"][job];
        holds_only(
            stated,
            &[
                "needs",
                "outputs",
                "permissions",
                "runs-on",
                "steps",
                "timeout-minutes",
            ],
        );
        let mut values = Values::from([
            ("github.run_attempt".to_owned(), self.attempt.to_string()),
            ("github.sha".to_owned(), host.commit.clone()),
            ("github.token".to_owned(), "token".to_owned()),
        ]);
        for needed in texts(&stated["needs"]) {
            let outputs = self.passed.get(needed).ok_or_else(|| Failure {
                step: "needs".to_owned(),
                reason: needed.to_owned(),
            })?;
            values.extend(
                outputs
                    .iter()
                    .map(|(name, value)| (format!("needs.{needed}.outputs.{name}"), value.clone())),
            );
        }
        for step in stated["steps"].as_array().unwrap() {
            let written = host.step(step, &values)?;
            if let Some(id) = step["id"].as_str() {
                values.extend(
                    outputs(&written)
                        .into_iter()
                        .map(|(name, value)| (format!("steps.{id}.outputs.{name}"), value)),
                );
            }
        }
        let outputs = stated["outputs"].as_object().map(|outputs| {
            outputs
                .iter()
                .map(|(name, value)| (name.clone(), resolved(value.as_str().unwrap(), &values)))
                .collect()
        });
        self.passed
            .insert(job.to_owned(), outputs.unwrap_or_default());
        Ok(())
    }
}

impl Host {
    /// Runs `script` as the command of a step, and answers what it wrote as
    /// outputs.
    pub fn command(
        &self,
        name: &str,
        script: &str,
        directory: &str,
        environment: &Values,
    ) -> Result<String, Failure> {
        assert!(!script.contains("${{"), "{script}");
        fs::write(&self.output, "").unwrap();
        let path = std::env::var("PATH").unwrap();
        let output = Command::new("bash")
            .args(["-e", "-c", script])
            .current_dir(self.checkout.join(directory))
            .env_remove("GH_TOKEN")
            .env("PATH", format!("{}:{path}", self.programs.display()))
            .env("GITHUB_OUTPUT", &self.output)
            .env("GITHUB_SHA", &self.commit)
            .envs(self.variables.iter().map(|(name, value)| (name, value)))
            .envs(environment)
            .output()
            .unwrap();
        if output.status.success() {
            Ok(fs::read_to_string(&self.output).unwrap())
        } else {
            Err(Failure {
                step: name.to_owned(),
                reason: String::from_utf8(output.stderr).unwrap(),
            })
        }
    }

    /// Runs a step that is a command. One that uses an action has done its work
    /// on this host already.
    fn step(&self, step: &Value, values: &Values) -> Result<String, Failure> {
        holds_only(
            step,
            &[
                "env",
                "id",
                "name",
                "run",
                "uses",
                "with",
                "working-directory",
            ],
        );
        let Some(script) = step["run"].as_str() else {
            let action = step["uses"].as_str().unwrap();
            if action.starts_with("actions/checkout@") {
                let checked_out = resolved(step["with"]["ref"].as_str().unwrap(), values);
                assert_eq!(checked_out, self.commit);
            }
            return Ok(String::new());
        };
        let environment = step["env"]
            .as_object()
            .into_iter()
            .flatten()
            .map(|(name, value)| (name.clone(), resolved(value.as_str().unwrap(), values)))
            .collect();
        self.command(
            step["name"].as_str().unwrap(),
            script,
            step["working-directory"].as_str().unwrap_or_default(),
            &environment,
        )
    }
}
