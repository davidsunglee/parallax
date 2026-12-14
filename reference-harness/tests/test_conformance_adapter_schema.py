"""DB-free tests for the conformance-adapter output schema."""

from __future__ import annotations

import copy
from pathlib import Path

import pytest
from jsonschema import Draft202012Validator

from reference_harness.corpus_yaml import read_corpus_yaml
from reference_harness.schemas import load_json, registry_for, retrieving_registry, validator_for

_REPO_ROOT = Path(__file__).resolve().parents[2]
_COMPATIBILITY_ROOT = _REPO_ROOT / "core" / "compatibility"


def _validator() -> Draft202012Validator:
    schemas, registry = registry_for(_COMPATIBILITY_ROOT)
    return validator_for(schemas["conformance-adapter.schema.json"], registry)


def _valid_describe() -> dict:
    return {
        "schemaVersion": "1",
        "command": "describe",
        "status": "ok",
        "adapter": {
            "language": "reference",
            "name": "parallax-core",
            "version": "0.1.0",
        },
        "capabilities": {
            "modules": [
                "m-core",
                "m-descriptor",
                "m-predicate",
                "m-sql",
                "m-unit-work",
                "m-dialect",
                "m-conformance-adapter",
            ],
            "dialects": ["postgres"],
            "caseShapes": ["read", "writeSequence"],
            "caseTags": {"exclude": ["aggregate", "identity cache", "query cache"]},
            "commands": ["describe", "compile", "run"],
            "provisioning": "self-managed",
        },
    }


def _valid_run(observations: dict) -> dict:
    return {
        "schemaVersion": "1",
        "command": "run",
        "status": "ok",
        "adapter": {
            "language": "reference",
            "name": "parallax-core",
            "version": "0.1.0",
        },
        "case": "core/compatibility/cases/m-snapshot-read-016-edit-keeps-loaded-items.yaml",
        "profile": "pg-full",
        "dialect": "postgres",
        "caseShape": "scenario",
        "emissions": [],
        "observations": observations,
    }


# --- milestone-set graph observations ----------------------------------------


def test_run_accepts_ordered_milestone_set_graph_observations() -> None:
    observations = {
        "databaseCalls": 1,
        "graphs": [
            {
                "pin": {"transaction-time": "2024-01-01T00:00:00+00:00"},
                "graph": {"InvoiceLine": [{"id": 1000, "amount": 50.0}]},
            },
            {
                "pin": {"transaction-time": "2024-04-01T00:00:00+00:00"},
                "graph": {"InvoiceLine": [{"id": 1000, "amount": 75.0}]},
            },
        ],
    }

    assert list(_validator().iter_errors(_valid_run(observations))) == []


def test_run_rejects_milestone_set_graph_entry_without_graph() -> None:
    observations = {
        "databaseCalls": 1,
        "graphs": [
            {"pin": {"transaction-time": "2024-01-01T00:00:00+00:00"}},
        ],
    }

    assert list(_validator().iter_errors(_valid_run(observations)))


# --- paged read observations ---------------------------------------------------


@pytest.mark.parametrize("has_next", [True, False])
def test_run_accepts_a_pages_own_next_root_fact(has_next: bool) -> None:
    observations = {
        "databaseCalls": 1,
        "graph": {"Order": [{"id": 3}]},
        "page": {"hasNext": has_next},
    }

    assert list(_validator().iter_errors(_valid_run(observations))) == []


@pytest.mark.parametrize("calls", [0, 1])
def test_run_accepts_a_milestone_page_with_no_roots(calls: int) -> None:
    observations = {"databaseCalls": calls, "graphs": [], "page": {"hasNext": False}}
    run = {**_valid_run(observations), "caseShape": "read"}

    assert _validator().is_valid(run)


@pytest.mark.parametrize(
    "page",
    [{}, {"hasNext": "true"}, {"hasNext": None}, {"hasNext": True, "total": 4}],
    ids=["missing-fact", "string-fact", "null-fact", "extra-member"],
)
def test_run_rejects_a_malformed_page_observation(page: dict) -> None:
    observations = {"databaseCalls": 1, "graph": {"Order": []}, "page": page}

    assert list(_validator().iter_errors(_valid_run(observations)))


