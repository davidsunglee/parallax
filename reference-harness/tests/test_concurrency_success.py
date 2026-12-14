"""Unit tests for the `m-concurrency` behavioral concurrency-SUCCESS shape (DB-free).

The shape recognition, the `then.errorClass`-absent discriminator that keeps it
distinct from an error/concurrency case, the explicit per-step `kind`
discriminator (`read` / `write`) with its structural `expectRows` if/then, and the
runner's minimal `kind`-based structural guard are pinned here. The DB-coupled part
-- running two held sessions and asserting NO error + each read's `expectRows` on
its held session -- is exercised end-to-end against real Postgres + MariaDB by the
compatibility suite's `m-concurrency-051` case via `test_compatibility.py`.
"""

from __future__ import annotations

import json
from pathlib import Path
from typing import Any

import pytest
from jsonschema import Draft202012Validator

from reference_harness.case import Case, Model, complete_retry_policy
from reference_harness.case_assertions import CaseFailure
from reference_harness.case_runner import _assert_schema
from reference_harness.schemas import build_registry, load_schemas

_REPO_ROOT = Path(__file__).resolve().parents[2]
_SCHEMA_PATH = _REPO_ROOT / "core" / "schemas" / "compatibility-case.schema.json"
_REGISTRY = build_registry(load_schemas(_REPO_ROOT / "core"))

_SHARED_READ = {
    "postgres": (
        "select t0.id, t0.owner, t0.balance, t0.version "
        "from account t0 where t0.id = ? for share of t0"
    ),
    "mariadb": (
        "select t0.id, t0.owner, t0.balance, t0.version "
        "from account t0 where t0.id = ? lock in share mode"
    ),
}

_UPDATE = {
    "postgres": "update account set balance = ? where id = ?",
    "mariadb": "update account set balance = ? where id = ?",
}

_UNLOCKED_READ = {
    "postgres": "select t0.id from account t0",
    "mariadb": "select t0.id from account t0",
}


def _entry(sql: dict[str, str], binds: list[Any]) -> dict[str, Any]:
    """A single golden statement entry ({sql, binds}) for a concurrency step."""
    return {"sql": sql, "binds": binds}


def _case_validator() -> Draft202012Validator:
    return Draft202012Validator(json.loads(_SCHEMA_PATH.read_text()), registry=_REGISTRY)


def _concurrency_case(raw: dict) -> Case:
    descriptor = {"entity": {"name": "Account", "table": "account", "attributes": []}}
    model = Model(path=Path("account.yaml"), descriptor=descriptor)
    return Case(path=Path("m-concurrency-051-x.yaml"), raw=raw, model=model)


# --- shape recognition (the errorClass-absent discriminator) -----------------


def test_case_recognizes_concurrency_success_shape() -> None:
    # A concurrency choreography with NO errorClass is the concurrency-success
    # shape; it is NOT an error case (the two shapes are mutually exclusive).
    case = _concurrency_case(
        {
            "shape": "concurrencySuccess",
            "when": {
                "concurrency": {
                    "rounds": [
                        {
                            "A": {
                                "kind": "read",
                                "statements": [_entry(_SHARED_READ, [2])],
                                "expectRows": [{"id": 2}],
                            }
                        },
                        {
                            "B": {
                                "kind": "read",
                                "statements": [_entry(_SHARED_READ, [2])],
                                "expectRows": [{"id": 2}],
                            }
                        },
                    ]
                }
            },
        }
    )
    assert case.is_concurrency_success
    assert not case.is_error
    assert case.concurrency is not None


def test_error_concurrency_is_not_concurrency_success() -> None:
    # An error/concurrency case (m-concurrency-050) carries then.errorClass, so it stays an `error`
    # case and is NOT a concurrency-success case -- the discriminator that keeps the
    # root oneOf single-match. It carries NO `kind` (only the classified error is
    # asserted).
    case = _concurrency_case(
        {
            "shape": "error",
            "when": {
                "concurrency": {"rounds": [{"A": {"statements": [_entry(_SHARED_READ, [2])]}}]}
            },
            "then": {
                "errorClass": "lockWaitTimeout",
                "nativeCode": {"postgres": "55P03", "mariadb": 1205},
            },
        }
    )
    assert case.is_error
    assert not case.is_concurrency_success


# --- schema accept -----------------------------------------------------------


