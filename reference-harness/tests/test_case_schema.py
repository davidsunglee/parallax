"""DB-free fidelity tests for the grouped compatibility-case schema.

Pinned fixture documents against the new ``compatibility-case.schema.json``: a
minimal well-formed document for each supported shape is ACCEPTED, and a
curated set of malformed documents — the legacy flat layout, a mislabeled
``shape``, a plain-string ``sql`` at a golden location, an empty ``sql`` map, an
extra key inside a closed group, and ``binds`` authored outside a statement
entry — is REJECTED.

This fixture set is the regression gate for the grouped layout.
"""

from __future__ import annotations

import json
import shutil
from pathlib import Path
from typing import Any

import pytest
from jsonschema import Draft202012Validator

from reference_harness.case import load_model
from reference_harness.corpus_yaml import read_corpus_yaml
from reference_harness.inheritance import Family
from reference_harness.schema_validate import _check_object_query, validate_tree
from reference_harness.schemas import build_registry, load_schemas

_SCHEMA_PATH = (
    Path(__file__).resolve().parents[2] / "core" / "schemas" / "compatibility-case.schema.json"
)
_REGISTRY = build_registry(load_schemas(_SCHEMA_PATH.parents[1]))


def _validator() -> Draft202012Validator:
    return Draft202012Validator(
        json.loads(_SCHEMA_PATH.read_text(encoding="utf-8")), registry=_REGISTRY
    )


def test_subtype_selection_schema_is_registered_under_its_own_id() -> None:
    schemas = load_schemas(_SCHEMA_PATH.parents[1])
    subtype_selection = schemas["subtype-selection.schema.json"]
    assert subtype_selection["$id"].endswith("/subtype-selection.schema.json")


def test_predicate_schema_resolves_the_shared_subtype_selection_reference() -> None:
    predicate = load_schemas(_SCHEMA_PATH.parents[1])["predicate.schema.json"]
    validator = Draft202012Validator(predicate, registry=_REGISTRY)
    assert validator.is_valid({"narrow": {"to": ["Animal"], "operand": {"true": {}}}})


@pytest.mark.parametrize(
    "clause",
    [
        {"predicate": {"eq": {"path": "Cat.name", "value": "Rex"}}},
        {"orderBy": [{"attr": "Cat.name"}]},
    ],
)
def test_static_validation_rejects_sibling_references_after_result_narrowing(
    clause: dict[str, Any],
) -> None:
    core = _SCHEMA_PATH.parents[1]
    family = Family(load_model(core / "compatibility", "models/animal.yaml").entity_defs)
    query = {"target": "Animal", "narrowTo": ["Dog"], "predicate": {"true": {}}, **clause}
    errors: list[str] = []
    schema = load_schemas(core)["object-query.schema.json"]
    _check_object_query(query, schema, family, "query", errors, _REGISTRY)
    assert len(errors) == 1
    assert "subtype-attribute-outside-narrow-scope" in errors[0]


def _is_valid(doc: dict[str, Any]) -> bool:
    return next(_validator().iter_errors(doc), None) is None


# --- minimal well-formed documents, one per shape --------------------------


def _read_case() -> dict[str, Any]:
    return {
        "model": "models/orders.yaml",
        "tags": ["m-object-query"],
        "shape": "read",
        "when": {"objectQuery": {"target": "Order", "predicate": {"true": {}}}},
        "then": {
            "statements": [{"sql": {"postgres": "select t0.id from orders t0"}, "binds": []}],
            "rows": [{"id": 1}],
            "databaseCalls": 1,
        },
    }


def _write_sequence_case() -> dict[str, Any]:
    return {
        "model": "models/balance.yaml",
        "tags": ["m-temporal-write"],
        "shape": "writeSequence",
        "when": {
            "writeSequence": [
                {"mutation": "insert", "entity": "Balance", "rows": [{"id": 1, "acctNum": "A"}]}
            ]
        },
        "then": {
            "statements": [
                {"sql": {"postgres": "insert into balance(bal_id) values (?)"}, "binds": [1]}
            ],
            "tableState": {"px": {"balance": [{"bal_id": 1}]}},
        },
    }


def _scenario_case() -> dict[str, Any]:
    return {
        "model": "models/account.yaml",
        "tags": ["m-unit-work"],
        "shape": "scenario",
        "when": {
            "scenario": [
                {
                    "objectQuery": {
                        "target": "Account",
                        "predicate": {"eq": {"path": "Account.id", "value": 7}},
                    },
                    "databaseCalls": 1,
                    "statements": [
                        {
                            "sql": {"postgres": "select t0.id from account t0 where t0.id = ?"},
                            "binds": [7],
                        }
                    ],
                    "expectRows": [{"id": 7}],
                }
            ]
        },
        "then": {"databaseCalls": 1},
    }


def _settled_write_scenario_case() -> dict[str, Any]:
    """A scenario whose grouped BUFFERED KEYED write names the find it settles against.

    The `on` reference is legal on this form alone: a `uow`-grouped step, a single
    index, and a buffered keyed `write` — the only form carrying an instruction an
    observation can reach.
    """
    return {
        "model": "models/position.yaml",
        "tags": ["m-unit-work"],
        "shape": "scenario",
        "compileEligibility": {"mode": "run-only", "reason": "query-result-dependent"},
        "when": {
            "scenario": [
                {
                    "uow": "g",
                    "objectQuery": {
                        "target": "Position",
                        "predicate": {"eq": {"path": "Position.id", "value": 1}},
                    },
                    "databaseCalls": 1,
                    "statements": [
                        {
                            "sql": {"postgres": "select t0.pos_id from position t0"},
                            "binds": [1],
                        }
                    ],
                    "expectRows": [{"pos_id": 1}],
                },
                {
                    "uow": "g",
                    "write": [
                        {
                            "on": 0,
                            "mutation": "amend",
                            "entity": "Position",
                            "row": {"id": 1, "value": 150.00},
                            "validFrom": "2024-03-01T00:00:00+00:00",
                        }
                    ],
                    "databaseCalls": 1,
                    "statements": [
                        {"sql": {"postgres": "update position set out_z = ?"}, "binds": ["x"]}
                    ],
                },
            ]
        },
        "then": {"databaseCalls": 2},
    }


def _action_scenario_case() -> dict[str, Any]:
    """A scenario with lifecycle ACTION steps.

    Exercises the new action-step vocabulary end to end: `action` verbs, `on`,
    `path`, `set` (mutate-only), and `sameObjectAs` on an action step.
    """
    return {
        "model": "models/orders.yaml",
        "tags": ["m-read-planning", "m-snapshot-read"],
        "shape": "scenario",
        "when": {
            "scenario": [
                {
                    "objectQuery": {
                        "target": "Order",
                        "predicate": {"in": {"path": "Order.id", "values": [1, 2]}},
                        "includes": [{"segments": [{"rel": "Order.items"}]}],
                    },
                    "databaseCalls": 2,
                    "statements": [
                        {
                            "sql": {
                                "postgres": "select t0.id from orders t0 where t0.id in (?, ?)"
                            },
                            "binds": [1, 2],
                        },
                        {
                            "sql": {
                                "postgres": "select t0.id, t0.order_id from order_item t0 "
                                "where t0.order_id in (?, ?)"
                            },
                            "binds": [1, 2],
                        },
                    ],
                    "expectRows": [{"id": 1}, {"id": 2}],
                },
                {
                    "action": "access",
                    "on": 0,
                    "path": "items",
                    "databaseCalls": 0,
                    "expectRows": [{"id": 1}, {"id": 2}],
                },
                {
                    "action": "access",
                    "on": 0,
                    "path": "items",
                    "databaseCalls": 0,
                    "sameObjectAs": 1,
                },
                {
                    "action": "mutate",
                    "on": 0,
                    "set": {"name": "Ada2"},
                    "databaseCalls": 0,
                },
            ]
        },
        "then": {"databaseCalls": 2},
    }


def _action_expect_graph_case() -> dict[str, Any]:
    """An `access` step asserting the relationship contents its source read loaded.

    `expectGraph` is the step-level analogue of `then.graph`, keyed by the target
    Entity of the relationship the step's `path` navigates to.
    """
    doc = _action_scenario_case()
    doc["when"]["scenario"][2]["expectGraph"] = {
        "OrderItem": [{"id": 11, "orderId": 1}, {"id": 12, "orderId": 1}]
    }
    return doc


def _read_expect_graph_case() -> dict[str, Any]:
    """A grouped read step asserting the graph it materialized.

    The observable's other placement: keyed by the read's OWN target, each root
    carrying the relationship its Include Path populated. Inside a `uow` group
    those contents are what that transaction observes mid-flight, which is
    read-your-own-writes stated over a relationship.
    """
    return {
        "model": "models/orders.yaml",
        "tags": ["m-unit-work", "m-read-planning"],
        "shape": "scenario",
        "when": {
            "scenario": [
                {
                    "uow": "ryow",
                    "objectQuery": {
                        "target": "Order",
                        "predicate": {"eq": {"path": "Order.id", "value": 1}},
                        "includes": [{"segments": [{"rel": "Order.items"}]}],
                    },
                    "databaseCalls": 2,
                    "statements": [
                        {
                            "sql": {"postgres": "select t0.id from orders t0 where t0.id = ?"},
                            "binds": [1],
                        },
                        {
                            "sql": {
                                "postgres": "select t0.id, t0.order_id from order_item t0 "
                                "where t0.order_id in (?)"
                            },
                            "binds": [1],
                        },
                    ],
                    "expectGraph": {"Order": [{"id": 1, "items": [{"id": 11, "orderId": 1}]}]},
                }
            ]
        },
        "then": {"databaseCalls": 2},
    }


def _action_identity_error_case() -> dict[str, Any]:
    """A scenario exercising `differentObjectFrom` and `expectError`."""
    return {
        "model": "models/orders.yaml",
        "tags": ["m-snapshot-read"],
        "shape": "scenario",
        "when": {
            "scenario": [
                {
                    "objectQuery": {
                        "target": "Order",
                        "predicate": {"eq": {"path": "Order.id", "value": 1}},
                    },
                    "databaseCalls": 1,
                    "statements": [
                        {
                            "sql": {"postgres": "select t0.id from orders t0 where t0.id = ?"},
                            "binds": [1],
                        }
                    ],
                    "expectRows": [{"id": 1}],
                },
                {
                    "objectQuery": {
                        "target": "Order",
                        "predicate": {"eq": {"path": "Order.id", "value": 1}},
                    },
                    "databaseCalls": 1,
                    "statements": [
                        {
                            "sql": {"postgres": "select t0.id from orders t0 where t0.id = ?"},
                            "binds": [1],
                        }
                    ],
                },
                {
                    "action": "mutate",
                    "on": 0,
                    "set": {"name": "Ada2"},
                    "databaseCalls": 0,
                    "expectError": "transaction-time-pin-read-only",
                },
            ]
        },
        "then": {"databaseCalls": 2},
    }


