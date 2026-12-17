"""Typed literals are refused before a compatibility case reaches provisioning."""

from __future__ import annotations

import copy
from collections.abc import Sequence
from pathlib import Path
from typing import Any

import pytest

from reference_harness._case_execution import CaseExecution
from reference_harness.case import Case, Model, load_case, load_model
from reference_harness.case_assertions import CaseFailure
from reference_harness.case_preflight import preflight_case_literals
from reference_harness.case_runner import run_case
from reference_harness.unit_work_scenario import assert_unit_work_scenario
from scripted_provider import RefusingProvider

_COMPATIBILITY_ROOT = Path(__file__).resolve().parents[2] / "core" / "compatibility"
_DIALECTS = ("postgres", "mariadb")


def _case(
    *,
    predicate: object | None = None,
    predicate_value: object = "2026-01-15",
    fixture_value: object = "10.50",
) -> Case:
    descriptor = {
        "entities": [
            {
                "name": "Reading",
                "namespace": "example",
                "table": "reading",
                "attributes": [
                    {"name": "id", "type": "int64", "column": "id", "primaryKey": True},
                    {"name": "amount", "type": "numeric(12,2)", "column": "amount"},
                    {"name": "day", "type": "date", "column": "day"},
                ],
                "valueObjects": [
                    {
                        "name": "profile",
                        "attributes": [{"name": "expires", "type": "date"}],
                    },
                    {
                        "name": "visits",
                        "multiplicity": "many",
                        "attributes": [{"name": "on", "type": "date"}],
                    },
                ],
                "relationships": [
                    {
                        "name": "samples",
                        "cardinality": "one-to-many",
                        "join": {
                            "source": "id",
                            "target": {"entity": "example.Sample", "attribute": "readingId"},
                        },
                    }
                ],
            },
            {
                "name": "Sample",
                "namespace": "example",
                "table": "sample",
                "attributes": [
                    {"name": "id", "type": "int64", "column": "id", "primaryKey": True},
                    {"name": "readingId", "type": "int64", "column": "reading_id"},
                    {"name": "quantity", "type": "int32", "column": "quantity"},
                ],
            },
        ]
    }
    model = Model(
        Path("reading.yaml"),
        descriptor,
        {
            "example.Reading": [
                {
                    "id": 1,
                    "amount": fixture_value,
                    "day": "2026-01-15",
                    "profile": {"expires": "2026-01-15"},
                }
            ]
        },
    )
    document = {
        "shape": "read",
        "when": {
            "objectQuery": {
                "target": "example.Reading",
                "predicate": predicate
                or {"eq": {"path": "example.Reading.day", "value": predicate_value}},
            }
        },
        "then": {
            "rows": [
                {
                    "id": 1,
                    "amount": "10.50",
                    "day": "2026-01-15",
                }
            ]
        },
    }
    return Case(Path("synthetic.yaml"), document, model)


def test_preflight_accepts_canonical_fixture_predicate_and_expected_literals() -> None:
    preflight_case_literals(_case())


def test_preflight_refuses_a_predicate_literal_at_its_authored_coordinate() -> None:
    with pytest.raises(CaseFailure, match=r"when\.objectQuery\.predicate.*type-mismatch for date"):
        preflight_case_literals(_case(predicate_value="15 January 2026"))


def test_preflight_refuses_a_fixture_before_any_lane_can_provision_it() -> None:
    with pytest.raises(CaseFailure, match=r"fixtures\.example\.Reading\[0\]\.amount"):
        preflight_case_literals(_case(fixture_value=10.555))


def test_preflight_requires_canonical_fixture_literals() -> None:
    with pytest.raises(CaseFailure, match=r"fixtures\.example\.Reading\[0\]\.amount.*noncanonical"):
        preflight_case_literals(_case(fixture_value="10.5"))


def test_preflight_requires_canonical_expected_rows() -> None:
    case = _case()
    case.then["rows"][0]["amount"] = "10.5"

    with pytest.raises(CaseFailure, match=r"then\.rows\[0\]\.amount.*noncanonical"):
        preflight_case_literals(case)


def _classified(ordinal: int) -> dict[str, Any]:
    return {
        "ordinal": ordinal,
        "issues": [{"code": "stored-data-one-wrong-kind", "entity": "example.Reading"}],
    }


def test_preflight_accepts_a_classified_row_stated_by_its_key() -> None:
    case = _case()
    case.then["rows"][0] = {"id": 1}
    case.then["storedDataIssues"] = [_classified(0)]

    preflight_case_literals(case)


def test_preflight_accepts_an_unclassified_row_of_an_entity_holding_only_its_key() -> None:
    descriptor = {
        "entities": [
            {
                "name": "Tag",
                "namespace": "example",
                "table": "tag",
                "attributes": [{"name": "id", "type": "int64", "column": "id", "primaryKey": True}],
            }
        ]
    }
    model = Model(Path("tag.yaml"), descriptor, {"example.Tag": [{"id": 1}]})
    document = {
        "shape": "read",
        "when": {"objectQuery": {"target": "example.Tag"}},
        "then": {"rows": [{"id": 1}]},
    }

    preflight_case_literals(Case(Path("synthetic.yaml"), document, model))


def test_preflight_refuses_a_classified_position_stated_whole() -> None:
    case = _case()
    case.then["storedDataIssues"] = [_classified(0)]

    with pytest.raises(CaseFailure, match="names ordinal 0"):
        preflight_case_literals(case)


def test_preflight_refuses_a_classified_ordinal_past_the_rows() -> None:
    case = _case()
    case.then["storedDataIssues"] = [_classified(1)]

    with pytest.raises(CaseFailure, match="names ordinal 1"):
        preflight_case_literals(case)


def test_preflight_requires_canonical_expected_graph_pins() -> None:
    source = _case()
    case = Case(
        source.path,
        {
            "shape": "read",
            "when": {"objectQuery": {"target": "example.Reading", "predicate": {"true": {}}}},
            "then": {
                "graph": {
                    "pin": {"transaction-time": "2026-01-15T09:30:00Z"},
                    "Reading": [{"id": 1, "amount": "10.50", "day": "2026-01-15"}],
                }
            },
        },
        source.model,
    )

    with pytest.raises(CaseFailure, match=r"then\.graph\.pin\.transaction-time.*not canonical"):
        preflight_case_literals(case)


