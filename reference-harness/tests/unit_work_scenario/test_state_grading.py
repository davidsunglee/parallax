"""A state-graded Scenario, and every group's fate."""

from __future__ import annotations

from collections.abc import Callable
from typing import Any

import pytest

from reference_harness.case import Case
from reference_harness.case_assertions import CaseFailure
from reference_harness.database_binding import PhysicalTable
from reference_harness.unit_work_scenario import assert_unit_work_scenario
from scripted_provider import Affected, Executed, Opened, Queried, Rows, ScriptedProvider

from .conftest import assert_judged

type CaseLoader = Callable[[str], Case]

_NON_TEMPORAL = (
    "m-unit-work-049-non-temporal-writes-on-either-side-of-a-predicate-write"
    "-layout-twin-columns.yaml"
)
_REFUSALS = (
    "m-unit-work-047-a-refused-submission-leaves-earlier-work-pending-layout-twin-columns.yaml"
)
_LOCKING_REFUSAL = (
    "m-temporal-write-093-a-locking-target-write-refuses-a-stale-start-at-the-call"
    "-layout-twin-columns.yaml"
)
_TEMPORAL = (
    "m-temporal-write-046-operations-on-either-side-of-a-predicate-write-layout-twin-columns.yaml"
)
_ROLLBACK = (
    "m-temporal-write-048-a-read-between-writes-completes-the-earlier-layout-twin-columns.yaml"
)
_CONFLICT = (
    "m-temporal-write-076-a-close-at-or-before-its-stored-start-is-refused-layout-twin-columns.yaml"
)
_TERMINATED = (
    "m-unit-work-084-transaction-time-only-target-terminations-close-unread-in-one-statement"
    "-layout-twin-columns.yaml"
)

_T0 = "2023-12-01T00:00:00.000000Z"
_T1 = "2023-12-15T00:00:00.000000Z"
_INF = "infinity"


def _span(id_: int, start: str, end: str, inz: str, outz: str, amount: int, label: str) -> dict:
    return {
        "id": id_,
        "amount": amount,
        "label": label,
        "memo": {"note": f"n{id_}"},
        "from_z": start,
        "thru_z": end,
        "in_z": inz,
        "out_z": outz,
    }


_STARTING_SPANS = (
    _span(1, "2024-01-01T00:00:00.000000Z", _INF, _T0, _INF, 100, "a"),
    _span(2, "2024-01-01T00:00:00.000000Z", _INF, _T0, _INF, 100, "b"),
    _span(3, "2024-01-01T00:00:00.000000Z", "2024-06-01T00:00:00.000000Z", _T0, _INF, 100, "c"),
    _span(3, "2024-06-01T00:00:00.000000Z", _INF, _T1, _INF, 200, "c"),
    _span(4, "2024-01-01T00:00:00.000000Z", _INF, _T0, _T1, 90, "d"),
    _span(4, "2024-01-01T00:00:00.000000Z", _INF, _T1, _INF, 100, "d"),
)
_STARTING_TAGS = ({"id": 1, "quantity": 5, "label": "t"}, {"id": 2, "quantity": 9, "label": "u"})
_STARTING_ACCOUNTS = ({"id": 1, "balance": 10, "version": 1, "memo": {"note": "m1"}},)
_STARTING_LOGS = (
    {"id": 1, "amount": 100, "in_z": _T0, "out_z": _INF, "memo": {"note": "n5"}},
    {"id": 2, "amount": 100, "in_z": _T0, "out_z": _INF, "memo": {"note": "n6"}},
)
_STARTING = {
    PhysicalTable(("px",), "sequence_span"): _STARTING_SPANS,
    PhysicalTable(("px",), "kept_log"): _STARTING_LOGS,
    PhysicalTable(("px",), "sequence_tag"): _STARTING_TAGS,
    PhysicalTable(("px",), "sequence_account"): _STARTING_ACCOUNTS,
}


def _starting(case: Case) -> list[Rows]:
    """One scripted read-back per table the case states, in its order."""
    return [Rows(_STARTING[table]) for table in case.expected_table_state]


def _grade(case: Case) -> ScriptedProvider:
    with ScriptedProvider(script=_starting(case)) as db:
        assert_unit_work_scenario(case, db)
    return db


def _rows(case: Case, table: str) -> list[dict[str, Any]]:
    return case.then["tableState"]["px"][table]


def _find(rows: list[dict[str, Any]], **cells: Any) -> dict[str, Any]:
    (row,) = (row for row in rows if all(row.get(k) == v for k, v in cells.items()))
    return row


# --- what a state-graded run asks the database for ---------------------------


@pytest.mark.parametrize(
    "name", [_NON_TEMPORAL, _REFUSALS, _LOCKING_REFUSAL, _TEMPORAL, _ROLLBACK, _CONFLICT]
)
def test_a_state_graded_case_reads_back_its_starting_rows_and_executes_nothing(
    corpus_case: CaseLoader, name: str
) -> None:
    case = corpus_case(name)
    db = _grade(case)
    assert not [call for call in db.chronology if isinstance(call, (Opened, Executed))]
    assert [call.sql.rsplit(" ", 2)[-2] for call in db.chronology if isinstance(call, Queried)] == [
        ".".join((*table.qualifier, table.name)) for table in case.expected_table_state
    ]


# --- the frame rule ----------------------------------------------------------


def test_a_key_no_submission_names_keeps_its_starting_rows(damaged_case: CaseLoader) -> None:
    case = damaged_case(_TEMPORAL)
    _find(_rows(case, "sequence_span"), id=4, out_z=_INF)["amount"] = 101
    with pytest.raises(CaseFailure, match="changes key 4, but no committed submission names it"):
        _grade(case)