def _write_value_scenario_case() -> dict[str, Any]:
    """A scenario of KEYED WRITE ACTION steps (m-case-format *Keyed write action
    steps*).

    Each step hands a keyed write verb a value whose provenance the sibling
    `value` states, names no `on`, carries no golden SQL, and declares
    `databaseCalls: 0` — so the whole scenario's declared total is legitimately 0,
    the one shape where that floor is relaxed.

    The three steps are the three shapes this grammar admits: a refused `update`,
    the one ACCEPTED write whose zero is honest (an `update` of a value no author
    changed materializes nothing), and a refused `insert` — the only `insert`
    there is here, since an accepted one would open a row.
    """
    return {
        "model": "models/account.yaml",
        "tags": ["m-unit-work"],
        "lane": "api-conformance",
        "shape": "scenario",
        "when": {
            "scenario": [
                {
                    "action": "amend",
                    "value": "unmanaged",
                    "databaseCalls": 0,
                    "expectError": "write-value-not-stored",
                },
                {"action": "amend", "value": "thisSource", "databaseCalls": 0},
                {
                    "action": "insert",
                    "value": "thisSource",
                    "databaseCalls": 0,
                    "expectError": "write-value-already-stored",
                },
            ]
        },
        "then": {"databaseCalls": 0},
    }


def _error_case() -> dict[str, Any]:
    stmt = {"sql": {"postgres": "insert into widget(id) values (?)"}, "binds": [1]}
    return {
        "model": "models/error-cases.yaml",
        "tags": ["m-db-error"],
        "shape": "error",
        "then": {
            "statements": [stmt, stmt],
            "errorClass": "uniqueViolation",
            "nativeCode": {"postgres": "23505", "mariadb": 1062},
        },
    }


def _error_concurrency_case() -> dict[str, Any]:
    """The two-connection error trigger: barrier-separated rounds on two held
    sessions, whose only assertion is the classified error.

    Its steps are the shape's two legal forms — a `kind`-less statement step and a
    `kind: commit` step ending that node's held transaction."""
    return {
        "model": "models/error-cases.yaml",
        "tags": ["m-db-error"],
        "shape": "error",
        "given": {"fixtures": True},
        "when": {
            "uow": {"isolation": "serializable"},
            "concurrency": {
                "rounds": [
                    {
                        "A": {
                            "raises": True,
                            "statements": [
                                {
                                    "sql": {"postgres": "update gauge set v = ? where id = ?"},
                                    "binds": [9, 1],
                                }
                            ],
                        },
                        "B": {"kind": "commit"},
                    }
                ]
            },
        },
        "then": {
            "errorClass": "deadlock",
            "nativeCode": {"postgres": "40001", "mariadb": 1213},
        },
    }


def _concurrency_success_case() -> dict[str, Any]:
    return {
        "model": "models/account.yaml",
        "tags": ["m-concurrency"],
        "shape": "concurrencySuccess",
        "given": {"fixtures": True},
        "when": {
            "concurrency": {
                "rounds": [
                    {
                        "A": {
                            "kind": "read",
                            "statements": [
                                {
                                    "sql": {
                                        "postgres": "select t0.id from account t0 where t0.id = ?"
                                    },
                                    "binds": [2],
                                }
                            ],
                            "expectRows": [{"id": 2}],
                        }
                    }
                ]
            }
        },
    }


def test_setup_binds_are_shared_across_dialects() -> None:
    case = _conflict_retry_case()
    entry = case["given"]["apply"][0]
    entry["sql"] = "update account set version = 2 where id = ?"
    entry["binds"] = [2]
    validator = _validator()
    assert validator.is_valid(case)
    entry["binds"] = {"postgres": [2], "mariadb": [2]}
    assert not validator.is_valid(case)


def _conflict_retry_case() -> dict[str, Any]:
    """The conflict RETRY form (`when.attempts`): each attempt asserts `affectedRows`.

    This pins the retry attempts def, whose per-attempt affected-row count carries the
    assertion-group name `affectedRows`, NOT the legacy `expectedAffectedRows`.
    """
    return {
        "model": "models/account.yaml",
        "tags": ["m-concurrency"],
        "shape": "conflict",
        "given": {"apply": [{"sql": "update account set version = 2 where id = 2"}]},
        "when": {
            "uow": {"concurrency": "optimistic"},
            "attempts": [
                {
                    "statements": [
                        {
                            "sql": {
                                "postgres": "update account set balance = ? "
                                "where id = ? and version = ?"
                            },
                            "binds": [250.0, 2, 1],
                        }
                    ],
                    "write": {"id": 2, "balance": 250.0, "observedVersion": 1},
                    "affectedRows": 0,
                },
                {
                    "statements": [
                        {
                            "sql": {
                                "postgres": "update account set balance = ? "
                                "where id = ? and version = ?"
                            },
                            "binds": [250.0, 2, 2],
                        }
                    ],
                    "write": {"id": 2, "balance": 250.0, "observedVersion": 2},
                    "affectedRows": 1,
                },
            ],
        },
        "then": {"tableState": {"px": {"account": [{"id": 2, "version": 3}]}}},
    }


def _boundary_case() -> dict[str, Any]:
    return {
        "model": "models/account.yaml",
        "tags": ["m-auto-retry"],
        "shape": "boundary",
        "lane": "api-conformance",
        "given": {"fault": "serialization-failure"},
        "when": {
            "uow": {"concurrency": "optimistic"},
            "boundary": [{"action": "read"}, {"action": "amend"}],
        },
        "then": {"outcome": "committed"},
    }


def _edit_case() -> dict[str, Any]:
    return {
        "model": "models/note.yaml",
        "tags": ["m-edit", "m-value-object"],
        "shape": "edit",
        "lane": "api-conformance",
        "when": {
            "edit": {
                "source": {
                    "origin": "constructed",
                    "value": {
                        "id": 1,
                        "title": "alpha",
                        "body": "first",
                        "tag": {"label": "a", "weight": 3},
                        "marks": [],
                    },
                    "path": "parallax.compatibility.Note.tag",
                },
                "set": {"weight": 1},
            }
        },
        "then": {
            "result": {"members": {"label": "a", "weight": 1}},
            "carry": {
                "auxiliary": {
                    "identity": "shared",
                    "binding": "independent",
                    "hooks": "none",
                },
                "derivedCache": {"value": "A", "evaluations": 1},
            },
            "source": {"unchanged": True},
        },
    }


def _rejected_query_case() -> dict[str, Any]:
    """A rejected case carrying an invalid QUERY and the violated rule."""
    return {
        "model": "models/customer.yaml",
        "tags": ["m-value-object"],
        "shape": "rejected",
        "when": {
            "objectQuery": {
                "target": "Customer",
                "predicate": {"eq": {"path": "Customer.contact.city", "value": "Oslo"}},
            }
        },
        "then": {"rejectedRule": "path-unknown-member"},
    }


def _rejected_case_declaring_zero_database_calls() -> dict[str, Any]:
    """A rejected case declaring the zero Database Calls it actually costs.

    The count a pre-SQL refusal can accurately state, which the property's own
    default of one — written for the shapes that reach the database — cannot."""
    doc = _rejected_query_case()
    doc["then"]["databaseCalls"] = 0
    return doc


def _rejected_write_case() -> dict[str, Any]:
    """A rejected case carrying an invalid WRITE input and the violated rule."""
    return {
        "model": "models/contact.yaml",
        "tags": ["m-value-object"],
        "shape": "rejected",
        "when": {"write": {"id": 1, "name": "Acme", "address": {"city": "Oslo"}}},
        "then": {"rejectedRule": "write-required-attribute-missing"},
    }


def _rejected_keyed_write_case() -> dict[str, Any]:
    """A rejected case whose `when.write` is a whole KEYED INSTRUCTION.

    The third `when.write` form: a singular `row` stating no revision names it, and
    the entity handle rides on the instruction rather than being resolved from the
    model.
    """
    return {
        "model": "models/position.yaml",
        "tags": ["m-unit-work"],
        "shape": "rejected",
        "when": {
            "write": {
                "mutation": "amend",
                "entity": "Position",
                "row": {"id": 1, "value": 150.00},
            }
        },
        "then": {"rejectedRule": "framework-owned-member-assigned"},
    }


def _rejected_target_write_case() -> dict[str, Any]:
    """A rejected case whose `when.write` is a whole TARGET INSTRUCTION.

    The fourth `when.write` form: a singular `row` names it, beside the revision
    the caller states, and the entity handle rides on the instruction.
    """
    return {
        "model": "models/read-only-inheritance.yaml",
        "tags": ["m-unit-work"],
        "shape": "rejected",
        "when": {
            "write": {
                "mutation": "amend",
                "entity": "Magazine",
                "row": {"id": 1, "title": "Spring issue"},
                "ifVersion": 1,
            }
        },
        "then": {"rejectedRule": "read-only-write-target"},
    }


def _rejected_predicate_replacement_case() -> dict[str, Any]:
    """A rejected predicate REPLACEMENT, which carries both `target` and `row`.

    Its `row` is the complete writable state beside the predicate's own target, so
    the input stays predicate-selected rather than reading as a target instruction.
    """
    return {
        "model": "models/scalars.yaml",
        "tags": ["m-unit-work"],
        "shape": "rejected",
        "when": {
            "write": {
                "mutation": "replace",
                "target": {"entity": "ScalarThing", "predicate": {"true": {}}},
                "row": {"f64": 1.0},
            }
        },
        "then": {"rejectedRule": "read-only-write-target"},
    }


def _rejected_keyed_write_nesting_a_row_member() -> dict[str, Any]:
    """A keyed instruction whose nested row names a domain member `row`.

    The reservation is positional: it holds only where a bare row stands in an
    instruction's place, so a row nested inside an instruction keeps the full
    member vocabulary.
    """
    doc = _rejected_keyed_write_case()
    doc["when"]["write"]["row"] = {"id": 1, "row": 3}
    return doc


def _graphs_read_case() -> dict[str, Any]:
    return {
        "model": "models/invoice.yaml",
        "tags": ["m-snapshot-read", "m-read-planning"],
        "shape": "read",
        "when": {
            "objectQuery": {
                "target": "InvoiceLine",
                "predicate": {"eq": {"path": "InvoiceLine.id", "value": 1000}},
                "temporal": {"transaction-time": {"history": {}}},
            },
        },
        "then": {
            "statements": [
                {
                    "sql": {
                        "postgres": "select t0.id, t0.in_z from invoice_line t0 where t0.id = ?"
                    },
                    "binds": [1000],
                }
            ],
            "graphs": [
                {
                    "pin": {"transaction-time": "2024-01-01T00:00:00+00:00"},
                    "graph": {"InvoiceLine": [{"id": 1000, "amount": 50.00}]},
                },
                {
                    "pin": {"transaction-time": "2024-04-01T00:00:00+00:00"},
                    "graph": {"InvoiceLine": [{"id": 1000, "amount": 75.00}]},
                },
            ],
            "databaseCalls": 1,
        },
    }