def test_preflight_requires_canonical_expected_table_state() -> None:
    source = _case()
    case = Case(
        source.path,
        {
            "shape": "writeSequence",
            "when": {},
            "then": {
                "tableState": {
                    "px": {
                        "reading": [
                            {
                                "id": 1,
                                "amount": "10.5",
                                "day": "2026-01-15",
                                "profile": {"expires": "2026-01-15"},
                            }
                        ]
                    }
                }
            },
        },
        source.model,
    )

    with pytest.raises(
        CaseFailure, match=r"then\.tableState\.px\.reading\[0\]\.amount.*noncanonical"
    ):
        preflight_case_literals(case)


def test_preflight_requires_canonical_top_level_statement_binds() -> None:
    case = _case()
    case.then["statements"] = [
        {
            "sql": {"postgres": "insert into px.reading (amount) values (?)"},
            "binds": ["10.5"],
        }
    ]

    with pytest.raises(CaseFailure, match=r"then\.statements\[0\]\.binds\[0\].*noncanonical"):
        preflight_case_literals(case)


@pytest.mark.parametrize(
    ("binds", "problem"),
    [
        ({"postgres": [1], "mariadb": [1]}, "flat array"),
        (["bad-id"], "type-mismatch for int64"),
    ],
)
def test_setup_binds_are_checked_before_provisioning(binds: object, problem: str) -> None:
    case = _case()
    case.raw["given"] = {
        "apply": [{"sql": "update px.reading set amount = 2 where id = ?", "binds": binds}]
    }
    with pytest.raises(CaseFailure, match=rf"given\.apply\[0\]\.binds.*{problem}"):
        preflight_case_literals(case)


def test_preflight_requires_canonical_per_step_statement_binds() -> None:
    source = _case()
    case = Case(
        source.path,
        {
            "shape": "scenario",
            "when": {
                "scenario": [
                    {
                        "statements": [
                            {
                                "sql": {
                                    "postgres": "update px.reading set amount = ? where id = ?"
                                },
                                "binds": ["10.5", 1],
                            }
                        ]
                    }
                ]
            },
            "then": {},
        },
        source.model,
    )

    with pytest.raises(
        CaseFailure,
        match=r"when\.scenario\[0\]\.statements\[0\]\.binds\[0\].*noncanonical",
    ):
        preflight_case_literals(case)


def test_preflight_requires_canonical_document_leaf_statement_binds() -> None:
    case = _case()
    case.then["statements"] = [
        {
            "sql": {"postgres": "select id from px.reading where profile ->> 'expires' = ?"},
            "binds": ["2026-1-15"],
        }
    ]

    with pytest.raises(CaseFailure, match=r"then\.statements\[0\]\.binds\[0\].*noncanonical"):
        preflight_case_literals(case)


def _array_statement(sql: str, binds: list[object]) -> Case:
    case = _case()
    case.then["statements"] = [{"sql": {"postgres": sql}, "binds": binds}]
    return case


def test_preflight_requires_canonical_elements_of_an_array_bind() -> None:
    case = _array_statement(
        "select id from px.reading where amount = any(cast(? as decimal[]))", [["10.50", "10.5"]]
    )

    with pytest.raises(CaseFailure, match=r"then\.statements\[0\]\.binds\[0\]\[1\].*noncanonical"):
        preflight_case_literals(case)


@pytest.mark.parametrize(
    ("sql", "binds"),
    [
        pytest.param(
            "select id from px.reading where amount = any(cast(? as decimal[]))",
            [["10.50"]],
            id="column",
        ),
        pytest.param(
            "select id from px.reading where not day = any(cast(? as date[]))",
            [["2026-01-15"]],
            id="negated-column",
        ),
        pytest.param(
            "select id from px.reading where profile ->> 'expires' = any(cast(? as text[]))",
            [["2026-01-15"]],
            id="text-extraction",
        ),
        pytest.param(
            "select id from px.reading where cast(profile ->> 'count' as bigint)"
            " = any(cast(? as bigint[]))",
            [[1]],
            id="cast-extraction",
        ),
        pytest.param(
            "select id from px.reading t0 where exists (select 1 from px.sample t1"
            " where t1.reading_id = t0.id and t1.quantity = any(cast(? as int[])))",
            [[3]],
            id="related-column",
        ),
        pytest.param(
            "select id from px.reading t0 where (select t1.quantity from px.sample t1"
            " where t1.reading_id = t0.id) = any(cast(? as int[]))",
            [[3]],
            id="scalar-subquery",
        ),
        pytest.param(
            "select id from px.reading t0 where exists (select 1 from jsonb_array_elements(t0.tags)"
            " t1 where case when jsonb_typeof(t1.value) = ? then t1.value #>> ? end"
            " = any(cast(? as text[])))",
            ["string", "{}", ["a"]],
            id="guarded-element",
        ),
    ],
)
def test_preflight_accepts_an_array_cast_to_the_type_its_operand_compares_in(
    sql: str, binds: list[object]
) -> None:
    preflight_case_literals(_array_statement(sql, binds))


@pytest.mark.parametrize(
    ("sql", "binds", "expected"),
    [
        pytest.param("select id from px.reading where id = any(?)", [[1]], "bigint", id="uncast"),
        pytest.param(
            "select id from px.reading where id = any(cast(? as int[]))",
            [[1]],
            "bigint",
            id="narrower-integer",
        ),
        pytest.param(
            "select id from px.reading where amount = any(cast(? as decimal(12, 2)[]))",
            [["10.50"]],
            "decimal",
            id="modified-decimal",
        ),
        pytest.param(
            "select id from px.reading where profile ->> 'expires' = any(cast(? as date[]))",
            [["2026-01-15"]],
            "text",
            id="text-extraction-cast-to-its-declared-type",
        ),
        pytest.param(
            "select id from px.reading where cast(profile ->> 'count' as bigint)"
            " = any(cast(? as int[]))",
            [[1]],
            "bigint",
            id="cast-extraction-cast-to-the-column-type",
        ),
    ],
)
def test_preflight_refuses_an_array_not_cast_to_the_type_its_operand_compares_in(
    sql: str, binds: list[object], expected: str
) -> None:
    with pytest.raises(CaseFailure, match=f"compared with a {expected} operand"):
        preflight_case_literals(_array_statement(sql, binds))


