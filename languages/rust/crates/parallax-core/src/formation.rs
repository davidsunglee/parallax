//! The verdict of Model Formation over its contributors' issues.

use std::fmt;

use crate::model::{Issue, IssueCode, ModelIssue};

/// The issues that refused a model: never empty, without duplicates, and in
/// core's canonical order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelIssues(Vec<ModelIssue>);

/// The issues resolution returned, as the error formation raises.
pub(crate) fn rejection<C: IssueCode>(issues: Vec<Issue<C>>) -> ModelIssues {
    let mut issues: Vec<ModelIssue> = issues.into_iter().map(Issue::into_model_issue).collect();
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