def _stored_data_issues_read_case() -> dict[str, Any]:
    """A read case carrying `then.storedDataIssues`.

    A result position whose stored state contradicted the model carries `null` in
    `then.graph`, and its diagnoses ride `then.storedDataIssues` — one
    `{ordinal, issues}` entry per invalid position, each issue naming its closed
    code, entity, member, and object key.
    """
    return {
        "model": "models/orders.yaml",
        "tags": ["m-snapshot-read", "m-read-planning"],
        "shape": "read",
        "when": {
            "objectQuery": {
                "target": "Order",
                "predicate": {"eq": {"path": "Order.id", "value": 1}},
                "includes": [{"segments": [{"rel": "Order.items"}, {"rel": "OrderItem.order"}]}],
            },
        },
        "then": {
            "statements": [
                {"sql": {"postgres": "select t0.id from orders t0 where t0.id = ?"}, "binds": [1]}
            ],
            "referenceSql": "select id from orders where id = 1",
            "graph": {"Order": [None]},
            "storedDataIssues": [
                {
                    "ordinal": 0,
                    "issues": [
                        {
                            "code": "stored-data-leaf-undecodable",
                            "entity": "parallax.compatibility.Order",
                            "member": "parallax.compatibility.Order.name",
                            "objectKey": {
                                "entity": "parallax.compatibility.Order",
                                "key": {"id": 1},
                            },
                        }
                    ],
                }
            ],
            "databaseCalls": 1,
        },
    }


def _provisioned_read_case() -> dict[str, Any]:
    """A read case provisioned through a second model it does not read through."""
    doc = _read_case()
    doc["given"] = {"provisioningModel": "models/orders.yaml"}
    return doc


def _statementless_read_case() -> dict[str, Any]:
    doc = _read_case()
    doc["then"] = {"statements": [], "rows": [], "databaseCalls": 0}
    return doc


def _streamed_statementless_read_case() -> dict[str, Any]:
    doc = _read_case()
    doc["when"]["stream"] = {"batchSize": 2}
    doc["then"] = {"statements": [], "graph": {"Order": []}, "databaseCalls": 0}
    return doc


def _streamed_milestone_graphs_case() -> dict[str, Any]:
    """A streamed milestone-set read: `when.stream` beside `then.graphs`.

    A milestone-set read is delivered one root at a time exactly as any other
    read is — its Continuation Order carries the milestone edge after the key —
    and its result is the same per-milestone partition its eager peer states.
    """
    doc = _streamed_read_case()
    doc["when"]["objectQuery"]["temporal"] = {"transaction-time": {"history": {}}}
    doc["then"].pop("graph")
    doc["then"]["graphs"] = [
        {
            "pin": {"transaction-time": "2024-01-01T00:00:00Z"},
            "graph": {"Order": [{"id": 1}]},
        }
    ]
    return doc


_PAGED_ORDERS = "select t0.id from orders t0 order by t0.id asc limit ? offset ?"


def _paged_read_case(**page: Any) -> dict[str, Any]:
    return {
        "model": "models/orders.yaml",
        "tags": ["m-read-delivery"],
        "shape": "read",
        "when": {
            "objectQuery": {"target": "Order", "predicate": {"true": {}}},
            "page": {"size": 2, "offset": 2, **page},
        },
        "then": {
            "statements": [
                {
                    "sql": {"postgres": _PAGED_ORDERS},
                    "binds": [3, 2],
                }
            ],
            "graph": {"Order": [{"id": 3}, {"id": 42}]},
            "page": {"hasNext": False},
            "databaseCalls": 1,
        },
    }


def _paged_milestone_graphs_case() -> dict[str, Any]:
    doc = _paged_read_case()
    doc["when"]["objectQuery"]["temporal"] = {"transaction-time": {"history": {}}}
    doc["then"].pop("graph")
    doc["then"]["graphs"] = [
        {
            "pin": {"transaction-time": "2024-01-01T00:00:00Z"},
            "graph": {"Order": [{"id": 1}]},
        }
    ]
    return doc


def _paged_past_its_limit_case() -> dict[str, Any]:
    """A page starting at its query's declared `limit`: no statement, no root, no next."""
    doc = _paged_read_case()
    doc["when"]["objectQuery"]["limit"] = 2
    doc["then"] = {
        "statements": [],
        "graph": {"Order": []},
        "page": {"hasNext": False},
        "databaseCalls": 0,
    }
    return doc


def _paged_scenario_step_case() -> dict[str, Any]:
    """A scenario whose grouped find is one page, and the write it licenses."""
    doc = _settled_write_scenario_case()
    doc["when"]["scenario"][0]["page"] = {"size": 1, "offset": 0}
    return doc


VALID_CASES = {
    "read": _read_case,
    "read-paged": _paged_read_case,
    "read-paged-graphs": _paged_milestone_graphs_case,
    "read-paging-past-its-limit": _paged_past_its_limit_case,
    "scenario-paged-step": _paged_scenario_step_case,
    "writeSequence": _write_sequence_case,
    "scenario": _scenario_case,
    "scenario-settled-write": _settled_write_scenario_case,
    "scenario-action": _action_scenario_case,
    "scenario-action-expect-graph": _action_expect_graph_case,
    "scenario-read-expect-graph": _read_expect_graph_case,
    "scenario-action-identity-error": _action_identity_error_case,
    "scenario-keyed-write-value": _write_value_scenario_case,
    "conflict-retry": _conflict_retry_case,
    "error": _error_case,
    "error-concurrency": _error_concurrency_case,
    "concurrencySuccess": _concurrency_success_case,
    "boundary": _boundary_case,
    "edit": _edit_case,
    "read-graphs": _graphs_read_case,
    "read-streamed-graphs": _streamed_milestone_graphs_case,
    "read-stored-data-issues": _stored_data_issues_read_case,
    "read-provisioned-through-another-model": _provisioned_read_case,
    "read-issuing-no-statement": _statementless_read_case,
    "read-streaming-no-statement": _streamed_statementless_read_case,
    "rejected-query": _rejected_query_case,
    "rejected-declaring-its-zero-cost": _rejected_case_declaring_zero_database_calls,
    "rejected-write": _rejected_write_case,
    "rejected-keyed-write": _rejected_keyed_write_case,
    "rejected-target-write": _rejected_target_write_case,
    "rejected-predicate-replacement": _rejected_predicate_replacement_case,
    "rejected-keyed-write-nesting-a-row-member": _rejected_keyed_write_nesting_a_row_member,
}


@pytest.mark.parametrize("shape", sorted(VALID_CASES))
def test_schema_accepts_minimal_case_for_every_shape(shape: str) -> None:
    doc = VALID_CASES[shape]()
    errors = list(_validator().iter_errors(doc))
    assert errors == [], f"{shape} case should validate, got: {[e.message for e in errors]}"


@pytest.mark.parametrize(
    "code",
    [
        "transaction-time-pin-read-only",
        "write-value-not-stored",
        "write-value-already-stored",
        "write-value-foreign-lifecycle",
    ],
)
def test_schema_accepts_every_expect_error_code(code: str) -> None:
    # The closed application-lifecycle vocabulary: m-temporal-write's finite-pin
    # refusal plus m-unit-work's three write-value provenance refusals. The
    # `action-unknown-expect-error` rejection fixture pins the other direction.
    doc = _action_identity_error_case()
    doc["when"]["scenario"][2]["expectError"] = code
    assert _is_valid(doc)


# --- value-object document whatever its keys --------------------------------
#
# Whether an object value is a value-object document or a type mismatch at a
# scalar Attribute is a MODEL-ROLE decision the model-agnostic schema cannot make,
# so the schema admits any object at a write-row field. These documents MUST
# validate as a value-object write row.


def _value_object_document_case(document: Any) -> dict[str, Any]:
    """A writeSequence insert whose `address` value object carries *document*.

    `address` is a top-level value object on the customer model, so its value is
    the WHOLE literal document bound as one atomic document bind, whatever keys it
    holds."""
    return {
        "model": "models/customer.yaml",
        "tags": ["m-value-object"],
        "shape": "writeSequence",
        "when": {
            "writeSequence": [
                {
                    "mutation": "insert",
                    "entity": "Customer",
                    "rows": [{"id": 1, "name": "Ada", "address": document}],
                }
            ]
        },
        "then": {
            "statements": [
                {
                    "sql": {"postgres": "insert into customer(id, name, address) values (?, ?, ?)"},
                    "binds": [1, "Ada", document],
                }
            ],
            "tableState": {"px": {"customer": [{"id": 1, "name": "Ada", "address": document}]}},
        },
    }


ONE_KEY_DOCUMENTS = {
    "computed": {"computed": "maxPlusOne"},
    "increment": {"increment": 1},
    "computed-plus-street": {"computed": "x", "street": "Main"},
}


@pytest.mark.parametrize("label", sorted(ONE_KEY_DOCUMENTS))
def test_schema_accepts_any_value_object_document(label: str) -> None:
    doc = _value_object_document_case(ONE_KEY_DOCUMENTS[label])
    errors = list(_validator().iter_errors(doc))
    assert errors == [], (
        f"value-object document {label!r} should validate as document "
        f"content, got: {[e.message for e in errors]}"
    )


# --- rejected malformed documents ------------------------------------------


def _legacy_layout() -> dict[str, Any]:
    """The pre-migration flat layout: no shape, positional goldenSql/binds."""
    return {
        "model": "models/orders.yaml",
        "tags": ["m-object-query"],
        "objectQuery": {"target": "Order", "predicate": {"true": {}}},
        "goldenSql": {"postgres": "select t0.id from orders t0"},
        "binds": [],
        "expectedRows": [{"id": 1}],
    }


def _mislabeled_shape() -> dict[str, Any]:
    """A well-formed writeSequence document mislabeled as a read."""
    doc = _write_sequence_case()
    doc["shape"] = "read"
    return doc


def _string_sql_at_golden_location() -> dict[str, Any]:
    """A golden statement whose sql is a plain string instead of a dialect map."""
    doc = _read_case()
    doc["then"]["statements"][0]["sql"] = "select t0.id from orders t0"
    return doc


def _empty_sql_map() -> dict[str, Any]:
    """A golden statement whose sql map declares no dialect."""
    doc = _read_case()
    doc["then"]["statements"][0]["sql"] = {}
    return doc


def _extra_key_in_closed_group() -> dict[str, Any]:
    """A stray legacy key inside the closed `then` group."""
    doc = _read_case()
    doc["then"]["expectedRows"] = [{"id": 1}]
    return doc


def _binds_outside_statement_entry() -> dict[str, Any]:
    """`binds` authored at the root instead of inside a statement entry."""
    doc = _read_case()
    doc["binds"] = [1]
    return doc