def test_a_key_only_a_rolled_back_group_names_keeps_its_starting_rows(
    damaged_case: CaseLoader,
) -> None:
    case = damaged_case(_ROLLBACK)
    _find(_rows(case, "sequence_span"), id=4, out_z=_INF)["label"] = "z"
    with pytest.raises(CaseFailure, match="only rolled-back or refused submissions name it"):
        _grade(case)


def test_a_table_a_predicate_submission_writes_states_any_row_of_it(
    damaged_case: CaseLoader,
) -> None:
    # The predicate write selects rows only its predicate decides, so every row of
    # its table is the case's to state.
    case = damaged_case(_NON_TEMPORAL)
    _find(_rows(case, "sequence_tag"), id=2)["label"] = "seen-by-the-predicate"
    _grade(case)


def test_an_empty_predicate_submission_writes_no_table_to_state(
    damaged_case: CaseLoader,
) -> None:
    case = damaged_case(_REFUSALS)
    case.when["scenario"][2]["write"].insert(
        2,
        {
            "mutation": "amend",
            "target": {
                "entity": "parallax.compatibility.SequenceTag",
                "predicate": {
                    "lessThan": {"path": "parallax.compatibility.SequenceTag.quantity", "value": 2}
                },
            },
            "assignments": [],
        },
    )
    _grade(case)


def test_an_empty_predicate_submission_writes_no_row_of_its_table(
    damaged_case: CaseLoader,
) -> None:
    case = damaged_case(_NON_TEMPORAL)
    for step in case.when["scenario"]:
        for entry in step.get("write", []):
            if "target" in entry:
                entry["assignments"] = []
    _find(_rows(case, "sequence_tag"), id=2)["label"] = "seen-by-nothing"
    with pytest.raises(CaseFailure, match="no committed submission names it"):
        _grade(case)


# --- milestones and overlap --------------------------------------------------


def test_a_row_no_committed_group_opened_is_refused(damaged_case: CaseLoader) -> None:
    case = damaged_case(_TEMPORAL)
    row = _find(_rows(case, "sequence_span"), id=2, from_z="2024-02-01T00:00:00.000000Z")
    row["in_z"] = "2024-10-15T00:00:00.000000Z"
    with pytest.raises(CaseFailure, match="neither a starting row"):
        _grade(case)


@pytest.mark.parametrize("instant", [_T0, "2023-11-30T00:00:00.000000Z"])
def test_a_committed_close_must_follow_its_starting_milestone(
    damaged_case: CaseLoader, instant: str
) -> None:
    case = damaged_case(_REFUSALS)
    entries = case.scenario[2]["write"]
    original = entries[0]["at"]
    for entry in entries:
        entry["at"] = instant
    for row in _rows(case, "sequence_span"):
        for edge in ("in_z", "out_z"):
            if row[edge] == original:
                row[edge] = instant
    with pytest.raises(CaseFailure, match="neither a starting row"):
        _grade(case)


def test_a_starting_milestone_is_closed_and_never_removed(damaged_case: CaseLoader) -> None:
    case = damaged_case(_TEMPORAL)
    rows = _rows(case, "sequence_span")
    rows.remove(_find(rows, id=2, in_z=_T0))
    with pytest.raises(CaseFailure, match="drops the starting row"):
        _grade(case)


def test_current_rows_of_one_key_never_overlap(damaged_case: CaseLoader) -> None:
    case = damaged_case(_TEMPORAL)
    row = _find(
        _rows(case, "sequence_span"), id=2, from_z="2024-01-01T00:00:00.000000Z", out_z=_INF
    )
    row["thru_z"] = "2024-03-01T00:00:00.000000Z"
    with pytest.raises(CaseFailure, match="Valid-Time intervals overlap"):
        _grade(case)


# --- refusals ----------------------------------------------------------------


def test_an_already_claimed_refusal_needs_an_earlier_pending_write(
    damaged_case: CaseLoader,
) -> None:
    case = damaged_case(_REFUSALS)
    entries = case.when["scenario"][2]["write"]
    entries[0]["expectError"] = entries[2].pop("expectError")
    with pytest.raises(CaseFailure, match="no earlier write of its object is pending"):
        _grade(case)


def test_empty_amendments_leave_no_claim_for_a_later_refusal(damaged_case: CaseLoader) -> None:
    case = damaged_case(_REFUSALS)
    for entry in case.scenario[3]["write"][:2]:
        entry["row"] = {"id": 2}
    with pytest.raises(CaseFailure, match="no earlier write of its object is pending"):
        assert_judged(case)


def test_empty_amendments_cannot_explain_changes_to_their_key(damaged_case: CaseLoader) -> None:
    case = damaged_case(_REFUSALS)
    entries = case.scenario[3]["write"]
    entries.pop()
    for entry in entries:
        entry["row"] = {"id": 2}
    with pytest.raises(CaseFailure, match="changes key 2"):
        _grade(case)


def test_a_group_can_abandon_work_still_pending_at_a_refusal(damaged_case: CaseLoader) -> None:
    case = damaged_case(_REFUSALS)
    case.then["units"]["third"]["outcome"] = "rolledBack"
    rows = _rows(case, "sequence_span")
    rows[:] = [row for row in rows if row["id"] != 2] + [dict(_STARTING_SPANS[1])]
    _grade(case)


def test_a_find_between_two_writes_leaves_nothing_pending(damaged_case: CaseLoader) -> None:
    case = damaged_case(_REFUSALS)
    steps = case.when["scenario"]
    refused = steps[2]["write"].pop(2)
    steps.insert(3, {"uow": "unequal", "objectQuery": steps[1]["objectQuery"]})
    steps.insert(4, {"uow": "unequal", "write": [refused]})
    for step in steps[5:]:
        for entry in step.get("write", []):
            if isinstance(entry.get("on"), int):
                entry["on"] += 2
    with pytest.raises(CaseFailure, match="no earlier write of its object is pending"):
        _grade(case)