def test_schema_accepts_shared_reader_concurrency_success_case() -> None:
    # m-concurrency-051: both A and B take the shared read lock and BOTH succeed, each a kind: read
    # asserting its held-session rows. Validates against the concurrency-success oneOf
    # member (concurrency present, errorClass absent, every present step declaring kind).
    case = {
        "model": "models/account.yaml",
        "shape": "concurrencySuccess",
        "given": {"fixtures": True},
        "when": {
            "concurrency": {
                "rounds": [
                    {
                        "A": {
                            "kind": "read",
                            "statements": [_entry(_SHARED_READ, [2])],
                            "expectRows": [
                                {"id": 2, "owner": "Linus", "balance": 250.00, "version": 1}
                            ],
                        }
                    },
                    {
                        "B": {
                            "kind": "read",
                            "statements": [_entry(_SHARED_READ, [2])],
                            "expectRows": [
                                {"id": 2, "owner": "Linus", "balance": 250.00, "version": 1}
                            ],
                        }
                    },
                ]
            }
        },
        "tags": [
            "m-concurrency",
            "m-dialect",
            "read-lock",
            "concurrency",
            "shared-lock-compatible",
            "slice-example-1",
        ],
    }
    assert list(_case_validator().iter_errors(case)) == []


def test_schema_accepts_read_then_write_concurrency_success_case() -> None:
    # A read step carries expectRows; a write step carries none because it asserts
    # only that execution did not block or raise.
    case = {
        "model": "models/account.yaml",
        "shape": "concurrencySuccess",
        "given": {"fixtures": True},
        "when": {
            "concurrency": {
                "rounds": [
                    {
                        "A": {
                            "kind": "read",
                            "statements": [_entry(_UNLOCKED_READ, [])],
                            "expectRows": [{"id": 1}, {"id": 2}, {"id": 3}],
                        }
                    },
                    {"B": {"kind": "write", "statements": [_entry(_UPDATE, [999.00, 2])]}},
                ]
            }
        },
        "tags": [
            "m-concurrency",
            "m-dialect",
            "read-lock",
            "concurrency",
            "read-then-write",
            "slice-example-1",
        ],
    }
    assert list(_case_validator().iter_errors(case)) == []


# --- schema reject -----------------------------------------------------------


def test_schema_rejects_concurrency_with_error_class_but_no_native_code() -> None:
    # A concurrency case carrying errorClass MUST fully satisfy the error branch
    # (then.nativeCode required): it cannot fall back to the success branch,
    # whose `not: errorClass` guard it fails. Missing nativeCode ⇒ it
    # matches NEITHER branch ⇒ rejected.
    case = {
        "model": "models/account.yaml",
        "shape": "error",
        "when": {"concurrency": {"rounds": [{"A": {"statements": [_entry(_SHARED_READ, [2])]}}]}},
        "then": {"errorClass": "lockWaitTimeout"},
        "tags": ["m-concurrency", "m-dialect", "read-lock", "concurrency"],
    }
    assert list(_case_validator().iter_errors(case)), (
        "Schema should reject a concurrency case that carries errorClass but omits "
        "nativeCode (matches neither the error nor the success branch)"
    )


def test_schema_rejects_success_step_missing_kind() -> None:
    # The concurrency-success oneOf member requires `kind` on every present step
    # (rounds.items.properties.{A,B}.required: [kind]); a step that omits it matches
    # neither the success nor the error branch and is rejected.
    case = {
        "model": "models/account.yaml",
        "shape": "concurrencySuccess",
        "when": {
            "concurrency": {
                "rounds": [
                    {"A": {"statements": [_entry(_SHARED_READ, [2])], "expectRows": [{"id": 2}]}}
                ]
            }
        },
        "tags": ["m-concurrency", "read-lock", "concurrency"],
    }
    assert list(_case_validator().iter_errors(case)), (
        "Schema should reject a concurrency-success step that omits kind"
    )


def test_schema_rejects_read_step_missing_expect_rows() -> None:
    # The concurrencyStep if/then requires expectRows when kind is `read`; a read
    # step that omits it is rejected structurally (no verb sniffing needed).
    case = {
        "model": "models/account.yaml",
        "shape": "concurrencySuccess",
        "when": {
            "concurrency": {
                "rounds": [{"A": {"kind": "read", "statements": [_entry(_SHARED_READ, [2])]}}]
            }
        },
        "tags": ["m-concurrency", "read-lock", "concurrency"],
    }
    assert list(_case_validator().iter_errors(case)), (
        "Schema should reject a kind: read step that omits expectRows"
    )


