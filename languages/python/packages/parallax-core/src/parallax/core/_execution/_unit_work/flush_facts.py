from __future__ import annotations

from dataclasses import dataclass, field
from typing import Final

from parallax.core._execution._unit_work.clock import TransactionInstant
from parallax.core._execution._unit_work.row_acquisition import CoverageReadKey
from parallax.core._execution._unit_work.strategy import AuditDecoration
from parallax.core.internal.concurrency import ConcurrencyPreference
from parallax.core.internal.inheritance import InheritanceEntityView
from parallax.core.internal.metamodel import CompiledEntity, EntityIdentity
from parallax.core.internal.planned_step.keys import (
    ObjectKey,
    TemporalObjectStateKey,
    VersionedObjectStateKey,
)
from parallax.core.internal.planned_step.write_effects import TemporalWriteOwnership, WriteEffects

__all__ = ["NO_CONTINUATION", "FlushContinuation", "FlushFacts"]


class FlushContinuation:
    """What the completed stages of one flush advanced, which a write of a
    later stage of it continues from (`m-unit-work` *Flush stages*): each
    versioned state a completed update advanced, with the version it produced,
    until a completed deletion of its object ends every state it reached, and
    each temporal object's Transaction-Time revisions a completed write
    replaced.

    Two writes of one object in one flush were both admitted against the state
    standing before it, so the later one starts from what the earlier one
    left, a caller's stated revision included. What an earlier flush changed
    is no part of it: a write admitted after that flush already starts from
    what it left.
    """

    __slots__ = ("_replaced", "_versions")

    def __init__(self) -> None:
        # Each versioned object's advances, from the version a completed
        # update started at to the one it produced.
        self._versions: dict[ObjectKey, dict[int, int]] = {}
        self._replaced: set[tuple[ObjectKey, object]] = set()

    def record(self, effects: WriteEffects) -> None:
        """Remember what one completed write of the flush advanced, and
        forget the advances of each object it deleted, so a reinsertion's
        row starts from the version its insert stores."""
        versions = self._versions
        for state, produced in effects.advanced:
            versions.setdefault(state.object, {})[state.version] = produced
        for target in effects.destroyed:
            versions.pop(target, None)
        for state in effects.changed:
            if isinstance(state, TemporalObjectStateKey):
                self._replaced.add((state.object, state.milestone.tx_time))

    def version(self, state: VersionedObjectStateKey) -> VersionedObjectStateKey:
        """``state``, or the state the flush's completed updates advanced it
        to. Where it reaches is remembered for ``state``, so each later stage
        continuing from it walks only the updates completed since."""
        advances = self._versions.get(state.object)
        if advances is None:
            return state
        reached = state.version
        produced = advances.get(reached)
        while produced is not None:
            reached = produced
            produced = advances.get(reached)
        if reached == state.version:
            return state
        advances[state.version] = reached
        return VersionedObjectStateKey(state.object, reached)

    def replaced(self, target: ObjectKey, revision: object) -> bool:
        """Whether a completed write of the flush replaced a milestone of
        temporal object ``target`` standing at Transaction-Time ``revision``."""
        return (target, revision) in self._replaced


class _NoContinuation(FlushContinuation):
    """The continuation of a flush's first stage, which no stage precedes."""

    __slots__ = ()

    def record(self, effects: WriteEffects) -> None:  # pragma: no cover - never recorded
        raise TypeError("the first stage of a flush continues from nothing")


NO_CONTINUATION: Final[FlushContinuation] = _NoContinuation()

type _ReadKeys = dict[tuple[EntityIdentity, bool], CoverageReadKey]


def _no_read_keys() -> _ReadKeys:
    return {}


@dataclass(frozen=True, slots=True, kw_only=True)
class FlushFacts:
    """What every write one flush settles shares: the unit of work's
    Concurrency Preference, the attempt's Transaction Instant, captured only
    once a surviving temporal write needs it, the ownership planning reads,
    the configured audit, whether a guard can prove a milestone a write
    leaves unchanged (``guards``), and what the flush's earlier stages
    advanced (``continuation``).

    It lives for one finalization, and nothing a plan holds reaches it.
    """

    preference: ConcurrencyPreference
    instant: TransactionInstant
    ownership: TemporalWriteOwnership
    audit: AuditDecoration
    guards: bool
    continuation: FlushContinuation = NO_CONTINUATION
    _read_keys: _ReadKeys = field(
        init=False, default_factory=_no_read_keys, repr=False, compare=False
    )

    def coverage_read_key(
        self, entity: CompiledEntity, view: InheritanceEntityView, *, gated: bool
    ) -> CoverageReadKey:
        """The read ``entity``'s ranges read their coverage by, whose writes
        gate where ``gated`` and whose reads take the shared row lock
        otherwise: one instance for every range of one Entity and lock
        decision this flush settles."""
        shared_lock = not gated
        read_keys = self._read_keys
        held = read_keys.get((entity.identity, shared_lock))
        if held is None:
            held = read_keys[entity.identity, shared_lock] = CoverageReadKey(
                entity, view.primary_key.identity, shared_lock
            )
        return held
