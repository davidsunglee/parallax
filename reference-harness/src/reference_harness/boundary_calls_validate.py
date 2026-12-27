"""The Database Call count of a boundary case, held to the outcomes beside it
(`m-case-format` *Boundary cases*): a count keyed by dialect names the dialects
the outcome names, and a dialect costs nothing exactly where its boundary never
opened. Each relates two members, which no JSON Schema can.
"""

from __future__ import annotations

from collections.abc import Iterator
from typing import Any

from .case import declared_database_calls

__all__ = ["boundary_call_problems"]

_NEVER_OPENED = frozenset({"boundary-failed", "connection-refused"})


def boundary_call_problems(case: dict[str, Any]) -> Iterator[str]:
    """Every respect in which *case*'s ``then.databaseCalls`` contradicts its
    ``then.outcome``, none for another shape."""
    if case.get("shape") != "boundary":
        return
    outcome = case["then"]["outcome"]
    calls = declared_database_calls(case)
    named = set(outcome) if isinstance(outcome, dict) else set()
    if isinstance(calls, dict) and set(calls) != named:
        yield (
            f"then.databaseCalls names the dialects {sorted(calls)}, but then.outcome names "
            f"{sorted(named)}; a count keyed by dialect names exactly those the outcome does"
        )
        return
    endings: dict[Any, str] = outcome if isinstance(outcome, dict) else {None: outcome}
    for dialect, ending in endings.items():
        count = calls[dialect] if isinstance(calls, dict) else calls
        if (count == 0) != (ending in _NEVER_OPENED):
            expected = "0" if ending in _NEVER_OPENED else "at least 1"
            where = "" if dialect is None else f" on {dialect}"
            yield (
                f"then.databaseCalls is {count}{where}, where then.outcome is {ending!r}, "
                f"which costs {expected}"
            )