@pytest.mark.parametrize(("has_next", "valid"), [(True, True), ("true", False)])
def test_a_retrieving_registry_resolves_the_case_schema_a_run_reaches(
    has_next: object, valid: bool
) -> None:
    schemas = _REPO_ROOT / "core" / "schemas"
    validator = validator_for(
        load_json(schemas / "conformance-adapter.schema.json"), retrieving_registry(schemas)
    )
    observations = {"databaseCalls": 1, "graph": {"Order": []}, "page": {"hasNext": has_next}}

    assert validator.is_valid(_valid_run(observations)) is valid


# --- application lifecycle errors ---------------------------------------------


def test_run_accepts_application_lifecycle_errors() -> None:
    observations = {
        "databaseCalls": 1,
        "errors": [{"at": "/scenario/2", "errorClass": "transaction-time-pin-read-only"}],
    }
    assert list(_validator().iter_errors(_valid_run(observations))) == []


def test_run_still_valid_without_lifecycle_observations() -> None:
    # The errors key is optional/additive: an existing run output (databaseCalls plus
    # rows) stays valid unchanged.
    observations = {"databaseCalls": 1, "rows": [{"id": 1}]}
    assert list(_validator().iter_errors(_valid_run(observations))) == []


def test_run_refuses_an_identity_observation() -> None:
    # `sameObjectAs` has two graders and neither reads an adapter's report.
    observations = {
        "databaseCalls": 1,
        "identityChecks": [{"left": "/scenario/1", "right": "/scenario/0", "same": True}],
    }
    assert list(_validator().iter_errors(_valid_run(observations)))


@pytest.mark.parametrize(
    "error_class",
    [
        "transaction-time-pin-read-only",
        "write-value-not-stored",
        "write-value-already-stored",
        "write-value-foreign-lifecycle",
    ],
)
def test_run_accepts_every_application_lifecycle_error_class(error_class: str) -> None:
    # The `errors` observation's vocabulary is the case format's whole closed
    # `expectError` set: m-temporal-write's finite-pin refusal plus m-unit-work's
    # three write-value provenance refusals.
    observations = {
        "databaseCalls": 1,
        "errors": [{"at": "/scenario/2", "errorClass": error_class}],
    }
    assert list(_validator().iter_errors(_valid_run(observations))) == []


def test_run_rejects_unknown_error_class() -> None:
    observations = {
        "databaseCalls": 1,
        "errors": [{"at": "/scenario/2", "errorClass": "not-a-real-error"}],
    }
    assert list(_validator().iter_errors(_valid_run(observations)))


# --- error-shape run observations: errorClass + nativeCode --------------------


def test_run_accepts_error_classification_observations() -> None:
    # An error-shape run reports the neutral m-db-error category the trigger
    # classified to plus the preserved native witness (SQLSTATE string or errno
    # integer — both wire forms are legal).
    for native in ("23505", 1062):
        observations = {"databaseCalls": 2, "errorClass": "uniqueViolation", "nativeCode": native}
        assert list(_validator().iter_errors(_valid_run(observations))) == []


def test_run_rejects_application_lifecycle_class_in_error_classification() -> None:
    # The scalar pair carries the m-db-error taxonomy only; the application-
    # lifecycle vocabulary lives in the `errors` observation, not here.
    observations = {
        "databaseCalls": 1,
        "errorClass": "transaction-time-pin-read-only",
        "nativeCode": "23505",
    }
    assert list(_validator().iter_errors(_valid_run(observations)))


def test_run_rejects_unpaired_error_classification() -> None:
    # errorClass and nativeCode travel together (dependentRequired, both ways).
    for observations in (
        {"databaseCalls": 1, "errorClass": "deadlock"},
        {"databaseCalls": 1, "nativeCode": "40P01"},
    ):
        assert list(_validator().iter_errors(_valid_run(observations)))


