"""DB-free tests for the `then.executionLifecycle` oracle and its adapter mirror.

The oracle (`m-execution-lifecycle`) is graded by each language implementation,
not by this harness, so what the harness owes it is that an authored stream —
and the observation an adapter mirrors back — cannot describe a run that could
not have happened. Two layers carry that:

* the schemas close the algebra an event, an outcome, and a failure admit, on
  BOTH sides of the mirror;
* :mod:`reference_harness.execution_validate` closes the relations no JSON
  Schema states, on BOTH sides too — correlation that describes a tree,
  balanced Starteds and Finisheds, attribution one link deep, statement indices
  that name something, a call count agreeing with the record's own count
  oracle, each Flush's positional trigger claim, and the attempt history a
  terminal transaction stream admits.

The whole corpus is asserted consistent under both.
"""

from __future__ import annotations

import json
from pathlib import Path
from typing import Any

import pytest
from jsonschema import Draft202012Validator

from reference_harness.case import complete_retry_policy
from reference_harness.corpus_yaml import read_corpus_yaml
from reference_harness.execution_validate import (
    validate_execution,
    validate_execution_observation,
)
from reference_harness.schemas import build_registry, load_schemas

_REPO_ROOT = Path(__file__).resolve().parents[2]
_SCHEMAS = _REPO_ROOT / "core" / "schemas"
_CASES = _REPO_ROOT / "core" / "compatibility" / "cases"
_REGISTRY = build_registry(load_schemas(_SCHEMAS.parent))
_BUILT_IN_RETRY = complete_retry_policy({})


def _valid_against(schema_name: str, doc: dict[str, Any]) -> bool:
    schema = json.loads((_SCHEMAS / schema_name).read_text(encoding="utf-8"))
    validator = Draft202012Validator(schema, registry=_REGISTRY)
    return next(validator.iter_errors(doc), None) is None


_ACQUIRED: dict[str, Any] = {"outcome": "acquired", "route": "writer"}


def _event(sequence: int, activity: int, parent: int | None, **transition: Any) -> dict[str, Any]:
    return {"sequence": sequence, "activity": activity, "parent": parent, **transition}


def _root(kind: str, events: list[dict[str, Any]], execution: int = 1) -> dict[str, Any]:
    return {"execution": execution, "kind": kind, "events": events}


def _lifecycle(*roots: dict[str, Any]) -> dict[str, Any]:
    return {"roots": list(roots)}


def _renumbered(root: dict[str, Any], released: int) -> None:
    """Close the gaps an insertion opened: sequences run again from one, and the
    Release, whose ID was taken before the inserted activity existed, takes
    ``released``."""
    for event in root["events"]:
        if "releaseStarted" in event or "releaseFinished" in event:
            event["activity"] = released
    for position, event in enumerate(root["events"]):
        event["sequence"] = position + 1


def _write_root(**attempt_finish: Any) -> dict[str, Any]:
    """One transaction root: an invocation, an attempt that takes and gives back a
    connection, a pre-commit flush, one write."""
    finish = attempt_finish or {"outcome": "committed"}
    return _root(
        "transaction-invocation",
        [
            _event(
                1,
                1,
                None,
                transactionInvocationStarted={
                    "invocation": "outer",
                    "concurrency": "locking",
                    "retry": _BUILT_IN_RETRY,
                },
            ),
            _event(2, 2, 1, transactionAttemptStarted={"edition": "account"}),
            _event(3, 3, 2, acquisitionStarted={"policy": "writer-only"}),
            _event(4, 3, 2, acquisitionFinished=_ACQUIRED),
            _event(5, 4, 2, flushStarted={"trigger": "pre-commit"}),
            _event(
                6,
                5,
                4,
                databaseCallStarted={"target": "Account", "kind": "write", "statement": 0},
            ),
            _event(7, 5, 4, databaseCallFinished={"outcome": "writeCompleted", "affectedRows": 1}),
            _event(8, 4, 2, flushFinished={"outcome": "completed"}),
            _event(9, 6, 2, releaseStarted={}),
            _event(10, 6, 2, releaseFinished={"cleanup": "returned"}),
            _event(11, 2, 1, transactionAttemptFinished=finish),
            _event(12, 1, None, transactionInvocationFinished={"outcome": "committed"}),
        ],
    )


def _case(lifecycle: dict[str, Any], **overrides: Any) -> dict[str, Any]:
    case: dict[str, Any] = {
        "model": "models/account.yaml",
        "tags": ["m-execution-lifecycle"],
        "shape": "writeSequence",
        "when": {
            "writeSequence": [
                {
                    "mutation": "insert",
                    "entity": "Account",
                    "statements": 1,
                    "rows": [{"id": 9}],
                }
            ]
        },
        "then": {
            "statements": [
                {"sql": {"postgres": "insert into px.account(id) values (?)"}, "binds": [9]}
            ],
            "tableState": {"px": {"account": [{"id": 9}]}},
            "databaseCalls": 1,
            "executionLifecycle": lifecycle,
        },
    }
    for key, value in overrides.items():
        case[key] = value
    return case


def _run_envelope(lifecycle: dict[str, Any]) -> dict[str, Any]:
    return {
        "schemaVersion": "1",
        "command": "run",
        "status": "ok",
        "adapter": {"language": "example", "name": "example-adapter", "version": "1.0.0"},
        "case": "cases/m-execution-lifecycle-001-standalone-read.yaml",
        "profile": "pg-full",
        "dialect": "postgres",
        "caseShape": "writeSequence",
        "emissions": [
            {
                "casePointer": "/then/statements/0",
                "sql": "insert into px.account(id) values (?)",
                "binds": [9],
            }
        ],
        "observations": {"databaseCalls": 1, "executionLifecycle": lifecycle},
    }


# --- positive controls, so every refusal below is refused for its own reason --


def test_the_fixture_case_and_envelope_are_accepted_as_authored() -> None:
    assert _valid_against("compatibility-case.schema.json", _case(_lifecycle(_write_root())))
    assert _valid_against(
        "conformance-adapter.schema.json", _run_envelope(_lifecycle(_write_root()))
    )
    assert validate_execution(_case(_lifecycle(_write_root()))) == []
    assert validate_execution_observation(_run_envelope(_lifecycle(_write_root()))) == []


# --- the closed event algebra, on both sides of the mirror -------------------


def test_an_event_carrying_two_transitions_is_refused_by_both_schemas() -> None:
    root = _write_root()
    root["events"][0]["readStarted"] = {"target": "Account", "purpose": "typed"}
    assert not _valid_against("compatibility-case.schema.json", _case(_lifecycle(root)))
    assert not _valid_against("conformance-adapter.schema.json", _run_envelope(_lifecycle(root)))


def test_an_event_carrying_no_transition_is_refused_by_both_schemas() -> None:
    root = _write_root()
    del root["events"][0]["transactionInvocationStarted"]
    assert not _valid_against("compatibility-case.schema.json", _case(_lifecycle(root)))
    assert not _valid_against("conformance-adapter.schema.json", _run_envelope(_lifecycle(root)))


def test_an_event_omitting_its_parent_is_refused_by_both_schemas() -> None:
    """`null` is the root activity's ASSERTION, so absence is not the same claim."""
    root = _write_root()
    del root["events"][0]["parent"]
    assert not _valid_against("compatibility-case.schema.json", _case(_lifecycle(root)))
    assert not _valid_against("conformance-adapter.schema.json", _run_envelope(_lifecycle(root)))


def test_a_row_count_beside_a_failed_call_is_refused_by_both_schemas() -> None:
    root = _write_root()
    root["events"][6]["databaseCallFinished"] = {
        "outcome": "failed",
        "category": "deadlock",
        "affectedRows": 0,
    }
    assert not _valid_against("compatibility-case.schema.json", _case(_lifecycle(root)))
    assert not _valid_against("conformance-adapter.schema.json", _run_envelope(_lifecycle(root)))


def test_a_completed_call_omitting_its_count_is_refused_by_both_schemas() -> None:
    root = _write_root()
    root["events"][6]["databaseCallFinished"] = {"outcome": "writeCompleted"}
    assert not _valid_against("compatibility-case.schema.json", _case(_lifecycle(root)))
    assert not _valid_against("conformance-adapter.schema.json", _run_envelope(_lifecycle(root)))