_READING_COLUMN_ARRAYS = (
    "insert into px.reading(id, amount, day, profile, visits) select * from unnest("
    "cast(? as bigint[]), cast(? as decimal[]), cast(? as date[]), cast(? as jsonb[]), "
    "cast(? as jsonb[]))"
)


def _reading_column_arrays(**damaged: object) -> list[object]:
    arrays: dict[str, object] = {
        "id": [1, 2],
        "amount": ["10.50", None],
        "day": ["2026-01-15", "2026-01-16"],
        "profile": [{"expires": "2026-01-15"}, None],
        "visits": [[{"on": "2026-01-15"}, {"on": "2026-01-16"}], []],
    }
    return list((arrays | damaged).values())


def test_preflight_accepts_canonical_column_arrays() -> None:
    preflight_case_literals(_array_statement(_READING_COLUMN_ARRAYS, _reading_column_arrays()))


@pytest.mark.parametrize(
    ("damaged", "location"),
    [
        pytest.param({"amount": ["10.50", "10.5"]}, r"binds\[1\]\[1\]", id="scalar-element"),
        pytest.param({"day": ["2026-1-15", "2026-01-16"]}, r"binds\[2\]\[0\]", id="date-element"),
        pytest.param(
            {"profile": [None, {"expires": "2026-1-15"}]},
            r"binds\[3\]\[1\]\.expires",
            id="value-object-element",
        ),
        pytest.param(
            {"visits": [[], [{"on": "2026-01-15"}, {"on": "15.01.2026"}]]},
            r"binds\[4\]\[1\]\[1\]\.on",
            id="many-value-object-element",
        ),
    ],
)
def test_preflight_requires_canonical_elements_of_each_column_array(
    damaged: dict[str, list[object]], location: str
) -> None:
    case = _array_statement(_READING_COLUMN_ARRAYS, _reading_column_arrays(**damaged))
    with pytest.raises(CaseFailure, match=rf"then\.statements\[0\]\.{location}"):
        preflight_case_literals(case)


@pytest.mark.parametrize(
    ("cast", "replacement", "expected"),
    [
        pytest.param("cast(? as bigint[])", "?", "its bigint column id", id="uncast"),
        pytest.param(
            "cast(? as bigint[])", "cast(? as int[])", "its bigint column id", id="narrower"
        ),
        pytest.param(
            "cast(? as decimal[])",
            "cast(? as decimal(12, 2)[])",
            "its decimal column amount",
            id="modified-decimal",
        ),
        pytest.param(
            "cast(? as decimal[])",
            "cast((?) as decimal(12, 1)[])",
            "its decimal column amount",
            id="modified-decimal-of-a-parenthesized-placeholder",
        ),
        pytest.param(
            "cast(? as decimal[])",
            "cast(cast(? as decimal(12, 1)[]) as decimal[])",
            "its decimal column amount",
            id="modified-decimal-inside-the-column-type",
        ),
        pytest.param(
            "cast(? as date[]), cast(? as jsonb[])",
            "cast(? as date[]), cast(? as text[])",
            "its jsonb column profile",
            id="document-as-text",
        ),
    ],
)
def test_preflight_refuses_a_column_array_not_cast_to_its_columns_element_type(
    cast: str, replacement: str, expected: str
) -> None:
    statement = _READING_COLUMN_ARRAYS.replace(cast, replacement, 1)
    case = _array_statement(statement, _reading_column_arrays())
    with pytest.raises(CaseFailure, match=f"inserted into {expected}"):
        preflight_case_literals(case)


@pytest.mark.parametrize(
    ("statement", "binds", "refusal"),
    [
        pytest.param(
            _READING_COLUMN_ARRAYS,
            _reading_column_arrays(day=["2026-01-15"]),
            "unequal lengths",
            id="unequal-lengths",
        ),
        pytest.param(
            _READING_COLUMN_ARRAYS,
            _reading_column_arrays(id=1),
            "not an array",
            id="scalar-bind",
        ),
        pytest.param(
            _READING_COLUMN_ARRAYS.replace("visits)", "visits, note)"),
            _reading_column_arrays(),
            "5 column array",
            id="fewer-arrays-than-columns",
        ),
    ],
)
def test_preflight_refuses_column_arrays_not_one_equal_length_array_per_column(
    statement: str, binds: list[object], refusal: str
) -> None:
    with pytest.raises(CaseFailure, match=refusal):
        preflight_case_literals(_array_statement(statement, binds))


def test_preflight_excludes_untyped_statement_control_binds() -> None:
    case = _case()
    case.then["statements"] = [
        {
            "sql": {"mariadb": "select id from px.reading where json_value(profile, ?) = ?"},
            "binds": [7, "2026-01-15"],
        }
    ]

    preflight_case_literals(case)


def test_preflight_descends_through_boolean_operand_wrappers() -> None:
    predicate = {
        "and": {
            "operands": [
                {"true": {}},
                {"eq": {"path": "example.Reading.day", "value": "15 January 2026"}},
            ]
        }
    }
    with pytest.raises(CaseFailure, match=r"and\.operands\[1\].*type-mismatch for date"):
        preflight_case_literals(_case(predicate=predicate))


def test_preflight_resolves_dotted_value_object_paths() -> None:
    predicate = {"eq": {"path": "example.Reading.profile.expires", "value": "15 January 2026"}}
    with pytest.raises(CaseFailure, match=r"eq\.value.*type-mismatch for date"):
        preflight_case_literals(_case(predicate=predicate))


