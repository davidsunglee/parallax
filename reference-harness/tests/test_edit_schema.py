"""DB-free schema and model-aware validation for edit cases."""

from __future__ import annotations

import json
from collections.abc import Callable
from pathlib import Path
from typing import Any

import pytest
from jsonschema import Draft202012Validator

from reference_harness.schemas import build_registry, load_schemas

_REPO_ROOT = Path(__file__).resolve().parents[2]
_CORE = _REPO_ROOT / "core"
_SCHEMA_PATH = _CORE / "schemas" / "compatibility-case.schema.json"
_REGISTRY = build_registry(load_schemas(_SCHEMA_PATH.parents[1]))


def _case_validator() -> Draft202012Validator:
    return Draft202012Validator(json.loads(_SCHEMA_PATH.read_text()), registry=_REGISTRY)


def _valid_edit_case() -> dict[str, Any]:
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


def test_schema_accepts_edit_case_on_the_api_conformance_lane() -> None:
    assert list(_case_validator().iter_errors(_valid_edit_case())) == []


def test_schema_rejects_edit_case_missing_lane() -> None:
    case = _valid_edit_case()
    del case["lane"]
    assert list(_case_validator().iter_errors(case))


def test_schema_rejects_edit_case_on_the_harness_lane() -> None:
    case = _valid_edit_case()
    case["lane"] = "harness"
    assert list(_case_validator().iter_errors(case))


def test_schema_rejects_edit_case_with_golden_sql() -> None:
    case = _valid_edit_case()
    case["then"]["statements"] = []
    assert list(_case_validator().iter_errors(case))


def _counted_edit_case(source: dict[str, Any], calls: object) -> dict[str, Any]:
    case = _valid_edit_case()
    case["when"]["edit"]["source"] = source
    case["then"]["databaseCalls"] = calls
    return case


_CONSTRUCTED = {"origin": "constructed", "value": {"id": 1}}
_READ = {
    "origin": "read",
    "objectQuery": {"target": "parallax.compatibility.Note", "predicate": {"true": {}}},
}


@pytest.mark.parametrize(
    ("source", "calls"), [(_CONSTRUCTED, 0), (_READ, 1), (_READ, 2)], ids=["none", "one", "two"]
)
def test_schema_accepts_an_edit_that_states_what_its_source_cost(
    source: dict[str, Any], calls: int
) -> None:
    assert list(_case_validator().iter_errors(_counted_edit_case(source, calls))) == []


@pytest.mark.parametrize(
    ("source", "calls", "at"),
    [
        pytest.param(_READ, 0, ["then", "databaseCalls"], id="a-read-that-costs-nothing"),
        pytest.param(_CONSTRUCTED, -1, ["then", "databaseCalls"], id="negative"),
        pytest.param(_CONSTRUCTED, {"postgres": 0}, ["shape"], id="constructed-by-dialect"),
        pytest.param(_READ, {"postgres": 1}, ["shape"], id="read-by-dialect"),
    ],
)
def test_schema_refuses_a_count_no_edit_can_state(
    source: dict[str, Any], calls: object, at: list[str]
) -> None:
    (error,) = _case_validator().iter_errors(_counted_edit_case(source, calls))
    assert list(error.absolute_path) == at


def _edit_case(model: str, source: dict[str, Any], assigned: dict[str, Any]) -> dict[str, Any]:
    case = _valid_edit_case()
    case["model"] = f"models/{model}.yaml"
    case["when"]["edit"] = {"source": source, "set": assigned}
    return case


def _constructed(path: str) -> dict[str, Any]:
    return {"origin": "constructed", "value": {"id": 1}, "path": f"parallax.compatibility.{path}"}


def _document_read(*narrow: str, **path: str) -> dict[str, Any]:
    query = {
        "target": "parallax.compatibility.Document",
        "predicate": {"true": {}},
        "narrowTo": [f"parallax.compatibility.{name}" for name in narrow],
    }
    return {"origin": "read", "objectQuery": query, **path}


_ANNOTATION = "parallax.compatibility.Memo.annotation"


@pytest.mark.parametrize(
    ("model", "source", "assigned"),
    [
        pytest.param("note", _constructed("Note.tag"), {"weight": 1}, id="occurrence"),
        pytest.param("document", _document_read("Memo"), {"body": "b"}, id="narrowed-entity"),
        pytest.param(
            "document",
            _document_read("Memo", path=_ANNOTATION),
            {"author": "a"},
            id="narrowed-occurrence",
        ),
        pytest.param(
            "document", _document_read("FinancialDocument"), {"currency": "EUR"}, id="shared-member"
        ),
    ],
)
def test_an_edit_its_source_admits_is_valid(
    tree_problems: Callable[[dict[str, Any]], list[str]],
    model: str,
    source: dict[str, Any],
    assigned: dict[str, Any],
) -> None:
    assert tree_problems(_edit_case(model, source, assigned)) == []


@pytest.mark.parametrize(
    ("model", "source", "assigned", "problem"),
    [
        pytest.param(
            "note",
            _constructed("Note.tag"),
            {"missing": 1},
            "`edit` set Note.tag.missing: names no assignable attribute or value object",
            id="undeclared-member",
        ),
        pytest.param(
            "note",
            _constructed("Note.id"),
            {"weight": 1},
            "names a scalar field, not a Value Object occurrence",
            id="scalar-path",
        ),
        pytest.param(
            "note",
            _constructed("Note"),
            {"weight": 1},
            "names an Entity and no member of it",
            id="entity-path",
        ),
        pytest.param(
            "customer",
            _constructed("Location.customer.address"),
            {"city": "Oslo"},
            "names a to-one relationship, not a Value Object occurrence",
            id="path-through-a-relationship",
        ),
        pytest.param(
            "document",
            _document_read("FinancialDocument"),
            {"amountDue": "1.00"},
            "the edited node is any of (Invoice, Receipt)",
            id="member-of-one-alternative",
        ),
        pytest.param(
            "document",
            _document_read("FinancialDocument", path=_ANNOTATION),
            {"author": "a"},
            "is not narrowed within it",
            id="occurrence-outside-the-result",
        ),
        pytest.param(
            "dormant-position-layout-twin-columns",
            {
                "origin": "read",
                "objectQuery": {
                    "target": "parallax.compatibility.Concept",
                    "predicate": {"true": {}},
                },
            },
            {"sketch": "s"},
            "edit source supplies no Entity",
            id="read-of-a-dormant-position",
        ),
    ],
)
def test_an_edit_its_source_cannot_admit_is_refused(
    tree_problems: Callable[[dict[str, Any]], list[str]],
    model: str,
    source: dict[str, Any],
    assigned: dict[str, Any],
    problem: str,
) -> None:
    (reported,) = tree_problems(_edit_case(model, source, assigned))

    assert reported.startswith("case probe.yaml: ")
    assert problem in reported
