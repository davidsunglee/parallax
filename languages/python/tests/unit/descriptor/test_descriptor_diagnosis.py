"""``parallax.descriptor.diagnose_document``: the one issue that refuses a
descriptor expected to be refused, a family shape the schema refuses included."""

from __future__ import annotations

from pathlib import Path
from typing import Any, Final, cast

import pytest

from parallax.conformance import case_format
from parallax.core.internal.metamodel import EntityIdentity, EntityLocation
from parallax.core.internal.model_formation import MetamodelValidationError
from parallax.descriptor import DescriptorError, DescriptorViolation, diagnose_document
from parallax.descriptor._diagnosis import admitted_family_shape
from parallax.descriptor._errors import DESCRIPTOR_SCHEMA_INVALID
from tests._support.errors import raises_code

_COMPATIBILITY = case_format.find_repo_root() / "core" / "compatibility"


def _load(path: Path) -> dict[str, Any]:
    return cast("dict[str, Any]", case_format.safe_load_yaml(path.read_text(encoding="utf-8")))


def _inheritance_rejections() -> list[tuple[str, dict[str, Any], str]]:
    found: list[tuple[str, dict[str, Any], str]] = []
    for path in sorted((_COMPATIBILITY / "cases").glob("m-inheritance-*-rejected-*.yaml")):
        document = _load(path)
        when = document.get("when")
        if isinstance(when, dict) and "model" in when:
            model = cast("dict[str, Any]", when["model"])
            then = cast("dict[str, Any]", document["then"])
            found.append((path.stem, model, str(then["rejectedRule"])))
    return found


_REJECTIONS: Final = _inheritance_rejections()

_ROOT: Final[dict[str, Any]] = {
    "name": "Animal",
    "table": "animal",
    "inheritance": {"role": "root", "strategy": "table-per-hierarchy", "tag": {"column": "kind"}},
    "attributes": [{"name": "id", "type": "int64", "primaryKey": True}],
}


def _dog(**inheritance: object) -> dict[str, Any]:
    return {
        "name": "Dog",
        "inheritance": {
            "role": "concrete-subtype",
            "parent": "Animal",
            "tagValue": "dog",
            **inheritance,
        },
        "attributes": [{"name": "bark", "type": "int32", "nullable": True}],
    }


@pytest.mark.parametrize("stem, model, rule", _REJECTIONS, ids=[r[0] for r in _REJECTIONS])
def test_each_inheritance_rejection_case_is_diagnosed_with_its_rule(
    stem: str, model: dict[str, Any], rule: str
) -> None:
    issue = diagnose_document(model)
    assert issue is not None
    assert issue.code == rule


@pytest.mark.parametrize(
    "stem", ["animal", "document", "vehicle", "account", "workshop", "rate", "appliance"]
)
def test_a_corpus_model_forms_and_is_diagnosed_with_nothing(stem: str) -> None:
    assert diagnose_document(_load(_COMPATIBILITY / "models" / f"{stem}.yaml")) is None


def test_an_admitted_family_shape_is_answered_at_its_entity() -> None:
    issue = diagnose_document({"entities": [_ROOT, _dog(strategy="table-per-hierarchy")]})
    assert issue is not None
    assert issue.code == "inheritance-strategy-redeclared"
    assert issue.location == EntityLocation(EntityIdentity(None, "Dog"))


def test_a_second_schema_violation_leaves_the_schemas_refusal_standing() -> None:
    misspelled = {**_ROOT, "attributes": [{"name": "id", "type": "int64", "primaryKey": "yes"}]}
    with raises_code(DescriptorError, DESCRIPTOR_SCHEMA_INVALID):
        diagnose_document({"entities": [misspelled, _dog(strategy="table-per-hierarchy")]})


def test_a_shape_the_schema_refuses_outside_the_admitted_rules_stays_the_schemas() -> None:
    # Persistence on a descendant is refused by `not` at the Entity, the shape a
    # descendant's table takes, but formation answers it with a rule that shape
    # does not admit.
    with raises_code(DescriptorError, DESCRIPTOR_SCHEMA_INVALID):
        diagnose_document({"entities": [_ROOT, {**_dog(), "persistence": "read-only"}]})


_TPCS_ROOT: Final[dict[str, Any]] = {
    "name": "Animal",
    "inheritance": {"role": "root", "strategy": "table-per-concrete-subtype"},
    "attributes": [{"name": "id", "type": "int64", "primaryKey": True}],
}