def test_a_predicate_submission_between_two_writes_leaves_nothing_pending(
    damaged_case: CaseLoader,
) -> None:
    case = damaged_case(_NON_TEMPORAL)
    case.when["scenario"][1]["write"][2]["expectError"] = "write-evidence-already-claimed"
    with pytest.raises(CaseFailure, match="no earlier write of its object is pending"):
        _grade(case)


def test_a_predicate_submission_flushes_the_writes_buffered_before_it(
    damaged_case: CaseLoader,
) -> None:
    case = damaged_case(_NON_TEMPORAL)
    case.when["scenario"][1]["write"][2]["expectError"] = "write-evidence-consumed"
    _grade(case)


def test_an_empty_predicate_submission_leaves_the_writes_before_it_pending(
    damaged_case: CaseLoader,
) -> None:
    case = damaged_case(_NON_TEMPORAL)
    entries = case.when["scenario"][1]["write"]
    entries[1]["assignments"] = []
    entries[2]["expectError"] = "write-evidence-already-claimed"
    _grade(case)


def test_an_inserted_object_refusal_is_a_target_write_of_an_insert(
    damaged_case: CaseLoader,
) -> None:
    case = damaged_case(_REFUSALS)
    case.when["scenario"][2]["write"][2]["expectError"] = "write-evidence-inserted"
    with pytest.raises(CaseFailure, match="refused as a write of an inserted object"):
        _grade(case)


def test_a_consumed_evidence_refusal_follows_a_flushed_write_of_its_object(
    damaged_case: CaseLoader,
) -> None:
    # The refused write's own group wrote its object, but nothing has flushed
    # that write yet.
    case = damaged_case(_REFUSALS)
    case.when["scenario"][2]["write"][2]["expectError"] = "write-evidence-consumed"
    with pytest.raises(CaseFailure, match="refused as consumed evidence"):
        _grade(case)


# --- flush failures ----------------------------------------------------------


def test_a_source_write_cannot_be_refused_as_a_failed_precondition(
    damaged_case: CaseLoader,
) -> None:
    case = damaged_case(_REFUSALS)
    case.scenario[2]["write"][2]["expectError"] = "write-precondition-failed"
    with pytest.raises(CaseFailure, match="Locking target"):
        _grade(case)


def test_an_optimistic_target_cannot_fail_its_precondition_at_the_call(
    damaged_case: CaseLoader,
) -> None:
    case = damaged_case(_REFUSALS)
    case.scenario[3]["write"][2]["expectError"] = "write-precondition-failed"
    with pytest.raises(CaseFailure, match="Locking target"):
        _grade(case)


def test_an_empty_locking_target_has_no_precondition_to_refuse(damaged_case: CaseLoader) -> None:
    case = damaged_case(_LOCKING_REFUSAL)
    case.scenario[0]["write"][1]["row"] = {"id": 4}
    with pytest.raises(CaseFailure, match="Locking target"):
        _grade(case)


@pytest.mark.parametrize(
    ("group", "entity", "preference", "shortfall"),
    [
        ("same-state", "SequenceTag", "optimistic", "missingTarget"),
        ("versioned", "SequenceAccount", "locking", "staleWrite"),
        ("versioned", "SequenceAccount", "optimistic", "optimisticConflict"),
    ],
)
def test_a_keyed_shortfall_follows_the_objects_effective_strategy(
    damaged_case: CaseLoader, group: str, entity: str, preference: str, shortfall: str
) -> None:
    case = damaged_case(_NON_TEMPORAL)
    case.when["uow"]["concurrency"] = preference
    if group == "versioned":
        _rows(case, "sequence_account")[:] = [dict(_STARTING_ACCOUNTS[0])]
    failure = {"at": "commit", "entity": entity, "key": {"id": 1}, "shortfall": shortfall}
    case.then["units"][group] = {"outcome": "rolledBack", "flushFailure": failure}
    _grade(case)
    failure["shortfall"] = (
        "staleWrite" if shortfall == "optimisticConflict" else "optimisticConflict"
    )
    with pytest.raises(CaseFailure, match="no submission pending at that flush writes it"):
        _grade(case)


def test_a_pending_locking_write_protects_the_same_target_window(damaged_case: CaseLoader) -> None:
    case = damaged_case(_LOCKING_REFUSAL)
    held, refused = case.scenario[0]["write"]
    refused["row"]["id"] = held["row"]["id"]
    with pytest.raises(CaseFailure, match="pending"):
        _grade(case)


def test_a_disjoint_locking_target_can_fail_its_own_acquisition(damaged_case: CaseLoader) -> None:
    case = damaged_case(_LOCKING_REFUSAL)
    held, refused = case.scenario[0]["write"]
    held["row"]["id"] = refused["row"]["id"] = 3
    held.update(mutation="amendUntil", until="2024-06-01T00:00:00.000000Z")
    refused["validFrom"] = held["until"]
    _grade(case)


@pytest.mark.parametrize("target_first", [True, False])
def test_a_composed_version_gate_keeps_the_callers_precondition(
    damaged_case: CaseLoader, target_first: bool
) -> None:
    case = damaged_case(_NON_TEMPORAL)
    writes = case.scenario[3]["write"]
    observed, _, target = writes
    del target["on"]
    target["ifVersion"] = 1
    writes[:] = [target, observed] if target_first else [observed, target]
    _rows(case, "sequence_account")[:] = [dict(_STARTING_ACCOUNTS[0])]
    failure = {
        "at": "commit",
        "entity": "SequenceAccount",
        "key": {"id": 1},
        "shortfall": "failedPrecondition",
    }
    case.then["units"]["versioned"] = {"outcome": "rolledBack", "flushFailure": failure}
    _grade(case)
    failure["shortfall"] = "optimisticConflict"
    with pytest.raises(CaseFailure, match="no submission pending"):
        _grade(case)