def _finished_as(payload: dict[str, Any]) -> tuple[bool, bool]:
    """Whether each side of the mirror admits the write call finishing with ``payload``."""
    root = _write_root()
    root["events"][6]["databaseCallFinished"] = payload
    return (
        _valid_against("compatibility-case.schema.json", _case(_lifecycle(root))),
        _valid_against("conformance-adapter.schema.json", _run_envelope(_lifecycle(root))),
    )


def test_a_call_confirmed_never_to_execute_states_nothing_else() -> None:
    assert _finished_as({"outcome": "notExecuted"}) == (True, True)
    assert _finished_as({"outcome": "notExecuted", "affectedRows": 0}) == (False, False)
    assert _finished_as({"outcome": "notExecuted", "category": None}) == (False, False)


def test_an_unconfirmed_call_states_the_interruptions_category_and_no_count() -> None:
    assert _finished_as({"outcome": "unconfirmed", "category": None}) == (True, True)
    assert _finished_as({"outcome": "unconfirmed", "category": "deadlock", "code": "x"}) == (
        True,
        True,
    )
    assert _finished_as({"outcome": "unconfirmed"}) == (False, False)
    assert _finished_as({"outcome": "unconfirmed", "category": None, "affectedRows": 1}) == (
        False,
        False,
    )


# --- the target names an Entity, on both sides of the mirror ------------------


def test_a_target_that_is_no_entity_name_is_refused_by_both_schemas() -> None:
    for spelling in ("not-an-entity", "   ", "account", "Account."):
        root = _write_root()
        root["events"][5]["databaseCallStarted"]["target"] = spelling
        assert not _valid_against("compatibility-case.schema.json", _case(_lifecycle(root))), (
            spelling
        )
        assert not _valid_against(
            "conformance-adapter.schema.json", _run_envelope(_lifecycle(root))
        ), spelling


# --- attribution belongs to a failing outcome alone --------------------------


def test_an_attribution_on_a_completed_activity_is_refused_by_both_schemas() -> None:
    root = _write_root()
    root["events"][7]["flushFinished"] = {"outcome": "completed", "attribution": "direct"}
    assert not _valid_against("compatibility-case.schema.json", _case(_lifecycle(root)))
    assert not _valid_against("conformance-adapter.schema.json", _run_envelope(_lifecycle(root)))


def test_a_failing_activity_omitting_its_attribution_is_refused_by_both_schemas() -> None:
    root = _write_root()
    root["events"][7]["flushFinished"] = {"outcome": "failed"}
    assert not _valid_against("compatibility-case.schema.json", _case(_lifecycle(root)))
    assert not _valid_against("conformance-adapter.schema.json", _run_envelope(_lifecycle(root)))


def test_a_caused_failure_naming_no_cause_is_refused_by_both_schemas() -> None:
    root = _write_root()
    root["events"][7]["flushFinished"] = {"outcome": "failed", "attribution": "caused"}
    assert not _valid_against("compatibility-case.schema.json", _case(_lifecycle(root)))
    assert not _valid_against("conformance-adapter.schema.json", _run_envelope(_lifecycle(root)))


def test_a_direct_failure_naming_a_cause_is_refused_by_both_schemas() -> None:
    root = _write_root()
    root["events"][7]["flushFinished"] = {
        "outcome": "failed",
        "attribution": "direct",
        "cause": 4,
    }
    assert not _valid_against("compatibility-case.schema.json", _case(_lifecycle(root)))
    assert not _valid_against("conformance-adapter.schema.json", _run_envelope(_lifecycle(root)))


# --- the invocation states the policy it resolved ----------------------------


def test_a_committed_attempt_carrying_a_failure_is_refused_by_both_schemas() -> None:
    root = _write_root(outcome="committed", phase="commit", retryEligible=True)
    assert not _valid_against("compatibility-case.schema.json", _case(_lifecycle(root)))
    assert not _valid_against("conformance-adapter.schema.json", _run_envelope(_lifecycle(root)))


def test_a_rolled_back_attempt_omitting_its_phase_is_refused_by_both_schemas() -> None:
    root = _write_root(outcome="rolledBack", attribution="direct")
    assert not _valid_against("compatibility-case.schema.json", _case(_lifecycle(root)))
    assert not _valid_against("conformance-adapter.schema.json", _run_envelope(_lifecycle(root)))


def test_a_successful_rollback_naming_a_second_failure_is_refused_by_both_schemas() -> None:
    root = _write_root(
        outcome="rolledBack",
        phase="commit",
        retryEligible=False,
        attribution="direct",
        rollbackCode="whatever",
    )
    assert not _valid_against("compatibility-case.schema.json", _case(_lifecycle(root)))
    assert not _valid_against("conformance-adapter.schema.json", _run_envelope(_lifecycle(root)))


def test_a_commit_phase_failure_naming_a_cause_is_refused_by_both_schemas() -> None:
    root = _write_root(
        outcome="rolledBack",
        phase="commit",
        retryEligible=True,
        attribution="caused",
        cause=3,
    )
    assert not _valid_against("compatibility-case.schema.json", _case(_lifecycle(root)))
    assert not _valid_against("conformance-adapter.schema.json", _run_envelope(_lifecycle(root)))


def test_a_joined_invocation_restating_the_resolved_policy_is_refused_by_both_schemas() -> None:
    root = _write_root()
    root["events"][0]["transactionInvocationStarted"] = {
        "invocation": "joined",
        "retry": _BUILT_IN_RETRY,
    }
    assert not _valid_against("compatibility-case.schema.json", _case(_lifecycle(root)))
    assert not _valid_against("conformance-adapter.schema.json", _run_envelope(_lifecycle(root)))


def test_an_outer_invocation_omitting_the_resolved_policy_is_refused_by_both_schemas() -> None:
    root = _write_root()
    root["events"][0]["transactionInvocationStarted"] = {"invocation": "outer"}
    assert not _valid_against("compatibility-case.schema.json", _case(_lifecycle(root)))
    assert not _valid_against("conformance-adapter.schema.json", _run_envelope(_lifecycle(root)))


def test_an_outer_invocation_may_state_the_level_it_requested() -> None:
    root = _write_root()
    root["events"][0]["transactionInvocationStarted"]["isolation"] = "repeatable-read"
    assert _valid_against("compatibility-case.schema.json", _case(_lifecycle(root)))
    assert _valid_against("conformance-adapter.schema.json", _run_envelope(_lifecycle(root)))


def test_a_joined_invocation_naming_a_level_is_refused_by_both_schemas() -> None:
    # A joined boundary renegotiates none of the four options, so a level on one
    # is the same defect a restated retry policy is.
    root = _write_root()
    root["events"][0]["transactionInvocationStarted"] = {
        "invocation": "joined",
        "isolation": "serializable",
    }
    assert not _valid_against("compatibility-case.schema.json", _case(_lifecycle(root)))
    assert not _valid_against("conformance-adapter.schema.json", _run_envelope(_lifecycle(root)))


def test_an_invocation_naming_an_unportable_level_is_refused_by_both_schemas() -> None:
    root = _write_root()
    root["events"][0]["transactionInvocationStarted"]["isolation"] = "read-uncommitted"
    assert not _valid_against("compatibility-case.schema.json", _case(_lifecycle(root)))
    assert not _valid_against("conformance-adapter.schema.json", _run_envelope(_lifecycle(root)))


# --- correlation that describes a tree ---------------------------------------


def test_a_sequence_disagreeing_with_its_delivery_position_is_flagged() -> None:
    root = _write_root()
    root["events"][5]["sequence"] = 9
    assert validate_execution(_case(_lifecycle(root)))


def test_a_started_taking_an_id_out_of_order_is_flagged() -> None:
    root = _write_root()
    root["events"][5]["activity"] = 9
    root["events"][6]["activity"] = 9
    assert validate_execution(_case(_lifecycle(root)))


def test_a_parent_no_started_ever_assigned_is_flagged() -> None:
    root = _write_root()
    root["events"][5]["parent"] = 99
    root["events"][6]["parent"] = 99
    assert validate_execution(_case(_lifecycle(root)))


