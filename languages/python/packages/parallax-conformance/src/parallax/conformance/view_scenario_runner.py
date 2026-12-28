from __future__ import annotations

import contextlib
import datetime as dt
from collections.abc import Callable, Mapping
from dataclasses import dataclass
from decimal import Decimal
from types import MappingProxyType
from typing import Any, Final, cast

from parallax.conformance import case_format
from parallax.conformance.forms import FORMS, Form
from parallax.conformance.read_models import Balance
from parallax.conformance.story_models import Order, OrderItem, Position
from parallax.core import LATEST, Entity, ObjectQuery, UnloadedRelationshipError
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
type TypedCall = ObjectQuery[Any, Any] | Entity | Mapping[str, object] | Callable[[Any], object]
"""What the Typed form states for one step: a find's query, the instance a write inserts, a
``mutate``'s keyword assignments, or an ``access`` of the view it names."""

_WRITABLE_VIEW: Final = Position.where(Position.id == 1).as_of(
    valid_time=dt.datetime(2024, 3, 1, tzinfo=dt.UTC), tx_time=LATEST
)
_READ_ONLY_VIEW: Final = Position.where(Position.id == 1).as_of(
    valid_time=LATEST, tx_time=dt.datetime(2024, 2, 1, tzinfo=dt.UTC)
)

TYPED_CALLS: Final[Mapping[str, tuple[TypedCall, ...]]] = MappingProxyType(
    {
        "m-snapshot-read-009": (Order.where(Order.id == 1), lambda order: order.statuses),
        "m-snapshot-read-015": (
            Order.where(Order.id == 1),
            {"name": "Mutant"},
            lambda order: order.statuses,
        ),
        "m-snapshot-read-019": (
            Order.where(Order.id == 3),
            OrderItem(id=31, order_id=3, sku="C-300", quantity=7),
            lambda order: order.items,
        ),
        "m-temporal-write-031": (_WRITABLE_VIEW, {"value": Decimal("250.00")}),
        "m-temporal-write-032": (_READ_ONLY_VIEW, {"value": Decimal("999.00")}),
        "m-temporal-write-039": (
            _WRITABLE_VIEW,
            _READ_ONLY_VIEW,
            {"value": Decimal("250.00")},
            {"value": Decimal("999.00")},
        ),
        "m-temporal-write-092": (
            Balance.where(Balance.id == 1).as_of(tx_time=dt.datetime(2024, 3, 1, tzinfo=dt.UTC)),
            {"value": Decimal("999.00")},
        ),
    }
)
"""The Typed calls of each case, one per authored step."""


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
    it, and the code of the refusal its write verb raised, if it was handed the edit
    and raised one."""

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
    unless a ``mutate`` owes the copy it derives, which no Wire call answers. One that
    judges no pin does, and so does one whose rows the case states or a step names."""
    steps = _steps(case)
    judged = _judged_steps(case)
    named = {step.get(member) for step in steps for member in ("on", "sameObjectAs")}
    owes_copy = any(
        step.get("action") == "mutate"
        and (index not in judged or index in named or "expectRows" in step)
        for index, step in enumerate(steps)
    )
    return ("typed",) if owes_copy else FORMS


def _steps(case: case_format.Case) -> list[_Step]:
    when = cast("Mapping[str, Any]", case.document.get("when") or {})
    return cast("list[_Step]", when.get("scenario") or [])


def _judged_steps(case: case_format.Case) -> set[int]:
    """Each ``mutate`` whose ``on`` names a read under a ``temporal`` pin, with that read.

    The write verb is what judges a pin, and a view licenses a write only in the
    attempt that read it, so these steps share one."""
    steps = _steps(case)
    return {
        judged
        for index, step in enumerate(steps)
        if step.get("action") == "mutate"
        and "temporal" in steps[cast("int", step["on"])].get("objectQuery", {})
        for judged in (index, cast("int", step["on"]))
    }


