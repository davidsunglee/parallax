"""The conformance engine's transaction control: the abort a `rollback: true`
step's callback ends with, and the one scope that absorbs it.

Docker-free, over the engine's recording fake.
"""

from __future__ import annotations

from collections.abc import Callable

import pytest

from parallax.conformance._mechanism.transaction_control import (
    abandoning,
    absorbing_rollback,
    committed,
)
from parallax.core.internal.db_port import (
    BeginFailed,
    CommitFailed,
    RolledBack,
    TransactionOutcome,
)
from tests.unit.conformance._recording_ports import FakeWritePort


def test_a_body_that_does_not_roll_back_is_left_as_it_is() -> None:
    def body(conn: object) -> int:
        del conn
        return 1

    assert abandoning(body, rollback=False) is body


def test_an_abandoned_body_runs_then_aborts_into_absorbing_rollback() -> None:
    # The abort is raised inside the callback once the body returns, so only
    # what the body's own calls presented reaches the port, and the scope
    # absorbs exactly the abort a `rollback: true` step asked for.
    inner = FakeWritePort()
    ended_early = True
    with absorbing_rollback():
        committed(
            inner.transaction(
                abandoning(
                    lambda conn: conn.execute_write("delete from px.account", []), rollback=True
                )
            )
        )
        ended_early = False
    assert ended_early
    assert inner.writes == [("delete from px.account", [])]
    assert inner.rollbacks == 1


def test_absorbing_rollback_lets_every_other_failure_through() -> None:
    inner = FakeWritePort()
    with pytest.raises(ValueError, match="not the sentinel"), absorbing_rollback():
        committed(inner.transaction(lambda conn: _refuse("not the sentinel")))
    assert inner.rollbacks == 1


def _rolled_back_after_commit_failed(error: Exception) -> RolledBack:
    return RolledBack(CommitFailed(error))


@pytest.mark.parametrize(
    "ended", [BeginFailed, _rolled_back_after_commit_failed], ids=["begin-failed", "commit-failed"]
)
def test_committed_raises_the_failure_of_a_boundary_that_did_not_commit(
    ended: Callable[[Exception], TransactionOutcome[int]],
) -> None:
    failure = ValueError("the boundary failed")
    with pytest.raises(ValueError, match="the boundary failed") as raised:
        committed(ended(failure))
    assert raised.value is failure


def _refuse(message: str) -> int:
    raise ValueError(message)