def test_schema_rejects_write_step_with_expect_rows() -> None:
    # The concurrencyStep if/then FORBIDS expectRows when kind is `write` (a write
    # grades no rows); a write step that carries it is rejected structurally.
    case = {
        "model": "models/account.yaml",
        "shape": "concurrencySuccess",
        "when": {
            "concurrency": {
                "rounds": [
                    {
                        "A": {
                            "kind": "write",
                            "statements": [_entry(_UPDATE, [999.00, 2])],
                            "expectRows": [{"id": 2}],
                        }
                    }
                ]
            }
        },
        "tags": ["m-concurrency", "read-lock", "concurrency"],
    }
    assert list(_case_validator().iter_errors(case)), (
        "Schema should reject a kind: write step that carries expectRows"
    )


def test_schema_rejects_non_array_expect_rows() -> None:
    # concurrencyStep.expectRows is `{"type": "array"}`; a scalar is rejected (kind:
    # read makes it present, so the failure is specifically the type).
    case = {
        "model": "models/account.yaml",
        "shape": "concurrencySuccess",
        "when": {
            "concurrency": {
                "rounds": [
                    {
                        "A": {
                            "kind": "read",
                            "statements": [_entry(_SHARED_READ, [2])],
                            "expectRows": "nope",
                        }
                    }
                ]
            }
        },
        "tags": ["m-concurrency", "read-lock", "concurrency"],
    }
    assert list(_case_validator().iter_errors(case)), (
        "Schema should reject a non-array expectRows on a concurrency step"
    )


# --- runner structural guard -------------------------------------------------


def test_runner_assert_schema_raises_for_empty_concurrency_success_case() -> None:
    # _assert_schema must raise for a concurrency-success case whose rounds declare
    # no golden statement (an empty choreography has nothing to run).
    case = _concurrency_case(
        {
            "shape": "concurrencySuccess",
            "when": {"concurrency": {"rounds": [{"A": {"statements": []}}]}},
        }
    )
    with pytest.raises(CaseFailure, match="empty concurrency"):
        _assert_schema(case)


def test_runner_assert_schema_rejects_step_missing_kind() -> None:
    # A step that omits kind would mis-dispatch (the runner branches read-vs-write on
    # the explicit kind, no verb sniffing), so _assert_schema fails fast, naming the
    # offending /concurrency/rounds/{i}/{node} pointer.
    case = _concurrency_case(
        {
            "shape": "concurrencySuccess",
            "when": {
                "concurrency": {
                    "rounds": [
                        {
                            "A": {
                                "kind": "read",
                                "statements": [_entry(_SHARED_READ, [2])],
                                "expectRows": [{"id": 2}],
                            }
                        },
                        # round 1: a step that FORGOT kind -- must be rejected.
                        {
                            "B": {
                                "statements": [_entry(_SHARED_READ, [2])],
                                "expectRows": [{"id": 2}],
                            }
                        },
                    ]
                }
            },
        }
    )
    with pytest.raises(CaseFailure, match=r"/concurrency/rounds/1/B: a concurrency-success step"):
        _assert_schema(case)


def test_runner_assert_schema_rejects_read_step_missing_expect_rows() -> None:
    # Defense-in-depth over the schema if/then: a kind: read step that omits expectRows
    # would be graded against nothing, so _assert_schema fails fast on its pointer.
    case = _concurrency_case(
        {
            "shape": "concurrencySuccess",
            "when": {
                "concurrency": {
                    "rounds": [
                        {
                            "A": {
                                "kind": "read",
                                "statements": [_entry(_SHARED_READ, [2])],
                                "expectRows": [{"id": 2}],
                            }
                        },
                        # round 1: a read that FORGOT expectRows -- must be rejected.
                        {"B": {"kind": "read", "statements": [_entry(_SHARED_READ, [2])]}},
                    ]
                }
            },
        }
    )
    with pytest.raises(CaseFailure, match=r"/concurrency/rounds/1/B: a kind: read step"):
        _assert_schema(case)


def test_runner_assert_schema_allows_write_step_without_expect_rows() -> None:
    # A kind: read step declares expectRows and the round-2 kind: write UPDATE
    # omits it. The guard must not disturb the passing write step.
    case = _concurrency_case(
        {
            "shape": "concurrencySuccess",
            "when": {
                "concurrency": {
                    "rounds": [
                        {
                            "A": {
                                "kind": "read",
                                "statements": [_entry(_UNLOCKED_READ, [])],
                                "expectRows": [{"id": 1}, {"id": 2}, {"id": 3}],
                            }
                        },
                        {"B": {"kind": "write", "statements": [_entry(_UPDATE, [999.00, 2])]}},
                    ]
                }
            },
        }
    )
    _assert_schema(case)  # must not raise


