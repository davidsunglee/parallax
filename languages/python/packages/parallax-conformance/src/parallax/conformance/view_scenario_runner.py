from __future__ import annotations

import datetime as dt
from collections.abc import Callable, Mapping
from dataclasses import dataclass
from decimal import Decimal
from types import MappingProxyType
from typing import Any, Final, cast

from parallax.conformance import case_format
from parallax.conformance.forms import FORMS, Form
from parallax.conformance.story_models import Position
from parallax.core import LATEST, Entity, ObjectQuery
from parallax.core.internal.base import UsageError
from parallax.snapshot import ScopedDatabase, Snapshot, TxnContext, WireEntity

__all__ = [
    "TYPED_CALLS",
    "Accessed",
    "Edited",
    "Found",
    "Inserted",
    "StepObservation",
    "forms",
    "perform",
    "runs",
]

type _Step = Mapping[str, Any]
type _View = Entity | WireEntity
type TypedCall = ObjectQuery[Any, Any] | Mapping[str, object]
"""What the Typed form states for one step: a find's query, or a ``mutate``'s keyword
assignments."""

_WRITABLE_VIEW: Final = Position.where(Position.id == 1).as_of(
    valid_time=dt.datetime(2024, 3, 1, tzinfo=dt.UTC), tx_time=LATEST
)
_READ_ONLY_VIEW: Final = Position.where(Position.id == 1).as_of(
    valid_time=LATEST, tx_time=dt.datetime(2024, 2, 1, tzinfo=dt.UTC)
)

TYPED_CALLS: Final[Mapping[str, tuple[TypedCall, ...]]] = MappingProxyType(
    {
        "m-temporal-write-031": (_WRITABLE_VIEW, {"value": Decimal("250.00")}),
        "m-temporal-write-032": (_READ_ONLY_VIEW, {"value": Decimal("999.00")}),
        "m-temporal-write-039": (
            _WRITABLE_VIEW,
            _READ_ONLY_VIEW,
            {"value": Decimal("250.00")},
            {"value": Decimal("999.00")},
        ),
    }
)
"""The Typed calls of each case this runner performs in Typed, one per authored step."""


@dataclass(frozen=True, slots=True)
class Found:
    """What a find step's read published."""

    snapshot: Snapshot[Any]


@dataclass(frozen=True, slots=True)
class Inserted:
    """A write step whose own transaction committed."""


@dataclass(frozen=True, slots=True)
class Edited:
    """The view a ``mutate`` step named, the edited copy the Typed form derived from
    it, and the code of the refusal its write verb raised where the step states one."""

    source: _View
    copy: Entity | None
    refused: str | None


@dataclass(frozen=True, slots=True)
class Accessed:
    """Whether the view an ``access`` step named holds the relationship at its path."""

    loaded: bool


type StepObservation = Found | Inserted | Edited | Accessed


def runs(case: case_format.Case) -> bool:
    """Whether ``case`` is a scenario of the API lane in which a step edits or
    navigates a view an earlier step published."""
    return (
        case.shape == "scenario"
        and case.document.get("lane") == "api-conformance"
        and any(step.get("action") in ("mutate", "access") for step in _steps(case))
    )


def forms(case: case_format.Case) -> tuple[Form, ...]:
    """The forms with a public call for every step of ``case``: Typed always, and Wire
    unless a ``mutate`` is accepted. An accepted one derives an edited copy, which no
    Wire call answers. A refused one shows its refusal alone, which the Wire write
    verb raises."""
    accepted = any(
        step.get("action") == "mutate" and "expectError" not in step for step in _steps(case)
    )
    return ("typed",) if accepted else FORMS


def _steps(case: case_format.Case) -> list[_Step]:
    when = cast("Mapping[str, Any]", case.document.get("when") or {})
    return cast("list[_Step]", when.get("scenario") or [])


def _refusing_reads(case: case_format.Case) -> dict[int, int]:
    """Each read whose view a write verb is to refuse, by step index, with the last
    ``mutate`` stating that refusal. A view licenses a write only in the attempt that
    read it, so the read and the refusal share one."""
    return {
        cast("int", step["on"]): index
        for index, step in enumerate(_steps(case))
        if step.get("action") == "mutate" and "expectError" in step
    }