def test_preflight_uses_the_same_recursive_walk_inside_a_quantifier() -> None:
    predicate = {
        "any": {
            "path": "example.Reading.visits",
            "where": {"not": {"operand": {"eq": {"path": "on", "value": "15 January 2026"}}}},
        }
    }
    with pytest.raises(
        CaseFailure, match=r"any\.where\.not\.operand\.eq\.value.*type-mismatch for date"
    ):
        preflight_case_literals(_case(predicate=predicate))


def test_preflight_types_a_related_entity_field_inside_its_quantifier() -> None:
    predicate = {
        "any": {
            "path": "example.Reading.samples",
            "where": {"eq": {"path": "quantity", "value": "x"}},
        }
    }
    with pytest.raises(CaseFailure, match=r"any\.where\.eq\.value.*type-mismatch for int32"):
        preflight_case_literals(_case(predicate=predicate))


def test_preflight_checks_predicate_write_assignments() -> None:
    source = _case()
    case = Case(
        source.path,
        {
            "shape": "scenario",
            "when": {
                "scenario": [
                    {
                        "write": {
                            "mutation": "amend",
                            "target": {
                                "entity": "example.Reading",
                                "predicate": {"eq": {"path": "example.Reading.id", "value": 1}},
                            },
                            "assignments": [{"attr": "example.Reading.day", "value": "not-a-date"}],
                        }
                    }
                ]
            },
            "then": {},
        },
        source.model,
    )

    with pytest.raises(CaseFailure, match=r"assignments\[0\]\.value"):
        preflight_case_literals(case)


def test_preflight_checks_predicate_write_selection_literals() -> None:
    source = _case()
    case = Case(
        source.path,
        {
            "shape": "scenario",
            "when": {
                "scenario": [
                    {
                        "write": {
                            "mutation": "amend",
                            "target": {
                                "entity": "example.Reading",
                                "predicate": {
                                    "eq": {
                                        "path": "example.Reading.day",
                                        "value": "not-a-date",
                                    }
                                },
                            },
                            "assignments": [{"attr": "example.Reading.amount", "value": "10.50"}],
                        }
                    }
                ]
            },
            "then": {},
        },
        source.model,
    )

    with pytest.raises(CaseFailure, match=r"target\.predicate.*type-mismatch for date"):
        preflight_case_literals(case)


def test_preflight_checks_retry_attempt_write_rows() -> None:
    source = _case()
    case = Case(
        source.path,
        {
            "shape": "conflict",
            "when": {"attempts": [{"write": {"id": 1, "day": "not-a-date", "observedVersion": 1}}]},
            "then": {},
        },
        source.model,
    )

    with pytest.raises(CaseFailure, match=r"when\.attempts\[0\]\.write\.day"):
        preflight_case_literals(case)


def test_preflight_checks_expected_graph_relationship_children() -> None:
    source = _case()
    case = Case(
        source.path,
        {
            "shape": "read",
            "when": {
                "objectQuery": {
                    "target": "example.Reading",
                    "predicate": {"true": {}},
                }
            },
            "then": {
                "graph": {
                    "Reading": [
                        {
                            "id": 1,
                            "samples": [{"id": 2, "readingId": 1, "quantity": "not-an-int"}],
                        }
                    ]
                }
            },
        },
        source.model,
    )

    with pytest.raises(CaseFailure, match=r"samples\[0\]\.quantity.*type-mismatch for int32"):
        preflight_case_literals(case)


def _polymorphic_case(*, scenario: bool) -> Case:
    model = Model(
        Path("payment.yaml"),
        {
            "entities": [
                {
                    "name": "Payment",
                    "namespace": "example",
                    "table": "payment",
                    "inheritance": {
                        "role": "root",
                        "strategy": "table-per-hierarchy",
                        "tag": {"column": "kind"},
                    },
                    "attributes": [
                        {"name": "id", "type": "int64", "column": "id", "primaryKey": True}
                    ],
                },
                {
                    "name": "CardPayment",
                    "namespace": "example",
                    "inheritance": {
                        "role": "concrete-subtype",
                        "parent": "example.Payment",
                        "tagValue": "card",
                    },
                    "attributes": [{"name": "detail", "type": "string", "column": "detail"}],
                },
                {
                    "name": "CashPayment",
                    "namespace": "example",
                    "inheritance": {
                        "role": "concrete-subtype",
                        "parent": "example.Payment",
                        "tagValue": "cash",
                    },
                    "attributes": [{"name": "detail", "type": "numeric(18,2)", "column": "detail"}],
                },
            ]
        },
        {},
    )
    query = {"target": "example.Payment", "predicate": {"true": {}}}
    row = {"id": 1, "detail": "not-a-decimal", "_type": "example.CashPayment"}
    document = (
        {
            "shape": "scenario",
            "when": {"scenario": [{"objectQuery": query, "expectRows": [row]}]},
            "then": {},
        }
        if scenario
        else {"shape": "read", "when": {"objectQuery": query}, "then": {"rows": [row]}}
    )
    return Case(Path("synthetic-polymorphic.yaml"), document, model)


def test_preflight_checks_top_level_expected_rows_against_their_type() -> None:
    with pytest.raises(CaseFailure, match=r"then\.rows\[0\]\.detail.*type-mismatch for numeric"):
        preflight_case_literals(_polymorphic_case(scenario=False))


def test_preflight_checks_scenario_expected_rows_against_their_type() -> None:
    with pytest.raises(CaseFailure, match=r"expectRows\[0\]\.detail.*type-mismatch for numeric"):
        preflight_case_literals(_polymorphic_case(scenario=True))


@pytest.mark.parametrize("session", ["A", "B"])
def test_preflight_requires_canonical_concurrency_expected_rows(session: str) -> None:
    source = _case()
    case = Case(
        source.path,
        {
            "shape": "concurrencySuccess",
            "when": {
                "concurrency": {
                    "rounds": [
                        {
                            session: {
                                "kind": "read",
                                "expectRows": [
                                    {
                                        "id": 1,
                                        "amount": "10.5",
                                        "physicalSqlOnly": "not-a-modeled-literal",
                                    }
                                ],
                            }
                        }
                    ]
                }
            },
            "then": {},
        },
        source.model,
    )

    with pytest.raises(
        CaseFailure,
        match=rf"when\.concurrency\.rounds\[0\]\.{session}\.expectRows\[0\]\.amount.*noncanonical",
    ):
        preflight_case_literals(case)


