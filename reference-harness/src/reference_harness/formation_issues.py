"""Located Model Formation refusals in m-metamodel canonical order."""

from __future__ import annotations

from typing import TypedDict

from .value_object_resolve import RejectionError

type Location = dict[str, str]


class FormationIssue(TypedDict):
    code: str
    location: Location
    related: list[Location]


def _location_key(location: Location) -> tuple[str, str, int, str]:
    ((kind, identity),) = location.items()
    owner, member = (identity, "") if kind == "entity" else identity.rsplit(".", 1)
    namespace, _, name = owner.rpartition(".")
    return namespace, name, ("entity", "attribute", "relationship").index(kind), member


def _issue_key(issue: FormationIssue) -> tuple:
    return (
        _location_key(issue["location"]),
        issue["code"],
        [_location_key(location) for location in issue["related"]],
    )


class MultipleIssues(Exception):
    def __init__(self, issues: list[FormationIssue]) -> None:
        self.issues = sorted(issues, key=_issue_key)
        super().__init__(self.issues)


def reject_issues(issues: list[FormationIssue]) -> None:
    if len(issues) > 1:
        raise MultipleIssues(issues)
    if issues:
        issue = issues[0]
        raise RejectionError(issue["code"], f"{issue['location']}, related {issue['related']}")
