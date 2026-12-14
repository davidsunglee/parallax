"""Located Model Formation refusals in m-metamodel canonical order."""

from __future__ import annotations

from collections.abc import Callable
from typing import TypedDict

from .case_assertions import CaseFailure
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


class FormationIssues:
    """Accumulate independent checks before deciding if one rule suffices."""

    def __init__(self) -> None:
        self._located: list[FormationIssue] = []
        self._unlocated: list[RejectionError] = []

    def record(self, code: str, location: Location, related: list[Location]) -> None:
        self._located.append(FormationIssue(code=code, location=location, related=related))

    def refuse(self, rule: str, detail: str) -> None:
        self._unlocated.append(RejectionError(rule, detail))

    def check[**P](self, validate: Callable[P, None], /, *args: P.args, **kwargs: P.kwargs) -> None:
        try:
            validate(*args, **kwargs)
        except RejectionError as exc:
            self._unlocated.append(exc)

    def reject(self) -> None:
        if self._unlocated:
            if self._located or len(self._unlocated) > 1:
                raise CaseFailure(
                    f"formation cannot express all issues: {self._located!r}, {self._unlocated!r}"
                )
            raise self._unlocated[0]
        if len(self._located) > 1:
            raise MultipleIssues(self._located)
        if self._located:
            issue = self._located[0]
            raise RejectionError(issue["code"], f"{issue['location']}, related {issue['related']}")