def test_preflight_leaves_physical_sql_only_concurrency_values_untyped() -> None:
    source = _case()
    case = Case(
        source.path,
        {
            "shape": "concurrencySuccess",
            "when": {
                "concurrency": {
                    "rounds": [
                        {
                            "A": {
                                "kind": "read",
                                "expectRows": [
                                    {
                                        "id": 1,
                                        "amount": "10.50",
                                        "physicalSqlOnly": "not-a-modeled-literal",
                                    }
                                ],
                            }
                        }
                    ]
                }
            },
            "then": {},
        },
        source.model,
    )

    preflight_case_literals(case)


_DOCUMENT_MUTATION_CASES = (
    "m-concurrency-018-document-layout-version-advance",
    "m-storage-layout-023-document-layout-patch-update",
    "m-storage-layout-024-document-layout-occurrence-parent-states",
    "m-storage-layout-032-assigned-occurrence-replacement-layout-twin-document",
    "m-storage-layout-034-chained-occurrence-edits-layout-twin-document",
    "m-value-object-067-document-layout-nested-occurrence",
)


def _corpus_case(stem: str) -> Case:
    return load_case(_COMPATIBILITY_ROOT, _COMPATIBILITY_ROOT / "cases" / f"{stem}.yaml")


def _damaged(stem: str) -> Case:
    return copy.deepcopy(_corpus_case(stem))


_DOCUMENT_MUTATIONS = {
    "postgres": "payload || cast(? as jsonb)",
    "mariadb": "json_set(payload, ?, json_extract(?, '$'))",
}


def _document_mutation_binds(dialect: str, member: str, value: object) -> list[object]:
    """One assigned member as a document mutation binds it: a key of the merged
    object on Postgres, a path and value pair on MariaDB."""
    return [{member: value}] if dialect == "postgres" else [f"$.{member}", value]


def _assigned_value_at(dialect: str, member: str) -> str:
    """Where the value of one assigned member sits among a mutation's binds."""
    return rf"\[0\]\.{member}" if dialect == "postgres" else r"\[1\]"


def _node_path_update(
    dialect: str, member: str, value: object, mutation: str | None = None
) -> Case:
    model = load_model(_COMPATIBILITY_ROOT, "models/materialization-stress-document.yaml")
    mutation = _DOCUMENT_MUTATIONS[dialect] if mutation is None else mutation
    statement = {
        "sql": {dialect: f"update px.materialization_node set payload = {mutation} where id = ?"},
        "binds": {dialect: [*_document_mutation_binds(dialect, member, value), 1]},
    }
    return Case(
        Path("synthetic-node-path-update.yaml"),
        {"shape": "scenario", "when": {"scenario": [{"statements": [statement]}]}, "then": {}},
        model,
    )


@pytest.mark.parametrize("stem", _DOCUMENT_MUTATION_CASES)
def test_preflight_accepts_every_corpus_document_mutation(stem: str) -> None:
    preflight_case_literals(_corpus_case(stem))


@pytest.mark.parametrize("dialect", _DIALECTS)
@pytest.mark.parametrize(
    ("member", "value"),
    [
        ("ratio", -0.0),
        ("ratio", -1e-50),
        ("measure", -0.0),
        ("weight", -0.0),
    ],
)
def test_preflight_refuses_a_negative_float_zero_at_a_document_path_leaf(
    dialect: str, member: str, value: float
) -> None:
    preflight_case_literals(_node_path_update(dialect, member, 0.0))
    value_at = _assigned_value_at(dialect, member)
    with pytest.raises(
        CaseFailure,
        match=rf"when\.scenario\[0\]\.statements\[0\]\.binds\.{dialect}{value_at}: "
        r".* not canonical",
    ):
        preflight_case_literals(_node_path_update(dialect, member, value))


@pytest.mark.parametrize(
    "mutation",
    [
        pytest.param("(payload) || (?)", id="parenthesized"),
        pytest.param("cast(payload as jsonb) || cast(? as jsonb)", id="a-cast-target"),
        pytest.param("cast(payload || cast(? as jsonb) as jsonb)", id="a-cast-merge"),
    ],
)
def test_preflight_refuses_a_negative_float_zero_through_a_wrapped_document_merge(
    mutation: str,
) -> None:
    preflight_case_literals(_node_path_update("postgres", "ratio", 0.0, mutation))
    with pytest.raises(CaseFailure, match=r"binds\.postgres\[0\]\.ratio: .* not canonical"):
        preflight_case_literals(_node_path_update("postgres", "ratio", -0.0, mutation))


@pytest.mark.parametrize("dialect", _DIALECTS)
@pytest.mark.parametrize(
    ("member", "value", "location"),
    [
        ("primaryTag", {"ratio": -0.0}, r"\.ratio"),
        ("tags", [{"measure": 1.5}, {"measure": -1e-400}], r"\[1\]\.measure"),
    ],
)
def test_preflight_checks_a_document_path_occurrence_through_its_declaration(
    dialect: str, member: str, value: object, location: str
) -> None:
    value_at = _assigned_value_at(dialect, member)
    with pytest.raises(
        CaseFailure, match=rf"binds\.{dialect}{value_at}{location}: .* not canonical"
    ):
        preflight_case_literals(_node_path_update(dialect, member, value))


@pytest.mark.parametrize("dialect", _DIALECTS)
@pytest.mark.parametrize("grade", [run_case, assert_unit_work_scenario])
def test_preflight_types_the_scenario_occurrence_path_values_of_a_corpus_case(
    dialect: str,
    grade,
) -> None:
    case = _damaged("m-storage-layout-034-chained-occurrence-edits-layout-twin-document")
    statement = case.when["scenario"][0]["statements"][0]
    binds = statement["binds"][dialect]
    spec = binds[1]["spec"] if dialect == "postgres" else binds[1]
    spec["stops"][1]["port"] = 42
    value_at = r"\[1\]\.spec" if dialect == "postgres" else r"\[1\]"
    with pytest.raises(
        CaseFailure,
        match=rf"when\.scenario\[0\]\.statements\[0\]\.binds\.{dialect}{value_at}"
        r"\.stops\[1\]\.port: 42 is type-mismatch for string",
    ):
        grade(case, RefusingProvider(dialect))