# --- the declared level and the authored commit (m-db-port isolation) --------


def _serializable_error_case() -> dict[str, Any]:
    """The two-connection error shape declaring its level and authoring its commits."""
    return {
        "model": "models/error-cases.yaml",
        "shape": "error",
        "when": {
            "uow": {"isolation": "serializable"},
            "concurrency": {
                "rounds": [
                    {"A": {"statements": [_entry(_SHARED_READ, [2])]}},
                    {
                        "A": {"kind": "commit", "raises": True},
                        "B": {"kind": "commit", "raises": True},
                    },
                ]
            },
        },
        "then": {"errorClass": "deadlock", "nativeCode": {"postgres": "40001", "mariadb": 1213}},
        "tags": ["m-db-error", "isolation", "deadlock"],
    }


def test_schema_accepts_a_declared_isolation_beside_an_authored_commit() -> None:
    assert list(_case_validator().iter_errors(_serializable_error_case())) == []


def test_schema_accepts_a_commit_step_on_the_concurrency_success_shape() -> None:
    # `kind: commit` is legal on both shapes that carry `when.concurrency`; on the
    # success shape it is one more present step declaring its kind, and it grades
    # only that the commit did not raise.
    case = {
        "model": "models/account.yaml",
        "shape": "concurrencySuccess",
        "when": {
            "uow": {"isolation": "repeatable-read"},
            "concurrency": {
                "rounds": [
                    {
                        "A": {
                            "kind": "read",
                            "statements": [_entry(_SHARED_READ, [2])],
                            "expectRows": [{"id": 2}],
                        }
                    },
                    {"A": {"kind": "commit"}},
                ]
            },
        },
        "tags": ["m-concurrency", "isolation", "read-lock"],
    }
    assert list(_case_validator().iter_errors(case)) == []


def test_schema_rejects_a_commit_step_carrying_statements() -> None:
    # A commit performs the boundary and nothing else; authored SQL beside it would
    # leave the round's observed error unattributable to either.
    case = _serializable_error_case()
    case["when"]["concurrency"]["rounds"][1]["A"] = {
        "kind": "commit",
        "statements": [_entry(_UPDATE, [999.00, 2])],
    }
    assert list(_case_validator().iter_errors(case)), (
        "Schema should reject a kind: commit step that carries statements"
    )


def test_schema_rejects_a_statement_step_carrying_no_statements() -> None:
    # Dropping `statements` from the base def is what admits a commit step; every
    # other step still owes the golden SQL it runs.
    case = _serializable_error_case()
    case["when"]["concurrency"]["rounds"][0]["A"] = {"kind": "read", "expectRows": [{"id": 2}]}
    assert list(_case_validator().iter_errors(case)), (
        "Schema should reject a non-commit step that declares no statements"
    )


def test_schema_rejects_an_unknown_isolation_level() -> None:
    # The vocabulary is closed at three portable levels, so a case cannot name Read
    # Uncommitted or an engine's own level (m-db-port).
    case = _serializable_error_case()
    case["when"]["uow"]["isolation"] = "read-uncommitted"
    assert list(_case_validator().iter_errors(case)), (
        "Schema should reject an isolation level outside the portable vocabulary"
    )


def test_runner_assert_schema_rejects_a_step_after_a_nodes_commit() -> None:
    # A held session is one transaction opened once at the declared level; a step
    # after the commit would run in a second transaction the case never described,
    # so the pre-flight refuses it, naming the offending pointer.
    case = _concurrency_case(
        {
            "shape": "error",
            "when": {
                "uow": {"isolation": "serializable"},
                "concurrency": {
                    "rounds": [
                        {"A": {"kind": "commit"}},
                        {"A": {"statements": [_entry(_SHARED_READ, [2])]}},
                    ]
                },
            },
            "then": {"errorClass": "deadlock", "nativeCode": {"postgres": "40001"}},
        }
    )
    with pytest.raises(CaseFailure, match=r"/concurrency/rounds/1/A: node A already committed"):
        _assert_schema(case)


def test_runner_assert_schema_allows_a_commit_as_a_nodes_last_step() -> None:
    case = _concurrency_case(
        {
            "shape": "error",
            "when": {
                "uow": {"isolation": "serializable"},
                "concurrency": {
                    "rounds": [
                        {"A": {"statements": [_entry(_SHARED_READ, [2])]}},
                        {"A": {"kind": "commit", "raises": True}},
                    ]
                },
            },
            "then": {"errorClass": "deadlock", "nativeCode": {"postgres": "40001"}},
        }
    )
    _assert_schema(case)  # must not raise