def test_a_later_rectangle_with_its_own_target_start_is_caller_gated(
    damaged_case: CaseLoader,
) -> None:
    case = damaged_case(_ROLLBACK)
    writes = case.scenario[9]["write"]
    first = writes[0]
    first["row"]["id"] = 3
    first.update(ifTxStart=_T0, validFrom="2024-05-01T00:00:00.000000Z")
    writes.append(
        dict(first, ifTxStart=_T1, validFrom=first["until"], until="2024-08-01T00:00:00.000000Z")
    )
    failure = case.then["units"]["stale"]["flushFailure"]
    failure.update(key={"id": 3}, shortfall="optimisticConflict")
    with pytest.raises(CaseFailure, match="no submission pending"):
        _grade(case)


def _conflict_after_flush(damaged_case: CaseLoader, earlier_until: str) -> Case:
    case = damaged_case(_ROLLBACK)
    earlier = case.scenario[7]["write"][0]
    earlier["row"]["id"] = 3
    earlier["ifTxStart"] = _T0
    earlier["until"] = earlier_until
    read = case.scenario[8]
    read["objectQuery"]["predicate"]["eq"]["value"] = 3
    read["expectRows"][0].update(id=3, label="c", memo={"note": "n3"}, thru_z=earlier_until)
    later = case.scenario[9]["write"][0]
    later["row"]["id"] = 3
    later.update(validFrom=earlier["validFrom"], ifTxStart=earlier["at"])
    failure = case.then["units"]["stale"]["flushFailure"]
    failure.update(key={"id": 3}, shortfall="optimisticConflict")
    return case


@pytest.mark.parametrize(
    "earlier_until", ["2024-03-01T00:00:00.000000Z", "2024-06-01T00:00:00.000000Z"]
)
def test_an_earlier_flush_of_the_failed_group_can_supply_the_starting_rectangle(
    damaged_case: CaseLoader,
    earlier_until: str,
) -> None:
    case = _conflict_after_flush(damaged_case, earlier_until)
    earlier = case.scenario[7]["write"][0]
    later = case.scenario[9]["write"][0]
    _grade(case)
    later["ifTxStart"] = _T0
    with pytest.raises(CaseFailure, match="no submission pending"):
        _grade(case)
    later["ifTxStart"] = earlier["at"]
    later["until"] = "2024-06-01T00:00:00.000000Z"
    with pytest.raises(CaseFailure, match="no submission pending"):
        _grade(case)


@pytest.mark.parametrize(
    "earlier_until",
    ["2024-06-15T00:00:00.000000Z", "2024-07-01T00:00:00.000000Z", "2024-08-01T00:00:00.000000Z"],
)
def test_an_earlier_flush_replacing_the_later_predecessor_leaves_no_conflict(
    damaged_case: CaseLoader,
    earlier_until: str,
) -> None:
    case = _conflict_after_flush(damaged_case, earlier_until)
    with pytest.raises(CaseFailure, match="no submission pending"):
        _grade(case)


def test_a_write_through_the_attempts_own_read_can_only_conflict_beyond_its_coverage(
    damaged_case: CaseLoader,
) -> None:
    case = _conflict_after_flush(damaged_case, "2024-06-01T00:00:00.000000Z")
    later = case.scenario[9]["write"][0]
    del later["ifTxStart"]
    later["on"] = 8
    _grade(case)
    later["until"] = case.scenario[7]["write"][0]["until"]
    with pytest.raises(CaseFailure, match="no submission pending"):
        _grade(case)


def test_a_peer_filling_a_gap_after_the_earlier_flush_can_still_supply_a_gate(
    damaged_case: CaseLoader,
) -> None:
    case = _conflict_after_flush(damaged_case, "2024-07-01T00:00:00.000000Z")
    june = "2024-06-01T00:00:00.000000Z"
    case.scenario[8]["expectRows"][0]["thru_z"] = june
    peer = {
        "mutation": "insert",
        "entity": "parallax.compatibility.SequenceSpan",
        "row": {"id": 3, "amount": 200, "label": "c", "memo": {"note": "n3"}},
        "validFrom": june,
        "at": "2024-11-02T12:00:00.000000Z",
    }
    case.scenario.insert(9, {"uow": "peer", "write": [peer]})
    case.then["units"]["peer"] = {"outcome": "committed"}
    _find(_rows(case, "sequence_span"), id=3, in_z=_T1)["in_z"] = peer["at"]
    script = [
        Rows(tuple(row for row in result.rows if not (row["id"] == 3 and row.get("in_z") == _T1)))
        for result in _starting(case)
    ]
    with ScriptedProvider(script=script) as db:
        assert_unit_work_scenario(case, db)


def test_an_optimistic_target_can_conflict_only_on_a_later_rectangle_in_its_window(
    damaged_case: CaseLoader,
) -> None:
    case = damaged_case(_ROLLBACK)
    entry = case.scenario[9]["write"][0]
    entry["row"]["id"] = 3
    entry["ifTxStart"] = _T0
    entry["validFrom"] = "2024-05-01T00:00:00.000000Z"
    failure = case.then["units"]["stale"]["flushFailure"]
    failure.update(key={"id": 3}, shortfall="optimisticConflict")
    _grade(case)
    entry["until"] = "2024-06-01T00:00:00.000000Z"
    with pytest.raises(CaseFailure, match="no submission pending at that flush writes it"):
        _grade(case)