def _attempt_legacy_affected_rows() -> dict[str, Any]:
    """A retry attempt carrying the legacy `expectedAffectedRows` name (finding 1).

    The attempts def requires `affectedRows` and is closed, so the legacy
    `expected*` spelling is rejected two ways: `affectedRows` is now missing and
    `expectedAffectedRows` is an extra key. No legacy executable vocabulary may
    validate inside a migrated case body.
    """
    doc = _conflict_retry_case()
    attempt = doc["when"]["attempts"][0]
    attempt["expectedAffectedRows"] = attempt.pop("affectedRows")
    return doc


def _cross_shape_when_member() -> dict[str, Any]:
    """A read case carrying a stray cross-shape `when.boundary` block (finding 2).

    The read branch now constrains `when` to only that shape's members
    (`objectQuery` / `uow` / `equivalentEncodings`), so a
    mislabeled/mixed document that also carries an unrelated action member fails its
    shape branch and no other branch matches — the `oneOf` rejects it.
    """
    doc = _read_case()
    doc["when"]["boundary"] = [{"action": "read"}]
    return doc


def _read_missing_target() -> dict[str, Any]:
    """A read case whose query omits its own `target` (m-case-format Q1)."""
    doc = _read_case()
    del doc["when"]["objectQuery"]["target"]
    return doc


def _scenario_find_missing_query() -> dict[str, Any]:
    """A scenario read step carrying no `objectQuery` (Q1): the branch requires it."""
    doc = _scenario_case()
    del doc["when"]["scenario"][0]["objectQuery"]
    return doc


@pytest.mark.parametrize(
    "mutate",
    [
        pytest.param(
            lambda case: case["then"].update(rejectedRule="path-unknown-member"), id="both"
        ),
        pytest.param(lambda case: case.update(when=_rejected_query_case()["when"]), id="query"),
        pytest.param(
            lambda case: case["when"]["model"]["entities"][1].update(persistence="read-write"),
            id="invalid-descriptor",
        ),
        pytest.param(lambda case: case["then"]["rejectedIssues"].pop(), id="single"),
        pytest.param(
            lambda case: case["then"]["rejectedIssues"][0]["location"].update(
                attribute="billing.Payment.id"
            ),
            id="two-location-kinds",
        ),
        pytest.param(
            lambda case: case["then"]["rejectedIssues"][0].pop("related"), id="missing-related"
        ),
        pytest.param(
            lambda case: case["then"]["rejectedIssues"].append(case["then"]["rejectedIssues"][0]),
            id="repeated-issue",
        ),
    ],
)
def test_multi_issue_case_requires_an_exclusive_complete_model_diagnosis(mutate) -> None:
    (path,) = (_SCHEMA_PATH.parents[1] / "compatibility" / "cases").glob("m-pk-gen-027-*.yaml")
    case = read_corpus_yaml(path)
    validator = _validator()
    assert validator.is_valid(case)
    mutate(case)
    assert not validator.is_valid(case)


def _rejected_without_rule() -> dict[str, Any]:
    """A rejected case missing `then.rejectedRule`: the branch requires it."""
    doc = _rejected_query_case()
    del doc["then"]["rejectedRule"]
    return doc


def _rejected_unknown_rule() -> dict[str, Any]:
    """A rejected case naming a rule outside the closed vocabulary — the enum rejects it."""
    doc = _rejected_query_case()
    doc["then"]["rejectedRule"] = "not-a-real-rule"
    return doc


def _rejected_with_golden_statements() -> dict[str, Any]:
    """A rejected case carrying golden `then.statements` — disallowed (rejection is pre-SQL)."""
    doc = _rejected_query_case()
    doc["then"]["statements"] = [{"sql": {"postgres": "select t0.id from customer t0"}}]
    return doc


def _rejected_cross_shape_when_member() -> dict[str, Any]:
    """A rejected case carrying a stray `when.boundary` (its `when` allows only
    objectQuery/write)."""
    doc = _rejected_query_case()
    doc["when"]["boundary"] = [{"action": "read"}]
    return doc


def _rejected_both_query_and_write() -> dict[str, Any]:
    """A rejected case carrying BOTH `objectQuery` and `write`.

    A rejected case pins a SINGLE invalid input, so its `when` MUST carry EXACTLY ONE
    of objectQuery/write. The schema `oneOf` (each alternative requiring one member)
    matches BOTH alternatives when both are present, so `oneOf` fails — closing the
    gap the earlier `anyOf` (>= 1, not exactly 1) left open.
    """
    doc = _rejected_query_case()
    doc["when"]["write"] = {"id": 1, "name": "Acme", "address": {"city": "Oslo"}}
    return doc


def _rejected_neither_query_nor_write() -> dict[str, Any]:
    """A rejected case carrying NEITHER `objectQuery` nor `write`.

    An empty `when` matches no `oneOf` alternative, so the rejected branch fails and
    no other top-level branch matches (the `shape` const gates them) — the document
    is rejected.
    """
    doc = _rejected_query_case()
    del doc["when"]["objectQuery"]
    return doc


def _conflict_without_attempts() -> dict[str, Any]:
    doc = _conflict_retry_case()
    del doc["when"]["attempts"]
    return doc


def _conflict_with_a_when_write() -> dict[str, Any]:
    doc = _conflict_retry_case()
    doc["when"]["write"] = {"id": 2, "balance": 250.0, "observedVersion": 1}
    return doc


def _conflict_with_then_affected_rows() -> dict[str, Any]:
    doc = _conflict_retry_case()
    doc["then"]["affectedRows"] = 1
    return doc


def _conflict_with_top_level_statements() -> dict[str, Any]:
    doc = _conflict_retry_case()
    doc["then"]["statements"] = doc["when"]["attempts"][-1]["statements"]
    return doc


def _choreography_with_top_level_statements(doc: dict[str, Any]) -> dict[str, Any]:
    steps = doc["when"]["concurrency"]["rounds"][0]
    doc.setdefault("then", {})["statements"] = steps["A"]["statements"]
    return doc


def _error_choreography_with_top_level_statements() -> dict[str, Any]:
    return _choreography_with_top_level_statements(_error_concurrency_case())


def _concurrency_success_with_top_level_statements() -> dict[str, Any]:
    return _choreography_with_top_level_statements(_concurrency_success_case())


def _keyed_write_with_a_stray_member() -> dict[str, Any]:
    """A keyed instruction carrying a member its own definition does not declare.

    The witness that the keyed branch DECIDES the document rather than being
    shadowed by the row branch: `keyedWriteInstruction` is closed, so a stray member
    fails it — and, with `target` / `row` reserved from `$defs/bareWriteRow`, no
    other branch admits the document either. Drop that reservation and every
    instruction is also a row, so this document validates and the keyed branch
    adds no validity at all.
    """
    doc = _rejected_keyed_write_case()
    doc["when"]["write"]["bogus"] = 1
    return doc


def _rejected_write_array() -> dict[str, Any]:
    """A rejected case whose `when.write` is an ARRAY of rows.

    Every `when.write` form is an object whose members say which one it is, so an
    array, which carries no member to dispatch on, matches none of them.
    """
    doc = _rejected_write_case()
    doc["when"]["write"] = [{"id": 1, "name": "Acme", "address": {"city": "Oslo"}}]
    return doc


def _bare_write_row_naming_target() -> dict[str, Any]:
    """A bare neutral write row whose entity declares a value object `target`.

    One reserved discriminator: `target` names the predicate-selected
    instruction, so a row may not author one.
    """
    doc = _rejected_write_case()
    doc["when"]["write"] = {"id": 1, "target": {"kind": "x"}}
    return doc


def _bare_write_row_naming_row() -> dict[str, Any]:
    """A bare neutral write row whose entity declares a member `row`.

    The other reserved discriminator: a singular `row` names a keyed or target
    instruction, so a bare row may not author one.
    """
    doc = _rejected_write_case()
    doc["when"]["write"] = {"id": 1, "row": 1}
    return doc


def _target_write_with_a_stray_member() -> dict[str, Any]:
    """A target instruction carrying a member the canonical definition lacks.

    The canonical `targetWriteInstruction` is closed and `row` is reserved from the
    bare row, so no branch admits the document.
    """
    doc = _rejected_target_write_case()
    doc["when"]["write"]["at"] = "2024-01-01T00:00:00Z"
    return doc


def _rejected_write_mixing_rows_and_row() -> dict[str, Any]:
    """A keyed instruction also carrying a plural `rows` list."""
    doc = _rejected_keyed_write_case()
    doc["when"]["write"]["rows"] = [{"id": 1}]
    return doc


def _rejected_write_mixing_target_and_rows() -> dict[str, Any]:
    """A predicate-selected instruction also carrying a plural `rows` list."""
    doc = _rejected_predicate_replacement_case()
    doc["when"]["write"]["rows"] = [{"id": 1}]
    return doc


def _write_sequence_keyed_step_carrying_row() -> dict[str, Any]:
    """A keyed writeSequence step also carrying a target step's `row`."""
    doc = _write_sequence_case()
    doc["when"]["writeSequence"][0] |= {"mutation": "amend", "row": {"id": 2}}
    return doc


def _write_sequence_target_step_carrying_rows() -> dict[str, Any]:
    """A target writeSequence step also carrying a keyed step's `rows`."""
    doc = _write_sequence_keyed_step_carrying_row()
    doc["when"]["writeSequence"][0]["ifVersion"] = 1
    return doc


def _settled_write_ungrouped() -> dict[str, Any]:
    """A write step naming a source find without declaring a `uow` group.

    Evidence is transaction-scoped: an ungrouped write shares a unit of work with
    no find, so there is no observation for the reference to reach.
    """
    doc = _settled_write_scenario_case()
    del doc["when"]["scenario"][1]["uow"]
    return doc


def _settled_write_on_array() -> dict[str, Any]:
    """A write step naming a SET of source finds.

    A keyed write settles against the one milestone the value it was handed came
    from, so a set of sources names no single one — the array `on` stays the
    action step's spelling alone.
    """
    doc = _settled_write_scenario_case()
    doc["when"]["scenario"][1]["write"][0]["on"] = [0]
    return doc


def _settled_write_legacy_string() -> dict[str, Any]:
    """A LEGACY STRING write step naming a source find.

    The label carries no instruction, so nothing in that step can consume the
    observation the reference names.
    """
    doc = _settled_write_scenario_case()
    doc["when"]["scenario"][1]["write"] = "correct the position"
    doc["when"]["scenario"][1]["on"] = 0
    return doc


def _settled_write_predicate_selected() -> dict[str, Any]:
    """A PREDICATE-SELECTED write step naming a source find.

    A predicate-selected write selects its own rows by predicate; it consumes no
    single milestone a find handed over, so the reference names evidence nothing
    reads.
    """
    doc = _settled_write_scenario_case()
    doc["when"]["scenario"][1]["write"] = {
        "mutation": "amend",
        "target": {
            "entity": "Position",
            "predicate": {"eq": {"path": "Position.id", "value": 1}},
        },
        "assignments": [{"attr": "Position.value", "value": 150.00}],
    }
    doc["when"]["scenario"][1]["on"] = 0
    return doc


