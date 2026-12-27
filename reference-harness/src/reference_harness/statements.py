"""Authored SQL locations shared by corpus validation and execution."""

from __future__ import annotations

from collections import Counter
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


def statement_counts(entries: Any) -> Counter[str]:
    """How many statements a ``statements`` entry list authors for each dialect it names."""
    return Counter(
        dialect
        for entry in (entries if isinstance(entries, list) else [])
        if isinstance(entry, dict) and isinstance(entry.get("sql"), dict)
        for dialect in entry["sql"]
    )


def case_dialects(case: dict[str, Any]) -> frozenset[str] | None:
    """The dialects *case* states an observation under, or ``None`` where it names none.

    A case that names no dialect applies under every one. ``binding`` names none:
    a dialect it leaves out inherits the corpus default.
    """
    keyed: list[Any] = [
        entry.get("sql")
        for group in statement_groups(case)
        for entry in group.entries
        if isinstance(entry, dict)
    ]
    for block, member in (("then", "outcome"), ("when", "binding")):
        owner = case.get(block)
        keyed.append(owner.get(member) if isinstance(owner, dict) else None)
    named = {dialect for value in keyed if isinstance(value, dict) for dialect in value}
    return frozenset(named) or None


def dialect_problems(case: dict[str, Any]) -> Iterator[str]:
    """Check authored dialect coverage independently of selected providers."""
    for group in statement_groups(case):
        if group.member == "apply":
            continue
        dialects: set[str] = set()
        for index, entry in enumerate(group.entries):
            if not isinstance(entry, dict) or not isinstance(entry.get("sql"), dict):
                continue
            keys = set(entry["sql"])
            location = f"{group.location}[{index}]"
            if group.owner is case.get("then") and dialects and keys != dialects:
                yield (
                    f"{location}: sql map keys {sorted(keys)} != first statement's "
                    f"sql map keys {sorted(dialects)}"
                )
            else:
                dialects.update(keys)
            binds = entry.get("binds")
            if isinstance(binds, dict) and set(binds) != keys:
                yield f"{location}: binds map keys {sorted(binds)} != sql map keys {sorted(keys)}"
        reference = group.owner.get("referenceSql")
        if (
            group.member == "statements"
            and isinstance(reference, dict)
            and set(reference) != dialects
        ):
            yield (
                f"{group.path}: referenceSql map keys {sorted(reference)} != golden sql "
                f"map keys {sorted(dialects)}"
            )