def test_a_parent_that_had_already_finished_is_flagged() -> None:
    events = _write_root()["events"]
    reordered = _root(
        "transaction-invocation",
        [
            events[0],
            events[1],
            events[2],
            events[3],
            events[4],
            _event(6, 4, 2, flushFinished={"outcome": "completed"}),
            _event(
                7,
                5,
                4,
                databaseCallStarted={"target": "Account", "kind": "write", "statement": 0},
            ),
            _event(8, 5, 4, databaseCallFinished={"outcome": "writeCompleted", "affectedRows": 1}),
            events[8],
            events[9],
            events[10],
            events[11],
        ],
    )
    problems = validate_execution(_case(_lifecycle(reordered)))
    assert any("had already finished" in problem for problem in problems)


def test_a_second_activity_without_a_parent_is_flagged() -> None:
    root = _write_root()
    root["events"][1]["parent"] = None
    root["events"][10]["parent"] = None
    assert validate_execution(_case(_lifecycle(root)))


def test_a_root_kind_disagreeing_with_its_own_root_activity_is_flagged() -> None:
    root = _write_root()
    root["kind"] = "read"
    problems = validate_execution(_case(_lifecycle(root)))
    assert any("root activity is readStarted" in problem for problem in problems)


def test_a_finished_naming_a_different_parent_than_its_started_is_flagged() -> None:
    root = _write_root()
    root["events"][7]["parent"] = 1
    assert validate_execution(_case(_lifecycle(root)))


def test_a_finished_of_a_different_kind_than_its_started_is_flagged() -> None:
    root = _write_root()
    root["events"][7] = _event(8, 4, 2, readFinished={"outcome": "completed"})
    problems = validate_execution(_case(_lifecycle(root)))
    assert any("same activity KIND" in problem for problem in problems)


def test_an_activity_finished_twice_is_flagged() -> None:
    root = _write_root()
    root["events"][7] = _event(
        8, 5, 4, databaseCallFinished={"outcome": "writeCompleted", "affectedRows": 1}
    )
    problems = validate_execution(_case(_lifecycle(root)))
    assert any("already finished" in problem for problem in problems)


def test_a_finished_naming_an_activity_no_started_assigned_is_flagged() -> None:
    root = _write_root()
    root["events"][7] = _event(8, 9, 2, flushFinished={"outcome": "completed"})
    problems = validate_execution(_case(_lifecycle(root)))
    assert any("no Started assigned" in problem for problem in problems)


def test_a_root_left_with_an_open_activity_is_flagged() -> None:
    root = _write_root()
    del root["events"][7]
    for position, event in enumerate(root["events"]):
        event["sequence"] = position + 1
    problems = validate_execution(_case(_lifecycle(root)))
    assert any("still open" in problem for problem in problems)


def test_a_root_ending_on_something_other_than_its_root_activity_is_flagged() -> None:
    root = _write_root()
    root["events"].append(_event(13, 7, 1, transactionAttemptStarted={"edition": "account"}))
    root["events"].append(_event(14, 7, 1, transactionAttemptFinished={"outcome": "committed"}))
    problems = validate_execution(_case(_lifecycle(root)))
    assert any("last event delivered" in problem for problem in problems)


def test_a_root_that_opens_no_root_activity_is_flagged() -> None:
    root = _root(
        "transaction-invocation",
        [
            _event(1, 1, 2, transactionAttemptStarted={"edition": "account"}),
            _event(2, 1, 2, transactionAttemptFinished={"outcome": "committed"}),
        ],
    )
    problems = validate_execution(_case(_lifecycle(root)))
    assert any("opens no root activity" in problem for problem in problems)


def test_a_first_observation_index_out_of_order_is_flagged() -> None:
    lifecycle = _lifecycle(_write_root(), _write_root())
    lifecycle["roots"][1]["execution"] = 1
    assert validate_execution(_case(lifecycle))


# --- an activity kind stands where its own kind may stand ---------------------


def _joined_root() -> dict[str, Any]:
    return _root(
        "transaction-invocation",
        [
            _event(1, 1, None, transactionInvocationStarted={"invocation": "joined"}),
            _event(2, 1, None, transactionInvocationFinished={"outcome": "returned"}),
        ],
    )


def test_a_joined_invocation_standing_as_a_root_is_flagged() -> None:
    case = _case(_lifecycle(_joined_root()))
    case["then"]["databaseCalls"] = 0
    problems = validate_execution(case)
    assert any(
        "opens transactionInvocationStarted:joined with no parent" in problem
        for problem in problems
    )


def test_an_attempt_under_a_joined_invocation_is_flagged() -> None:
    root = _root(
        "transaction-invocation",
        [
            _event(
                1,
                1,
                None,
                transactionInvocationStarted={
                    "invocation": "outer",
                    "concurrency": "locking",
                    "retry": _BUILT_IN_RETRY,
                },
            ),
            _event(2, 2, 1, transactionAttemptStarted={"edition": "account"}),
            _event(3, 3, 2, transactionInvocationStarted={"invocation": "joined"}),
            _event(4, 4, 3, transactionAttemptStarted={"edition": "account"}),
            _event(5, 4, 3, transactionAttemptFinished={"outcome": "committed"}),
            _event(6, 3, 2, transactionInvocationFinished={"outcome": "returned"}),
            _event(7, 2, 1, transactionAttemptFinished={"outcome": "committed"}),
            _event(8, 1, None, transactionInvocationFinished={"outcome": "committed"}),
        ],
    )
    case = _case(_lifecycle(root))
    case["then"]["databaseCalls"] = 0
    problems = validate_execution(case)
    assert any(
        "transactionAttemptStarted is contained by transactionInvocationStarted:outer" in problem
        for problem in problems
    )


def test_a_second_outer_invocation_nested_in_the_first_is_flagged() -> None:
    """A nested transaction is a JOINED invocation; a second outer one is a
    second physical transaction the root never opened."""
    root = _write_root()
    root["events"].insert(
        2,
        _event(
            3,
            3,
            2,
            transactionInvocationStarted={
                "invocation": "outer",
                "concurrency": "locking",
                "retry": _BUILT_IN_RETRY,
            },
        ),
    )
    root["events"].insert(
        3, _event(4, 3, 2, transactionInvocationFinished={"outcome": "committed"})
    )
    problems = validate_execution(_case(_lifecycle(root)))
    assert any("a nested invocation is a joined one" in problem for problem in problems)


def test_a_database_call_owned_by_no_read_or_batch_is_flagged() -> None:
    root = _write_root()
    root["events"][5]["parent"] = 2
    root["events"][6]["parent"] = 2
    problems = validate_execution(_case(_lifecycle(root)))
    assert any(
        "databaseCallStarted is contained by readStarted or flushStarted or streamBatchStarted"
        in problem
        for problem in problems
    )


def test_an_outer_invocation_finishing_in_the_joined_vocabulary_is_flagged() -> None:
    root = _write_root()
    root["events"][11]["transactionInvocationFinished"] = {"outcome": "returned"}
    problems = validate_execution(_case(_lifecycle(root)))
    assert any("finishes transactionInvocationStarted:outer" in problem for problem in problems)


def test_a_joined_invocation_finishing_in_the_outer_vocabulary_is_flagged() -> None:
    root = _root(
        "transaction-invocation",
        [
            _event(
                1,
                1,
                None,
                transactionInvocationStarted={
                    "invocation": "outer",
                    "concurrency": "locking",
                    "retry": _BUILT_IN_RETRY,
                },
            ),
            _event(2, 2, 1, transactionAttemptStarted={"edition": "account"}),
            _event(3, 3, 2, transactionInvocationStarted={"invocation": "joined"}),
            _event(4, 3, 2, transactionInvocationFinished={"outcome": "committed"}),
            _event(5, 2, 1, transactionAttemptFinished={"outcome": "committed"}),
            _event(6, 1, None, transactionInvocationFinished={"outcome": "committed"}),
        ],
    )
    case = _case(_lifecycle(root))
    case["then"]["databaseCalls"] = 0
    problems = validate_execution(case)
    assert any("finishes transactionInvocationStarted:joined" in problem for problem in problems)


def test_a_committed_invocation_after_a_final_attempt_that_rolled_back_is_flagged() -> None:
    root = _retry_root([_rolled(True)], 1)
    root["events"][-1]["transactionInvocationFinished"] = {"outcome": "committed"}
    problems = validate_execution(_retry_case(root))
    assert any("it commits exactly when its last attempt did" in problem for problem in problems)


# --- an activity spans what it contains ---------------------------------------