def _action_unknown_verb() -> dict[str, Any]:
    """An action step naming a verb outside the closed enum."""
    doc = _action_scenario_case()
    doc["when"]["scenario"][1]["action"] = "teleport"
    return doc


def _action_stray_key() -> dict[str, Any]:
    """An action step carrying a stray key — the step is `additionalProperties: false`."""
    doc = _action_scenario_case()
    doc["when"]["scenario"][1]["bogus"] = True
    return doc


def _action_unknown_expect_error() -> dict[str, Any]:
    """An action step naming an `expectError` outside the closed enum."""
    doc = _action_identity_error_case()
    doc["when"]["scenario"][2]["expectError"] = "not-a-real-error"
    return doc


def _action_same_and_different_object() -> dict[str, Any]:
    """A retired identity observable is outside the closed step vocabulary."""
    doc = _action_scenario_case()
    doc["when"]["scenario"][2]["differentObjectFrom"] = 1
    return doc


def _action_set_on_non_mutate() -> dict[str, Any]:
    """An access cannot carry assignments."""
    doc = _action_scenario_case()
    doc["when"]["scenario"][1]["set"] = {"name": "x"}
    return doc


def _action_object_verb_missing_on() -> dict[str, Any]:
    """Snapshot access requires the materializing source index."""
    doc = _action_scenario_case()
    del doc["when"]["scenario"][1]["on"]
    return doc


def _action_on_duplicate_index() -> dict[str, Any]:
    """Snapshot actions reject array-valued source indices."""
    doc = _action_identity_error_case()
    doc["when"]["scenario"][2]["on"] = [0, 0]
    return doc


def _expect_graph_on_an_includeless_read_step() -> dict[str, Any]:
    """`expectGraph` on a read step declaring no `objectQuery.includes`.

    The read placement states the relationships that read materialized, and a
    read declaring no Include Path materializes none — its roots are what
    `expectRows` already states.
    """
    doc = _action_scenario_case()
    step = doc["when"]["scenario"][0]
    del step["expectRows"]
    del step["objectQuery"]["includes"]
    step["expectGraph"] = {"Order": [{"id": 1}, {"id": 2}]}
    return doc


def _expect_graph_on_a_write_step() -> dict[str, Any]:
    """`expectGraph` on a write step, which navigates no relationship at all."""
    doc = _settled_write_scenario_case()
    doc["when"]["scenario"][1]["expectGraph"] = {"Position": [{"pos_id": 1}]}
    return doc


def _expect_graph_on_a_non_access_action() -> dict[str, Any]:
    """A mutate derives a value rather than navigating relationship contents."""
    doc = _action_scenario_case()
    doc["when"]["scenario"][1]["action"] = "mutate"
    doc["when"]["scenario"][1]["expectGraph"] = {"OrderItem": [{"id": 11}]}
    return doc


def _expect_graph_on_a_multi_source_access() -> dict[str, Any]:
    """`expectGraph` on an access naming the `on` ARRAY form.

    Snapshot access names exactly one earlier materialization.
    """
    doc = _action_expect_graph_case()
    doc["when"]["scenario"][2]["on"] = [0]
    return doc


def _expect_graph_without_a_navigated_path() -> dict[str, Any]:
    """`expectGraph` on an access naming no `path`.

    Snapshot access names the loaded relationship it navigates.
    """
    doc = _action_expect_graph_case()
    del doc["when"]["scenario"][2]["path"]
    return doc


def _expect_graph_beside_expect_rows() -> dict[str, Any]:
    """One step declaring BOTH `expectRows` and `expectGraph`.

    `expectRows` states the step's own source rows and `expectGraph` the contents
    of the relationship it navigated TO, so the two describe different entities.
    """
    doc = _action_expect_graph_case()
    doc["when"]["scenario"][2]["expectRows"] = [{"id": 1}]
    return doc


def _expect_graph_stating_no_entity() -> dict[str, Any]:
    """`expectGraph` as an EMPTY map.

    An empty to-many view is authored as the path's target entity keyed to an
    empty list — the contents a loaded relationship answered — not as a graph
    naming no entity, which would state nothing and pass against anything.
    """
    doc = _action_expect_graph_case()
    doc["when"]["scenario"][2]["expectGraph"] = {}
    return doc


@pytest.mark.parametrize(
    ("first", "second"), [("rows", "graph"), ("rows", "graphs"), ("graph", "graphs")]
)
def test_a_read_cannot_declare_competing_results(first: str, second: str) -> None:
    doc = _graphs_read_case()
    results = {"rows": [], "graph": {"InvoiceLine": []}, "graphs": doc["then"].pop("graphs")}
    doc["then"][first] = results[first]
    assert _is_valid(doc)
    doc["then"][second] = results[second]
    assert not _is_valid(doc)


def _graphs_entry_missing_pin() -> dict[str, Any]:
    """A `then.graphs` entry missing `pin` — the entry requires it.

    Each per-milestone graph MUST declare the edge coordinate it is pinned at, so an
    entry carrying only `graph` is rejected."""
    doc = _graphs_read_case()
    del doc["then"]["graphs"][0]["pin"]
    return doc


def _graphs_entry_stray_key() -> dict[str, Any]:
    """A `then.graphs` entry with a stray key — the entry is `additionalProperties: false`."""
    doc = _graphs_read_case()
    doc["then"]["graphs"][0]["bogus"] = True
    return doc


def _stored_data_record_stating_hydration() -> dict[str, Any]:
    """A `then.storedDataIssues` entry stating whether its position hydrated.

    A classified position publishes no value, so there is nothing for such a key
    to distinguish."""
    doc = _stored_data_issues_read_case()
    doc["then"]["storedDataIssues"][0]["hydrated"] = True
    return doc


def _stored_data_issue_unknown_code() -> dict[str, Any]:
    """A `then.storedDataIssues` diagnosis outside the closed code vocabulary.

    The stored-data codes are a closed set (`m-snapshot-read`); a code no seam can
    ever publish would assert an outcome no implementation could produce."""
    doc = _stored_data_issues_read_case()
    doc["then"]["storedDataIssues"][0]["issues"][0]["code"] = "stored-data-made-up"
    return doc


def _write_value_step_with_golden_statements() -> dict[str, Any]:
    """A keyed write action step listing golden SQL.

    Such a step carries NONE: a refusal stops the verb before it buffers
    anything, and the only acceptance this shape admits buffers nothing either,
    so any `statements` there claims an emission the step cannot have."""
    doc = _write_value_scenario_case()
    doc["when"]["scenario"][0]["statements"] = [
        {"sql": {"postgres": "update account set balance = ? where id = ?"}, "binds": [1, 2]}
    ]
    return doc


def _write_value_step_costing_a_database_call() -> dict[str, Any]:
    """A keyed write action step declaring a nonzero `databaseCalls`.

    The step's whole observable is which verb accepted the value, so it costs
    zero Database Calls by construction."""
    doc = _write_value_scenario_case()
    doc["when"]["scenario"][0]["databaseCalls"] = 1
    return doc


def _write_value_step_accepting_an_insert() -> dict[str, Any]:
    """A keyed write action step declaring an ACCEPTED `insert`.

    An accepted `insert` opens a row: the verb buffers a write the committing
    unit of work flushes, so the step emits DML while its `databaseCalls: 0` denies
    it — and no executor could catch the contradiction, since the suite that runs
    this lane asserts no golden SQL and grades the declared zero as the absence of
    exactly the durable effect the acceptance produces. The only accepted keyed
    write this shape carries is the `update` of a value no author changed."""
    doc = _write_value_scenario_case()
    doc["when"]["scenario"][2] = {"action": "insert", "value": "unmanaged", "databaseCalls": 0}
    return doc


def _write_value_scenario_on_the_harness_lane() -> dict[str, Any]:
    """A keyed-write-value scenario declaring `lane: harness`.

    The wire harness holds no client value to hand a verb, so it can neither
    arrange the step's provenance nor execute the step — and a scenario is one
    ordered execution rather than a set of steps to divide between executors, so
    the whole case is `api-conformance` or it is gradeable by nobody."""
    doc = _write_value_scenario_case()
    doc["lane"] = "harness"
    return doc


def _write_value_scenario_without_a_lane() -> dict[str, Any]:
    """A keyed-write-value scenario declaring no lane at all.

    The lane default is `harness`, which this case cannot be, so the routing is
    REQUIRED here rather than left to a default that would misroute it."""
    doc = _write_value_scenario_case()
    del doc["lane"]
    return doc


def _write_value_scenario_mixing_another_step() -> dict[str, Any]:
    """A keyed-write-value scenario carrying a find step beside its keyed steps.

    The case is api-conformance throughout, so the API Conformance Suite is its
    only executor — and that suite asserts no golden SQL, while a scenario
    asserts no `then.tableState`. The neighbour's oracle is therefore gradeable
    by nobody, which is why the mixture is refused here rather than left to an
    executor to discover."""
    doc = _write_value_scenario_case()
    doc["when"]["scenario"].append(
        {
            "objectQuery": {
                "target": "parallax.compatibility.Account",
                "predicate": {"eq": {"path": "parallax.compatibility.Account.id", "value": 2}},
            },
            "databaseCalls": 1,
            "statements": [
                {
                    "sql": {"postgres": "select t0.id from account t0 where t0.id = ?"},
                    "binds": [2],
                }
            ],
        }
    )
    doc["then"]["databaseCalls"] = 1
    return doc


def _read_case_with_zero_database_calls() -> dict[str, Any]:
    """A read case declaring `then.databaseCalls: 0`.

    Zero is legal only for the two shapes that can cost nothing — a scenario
    whose steps all cost none, and a pre-SQL `rejected` refusal; a read executes
    the golden SQL it asserts, so an all-zero total is impossible and is refused
    here rather than in a later harness check."""
    doc = _read_case()
    doc["then"]["databaseCalls"] = 0
    return doc


def _rejected_case_costing_a_database_call() -> dict[str, Any]:
    """A rejected case declaring `then.databaseCalls: 1`.

    A rejected case's input is refused before any statement is composed, so one
    Database Call is not merely unasserted but impossible."""
    doc = _rejected_query_case()
    doc["then"]["databaseCalls"] = 1
    return doc


def _streamed_read_case(**stream: Any) -> dict[str, Any]:
    return {
        "model": "models/orders.yaml",
        "tags": ["m-snapshot-read"],
        "shape": "read",
        "compileEligibility": {"mode": "run-only", "reason": "query-result-dependent"},
        "when": {
            "objectQuery": {"target": "Order", "predicate": {"true": {}}},
            "stream": {"batchSize": 2, **stream},
        },
        "then": {
            "statements": [
                {
                    "sql": {"postgres": "select t0.id from orders t0 order by t0.id asc limit ?"},
                    "binds": [2],
                }
            ],
            "graph": {"Order": [{"id": 1}]},
            "databaseCalls": 1,
        },
    }


