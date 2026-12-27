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
from parallax.core import LATEST, Entity, ObjectQuery
from parallax.core.internal.base import UsageError
from parallax.core.internal.entity import UnloadedRelationshipError
from parallax.snapshot import ScopedDatabase, Snapshot, TxnContext, WireEntity, is_view_loaded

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
type TypedCall = ObjectQuery[Any, Any] | Entity | Mapping[str, object] | None
"""What the Typed form states for one step: a find's query, an insert's instance, a
``mutate``'s keyword assignments, and nothing for an ``access``."""

_WRITABLE_VIEW: Final = Position.where(Position.id == 1).as_of(
    valid_time=dt.datetime(2024, 3, 1, tzinfo=dt.UTC), tx_time=LATEST
)
_READ_ONLY_VIEW: Final = Position.where(Position.id == 1).as_of(
    valid_time=LATEST, tx_time=dt.datetime(2024, 2, 1, tzinfo=dt.UTC)
)

TYPED_CALLS: Final[Mapping[str, tuple[TypedCall, ...]]] = MappingProxyType(
    {
        "m-snapshot-read-009": (Order.where(Order.id == 1), None),
        "m-snapshot-read-015": (Order.where(Order.id == 1), {"name": "Mutant"}, None),
        "m-snapshot-read-019": (
            Order.where(Order.id == 3),
            OrderItem(id=31, order_id=3, sku="C-300", quantity=7),
            None,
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
    it, and the code of the refusal its write verb raised."""

    source: _View
    copy: Entity | None
    refused: str | None


@dataclass(frozen=True, slots=True)
class Accessed:
    """Whether the view an ``access`` step named holds the relationship at its path."""

    loaded: bool


type StepObservation = Found | Inserted | Edited | Accessed


def runs(case: case_format.Case) -> bool:
    """Whether this runner performs ``case``: a scenario of the API lane in which a
    step edits or navigates a view an earlier step published."""
    return (
        case.shape == "scenario"
        and case.document.get("lane") == "api-conformance"
        and any(step.get("action") in ("mutate", "access") for step in _steps(case))
    )


def forms(case: case_format.Case) -> tuple[Form, ...]:
    """The forms this runner performs ``case`` whole in: Typed always, and Wire
    unless a ``mutate`` only derives a copy. A Wire view is assigned to by the verb
    that writes it and never answers an edited copy."""
    steps = _steps(case)
    derives = any(step.get("action") == "mutate" for step in steps) and not _writes_views(steps)
    return ("typed",) if derives else FORMS


def _steps(case: case_format.Case) -> list[_Step]:
    when = cast("Mapping[str, Any]", case.document.get("when") or {})
    return cast("list[_Step]", when.get("scenario") or [])


def _writes_views(steps: list[_Step]) -> bool:
    """Whether the case's ``mutate`` steps are writes of the views they name: each
    names a read that states ``temporal``. Whether a pinned view may be mutated is
    the write verb's to judge (`m-temporal-write`), an edit in memory taking any."""
    mutated = [steps[cast("int", step["on"])] for step in steps if step.get("action") == "mutate"]
    return bool(mutated) and all("temporal" in read.get("objectQuery", {}) for read in mutated)


class _Abandoned(Exception):
    """Ends the attempt whose accepted writes no step commits."""


def perform(
    case: case_format.Case, db: ScopedDatabase, form: Form, database_calls: Callable[[], int]
) -> list[tuple[StepObservation, int]]:
    """Every step of ``case`` in authored order, each with what ``database_calls``
    counted while it ran.

    A case that writes the views it mutates runs in one attempt, since a view licenses
    a write only in the attempt that read it, and the attempt is abandoned once its
    last step has run. In any other case each read stands alone and each write
    commits a transaction of its own.
    """
    steps = _steps(case)
    walked: list[tuple[StepObservation, int]] = []

    def walk(surface: ScopedDatabase | TxnContext) -> None:
        calls = TYPED_CALLS[case.case_id] if form == "typed" else (None,) * len(steps)
        views: list[_View | None] = []
        for step, call in zip(steps, calls, strict=True):
            mark = database_calls()
            view, observation = _performed(case, step, call, form, views, surface)
            views.append(view)
            walked.append((observation, database_calls() - mark))

    if not _writes_views(steps):
        walk(db)
        return walked

    def attempt(tx: TxnContext) -> None:
        walked.clear()
        walk(tx)
        raise _Abandoned

    with contextlib.suppress(_Abandoned):
        db.transact(attempt, **case_format.transaction_keywords(case))
    return walked


def _performed(
    case: case_format.Case,
    step: _Step,
    call: TypedCall,
    form: Form,
    views: list[_View | None],
    surface: ScopedDatabase | TxnContext,
) -> tuple[_View | None, StepObservation]:
    """The view ``step`` leaves for a later one to name, beside what it observed."""
    if "objectQuery" in step:
        snapshot: Snapshot[Any] = (
            surface.find(cast("ObjectQuery[Any, Any]", call))
            if form == "typed"
            else surface.wire.find(step["objectQuery"])
        )
        return snapshot.result(), Found(snapshot)
    if "write" in step:
        _commit_inserts(case, step, cast("Entity | None", call), surface)
        return None, Inserted()
    on = cast("int", step["on"])
    view = views[on] if on < len(views) else None
    if view is None:
        raise ValueError(f"{case.case_id}: step {on} left no view to act on")
    if step["action"] == "access":
        return None, Accessed(_holds(view, step["path"]))
    changes = cast("Mapping[str, object]", step["set"] if call is None else call)
    return _mutated(view, changes, surface)


def _commit_inserts(
    case: case_format.Case,
    step: _Step,
    instance: Entity | None,
    surface: ScopedDatabase | TxnContext,
) -> None:
    (mutation,) = step["write"]
    if mutation["mutation"] != "insert" or not isinstance(surface, ScopedDatabase):
        raise ValueError(f"{case.case_id}: no step of this runner makes the write {mutation}")

    def insert(tx: TxnContext) -> None:
        if instance is None:
            tx.wire.insert(mutation["entity"], mutation["row"])
        else:
            tx.insert(instance)

    surface.transact(insert)


def _holds(view: _View, path: str) -> bool:
    if isinstance(view, WireEntity):
        return path in view
    loaded = is_view_loaded(view, getattr(type(view), path))
    try:
        getattr(view, path)
    except UnloadedRelationshipError:
        if not loaded:
            return False
        raise
    if not loaded:
        raise AssertionError(f"`{path}` answered a value the view does not report loaded")
    return True


def _mutated(
    view: _View, changes: Mapping[str, object], surface: ScopedDatabase | TxnContext
) -> tuple[_View | None, Edited]:
    """The edit of ``view`` a Typed ``mutate`` derives, handed inside an attempt to
    the verb that writes it. A Wire write verb takes the view and ``changes``."""
    copy = view.edit(**changes) if isinstance(view, Entity) else None
    refused = None
    if isinstance(surface, TxnContext):
        try:
            if isinstance(view, WireEntity):
                surface.wire.amend(view, changes)
            else:
                surface.amend(cast("Entity", copy))
        except UsageError as refusal:
            refused = refusal.code
    return copy, Edited(view, copy, refused)