def test_a_flush_failure_names_an_object_its_group_writes(damaged_case: CaseLoader) -> None:
    case = damaged_case(_ROLLBACK)
    case.then["units"]["stale"]["flushFailure"]["key"] = {"id": 3}
    with pytest.raises(CaseFailure, match="no submission pending at that flush writes it"):
        _grade(case)


def test_a_flush_failure_names_an_object_its_flush_writes(damaged_case: CaseLoader) -> None:
    # Span 3 is written before the group's read flushes it, so the commit that
    # fails never writes it.
    case = damaged_case(_ROLLBACK)
    case.when["scenario"][7]["write"][0]["row"]["id"] = 3
    case.when["scenario"][7]["write"][0]["ifTxStart"] = _T0
    case.then["units"]["stale"]["flushFailure"]["key"] = {"id": 3}
    with pytest.raises(CaseFailure, match="no submission pending at that flush writes it"):
        _grade(case)


@pytest.mark.parametrize("shortfall", ["optimisticConflict", "missingTarget", "staleWrite"])
def test_a_flush_failure_names_a_shortfall_its_group_can_reach(
    damaged_case: CaseLoader, shortfall: str
) -> None:
    # Only target writes of span 4 stand in the group, and their gate's
    # shortfall is a failed precondition, never an observed write's conflict.
    case = damaged_case(_ROLLBACK)
    case.then["units"]["stale"]["flushFailure"]["shortfall"] = shortfall
    with pytest.raises(CaseFailure, match="no submission pending at that flush writes it"):
        _grade(case)


def test_a_temporal_conflict_needs_a_current_row_its_instant_does_not_follow(
    damaged_case: CaseLoader,
) -> None:
    case = damaged_case(_CONFLICT)
    case.when["scenario"][2]["write"][0]["at"] = "2023-12-02T00:00:00.000000Z"
    with pytest.raises(CaseFailure, match="no current row of it that flush would close"):
        _grade(case)


def test_a_temporal_conflict_names_an_object_its_flush_would_close(
    damaged_case: CaseLoader,
) -> None:
    case = damaged_case(_CONFLICT)
    case.then["units"]["behind"]["flushFailure"]["key"] = {"id": 4}
    with pytest.raises(CaseFailure, match="no submission pending at that flush writes it"):
        _grade(case)


def test_an_insertion_raises_no_temporal_conflict(damaged_case: CaseLoader) -> None:
    case = damaged_case(_CONFLICT)
    case.when["scenario"][3]["write"][0] = {
        "mutation": "insertUntil",
        "entity": "parallax.compatibility.SequenceSpan",
        "row": {"id": 3, "amount": 250, "label": "c", "memo": {"note": "n3"}},
        "validFrom": "2023-01-01T00:00:00.000000Z",
        "until": "2023-06-01T00:00:00.000000Z",
        "at": "2023-12-10T00:00:00.000000Z",
    }
    with pytest.raises(CaseFailure, match="no submission pending at that flush writes it"):
        _grade(case)


def test_a_temporal_conflict_needs_a_later_row_in_the_window_its_write_closes(
    damaged_case: CaseLoader,
) -> None:
    # Only span 3's earlier rectangle, which the instant follows, meets the window.
    case = damaged_case(_CONFLICT)
    write = case.when["scenario"][3]["write"][0]
    write["validFrom"] = "2024-02-01T00:00:00.000000Z"
    write["until"] = "2024-04-01T00:00:00.000000Z"
    with pytest.raises(CaseFailure, match="no current row of it that flush would close"):
        _grade(case)


_ENDED = "2023-12-20T00:00:00.000000Z"


def test_a_temporal_conflict_needs_a_row_no_earlier_commit_closed(
    damaged_case: CaseLoader,
) -> None:
    # A peer committing first terminates span 2 entirely, so the refused
    # termination finds no current row to close.
    case = damaged_case(_CONFLICT)
    case.when["scenario"].insert(
        2,
        {
            "uow": "ender",
            "write": [
                {
                    "mutation": "terminate",
                    "entity": "parallax.compatibility.SequenceSpan",
                    "row": {"id": 2},
                    "ifTxStart": _T0,
                    "validFrom": "2024-01-01T00:00:00.000000Z",
                    "at": _ENDED,
                }
            ],
        },
    )
    case.then["units"]["ender"] = {"outcome": "committed"}
    _find(_rows(case, "sequence_span"), id=2)["out_z"] = _ENDED
    with pytest.raises(CaseFailure, match="no current row of it that flush would close"):
        _grade(case)


def test_a_temporal_conflict_may_close_a_row_a_later_starting_group_committed_first(
    damaged_case: CaseLoader,
) -> None:
    # The refused group opens with a read; a peer starting after it amends
    # span 2 and commits before the refused group's commit flushes its
    # termination, whose instant precedes the peer's.
    case = damaged_case(_CONFLICT)
    scenario = case.when["scenario"]
    read = {**scenario[0], "uow": "behind"}
    amend = {
        "uow": "ahead",
        "write": [
            {
                "mutation": "amend",
                "entity": "parallax.compatibility.SequenceSpan",
                "row": {"id": 2, "amount": 120},
                "ifTxStart": _T0,
                "validFrom": "2024-01-01T00:00:00.000000Z",
                "at": _ENDED,
            }
        ],
    }
    scenario[2:2] = [read, amend]
    termination = scenario[4]["write"][0]
    termination["ifTxStart"] = _ENDED
    termination["at"] = "2023-12-10T00:00:00.000000Z"
    case.then["units"]["ahead"] = {"outcome": "committed"}
    rows = _rows(case, "sequence_span")
    _find(rows, id=2)["out_z"] = _ENDED
    rows.append(_span(2, "2024-01-01T00:00:00.000000Z", _INF, _ENDED, _INF, 120, "b"))
    _grade(case)