@pytest.mark.parametrize("dialect", _DIALECTS)
def test_preflight_types_every_write_sequence_path_value_of_a_nested_mutation(
    dialect: str,
) -> None:
    case = _damaged("m-storage-layout-023-document-layout-patch-update")
    binds = case.then["statements"][-1]["binds"][dialect]
    if dialect == "postgres":
        binds[1]["score"] = "21"
        score_at = r"\[1\]\.score"
    else:
        binds[3] = "21"
        score_at = r"\[3\]"
    with pytest.raises(
        CaseFailure, match=rf"binds\.{dialect}{score_at}: '21' is type-mismatch for int64"
    ):
        preflight_case_literals(case)


def _node_extraction(dialect: str, path: tuple[str, ...]) -> str:
    if dialect == "mariadb":
        return "json_value(t0.payload, ?)"
    *reached, last = path
    return "".join(f" -> '{segment}'" for segment in reached).join(("t0.payload", "")) + (
        f" ->> '{last}'"
    )


_NODE_FLOAT_CASTS = {
    "postgres": {"float32": "real", "float64": "double precision"},
    "mariadb": {"float32": "float", "float64": "double"},
}


def _node_extraction_comparison(
    dialect: str, path: tuple[str, ...], declared: str, value: object
) -> Case:
    model = load_model(_COMPATIBILITY_ROOT, "models/materialization-stress-document.yaml")
    extraction = (
        f"cast({_node_extraction(dialect, path)} as {_NODE_FLOAT_CASTS[dialect][declared]})"
    )
    path_binds: list[object] = [] if dialect == "postgres" else ["$." + ".".join(path)]
    statement = {
        "sql": {dialect: f"select t0.id from px.materialization_node t0 where {extraction} = ?"},
        "binds": {dialect: [*path_binds, value]},
    }
    return Case(
        Path("synthetic-node-extraction-comparison.yaml"),
        {"shape": "read", "when": {}, "then": {"statements": [statement]}},
        model,
    )


@pytest.mark.parametrize("dialect", _DIALECTS)
@pytest.mark.parametrize(
    ("path", "declared", "value"),
    [
        (("ratio",), "float32", -0.0),
        (("ratio",), "float32", -1e-50),
        (("measure",), "float64", -0.0),
        (("primaryTag", "ratio"), "float32", -0.0),
    ],
)
def test_preflight_refuses_a_negative_float_zero_compared_with_a_document_extraction(
    dialect: str, path: tuple[str, ...], declared: str, value: float
) -> None:
    preflight_case_literals(_node_extraction_comparison(dialect, path, declared, 0.0))
    value_index = 0 if dialect == "postgres" else 1
    with pytest.raises(
        CaseFailure,
        match=rf"then\.statements\[0\]\.binds\.{dialect}\[{value_index}\]: .* not canonical",
    ):
        preflight_case_literals(_node_extraction_comparison(dialect, path, declared, value))


def _read_statement(case: Case) -> Any:
    return case.then["statements"][0]


def _locking_session_statement(case: Case) -> Any:
    return case.when["concurrency"]["rounds"][0]["A"]["statements"][0]


@pytest.mark.parametrize("dialect", _DIALECTS)
@pytest.mark.parametrize(
    ("stem", "statement", "value_index", "damaged", "declared"),
    [
        (
            "m-storage-layout-020-document-layout-path-predicate-ordering",
            _read_statement,
            {"postgres": 0, "mariadb": 1},
            "5",
            "int64",
        ),
        (
            "m-inheritance-124-document-layout-tph-sibling-path-reuse",
            _read_statement,
            {"postgres": 3, "mariadb": 7},
            10,
            r"numeric\(18,2\)",
        ),
        (
            "m-inheritance-127-document-layout-tpcs-nested-narrow-predicate",
            _read_statement,
            {"postgres": 1, "mariadb": 3},
            "100",
            "int32",
        ),
        (
            "m-concurrency-054-document-layout-tph-partitioned",
            _read_statement,
            {"postgres": 3, "mariadb": 7},
            10,
            r"numeric\(18,2\)",
        ),
        (
            "m-concurrency-055-document-layout-tph-partitioned-blocks-writer",
            _locking_session_statement,
            {"postgres": 1, "mariadb": 3},
            10,
            r"numeric\(18,2\)",
        ),
    ],
)
def test_preflight_types_the_extraction_comparison_of_a_corpus_document_predicate(
    dialect: str,
    stem: str,
    statement: Any,
    value_index: dict[str, int],
    damaged: object,
    declared: str,
) -> None:
    case = _damaged(stem)
    statement(case)["binds"][dialect][value_index[dialect]] = damaged
    with pytest.raises(
        CaseFailure, match=rf"binds\.{dialect}\[{value_index[dialect]}\]: .* for {declared}"
    ):
        preflight_case_literals(case)


_CANDIDATE_ACTIVE_AT = {"postgres": r"\[0\]\[0\]\.active", "mariadb": r"\[2\]\.active"}


@pytest.mark.parametrize("dialect", _DIALECTS)
def test_preflight_types_a_value_object_containment_candidate_by_its_element(
    dialect: str,
) -> None:
    case = _damaged("m-document-codec-013-nested-exists-non-string-candidate")
    binds = case.then["statements"][0]["binds"][dialect]
    candidate = binds[0][0] if dialect == "postgres" else binds[2]
    candidate["active"] = 7
    with pytest.raises(
        CaseFailure,
        match=rf"binds\.{dialect}{_CANDIDATE_ACTIVE_AT[dialect]}: 7 is type-mismatch for boolean",
    ):
        preflight_case_literals(case)


def test_preflight_types_a_scalar_collection_containment_candidate_as_an_array_of_leaves() -> None:
    case = _damaged("m-predicate-059-scalar-any-element-equality")
    case.then["statements"][0]["binds"][0] = [7]
    with pytest.raises(CaseFailure, match=r"binds\[0\]\[0\]: 7 is type-mismatch for string"):
        preflight_case_literals(case)