def test_schema_accepts_a_streamed_read_case() -> None:
    assert _is_valid(_streamed_read_case())


def test_a_deep_fetch_requires_a_root_reference_exactly_when_it_issues_sql() -> None:
    case = _streamed_read_case()
    assert _is_valid(case)
    case["when"]["objectQuery"]["includes"] = [{"segments": [{"rel": "Order.items"}]}]
    assert not _is_valid(case)
    case["then"]["referenceSql"] = "select id from orders"
    assert _is_valid(case)
    case["then"] = {"statements": [], "graph": {"Order": []}, "databaseCalls": 0}
    assert _is_valid(case)


def _corruption() -> dict[str, Any]:
    return {"entity": "Order", "key": 1, "member": ["profile", "city"], "value": 7}


def test_schema_accepts_a_read_case_corrupting_its_stored_state() -> None:
    doc = _read_case()
    doc["given"] = {"corrupt": [_corruption()]}
    assert _is_valid(doc)


def _corrupt_on_a_write_sequence() -> dict[str, Any]:
    # Only a read lane applies `given.corrupt`, so every other shape declaring it
    # asserts a verdict about storage its own execution never produced.
    doc = _write_sequence_case()
    doc["given"] = {"corrupt": [_corruption()]}
    return doc


def _corrupt_on_a_scenario() -> dict[str, Any]:
    doc = _scenario_case()
    doc["given"] = {"corrupt": [_corruption()]}
    return doc


def _provisioning_model_on_a_write_sequence() -> dict[str, Any]:
    # Only a read's observation is what its model makes of stored state; every
    # other shape builds, mutates, or grades state through its one model.
    doc = _write_sequence_case()
    doc["given"] = {"provisioningModel": "models/orders.yaml"}
    return doc


def _provisioning_model_outside_the_model_directory() -> dict[str, Any]:
    doc = _read_case()
    doc["given"] = {"provisioningModel": "fixtures/orders.yaml"}
    return doc


def _statementless_read_without_database_calls() -> dict[str, Any]:
    doc = _statementless_read_case()
    del doc["then"]["databaseCalls"]
    return doc


def _statementless_read_costing_a_database_call() -> dict[str, Any]:
    doc = _statementless_read_case()
    doc["then"]["databaseCalls"] = 1
    return doc


def _statementless_read_with_reference_sql() -> dict[str, Any]:
    doc = _statementless_read_case()
    doc["then"]["referenceSql"] = "select id from orders"
    return doc


def _statementless_read_with_stored_data_issues() -> dict[str, Any]:
    doc = _statementless_read_case()
    doc["then"]["storedDataIssues"] = [
        {
            "ordinal": 0,
            "issues": [{"code": "stored-data-family-tag-unknown", "entity": "Order"}],
        }
    ]
    return doc


def _statementless_write_sequence() -> dict[str, Any]:
    doc = _write_sequence_case()
    doc["then"]["statements"] = []
    doc["then"]["databaseCalls"] = 0
    return doc


def _read_costing_nothing_beside_a_statement() -> dict[str, Any]:
    doc = _read_case()
    doc["then"]["databaseCalls"] = 0
    return doc


def _fault_on_a_read() -> dict[str, Any]:
    # A fault is injected at the database-port seam by the API Conformance
    # Suite, which executes no shape but `boundary`: a read declaring one names
    # a failure its own run never provokes and would still be reported as
    # satisfied.
    doc = _read_case()
    doc["given"] = {"fault": "deadlock"}
    return doc


def _isolation_setup_failure_on_a_read() -> dict[str, Any]:
    doc = _read_case()
    doc["given"] = {"fault": "isolation-setup-failure"}
    return doc


def _session_default_on_a_read() -> dict[str, Any]:
    # A connection's own default isolation is established before the adapter
    # takes it, which only the API Conformance Suite arranges.
    doc = _read_case()
    doc["given"] = {"sessionDefault": "read-uncommitted"}
    return doc


def _outcome_on_a_read() -> dict[str, Any]:
    # `then.outcome` is the verdict on a unit of work, and no other shape runs
    # one to a verdict.
    doc = _read_case()
    doc["then"]["outcome"] = "option-conflict"
    return doc


def _dialect_keyed_outcome_on_a_read() -> dict[str, Any]:
    doc = _read_case()
    doc["then"]["outcome"] = {"postgres": "committed"}
    return doc


def _read_costing_nothing_by_claiming_an_unopened_boundary() -> dict[str, Any]:
    # The zero-Database-Call relaxation rides `then.outcome: boundary-failed`, so
    # confining the outcome is what keeps a case asserting golden SQL from
    # declaring it cost nothing.
    doc = _read_case()
    doc["then"]["outcome"] = "boundary-failed"
    doc["then"]["databaseCalls"] = 0
    return doc


def _commit_step_on_a_scenario() -> dict[str, Any]:
    # A `kind: commit` step commits a node's own held session, which only the two
    # shapes carrying `when.concurrency` have. A scenario commits each `uow` group
    # after its last step, so a choreography member here names machinery the shape
    # does not run.
    doc = _scenario_case()
    doc["when"]["concurrency"] = {"rounds": [{"A": {"kind": "commit"}}]}
    return doc


def _error_step_declaring_a_write_kind() -> dict[str, Any]:
    # An error choreography's statement step declares no `kind` at all: `read` and
    # `write` are the concurrency-success form's grading vocabulary, and an error
    # case grades only the classified error. A step naming one would run
    # differently per runner while nothing on the shape observes the difference.
    doc = _error_concurrency_case()
    doc["when"]["concurrency"]["rounds"][0]["A"]["kind"] = "write"
    return doc


def _error_step_declaring_a_read_kind() -> dict[str, Any]:
    # The same refusal for the graded half of that vocabulary, carrying the
    # `expectRows` a read step requires — so what refuses it is the error branch's
    # own narrowing rather than the step def's read/`expectRows` pairing.
    doc = _error_concurrency_case()
    doc["when"]["concurrency"]["rounds"][0]["A"]["kind"] = "read"
    doc["when"]["concurrency"]["rounds"][0]["A"]["expectRows"] = [{"id": 1}]
    return doc


def _error_statement_step_grading_rows() -> dict[str, Any]:
    # The `kind`-less statement step is the error shape's own form, so nothing about
    # its kind refuses it — yet an error case asserts only the classified error, and
    # both runners would ignore rows authored here. The branch refuses `expectRows`
    # on every step rather than let a case state an assertion nothing grades.
    doc = _error_concurrency_case()
    doc["when"]["concurrency"]["rounds"][0]["A"]["expectRows"] = [{"id": 1}]
    return doc


def _error_choreography_marking_no_step() -> dict[str, Any]:
    doc = _error_concurrency_case()
    del doc["when"]["concurrency"]["rounds"][0]["A"]["raises"]
    return doc


def _error_step_raising_on(marks: object) -> dict[str, Any]:
    doc = _error_concurrency_case()
    doc["when"]["concurrency"]["rounds"][0]["A"]["raises"] = marks
    return doc


def test_schema_accepts_a_step_raising_on_named_dialects() -> None:
    assert _is_valid(_error_step_raising_on({"postgres": True, "mariadb": False}))


def _raises_naming_a_non_boolean() -> dict[str, Any]:
    return _error_step_raising_on({"postgres": "yes"})


def _raises_naming_an_unknown_dialect() -> dict[str, Any]:
    return _error_step_raising_on({"postgres": True, "sqlite": True})


def _raises_naming_no_dialect_true() -> dict[str, Any]:
    return _error_step_raising_on({"postgres": False, "mariadb": False})


def _raises_on_a_concurrency_success_step() -> dict[str, Any]:
    doc = _concurrency_success_case()
    doc["when"]["concurrency"]["rounds"][0]["A"]["raises"] = True
    return doc


def _raises_on_a_scenario_step() -> dict[str, Any]:
    doc = _scenario_case()
    doc["when"]["scenario"][0]["raises"] = True
    return doc


def _raises_on_a_retry_attempt() -> dict[str, Any]:
    doc = _conflict_retry_case()
    doc["when"]["attempts"][0]["raises"] = True
    return doc


def _reservation_on_a_read() -> dict[str, Any]:
    doc = _read_case()
    doc["then"]["statements"][0]["purpose"] = "reservation"
    return doc


def _reservation_on_a_scenario_step() -> dict[str, Any]:
    doc = _scenario_case()
    doc["when"]["scenario"][0]["statements"][0]["purpose"] = "reservation"
    return doc


def _reservation_on_a_retry_attempt() -> dict[str, Any]:
    doc = _conflict_retry_case()
    doc["when"]["attempts"][0]["statements"][0]["purpose"] = "reservation"
    return doc


def _reservation_on_a_concurrency_step() -> dict[str, Any]:
    doc = _concurrency_success_case()
    doc["when"]["concurrency"]["rounds"][0]["A"]["statements"][0]["purpose"] = "reservation"
    return doc


def test_a_write_sequence_golden_statement_may_be_a_reservation() -> None:
    doc = _write_sequence_case()
    doc["then"]["statements"][0]["purpose"] = "reservation"
    assert _is_valid(doc)


def _isolation_on_a_scenario_step() -> dict[str, Any]:
    # A level is the whole case's, declared once under `when.uow`; a step naming its
    # own would leave one scenario's groups running at levels nothing states together.
    doc = _scenario_case()
    doc["when"]["scenario"][0]["isolation"] = "serializable"
    return doc


def _streamed_without_page_size() -> dict[str, Any]:
    doc = _streamed_read_case()
    doc["when"]["stream"] = {}
    return doc


def _streamed_zero_page_size() -> dict[str, Any]:
    return _streamed_read_case(batchSize=0)


def _streamed_negative_page_size() -> dict[str, Any]:
    return _streamed_read_case(batchSize=-1)


def _streamed_fractional_page_size() -> dict[str, Any]:
    return _streamed_read_case(batchSize=1.5)


def _streamed_naming_a_representation() -> dict[str, Any]:
    # `when.stream` names the delivery and never a representation: a member no
    # adapter could honor is refused rather than ignored (m-case-format).
    return _streamed_read_case(purpose="typed")


def _streamed_beside_rows() -> dict[str, Any]:
    doc = _streamed_read_case()
    doc["then"].pop("graph")
    doc["then"]["rows"] = [{"id": 1}]
    return doc


def _streamed_write_sequence() -> dict[str, Any]:
    doc = _write_sequence_case()
    doc["when"]["stream"] = {"batchSize": 2}
    return doc


