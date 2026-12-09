from __future__ import annotations

import math
from dataclasses import dataclass, replace

__all__ = [
    "OnDemandOptions",
    "PoolOptions",
    "RetentionOptions",
    "positive_seconds",
    "reservation_retention",
]


def _integer(name: str, value: object) -> int:
    """``value`` as a plain ``int``, refusing a Boolean.

    ``bool`` is an ``int`` subclass, so ``max_size=True`` would otherwise
    configure a capacity of one. Nothing else is coerced either: an integral
    float is a different type expressing a different intent, and accepting it
    would make ``max_size=10.0`` and ``max_size=10`` two spellings a reader has
    to know are the same.
    """
    if isinstance(value, bool) or not isinstance(value, int):
        raise TypeError(f"{name} takes an int (got {value!r})")
    return value


def positive_seconds(name: str, value: object) -> float:
    """``value`` as a finite positive number of seconds.

    Integers are accepted and normalized to ``float``, so ``15`` and ``15.0``
    are one value. A Boolean, a nonfinite, a zero, and a negative are each
    refused: zero and infinity would be sentinels for "disabled" and
    "unlimited", and neither is a control this configuration offers.
    """
    if isinstance(value, bool) or not isinstance(value, int | float):
        raise TypeError(f"{name} takes a number of seconds (got {value!r})")
    seconds = float(value)
    if not math.isfinite(seconds):
        raise ValueError(f"{name} takes a finite number of seconds (got {value!r})")
    if seconds <= 0.0:
        raise ValueError(f"{name} takes a positive number of seconds (got {value!r})")
    return seconds


def _set_normalized_fields(options: object, **normalized: object) -> None:
    """Write ``normalized`` back over a frozen record's own fields.

    Validation normalizes as well as refuses — an ``int`` number of seconds
    becomes a ``float``, so ``15`` and ``15.0`` are one value afterwards — and a
    frozen dataclass has no other way to keep what its own ``__post_init__``
    decided.
    """
    for name, value in normalized.items():
        object.__setattr__(options, name, value)


def _capacity(value: object) -> int:
    capacity = _integer("max_size", value)
    if capacity < 1:
        raise ValueError(f"max_size takes at least 1 connection (got {value!r})")
    return capacity


def _waiting(value: object) -> int:
    waiting = _integer("max_waiting", value)
    if waiting < 0:
        raise ValueError(f"max_waiting takes a nonnegative queue length (got {value!r})")
    return waiting


def _workers(value: object) -> int:
    workers = _integer("num_workers", value)
    if workers < 1:
        raise ValueError(f"num_workers takes at least 1 worker (got {value!r})")
    return workers


@dataclass(frozen=True, slots=True, kw_only=True)
class _SharedRetention:
    """Every setting both retention policies carry, declared and checked once.

    Each is a fact about one pool; the budgets an acquisition and startup spend
    belong to the adapter, because they span the whole runtime. The PostgreSQL
    lifecycle guide owns their operational meanings. One shared declaration
    keeps defaults and range checks from drifting between policies.
    """

    max_size: int = 10
    max_waiting: int = 0
    max_lifetime: float = 3600.0
    reconnect_timeout: float = 300.0
    num_workers: int = 3

    def __post_init__(self) -> None:
        _set_normalized_fields(
            self,
            max_size=_capacity(self.max_size),
            max_waiting=_waiting(self.max_waiting),
            num_workers=_workers(self.num_workers),
            max_lifetime=positive_seconds("max_lifetime", self.max_lifetime),
            reconnect_timeout=positive_seconds("reconnect_timeout", self.reconnect_timeout),
        )


@dataclass(frozen=True, slots=True, kw_only=True)
class PoolOptions(_SharedRetention):
    """Keep connections between operations, within a bounded capacity.

    ``min_size`` is the capacity the runtime tries to keep ready and ``max_size``
    the ceiling it may grow to; ``idle_timeout`` retires capacity above the minimum
    incrementally rather than giving each connection an exact idle deadline.
    Neither that retirement nor retirement by age interrupts a connection an
    operation is using.
    """

    min_size: int = 1
    idle_timeout: float = 600.0

    def __post_init__(self) -> None:
        super().__post_init__()
        minimum = _integer("min_size", self.min_size)
        if not 0 <= minimum <= self.max_size:
            raise ValueError(
                f"min_size takes 0 through max_size={self.max_size} (got {self.min_size!r})"
            )
        _set_normalized_fields(
            self, min_size=minimum, idle_timeout=positive_seconds("idle_timeout", self.idle_timeout)
        )


@dataclass(frozen=True, slots=True, kw_only=True)
class OnDemandOptions(_SharedRetention):
    """Keep no connection between operations.

    An acquisition with spare capacity establishes a connection on its own
    thread, and releasing one closes it unless a caller is already waiting, in
    which case it is handed straight on, or replaced on a pool worker if it came
    back broken or expired. So this bounds concurrency without holding inventory — it does NOT
    promise a brand-new physical connection per operation, and there is no
    ``min_size`` or ``idle_timeout`` here because there is no inventory for either to
    describe. ``max_lifetime``, ``reconnect_timeout``, and ``num_workers`` still
    apply: they govern the replacement and hand-on paths rather than idle
    retention.

    One establishment behavior is worth knowing before tuning: on the
    acquiring thread, the driver derives its own connection-establishment
    timeout from whatever remains of the acquisition budget, overriding a
    ``connect_timeout`` from the connection string or the environment for that
    creation. The adapter's ``acquire_timeout`` is therefore the control that
    matters there, and the two do not compose as independent limits; a pool
    worker's replacement dial keeps ``connect_timeout`` as configured.
    """


type RetentionOptions = PoolOptions | OnDemandOptions
"""Either retention policy, as the one thing an adapter is configured with."""


def reservation_retention(writer: RetentionOptions) -> RetentionOptions:
    """The retention of the writer capacity key reservations borrow.

    The writer's own policy at a capacity of one connection with one worker
    and no retained minimum, so nothing connects until the first reservation;
    its idle retirement and lifetime are the writer's, so the connection is
    kept and replaced exactly as the writer's are. Waiting is unbounded because
    every reservation already spends a deadline of its own.
    """
    if isinstance(writer, PoolOptions):
        return replace(writer, min_size=0, max_size=1, max_waiting=0, num_workers=1)
    return replace(writer, max_size=1, max_waiting=0, num_workers=1)