def test_preflight_leaves_a_text_compared_corrupt_coordinate_untyped() -> None:
    preflight_case_literals(_corpus_case("m-snapshot-read-047-stream-corrupt-sort-key-coordinate"))


class _RecordingExecutor:
    def __init__(self, dialect: str) -> None:
        self.dialect = dialect
        self.binds: tuple[Any, ...] = ()

    def query(self, sql: str, binds: Sequence[Any] = ()) -> list[dict[str, Any]]:
        raise AssertionError(sql)

    def execute(self, sql: str, binds: Sequence[Any] = ()) -> int:
        self.binds = tuple(binds)
        return 1


@pytest.mark.parametrize("dialect", _DIALECTS)
def test_execution_passes_document_mutation_binds_through_unadapted(dialect: str) -> None:
    case = _corpus_case("m-storage-layout-032-assigned-occurrence-replacement-layout-twin-document")
    statement = case.when["scenario"][0]["statements"][0]
    binds = statement["binds"][dialect]
    executor = _RecordingExecutor(dialect)
    CaseExecution(case, executor).execute(statement["sql"][dialect], binds)
    assert all(
        sent is authored for sent, authored in zip(executor.binds[:4], binds[:4], strict=True)
    )


def _payment_write(dialect: str, sql: str, binds: list[object]) -> Case:
    model = load_model(_COMPATIBILITY_ROOT, "models/document-layout.yaml")
    statement = {"sql": {dialect: sql}, "binds": {dialect: binds}}
    return Case(
        Path("synthetic-payment-write.yaml"),
        {"shape": "scenario", "when": {"scenario": [{"statements": [statement]}]}, "then": {}},
        model,
    )


def _payment_path_update(dialect: str, kind: str, value: object) -> Case:
    return _payment_write(
        dialect,
        f"update px.payment_document set payload = {_DOCUMENT_MUTATIONS[dialect]} "
        "where id = ? and kind = ?",
        [*_document_mutation_binds(dialect, "detail", value), 2, kind],
    )


def _payment_document_insert(dialect: str, kind: str, value: object) -> Case:
    return _payment_write(
        dialect,
        "insert into px.payment_document (id, kind, payload) values (?, ?, ?)",
        [2, kind, {"detail": value}],
    )


def _payment_document_update(dialect: str, kind: str, value: object) -> Case:
    return _payment_write(
        dialect,
        "update px.payment_document set payload = ? where id = ? and kind = ?",
        [{"detail": value}, 2, kind],
    )


@pytest.mark.parametrize("dialect", _DIALECTS)
@pytest.mark.parametrize(
    ("write", "value_at"),
    [
        (_payment_path_update, {"postgres": r"\[0\]\.detail", "mariadb": r"\[1\]"}),
        (_payment_document_insert, {"postgres": r"\[2\]\.detail", "mariadb": r"\[2\]\.detail"}),
        (_payment_document_update, {"postgres": r"\[0\]\.detail", "mariadb": r"\[0\]\.detail"}),
    ],
)
@pytest.mark.parametrize(
    ("kind", "canonical", "damaged", "declared"),
    [
        ("cash", "12.50", -0.0, r"numeric\(18,2\)"),
        ("card", "visa-4242", 12.5, "string"),
    ],
)
def test_preflight_types_a_sibling_reused_document_path_by_the_statement_tag(
    dialect: str,
    write: Any,
    value_at: dict[str, str],
    kind: str,
    canonical: object,
    damaged: object,
    declared: str,
) -> None:
    preflight_case_literals(write(dialect, kind, canonical))
    with pytest.raises(
        CaseFailure,
        match=rf"binds\.{dialect}{value_at[dialect]}: .* for {declared}",
    ):
        preflight_case_literals(write(dialect, kind, damaged))


def _payment_detail_read(dialect: str, where: str, binds: list[object]) -> Case:
    extraction = {
        "postgres": "cast(p.payload ->> 'detail' as numeric)",
        "mariadb": "cast(json_value(p.payload, ?) as decimal(18, 2))",
    }[dialect]
    sql = (
        "select p.id from px.payment_document p join px.payment_document q on q.id = p.id where "
        + where.format(detail=f"{extraction} = ?")
    )
    return _payment_write(
        dialect,
        sql,
        [
            "$.detail" if bind == "<path>" else bind
            for bind in binds
            if bind != "<path>" or dialect == "mariadb"
        ],
    )


_NESTED_KIND = "exists (select 1 from px.payment_document r where r.kind = ?)"


@pytest.mark.parametrize("dialect", _DIALECTS)
def test_preflight_types_a_shared_document_by_the_tag_its_own_scope_pins(dialect: str) -> None:
    where = f"p.kind = ? and {{detail}} and {_NESTED_KIND}"
    preflight_case_literals(
        _payment_detail_read(dialect, where, ["cash", "<path>", "12.50", "card"])
    )
    detail_at = {"postgres": 1, "mariadb": 2}[dialect]
    with pytest.raises(
        CaseFailure, match=rf"binds\.{dialect}\[{detail_at}\]: .* for numeric\(18,2\)"
    ):
        preflight_case_literals(
            _payment_detail_read(dialect, where, ["cash", "<path>", -0.0, "card"])
        )


@pytest.mark.parametrize("dialect", _DIALECTS)
@pytest.mark.parametrize(
    ("where", "binds"),
    [
        pytest.param(
            f"{{detail}} and {_NESTED_KIND}", ["<path>", "visa-4242", "cash"], id="nested"
        ),
        pytest.param("p.kind = ? or {detail}", ["cash", "<path>", "visa-4242"], id="disjunct"),
        pytest.param("q.kind = ? and {detail}", ["cash", "<path>", "visa-4242"], id="other-table"),
    ],
)
def test_preflight_leaves_a_shared_document_untyped_by_a_tag_that_pins_another_row(
    dialect: str, where: str, binds: list[object]
) -> None:
    preflight_case_literals(_payment_detail_read(dialect, where, binds))