def test_a_scope_finishing_while_a_child_is_still_open_is_flagged() -> None:
    """The Flush closes before the call it holds does, which no runtime can do."""
    root = _write_root()
    root["events"][6], root["events"][7] = root["events"][7], root["events"][6]
    root["events"][6]["sequence"] = 7
    root["events"][7]["sequence"] = 8
    problems = validate_execution(_case(_lifecycle(root)))
    assert any("it contains are still open" in problem for problem in problems)


def test_a_read_dependency_flush_still_open_when_its_read_starts_is_flagged() -> None:
    """Opening first is not the claim: the read WAITS on the flush it forced."""
    root = _write_root()
    root["events"][4]["flushStarted"] = {"trigger": "read-dependency"}
    root["events"][7:7] = [
        _event(0, 6, 2, readStarted={"target": "Account", "purpose": "typed"}),
        _event(0, 6, 2, readFinished={"outcome": "completed"}),
    ]
    _renumbered(root, released=7)
    problems = validate_execution(_case(_lifecycle(root)))
    assert any("had not finished when" in problem for problem in problems)


# --- attribution walks one link at a time ------------------------------------


def test_a_cause_naming_something_other_than_a_direct_child_is_flagged() -> None:
    root = _write_root(
        outcome="rolledBack", phase="pre-commit", retryEligible=False, attribution="caused", cause=5
    )
    root["events"][11]["transactionInvocationFinished"] = {
        "outcome": "failed",
        "attribution": "caused",
        "cause": 2,
    }
    problems = validate_execution(_case(_lifecycle(root)))
    assert any("no direct child of activity 2" in problem for problem in problems)


def test_a_cause_naming_a_child_that_had_not_finished_is_flagged() -> None:
    root = _root(
        "transaction-invocation",
        [
            _event(
                1,
                1,
                None,
                transactionInvocationStarted={
                    "invocation": "outer",
                    "concurrency": "locking",
                    "retry": _BUILT_IN_RETRY,
                },
            ),
            _event(2, 2, 1, transactionAttemptStarted={"edition": "account"}),
            _event(
                3,
                1,
                None,
                transactionInvocationFinished={
                    "outcome": "failed",
                    "attribution": "caused",
                    "cause": 2,
                },
            ),
            _event(4, 2, 1, transactionAttemptFinished={"outcome": "committed"}),
        ],
    )
    case = _case(_lifecycle(root))
    case["then"]["databaseCalls"] = 0
    problems = validate_execution(case)
    assert any("had not finished" in problem for problem in problems)


# --- a Flush's trigger is a positional claim ---------------------------------


def test_a_pre_commit_flush_followed_by_more_attempt_work_is_flagged() -> None:
    root = _write_root()
    root["events"][8:8] = [
        _event(0, 6, 2, readStarted={"target": "Account", "purpose": "typed"}),
        _event(0, 6, 2, readFinished={"outcome": "completed"}),
    ]
    _renumbered(root, released=7)
    problems = validate_execution(_case(_lifecycle(root)))
    assert any("boundary owns the FINAL flush" in problem for problem in problems)


def test_a_read_dependency_flush_with_no_read_after_it_is_flagged() -> None:
    root = _write_root()
    root["events"][4]["flushStarted"] = {"trigger": "read-dependency"}
    problems = validate_execution(_case(_lifecycle(root)))
    assert any("in front of the read it enabled" in problem for problem in problems)


def test_a_read_dependency_flush_standing_before_its_read_is_accepted() -> None:
    root = _write_root()
    root["events"][4]["flushStarted"] = {"trigger": "read-dependency"}
    root["events"][8:8] = [
        _event(0, 6, 2, readStarted={"target": "Account", "purpose": "typed"}),
        _event(0, 6, 2, readFinished={"outcome": "completed"}),
    ]
    _renumbered(root, released=7)
    assert validate_execution(_case(_lifecycle(root))) == []


# --- the two ends of the connection an operation holds ------------------------

_OUTER_POLICY: dict[str, Any] = {
    "invocation": "outer",
    "concurrency": "locking",
    "retry": _BUILT_IN_RETRY,
}


def _refused_root(**attempt_finish: Any) -> dict[str, Any]:
    """One attempt whose Acquisition granted it no connection."""
    finish = attempt_finish or {"outcome": "beginFailed", "attribution": "caused", "cause": 3}
    return _root(
        "transaction-invocation",
        [
            _event(1, 1, None, transactionInvocationStarted=_OUTER_POLICY),
            _event(2, 2, 1, transactionAttemptStarted={"edition": "account"}),
            _event(3, 3, 2, acquisitionStarted={"policy": "writer-only"}),
            _event(
                4,
                3,
                2,
                acquisitionFinished={
                    "outcome": "failed",
                    "reason": "timeout",
                    "attribution": "direct",
                },
            ),
            _event(5, 2, 1, transactionAttemptFinished=finish),
            _event(
                6,
                1,
                None,
                transactionInvocationFinished={
                    "outcome": "failed",
                    "attribution": "caused",
                    "cause": 2,
                },
            ),
        ],
    )


def test_an_attempt_refused_a_connection_finishes_begin_failed_caused_by_it() -> None:
    """The positive control for every refusal below: an Acquisition that granted
    nothing, no Release, and the attempt naming it."""
    assert validate_execution(_retry_case(_refused_root())) == []


def test_a_participating_read_taking_a_connection_of_its_own_is_flagged() -> None:
    """Work that INHERITS a connection emits neither end of one.

    A Read under an attempt runs on the attempt's connection, so an Acquisition
    beneath it describes a second borrower of the transaction it is inside.
    """
    root = _root(
        "transaction-invocation",
        [
            _event(1, 1, None, transactionInvocationStarted=_OUTER_POLICY),
            _event(2, 2, 1, transactionAttemptStarted={"edition": "account"}),
            _event(3, 3, 2, acquisitionStarted={"policy": "writer-only"}),
            _event(4, 3, 2, acquisitionFinished=_ACQUIRED),
            _event(5, 4, 2, readStarted={"target": "Account", "purpose": "typed"}),
            _event(6, 5, 4, acquisitionStarted={"policy": "writer-only"}),
            _event(7, 5, 4, acquisitionFinished=_ACQUIRED),
            _event(8, 4, 2, readFinished={"outcome": "completed"}),
            _event(9, 6, 2, releaseStarted={}),
            _event(10, 6, 2, releaseFinished={"cleanup": "returned"}),
            _event(11, 2, 1, transactionAttemptFinished={"outcome": "committed"}),
            _event(12, 1, None, transactionInvocationFinished={"outcome": "committed"}),
        ],
    )
    problems = validate_execution(_retry_case(root))
    assert any("which is participating work" in problem for problem in problems)


def test_an_acquired_connection_the_record_never_releases_is_flagged() -> None:
    """A hold this record shows beginning is one it shows ending."""
    root = _write_root()
    del root["events"][8:10]
    for position, event in enumerate(root["events"]):
        event["sequence"] = position + 1
    problems = validate_execution(_case(_lifecycle(root)))
    assert any("never released it" in problem for problem in problems)


def test_work_under_an_owner_granted_no_connection_is_flagged() -> None:
    """A Flush runs on the connection its attempt holds, so an attempt that ran
    one was granted one."""
    root = _write_root()
    root["events"][3]["acquisitionFinished"] = {
        "outcome": "failed",
        "reason": "timeout",
        "attribution": "direct",
    }
    problems = validate_execution(_case(_lifecycle(root)))
    assert any("so an owner that ran any opened one first" in problem for problem in problems)


def test_an_owner_that_succeeded_after_a_refused_acquisition_is_flagged() -> None:
    """An operation refused a connection never ran, so it cannot have
    committed."""
    problems = validate_execution(_retry_case(_refused_root(outcome="committed")))
    assert any("never ran, so its owner fails" in problem for problem in problems)


def test_an_owner_failing_of_its_own_accord_after_a_refusal_is_flagged() -> None:
    """The owner HOLDS the Acquisition's failure, so its own failure names it."""
    problems = validate_execution(
        _retry_case(_refused_root(outcome="beginFailed", attribution="direct"))
    )
    assert any("under the ordinary Holding rule" in problem for problem in problems)


