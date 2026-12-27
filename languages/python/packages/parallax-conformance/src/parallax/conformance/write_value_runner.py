from __future__ import annotations

import contextlib
from collections.abc import Callable, Sequence
from dataclasses import dataclass
from decimal import Decimal
from typing import Any, Final, cast, get_args

from parallax.conformance import case_format
from parallax.conformance.foreign_lifecycle_source import ForeignLifecycleSource
from parallax.conformance.forms import FORMS, Form
from parallax.conformance.story_models import Account
from parallax.core.internal.base import UsageError
from parallax.core.internal.entity import Entity
from parallax.core.internal.execution import KeyedWriteValueCode
from parallax.core.internal.unit_work import WriteEvidenceCode
from parallax.snapshot import ReadOnlyTxnContext, ScopedDatabase, TxnContext, WireEntity

__all__ = [
    "TARGET_ID",
    "UNMANAGED_ID",
    "OutsideValues",
    "WriteValueStep",
    "arrange_outside_the_attempt",
    "forms",
    "grade_step",
    "graded_outcomes",
    "runs",
    "value_of",
    "write_value_steps",
]

# The keyed write verbs a case can name. Every other action verb belongs to a
# lane this runner does not drive.
_WRITE_VALUE_ACTIONS: Final[frozenset[str]] = frozenset({"insert", "amend"})

# The fixture row every reachable write-value case reads through: every one
# targets `models/account.yaml` (fixtures: id 2, Linus, balance 250.00,
# version 1), the same row the boundary runner drives.
TARGET_ID: Final[int] = 2

# Outside the fixture range, so a value no managed read produced cannot be
# mistaken for one that was.
UNMANAGED_ID: Final[int] = 91

_ENTITY: Final[str] = "parallax.compatibility.Account"


@dataclass(frozen=True, slots=True)
class WriteValueStep:
    """One keyed write action step: the verb, its value's stated provenance, the
    read outside the writing attempt that published it — ``None`` where the case
    states none — and the refusal the case declares — ``None`` where the case
    declares the value accepted."""

    action: str
    provenance: str
    expect_error: str | None
    source_read: str | None = None


type OutsideValues = dict[int, Entity | WireEntity]
"""The value each step is handed that had to be arranged before the writing
transaction opened, by step index."""


def runs(case: case_format.Case) -> bool:
    """Whether this runner performs ``case``, raising where nothing could.

    Selection is by what a case CONTAINS rather than by what it is made of, so a
    keyed write action step cannot leave the graded set by acquiring a neighbour.
    The case schema admits only keyed write action steps beside one (`m-case-format`
    *Keyed write action steps*); this suite is the only executor of every step in
    such a case, so a document mixing one with a step this runner cannot drive
    is refused here rather than graded in part.
    """
    if case.shape != "scenario":
        return False
    steps = _scenario_steps(case)
    keyed = [step for step in steps if step.get("action") in _WRITE_VALUE_ACTIONS]
    if not keyed:
        return False
    if len(keyed) != len(steps):
        raise ValueError(
            f"{case.case_id}: a keyed write action step shares this scenario with a step no "
            "keyed-write-value runner drives; the case is api-conformance throughout, so no "
            "other executor grades the rest and it can be graded neither whole nor in part"
        )
    return True


def forms(case: case_format.Case) -> tuple[Form, ...]:
    """The forms this runner performs ``case`` whole in: Typed always, and Wire
    unless a step is handed a value of ``anotherSource``, which the write verbs
    recognize no Wire value as."""
    steps = write_value_steps(case)
    return ("typed",) if any(step.provenance == "anotherSource" for step in steps) else FORMS


def _scenario_steps(case: case_format.Case) -> list[dict[str, Any]]:
    """The case's own `when.scenario` steps, read the way every other case-driven
    runner reads its own block: the schema already fixed the shape."""
    when = cast("dict[str, Any]", case.document.get("when") or {})
    return cast("list[dict[str, Any]]", when.get("scenario") or [])


def write_value_steps(case: case_format.Case) -> list[WriteValueStep]:
    """The case's own ordered steps, in the runner's shape.

    Reads EVERY step of the scenario, which is sound for exactly the cases
    :func:`runs` selects: a selected case has already been established to carry
    keyed write action steps and nothing else. A scenario
    mixing one with a step this runner cannot drive never reaches here — it is
    refused at selection rather than partly parsed here, because grading such a
    case in part would report a pass for steps that never ran.
    """
    return [
        WriteValueStep(
            action=cast("str", step["action"]),
            provenance=cast("str", step["value"]),
            expect_error=cast("str | None", step.get("expectError")),
            source_read=cast("str | None", step.get("sourceRead")),
        )
        for step in _scenario_steps(case)
    ]


def arrange_outside_the_attempt(
    db: ScopedDatabase, steps: Sequence[WriteValueStep], form: Form = "typed"
) -> OutsideValues:
    """Arrange, before the writing transaction opens, each value the attempt itself
    cannot arrange, in the ``form`` the verb takes.

    A step stating ``sourceRead`` is handed what a read through the source the verb
    writes through published where its token says: standalone, in a read-only
    transaction, or in an earlier writable transaction that commits without writing
    (`m-case-format` *Keyed write action steps*). An ``unmanaged`` Wire value is the
    node an abandoned insertion answered, the one node no managed read published.
    """

    def read(tx: ReadOnlyTxnContext | TxnContext) -> Entity | WireEntity:
        return _target_row(tx, form)

    arranged: OutsideValues = {}
    for index, step in enumerate(steps):
        if step.source_read == "standalone":
            arranged[index] = _target_row(db, form)
        elif step.source_read == "readOnlyTransaction":
            arranged[index] = db.read_only(read)
        elif step.source_read == "earlierAttempt":
            arranged[index] = db.transact(read)
        elif step.source_read is not None:
            raise ValueError(f"unrecognized source read {step.source_read!r}")
        elif form == "wire" and step.provenance == "unmanaged":
            arranged[index] = _abandoned_insertion(db)
    return arranged


