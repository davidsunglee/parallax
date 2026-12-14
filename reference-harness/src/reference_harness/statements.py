"""Authored SQL locations shared by corpus validation and execution."""

from __future__ import annotations

from collections.abc import Iterator
from dataclasses import dataclass
from typing import Any


@dataclass(frozen=True)
class StatementGroup:
    owner: dict[str, Any]
    path: str
    member: str = "statements"

    @property
    def entries(self) -> list[Any]:
        entries = self.owner.get(self.member)
        return entries if isinstance(entries, list) else []

    @property
    def location(self) -> str:
        return f"{self.path}.{self.member}"


def _steps(owner: Any, key: str) -> Iterator[tuple[int, dict[str, Any]]]:
    steps = owner.get(key) if isinstance(owner, dict) else None
    if isinstance(steps, list):
        for index, step in enumerate(steps):
            if isinstance(step, dict):
                yield index, step


def statement_groups(case: dict[str, Any]) -> Iterator[StatementGroup]:
    """Visit statement sites only, leaving identically named document fields opaque."""
    then = case.get("then")
    if isinstance(then, dict):
        yield StatementGroup(then, "then")
    given = case.get("given")
    if isinstance(given, dict) and "apply" in given:
        yield StatementGroup(given, "given", "apply")
    when = case.get("when")
    if not isinstance(when, dict):
        return
    for index, step in _steps(when, "scenario"):
        path = f"when.scenario[{index}]"
        if "flush" in step:
            yield StatementGroup(step, path, "flush")
        yield StatementGroup(step, path)
    for index, attempt in _steps(when, "attempts"):
        yield StatementGroup(attempt, f"when.attempts[{index}]")
    for index, turn in _steps(when.get("concurrency"), "rounds"):
        for node in ("A", "B"):
            step = turn.get(node)
            if isinstance(step, dict):
                yield StatementGroup(step, f"when.concurrency.rounds[{index}].{node}")