@pytest.mark.parametrize("prefix", ["m-relationship-016", "m-relationship-017"])
def test_rejected_run_reports_only_its_refusal_without_sql(prefix: str) -> None:
    (path,) = (_COMPATIBILITY_ROOT / "cases").glob(f"{prefix}-*.yaml")
    observations = {"databaseCalls": 0, **read_corpus_yaml(path)["then"]}
    result = {**_valid_run(observations), "caseShape": "rejected"}
    validator = _validator()
    assert validator.is_valid(result)
    assert not validator.is_valid(_valid_run(observations))
    emission = {"casePointer": "", "sql": "select 1", "binds": []}
    assert not validator.is_valid({**result, "emissions": [emission]})
    for invalid in [
        {"databaseCalls": 0},
        {"databaseCalls": 0, "rejectedRule": 12345},
        {**observations, "databaseCalls": 1},
        {**observations, "rows": []},
    ]:
        assert not validator.is_valid({**result, "observations": invalid})


def test_multi_issue_observation_excludes_single_rules() -> None:
    (path,) = (_COMPATIBILITY_ROOT / "cases").glob("m-relationship-017-*.yaml")
    observations = {"databaseCalls": 0, **read_corpus_yaml(path)["then"]}
    observations["rejectedRule"] = "relationship-reverse-cycle"
    assert not _validator().is_valid({**_valid_run(observations), "caseShape": "rejected"})


def test_run_still_valid_without_rejected_rule_observation() -> None:
    # Additive/optional at the schema layer: an existing run output that never
    # claims the `rejected` shape stays valid unchanged.
    observations = {"databaseCalls": 1, "rows": [{"id": 1}]}
    assert list(_validator().iter_errors(_valid_run(observations))) == []


# --- per-step affected-row counts: stepAffectedRows ---------------------------


def test_run_accepts_each_predicate_write_steps_returned_count() -> None:
    observations = {
        "databaseCalls": 2,
        "stepAffectedRows": [
            {"at": "/scenario/1", "affectedRows": 3},
            {"at": "/scenario/2", "affectedRows": 0},
        ],
    }
    assert list(_validator().iter_errors(_valid_run(observations))) == []


@pytest.mark.parametrize(
    "entry",
    [
        {"at": "/scenario/1"},
        {"affectedRows": 1},
        {"at": "/scenario/1", "affectedRows": -1},
        {"at": "/scenario/1", "affectedRows": 1, "rows": []},
    ],
    ids=["no-count", "no-pointer", "a-negative-count", "an-extra-member"],
)
def test_run_rejects_a_malformed_step_count(entry: dict) -> None:
    observations = {"databaseCalls": 1, "stepAffectedRows": [entry]}
    assert list(_validator().iter_errors(_valid_run(observations)))


def test_describe_accepts_case_tag_claims() -> None:
    errors = list(_validator().iter_errors(_valid_describe()))
    assert errors == []


def test_case_tag_claims_must_have_include_or_exclude() -> None:
    describe = _valid_describe()
    describe["capabilities"]["caseTags"] = {}

    assert list(_validator().iter_errors(describe))


def test_case_tag_claims_reject_duplicate_tags() -> None:
    describe = _valid_describe()
    describe["capabilities"]["caseTags"] = {"exclude": ["aggregate", "aggregate"]}

    assert list(_validator().iter_errors(describe))


def test_describe_still_allows_omitting_case_tags_for_all_or_nothing_claims() -> None:
    describe = copy.deepcopy(_valid_describe())
    del describe["capabilities"]["caseTags"]

    errors = list(_validator().iter_errors(describe))
    assert errors == []


def test_describe_accepts_snapshot_module_claim() -> None:
    describe = copy.deepcopy(_valid_describe())
    describe["capabilities"]["modules"] = ["m-core", "m-unit-work", "m-snapshot-read"]

    errors = list(_validator().iter_errors(describe))
    assert errors == []


def test_describe_rejects_bare_snapshot_module_claim() -> None:
    describe = copy.deepcopy(_valid_describe())
    describe["capabilities"]["modules"] = ["m-core", "snapshot-read"]

    assert list(_validator().iter_errors(describe))