def _overtake_observed_span_1(case: Case, peer: dict[str, Any]) -> list[dict[str, Any]]:
    """Commit *peer*'s write of span 1 between the `equal` group's find and its
    observed write, dropping the control that writes span 1 too."""
    scenario = case.when["scenario"]
    del scenario[4]
    del case.then["units"]["control"]
    case.when["uow"]["retry"] = {"maxRetries": 0}
    scenario.insert(1, {"uow": "ahead", "write": [peer]})
    case.then["units"]["ahead"] = {"outcome": "committed"}
    rows = [row for row in _rows(case, "sequence_span") if row["id"] != 1]
    rows.insert(0, _span(1, "2024-01-01T00:00:00.000000Z", _INF, _T0, _ENDED, 100, "a"))
    case.then["tableState"]["px"]["sequence_span"] = rows
    return rows


@pytest.mark.parametrize("named", [True, False], ids=["named-find", "latest-reading"])
def test_an_observed_write_is_judged_on_the_predecessor_its_find_recorded(
    damaged_case: CaseLoader, named: bool
) -> None:
    # A peer amends span 1 after the find; the observed write still holds the
    # start the find recorded, which its instant follows.
    case = damaged_case(_CONFLICT)
    rows = _overtake_observed_span_1(
        case,
        {
            "mutation": "amend",
            "entity": "parallax.compatibility.SequenceSpan",
            "row": {"id": 1, "amount": 120},
            "ifTxStart": _T0,
            "validFrom": "2024-01-01T00:00:00.000000Z",
            "at": _ENDED,
        },
    )
    rows.insert(1, _span(1, "2024-01-01T00:00:00.000000Z", _INF, _ENDED, _INF, 120, "a"))
    write = case.when["scenario"][2]["write"][0]
    write["at"] = "2023-12-10T00:00:00.000000Z"
    if not named:
        del write["on"]
    with pytest.raises(CaseFailure, match="no current row of it that flush would close"):
        _grade(case)


def test_an_observed_write_conflicts_on_a_predecessor_a_peer_closed_since_its_find(
    damaged_case: CaseLoader,
) -> None:
    # A peer wholly terminates span 1 after the find; the observed write's
    # instant still does not follow the start the find recorded.
    case = damaged_case(_CONFLICT)
    _overtake_observed_span_1(
        case,
        {
            "mutation": "terminate",
            "entity": "parallax.compatibility.SequenceSpan",
            "row": {"id": 1},
            "ifTxStart": _T0,
            "validFrom": "2024-01-01T00:00:00.000000Z",
            "at": _ENDED,
        },
    )
    _grade(case)


def test_an_observed_write_conflicts_on_a_row_its_deferred_range_reaches(
    damaged_case: CaseLoader,
) -> None:
    # The find records span 3's earlier rectangle, which the instant follows;
    # the window runs past it into the later one, read inside the flush.
    case = damaged_case(_CONFLICT)
    scenario = case.when["scenario"]
    find = {
        **scenario[0],
        "uow": "later",
        "objectQuery": {
            **scenario[0]["objectQuery"],
            "predicate": {"eq": {"path": "parallax.compatibility.SequenceSpan.id", "value": 3}},
            "temporal": {
                "transaction-time": {"asOf": "latest"},
                "valid-time": {"asOf": "2024-02-01T00:00:00.000000Z"},
            },
        },
        "expectRows": [_find(_rows(case, "sequence_span"), id=3, in_z=_T0)],
    }
    scenario[3]["write"][0] = {
        "mutation": "amendUntil",
        "on": 3,
        "entity": "parallax.compatibility.SequenceSpan",
        "row": {"id": 3, "amount": 250},
        "validFrom": "2024-02-01T00:00:00.000000Z",
        "until": "2024-08-01T00:00:00.000000Z",
        "at": "2023-12-10T00:00:00.000000Z",
    }
    scenario.insert(3, find)
    _grade(case)


@pytest.mark.parametrize(
    ("observed_at", "recorded_start", "window", "instant"),
    [
        (
            "2024-02-01T00:00:00.000000Z",
            _T0,
            ("2024-02-01T00:00:00.000000Z", "2024-04-01T00:00:00.000000Z"),
            "2023-12-10T00:00:00.000000Z",
        ),
        (
            "2024-07-01T00:00:00.000000Z",
            _T1,
            ("2024-07-01T00:00:00.000000Z", "2024-09-01T00:00:00.000000Z"),
            "2023-12-16T00:00:00.000000Z",
        ),
    ],
    ids=["earlier-rectangle", "later-rectangle"],
)
def test_an_observed_write_within_its_recorded_row_reads_no_current_row(
    damaged_case: CaseLoader,
    observed_at: str,
    recorded_start: str,
    window: tuple[str, str],
    instant: str,
) -> None:
    # After the find, a peer merges span 3's rectangles into one row spanning
    # the recorded row's boundary; the window lies wholly inside the recorded
    # row, whose start the instant follows.
    case = damaged_case(_CONFLICT)
    scenario = case.when["scenario"]
    rows = _rows(case, "sequence_span")
    find = {
        **scenario[0],
        "uow": "later",
        "objectQuery": {
            **scenario[0]["objectQuery"],
            "predicate": {"eq": {"path": "parallax.compatibility.SequenceSpan.id", "value": 3}},
            "temporal": {
                "transaction-time": {"asOf": "latest"},
                "valid-time": {"asOf": observed_at},
            },
        },
        "expectRows": [_find(rows, id=3, in_z=recorded_start)],
    }
    merge = {
        "uow": "ahead",
        "write": [
            {
                "mutation": "amend",
                "entity": "parallax.compatibility.SequenceSpan",
                "row": {"id": 3, "amount": 300},
                "ifTxStart": _T0,
                "validFrom": "2024-01-01T00:00:00.000000Z",
                "at": _ENDED,
            }
        ],
    }
    scenario[3]["write"][0] = {
        "mutation": "amendUntil",
        "on": 3,
        "entity": "parallax.compatibility.SequenceSpan",
        "row": {"id": 3, "amount": 250},
        "validFrom": window[0],
        "until": window[1],
        "at": instant,
    }
    scenario[3:3] = [find, merge]
    case.then["units"]["ahead"] = {"outcome": "committed"}
    for row in rows:
        if row["id"] == 3:
            row["out_z"] = _ENDED
    rows.append(_span(3, "2024-01-01T00:00:00.000000Z", _INF, _ENDED, _INF, 300, "c"))
    with pytest.raises(CaseFailure, match="no current row of it that flush would close"):
        _grade(case)