def _read_root(*children: dict[str, Any]) -> dict[str, Any]:
    """One standalone Read root, holding whatever *children* it was given."""
    events = [
        _event(
            1,
            1,
            None,
            readStarted={"target": "Account", "purpose": "typed", "edition": "account"},
        ),
        *children,
        _event(1, 1, None, readFinished={"outcome": "completed"}),
    ]
    for position, event in enumerate(events):
        event["sequence"] = position + 1
    return _root("read", events)


def _stream_root(finish: dict[str, Any], *children: dict[str, Any]) -> dict[str, Any]:
    """One standalone Stream root reaching *finish*."""
    events = [
        _event(
            1,
            1,
            None,
            streamStarted={
                "target": "Account",
                "purpose": "typed",
                "batchSize": 2,
                "edition": "account",
            },
        ),
        *children,
        _event(1, 1, None, streamFinished=finish),
    ]
    for position, event in enumerate(events):
        event["sequence"] = position + 1
    return _root("stream", events)


def _stream_batch(finish: dict[str, Any], *children: dict[str, Any]) -> list[dict[str, Any]]:
    """One standalone page and the resource children it owns."""
    return [
        _event(1, 2, 1, streamBatchStarted={}),
        *children,
        _event(1, 2, 1, streamBatchFinished=finish),
    ]


def _acquired_pair(owner: int, acquisition: int, release: int) -> list[dict[str, Any]]:
    return [
        _event(1, acquisition, owner, acquisitionStarted={"policy": "writer-only"}),
        _event(1, acquisition, owner, acquisitionFinished=_ACQUIRED),
        _event(1, release, owner, releaseStarted={}),
        _event(1, release, owner, releaseFinished={"cleanup": "returned"}),
    ]


def test_a_read_that_asked_for_no_connection_at_all_is_flagged() -> None:
    """An empty Read is one that took a connection and ran nothing on it, not one
    that reached the database without one."""
    problems = validate_execution(_retry_case(_read_root()))
    assert any("opens no Acquisition" in problem for problem in problems)


def test_an_attempt_that_asked_for_no_connection_at_all_is_flagged() -> None:
    """An attempt acquires before its boundary is asked to begin, so even one
    that opened nothing and failed to begin asked for a connection first."""
    root = _begin_failed_root()
    del root["events"][2:6]
    for position, event in enumerate(root["events"]):
        event["sequence"] = position + 1
    problems = validate_execution(_retry_case(root))
    assert any("opens no Acquisition" in problem for problem in problems)


def test_a_stream_batch_that_exhausted_without_acquiring_is_flagged() -> None:
    """Exhaustion is discovered by a page that acquired before asking."""
    problems = validate_execution(
        _retry_case(
            _stream_root(
                {"outcome": "exhausted"},
                *_stream_batch({"outcome": "completed"}),
            )
        )
    )
    assert any("opens no Acquisition" in problem for problem in problems)


def test_a_stream_batch_that_failed_without_acquiring_is_flagged() -> None:
    """A standalone failed page still attempted its own acquisition."""
    problems = validate_execution(
        _retry_case(
            _stream_root(
                {"outcome": "failed", "attribution": "caused", "cause": 2},
                *_stream_batch({"outcome": "failed", "attribution": "direct"}),
            )
        )
    )
    assert any("opens no Acquisition" in problem for problem in problems)


def test_a_stream_closed_before_its_first_page_opens_neither_end() -> None:
    """A caller who closed before asking for a page opened no connection owner."""
    assert validate_execution(_retry_case(_stream_root({"outcome": "closedEarly"}))) == []


def test_a_stream_batch_holds_the_connection_its_page_read_on() -> None:
    """Each standalone page closes its pair before it finishes."""
    root = _stream_root(
        {"outcome": "closedEarly"},
        *_stream_batch({"outcome": "completed"}, *_acquired_pair(2, 3, 4)),
    )
    assert validate_execution(_retry_case(root)) == []


def test_a_begin_failure_caused_by_an_acquisition_that_granted_is_flagged() -> None:
    """A boundary that never opened is the failure of the attempt's Acquisition,
    so an Acquisition that granted is not what a begin failure names."""
    root = _refused_root()
    root["events"][3]["acquisitionFinished"] = dict(_ACQUIRED)
    problems = validate_execution(_retry_case(root))
    assert any(
        "a begin failure is caused only by an Acquisition" in problem for problem in problems
    )


# --- routing ------------------------------------------------------------------


def test_an_acquisition_must_name_its_policy_and_a_granted_one_its_route() -> None:
    for transition, payload in (
        ("acquisitionFinished", {"outcome": "acquired"}),
        (
            "acquisitionFinished",
            {"outcome": "acquired", "route": "reader", "fallback": "unavailable"},
        ),
    ):
        root = _write_root()
        position = 2 if transition == "acquisitionStarted" else 3
        root["events"][position][transition] = payload
        assert not _valid_against("compatibility-case.schema.json", _case(_lifecycle(root)))
        assert not _valid_against(
            "conformance-adapter.schema.json", _run_envelope(_lifecycle(root))
        )


def _paged(*pages: tuple[dict[str, Any], dict[str, Any]]) -> dict[str, Any]:
    """A closed-early Stream whose standalone pages each acquire as *pages* say."""
    children: list[dict[str, Any]] = []
    activity = 2
    for started, finished in pages:
        batch, acquisition, release = activity, activity + 1, activity + 2
        children += [
            _event(1, batch, 1, streamBatchStarted={}),
            _event(1, acquisition, batch, acquisitionStarted=started),
            _event(1, acquisition, batch, acquisitionFinished=finished),
            _event(1, release, batch, releaseStarted={}),
            _event(1, release, batch, releaseFinished={"cleanup": "returned"}),
            _event(1, batch, 1, streamBatchFinished={"outcome": "completed"}),
        ]
        activity += 3
    return _stream_root({"outcome": "closedEarly"}, *children)


_PREFERRED = {"policy": "reader-preferred"}
_FELL_BACK = {"outcome": "acquired", "route": "writer", "fallback": "unavailable"}


def test_a_fallback_keeps_every_later_page_on_the_writer() -> None:
    root = _paged((_PREFERRED, _FELL_BACK), ({"policy": "writer-only"}, _ACQUIRED))
    assert validate_execution(_retry_case(root)) == []


def test_a_page_returning_to_the_reader_after_a_fallback_is_flagged() -> None:
    root = _paged(
        (_PREFERRED, _FELL_BACK),
        (_PREFERRED, {"outcome": "acquired", "route": "reader"}),
    )
    problems = validate_execution(_retry_case(root))
    assert any("stays on the writer for every later acquisition" in p for p in problems)


@pytest.mark.parametrize(
    ("started", "finished"),
    [
        ({"policy": "writer-only"}, {"outcome": "acquired", "route": "reader"}),
        ({"policy": "reader-only"}, {"outcome": "acquired", "route": "writer"}),
        ({"policy": "reader-only"}, _FELL_BACK),
    ],
    ids=["writer-only-on-reader", "reader-only-on-writer", "reader-only-by-fallback"],
)
def test_a_strict_policy_served_anywhere_but_its_own_route_is_flagged(
    started: dict[str, Any], finished: dict[str, Any]
) -> None:
    problems = validate_execution(_retry_case(_paged((started, finished))))
    assert any("a strict policy is served on its own route" in p for p in problems)


def test_a_preferred_acquisition_on_the_writer_without_a_fallback_is_flagged() -> None:
    root = _paged((_PREFERRED, _ACQUIRED))
    problems = validate_execution(_retry_case(root))
    assert any("only by a fallback it reports" in p for p in problems)


@pytest.mark.parametrize(
    "requested", [{"accessMode": "read-write"}, {}], ids=["read-write", "mode-omitted"]
)
def test_a_writable_attempt_requesting_a_reader_is_flagged(requested: dict[str, str]) -> None:
    root = _refused_root()
    root["events"][0]["transactionInvocationStarted"] = {
        **root["events"][0]["transactionInvocationStarted"],
        **requested,
    }
    assert validate_execution(_retry_case(root)) == []
    root["events"][2]["acquisitionStarted"] = {"policy": "reader-only"}
    problems = validate_execution(_retry_case(root))
    assert any("a writable transaction always requests the writer" in p for p in problems)