def _streamed_scenario_step_case() -> dict[str, Any]:
    """A scenario whose grouped find is delivered as a stream, and the write it
    licenses (`m-case-format` *Streamed read steps*)."""
    doc = _settled_write_scenario_case()
    doc["when"]["scenario"][0]["stream"] = {"batchSize": 2}
    doc["when"]["scenario"][0]["databaseCalls"] = 2
    doc["when"]["scenario"][0]["statements"].append(
        {
            "sql": {"postgres": "select t0.pos_id from position t0 where t0.pos_id > ?"},
            "binds": [1, 2],
        }
    )
    doc["then"]["databaseCalls"] = 3
    return doc


def test_schema_accepts_a_streamed_scenario_read_step() -> None:
    assert _is_valid(_streamed_scenario_step_case())


def _streamed_step_without_a_group() -> dict[str, Any]:
    # A delivery's evidence is transaction-scoped, so a streamed step outside a
    # `uow` group has nothing to hand a later write.
    doc = _streamed_scenario_step_case()
    del doc["when"]["scenario"][0]["uow"]
    return doc


def _streamed_write_step() -> dict[str, Any]:
    # Delivery is how a READ is consumed; a write step consumes no result.
    doc = _streamed_scenario_step_case()
    doc["when"]["scenario"][1]["stream"] = {"batchSize": 2}
    return doc


def _streamed_step_including_a_level() -> dict[str, Any]:
    # A streamed step states its roots and nothing under them: `expectRows` is its
    # own content oracle, and a level below the roots reaches no step-level oracle
    # at all — the include is refused on its own, before any observable is stated.
    doc = _streamed_scenario_step_case()
    doc["when"]["scenario"][0]["objectQuery"]["includes"] = [
        {"segments": [{"rel": "Position.legs"}]}
    ]
    return doc


def _streamed_step_stating_relationship_contents() -> dict[str, Any]:
    # The same refusal reached from the observable's side.
    doc = _streamed_scenario_step_case()
    doc["when"]["scenario"][0]["objectQuery"]["includes"] = [
        {"segments": [{"rel": "Position.legs"}]}
    ]
    doc["when"]["scenario"][0].pop("expectRows")
    doc["when"]["scenario"][0]["expectGraph"] = {"Position": [{"id": 1}]}
    return doc


def _streamed_step_zero_page_size() -> dict[str, Any]:
    doc = _streamed_scenario_step_case()
    doc["when"]["scenario"][0]["stream"] = {"batchSize": 0}
    return doc


def _streamed_step_naming_a_representation() -> dict[str, Any]:
    # The second placement is the same closed member: it names no representation
    # there either.
    doc = _streamed_scenario_step_case()
    doc["when"]["scenario"][0]["stream"] = {"batchSize": 2, "purpose": "typed"}
    return doc


def _paged_without_its_observation() -> dict[str, Any]:
    doc = _paged_read_case()
    del doc["then"]["page"]
    return doc


def _page_observation_without_paging() -> dict[str, Any]:
    doc = _read_case()
    doc["then"].pop("rows")
    doc["then"]["graph"] = {"Order": [{"id": 1}]}
    doc["then"]["page"] = {"hasNext": False}
    return doc


def _page_observation_on_a_scenario() -> dict[str, Any]:
    doc = _paged_scenario_step_case()
    doc["then"]["page"] = {"hasNext": False}
    return doc


def _paged_beside_rows() -> dict[str, Any]:
    doc = _paged_read_case()
    doc["then"].pop("graph")
    doc["then"]["rows"] = [{"id": 3}]
    return doc


def _paged_graph_and_rows() -> dict[str, Any]:
    doc = _paged_read_case()
    doc["then"]["rows"] = [{"id": 3}]
    return doc


def _paged_and_streamed() -> dict[str, Any]:
    doc = _paged_read_case()
    doc["when"]["stream"] = {"batchSize": 2}
    return doc


def _paged_without_size() -> dict[str, Any]:
    doc = _paged_read_case()
    del doc["when"]["page"]["size"]
    return doc


def _paged_without_offset() -> dict[str, Any]:
    doc = _paged_read_case()
    del doc["when"]["page"]["offset"]
    return doc


def _paged_naming_a_representation() -> dict[str, Any]:
    return _paged_read_case(purpose="typed")


def _page_observation_without_has_next() -> dict[str, Any]:
    doc = _paged_read_case()
    doc["then"]["page"] = {}
    return doc


def _page_observation_stating_a_count() -> dict[str, Any]:
    doc = _paged_read_case()
    doc["then"]["page"] = {"hasNext": False, "total": 4}
    return doc


def _page_observation_with_a_string_fact() -> dict[str, Any]:
    doc = _paged_read_case()
    doc["then"]["page"] = {"hasNext": "false"}
    return doc


def _paged_write_sequence() -> dict[str, Any]:
    doc = _write_sequence_case()
    doc["when"]["page"] = {"size": 2, "offset": 0}
    return doc


def _paged_step_without_a_group() -> dict[str, Any]:
    doc = _paged_scenario_step_case()
    del doc["when"]["scenario"][0]["uow"]
    return doc


def _paged_step_without_expected_rows() -> dict[str, Any]:
    doc = _paged_scenario_step_case()
    del doc["when"]["scenario"][0]["expectRows"]
    return doc


def _paged_write_step() -> dict[str, Any]:
    doc = _paged_scenario_step_case()
    doc["when"]["scenario"][1]["page"] = {"size": 1, "offset": 0}
    return doc


def _paged_step_including_a_level() -> dict[str, Any]:
    doc = _paged_scenario_step_case()
    doc["when"]["scenario"][0]["objectQuery"]["includes"] = [
        {"segments": [{"rel": "Position.legs"}]}
    ]
    return doc


def _paged_step_stating_relationship_contents() -> dict[str, Any]:
    doc = _paged_step_including_a_level()
    doc["when"]["scenario"][0].pop("expectRows")
    doc["when"]["scenario"][0]["expectGraph"] = {"Position": [{"id": 1}]}
    return doc


def _paged_and_streamed_step() -> dict[str, Any]:
    doc = _paged_scenario_step_case()
    doc["when"]["scenario"][0]["stream"] = {"batchSize": 1}
    return doc


def _paged_step_zero_size() -> dict[str, Any]:
    doc = _paged_scenario_step_case()
    doc["when"]["scenario"][0]["page"] = {"size": 0, "offset": 0}
    return doc


_MALFORMED_PAGE_WINDOWS = {
    "paged-zero-size": {"size": 0},
    "paged-negative-size": {"size": -1},
    "paged-fractional-size": {"size": 1.5},
    "paged-boolean-size": {"size": True},
    "paged-string-size": {"size": "2"},
    "paged-null-size": {"size": None},
    "paged-negative-offset": {"offset": -1},
    "paged-fractional-offset": {"offset": 0.5},
    "paged-boolean-offset": {"offset": False},
    "paged-string-offset": {"offset": "0"},
    "paged-null-offset": {"offset": None},
}


@pytest.mark.parametrize("label", sorted(_MALFORMED_PAGE_WINDOWS))
def test_schema_rejects_a_malformed_page_window(label: str) -> None:
    assert not _is_valid(_paged_read_case(**_MALFORMED_PAGE_WINDOWS[label]))


@pytest.mark.parametrize("spent", [False, True], ids=["executed", "spent"])
def test_schema_accepts_a_milestone_page_with_no_roots(spent: bool) -> None:
    doc = _paged_milestone_graphs_case()
    doc["then"]["graphs"] = []
    if spent:
        doc["when"]["objectQuery"]["limit"] = 2
        doc["then"]["statements"] = []
        doc["then"]["databaseCalls"] = 0

    assert _is_valid(doc)


@pytest.mark.parametrize("invalid_window", [{"offset": 2}, {"size": [], "offset": 2}])
def test_static_validation_reports_a_malformed_page_window(
    tmp_path: Path, invalid_window: dict[str, Any]
) -> None:
    core = tmp_path / "core"
    compat = core / "compatibility"
    (compat / "cases").mkdir(parents=True)
    (compat / "models").mkdir()
    shutil.copytree(_SCHEMA_PATH.parent, core / "schemas")
    model = Path("models/orders.yaml")
    shutil.copyfile(_SCHEMA_PATH.parents[1] / "compatibility" / model, compat / model)
    doc = _paged_read_case()
    doc["when"]["page"] = invalid_window
    (compat / "cases" / "invalid-window.yaml").write_text(json.dumps(doc), encoding="utf-8")

    assert any("case invalid-window.yaml:" in error for error in validate_tree(compat))