def _stated_conflict(case: Case, *, stated: str, at: str, amended: bool = False) -> Case:
    """Case 084 state-graded: its group terminates log 1 alone at *at* on the
    start *stated*, after amending it on that start where *amended*, rolled
    back by a Temporal Conflict, leaving every log as it started."""
    case.raw["grading"] = "state"
    (step,) = case.when["scenario"]
    termination = {**step["write"][0], "ifTxStart": stated, "at": at}
    amendment = {**termination, "mutation": "amend", "row": {"id": 1, "amount": 7}}
    step["write"] = [amendment, termination] if amended else [termination]
    for golden in ("databaseCalls", "statements", "note"):
        del step[golden]
    del case.then["databaseCalls"]
    case.then["units"] = {
        "terminate": {
            "outcome": "rolledBack",
            "flushFailure": {
                "at": "commit",
                "entity": "parallax.compatibility.KeptLog",
                "key": {"id": 1},
                "error": "temporalConflict",
            },
        }
    }
    case.then["tableState"]["px"]["kept_log"] = [dict(row) for row in _STARTING_LOGS]
    return case


@pytest.mark.parametrize(
    "amended", [False, True], ids=["termination", "amendment-then-termination"]
)
def test_a_read_free_termination_conflicts_on_the_start_its_caller_states(
    damaged_case: CaseLoader, amended: bool
) -> None:
    # The stored row starts in December; the caller states June, which the
    # instant does not follow, and nothing is read to contradict it. A
    # termination supersedes the amendment before it, so the pair reads nothing.
    june = "2024-06-01T00:00:00.000000Z"
    _grade(_stated_conflict(damaged_case(_TERMINATED), stated=june, at=june, amended=amended))


def test_a_read_free_termination_following_its_stated_start_raises_no_conflict(
    damaged_case: CaseLoader,
) -> None:
    # The stored row starts in December, after the instant, but the close is
    # gated on the October start its caller states, which the instant follows:
    # it executes and falls short as a failed precondition instead.
    case = _stated_conflict(
        damaged_case(_TERMINATED),
        stated="2023-10-01T00:00:00.000000Z",
        at="2023-11-01T00:00:00.000000Z",
    )
    with pytest.raises(CaseFailure, match="no current row of it that flush would close"):
        _grade(case)


# --- the rules the document settles before any database ---------------------


def test_every_group_of_a_state_graded_case_states_its_fate(damaged_case: CaseLoader) -> None:
    case = damaged_case(_TEMPORAL)
    del case.then["units"]["observed"]
    with pytest.raises(CaseFailure, match="states no fate for group"):
        assert_judged(case)


def test_a_fate_names_a_group(damaged_case: CaseLoader) -> None:
    case = damaged_case(_TEMPORAL)
    case.then["units"]["elsewhere"] = {"outcome": "committed"}
    with pytest.raises(CaseFailure, match="label no `uow` group"):
        assert_judged(case)


def test_a_flush_failure_is_reported_where_its_group_last_flushes(
    damaged_case: CaseLoader,
) -> None:
    case = damaged_case(_ROLLBACK)
    case.then["units"]["stale"]["flushFailure"]["at"] = 8
    with pytest.raises(CaseFailure, match="last flush runs at 'commit'"):
        assert_judged(case)


def test_a_flush_failure_is_reported_where_a_predicate_submission_last_flushes(
    damaged_case: CaseLoader,
) -> None:
    case = damaged_case(_NON_TEMPORAL)
    del case.when["scenario"][3]["write"][2]
    case.then["units"]["versioned"] = {
        "outcome": "rolledBack",
        "flushFailure": {
            "at": 3,
            "entity": "SequenceAccount",
            "key": {"id": 1},
            "shortfall": "optimisticConflict",
        },
    }
    assert_judged(case)


def test_a_predicate_submission_flush_followed_by_pending_writes_is_not_the_last(
    damaged_case: CaseLoader,
) -> None:
    case = damaged_case(_NON_TEMPORAL)
    case.then["units"]["versioned"] = {
        "outcome": "rolledBack",
        "flushFailure": {
            "at": 3,
            "entity": "SequenceAccount",
            "key": {"id": 1},
            "shortfall": "optimisticConflict",
        },
    }
    with pytest.raises(CaseFailure, match="last flush runs at 'commit'"):
        assert_judged(case)


def test_an_empty_predicate_submission_opens_no_flush_to_fail(
    damaged_case: CaseLoader,
) -> None:
    case = damaged_case(_NON_TEMPORAL)
    entries = case.when["scenario"][3]["write"]
    entries[1]["assignments"] = []
    del entries[2]
    case.then["units"]["versioned"] = {
        "outcome": "rolledBack",
        "flushFailure": {
            "at": 3,
            "entity": "SequenceAccount",
            "key": {"id": 1},
            "shortfall": "optimisticConflict",
        },
    }
    with pytest.raises(CaseFailure, match="last flush runs at 'commit'"):
        assert_judged(case)