def test_a_read_only_attempt_may_request_a_reader() -> None:
    root = _refused_root()
    outer = dict(root["events"][0]["transactionInvocationStarted"])
    del outer["concurrency"]
    root["events"][0]["transactionInvocationStarted"] = {**outer, "accessMode": "read-only"}
    root["events"][2]["acquisitionStarted"] = {"policy": "reader-only"}
    assert validate_execution(_retry_case(root)) == []


# --- indices that name something ---------------------------------------------


def test_a_call_naming_an_unauthored_golden_statement_is_flagged() -> None:
    root = _write_root()
    root["events"][5]["databaseCallStarted"]["statement"] = 999
    assert validate_execution(_case(_lifecycle(root)))


def test_a_call_index_on_a_lane_authoring_no_golden_is_flagged() -> None:
    case = _case(_lifecycle(_write_root()))
    del case["then"]["statements"]
    assert validate_execution(case)


def test_a_golden_bearing_call_omitting_its_statement_is_flagged() -> None:
    root = _write_root()
    del root["events"][5]["databaseCallStarted"]["statement"]
    assert validate_execution(_case(_lifecycle(root)))


def _read_then_write_root(read_statement: int | None = None) -> dict[str, Any]:
    """One transaction whose attempt resolves a source row and then writes it.

    The read is the resolving read a keyed write owes: it reaches the database
    and the case counts it, and the case authors no golden for it.
    """
    started: dict[str, Any] = {"target": "Account", "kind": "read"}
    if read_statement is not None:
        started["statement"] = read_statement
    return _root(
        "transaction-invocation",
        [
            _event(
                1,
                1,
                None,
                transactionInvocationStarted={
                    "invocation": "outer",
                    "concurrency": "optimistic",
                    "retry": _BUILT_IN_RETRY,
                },
            ),
            _event(2, 2, 1, transactionAttemptStarted={"edition": "account"}),
            _event(3, 3, 2, acquisitionStarted={"policy": "writer-only"}),
            _event(4, 3, 2, acquisitionFinished=_ACQUIRED),
            _event(5, 4, 2, readStarted={"target": "Account", "purpose": "wire"}),
            _event(6, 5, 4, databaseCallStarted=started),
            _event(7, 5, 4, databaseCallFinished={"outcome": "readCompleted", "returnedRows": 1}),
            _event(8, 4, 2, readFinished={"outcome": "completed"}),
            _event(9, 6, 2, flushStarted={"trigger": "pre-commit"}),
            _event(
                10,
                7,
                6,
                databaseCallStarted={"target": "Account", "kind": "write", "statement": 0},
            ),
            _event(11, 7, 6, databaseCallFinished={"outcome": "writeCompleted", "affectedRows": 1}),
            _event(12, 6, 2, flushFinished={"outcome": "completed"}),
            _event(13, 8, 2, releaseStarted={}),
            _event(14, 8, 2, releaseFinished={"cleanup": "returned"}),
            _event(15, 2, 1, transactionAttemptFinished={"outcome": "committed"}),
            _event(16, 1, None, transactionInvocationFinished={"outcome": "committed"}),
        ],
    )


def test_a_resolving_read_the_case_authors_no_golden_for_names_no_statement() -> None:
    """The one call beside `api-conformance` that omits its index.

    A keyed write is licensed by a value a read published, so the unit reads
    before it writes; `then.databaseCalls` counts that read and `then.statements`
    authors only the DML. The read therefore has no index to name, while the
    write it licensed still names the golden it ran.
    """
    case = _case(_lifecycle(_read_then_write_root()))
    case["then"]["databaseCalls"] = 2
    assert validate_execution(case) == []


def test_a_resolving_read_taking_the_index_its_write_owes_is_flagged() -> None:
    """The omission the read is entitled to is not one the write may borrow.

    Every golden statement here is DML some write call ran, so a record where
    the read carries index 0 and the write carries none names the whole space
    and still describes the wrong call running the authored statement.
    """
    root = _read_then_write_root(read_statement=0)
    del root["events"][9]["databaseCallStarted"]["statement"]
    case = _case(_lifecycle(root))
    case["then"]["databaseCalls"] = 2
    problems = validate_execution(case)
    assert any(
        "every golden DML statement is one a write call ran" in problem for problem in problems
    )
    assert any(
        "naming statement 0, which the case authors as DML" in problem for problem in problems
    )


def test_a_read_owning_a_dml_index_with_no_write_call_at_all_is_flagged() -> None:
    """Coverage is not ownership.

    The record here names the whole space in order and once each — the DML the
    case authored is index 0 and one read call names it — while the write call
    that ran that statement appears nowhere. Only the kind an index admits
    separates this from the record above it, which is why the two are checked
    apart.
    """
    root = _read_then_write_root(read_statement=0)
    del root["events"][8:12]
    _renumbered(root, released=6)
    problems = validate_execution(_case(_lifecycle(root)))
    assert problems == [
        "roots[0].events[5] is a read call naming statement 0, which the case authors as DML; a "
        "call names the statement IT ran, so an index belongs to a call of the kind its own "
        "statement is"
    ]


def test_a_write_owning_a_query_index_is_flagged() -> None:
    """The mirror of the read case: a golden SELECT is a statement a Read call
    issued, so a write call naming it describes a call the case never authored."""
    case = _case(_lifecycle(_write_root()))
    case["then"]["statements"] = [{"sql": {"postgres": "select id from px.account"}, "binds": []}]
    problems = validate_execution(case)
    assert any(
        "is a write call naming statement 0, which the case authors as a query" in problem
        for problem in problems
    )


def test_a_statement_whose_sql_names_no_kind_narrows_nothing() -> None:
    """A lead outside the DML/query vocabulary leaves the kind rule silent
    rather than reporting a problem that is really the reader's."""
    case = _case(_lifecycle(_write_root()))
    case["then"]["statements"] = [{"sql": {"postgres": "call refresh_account()"}, "binds": []}]
    assert validate_execution(case) == []


def _two_write_root(second_statement: int) -> dict[str, Any]:
    """One pre-commit flush putting two ordered writes on the wire."""
    return _root(
        "transaction-invocation",
        [
            _event(
                1,
                1,
                None,
                transactionInvocationStarted={
                    "invocation": "outer",
                    "concurrency": "locking",
                    "retry": _BUILT_IN_RETRY,
                },
            ),
            _event(2, 2, 1, transactionAttemptStarted={"edition": "account"}),
            _event(3, 3, 2, acquisitionStarted={"policy": "writer-only"}),
            _event(4, 3, 2, acquisitionFinished=_ACQUIRED),
            _event(5, 4, 2, flushStarted={"trigger": "pre-commit"}),
            _event(
                6,
                5,
                4,
                databaseCallStarted={"target": "Account", "kind": "write", "statement": 0},
            ),
            _event(7, 5, 4, databaseCallFinished={"outcome": "writeCompleted", "affectedRows": 1}),
            _event(
                8,
                6,
                4,
                databaseCallStarted={
                    "target": "Account",
                    "kind": "write",
                    "statement": second_statement,
                },
            ),
            _event(9, 6, 4, databaseCallFinished={"outcome": "writeCompleted", "affectedRows": 1}),
            _event(10, 4, 2, flushFinished={"outcome": "completed"}),
            _event(11, 7, 2, releaseStarted={}),
            _event(12, 7, 2, releaseFinished={"cleanup": "returned"}),
            _event(13, 2, 1, transactionAttemptFinished={"outcome": "committed"}),
            _event(14, 1, None, transactionInvocationFinished={"outcome": "committed"}),
        ],
    )


def test_a_stepwise_case_indexes_the_goldens_its_own_steps_author() -> None:
    """Goldens authored per scenario step are one flattened order, not none."""
    when = {
        "scenario": [
            {
                "write": {"mutation": "insert", "entity": "Account", "rows": [{"id": 9}]},
                "statements": [{"sql": {"postgres": "insert into px.account(id) values (?)"}}],
            },
            {
                "write": {"mutation": "insert", "entity": "Account", "rows": [{"id": 10}]},
                "statements": [{"sql": {"postgres": "insert into px.account(id) values (?)"}}],
            },
        ]
    }

    def stepwise(root: dict[str, Any]) -> dict[str, Any]:
        case = _case(_lifecycle(root), when=when, shape="scenario")
        del case["then"]["statements"]
        del case["then"]["tableState"]
        case["then"]["databaseCalls"] = 2
        return case

    assert validate_execution(stepwise(_two_write_root(1))) == []
    assert validate_execution(stepwise(_two_write_root(2)))