def perform(
    case: case_format.Case, db: ScopedDatabase, form: Form, database_calls: Callable[[], int]
) -> list[tuple[StepObservation, int]]:
    """Every step of ``case`` in authored order through the calls of ``form``, each
    with what ``database_calls`` counted while it ran.

    A read stands alone and a write commits a transaction of its own. Only the reads
    of :func:`_refusing_reads` open an attempt, which commits once the refusal is met,
    so a write buffered despite it reaches the database.
    """
    steps = _steps(case)
    typed = _typed_calls(case) if form == "typed" else ()
    refusing = _refusing_reads(case)
    views: list[_View | None] = []
    walked: list[tuple[StepObservation, int]] = []

    def take(index: int, surface: ScopedDatabase | TxnContext) -> None:
        step = steps[index]
        view = _named_view(case, step, views)
        mark = database_calls()
        left, observation = (
            _typed_step(step, typed[index], view, surface)
            if form == "typed"
            else _wire_step(case, step, view, surface)
        )
        walked.append((observation, database_calls() - mark))
        views.append(left)

    def attempt(first: int, last: int) -> Callable[[TxnContext], None]:
        def refuse(tx: TxnContext) -> None:
            for index in range(first, last + 1):
                take(index, tx if index in (first, last) else db)

        return refuse

    while (index := len(walked)) < len(steps):
        if index in refusing:
            db.transact(attempt(index, refusing[index]), **case_format.transaction_keywords(case))
        else:
            take(index, db)
    return walked


def _typed_calls(case: case_format.Case) -> tuple[TypedCall, ...]:
    """The stated Typed calls of ``case``, refused unless each step has the one it
    takes, so no step falls back to the case's own Wire input."""
    calls = TYPED_CALLS.get(case.case_id, ())
    taken = [ObjectQuery if "objectQuery" in step else Mapping for step in _steps(case)]
    if len(calls) != len(taken) or not all(map(isinstance, calls, taken, strict=True)):
        raise ValueError(f"{case.case_id}: a step has no Typed call stated for it")
    return calls


def _named_view(case: case_format.Case, step: _Step, views: list[_View | None]) -> _View | None:
    if "on" not in step:
        return None
    on = cast("int", step["on"])
    view = views[on] if on < len(views) else None
    if view is None:
        raise ValueError(f"{case.case_id}: step {on} left no view to act on")
    return view


def _typed_step(
    step: _Step, call: TypedCall, view: _View | None, surface: ScopedDatabase | TxnContext
) -> tuple[_View | None, StepObservation]:
    """The view ``step`` leaves for a later one to name, beside what it observed."""
    if isinstance(call, ObjectQuery):
        snapshot = surface.find(call)
        return snapshot.result(), Found(snapshot)
    source = cast("Entity", view)
    copy = source.edit(**call)
    refused = (
        _refusal(lambda: cast("TxnContext", surface).amend(copy)) if "expectError" in step else None
    )
    return copy, Edited(source, copy, refused)


def _wire_step(
    case: case_format.Case,
    step: _Step,
    view: _View | None,
    surface: ScopedDatabase | TxnContext,
) -> tuple[_View | None, StepObservation]:
    """The view ``step`` leaves for a later one to name, beside what it observed."""
    if "objectQuery" in step:
        snapshot = surface.wire.find(step["objectQuery"])
        return snapshot.result(), Found(snapshot)
    if "write" in step:
        _commit_insert(case, step, cast("ScopedDatabase", surface))
        return None, Inserted()
    node = cast("WireEntity", view)
    if step["action"] == "access":
        return None, Accessed(step["path"] in node)
    if "expectError" not in step:
        raise ValueError(f"{case.case_id}: no Wire call derives an edited copy")
    tx = cast("TxnContext", surface)
    return None, Edited(node, None, _refusal(lambda: tx.wire.amend(node, step["set"])))


def _commit_insert(case: case_format.Case, step: _Step, db: ScopedDatabase) -> None:
    (mutation,) = step["write"]
    if mutation["mutation"] != "insert":
        raise ValueError(f"{case.case_id}: no step of this runner makes the write {mutation}")

    def insert(tx: TxnContext) -> None:
        tx.wire.insert(mutation["entity"], mutation["row"])

    db.transact(insert)


def _refusal(write: Callable[[], object]) -> str | None:
    try:
        write()
    except UsageError as refusal:
        return refusal.code
    return None
