//! The verdict of Model Formation over its contributors' issues.

use std::fmt;

use crate::model::{Issue, IssueCode, ModelIssue};

/// The issues that refused a model: never empty, without duplicates, and in
/// core's canonical order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelIssues(Vec<ModelIssue>);

/// The issues one contributor returned.
pub(crate) struct Contribution(Vec<ModelIssue>);

impl<C: IssueCode> From<Vec<Issue<C>>> for Contribution {
    fn from(issues: Vec<Issue<C>>) -> Self {
        Self(issues.into_iter().map(Issue::into_model_issue).collect())
    }
}

/// The issues resolution returned, as the error formation raises.
pub(crate) fn rejection<C: IssueCode>(issues: Vec<Issue<C>>) -> ModelIssues {
    canonical(Contribution::from(issues).0)
}

/// The Rule Sets' verdict: every issue they returned, each once and in
/// canonical order, or acceptance when they returned none.
pub(crate) fn verdict<const N: usize>(contributions: [Contribution; N]) -> Result<(), ModelIssues> {
    let issues: Vec<ModelIssue> = contributions
        .into_iter()
        .flat_map(|contribution| contribution.0)
        .collect();
    if issues.is_empty() {
        Ok(())
    } else {
        Err(canonical(issues))
    }
}

fn canonical(issues: Vec<ModelIssue>) -> ModelIssues {
    let mut issues = issues;
    issues.sort();
    issues.dedup();
    ModelIssues(issues)
}

impl ModelIssues {
    pub fn iter(&self) -> impl ExactSizeIterator<Item = &ModelIssue> {
        self.0.iter()
    }
}

impl<'a> IntoIterator for &'a ModelIssues {
    type Item = &'a ModelIssue;
    type IntoIter = std::slice::Iter<'a, ModelIssue>;

    fn into_iter(self) -> Self::IntoIter {
        self.0.iter()
    }
}

impl fmt::Display for ModelIssues {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let count = self.0.len();
        let noun = if count == 1 { "issue" } else { "issues" };
        write!(formatter, "model refused, {count} {noun}:")?;
        self.0
            .iter()
            .try_for_each(|issue| write!(formatter, "\n  {issue}"))
    }
}

impl std::error::Error for ModelIssues {}