REJECTED_CASES = {
    "paged-without-its-observation": _paged_without_its_observation,
    "page-observation-without-paging": _page_observation_without_paging,
    "page-observation-on-a-scenario": _page_observation_on_a_scenario,
    "paged-beside-rows": _paged_beside_rows,
    "paged-graph-and-rows": _paged_graph_and_rows,
    "paged-and-streamed": _paged_and_streamed,
    "paged-without-size": _paged_without_size,
    "paged-without-offset": _paged_without_offset,
    "paged-naming-a-representation": _paged_naming_a_representation,
    "page-observation-without-has-next": _page_observation_without_has_next,
    "page-observation-stating-a-count": _page_observation_stating_a_count,
    "page-observation-with-a-string-fact": _page_observation_with_a_string_fact,
    "paged-write-sequence": _paged_write_sequence,
    "paged-step-without-a-group": _paged_step_without_a_group,
    "paged-step-without-expected-rows": _paged_step_without_expected_rows,
    "paged-write-step": _paged_write_step,
    "paged-step-including-a-level": _paged_step_including_a_level,
    "paged-step-stating-relationship-contents": _paged_step_stating_relationship_contents,
    "paged-and-streamed-step": _paged_and_streamed_step,
    "paged-step-zero-size": _paged_step_zero_size,
    "write-value-step-with-golden-statements": _write_value_step_with_golden_statements,
    "write-value-step-costing-a-database-call": _write_value_step_costing_a_database_call,
    "write-value-step-accepting-an-insert": _write_value_step_accepting_an_insert,
    "write-value-scenario-on-the-harness-lane": _write_value_scenario_on_the_harness_lane,
    "write-value-scenario-without-a-lane": _write_value_scenario_without_a_lane,
    "write-value-scenario-mixing-another-step": _write_value_scenario_mixing_another_step,
    "read-with-zero-database-calls": _read_case_with_zero_database_calls,
    "rejected-costing-a-database-call": _rejected_case_costing_a_database_call,
    "legacy-layout": _legacy_layout,
    "mislabeled-shape": _mislabeled_shape,
    "string-sql-at-golden-location": _string_sql_at_golden_location,
    "empty-sql-map": _empty_sql_map,
    "extra-key-in-closed-group": _extra_key_in_closed_group,
    "binds-outside-statement-entry": _binds_outside_statement_entry,
    "attempt-legacy-affected-rows": _attempt_legacy_affected_rows,
    "cross-shape-when-member": _cross_shape_when_member,
    "read-missing-target": _read_missing_target,
    "scenario-find-missing-query": _scenario_find_missing_query,
    "rejected-without-rule": _rejected_without_rule,
    "rejected-unknown-rule": _rejected_unknown_rule,
    "rejected-with-golden-statements": _rejected_with_golden_statements,
    "rejected-cross-shape-when-member": _rejected_cross_shape_when_member,
    "rejected-both-query-and-write": _rejected_both_query_and_write,
    "rejected-neither-query-nor-write": _rejected_neither_query_nor_write,
    "conflict-without-attempts": _conflict_without_attempts,
    "conflict-with-a-when-write": _conflict_with_a_when_write,
    "conflict-with-then-affected-rows": _conflict_with_then_affected_rows,
    "conflict-with-top-level-statements": _conflict_with_top_level_statements,
    "error-choreography-with-top-level-statements": _error_choreography_with_top_level_statements,
    "concurrency-success-with-top-level-statements": _concurrency_success_with_top_level_statements,
    "keyed-write-stray-member": _keyed_write_with_a_stray_member,
    "rejected-write-array": _rejected_write_array,
    "bare-write-row-naming-target": _bare_write_row_naming_target,
    "bare-write-row-naming-row": _bare_write_row_naming_row,
    "target-write-stray-member": _target_write_with_a_stray_member,
    "rejected-write-mixing-rows-and-row": _rejected_write_mixing_rows_and_row,
    "write-sequence-keyed-step-carrying-row": _write_sequence_keyed_step_carrying_row,
    "write-sequence-target-step-carrying-rows": _write_sequence_target_step_carrying_rows,
    "rejected-write-mixing-target-and-rows": _rejected_write_mixing_target_and_rows,
    "settled-write-ungrouped": _settled_write_ungrouped,
    "settled-write-on-array": _settled_write_on_array,
    "settled-write-legacy-string": _settled_write_legacy_string,
    "settled-write-predicate-selected": _settled_write_predicate_selected,
    "action-unknown-verb": _action_unknown_verb,
    "action-stray-key": _action_stray_key,
    "action-unknown-expect-error": _action_unknown_expect_error,
    "action-same-and-different-object": _action_same_and_different_object,
    "action-set-on-non-mutate": _action_set_on_non_mutate,
    "action-object-verb-missing-on": _action_object_verb_missing_on,
    "action-on-duplicate-index": _action_on_duplicate_index,
    "expect-graph-on-an-includeless-read-step": _expect_graph_on_an_includeless_read_step,
    "expect-graph-on-a-write-step": _expect_graph_on_a_write_step,
    "expect-graph-on-a-non-access-action": _expect_graph_on_a_non_access_action,
    "expect-graph-on-a-multi-source-access": _expect_graph_on_a_multi_source_access,
    "expect-graph-without-a-navigated-path": _expect_graph_without_a_navigated_path,
    "expect-graph-beside-expect-rows": _expect_graph_beside_expect_rows,
    "expect-graph-stating-no-entity": _expect_graph_stating_no_entity,
    "graphs-entry-missing-pin": _graphs_entry_missing_pin,
    "graphs-entry-stray-key": _graphs_entry_stray_key,
    "stored-data-record-stating-hydration": _stored_data_record_stating_hydration,
    "stored-data-issue-unknown-code": _stored_data_issue_unknown_code,
    "streamed-without-page-size": _streamed_without_page_size,
    "streamed-zero-page-size": _streamed_zero_page_size,
    "streamed-negative-page-size": _streamed_negative_page_size,
    "streamed-fractional-page-size": _streamed_fractional_page_size,
    "streamed-naming-a-representation": _streamed_naming_a_representation,
    "streamed-beside-rows": _streamed_beside_rows,
    "streamed-write-sequence": _streamed_write_sequence,
    "streamed-step-without-a-group": _streamed_step_without_a_group,
    "streamed-write-step": _streamed_write_step,
    "streamed-step-including-a-level": _streamed_step_including_a_level,
    "streamed-step-stating-relationship-contents": _streamed_step_stating_relationship_contents,
    "streamed-step-zero-page-size": _streamed_step_zero_page_size,
    "streamed-step-naming-a-representation": _streamed_step_naming_a_representation,
    "corrupt-on-a-write-sequence": _corrupt_on_a_write_sequence,
    "corrupt-on-a-scenario": _corrupt_on_a_scenario,
    "provisioning-model-on-a-write-sequence": _provisioning_model_on_a_write_sequence,
    "provisioning-model-outside-the-model-directory": (
        _provisioning_model_outside_the_model_directory
    ),
    "statementless-read-without-database-calls": _statementless_read_without_database_calls,
    "statementless-read-costing-a-database-call": _statementless_read_costing_a_database_call,
    "statementless-read-with-reference-sql": _statementless_read_with_reference_sql,
    "statementless-read-with-stored-data-issues": _statementless_read_with_stored_data_issues,
    "statementless-write-sequence": _statementless_write_sequence,
    "read-costing-nothing-beside-a-statement": _read_costing_nothing_beside_a_statement,
    "fault-on-a-read": _fault_on_a_read,
    "isolation-setup-failure-on-a-read": _isolation_setup_failure_on_a_read,
    "session-default-on-a-read": _session_default_on_a_read,
    "outcome-on-a-read": _outcome_on_a_read,
    "dialect-keyed-outcome-on-a-read": _dialect_keyed_outcome_on_a_read,
    "read-costing-nothing-by-claiming-an-unopened-boundary": (
        _read_costing_nothing_by_claiming_an_unopened_boundary
    ),
    "commit-step-on-a-scenario": _commit_step_on_a_scenario,
    "isolation-on-a-scenario-step": _isolation_on_a_scenario_step,
    "error-step-declaring-a-write-kind": _error_step_declaring_a_write_kind,
    "error-step-declaring-a-read-kind": _error_step_declaring_a_read_kind,
    "error-statement-step-grading-rows": _error_statement_step_grading_rows,
    "error-choreography-marking-no-step": _error_choreography_marking_no_step,
    "raises-naming-a-non-boolean": _raises_naming_a_non_boolean,
    "raises-naming-an-unknown-dialect": _raises_naming_an_unknown_dialect,
    "raises-naming-no-dialect-true": _raises_naming_no_dialect_true,
    "raises-on-a-concurrency-success-step": _raises_on_a_concurrency_success_step,
    "raises-on-a-scenario-step": _raises_on_a_scenario_step,
    "raises-on-a-retry-attempt": _raises_on_a_retry_attempt,
    "reservation-on-a-read": _reservation_on_a_read,
    "reservation-on-a-scenario-step": _reservation_on_a_scenario_step,
    "reservation-on-a-retry-attempt": _reservation_on_a_retry_attempt,
    "reservation-on-a-concurrency-step": _reservation_on_a_concurrency_step,
}


@pytest.mark.parametrize("label", sorted(REJECTED_CASES))
def test_schema_rejects_malformed_case(label: str) -> None:
    doc = REJECTED_CASES[label]()
    assert not _is_valid(doc), f"{label} document should be rejected by the schema"


@pytest.mark.parametrize("reuse_anchor", [False, True])
def test_golden_scenario_reads_require_their_own_statements(reuse_anchor: bool) -> None:
    doc = _scenario_case()
    first = doc["when"]["scenario"][0]
    second = {"objectQuery": first["objectQuery"], "databaseCalls": 0}
    if reuse_anchor:
        second["sameObjectAs"] = 0
    doc["when"]["scenario"] = [first, second]
    assert not _is_valid(doc)


def test_snapshot_access_cannot_declare_a_lazy_database_read() -> None:
    doc = _action_scenario_case()
    access = doc["when"]["scenario"][1]
    access["databaseCalls"] = 1
    access["statements"] = [{"sql": {"postgres": "select id from order_item"}}]
    assert not _is_valid(doc)


def test_independent_reads_cannot_declare_snapshot_view_identity() -> None:
    doc = _scenario_case()
    first = doc["when"]["scenario"][0]
    first["sameObjectAs"] = 0
    assert not _is_valid(doc)


@pytest.mark.parametrize(
    ("rows", "expected"),
    [
        ({"parallax.compatibility.Account": [{"balance": "3.001"}]}, "[0].balance"),
        ({"parallax.compatibility.Account": [{"balance": {"increment": 1}}]}, "[0].balance"),
        ({"parallax.compatibility.Account": [{"mystery": 3}]}, "mystery"),
        ({"parallax.compatibility.Account": [42]}, "[0]"),
        ({"parallax.compatibility.Account": {}}, "array"),
        ({"parallax.compatibility.Missing": []}, "Missing"),
        ([{"balance": 3}], "mapping"),
    ],
)
def test_static_validation_checks_fixtures_without_a_case(
    tmp_path: Path, rows: object, expected: str
) -> None:
    core = tmp_path / "core"
    compat = core / "compatibility"
    (compat / "fixtures").mkdir(parents=True)
    (compat / "models").mkdir()
    shutil.copytree(_SCHEMA_PATH.parent, core / "schemas")
    model = Path("models/account.yaml")
    shutil.copyfile(_SCHEMA_PATH.parents[1] / "compatibility" / model, compat / model)
    (compat / "fixtures" / "account.yaml").write_text(json.dumps(rows))
    errors = validate_tree(compat)
    assert any("account.yaml" in error and expected in error for error in errors), errors


@pytest.mark.parametrize("embedded", [False, True], ids=["attribute", "value-object"])
@pytest.mark.parametrize("first_type", ["numeric(8,2)", "string"])
def test_fixture_member_cannot_be_shadowed_by_a_column(
    tmp_path: Path, embedded: bool, first_type: str
) -> None:
    core = tmp_path / "core"
    compat = core / "compatibility"
    (compat / "fixtures").mkdir(parents=True)
    (compat / "models").mkdir()
    shutil.copytree(_SCHEMA_PATH.parent, core / "schemas")

    def member(name: str, column: str, kind: str) -> dict[str, Any]:
        shape = {"attributes": [{"name": "value", "type": kind}]} if embedded else {"type": kind}
        return {"name": name, "column": column, **shape}

    second_type = "numeric(8,2)" if first_type == "string" else "string"
    entity: dict[str, Any] = {
        "name": "Account",
        "namespace": "example",
        "table": "account",
        "attributes": [{"name": "id", "type": "int64", "primaryKey": True}],
    }
    entity.setdefault("valueObjects" if embedded else "attributes", []).extend(
        [member("label", "label_number", first_type), member("balance", "label", second_type)]
    )
    (compat / "models/account.yaml").write_text(json.dumps({"entity": entity}))
    row = {
        "id": 1,
        "label": {"value": "3.001"} if embedded else "3.001",
        "balance": {"value": "1.00"} if embedded else "1.00",
    }
    (compat / "fixtures/account.yaml").write_text(json.dumps({"example.Account": [row]}))
    errors = validate_tree(compat)
    if first_type == "string":
        assert errors == []
    else:
        location = "[0].label.value" if embedded else "[0].label"
        assert len(errors) == 1 and location in errors[0], errors