@pytest.mark.parametrize(
    "entities",
    [
        pytest.param(
            [_TPCS_ROOT, {**_dog(tag={"column": "kind"}), "table": "dog"}],
            id="subtype-tag-beside-a-formation-defect",
        ),
        pytest.param(
            [_ROOT, _dog(strategy="table-per-hierarchy", tag={"column": "kind"})],
            id="subtype-tag-beside-its-strategy",
        ),
        pytest.param(
            [
                {
                    **_TPCS_ROOT,
                    "inheritance": {
                        **_TPCS_ROOT["inheritance"],
                        "tag": {"column": "kind"},
                        "tagValue": "x",
                    },
                },
                {
                    "name": "Dog",
                    "table": "dog",
                    "inheritance": {"role": "concrete-subtype", "parent": "Animal"},
                },
            ],
            id="root-tag-value-beside-its-tag",
        ),
    ],
)
def test_a_key_the_role_never_takes_leaves_the_schemas_refusal_standing(
    entities: list[dict[str, Any]],
) -> None:
    # Each is one `not` at the Entity's `inheritance`, the admitted shape's own
    # violation, but the key no formation can carry is not formed as written.
    with raises_code(DescriptorError, DESCRIPTOR_SCHEMA_INVALID):
        diagnose_document({"entities": entities})


def test_a_shape_formation_accepts_as_written_stays_the_schemas() -> None:
    # A standalone Entity without a table is `required` at the Entity, the shape
    # a table-per-hierarchy root without one takes, but formation accepts it.
    keyed = {"name": "Ledger", "attributes": [{"name": "id", "type": "int64", "primaryKey": True}]}
    with raises_code(DescriptorError, DESCRIPTOR_SCHEMA_INVALID):
        diagnose_document({"entity": keyed})


def test_a_family_shape_formation_refuses_with_several_issues_stays_the_schemas() -> None:
    # The root's missing table is the one schema violation; the subtype's table
    # is a second formation issue the schema cannot see.
    tableless = {key: value for key, value in _ROOT.items() if key != "table"}
    with raises_code(DescriptorError, DESCRIPTOR_SCHEMA_INVALID):
        diagnose_document({"entities": [tableless, {**_dog(), "table": "dog"}]})


def test_a_model_formation_refuses_with_several_issues_is_not_diagnosed() -> None:
    keyless = {
        "name": "Keyless",
        "table": "keyless",
        "attributes": [{"name": "a", "type": "int64"}],
    }
    other = {**keyless, "name": "Other", "table": "other"}
    with pytest.raises(MetamodelValidationError) as caught:
        diagnose_document({"entities": [keyless, other]})
    assert len(caught.value.issues) == 2


def test_a_document_that_is_no_descriptor_is_the_schemas() -> None:
    with raises_code(DescriptorError, DESCRIPTOR_SCHEMA_INVALID):
        diagnose_document({"entities": [{"table": "nameless"}]})


def test_a_bare_parent_is_never_read_across_a_namespace_boundary() -> None:
    # Resolution has no model-wide unique-name fallback: a bare parent the
    # declaring namespace does not declare reaches nothing, even when exactly
    # one entity of the whole model carries that local name.
    issue = diagnose_document(
        {
            "entities": [
                {
                    "name": "Record",
                    "namespace": "catalog",
                    "inheritance": {"role": "root", "strategy": "table-per-concrete-subtype"},
                    "attributes": [{"name": "id", "type": "int64", "primaryKey": True}],
                },
                {
                    "name": "StrayLeaf",
                    "namespace": "elsewhere",
                    "table": "stray_leaf",
                    "inheritance": {"role": "concrete-subtype", "parent": "Record"},
                },
            ]
        }
    )
    assert issue is not None
    assert issue.code == "metamodel-unresolved-entity-reference"
    assert issue.location == EntityLocation(EntityIdentity("elsewhere", "StrayLeaf"))
    assert issue.related == (EntityLocation(EntityIdentity("elsewhere", "Record")),)


@pytest.mark.parametrize(
    ("path", "rule", "admitted"),
    [
        (("entity",), "required", (0, {"inheritance-tph-root-table-required"})),
        (
            ("entities", 2),
            "not",
            (
                2,
                {
                    "inheritance-tph-descendant-table-forbidden",
                    "inheritance-tpcs-abstract-table-forbidden",
                },
            ),
        ),
        (
            ("entity", "inheritance"),
            "not",
            (
                0,
                {
                    "inheritance-strategy-redeclared",
                    "inheritance-tag-on-concrete-subtype-strategy",
                },
            ),
        ),
        (("entities", 1, "inheritance"), "required", None),
        (("entities", 1, "attributes"), "not", None),
    ],
)
def test_only_the_family_shapes_the_case_format_admits_are_admitted(
    path: tuple[str | int, ...], rule: str, admitted: tuple[int, set[str]] | None
) -> None:
    assert admitted_family_shape(DescriptorViolation(path, rule, "")) == admitted