def test_a_record_naming_one_golden_twice_is_flagged() -> None:
    """Once each, in delivery order: two calls naming index 0 leave the second
    step's own statement named by nothing."""
    case = _case(_lifecycle(_two_write_root(0)))
    case["then"]["statements"].append(
        {"sql": {"postgres": "insert into px.account(id) values (?)"}, "binds": [10]}
    )
    case["then"]["databaseCalls"] = 2
    problems = validate_execution(case)
    assert any("once each" in problem for problem in problems)


# --- the sole count oracle ----------------------------------------------------


def test_a_record_disagreeing_with_the_case_database_calls_is_flagged() -> None:
    case = _case(_lifecycle(_write_root()))
    case["then"]["databaseCalls"] = 2
    problems = validate_execution(case)
    assert any("sole count oracle" in problem for problem in problems)


# --- the attempt history a terminal stream admits -----------------------------


def _retry_root(outcomes: list[dict[str, Any]], retries: int) -> dict[str, Any]:
    """One invocation with one attempt per entry of *outcomes*, each taking and
    giving a connection back and running nothing at all on it."""
    events = [
        _event(
            1,
            1,
            None,
            transactionInvocationStarted={
                "invocation": "outer",
                "concurrency": "locking",
                "retry": {**_BUILT_IN_RETRY, "maxRetries": retries},
            },
        )
    ]
    activity = 1
    attempts: list[int] = []
    for outcome in outcomes:
        activity += 1
        attempt = activity
        attempts.append(attempt)
        events.append(
            _event(len(events) + 1, attempt, 1, transactionAttemptStarted={"edition": "account"})
        )
        activity += 1
        events.append(
            _event(len(events) + 1, activity, attempt, acquisitionStarted={"policy": "writer-only"})
        )
        events.append(_event(len(events) + 1, activity, attempt, acquisitionFinished=_ACQUIRED))
        activity += 1
        events.append(_event(len(events) + 1, activity, attempt, releaseStarted={}))
        events.append(
            _event(len(events) + 1, activity, attempt, releaseFinished={"cleanup": "returned"})
        )
        events.append(_event(len(events) + 1, attempt, 1, transactionAttemptFinished=outcome))
    committed = outcomes[-1].get("outcome") == "committed"
    events.append(
        _event(
            len(events) + 1,
            1,
            None,
            transactionInvocationFinished=(
                {"outcome": "committed"}
                if committed
                else {"outcome": "failed", "attribution": "caused", "cause": attempts[-1]}
            ),
        )
    )
    return _root("transaction-invocation", events)


def _rolled(retry_eligible: bool) -> dict[str, Any]:
    return {
        "outcome": "rolledBack",
        "phase": "commit",
        "retryEligible": retry_eligible,
        "attribution": "direct",
    }


def _retry_case(root: dict[str, Any]) -> dict[str, Any]:
    """A case whose stream reaches the database not at all, so it authors no
    golden statement either: what these fixtures state is attempt history."""
    case = _case(_lifecycle(root))
    started = root["events"][0].get("transactionInvocationStarted", {})
    if "retry" in started:
        case["when"]["uow"] = {"retry": started["retry"]}
    case["then"]["databaseCalls"] = 0
    del case["then"]["statements"]
    return case


def test_the_observed_policy_must_be_the_whole_resolved_policy() -> None:
    case = read_corpus_yaml(next(_CASES.glob("m-auto-retry-012-*")))
    events = case["then"]["executionLifecycle"]["roots"][0]["events"]
    events[0]["transactionInvocationStarted"]["retry"]["retryDeadlocks"] = False
    assert any("retry policy" in problem for problem in validate_execution(case))


@pytest.mark.parametrize(
    "prefix", ["m-auto-retry-007", "m-auto-retry-020", "m-execution-lifecycle-016"]
)
def test_a_call_verdict_is_independent_of_the_remaining_budget(prefix: str) -> None:
    case = read_corpus_yaml(next(_CASES.glob(f"{prefix}-*")))
    lifecycle = case["then"]["executionLifecycle"]
    events = lifecycle["roots"][0]["events"]
    finish = next(
        e["transactionAttemptFinished"] for e in events if "transactionAttemptFinished" in e
    )
    finish["retryEligible"] = not finish["retryEligible"]
    assert any("retryEligible=" in problem for problem in validate_execution(case))
    envelope = {"emissions": [], "observations": case["then"]}
    assert any("retryEligible=" in problem for problem in validate_execution_observation(envelope))


def test_a_disabled_optimistic_conflict_cannot_be_classified_eligible() -> None:
    case = read_corpus_yaml(next(_CASES.glob("m-execution-lifecycle-004-*")))
    events = case["then"]["executionLifecycle"]["roots"][0]["events"]
    case["when"].setdefault("uow", {})["retry"] = {"retryOptimisticConflicts": False}
    events[0]["transactionInvocationStarted"]["retry"]["retryOptimisticConflicts"] = False
    assert any("retryEligible=False" in problem for problem in validate_execution(case))


def test_a_committed_attempt_followed_by_another_is_flagged() -> None:
    assert (
        validate_execution(_retry_case(_retry_root([_rolled(True), {"outcome": "committed"}], 1)))
        == []
    )
    assert validate_execution(
        _retry_case(_retry_root([{"outcome": "committed"}, _rolled(True)], 1))
    )


def test_a_non_retriable_failure_followed_by_another_attempt_is_flagged() -> None:
    assert validate_execution(
        _retry_case(_retry_root([_rolled(False), {"outcome": "committed"}], 1))
    )


def test_more_attempts_than_the_resolved_bound_allows_is_flagged() -> None:
    assert validate_execution(_retry_case(_retry_root([_rolled(True), _rolled(True)], 1))) == []
    assert validate_execution(_retry_case(_retry_root([_rolled(True), _rolled(True)], 0)))


def test_a_retry_eligible_final_rollback_with_budget_left_is_flagged() -> None:
    assert validate_execution(_retry_case(_retry_root([_rolled(True)], 0))) == []
    assert validate_execution(_retry_case(_retry_root([_rolled(True)], 1)))
    assert validate_execution(_retry_case(_retry_root([_rolled(False)], 10))) == []


def _rollback_failed() -> dict[str, Any]:
    return {
        "outcome": "rollbackFailed",
        "phase": "commit",
        "retryEligible": True,
        "attribution": "direct",
    }


def test_an_attempt_following_a_rollback_failure_is_flagged() -> None:
    """The one terminal outcome a remaining retry budget may not override."""
    problems = validate_execution(
        _retry_case(_retry_root([_rollback_failed(), {"outcome": "committed"}], 1))
    )
    assert any("never retries" in problem for problem in problems)


def test_a_final_rollback_failure_with_budget_left_is_accepted() -> None:
    """Its failure is retry-eligible and its budget is unspent, and it still ends
    the history: the connection it would re-execute on is the uncertain one."""
    assert validate_execution(_retry_case(_retry_root([_rollback_failed()], 10))) == []


def test_an_attempt_that_had_not_finished_when_the_next_one_started_is_flagged() -> None:
    root = _retry_root([_rolled(True), {"outcome": "committed"}], 1)
    events = root["events"]
    events[6], events[7] = events[7], events[6]
    for position, event in enumerate(events):
        event["sequence"] = position + 1
    problems = validate_execution(_retry_case(root))
    assert any(
        "one attempt of an invocation is running at a time" in problem for problem in problems
    )


def _beginless_root(outcome: dict[str, Any]) -> dict[str, Any]:
    """One invocation that opened no Transaction Attempt at all."""
    return _root(
        "transaction-invocation",
        [
            _event(
                1,
                1,
                None,
                transactionInvocationStarted={
                    "invocation": "outer",
                    "concurrency": "locking",
                    "retry": _BUILT_IN_RETRY,
                },
            ),
            _event(2, 1, None, transactionInvocationFinished=outcome),
        ],
    )