# --- the resolved isolation a held session opens at (m-db-port root default) --


def test_a_declared_isolation_is_the_level_the_case_resolves() -> None:
    case = _concurrency_case(_serializable_error_case())
    assert case.isolation == "serializable"


def test_an_undeclared_isolation_resolves_to_the_roots_read_committed() -> None:
    # A transactional session stands in for a transaction a Database opens, and
    # that transaction requests a concrete level on every attempt: the case's
    # own, else the Database Root's built-in Read Committed — never the server's
    # configured default.
    raw = _serializable_error_case()
    del raw["when"]["uow"]
    case = _concurrency_case(raw)
    assert case.isolation == "read-committed"
    assert case.concurrency_mode == "optimistic"


def test_the_retired_retries_request_key_is_refused_by_the_schema() -> None:
    case = _serializable_error_case()
    case["when"]["uow"]["retries"] = 2
    assert list(_case_validator().iter_errors(case)), (
        "Schema should reject the retired `retries` request key; the spelling is `retry`"
    )


def test_the_schema_accepts_a_retry_policy_and_refuses_a_null_option() -> None:
    accepted = _serializable_error_case()
    accepted["when"]["uow"]["retry"] = {"maxRetries": 0}
    assert not list(_case_validator().iter_errors(accepted))
    for field in ("retry", "concurrency", "isolation"):
        refused = _serializable_error_case()
        refused["when"]["uow"][field] = None
        assert list(_case_validator().iter_errors(refused)), field


# --- the root's configured defaults (m-case-format *Root configuration*) ------


def test_a_root_level_is_the_level_an_unrequesting_case_resolves() -> None:
    # Explicit over root over built-in: a case naming no level of its own opens
    # its held sessions at the root's, and a case naming one opens at its own
    # whatever the root says.
    raw = _serializable_error_case()
    del raw["when"]["uow"]
    raw["given"] = {"databaseOptions": {"isolation": "repeatable-read", "concurrency": "locking"}}
    rooted = _concurrency_case(raw)
    assert rooted.database_options == {"isolation": "repeatable-read", "concurrency": "locking"}
    assert rooted.isolation == "repeatable-read"
    assert rooted.concurrency_mode == "locking"

    overriding = _concurrency_case(
        {**raw, "when": {**raw["when"], "uow": {"isolation": "serializable"}}}
    )
    assert overriding.isolation == "serializable"
    assert overriding.concurrency_mode == "locking"


def test_every_option_resolves_explicit_over_root_over_built_in() -> None:
    raw = _serializable_error_case()
    raw["when"]["uow"] = {"retry": {"maxRetries": 5}}
    raw["given"] = {"databaseOptions": {"retry": {"maxRetries": 2}, "concurrency": "locking"}}
    case = _concurrency_case(raw)
    assert case.resolved_option("retry") == {"maxRetries": 5}
    assert case.resolved_option("concurrency") == "locking"
    assert case.resolved_option("isolation") == "read-committed"
    # An authored `0` is a value, never an omission the root fills.
    zeroed = _concurrency_case(
        {**raw, "when": {**raw["when"], "uow": {"retry": {"maxRetries": 0}}}}
    )
    assert zeroed.retry_policy["maxRetries"] == 0


def test_a_policy_resolves_whole_and_fills_only_its_own_omitted_fields() -> None:
    raw = _serializable_error_case()
    raw["given"] = {
        "databaseOptions": {
            "retry": {
                "maxRetries": 3,
                "retryDeadlocks": False,
                "backoff": {"baseDelay": 0.002, "maxDelay": 0.05},
            }
        }
    }
    raw["when"]["uow"] = {"retry": {"retryTemporalConflicts": False, "backoff": {"maxDelay": 0.5}}}
    case = _concurrency_case(raw)
    assert case.retry_policy == {
        **complete_retry_policy({}),
        "retryTemporalConflicts": False,
        "backoff": {"baseDelay": 0.008, "maxDelay": 0.5},
    }


def test_an_unconfigured_case_has_no_root_and_resolves_the_built_ins() -> None:
    raw = _serializable_error_case()
    del raw["when"]["uow"]
    case = _concurrency_case(raw)
    assert case.database_options == {}
    assert case.retry_policy == complete_retry_policy({})
    assert case.concurrency_mode == "optimistic"
    assert case.isolation == "read-committed"
