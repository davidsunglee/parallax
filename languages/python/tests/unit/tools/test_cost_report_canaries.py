from __future__ import annotations

from parallax.conformance.budget import BudgetContract
from parallax.conformance.cost_envelope import validate
from snapshot_delivery_overhead import ChildReading, canary


def test_snapshot_member_has_a_valid_minimal_envelope() -> None:
    contract = BudgetContract.load()
    snapshot = canary(
        contract,
        lambda _request: ChildReading(
            1.0,
            "ms",
            (1.0,) * contract.timing_measured,
        ),
    )
    validate(snapshot)