def _target_row(
    reader: ScopedDatabase | ReadOnlyTxnContext | TxnContext, form: Form
) -> Entity | WireEntity:
    query = Account.where(Account.id == TARGET_ID)
    return (reader.find(query) if form == "typed" else reader.wire.find(query)).result()


class _Abandoned(Exception):
    """Ends the unit of work whose insertion is not to stand."""


def _abandoned_insertion(db: ScopedDatabase) -> WireEntity:
    answered: list[WireEntity] = []

    def insert(tx: TxnContext) -> None:
        answered.append(
            tx.wire.insert(_ENTITY, {"id": UNMANAGED_ID, "owner": "Unmanaged", "balance": "0.00"})
        )
        raise _Abandoned

    with contextlib.suppress(_Abandoned):
        db.transact(insert)
    (node,) = answered
    return node


def value_of(
    provenance: str,
    tx: TxnContext,
    foreign: ForeignLifecycleSource,
    form: Form = "typed",
) -> Entity | WireEntity:
    """A value of the stated provenance, arranged inside the writing attempt through
    the source that produces it (`m-case-format` *Keyed write action steps*).

    ``unmanaged`` is a plainly constructed instance. ``thisSource`` is read through
    ``tx`` itself, the very source the verb under test writes through, in ``form``.
    ``anotherSource`` is read through ``foreign``, a second framework-managed source
    with its own materialization and its own lifecycle state
    (:mod:`~parallax.conformance.foreign_lifecycle_source`), because the write verbs
    recognize every value the Snapshot runtime published as their own source's
    (ADR 0010).

    Nothing here decides what any of it means: the production validator does.
    """
    if provenance == "thisSource":
        return _target_row(tx, form)
    if form == "wire":
        raise ValueError(f"no attempt arranges a Wire value of provenance {provenance!r}")
    if provenance == "unmanaged":
        return Account(id=UNMANAGED_ID, owner="Unmanaged", balance=Decimal("0.00"))
    if provenance == "anotherSource":
        (value,) = foreign.find(Account.where(Account.id == TARGET_ID))
        return value
    raise ValueError(f"unrecognized value provenance {provenance!r}")


def grade_step(
    tx: TxnContext,
    step: WriteValueStep,
    foreign: ForeignLifecycleSource,
    outside: Entity | WireEntity | None = None,
    form: Form = "typed",
) -> str | None:
    """Drive ``step``'s verb over a value of its stated provenance and grade what
    the verb answered.

    ``outside`` is the value :func:`arrange_outside_the_attempt` arranged for the step,
    which one stating ``sourceRead`` and an ``unmanaged`` Wire one always have. Any
    other value is arranged here. A value of another form than ``form`` is refused,
    since the verb is the one that takes the value's own.

    Returns the raised refusal's code when the step declared it, and ``None`` for
    an accepted value. A mismatch in either direction — an undeclared refusal, or
    a declared expectation the verb never raised — is loud, never a silently
    dropped observation.
    """
    if step.source_read is not None and outside is None:
        raise ValueError(f"a {step.source_read!r} step needs its outside read arranged")
    value = value_of(step.provenance, tx, foreign, form) if outside is None else outside
    if isinstance(value, Entity) is not (form == "typed"):
        raise ValueError(f"a {form} step was handed a {type(value).__name__}")
    return _graded(step, lambda: _apply(tx, step.action, value))


_GRADED_REFUSALS: Final = frozenset(
    (*get_args(KeyedWriteValueCode.__value__), *get_args(WriteEvidenceCode.__value__))
)
"""The refusals a write-value step grades: the value provenance refusals, and
the write-evidence refusals the same verbs raise."""


def _graded(step: WriteValueStep, verb: Callable[[], object]) -> str | None:
    try:
        verb()
    except UsageError as refusal:
        if refusal.code not in _GRADED_REFUSALS:
            raise
        if step.expect_error != refusal.code:
            declared = (
                f"expectError {step.expect_error!r}"
                if step.expect_error is not None
                else "no expectError"
            )
            raise AssertionError(
                f"the {step.action!r} verb raised {refusal.code!r} but the step declares {declared}"
            ) from refusal
        return refusal.code
    if step.expect_error is not None:
        raise AssertionError(
            f"the step declares expectError {step.expect_error!r} but the {step.action!r} "
            "verb accepted the value"
        )
    return None


def _apply(tx: TxnContext, action: str, value: Entity | WireEntity) -> None:
    if isinstance(value, Entity):
        verb = tx.insert if action == "insert" else tx.amend
        verb(value)
    elif action == "insert":
        tx.wire.insert(_ENTITY, value)
    else:
        tx.wire.amend(value, {})


def graded_outcomes(
    tx: TxnContext,
    steps: Sequence[WriteValueStep],
    foreign: ForeignLifecycleSource,
    outside: OutsideValues,
    form: Form = "typed",
) -> list[str | None]:
    """Every step's graded outcome, in authored order — the observation a case
    run reports. ``outside`` is what :func:`arrange_outside_the_attempt` arranged
    for the same steps before this transaction opened."""
    return [
        grade_step(tx, step, foreign, outside.get(index), form) for index, step in enumerate(steps)
    ]