class _Abandoned(Exception):
    """Ends the attempt whose accepted writes no step commits."""


def perform(
    case: case_format.Case, db: ScopedDatabase, form: Form, database_calls: Callable[[], int]
) -> list[tuple[StepObservation, int]]:
    """Every step of ``case`` in authored order through the calls of ``form``, each
    with what ``database_calls`` counted while it ran.

    A read stands alone and a write commits a transaction of its own. The steps of
    :func:`_judged_steps` share one attempt, abandoned after the last of them: it
    hands each edit to its write verb, and no step states the write itself.
    """
    steps = _steps(case)
    typed = _typed_calls(case) if form == "typed" else ()
    judged = _judged_steps(case)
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

    def attempt(tx: TxnContext) -> None:
        for index in range(min(judged), max(judged) + 1):
            take(index, tx if index in judged else db)
        raise _Abandoned

    while (index := len(walked)) < len(steps):
        if index in judged:
            with contextlib.suppress(_Abandoned):
                db.transact(attempt, **case_format.transaction_keywords(case))
        else:
            take(index, db)
    return walked


def _typed_calls(case: case_format.Case) -> tuple[TypedCall, ...]:
    """The stated Typed calls of ``case``, refused unless each step has the one it
    takes, so no step falls back to the case's own Wire input."""
    calls = TYPED_CALLS.get(case.case_id, ())
    taken = [_call_type(step) for step in _steps(case)]
    if len(calls) != len(taken) or not all(map(isinstance, calls, taken, strict=True)):
        raise ValueError(f"{case.case_id}: a step has no Typed call stated for it")
    return calls


def _call_type(step: _Step) -> type:
    if "objectQuery" in step:
        return ObjectQuery
    if "write" in step:
        return Entity
    return cast("type", Callable if step["action"] == "access" else Mapping)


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
        snapshot = surface.find(cast("ObjectQuery[Any, Any]", call))
        return snapshot.result(), Found(snapshot)
    if isinstance(call, Entity):
        cast("ScopedDatabase", surface).transact(lambda tx: tx.insert(call))
        return None, Inserted()
    source = cast("Entity", view)
    if isinstance(call, Callable):
        return None, Accessed(_answers(call, source, step["path"]))
    copy = source.edit(**call)
    return copy, _mutated(source, copy, surface, lambda tx: tx.amend(copy))


def _answers(access: Callable[[Any], object], view: Entity, path: str) -> bool:
    """Whether ``access`` answers from ``view``, raising a refusal of any other
    relationship than ``path``."""
    try:
        access(view)
    except UnloadedRelationshipError as refusal:
        if refusal.path != path:
            raise
        return False
    return True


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
    if isinstance(surface, ScopedDatabase):
        raise ValueError(f"{case.case_id}: no Wire call derives an edited copy")
    assigned = step.get("set", {})
    return None, _mutated(node, None, surface, lambda tx: tx.wire.amend(node, assigned))


def _mutated(
    source: _View,
    copy: Entity | None,
    surface: ScopedDatabase | TxnContext,
    amend: Callable[[TxnContext], object],
) -> Edited:
    """What an edit of ``source`` observed. In an attempt ``amend`` hands it to the
    write verb, which refuses it or not; outside one it stays in memory."""
    refused: str | None = None
    if not isinstance(surface, ScopedDatabase):
        try:
            amend(surface)
        except UsageError as refusal:
            refused = refusal.code
    return Edited(source, copy, refused)


def _commit_insert(case: case_format.Case, step: _Step, db: ScopedDatabase) -> None:
    (mutation,) = step["write"]
    if mutation["mutation"] != "insert":
        raise ValueError(f"{case.case_id}: no step of this runner makes the write {mutation}")

    def insert(tx: TxnContext) -> None:
        tx.wire.insert(mutation["entity"], mutation["row"])

    db.transact(insert)