def _begin_failed_root() -> dict[str, Any]:
    """One invocation whose only attempt never opened its boundary.

    Its acquisition granted: an attempt takes a connection before its boundary
    is asked to begin, so a begin failure this attempt answers for `direct`ly is
    one the boundary raised on a connection the attempt is still holding.
    """
    return _root(
        "transaction-invocation",
        [
            _event(
                1,
                1,
                None,
                transactionInvocationStarted={
                    "invocation": "outer",
                    "concurrency": "locking",
                    "retry": _BUILT_IN_RETRY,
                },
            ),
            _event(2, 2, 1, transactionAttemptStarted={"edition": "account"}),
            _event(3, 3, 2, acquisitionStarted={"policy": "writer-only"}),
            _event(4, 3, 2, acquisitionFinished=_ACQUIRED),
            _event(5, 4, 2, releaseStarted={}),
            _event(6, 4, 2, releaseFinished={"cleanup": "returned"}),
            _event(
                7,
                2,
                1,
                transactionAttemptFinished={"outcome": "beginFailed", "attribution": "direct"},
            ),
            _event(
                8,
                1,
                None,
                transactionInvocationFinished={
                    "outcome": "failed",
                    "attribution": "caused",
                    "cause": 2,
                },
            ),
        ],
    )


def test_an_invocation_that_ran_no_attempt_is_flagged_whatever_it_reports() -> None:
    """Every finished outer invocation holds at least one attempt.

    An attempt adopts and starts before the boundary is asked to begin, so a
    begin failure is an attempt that finished `beginFailed` rather than the
    absence of one. Nothing else can catch an attemptless stream: the
    terminal-attempt rule compares the invocation with its last attempt, and a
    stream holding none has nothing to disagree with.
    """
    assert validate_execution(_retry_case(_begin_failed_root())) == []
    for outcome in ({"outcome": "failed", "attribution": "direct"}, {"outcome": "committed"}):
        problems = validate_execution(_retry_case(_beginless_root(outcome)))
        assert any("begin failure" in problem for problem in problems), outcome


def test_a_begin_failed_attempt_is_never_followed_by_another() -> None:
    """A boundary that never opened is terminal by rule, however retriable the
    error's own category: no callback ran that a re-execution could repeat."""
    root = _begin_failed_root()
    root["events"][7:7] = [
        _event(8, 5, 1, transactionAttemptStarted={"edition": "account"}),
        _event(9, 6, 5, acquisitionStarted={"policy": "writer-only"}),
        _event(10, 6, 5, acquisitionFinished=_ACQUIRED),
        _event(11, 7, 5, releaseStarted={}),
        _event(12, 7, 5, releaseFinished={"cleanup": "returned"}),
        _event(13, 5, 1, transactionAttemptFinished={"outcome": "committed"}),
    ]
    root["events"][-1] = _event(14, 1, None, transactionInvocationFinished={"outcome": "committed"})
    problems = validate_execution(_retry_case(root))
    assert any("never opened its boundary" in problem for problem in problems)


# --- the same relations over the adapter's observation ------------------------


def test_the_envelope_observation_is_walked_against_its_own_emissions() -> None:
    envelope = _run_envelope(_lifecycle(_write_root()))
    assert validate_execution_observation(envelope) == []

    envelope["emissions"] = []
    assert validate_execution_observation(envelope)


def test_an_observed_call_omitting_its_statement_beside_emissions_is_flagged() -> None:
    root = _write_root()
    del root["events"][5]["databaseCallStarted"]["statement"]
    assert validate_execution_observation(_run_envelope(_lifecycle(root)))


def test_an_observed_stream_disagreeing_with_the_observed_database_calls_is_flagged() -> None:
    envelope = _run_envelope(_lifecycle(_write_root()))
    envelope["observations"]["databaseCalls"] = 3
    assert validate_execution_observation(envelope)


def test_an_envelope_reporting_no_lifecycle_has_nothing_to_walk() -> None:
    envelope = _run_envelope(_lifecycle(_write_root()))
    del envelope["observations"]["executionLifecycle"]
    assert validate_execution_observation(envelope) == []


# --- the corpus itself --------------------------------------------------------


def test_every_authored_oracle_in_the_corpus_is_internally_consistent() -> None:
    """Every case authoring the oracle is named, so none stops authoring it unnoticed."""
    authored = []
    for case_path in sorted(_CASES.glob("**/*.y*ml")):
        case = read_corpus_yaml(case_path)
        if not isinstance(case, dict):  # pragma: no cover - corpus is a mapping per file
            continue
        then = case.get("then")
        if isinstance(then, dict) and "executionLifecycle" in then:
            authored.append(case_path.name)
        assert validate_execution(case) == [], case_path.name
    assert authored == [
        "m-auto-retry-006-every-attempt-opens-at-the-requested-level.yaml",
        "m-auto-retry-007-a-zero-retry-root-disables-the-loop.yaml",
        "m-auto-retry-009-a-root-level-stands-over-every-attempt.yaml",
        "m-auto-retry-010-an-explicit-level-overrides-the-root-level.yaml",
        "m-auto-retry-011-a-tuned-root-policy-governs-an-invocation-naming-none.yaml",
        "m-auto-retry-012-an-explicit-policy-replaces-a-tuned-root-policy-whole.yaml",
        "m-auto-retry-013-a-partial-backoff-takes-built-in-values-not-inherited-ones.yaml",
        "m-auto-retry-014-a-read-only-invocation-reports-its-tuned-policy.yaml",
        "m-auto-retry-015-a-join-naming-an-equal-policy-is-accepted.yaml",
        "m-auto-retry-016-a-join-differing-only-in-backoff-conflicts.yaml",
        "m-auto-retry-020-disabled-deadlock-reports-a-terminal-verdict.yaml",
        "m-auto-retry-022-a-join-differing-only-in-exclusion-policy-conflicts.yaml",
        "m-concurrency-009-conflict-auto-retry.yaml",
        "m-execution-001-an-invocation-naming-no-option-resolves-every-root-default.yaml",
        "m-execution-002-a-read-only-invocation-at-an-explicit-level-joins-read-only.yaml",
        "m-execution-005-an-access-mode-setup-failure-fails-the-attempt.yaml",
        "m-execution-lifecycle-001-standalone-read.yaml",
        "m-execution-lifecycle-002-pre-commit-batch.yaml",
        "m-execution-lifecycle-003-read-dependency.yaml",
        "m-execution-lifecycle-004-retry-then-commit.yaml",
        "m-execution-lifecycle-005-retry-exhaustion.yaml",
        "m-execution-lifecycle-006-joined-invocation.yaml",
        "m-execution-lifecycle-007-streamed-delivery.yaml",
        "m-execution-lifecycle-008-isolation-setup-failure-fails-the-attempt.yaml",
        "m-execution-lifecycle-009-acquisition-failure-fails-the-attempt.yaml",
        "m-execution-lifecycle-010-cleanup-after-commit-preserves-the-outcome.yaml",
        "m-execution-lifecycle-011-a-predicate-write-flushes-what-its-unit-buffered.yaml",
        "m-execution-lifecycle-012-a-shared-coverage-read-is-one-unindexed-call-of-its-flush-columns-layout.yaml",
        "m-execution-lifecycle-013-a-shared-coverage-read-is-one-unindexed-call-of-its-flush-document-layout.yaml",
        "m-execution-lifecycle-014-an-ordered-invocation-presents-effects-of-distinct-shapes-together.yaml",
        "m-execution-lifecycle-015-a-locking-target-write-acquires-its-row-in-a-read-serving-rows.yaml",
        "m-execution-lifecycle-016-lock-wait-timeout-is-terminal.yaml",
        "m-read-delivery-001-a-whole-result-read-delivers-every-selected-row-in-one-read.yaml",
        "m-unit-work-035-a-join-may-not-renegotiate-the-isolation-level.yaml",
        "m-unit-work-037-a-join-inherits-every-root-configured-option.yaml",
        "m-unit-work-038-a-join-is-held-to-the-outer-concurrency-not-the-roots.yaml",
        "m-unit-work-040-a-join-is-held-to-the-outer-bound-not-the-roots.yaml",
        "m-unit-work-041-a-join-is-held-to-the-outer-level-not-the-roots.yaml",
    ]


def test_only_a_key_reservation_s_acquisition_omits_its_policy() -> None:
    root = _write_root()
    root["events"][2] = _event(3, 3, 2, acquisitionStarted={})
    assert _valid_against("compatibility-case.schema.json", _case(_lifecycle(root)))
    assert any(
        "names no Read Policy" in problem for problem in validate_execution(_case(_lifecycle(root)))
    )