_PAYMENT_COLUMN_ARRAYS = (
    "insert into px.payment_document(id, kind, payload) select * from "
    "unnest(cast(? as bigint[]), cast(? as text[]), cast(? as jsonb[]))"
)


def _payment_column_arrays(kinds: list[str], details: list[object]) -> Case:
    documents = [{"detail": detail} for detail in details]
    return _payment_write("postgres", _PAYMENT_COLUMN_ARRAYS, [[2, 3], kinds, documents])


@pytest.mark.parametrize(
    ("kinds", "details"),
    [
        (["cash", "card"], ["12.50", "visa-4242"]),
        (["card", "cash"], ["visa-4242", "12.50"]),
    ],
)
def test_preflight_types_each_document_of_a_column_array_by_its_own_rows_tag(
    kinds: list[str], details: list[object]
) -> None:
    # Siblings sharing the table reuse `detail` with different declarations, so
    # the document column cannot be typed once for the whole array: each element
    # is checked against the members its own row's tag selects.
    preflight_case_literals(_payment_column_arrays(kinds, details))


@pytest.mark.parametrize(
    ("kinds", "details", "location", "declared"),
    [
        (["cash", "card"], [-0.0, "visa-4242"], r"\[2\]\[0\]", r"numeric\(18,2\)"),
        (["cash", "card"], ["12.50", 12.5], r"\[2\]\[1\]", "string"),
        (["card", "cash"], ["visa-4242", -0.0], r"\[2\]\[1\]", r"numeric\(18,2\)"),
    ],
)
def test_preflight_refuses_a_column_array_document_its_own_rows_tag_declares_otherwise(
    kinds: list[str], details: list[object], location: str, declared: str
) -> None:
    with pytest.raises(CaseFailure, match=rf"binds\.postgres{location}\.detail: .* for {declared}"):
        preflight_case_literals(_payment_column_arrays(kinds, details))


@pytest.mark.parametrize(
    "spelling",
    [
        pytest.param("(cast(? as bigint[]))", id="parenthesized-argument"),
        pytest.param("?::bigint[]", id="operator-cast"),
    ],
)
def test_preflight_reads_a_column_array_spelled_through_casts_and_parentheses(
    spelling: str,
) -> None:
    statement = _PAYMENT_COLUMN_ARRAYS.replace("cast(? as bigint[])", spelling, 1)
    documents = [{"detail": "12.50"}, {"detail": "visa-4242"}]
    preflight_case_literals(
        _payment_write("postgres", statement, [[2, 3], ["cash", "card"], documents])
    )

    documents = [{"detail": -0.0}, {"detail": "visa-4242"}]
    with pytest.raises(CaseFailure, match=r"\[2\]\[0\]\.detail: .* for numeric\(18,2\)"):
        preflight_case_literals(
            _payment_write("postgres", statement, [[2, 3], ["cash", "card"], documents])
        )


@pytest.mark.parametrize(
    "suffix",
    [
        pytest.param(" u", id="aliased"),
        pytest.param(" as u(id, kind, payload)", id="aliased-columns"),
        pytest.param(" with ordinality", id="with-ordinality"),
    ],
)
def test_preflight_refuses_an_insert_reading_unnest_outside_the_column_array_form(
    suffix: str,
) -> None:
    documents = [{"detail": -0.0}, {"detail": "visa-4242"}]
    case = _payment_write(
        "postgres", _PAYMENT_COLUMN_ARRAYS + suffix, [[2, 3], ["cash"], documents]
    )
    with pytest.raises(CaseFailure, match="outside the column-array form"):
        preflight_case_literals(case)


def _bound_under_other_for_postgres_alone() -> Case:
    """m-unit-work-101, a PostgreSQL-only case, with its table bound under
    ``other`` for PostgreSQL; MariaDB keeps the corpus default ``px``."""
    case = _damaged("m-unit-work-101-set-based-flush")
    case.raw["binding"] = {
        "postgres": {"format_version": 1, "backend": "postgres", "default": {"schema": "other"}}
    }
    for statement in case.then["statements"]:
        statement["sql"]["postgres"] = statement["sql"]["postgres"].replace("px.", "other.")
    case.then["tableState"] = {"other": case.then["tableState"]["px"]}
    return case


def test_a_single_dialect_case_names_tables_as_that_dialect_places_them() -> None:
    preflight_case_literals(_bound_under_other_for_postgres_alone())


def test_a_single_dialect_case_checks_its_table_state_where_that_dialect_places_it() -> None:
    case = _bound_under_other_for_postgres_alone()
    case.then["tableState"]["other"]["wallet"][0]["balance"] = "five hundred"
    with pytest.raises(CaseFailure, match=r"then\.tableState\.other\.wallet\[0\]"):
        preflight_case_literals(case)


def test_a_single_dialect_case_types_its_binds_where_that_dialect_places_the_table() -> None:
    case = _bound_under_other_for_postgres_alone()
    case.then["statements"][0]["binds"][2] = ["100.00", "twenty", "30.00"]
    with pytest.raises(CaseFailure, match=r"then\.statements\[0\]\.binds\[2\]\[1\]"):
        preflight_case_literals(case)


def _bound_for_mariadb_alone() -> Case:
    """m-database-binding-010 graded under MariaDB alone: PostgreSQL falls back to
    the corpus default, which places both ledgers at ``px.ledger``."""
    case = _damaged("m-database-binding-010-equal-table-names-in-two-schemas-write")
    del case.raw["binding"]["postgres"]
    for statement in case.then["statements"]:
        del statement["sql"]["postgres"]
    return case


def test_a_dialect_the_case_does_not_grade_need_not_resolve_its_model() -> None:
    preflight_case_literals(_bound_for_mariadb_alone())


def test_a_case_graded_under_one_dialect_checks_its_table_state_there() -> None:
    case = _bound_for_mariadb_alone()
    case.then["tableState"]["px_audit"]["ledger"][0]["id"] = "one"
    with pytest.raises(CaseFailure, match=r"then\.tableState\.px_audit\.ledger\[0\]"):
        preflight_case_literals(case)