def test_a_flush_failure_names_what_the_last_of_one_steps_flushes_writes(
    damaged_case: CaseLoader,
) -> None:
    # The account write executes in the first predicate's flush; the step's last
    # flush runs only the second predicate, which can fall short of nothing.
    case = damaged_case(_NON_TEMPORAL)
    entries = case.when["scenario"][3]["write"]
    entries[2] = dict(entries[1])
    case.then["units"]["versioned"] = {
        "outcome": "rolledBack",
        "flushFailure": {
            "at": 3,
            "entity": "SequenceAccount",
            "key": {"id": 1},
            "shortfall": "optimisticConflict",
        },
    }
    case.then["tableState"]["px"]["sequence_account"] = [dict(_STARTING_ACCOUNTS[0])]
    with pytest.raises(CaseFailure, match="no submission pending at that flush writes it"):
        _grade(case)


def test_a_flush_failure_needs_a_flush(damaged_case: CaseLoader) -> None:
    case = damaged_case(_REFUSALS)
    case.when["scenario"].append({"uow": "unequal", "objectQuery": case.scenario[0]["objectQuery"]})
    case.when["scenario"].append({"uow": "unequal", "objectQuery": case.scenario[0]["objectQuery"]})
    case.then["units"]["unequal"] = {
        "outcome": "rolledBack",
        "flushFailure": {
            "at": 8,
            "entity": "SequenceSpan",
            "key": {"id": 1},
            "shortfall": "failedPrecondition",
        },
    }
    with pytest.raises(CaseFailure, match="last flush runs nothing"):
        assert_judged(case)


def test_a_group_holds_one_transaction_instant(damaged_case: CaseLoader) -> None:
    case = damaged_case(_TEMPORAL)
    case.when["scenario"][0]["write"][2]["at"] = "2024-11-09T00:00:00.000000Z"
    with pytest.raises(CaseFailure, match="one unit of work holds one"):
        assert_judged(case)


@pytest.mark.parametrize(
    ("damage", "refusal"),
    [
        pytest.param(
            lambda steps: steps[4]["write"][2].update(on="/scenario/4/write/1"),
            "is not an earlier insert submission",
            id="a-pointer-to-a-predicate-write",
        ),
        pytest.param(
            lambda steps: steps[4]["write"][2].update(on="/scenario/5/write/0"),
            "is not an earlier insert submission",
            id="a-pointer-to-another-group",
        ),
        pytest.param(
            lambda steps: steps[4]["write"][2].update(on="/scenario/04/write/0"),
            "is not an earlier insert submission",
            id="a-zero-padded-pointer",
        ),
        pytest.param(
            lambda steps: steps[4]["write"][0].update(expectError="write-evidence-already-claimed"),
            "a submission its verb refuses",
            id="a-pointer-to-a-refused-insert",
        ),
        pytest.param(
            lambda steps: steps[4]["write"][0].update(on=0),
            "only an observed keyed write takes",
            id="an-insert-naming-a-source",
        ),
    ],
)
def test_a_pointer_names_the_value_an_earlier_insert_of_its_group_answered(
    damaged_case: CaseLoader, damage: Callable[[list[dict[str, Any]]], None], refusal: str
) -> None:
    case = damaged_case(_NON_TEMPORAL)
    damage(case.when["scenario"])
    with pytest.raises(CaseFailure, match=refusal):
        assert_judged(case)


def test_a_state_graded_case_groups_every_write(damaged_case: CaseLoader) -> None:
    case = damaged_case(_NON_TEMPORAL)
    del case.when["scenario"][5]["uow"]
    for entry in case.when["scenario"][5]["write"]:
        entry.pop("on", None)
    del case.then["units"]["reinserted"]
    with pytest.raises(CaseFailure, match="an ungrouped write in a state-graded case"):
        assert_judged(case)


def test_a_state_graded_case_states_every_table_it_writes(damaged_case: CaseLoader) -> None:
    case = damaged_case(_TEMPORAL)
    del case.then["tableState"]["px"]["sequence_tag"]
    with pytest.raises(CaseFailure, match="states no rows for \\['px.sequence_tag'\\]"):
        assert_judged(case)


def test_a_golden_graded_buffer_carries_no_refusal(damaged_case: CaseLoader) -> None:
    case = damaged_case(
        "m-unit-work-015-close-settles-against-the-milestone-its-own-find-observed.yaml"
    )
    case.when["scenario"][2]["write"][0]["expectError"] = "write-evidence-already-claimed"
    with pytest.raises(CaseFailure, match="only a `grading: state` scenario carries"):
        assert_judged(case)


# --- a golden-graded Scenario's own table state ------------------------------


def test_a_golden_graded_scenarios_table_state_is_graded(
    corpus_case: CaseLoader, damaged_case: CaseLoader
) -> None:
    def script(case: Case) -> list[Any]:
        (find,) = (step for step in case.scenario if "expectRows" in step)
        return [
            Rows(tuple(find["expectRows"])),
            Affected(1),
            Affected(1),
            Affected(1),
            Affected(1),
            *(
                Rows(tuple(dict(row) for row in rows))
                for rows in case.expected_table_state.values()
            ),
        ]

    case = corpus_case(
        "m-predicate-write-011-readless-predicate-write-runs-after-what-its-unit-buffered.yaml"
    )
    with ScriptedProvider(script=script(case)) as db:
        assert_unit_work_scenario(case, db)

    damaged = damaged_case(
        "m-predicate-write-011-readless-predicate-write-runs-after-what-its-unit-buffered.yaml"
    )
    stated = script(damaged)
    damaged.then["tableState"]["px"]["order_item"][0]["sku"] = "B-200"
    with pytest.raises(CaseFailure, match="state after the scenario"):
        assert_unit_work_scenario(damaged, ScriptedProvider(script=stated))
