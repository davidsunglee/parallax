"""A rejected case must receive the exact pre-SQL refusal without a provider."""

from __future__ import annotations

import copy
import dataclasses
import json
import re
from collections.abc import Callable
from pathlib import Path
from typing import Any

import pytest
import yaml
from jsonschema import Draft202012Validator

from reference_harness.case import (
    Case,
    Entity,
    Model,
    dialect_executed_cases,
    discover_cases,
    frozen_view,
    load_case,
    load_model,
)
from reference_harness.case_assertions import CaseFailure
from reference_harness.case_format_vocab_check import schema_rejected_rules
from reference_harness.case_runner import ALL_REJECTED_RULES, run_case
from reference_harness.database_binding import BINDING_REJECTED_RULES
from reference_harness.formation import validate_formation
from reference_harness.inheritance import (
    ABSTRACT_WRITE_TARGET,
    INHERITANCE_CONCRETE_SUBTYPE_WITH_CHILDREN,
    INHERITANCE_CONCRETE_WITHOUT_ABSTRACT_ROOT,
    INHERITANCE_MATERIALIZATION_KEY_COLLISION,
    INHERITANCE_MISSING_CONCRETE_SUBTYPE,
    INHERITANCE_MISSING_ROOT,
    INHERITANCE_MISSING_TAG_VALUE,
    INHERITANCE_TEMPORALITY_NOT_ROOT_OWNED,
    MODEL_REJECTED_RULES,
    SUBTYPE_ATTRIBUTE_OUTSIDE_NARROW_SCOPE,
    SUBTYPE_WRITE_METADATA_FIELD,
    SUBTYPE_WRITE_SET_BASED_UNSUPPORTED,
    SUBTYPE_WRITE_SIBLING_ATTRIBUTE,
    WRITE_REJECTED_RULES,
    Family,
    resolve_effective_definition,
    validate_family,
)
from reference_harness.keyed_write_validate import (
    FRAMEWORK_OWNED_MEMBER_ASSIGNED,
    KeyedWriteApplicabilityError,
    validate_keyed_write,
)
from reference_harness.metamodel import (
    METAMODEL_TEMPORAL_MEMBER_RESERVED,
    METAMODEL_UNRESOLVED_ENTITY_REFERENCE,
    validate_references,
    validate_temporal_member_names,
)
from reference_harness.metamodel import (
    MODEL_REJECTED_RULES as METAMODEL_MODEL_REJECTED_RULES,
)
from reference_harness.object_query_validate import validate_object_query, validate_query_positions
from reference_harness.pk_gen import MODEL_REJECTED_RULES as PK_GEN_MODEL_REJECTED_RULES
from reference_harness.relationship import (
    MODEL_REJECTED_RULES as RELATIONSHIP_MODEL_REJECTED_RULES,
)
from reference_harness.schema_validate import _validate_models
from reference_harness.schemas import build_registry, load_schemas
from reference_harness.storage_layout import (
    MODEL_REJECTED_RULES as STORAGE_LAYOUT_MODEL_REJECTED_RULES,
)
from reference_harness.storage_layout import STORAGE_LAYOUT_COLUMN_COLLISION
from reference_harness.temporality import derive_temporal_structure
from reference_harness.value_object_formation import (
    MODEL_REJECTED_RULES as VALUE_OBJECT_MODEL_REJECTED_RULES,
)
from reference_harness.value_object_formation import VALUE_OBJECT_NESTING_TOO_DEEP
from reference_harness.value_object_resolve import (
    BETWEEN_BOUNDS_INVERTED,
    FIND_ROOT_VALUE_OBJECT,
    NEUTRAL_LITERAL_OUT_OF_SPACE,
    NEUTRAL_LITERAL_TYPE_MISMATCH,
    NULL_CHECK_NON_NULLABLE_MEMBER,
    PATH_CROSSES_MANY,
    PATH_TARGET_KIND_MISMATCH,
    PATH_UNKNOWN_MEMBER,
    PREDICATE_SUBJECT_OUTSIDE_SCOPE,
    SCALAR_COLLECTION_UNQUANTIFIED,
    SORT_KEY_DUPLICATE_ATTRIBUTE,
    STRING_PREDICATE_NON_STRING_MEMBER,
    WRITE_REQUIRED_ATTRIBUTE_MISSING,
    WRITE_REQUIRED_VALUE_OBJECT_MISSING,
    WRITE_VALUE_TYPE_MISMATCH,
    RejectionError,
    literal_matches_type,
)
from reference_harness.write_validate import (
    READ_ONLY_WRITE_TARGET,
    framework_owned_names,
    validate_subtype_write,
    validate_write,
    validate_write_persistence,
)

_REPO_ROOT = Path(__file__).resolve().parents[2]
_COMPATIBILITY_ROOT = _REPO_ROOT / "core" / "compatibility"
_PREDICATE_SCHEMA_PATH = _REPO_ROOT / "core" / "schemas" / "predicate.schema.json"
_REGISTRY = build_registry(load_schemas(_REPO_ROOT / "core"))

_ELEVATION = "parallax.compatibility.Customer.address.geo.elevation"


def _rejected_cases() -> list[Case]:
    return [c for c in discover_cases(_COMPATIBILITY_ROOT) if c.shape == "rejected"]


def _customer_entity():
    return load_model(_COMPATIBILITY_ROOT, "models/customer.yaml").root_entity


def _contact_entity():
    return load_model(_COMPATIBILITY_ROOT, "models/contact.yaml").root_entity


def _validate_query(model: str, query: dict[str, Any]) -> None:
    loaded = load_model(_COMPATIBILITY_ROOT, f"models/{model}.yaml")
    validate_object_query(loaded.entity_defs, loaded.entity(query["target"]), query)


# --- the authored corpus runs DB-free and rejects with the named rule -------


def _rejection_codes(case: Case) -> set[str]:
    if case.rejected_rule is not None:
        return {case.rejected_rule}
    return {issue["code"] for issue in case.then["rejectedIssues"]}


def test_runner_implements_the_complete_rejection_vocabulary() -> None:
    schema = _REPO_ROOT / "core" / "schemas" / "compatibility-case.schema.json"
    assert ALL_REJECTED_RULES == schema_rejected_rules(json.loads(schema.read_text()))


def test_rejected_cases_exist() -> None:
    cases = _rejected_cases()
    assert cases, "no rejected-shape cases discovered"
    for case in cases:
        assert _rejection_codes(case) <= ALL_REJECTED_RULES, case.path.name


def test_every_rejected_case_costs_zero_database_calls() -> None:
    """A pre-SQL refusal composes no statement, so every rejected case answers
    zero — the count `m-conformance-adapter` requires a rejected observation to
    report. None of them declares `then.databaseCalls`, so this is the shape's own
    default rather than an authored value."""
    for case in _rejected_cases():
        assert "databaseCalls" not in case.then, case.path.name
        assert case.database_calls == 0, case.path.name


def test_model_negatives_use_closed_owner_vocabularies() -> None:
    """Every model rejection belongs to a closed formation owner vocabulary."""
    model_cases = [c for c in _rejected_cases() if "model" in c.when]
    assert model_cases, "no `when.model` rejected cases discovered"
    used = {code for case in model_cases for code in _rejection_codes(case)}
    allowed = (
        METAMODEL_MODEL_REJECTED_RULES
        | PK_GEN_MODEL_REJECTED_RULES
        | MODEL_REJECTED_RULES
        | STORAGE_LAYOUT_MODEL_REJECTED_RULES
        | VALUE_OBJECT_MODEL_REJECTED_RULES
        | RELATIONSHIP_MODEL_REJECTED_RULES
        | BINDING_REJECTED_RULES
    )
    assert not (unexpected := used - allowed), (
        f"model rejection rules are outside the closed owner vocabularies: {sorted(unexpected)}"
    )
    # Structural invariants that a family MUST reject have at least one witness.
    assert INHERITANCE_MISSING_ROOT in used
    assert {"binding-table-collision", STORAGE_LAYOUT_COLUMN_COLLISION} <= used
    assert METAMODEL_MODEL_REJECTED_RULES <= used
    assert PK_GEN_MODEL_REJECTED_RULES <= used
    assert RELATIONSHIP_MODEL_REJECTED_RULES <= used
    assert VALUE_OBJECT_MODEL_REJECTED_RULES <= used


# --- the foundational temporal endpoint-name reservation (m-metamodel) ---------


def _ledger(temporality: str | None = None, **members: list[dict[str, Any]]) -> dict[str, Any]:
    """One Ledger definition with its profile's endpoints derived, as a case loads it."""
    definition: dict[str, Any] = {
        "name": "Ledger",
        "table": "ledger",
        "attributes": [{"name": "id", "type": "int64", "primaryKey": True}],
    }
    if temporality is not None:
        definition["temporality"] = temporality
    for kind, declared in members.items():
        definition[kind] = [*definition.get(kind, []), *declared]
    return derive_temporal_structure({"entity": definition})["entity"]


@pytest.mark.parametrize("temporality", [None, "transaction-time", "bitemporal"])
def test_derived_endpoints_and_nested_value_object_members_bear_reserved_names_freely(
    temporality: str | None,
) -> None:
    nested = [{"name": name, "type": "timestamp"} for name in ("validStart", "txEnd")]
    validate_temporal_member_names(
        [_ledger(temporality, valueObjects=[{"name": "audit", "attributes": nested}])]
    )


@pytest.mark.parametrize(
    ("temporality", "members"),
    [
        pytest.param(
            None,
            {"attributes": [{"name": "txStart", "type": "timestamp"}]},
            id="nontemporal-attribute",
        ),
        pytest.param(
            "transaction-time",
            {"attributes": [{"name": "validEnd", "type": "timestamp"}]},
            id="undeclared-dimension-attribute",
        ),
        pytest.param(
            "bitemporal",
            {"relationships": [{"name": "validStart", "reverseOf": "Owner.ledgers"}]},
            id="relationship",
        ),
        pytest.param(
            None,
            {
                "valueObjects": [
                    {"name": "txEnd", "attributes": [{"name": "at", "type": "timestamp"}]}
                ]
            },
            id="value-object",
        ),
    ],
)
def test_a_top_level_member_bearing_an_endpoint_name_it_is_not_is_refused(
    temporality: str | None, members: dict[str, list[dict[str, Any]]]
) -> None:
    with pytest.raises(RejectionError) as caught:
        validate_temporal_member_names([_ledger(temporality, **members)])
    assert caught.value.rule == METAMODEL_TEMPORAL_MEMBER_RESERVED


def test_a_subtype_s_profile_derives_no_endpoint_its_attributes_could_repeat() -> None:
    subtype = derive_temporal_structure(
        {
            "entity": {
                "name": "Ledger",
                "temporality": "transaction-time",
                "inheritance": {"role": "concrete-subtype", "parent": "Animal"},
                "attributes": [
                    {"name": "id", "type": "int64"},
                    {"name": "txStart", "type": "timestamp"},
                ],
            }
        }
    )["entity"]
    assert [attribute["name"] for attribute in subtype["attributes"]] == ["id", "txStart"]
    with pytest.raises(RejectionError) as caught:
        validate_temporal_member_names([subtype])
    assert caught.value.rule == METAMODEL_TEMPORAL_MEMBER_RESERVED


# --- inheritance family invariants -------------------------------------------
#
# Two family invariants the per-entity metamodel schema deliberately delegates to
# the semantic validator (m-inheritance): under table-per-hierarchy every concrete
# subtype MUST declare a `tagValue` (else its rows are indistinguishable in the
# shared table), and a family has EXACTLY ONE root — a statement about one family's
# own ancestry, so a descriptor declaring SEVERAL independent rooted families is
# legal and only the zero-root shape is rejected.


def _tph_root(**overrides: Any) -> dict[str, Any]:
    definition = {
        "name": "Animal",
        "table": "animal",
        "inheritance": {
            "role": "root",
            "strategy": "table-per-hierarchy",
            "tag": {"column": "kind"},
        },
        "attributes": [{"name": "id", "type": "int64", "column": "id", "primaryKey": True}],
    }
    definition.update(overrides)
    return definition


def test_an_ownerless_subtype_s_bare_parent_names_no_namespaced_entity() -> None:
    # A bare reference resolves relative to its owner, with no global unique-name
    # fallback (m-metamodel), so an ownerless Dog's `Animal` is the ownerless one.
    entities = [
        _tph_root(namespace="zoo"),
        {
            "name": "Dog",
            "inheritance": {"role": "concrete-subtype", "parent": "Animal", "tagValue": "dog"},
            "attributes": [
                {"name": "barkVolume", "type": "int32", "column": "bark_volume", "nullable": True}
            ],
        },
    ]
    with pytest.raises(RejectionError) as exc:
        validate_references(entities)
    assert exc.value.rule == METAMODEL_UNRESOLVED_ENTITY_REFERENCE
    assert Family(entities).ancestry("Dog") == ["Dog"]


def test_tph_concrete_subtype_missing_tag_value_is_rejected() -> None:
    # A table-per-hierarchy concrete subtype with NO `tagValue` is schema-valid (the
    # per-entity schema leaves tagValue optional) but semantically invalid: the shared
    # table cannot discriminate its rows. The semantic validator MUST reject it.
    descriptor = {
        "entities": [
            _tph_root(),
            {
                "name": "Dog",
                "inheritance": {"role": "concrete-subtype", "parent": "Animal"},
                "attributes": [
                    {
                        "name": "barkVolume",
                        "type": "int32",
                        "column": "bark_volume",
                        "nullable": True,
                    }
                ],
            },
        ]
    }
    with pytest.raises(RejectionError) as exc:
        validate_family(descriptor)
    assert exc.value.rule == INHERITANCE_MISSING_TAG_VALUE


_LABELLED = [{"name": "label", "type": "string"}]
_CONCRETE_DOG = {
    "name": "Dog",
    "inheritance": {"role": "concrete-subtype", "parent": "Animal", "tagValue": "dog"},
}


def _standalone_ticket(members: dict[str, Any]) -> dict[str, Any]:
    return {"entity": {"name": "Ticket", "table": "ticket", **members}}


def _concrete_dog(members: dict[str, Any]) -> dict[str, Any]:
    return {"entities": [_tph_root(), {**_CONCRETE_DOG, **members}]}


def _dormant_draft(members: dict[str, Any]) -> dict[str, Any]:
    return {
        "name": "Draft",
        "inheritance": {"role": "abstract-subtype", "parent": "Animal"},
        **members,
    }


def _dormant_tph_position(members: dict[str, Any]) -> dict[str, Any]:
    return {"entities": [_tph_root(), _CONCRETE_DOG, _dormant_draft(members)]}


def _dormant_tpcs_position(members: dict[str, Any]) -> dict[str, Any]:
    return {
        "entities": [
            {
                "name": "Animal",
                "inheritance": {"role": "root", "strategy": "table-per-concrete-subtype"},
                "attributes": [{"name": "id", "type": "int64", "primaryKey": True}],
            },
            {
                "name": "Dog",
                "table": "dog",
                "inheritance": {"role": "concrete-subtype", "parent": "Animal"},
            },
            _dormant_draft(members),
        ]
    }


_DECLARATION_ROUTES = [
    pytest.param(_standalone_ticket, id="standalone"),
    pytest.param(_concrete_dog, id="participant"),
    pytest.param(_dormant_tph_position, id="dormant-tph"),
    pytest.param(_dormant_tpcs_position, id="dormant-tpcs"),
]


@pytest.mark.parametrize(
    "members",
    [
        pytest.param(
            {"attributes": [{"name": "marker", "type": "string", "column": "_type"}]},
            id="attribute-column",
        ),
        pytest.param(
            {"valueObjects": [{"name": "profile", "column": "_type", "attributes": _LABELLED}]},
            id="value-object-column",
        ),
    ],
)
@pytest.mark.parametrize("descriptor_of", _DECLARATION_ROUTES)
def test_no_entity_may_declare_the_type_column(
    members: dict[str, Any], descriptor_of: Callable[[dict[str, Any]], dict[str, Any]]
) -> None:
    descriptor = descriptor_of(members)

    with pytest.raises(RejectionError) as exc:
        validate_family(descriptor)
    assert exc.value.rule == INHERITANCE_MATERIALIZATION_KEY_COLLISION


@pytest.mark.parametrize(
    "members",
    [
        pytest.param({"attributes": [{"name": "familyVariant", "type": "string"}]}, id="attribute"),
        pytest.param(
            {"attributes": [{"name": "marker", "type": "string", "column": "familyVariant"}]},
            id="attribute-column",
        ),
        pytest.param(
            {"valueObjects": [{"name": "familyVariant", "attributes": _LABELLED}]},
            id="value-object",
        ),
        pytest.param(
            {
                "valueObjects": [
                    {"name": "profile", "column": "familyVariant", "attributes": _LABELLED}
                ]
            },
            id="value-object-column",
        ),
        pytest.param({"relationships": [{"name": "familyVariant"}]}, id="relationship"),
    ],
)
@pytest.mark.parametrize("descriptor_of", _DECLARATION_ROUTES)
def test_the_family_variant_spelling_is_ordinary(
    members: dict[str, Any], descriptor_of: Callable[[dict[str, Any]], dict[str, Any]]
) -> None:
    validate_family(descriptor_of(members))


def _tagged_by_the_type_key() -> dict[str, Any]:
    root = _tph_root()
    root["inheritance"]["tag"]["column"] = "_type"
    return {"entities": [root, _CONCRETE_DOG]}


def test_a_family_may_not_name_its_tag_column_the_type_key() -> None:
    with pytest.raises(RejectionError) as exc:
        validate_family(_tagged_by_the_type_key())
    assert exc.value.rule == INHERITANCE_MATERIALIZATION_KEY_COLLISION


def test_an_evolution_endpoint_may_not_name_a_tag_column_the_type_key(tmp_path: Path) -> None:
    (tmp_path / "models").mkdir()
    (tmp_path / "models" / "later.yaml").write_text(yaml.safe_dump(_tagged_by_the_type_key()))
    errors: list[str] = []
    _validate_models(tmp_path, load_schemas(Path(__file__))["metamodel.schema.json"], errors)
    assert len(errors) == 1
    assert INHERITANCE_MATERIALIZATION_KEY_COLLISION in errors[0]


def test_an_evolution_endpoint_may_not_declare_the_type_column(tmp_path: Path) -> None:
    # An endpoint is a corpus model, and the static inventory is what accepts one.
    (tmp_path / "models").mkdir()
    (tmp_path / "models" / "later.yaml").write_text(
        yaml.safe_dump(
            {
                "entity": {
                    "name": "Ticket",
                    "table": "ticket",
                    "attributes": [
                        {"name": "id", "type": "int64", "primaryKey": True},
                        {"name": "marker", "type": "string", "column": "_type"},
                    ],
                }
            }
        )
    )
    errors: list[str] = []
    _validate_models(tmp_path, load_schemas(Path(__file__))["metamodel.schema.json"], errors)
    assert len(errors) == 1
    assert INHERITANCE_MATERIALIZATION_KEY_COLLISION in errors[0]


def test_no_member_name_can_spell_the_type_key() -> None:
    schema = load_schemas(Path(__file__))["metamodel.schema.json"]
    assert re.fullmatch(schema["$defs"]["identifier"]["pattern"], "_type") is None


def test_independent_families_in_one_descriptor_are_accepted() -> None:
    # Two families that share no ancestry, each rooted and each under its OWN
    # strategy. "Exactly one root" is asked of a family, not of the descriptor, and
    # the strategy-scoped checks are likewise per family: resolving one strategy for
    # the whole descriptor would apply the table-per-hierarchy shared-table rule to
    # the table-per-concrete-subtype family (or the reverse) and reject a legal model.
    descriptor = {
        "entities": [
            _tph_root(),
            {
                "name": "Dog",
                "inheritance": {"role": "concrete-subtype", "parent": "Animal", "tagValue": "dog"},
                "attributes": [
                    {"name": "barkVolume", "type": "int32", "column": "bark_volume"},
                ],
            },
            {
                "name": "Document",
                "inheritance": {"role": "root", "strategy": "table-per-concrete-subtype"},
                "attributes": [
                    {"name": "id", "type": "int64", "column": "id", "primaryKey": True},
                ],
            },
            {
                "name": "Invoice",
                "table": "invoice",
                "inheritance": {"role": "concrete-subtype", "parent": "Document"},
                "attributes": [{"name": "total", "type": "int64", "column": "total"}],
            },
        ]
    }
    validate_family(descriptor)


def test_zero_root_family_beside_a_rooted_one_is_rejected() -> None:
    # A rooted family does not answer for its neighbour: the abstract-orphan chain
    # (`Pet` under the plain `Widget`) reaches no root of its own and MUST still be
    # rejected, even though the descriptor declares a perfectly valid family too.
    descriptor = {
        "entities": [
            _tph_root(),
            {
                "name": "Dog",
                "inheritance": {"role": "concrete-subtype", "parent": "Animal", "tagValue": "dog"},
                "attributes": [
                    {"name": "barkVolume", "type": "int32", "column": "bark_volume"},
                ],
            },
            {
                "name": "Widget",
                "table": "widget",
                "attributes": [{"name": "id", "type": "int64", "column": "id", "primaryKey": True}],
            },
            {
                "name": "Pet",
                "inheritance": {"role": "abstract-subtype", "parent": "Widget"},
                "attributes": [
                    {"name": "licenseId", "type": "string", "column": "license_id"},
                ],
            },
        ]
    }
    with pytest.raises(RejectionError) as exc:
        validate_family(descriptor)
    assert exc.value.rule == INHERITANCE_MISSING_ROOT


def test_zero_root_abstract_orphan_family_is_rejected() -> None:
    # An abstract-only orphan chain (an `abstract-subtype` whose parent is a plain,
    # non-inheritance entity): inheritance participants exist, there are ZERO roots and
    # no concrete subtype, so check #6 (concrete-without-abstract-root) never fires. A
    # family has exactly one root, so the zero-root shape MUST be rejected as
    # missing-root rather than silently accepted.
    descriptor = {
        "entities": [
            {
                "name": "Widget",
                "table": "widget",
                "attributes": [{"name": "id", "type": "int64", "column": "id", "primaryKey": True}],
            },
            {
                "name": "Pet",
                "inheritance": {"role": "abstract-subtype", "parent": "Widget"},
                "attributes": [
                    {
                        "name": "licenseId",
                        "type": "string",
                        "column": "license_id",
                        "nullable": True,
                    }
                ],
            },
        ]
    }
    with pytest.raises(RejectionError) as exc:
        validate_family(descriptor)
    assert exc.value.rule == INHERITANCE_MISSING_ROOT


def test_a_family_with_no_concrete_subtype_is_rejected() -> None:
    # Every other family rule passes — the parent resolves, there is exactly one
    # root, the root owns the shared table, no descendant repeats it, and the
    # tagValue rules have no concrete subtype to ask about. That is the point:
    # only concrete subtypes own rows, so this family's every position resolves
    # over the EMPTY effective concrete set and needs a rule of its own.
    descriptor = {
        "entities": [
            _tph_root(),
            {
                "name": "Pet",
                "inheritance": {"role": "abstract-subtype", "parent": "Animal"},
                "attributes": [
                    {"name": "licenseId", "type": "string", "column": "license_id"},
                ],
            },
        ]
    }
    with pytest.raises(RejectionError) as exc:
        validate_family(descriptor)
    assert exc.value.rule == INHERITANCE_MISSING_CONCRETE_SUBTYPE


def test_a_rooted_family_with_no_concrete_is_rejected_beside_a_complete_one() -> None:
    # The rule is asked per family: a complete neighbour does not answer for the
    # concrete-less one, exactly as it does not answer for a rootless one.
    descriptor = {
        "entities": [
            _tph_root(),
            {
                "name": "Dog",
                "inheritance": {"role": "concrete-subtype", "parent": "Animal", "tagValue": "dog"},
                "attributes": [{"name": "barkVolume", "type": "int32", "column": "bark_volume"}],
            },
            {
                "name": "Document",
                "inheritance": {"role": "root", "strategy": "table-per-concrete-subtype"},
                "attributes": [{"name": "id", "type": "int64", "column": "id", "primaryKey": True}],
            },
        ]
    }
    with pytest.raises(RejectionError) as exc:
        validate_family(descriptor)
    assert exc.value.rule == INHERITANCE_MISSING_CONCRETE_SUBTYPE


def test_a_concrete_subtype_with_a_child_is_rejected() -> None:
    # Every check before 7b passes — both parents resolve, there is exactly one
    # root owning the shared table, both concretes reach it, and the family has
    # a concrete. The descriptor carries a second, LATER defect on purpose: `Puppy`
    # declares no tagValue, which the strategy-scoped tag check would report as
    # `inheritance-missing-tag-value`. The concrete parent is reported instead,
    # which pins 7b ahead of the strategy-scoped checks; giving `Puppy` a tagValue
    # would silence that ordering proof.
    descriptor = {
        "entities": [
            _tph_root(),
            {
                "name": "Dog",
                "inheritance": {"role": "concrete-subtype", "parent": "Animal", "tagValue": "dog"},
                "attributes": [{"name": "barkVolume", "type": "int32", "column": "bark_volume"}],
            },
            {
                "name": "Puppy",
                "inheritance": {"role": "concrete-subtype", "parent": "Dog"},
                "attributes": [{"name": "litter", "type": "int32", "column": "litter"}],
            },
        ]
    }
    with pytest.raises(RejectionError) as exc:
        validate_family(descriptor)
    assert exc.value.rule == INHERITANCE_CONCRETE_SUBTYPE_WITH_CHILDREN


def test_concrete_without_abstract_root_is_not_reclassified_as_missing_root() -> None:
    # Guard the taxonomy boundary: m-inheritance-023's descriptor (a concrete subtype
    # whose parent is a plain entity) has zero roots too, but check #6 runs BEFORE the
    # zero-root check, so it MUST still resolve to concrete-without-abstract-root — the
    # missing-root rule is reserved for the abstract-orphan shape with no concrete.
    descriptor = {
        "entities": [
            {
                "name": "Widget",
                "table": "widget",
                "attributes": [{"name": "id", "type": "int64", "column": "id", "primaryKey": True}],
            },
            {
                "name": "Gadget",
                "table": "gadget",
                "inheritance": {"role": "concrete-subtype", "parent": "Widget"},
                "attributes": [
                    {"name": "voltage", "type": "int32", "column": "voltage", "nullable": True}
                ],
            },
        ]
    }
    with pytest.raises(RejectionError) as exc:
        validate_family(descriptor)
    assert exc.value.rule == INHERITANCE_CONCRETE_WITHOUT_ABSTRACT_ROOT


def test_descendant_temporality_under_a_non_temporal_root_is_rejected() -> None:
    # Temporality is a family-wide property (the binding root-ownership
    # decision): a NON-temporal TPH root with an abstract-subtype that
    # declares its own profile MUST be rejected, regardless of the root's own
    # temporal state.
    descriptor = {
        "entities": [
            _tph_root(),
            {
                "name": "Pet",
                "inheritance": {"role": "abstract-subtype", "parent": "Animal"},
                "temporality": "transaction-time",
            },
            {
                "name": "Dog",
                "inheritance": {"role": "concrete-subtype", "parent": "Pet", "tagValue": "dog"},
                "attributes": [
                    {
                        "name": "barkVolume",
                        "type": "int32",
                        "column": "bark_volume",
                        "nullable": True,
                    }
                ],
            },
        ]
    }
    with pytest.raises(RejectionError) as exc:
        validate_family(descriptor)
    assert exc.value.rule == INHERITANCE_TEMPORALITY_NOT_ROOT_OWNED


def test_descendant_temporality_under_a_temporal_root_is_rejected() -> None:
    # A TEMPORAL TPCS root whose concrete subtype widens the profile MUST also
    # be rejected: a descendant may not redeclare, add, remove, override, or
    # shadow the family profile even when the root itself is temporal.
    descriptor = {
        "entities": [
            {
                "name": "Rate",
                "inheritance": {"role": "root", "strategy": "table-per-concrete-subtype"},
                "temporality": "transaction-time",
                "attributes": [
                    {"name": "id", "type": "int64", "column": "id", "primaryKey": True},
                    {"name": "amount", "type": "numeric(18,2)", "column": "amount"},
                ],
            },
            {
                "name": "DepositRate",
                "table": "deposit_rate",
                "inheritance": {"role": "concrete-subtype", "parent": "Rate"},
                "temporality": "bitemporal",
                "attributes": [
                    {"name": "grade", "type": "string", "column": "grade", "nullable": True},
                ],
            },
        ]
    }
    with pytest.raises(RejectionError) as exc:
        validate_family(descriptor)
    assert exc.value.rule == INHERITANCE_TEMPORALITY_NOT_ROOT_OWNED


def test_resolve_effective_definition_inherits_temporality_from_the_root_only() -> None:
    # `DepositRate` declares no `temporality` of its own; the flattened
    # definition surfaces the ROOT's profile (never a nearer, non-root ancestor —
    # a valid descriptor never HAS one, per the invariant above), and with it the
    # root's derived endpoint attributes.
    entity_defs = derive_temporal_structure(
        {
            "entities": [
                {
                    "name": "Rate",
                    "inheritance": {"role": "root", "strategy": "table-per-concrete-subtype"},
                    "temporality": "transaction-time",
                    "attributes": [
                        {"name": "id", "type": "int64", "column": "id", "primaryKey": True},
                    ],
                },
                {
                    "name": "DepositRate",
                    "table": "deposit_rate",
                    "inheritance": {"role": "concrete-subtype", "parent": "Rate"},
                    "attributes": [{"name": "grade", "type": "string", "column": "grade"}],
                },
            ]
        }
    )["entities"]
    resolved = resolve_effective_definition(entity_defs, "DepositRate")
    assert resolved["temporality"] == "transaction-time"
    assert [attribute["column"] for attribute in resolved["attributes"]] == [
        "id",
        "in_z",
        "out_z",
        "grade",
    ]


def test_the_authored_corpus_covers_both_query_and_write_negatives() -> None:
    used = {c.rejected_rule for c in _rejected_cases()}
    # PredicateNode negatives (the path and scope resolver, the value-object
    # contract clauses, the typed-literal MUST, and the bound-ordering MUST).
    # `find-root-value-object` is deliberately absent: a value-object occurrence
    # name is lowercase-initial and an Entity's local name capitalized, so no
    # serialized document can spell a reference rooted at a value object, and the
    # negative is the Predicate schema's (see the regex-level section below).
    assert {
        PATH_UNKNOWN_MEMBER,
        PATH_CROSSES_MANY,
        PATH_TARGET_KIND_MISMATCH,
        PREDICATE_SUBJECT_OUTSIDE_SCOPE,
        "deep-fetch-value-object-segment",
        NEUTRAL_LITERAL_TYPE_MISMATCH,
        BETWEEN_BOUNDS_INVERTED,
    } <= used
    # Write negatives (required attribute / nested VO / type mismatch).
    assert {
        WRITE_REQUIRED_ATTRIBUTE_MISSING,
        WRITE_REQUIRED_VALUE_OBJECT_MISSING,
        WRITE_VALUE_TYPE_MISMATCH,
    } <= used


# --- concrete-subtype WRITE negatives (m-inheritance) -------------------------
#
# A write to an inheritance family is a concrete-subtype write: its accepted fields
# are exactly the target's ancestry chain. `validate_subtype_write` refuses a keyless
# (set-based) payload, a framework-owned metadata field, a sibling / unrelated-branch
# attribute, and an abstract target — each with its own rule, checked payload-shape
# first (keyless -> metadata -> sibling) then target-validity (abstract).


def _payment_model():
    return load_model(_COMPATIBILITY_ROOT, "models/payment.yaml")


def _subtype_write(row: dict[str, Any]) -> None:
    model = _payment_model()
    validate_subtype_write(model.root_entity, model.entity_defs, row)


def test_subtype_write_negatives_are_covered() -> None:
    # The corpus pins all four subtype-write rules as portable rejected cases.
    used = {c.rejected_rule for c in _rejected_cases()}
    assert WRITE_REJECTED_RULES <= used


def test_subtype_write_accepts_a_valid_concrete_payload() -> None:
    # A keyed payload whose fields all fit a concrete subtype's ancestry chain, aimed at
    # that concrete subtype, is accepted (no raise). CardPayment is the model's second
    # entity, so resolve it explicitly rather than via root_entity (the abstract root).
    model = _payment_model()
    card = model.entity("CardPayment")
    validate_subtype_write(
        card, model.entity_defs, {"id": 10, "amount": 200.00, "cardNetwork": "Visa"}
    )


def test_subtype_write_is_noop_on_non_inheritance_entity() -> None:
    # A non-inheritance entity is out of scope — value-object write validation owns it.
    entity = _customer_entity()
    validate_subtype_write(entity, [entity.definition], {"id": 1, "name": "Ada"})  # no raise


def test_subtype_write_rejects_sibling_attribute() -> None:
    with pytest.raises(RejectionError) as exc:
        _subtype_write({"id": 10, "amount": 200.00, "cardNetwork": "Visa", "tendered": 25.00})
    assert exc.value.rule == SUBTYPE_WRITE_SIBLING_ATTRIBUTE


def test_subtype_write_leaves_names_outside_the_family_to_member_validation() -> None:
    model = load_model(_COMPATIBILITY_ROOT, "models/dormant-position-layout-twin-columns.yaml")
    validate_subtype_write(
        model.entity("Widget"), model.entity_defs, {"id": 1, "sketch": "other family", "unknown": 1}
    )


def test_subtype_write_rejects_metadata_field() -> None:
    with pytest.raises(RejectionError) as exc:
        _subtype_write({"id": 10, "amount": 200.00, "tagValue": "card"})
    assert exc.value.rule == SUBTYPE_WRITE_METADATA_FIELD


def test_subtype_write_rejects_tag_column_in_payload() -> None:
    # The raw tag column name (`kind`) is framework-owned metadata too.
    with pytest.raises(RejectionError) as exc:
        _subtype_write({"id": 10, "amount": 200.00, "kind": "card"})
    assert exc.value.rule == SUBTYPE_WRITE_METADATA_FIELD


def test_subtype_write_rejects_abstract_target() -> None:
    with pytest.raises(RejectionError) as exc:
        _subtype_write({"id": 10, "amount": 200.00, "cardNetwork": "Visa"})
    assert exc.value.rule == ABSTRACT_WRITE_TARGET


def test_subtype_write_rejects_keyless_set_based_write() -> None:
    with pytest.raises(RejectionError) as exc:
        _subtype_write({"amount": 200.00, "cardNetwork": "Visa"})
    assert exc.value.rule == SUBTYPE_WRITE_SET_BASED_UNSUPPORTED


# --- keyed-instruction shape (m-unit-work) ------------------------------------
#
# The third `when.write` form. Unlike a bare write row it names its own entity, so
# the judgement is about the instruction's shape against THAT target's temporal
# profile rather than about a payload against the model's default write root.


def _lease_model():
    return load_model(_COMPATIBILITY_ROOT, "models/lease.yaml")


def _rejected_keyed_doc(instruction: dict[str, Any], rule: str) -> Case:
    raw = {
        "model": "models/lease.yaml",
        "tags": ["m-unit-work"],
        "shape": "rejected",
        "when": {"write": instruction},
        "then": {"rejectedRule": rule},
    }
    return Case(path=Path("m-unit-work-999-x.yaml"), raw=raw, model=_lease_model())


def test_keyed_writes_accept_plural_rows_on_a_temporal_target() -> None:
    # Each row is its own one-row keyed instruction, so a temporal target admits
    # several in one step.
    instruction = {
        "mutation": "amend",
        "entity": "Lease",
        "rows": [{"id": 1, "term": "annual"}, {"id": 2, "term": "monthly"}],
    }
    validate_keyed_write(_lease_model().entity("Lease"), instruction)


@pytest.mark.parametrize(
    ("model", "member", "mutation"),
    [
        (model, member, mutation)
        for model, member in [
            ("account", "version"),
            ("position", "txStart"),
            ("position", "txEnd"),
            ("position", "validStart"),
            ("position", "validEnd"),
        ]
        for mutation in ["amend", "amendUntil", "replace", "replaceUntil"]
        if model == "position" or not mutation.endswith("Until")
    ],
)
def test_keyed_assignment_refuses_each_framework_owned_role(
    model: str, member: str, mutation: str
) -> None:
    entity = load_model(_COMPATIBILITY_ROOT, f"models/{model}.yaml").root_entity
    instruction: dict[str, Any] = {
        "mutation": mutation,
        "rows": [{"id": 1, member: {"invalid": "value"}}],
    }
    if model == "position":
        instruction["validFrom"] = "2024-03-01T00:00:00.000000Z"
        if mutation.endswith("Until"):
            instruction["until"] = "2024-04-01T00:00:00.000000Z"
    with pytest.raises(RejectionError) as caught:
        validate_keyed_write(entity, instruction)
    assert caught.value.rule == FRAMEWORK_OWNED_MEMBER_ASSIGNED
    assert member in caught.value.detail


def test_keyed_assignment_detects_the_version_by_role() -> None:
    entity = Entity(
        definition={
            "name": "Ledger",
            "attributes": [
                {"name": "id", "type": "int64", "primaryKey": True},
                {"name": "version", "type": "int32"},
                {"name": "revisionToken", "type": "int32", "optimisticLocking": True},
            ],
        }
    )
    validate_keyed_write(entity, {"mutation": "amend", "rows": [{"id": 1, "version": 7}]})
    with pytest.raises(RejectionError) as caught:
        validate_keyed_write(entity, {"mutation": "amend", "rows": [{"id": 1, "revisionToken": 7}]})
    assert caught.value.rule == FRAMEWORK_OWNED_MEMBER_ASSIGNED


@pytest.mark.parametrize("value", [{"computed": "initialVersion"}, {"increment": 1}])
def test_no_document_admits_a_framework_owned_assignment(value: dict[str, Any]) -> None:
    entity = load_model(_COMPATIBILITY_ROOT, "models/account.yaml").root_entity
    with pytest.raises(RejectionError) as caught:
        validate_keyed_write(entity, {"mutation": "amend", "rows": [{"id": 1, "version": value}]})
    assert caught.value.rule == FRAMEWORK_OWNED_MEMBER_ASSIGNED


def test_keyed_insert_refuses_an_authored_framework_owned_member() -> None:
    entity = load_model(_COMPATIBILITY_ROOT, "models/account.yaml").root_entity
    with pytest.raises(RejectionError) as caught:
        validate_keyed_write(entity, {"mutation": "insert", "rows": [{"id": 1, "version": 7}]})
    assert caught.value.rule == FRAMEWORK_OWNED_MEMBER_ASSIGNED


def test_keyed_assignment_judges_every_non_temporal_row() -> None:
    entity = load_model(_COMPATIBILITY_ROOT, "models/account.yaml").root_entity
    with pytest.raises(RejectionError) as caught:
        validate_keyed_write(
            entity,
            {"mutation": "amend", "rows": [{"id": 1, "owner": "Ada"}, {"id": 2, "version": 7}]},
        )
    assert caught.value.rule == FRAMEWORK_OWNED_MEMBER_ASSIGNED


def test_rejected_keyed_assignment_refuses_an_owned_name_before_an_unknown_name() -> None:
    case = Case(
        path=Path("m-concurrency-999-row-order.yaml"),
        raw={
            "model": "models/account.yaml",
            "tags": ["m-concurrency"],
            "shape": "rejected",
            "when": {
                "write": {
                    "mutation": "amend",
                    "entity": "parallax.compatibility.Account",
                    "row": {"id": 1, "version": 7, "unknown": 9},
                }
            },
            "then": {"rejectedRule": FRAMEWORK_OWNED_MEMBER_ASSIGNED},
        },
        model=load_model(_COMPATIBILITY_ROOT, "models/account.yaml"),
    )
    run_case(case, None)


def test_runner_fails_when_a_keyed_instruction_is_accepted() -> None:
    # An admissible temporal amendment authored as rejected: the validator accepts
    # it, so the expected pre-SQL rejection never happens.
    case = _rejected_keyed_doc(
        {"mutation": "amend", "entity": "Lease", "row": {"id": 1, "term": "annual"}},
        FRAMEWORK_OWNED_MEMBER_ASSIGNED,
    )
    with pytest.raises(CaseFailure, match="did not match its pre-SQL refusal"):
        run_case(case, None)


def test_runner_fails_when_a_keyed_instruction_names_an_undeclared_entity() -> None:
    # A keyed instruction resolves against the handle it authored and nothing else,
    # so an unknown handle is an authoring failure rather than a silent fallback to
    # the model's default write root.
    case = _rejected_keyed_doc(
        {"mutation": "amend", "entity": "Sublease", "row": {"id": 1}},
        FRAMEWORK_OWNED_MEMBER_ASSIGNED,
    )
    with pytest.raises(CaseFailure, match="does not declare"):
        run_case(case, None)


def test_keyed_instruction_applicability_precedes_undeclared_members() -> None:
    case = _rejected_keyed_doc(
        {"mutation": "delete", "entity": "Lease", "row": {"id": 1, "notAMember": 7}},
        FRAMEWORK_OWNED_MEMBER_ASSIGNED,
    )
    with pytest.raises(CaseFailure, match="a temporal target takes no delete"):
        run_case(case, None)


@pytest.mark.parametrize(
    "mutate",
    [
        pytest.param(lambda entities: entities[1].update(colour="brown"), id="unrelated-property"),
        pytest.param(
            lambda entities: entities[1]["inheritance"].update(tag={"column": "kind"}),
            id="role-foreign-key",
        ),
        pytest.param(
            lambda entities: entities[1]["attributes"][0].update(name="licenseId\n"),
            id="ecma-pattern",
        ),
    ],
)
def test_a_family_shape_beside_another_violation_leaves_the_schemas_refusal_standing(
    mutate: Callable[[list[dict[str, Any]]], None],
) -> None:
    path = (
        _COMPATIBILITY_ROOT
        / "cases"
        / "m-inheritance-029-rejected-abstract-subtype-with-table.yaml"
    )
    case = load_case(_COMPATIBILITY_ROOT, path)
    raw = copy.deepcopy(case.raw)
    mutate(raw["when"]["model"]["entities"])
    with pytest.raises(CaseFailure, match="schema's refusal stands"):
        run_case(dataclasses.replace(case, raw=raw), None)


def _mutable_rejection(prefix: str) -> Case:
    (path,) = (_COMPATIBILITY_ROOT / "cases").glob(f"{prefix}-*.yaml")
    return copy.deepcopy(load_case(_COMPATIBILITY_ROOT, path))


@pytest.mark.parametrize(
    "mutate",
    [
        pytest.param(lambda issues: issues.pop(), id="missing"),
        pytest.param(lambda issues: issues.append(issues[0]), id="duplicate"),
        pytest.param(
            lambda issues: issues.append({**issues[0], "location": {"entity": "billing.Other"}}),
            id="extra",
        ),
        pytest.param(lambda issues: issues.reverse(), id="order"),
        pytest.param(lambda issues: issues[0].update(code=issues[1]["code"]), id="code"),
        pytest.param(
            lambda issues: issues[0].update(location={"entity": "Refund"}), id="namespace"
        ),
        pytest.param(lambda issues: issues[0]["related"].reverse(), id="related-order"),
        pytest.param(lambda issues: issues[0].pop("related"), id="missing-related"),
        pytest.param(lambda issues: issues[0].update(message="unexpected"), id="message"),
    ],
)
def test_formation_requires_the_complete_ordered_issues(
    mutate: Callable[[list[dict[str, Any]]], None],
) -> None:
    case = _mutable_rejection("m-pk-gen-027")
    mutate(case.then["rejectedIssues"])
    with pytest.raises(CaseFailure):
        run_case(case, None)


def test_one_rule_cannot_stand_for_multiple_occurrences_of_that_rule() -> None:
    case = _mutable_rejection("m-relationship-017")
    case.then["rejectedRule"] = case.then.pop("rejectedIssues")[0]["code"]
    with pytest.raises(CaseFailure, match="formation returned"):
        run_case(case, None)


def test_reverse_issues_use_canonical_identity_and_order_for_relative_peers() -> None:
    case = _mutable_rejection("m-relationship-017")
    entities = case.when["model"]["entities"]
    entities.reverse()
    for entity in entities:
        entity["namespace"] = "billing"
    for issue in case.then["rejectedIssues"]:
        for location in (issue["location"], *issue["related"]):
            location["relationship"] = "billing." + location["relationship"]
    run_case(case, None)


def test_model_changes_cannot_be_hidden_by_the_expected_issues() -> None:
    case = _mutable_rejection("m-pk-gen-027")
    del case.when["model"]["entities"][1]["attributes"][0]["pkGeneration"]
    with pytest.raises(CaseFailure, match="inheritance-primary-key-multiple"):
        run_case(case, None)


@pytest.mark.parametrize(
    "prefix",
    [
        "m-pk-gen-015",
        "m-inheritance-031",
        "m-storage-layout-003",
        "m-relationship-005",
        "m-relationship-010",
    ],
)
@pytest.mark.parametrize("reverse_first", [False, True])
def test_a_single_rule_cannot_hide_independent_reverse_issues(
    prefix: str, reverse_first: bool
) -> None:
    case = _mutable_rejection(prefix)
    entities = case.when["model"]["entities"]
    reverse = _mutable_rejection("m-relationship-017").when["model"]["entities"]
    case.when["model"]["entities"] = reverse + entities if reverse_first else entities + reverse
    with pytest.raises(CaseFailure, match="relationship-reverse-cycle"):
        run_case(case, None)


def test_a_missing_tag_cannot_hide_an_extra_family_key() -> None:
    case = _mutable_rejection("m-inheritance-031")
    case.when["model"]["entities"][1]["attributes"][0]["primaryKey"] = True
    with pytest.raises(CaseFailure, match="inheritance-primary-key-multiple"):
        run_case(case, None)


def test_formation_still_checks_materialization_for_a_model_with_reverse_issues() -> None:
    case = _mutable_rejection("m-relationship-017")
    case.when["model"]["entities"][1]["attributes"].append(
        {"name": "another", "type": "int64", "column": "id"}
    )
    with pytest.raises(CaseFailure, match=INHERITANCE_MATERIALIZATION_KEY_COLLISION):
        run_case(case, None)


@pytest.mark.parametrize("single_rule", [False, True])
def test_an_allocator_conflict_cannot_displace_or_hide_located_issues(single_rule: bool) -> None:
    case = _mutable_rejection("m-pk-gen-027")
    root = case.when["model"]["entities"][0]
    root["attributes"][0]["pkGeneration"] = {
        "strategy": "key-sequence",
        "name": "refund_seq",
        "batchSize": 2,
    }
    if single_rule:
        case.raw["then"] = {"rejectedRule": "pk-gen-key-sequence-conflict"}
    with pytest.raises(CaseFailure, match="pk-gen-key-sequence-conflict"):
        run_case(case, None)


def test_descendant_persistence_requires_exactly_one_refusal() -> None:
    case = _mutable_rejection("m-inheritance-192")
    case.when["model"]["entities"][1]["attributes"] = [
        {"name": "secondId", "type": "int64", "primaryKey": True}
    ]
    with pytest.raises(CaseFailure, match="exactly one issue"):
        run_case(case, None)


def test_table_and_persistence_prohibitions_at_the_same_path_are_two_violations() -> None:
    case = _mutable_rejection("m-inheritance-029")
    case.when["model"]["entities"][1]["persistence"] = "read-write"
    with pytest.raises(CaseFailure, match="schema's refusal stands"):
        run_case(case, None)


def test_restoring_the_missing_dimension_removes_the_temporal_refusal() -> None:
    case = _mutable_rejection("m-temporal-read-024")
    case.when["objectQuery"]["temporal"]["valid-time"] = {"asOf": "2024-03-01T00:00:00.000000Z"}
    with pytest.raises(CaseFailure, match="ACCEPTED"):
        run_case(case, None)


@pytest.mark.parametrize("case", _rejected_cases(), ids=[c.path.stem for c in _rejected_cases()])
def test_rejected_case_is_refused_pre_sql_db_free(case: Case) -> None:
    # `None` is a safe stand-in for the provider: a rejected case is refused with NO
    # database (no dialect / provisioning / execution is reached).
    run_case(case, None)


def test_the_dialect_free_and_dialect_executed_cases_partition_the_harness_lane() -> None:
    # Each side is the selection its runner really parametrizes over — this module's
    # `_rejected_cases`, the evolution runner's own selection, and
    # `dialect_executed_cases`, which is what the
    # dialect-parametrized runner collects. The lane they must cover is recomputed
    # here from `discover_cases`, so an exclusion added to any selection strands
    # the cases it drops instead of shrinking both sides of the comparison at once.
    discovered = discover_cases(_COMPATIBILITY_ROOT)
    harness_lane = {c.path for c in discovered if c.lane != "api-conformance"}
    rejected = {c.path for c in _rejected_cases()}
    evolution = {c.path for c in discovered if c.is_evolution}
    dialect_executed = {c.path for c in dialect_executed_cases(_COMPATIBILITY_ROOT)}

    assert rejected, "no rejected cases discovered under core/compatibility/cases"
    assert evolution, "no evolution cases discovered under core/compatibility/cases"
    assert dialect_executed, "no dialect-executed cases discovered under core/compatibility/cases"
    assert rejected <= harness_lane, (
        "a rejected case outside the harness lane would be run here and nowhere else"
    )
    assert evolution <= harness_lane, (
        "an evolution case outside the harness lane would be run here and nowhere else"
    )
    assert rejected.isdisjoint(dialect_executed)
    assert evolution.isdisjoint(dialect_executed)
    assert rejected.isdisjoint(evolution)
    assert rejected | evolution | dialect_executed == harness_lane


# --- persistence admission (m-unit-work "Writes to a ReadOnly family") -------
#
# The effective mode is the root's, derived independently here from the authored
# descriptor, and a write of any form to a read-only family is refused before any
# other judgement of it.


def _standalone_model(persistence: str | None) -> Model:
    entity: dict[str, Any] = {
        "name": "Ledger",
        "namespace": "parallax.compatibility",
        "table": "ledger",
        "attributes": [
            {"name": "id", "type": "int64", "primaryKey": True},
            {"name": "note", "type": "string"},
        ],
    }
    if persistence is not None:
        entity["persistence"] = persistence
    return Model(path=Path("models/ledger.yaml"), descriptor={"entity": entity})


def _family_model(persistence: str | None) -> Model:
    root: dict[str, Any] = {
        "name": "Archive",
        "namespace": "parallax.compatibility",
        "table": "archive",
        "inheritance": {
            "role": "root",
            "strategy": "table-per-hierarchy",
            "tag": {"column": "kind"},
        },
        "attributes": [
            {"name": "id", "type": "int64", "primaryKey": True},
            {"name": "title", "type": "string"},
        ],
    }
    if persistence is not None:
        root["persistence"] = persistence
    return Model(
        path=Path("models/archive.yaml"),
        descriptor={
            "entities": [
                root,
                {
                    "name": "Record",
                    "namespace": "parallax.compatibility",
                    "inheritance": {"role": "abstract-subtype", "parent": "Archive"},
                    "attributes": [{"name": "filed", "type": "string"}],
                },
                {
                    "name": "Deed",
                    "namespace": "parallax.compatibility",
                    "inheritance": {
                        "role": "concrete-subtype",
                        "parent": "Record",
                        "tagValue": "deed",
                    },
                    "attributes": [{"name": "parcel", "type": "string"}],
                },
                {
                    "name": "Letter",
                    "namespace": "parallax.compatibility",
                    "inheritance": {
                        "role": "concrete-subtype",
                        "parent": "Archive",
                        "tagValue": "letter",
                    },
                    "attributes": [{"name": "sender", "type": "string"}],
                },
            ]
        },
    )


_FAMILY_POSITIONS = ("Archive", "Record", "Deed", "Letter")


@pytest.mark.parametrize(
    ("persistence", "expected"),
    [(None, "read-write"), ("read-write", "read-write"), ("read-only", "read-only")],
)
def test_a_standalone_entity_is_judged_by_its_own_mode(
    persistence: str | None, expected: str
) -> None:
    entity = _standalone_model(persistence).entity("Ledger")
    assert entity.effective_persistence == expected
    if expected == "read-only":
        with pytest.raises(RejectionError) as refused:
            validate_write_persistence(entity)
        assert refused.value.rule == READ_ONLY_WRITE_TARGET
    else:
        validate_write_persistence(entity)


@pytest.mark.parametrize("position", _FAMILY_POSITIONS)
def test_every_position_of_a_read_only_family_carries_the_roots_mode(position: str) -> None:
    # Only the root declares the mode; every descendant, abstract or concrete,
    # behaves as the root's.
    entity = _family_model("read-only").entity(position)
    assert entity.effective_persistence == "read-only"
    with pytest.raises(RejectionError) as refused:
        validate_write_persistence(entity)
    assert refused.value.rule == READ_ONLY_WRITE_TARGET


@pytest.mark.parametrize("persistence", [None, "read-write"])
@pytest.mark.parametrize("position", _FAMILY_POSITIONS)
def test_every_position_of_a_read_write_family_admits_writes(
    position: str, persistence: str | None
) -> None:
    entity = _family_model(persistence).entity(position)
    assert entity.effective_persistence == "read-write"
    validate_write_persistence(entity)


def test_the_authored_descendant_declaration_stays_unchanged() -> None:
    entity = _family_model("read-only").entity("Deed")
    assert "persistence" not in entity.definition
    assert entity.runtime_facts["persistence"] == "read-only"


def _rejected_write_case(model: Model, write: dict[str, Any], rule: str) -> Case:
    raw = {
        "model": str(model.path),
        "tags": ["m-unit-work"],
        "shape": "rejected",
        "when": {"write": write},
        "then": {"rejectedRule": rule},
    }
    return Case(path=Path("m-unit-work-999-x.yaml"), raw=raw, model=model)


@pytest.mark.parametrize(
    ("model", "write"),
    [
        # A bare row missing a required member: persistence precedes the walk.
        (_standalone_model("read-only"), {"id": 1}),
        # A keyed insert at the abstract root: persistence precedes the subtype rules.
        (
            _family_model("read-only"),
            {"mutation": "insert", "entity": "Archive", "row": {"id": 1, "title": "t"}},
        ),
        # A keyed amendment naming a sibling branch's member.
        (
            _family_model("read-only"),
            {"mutation": "amend", "entity": "Letter", "row": {"id": 1, "parcel": "p"}},
        ),
        # A keyed amendment naming no declared member: persistence precedes honesty.
        (
            _standalone_model("read-only"),
            {"mutation": "amend", "entity": "Ledger", "row": {"id": 1, "nothing": 1}},
        ),
    ],
    ids=["bare-row", "keyed-abstract-root", "keyed-sibling-member", "keyed-undeclared-member"],
)
def test_the_runner_judges_persistence_before_every_other_write_check(
    model: Model, write: dict[str, Any]
) -> None:
    run_case(_rejected_write_case(model, write, READ_ONLY_WRITE_TARGET), None)


def test_the_runner_keeps_read_write_ordering_unchanged() -> None:
    write = {"mutation": "insert", "entity": "Archive", "row": {"id": 1, "title": "t"}}
    run_case(_rejected_write_case(_family_model(None), write, ABSTRACT_WRITE_TARGET), None)


# --- the rejected target instruction (m-case-format Rejected cases) ---------
#
# A singular `row` names a target instruction, judged against the entity it names:
# persistence admission first, then the one target validator static case
# validation also asks, whose details are authoring failures rather than rules.


def _read_only_family() -> Model:
    return load_model(_COMPATIBILITY_ROOT, "models/read-only-inheritance.yaml")


def _vehicle() -> Model:
    return load_model(_COMPATIBILITY_ROOT, "models/vehicle.yaml")


@pytest.mark.parametrize(
    "write",
    [
        {"mutation": "amend", "entity": "Magazine", "row": {"id": 1}, "ifVersion": 1},
        # A destructive verb naming more than the key, and no revision at all: both
        # unclassified target defects, neither weighed for a read-only family.
        {"mutation": "delete", "entity": "Periodical", "row": {"id": 1, "title": "t"}},
        {"mutation": "replace", "entity": "Publication", "row": {"id": 1}, "ifVersion": 1},
    ],
    ids=["concrete-subtype", "abstract-subtype", "abstract-root"],
)
def test_a_target_instruction_to_a_read_only_family_is_refused_first(
    write: dict[str, Any],
) -> None:
    run_case(_rejected_write_case(_read_only_family(), write, READ_ONLY_WRITE_TARGET), None)


@pytest.mark.parametrize("row", [{"id": None}, {"title": "t"}], ids=["null-key", "absent-key"])
def test_a_target_key_naming_no_object_to_a_read_only_family_is_refused_as_read_only(
    row: dict[str, Any],
) -> None:
    write = {"mutation": "amend", "entity": "Magazine", "row": row, "ifVersion": 1}
    run_case(_rejected_write_case(_read_only_family(), write, READ_ONLY_WRITE_TARGET), None)


@pytest.mark.parametrize(
    "write",
    [
        {"mutation": "terminate", "entity": "Car", "row": {"id": None}, "ifVersion": 1},
        {"mutation": "amend", "entity": "Car", "row": {"id": None, "bogus": 1}, "ifTxStart": "x"},
    ],
    ids=["inapplicable-verb", "undeclared-member-and-misstated-revision"],
)
def test_a_null_target_key_is_graded_ahead_of_every_unclassified_defect(
    write: dict[str, Any],
) -> None:
    run_case(_rejected_write_case(_vehicle(), write, WRITE_REQUIRED_ATTRIBUTE_MISSING), None)


def test_a_predicate_replacement_carrying_a_row_stays_predicate_selected() -> None:
    write = {
        "mutation": "replace",
        "target": {
            "entity": "Magazine",
            "predicate": {"eq": {"path": "Magazine.id", "value": 1}},
        },
        "row": {"title": "t"},
    }
    run_case(_rejected_write_case(_read_only_family(), write, READ_ONLY_WRITE_TARGET), None)


def test_a_read_write_target_instruction_accepted_fails_the_rejected_case() -> None:
    write = {"mutation": "amend", "entity": "Car", "row": {"id": 1, "doors": 4}, "ifVersion": 1}
    with pytest.raises(CaseFailure, match="target instruction did not match"):
        run_case(_rejected_write_case(_vehicle(), write, READ_ONLY_WRITE_TARGET), None)


@pytest.mark.parametrize(
    ("write", "detail"),
    [
        (
            {"mutation": "amend", "entity": "Car", "row": {"id": 1}, "ifTxStart": "x"},
            "takes `ifVersion`",
        ),
        ({"mutation": "terminate", "entity": "Car", "row": {"id": 1}, "ifVersion": 1}, "no `"),
        (
            {"mutation": "terminate", "entity": "Car", "row": {"doors": 4}, "ifVersion": 1},
            "states every primary-key member",
        ),
        (
            {"mutation": "amend", "entity": "Car", "row": {"id": 1, "bogus": 1}, "ifVersion": 1},
            "names no assignable",
        ),
        ({"mutation": "amend", "entity": "Bus", "row": {"id": 1}, "ifVersion": 1}, "Bus"),
    ],
    ids=[
        "misstated-revision",
        "inapplicable-verb",
        "absent-key-before-inapplicable-verb",
        "undeclared-member",
        "entity",
    ],
)
def test_an_unclassified_target_defect_is_a_case_authoring_failure(
    write: dict[str, Any], detail: str
) -> None:
    with pytest.raises(CaseFailure, match=detail):
        run_case(_rejected_write_case(_vehicle(), write, READ_ONLY_WRITE_TARGET), None)


def _account() -> Model:
    return load_model(_COMPATIBILITY_ROOT, "models/account.yaml")


def _position() -> Model:
    return load_model(_COMPATIBILITY_ROOT, "models/position.yaml")


@pytest.mark.parametrize(
    ("model", "write", "detail"),
    [
        (
            _account,
            {"mutation": "amend", "entity": "Account", "row": {"id": "k", "version": 2}},
            "framework-owned fields may not be assigned",
        ),
        (
            _account,
            {"mutation": "amend", "entity": "Account", "row": {"id": "k", "bogus": 1}},
            "names no assignable",
        ),
        (
            _account,
            {"mutation": "delete", "entity": "Account", "row": {"id": "k", "owner": "Ada"}},
            "names its key alone",
        ),
        (
            _position,
            {
                "mutation": "amendUntil",
                "entity": "Position",
                "row": {"id": "k"},
                "ifTxStart": "2024-01-01T00:00:00Z",
                "validFrom": "2024-06-01T00:00:00Z",
                "until": "2024-03-01T00:00:00Z",
            },
            "validFrom must precede until",
        ),
    ],
    ids=["framework-owned-name", "undeclared-name", "destructive-extra", "reversed-window"],
)
def test_a_target_name_or_window_defect_precedes_its_key_literal(
    model: Callable[[], Model], write: dict[str, Any], detail: str
) -> None:
    write = {"ifVersion": 1, **write} if model is _account else write
    with pytest.raises(CaseFailure, match=detail):
        run_case(_rejected_write_case(model(), write, NEUTRAL_LITERAL_TYPE_MISMATCH), None)


@pytest.mark.parametrize(
    "member", ["validFrom", "until", "ifTxStart"], ids=["valid-from", "until", "if-tx-start"]
)
def test_a_target_instant_its_codec_refuses_precedes_its_key_literal(member: str) -> None:
    write = {
        "mutation": "amendUntil",
        "entity": "Position",
        "row": {"id": "k"},
        "ifTxStart": "2024-01-01T00:00:00Z",
        "validFrom": "2024-03-01T00:00:00Z",
        "until": "2024-06-01T00:00:00Z",
    }
    write[member] = write[member].replace("Z", "+00:00")
    with pytest.raises(CaseFailure, match=f"{member} must state a canonical finite timestamp"):
        run_case(_rejected_write_case(_position(), write, NEUTRAL_LITERAL_TYPE_MISMATCH), None)


def test_a_target_write_of_an_abstract_root_precedes_its_key_literal() -> None:
    model = load_model(_COMPATIBILITY_ROOT, "models/rate.yaml")
    write = {
        "mutation": "amend",
        "entity": "Rate",
        "row": {"id": "bad-key"},
        "ifTxStart": "2024-01-01T00:00:00Z",
        "validFrom": "2024-03-01T00:00:00Z",
    }
    run_case(_rejected_write_case(model, write, ABSTRACT_WRITE_TARGET), None)


def test_a_target_window_precedes_its_revision() -> None:
    write = {"mutation": "amend", "entity": "Account", "row": {"id": 1}, "validFrom": "x"}
    with pytest.raises(CaseFailure, match="takes no Valid-Time window"):
        run_case(_rejected_write_case(_account(), write, NEUTRAL_LITERAL_TYPE_MISMATCH), None)


def test_a_keyed_destructive_row_states_its_key_alone() -> None:
    write = {"mutation": "delete", "entity": "Account", "row": {"id": 1, "owner": "Ada"}}
    with pytest.raises(CaseFailure, match="names its object by its key alone"):
        run_case(_rejected_write_case(_account(), write, NEUTRAL_LITERAL_TYPE_MISMATCH), None)
    with pytest.raises(KeyedWriteApplicabilityError, match="key alone"):
        validate_keyed_write(_account().root_entity, {"mutation": "delete", "rows": [write["row"]]})
    validate_keyed_write(
        _account().root_entity,
        {"mutation": "delete", "rows": [{"id": 1, "observedVersion": 3}]},
    )


def _late_key() -> Model:
    entity: dict[str, Any] = {
        "name": "Tally",
        "namespace": "parallax.compatibility",
        "table": "tally",
        "attributes": [
            {"name": "label", "type": "string"},
            {"name": "id", "type": "int64", "primaryKey": True},
        ],
    }
    return Model(path=Path("models/tally.yaml"), descriptor={"entity": entity})


@pytest.mark.parametrize(
    ("mutation", "rule"),
    [
        ("replace", NEUTRAL_LITERAL_TYPE_MISMATCH),
        ("insert", WRITE_REQUIRED_ATTRIBUTE_MISSING),
    ],
)
def test_a_keyed_replacement_judges_its_key_first_and_an_opening_in_member_order(
    mutation: str, rule: str
) -> None:
    write = {"mutation": mutation, "entity": "Tally", "row": {"id": "k"}}
    run_case(_rejected_write_case(_late_key(), write, rule), None)


@pytest.mark.parametrize(
    ("write", "form"),
    [
        (
            {
                "mutation": "amend",
                "entity": "Magazine",
                "rows": [{"id": 1}],
                "row": {"id": 1},
                "ifVersion": 1,
            },
            "targetWriteInstruction",
        ),
        (
            {
                "mutation": "amend",
                "target": {"entity": "Magazine", "predicate": {"true": {}}},
                "assignments": [],
                "rows": [{"id": 1}],
            },
            "predicateWriteInstruction",
        ),
        ({"entity": "Magazine", "row": {"id": 1}}, "keyedWriteInstruction"),
        ({"entity": "Magazine", "row": {"id": 1}, "ifVersion": 1}, "targetWriteInstruction"),
        (
            {"mutation": "amend", "entity": "Magazine", "row": 1, "ifVersion": 1},
            "targetWriteInstruction",
        ),
    ],
    ids=[
        "rows-and-row",
        "target-and-rows",
        "keyed-without-mutation",
        "target-without-mutation",
        "non-object-row",
    ],
)
def test_an_instruction_not_whole_against_its_form_is_refused_before_any_judgement(
    write: dict[str, Any], form: str
) -> None:
    # Each is a write to a read-only family, so grading whichever form the dispatch
    # reached, or the members it happened to carry, would report the very rule the
    # case names.
    with pytest.raises(CaseFailure, match=f"is not a whole `{form}`"):
        run_case(_rejected_write_case(_read_only_family(), write, READ_ONLY_WRITE_TARGET), None)


def test_a_corpus_keyed_instruction_missing_its_mutation_fails_its_run() -> None:
    # The corpus schema sweep refuses this document too; the run refuses it without it.
    path = _COMPATIBILITY_ROOT / "cases" / "m-unit-work-066-rejected-read-only-keyed-insert.yaml"
    loaded = load_case(_COMPATIBILITY_ROOT, path)
    raw = copy.deepcopy(loaded.raw)
    del raw["when"]["write"]["mutation"]
    case = dataclasses.replace(loaded, raw=frozen_view(raw))
    with pytest.raises(CaseFailure, match="is not a whole `keyedWriteInstruction`"):
        run_case(case, None)


def test_a_member_named_row_inside_an_instruction_keeps_its_meaning() -> None:
    # The reservation is positional, so a keyed instruction's own row names a domain
    # member `row` freely; the instruction is still keyed and still judged first by
    # its family's Persistence Mode.
    model = _standalone_model("read-only")
    entity = dict(model.descriptor["entity"])
    entity["attributes"] = [*entity["attributes"], {"name": "row", "type": "int32"}]
    model = Model(path=model.path, descriptor={"entity": entity})
    write = {"mutation": "amend", "entity": "Ledger", "row": {"id": 1, "row": 2}}
    run_case(_rejected_write_case(model, write, READ_ONLY_WRITE_TARGET), None)


# --- the validators ACCEPT valid inputs (no false rejections) ---------------


def _validate(model: str, target: str, predicate: dict[str, Any]) -> None:
    """Judge ``predicate`` at the queried position ``target`` of ``model``."""
    entity_defs = load_model(_COMPATIBILITY_ROOT, model).entity_defs
    validate_query_positions(Family(entity_defs), {"target": target, "predicate": predicate})


def _customer(predicate: dict[str, Any]) -> None:
    _validate("models/customer.yaml", "parallax.compatibility.Customer", predicate)


def _order(predicate: dict[str, Any]) -> None:
    _validate("models/orders.yaml", "parallax.compatibility.Order", predicate)


def _item(predicate: dict[str, Any]) -> None:
    _validate("models/orders.yaml", "parallax.compatibility.OrderItem", predicate)


def _collection(predicate: dict[str, Any]) -> None:
    _validate(
        "models/scalar-collection-layout-twin-columns.yaml",
        "parallax.compatibility.CollectionTwinItem",
        predicate,
    )


def _rule(check: Any, predicate: dict[str, Any]) -> str:
    with pytest.raises(RejectionError) as exc:
        check(predicate)
    return exc.value.rule


def _phones(where: dict[str, Any]) -> dict[str, Any]:
    return {"any": {"path": "parallax.compatibility.Customer.address.phones", "where": where}}


def test_validate_predicate_accepts_a_relationship_match_in_its_target_scope() -> None:
    _item(
        {
            "notExists": {
                "path": "parallax.compatibility.OrderItem.order",
                "where": {"any": {"path": "items", "where": {"eq": {"path": "sku", "value": "x"}}}},
            }
        }
    )


def test_validate_predicate_accepts_valid_paths_and_scopes() -> None:
    _customer({"eq": {"path": "parallax.compatibility.Customer.address.city", "value": "Oslo"}})
    _customer(
        {
            "greaterThanEquals": {
                "path": "parallax.compatibility.Customer.address.geo.elevation",
                "value": 5,
            }
        }
    )
    _customer({"isNull": {"path": "parallax.compatibility.Customer.address.geo.point.lat"}})
    _customer(
        _phones(
            {
                "and": {
                    "operands": [
                        {"eq": {"path": "type", "value": "home"}},
                        {"between": {"path": "number", "lower": "555-9000", "upper": "555-9999"}},
                        {"notIn": {"path": "type", "values": ["work"]}},
                    ]
                }
            }
        )
    )
    _customer({"none": {"path": "parallax.compatibility.Customer.address.phones"}})
    _customer({"exists": {"path": "parallax.compatibility.Customer.address"}})
    _customer({"eq": {"path": "parallax.compatibility.Customer.name", "value": "Ada"}})
    _order(
        {
            "all": {
                "path": "parallax.compatibility.Order.items",
                "where": {
                    "any": {
                        "path": "statuses",
                        "where": {"eq": {"path": "code", "value": "PACKED"}},
                    }
                },
            }
        }
    )
    _collection(
        {
            "any": {
                "path": "parallax.compatibility.CollectionTwinItem.parts",
                "where": {"all": {"path": "marks", "where": {"greaterThan": {"value": 0}}}},
            }
        }
    )
    _collection({"none": {"path": "parallax.compatibility.CollectionTwinItem.tags"}})


_SIBLING_REUSE: list[dict[str, Any]] = [
    {
        "name": "Payment",
        "namespace": "probe",
        "table": "payment",
        "inheritance": {
            "role": "root",
            "strategy": "table-per-hierarchy",
            "tag": {"column": "kind"},
        },
        "attributes": [
            {"name": "id", "type": "int64", "primaryKey": True},
            {"name": "holderId", "type": "int64", "nullable": True},
        ],
    },
    {
        "name": "CardPayment",
        "namespace": "probe",
        "inheritance": {"role": "concrete-subtype", "parent": "probe.Payment", "tagValue": "card"},
        "attributes": [{"name": "detail", "type": "string", "maxLength": 16}],
    },
    {
        "name": "CashPayment",
        "namespace": "probe",
        "inheritance": {"role": "concrete-subtype", "parent": "probe.Payment", "tagValue": "cash"},
        "attributes": [{"name": "detail", "type": "numeric(18,2)"}],
    },
    {
        "name": "Holder",
        "namespace": "probe",
        "table": "holder",
        "attributes": [
            {"name": "id", "type": "int64", "primaryKey": True},
            {"name": "paymentId", "type": "int64", "nullable": True},
        ],
        "relationships": [
            {
                "name": "payments",
                "cardinality": "one-to-many",
                "join": {
                    "source": "id",
                    "target": {"entity": "probe.Payment", "attribute": "holderId"},
                },
            },
            {
                "name": "payment",
                "cardinality": "many-to-one",
                "join": {
                    "source": "paymentId",
                    "target": {"entity": "probe.Payment", "attribute": "id"},
                },
            },
        ],
    },
]


def _holder(predicate: dict[str, Any]) -> None:
    validate_query_positions(
        Family(_SIBLING_REUSE), {"target": "probe.Holder", "predicate": predicate}
    )


def test_a_reused_sibling_member_resolves_to_the_declaration_applicable_there() -> None:
    cash_detail = {"greaterThan": {"path": "detail", "value": "10.00"}}
    _holder(
        {
            "narrow": {
                "path": "probe.Holder.payment",
                "to": ["probe.CashPayment"],
                "operand": cash_detail,
            }
        }
    )
    _holder(
        {
            "any": {
                "path": "probe.Holder.payments",
                "where": {"narrow": {"to": ["probe.CashPayment"], "operand": cash_detail}},
            }
        }
    )
    broad = {"any": {"path": "probe.Holder.payments", "where": cash_detail}}
    assert _rule(_holder, broad) == SUBTYPE_ATTRIBUTE_OUTSIDE_NARROW_SCOPE


def _complete_contact_row() -> dict[str, Any]:
    """A Contact write row every declared member of which is present and well-typed.

    A rejected write probe mutates ONE position of this row, so the rule it raises is
    the one that position's defect names rather than whichever member the row also
    happened to omit.
    """
    return {
        "id": 1,
        "name": "Acme",
        "address": {
            "street": "1 Main St",
            "city": "Oslo",
            "geo": {"country": "NO", "point": {"lat": 59.9, "lon": 10.7}},
            "phones": [{"type": "home", "number": "555"}],
        },
    }


def test_validate_write_accepts_complete_and_null_documents() -> None:
    entity = _contact_entity()
    complete = _complete_contact_row()
    validate_write(entity, complete)  # no raise
    # A nullable top-level value object may be null (binds SQL NULL); an empty `many`
    # array satisfies a nullable to-many member.
    validate_write(entity, {"id": 2, "name": "Beacon", "address": None})
    complete_empty_phones = json.loads(json.dumps(complete))
    complete_empty_phones["address"]["phones"] = []
    validate_write(entity, complete_empty_phones)


# --- the validators RAISE the exact rule ------------------------------------


@pytest.mark.parametrize(
    "path",
    [
        "parallax.compatibility.Customer.contact.city",
        "parallax.compatibility.Customer.address.bogus.x",
        "parallax.compatibility.Customer.address.bogus",
        "parallax.compatibility.Customer.name.first",
    ],
    ids=["first-segment", "intermediate", "leaf", "past-a-scalar"],
)
def test_an_undeclared_or_overrun_path_segment_rejected(path: str) -> None:
    assert _rule(_customer, {"eq": {"path": path, "value": "x"}}) == PATH_UNKNOWN_MEMBER


def test_a_path_through_a_many_member_rejected() -> None:
    crossing = {
        "eq": {"path": "parallax.compatibility.Customer.address.phones.type", "value": "home"}
    }
    assert _rule(_customer, crossing) == PATH_CROSSES_MANY
    assert (
        _rule(_order, {"eq": {"path": "parallax.compatibility.Order.items.sku", "value": "A"}})
        == PATH_CROSSES_MANY
    )


@pytest.mark.parametrize(
    ("check", "predicate"),
    [
        (_customer, {"any": {"path": "parallax.compatibility.Customer.address"}}),
        (_customer, {"none": {"path": "parallax.compatibility.Customer.name"}}),
        (_customer, {"exists": {"path": "parallax.compatibility.Customer.address.phones"}}),
        (_order, {"notExists": {"path": "parallax.compatibility.Order.items"}}),
        (
            _customer,
            {"exists": {"path": "parallax.compatibility.Customer.address", "where": {"true": {}}}},
        ),
        (
            _order,
            {"exists": {"path": "parallax.compatibility.Order.items", "where": {"true": {}}}},
        ),
        (_customer, {"eq": {"path": "parallax.compatibility.Customer.address", "value": "x"}}),
        (
            _order,
            {
                "narrow": {
                    "path": "parallax.compatibility.Order.items",
                    "to": ["parallax.compatibility.OrderItem"],
                    "operand": {"true": {}},
                }
            },
        ),
    ],
    ids=[
        "any-single-vo",
        "none-scalar",
        "exists-many-vo",
        "not-exists-to-many",
        "match-single-vo",
        "match-to-many",
        "field-on-vo",
        "narrow-to-many",
    ],
)
def test_a_path_ending_on_the_wrong_kind_rejected(check: Any, predicate: dict[str, Any]) -> None:
    assert _rule(check, predicate) == PATH_TARGET_KIND_MISMATCH


@pytest.mark.parametrize(
    ("check", "predicate"),
    [
        (_customer, {"eq": {"value": "x"}}),
        (_customer, {"eq": {"path": "address.city", "value": "x"}}),
        (
            _customer,
            _phones({"eq": {"path": "parallax.compatibility.Customer.name", "value": "x"}}),
        ),
        (
            _collection,
            {
                "any": {
                    "path": "parallax.compatibility.CollectionTwinItem.tags",
                    "where": {"eq": {"path": "id", "value": 1}},
                }
            },
        ),
        (
            _customer,
            _phones(
                {"narrow": {"to": ["parallax.compatibility.Customer"], "operand": {"true": {}}}}
            ),
        ),
        (
            _item,
            {
                "exists": {
                    "path": "parallax.compatibility.OrderItem.order",
                    "where": {"eq": {"path": "parallax.compatibility.OrderItem.sku", "value": "x"}},
                }
            },
        ),
    ],
    ids=[
        "subjectless-at-root",
        "relative-at-root",
        "qualified-in-element",
        "field-in-scalar-scope",
        "narrow-of-element",
        "qualified-in-match",
    ],
)
def test_a_subject_outside_its_scope_rejected(check: Any, predicate: dict[str, Any]) -> None:
    assert _rule(check, predicate) == PREDICATE_SUBJECT_OUTSIDE_SCOPE


def test_a_scalar_operation_on_a_collection_field_rejected() -> None:
    assert (
        _rule(
            _collection,
            {"eq": {"path": "parallax.compatibility.CollectionTwinItem.tags", "value": "x"}},
        )
        == SCALAR_COLLECTION_UNQUANTIFIED
    )
    assert (
        _rule(_collection, {"isNull": {"path": "parallax.compatibility.CollectionTwinItem.tags"}})
        == NULL_CHECK_NON_NULLABLE_MEMBER
    )


def test_membership_literal_type_mismatch_rejected() -> None:
    for tag in ("in", "notIn"):
        predicate = {
            tag: {"path": "parallax.compatibility.Customer.address.city", "values": [1, 2]}
        }
        assert _rule(_customer, predicate) == NEUTRAL_LITERAL_TYPE_MISMATCH


def test_a_scalar_element_literal_decodes_against_the_element_type() -> None:
    predicate = {
        "any": {
            "path": "parallax.compatibility.CollectionTwinItem.counts",
            "where": {"eq": {"value": "forty-two"}},
        }
    }
    assert _rule(_collection, predicate) == NEUTRAL_LITERAL_TYPE_MISMATCH


@pytest.mark.parametrize(
    "node",
    [
        {
            "between": {
                "path": "parallax.compatibility.Customer.address.city",
                "lower": 42,
                "upper": 7,
            }
        },
        _phones({"between": {"path": "number", "lower": 42, "upper": 7}}),
    ],
    ids=["queried-position", "element-scoped"],
)
def test_range_bound_type_mismatch_is_reported_before_the_ordering(node: dict[str, Any]) -> None:
    # Both bounds mistype a `string` leaf AND are inverted as raw numbers, so this
    # discriminates the check order: a validator that ordered the bounds before
    # resolving the subject would report the inversion and blame the wrong thing.
    assert _rule(_customer, node) == NEUTRAL_LITERAL_TYPE_MISMATCH


@pytest.mark.parametrize(
    "node",
    [
        {
            "between": {
                "path": "parallax.compatibility.Customer.address.geo.elevation",
                "lower": 12,
                "upper": 5,
            }
        },
        _phones({"between": {"path": "type", "lower": "work", "upper": "home"}}),
    ],
    ids=["queried-position", "element-scoped"],
)
def test_range_with_inverted_bounds_rejected_in_both_scopes(node: dict[str, Any]) -> None:
    assert _rule(_customer, node) == BETWEEN_BOUNDS_INVERTED


# --- string predicates (m-predicate non-string-member rule) ------------------


@pytest.mark.parametrize("tag", ["like", "notLike", "startsWith", "endsWith", "contains"])
def test_string_predicate_accepts_a_string_member_in_every_scope(tag: str) -> None:
    _customer({tag: {"path": "parallax.compatibility.Customer.address.city", "value": "Os"}})
    _customer(
        {
            tag: {
                "path": "parallax.compatibility.Customer.address.city",
                "value": "Os",
                "caseInsensitive": True,
            }
        }
    )
    _customer(_phones({tag: {"path": "number", "value": "555"}}))
    _collection(
        {
            "any": {
                "path": "parallax.compatibility.CollectionTwinItem.tags",
                "where": {tag: {"value": "u"}},
            }
        }
    )


@pytest.mark.parametrize(
    "node",
    [
        {"startsWith": {"path": "parallax.compatibility.Order.name", "value": chr(0xD800)}},
        {
            "startsWith": {
                "path": "parallax.compatibility.Customer.address.city",
                "value": chr(0xD800),
            }
        },
        _phones({"startsWith": {"path": "number", "value": chr(0xD800)}}),
    ],
    ids=["attribute", "value-object-field", "element-scoped"],
)
def test_string_predicate_rejects_values_outside_unicode_scalar_space(node: dict[str, Any]) -> None:
    check = _order if "Order" in str(node) else _customer
    assert _rule(check, node) == NEUTRAL_LITERAL_OUT_OF_SPACE


@pytest.mark.parametrize("tag", ["like", "notLike", "startsWith", "endsWith", "contains"])
def test_string_predicate_on_a_numeric_member_reports_the_member_not_the_literal(tag: str) -> None:
    # `geo.elevation` is float64 and the literal is a string, so BOTH rules apply —
    # which is what discriminates their order.
    predicate = {
        tag: {"path": "parallax.compatibility.Customer.address.geo.elevation", "value": "1"}
    }
    assert _rule(_customer, predicate) == STRING_PREDICATE_NON_STRING_MEMBER


def test_string_predicate_on_a_date_member_or_element_rejected() -> None:
    # A date's Wire carrier is also a JSON string, but operator applicability follows
    # the resolved Neutral Type, ahead of any verdict about the pattern.
    contact = {
        "any": {
            "path": "parallax.compatibility.Contact.address.phones",
            "where": {"endsWith": {"path": "expires", "value": "-01"}},
        }
    }
    with pytest.raises(RejectionError) as exc:
        _validate("models/contact.yaml", "parallax.compatibility.Contact", contact)
    assert exc.value.rule == STRING_PREDICATE_NON_STRING_MEMBER
    days = {
        "any": {
            "path": "parallax.compatibility.CollectionTwinItem.days",
            "where": {"startsWith": {"value": "2024"}},
        }
    }
    assert _rule(_collection, days) == STRING_PREDICATE_NON_STRING_MEMBER


# --- range bound ordering (m-predicate) -------------------------------------
#
# Bounds decode under the resolved declared type before ordering, so Decimal text
# compares by Decimal value rather than lexically.


def _between(lower: Any, upper: Any) -> dict[str, Any]:
    return {
        "between": {"path": "parallax.compatibility.Order.price", "lower": lower, "upper": upper}
    }


@pytest.mark.parametrize(("lower", "upper"), [("50.75", "20.00"), ("5.00", "1.00")])
def test_between_with_inverted_same_kind_bounds_rejected(lower: Any, upper: Any) -> None:
    assert _rule(_order, _between(lower, upper)) == BETWEEN_BOUNDS_INVERTED


@pytest.mark.parametrize(("lower", "upper"), [("20.00", "50.75"), ("5.00", "5.00")])
def test_between_bounds_the_rule_stands_aside_for_are_accepted(lower: Any, upper: Any) -> None:
    _order(_between(lower, upper))


@pytest.mark.parametrize("bounds", [(5, "1.00"), ("5.00", 1), (None, "1.00")])
def test_between_refuses_a_bound_outside_the_resolved_type(bounds: tuple[Any, Any]) -> None:
    assert _rule(_order, _between(*bounds)) == NEUTRAL_LITERAL_TYPE_MISMATCH


def test_between_bound_ordering_is_checked_at_any_depth() -> None:
    predicate = {"and": {"operands": [{"true": {}}, _between("50.75", "20.00")]}}
    assert _rule(_order, predicate) == BETWEEN_BOUNDS_INVERTED


def test_a_range_subject_is_judged_before_its_bounds() -> None:
    # The subject's scope is checked before the bounds, so a relative path at the
    # queried position names the scope rule rather than its (also inverted) bounds.
    predicate = {"between": {"path": "address.city", "lower": "b", "upper": "a"}}
    assert _rule(_customer, predicate) == PREDICATE_SUBJECT_OUTSIDE_SCOPE


def test_deep_fetch_path_root_narrow_naming_a_value_object_rejected() -> None:
    with pytest.raises(RejectionError) as exc:
        _validate_query(
            "customer",
            {
                "target": "Customer",
                "predicate": {"true": {}},
                "includes": [
                    {"appliesTo": ["address"], "segments": [{"rel": "Customer.locations"}]}
                ],
            },
        )
    assert exc.value.rule == FIND_ROOT_VALUE_OBJECT


def test_deep_fetch_path_root_narrow_over_entities_is_accepted() -> None:
    # The subtype-position rules themselves belong to the inheritance walk, so a
    # guard naming Entities passes this validator untouched.
    _validate_query(
        "customer",
        {
            "target": "Customer",
            "predicate": {"true": {}},
            "includes": [{"appliesTo": ["Customer"], "segments": [{"rel": "Customer.locations"}]}],
        },
    )


def test_a_bare_include_segment_names_the_unnamespaced_twin_of_the_queried_entity() -> None:
    loaded = load_model(_COMPATIBILITY_ROOT, "models/customer.yaml")
    twin = {
        "name": "Customer",
        "table": "local_customer",
        "attributes": [{"name": "id", "type": "int64", "primaryKey": True}],
    }

    def validate(rel: str) -> None:
        validate_object_query(
            [*loaded.entity_defs, twin],
            loaded.entity("parallax.compatibility.Customer"),
            {"includes": [{"segments": [{"rel": rel}]}]},
        )

    validate("Customer.address")
    with pytest.raises(RejectionError) as exc:
        validate("parallax.compatibility.Customer.address")
    assert exc.value.rule == "deep-fetch-value-object-segment"


@pytest.mark.parametrize(
    ("model", "target", "first", "repeat"),
    [
        ("orders", "Order", "parallax.compatibility.Order.qty", "Order.qty"),
        ("payment", "CardPayment", "Payment.amount", "CardPayment.amount"),
        (
            "payment",
            "parallax.compatibility.CardPayment",
            "parallax.compatibility.Payment.amount",
            "CardPayment.amount",
        ),
    ],
)
def test_a_sort_key_repeating_an_attribute_in_another_spelling_is_rejected(
    model: str, target: str, first: str, repeat: str
) -> None:
    def ordered(*attrs: str) -> dict[str, Any]:
        return {
            "target": target,
            "predicate": {"true": {}},
            "orderBy": [{"attr": attr} for attr in attrs],
        }

    with pytest.raises(RejectionError) as exc:
        _validate_query(model, ordered(first, repeat))
    assert exc.value.rule == SORT_KEY_DUPLICATE_ATTRIBUTE
    _validate_query(model, ordered(first, f"{repeat.rpartition('.')[0]}.id"))


def test_an_element_scoped_undeclared_member_rejected() -> None:
    assert _rule(_customer, _phones({"eq": {"path": "bogus", "value": "x"}})) == PATH_UNKNOWN_MEMBER


# --- every rule fires at ANY depth -------------------------------------------


def test_a_path_violation_buried_inside_and_is_rejected() -> None:
    predicate = {
        "and": {
            "operands": [
                {"eq": {"path": "parallax.compatibility.Customer.address.city", "value": "Oslo"}},
                {"eq": {"path": "parallax.compatibility.Customer.contact.city", "value": "x"}},
            ]
        }
    }
    assert _rule(_customer, predicate) == PATH_UNKNOWN_MEMBER


def test_a_literal_type_mismatch_buried_inside_or_not_group_is_rejected() -> None:
    predicate = {
        "or": {
            "operands": [
                {"eq": {"path": "parallax.compatibility.Customer.name", "value": "Ada"}},
                {
                    "not": {
                        "operand": {
                            "group": {
                                "operand": {
                                    "greaterThan": {
                                        "path": _ELEVATION,
                                        "value": "not-a-number",
                                    }
                                }
                            }
                        }
                    }
                },
            ]
        }
    }
    assert _rule(_customer, predicate) == NEUTRAL_LITERAL_TYPE_MISMATCH


def test_write_present_but_null_required_value_object_rejected() -> None:
    row = _complete_contact_row()
    row["address"]["geo"] = None
    with pytest.raises(RejectionError) as exc:
        validate_write(_contact_entity(), row)
    assert exc.value.rule == WRITE_REQUIRED_VALUE_OBJECT_MISSING


def test_write_deep_type_mismatch_rejected() -> None:
    row = _complete_contact_row()
    row["address"]["geo"]["point"]["lat"] = "not-a-number"
    with pytest.raises(RejectionError) as exc:
        validate_write(_contact_entity(), row)
    assert exc.value.rule == NEUTRAL_LITERAL_TYPE_MISMATCH


# --- the bare write row's complete cell table (m-case-format "What decides a bare
# --- write row") -------------------------------------------------------------
#
# A rejected `when.write` row is decided position by position, so what an
# implementation may be asked is the cross product of the six declared position
# kinds with the value classes a schema-valid row can author at one. The schema
# closes the DISPATCH question and cannot close this one — it is model-blind, and
# `writeRowValue` admits every JSON value — so the specification enumerates the
# cells and these pin the harness against that enumeration. The corpus pins the
# same cells across BOTH graders; these reach the ones no rejected case witnesses,
# including every accepted cell, which no case can express.


_ABSENT = object()


def _contact_row_at(path: str, value: Any) -> dict[str, Any]:
    """The complete Contact row with the member at dotted *path* replaced.

    ``_ABSENT`` removes the key; every other value is authored as written. A `many`
    element is addressed by its index (``address.phones.0.number``).
    """
    row = _complete_contact_row()
    node: Any = row
    *parents, leaf = path.split(".")
    for parent in parents:
        node = node[int(parent)] if parent.isdigit() else node[parent]
    if value is _ABSENT:
        node.pop(leaf, None)
    else:
        node[leaf] = value
    return row


# Contact declares `id` / `name` (required attributes), a nullable `one` `address`,
# and inside it required `street` / `city`, a required nested `one` `geo`, and a
# `many` `phones` whose element attributes are nullable.
@pytest.mark.parametrize(
    ("path", "value", "expected"),
    [
        # Attribute, nullable: false — absent and explicit null are the same absence.
        ("name", _ABSENT, WRITE_REQUIRED_ATTRIBUTE_MISSING),
        ("name", None, WRITE_REQUIRED_ATTRIBUTE_MISSING),
        ("name", "Acme", None),
        ("id", 7, None),
        ("id", "seven", NEUTRAL_LITERAL_TYPE_MISMATCH),
        ("id", True, NEUTRAL_LITERAL_TYPE_MISMATCH),
        ("id", {"street": "x"}, NEUTRAL_LITERAL_TYPE_MISMATCH),
        ("id", [1], NEUTRAL_LITERAL_TYPE_MISMATCH),
        # Attribute, nullable: true — absence and null are both licensed.
        ("address.phones.0.number", _ABSENT, None),
        ("address.phones.0.number", None, None),
        ("address.phones.0.number", 555, NEUTRAL_LITERAL_TYPE_MISMATCH),
        # Value Object `one`, nullable: true — a null document binds SQL NULL.
        ("address", _ABSENT, None),
        ("address", None, None),
        ("address", "1 Main St", WRITE_VALUE_TYPE_MISMATCH),
        ("address", [{"street": "x"}], WRITE_VALUE_TYPE_MISMATCH),
        # Value Object `one`, nullable: false (nested).
        ("address.geo", _ABSENT, WRITE_REQUIRED_VALUE_OBJECT_MISSING),
        ("address.geo", None, WRITE_REQUIRED_VALUE_OBJECT_MISSING),
        ("address.geo", 42, WRITE_VALUE_TYPE_MISMATCH),
        # Value Object `many` — absence IS the empty collection, null is not a state
        # the model gives it, and the value bound is a list OF DOCUMENTS.
        ("address.phones", _ABSENT, None),
        ("address.phones", [], None),
        ("address.phones", None, WRITE_REQUIRED_VALUE_OBJECT_MISSING),
        ("address.phones", "555", WRITE_VALUE_TYPE_MISMATCH),
        ("address.phones", {"number": "555"}, WRITE_VALUE_TYPE_MISMATCH),
        ("address.phones", ["555"], WRITE_VALUE_TYPE_MISMATCH),
    ],
)
def test_bare_write_row_cell(path: str, value: Any, expected: str | None) -> None:
    entity = _contact_entity()
    row = _contact_row_at(path, value)
    if expected is None:
        validate_write(entity, row)
        return
    with pytest.raises(RejectionError) as exc:
        validate_write(entity, row)
    assert exc.value.rule == expected


def test_bare_write_row_classifies_in_declaration_order() -> None:
    # Two defects in one row: `name` absent (an Attribute) and `address.geo` absent
    # (a Value Object). Declaration order puts every Attribute before every Value
    # Object, so the rule is the model's answer rather than the row's key order —
    # the property that lets two independent graders classify one row identically.
    defects = {"id": 1, "address": {"street": "S", "city": "C"}}
    reversed_order = {"address": {"street": "S", "city": "C"}, "id": 1}
    for row in (defects, reversed_order):
        with pytest.raises(RejectionError) as exc:
            validate_write(_contact_entity(), row)
        assert exc.value.rule == WRITE_REQUIRED_ATTRIBUTE_MISSING


def test_bare_write_row_exempts_framework_owned_attributes() -> None:
    # The framework supplies these values, so their absence is no caller omission:
    # Account's `version` carries `optimisticLocking`, and Balance's Transaction-Time
    # endpoints are derived structure rather than authored members. A row omitting
    # both is complete.
    account = load_model(_COMPATIBILITY_ROOT, "models/account.yaml").root_entity
    assert "version" in framework_owned_names(account)
    validate_write(account, {"id": 1, "owner": "Ada", "balance": "10.00"})

    balance = load_model(_COMPATIBILITY_ROOT, "models/balance.yaml").root_entity
    assert {"txStart", "txEnd"} <= framework_owned_names(balance)
    validate_write(balance, {"id": 1, "acctNum": "A", "value": "10.00"})


def test_an_increment_document_is_refused_at_a_scalar_and_in_a_document() -> None:
    # No write value is a DB-computed marker: a one-key `{increment: n}` or
    # `{computed: ...}` document is a literal its scalar's codec cannot read,
    # whether the scalar is an Attribute of the row or a leaf of a value object.
    account = load_model(_COMPATIBILITY_ROOT, "models/account.yaml").root_entity
    for value in ({"increment": 5}, {"computed": "maxPlusOne"}):
        with pytest.raises(RejectionError) as exc:
            validate_write(account, {"id": 1, "owner": "Ada", "balance": value})
        assert exc.value.rule == NEUTRAL_LITERAL_TYPE_MISMATCH

    row = _complete_contact_row()
    row["address"]["geo"]["point"]["lat"] = {"computed": "maxPlusOne"}
    with pytest.raises(RejectionError) as exc:
        validate_write(_contact_entity(), row)
    assert exc.value.rule == NEUTRAL_LITERAL_TYPE_MISMATCH


# The neutral type vocabulary is CLOSED, and membership asks whether the authored
# WIRE literal decodes through the strict admitted grammar. Representation defects
# such as uppercase hex, a hyphenless UUID, an unpadded time, or a non-UTC offset are
# rejected as noncanonical, while a literal that names no
# value is also rejected (an integer beyond its width, a number whose magnitude the declared
# float width cannot hold, a decimal the scale cannot hold, text with no UTF-8
# encoding, a separator inside a hex spelling, a malformed spelling, a
# sub-microsecond instant).
#
# A float literal is where "names a value" is WIDEST: every number in range names the
# float of the declared width nearest it, so an inexact one is a member and stores as
# the value it names. The integer / fraction carrier the loader chose is not a
# distinction — `16777217` and `16777217.0` are one JSON number — and exactness is
# deliberately not the rule, since a canonical float32 spelling is itself routinely
# inexact (`m-case-format` "In-space").
#
# The grammar is bounded ABOVE as well: a spelling only the host parser takes —
# ``uuid.UUID``'s brace-wrapped and ``urn:uuid:`` forms and its indifference to
# hyphen position, ``fromisoformat``'s week dates, basic-format runs, and arbitrary
# date/time separator, ``decimal.Decimal``'s digit separators, leading ``+``,
# surrounding space, and exponent — is NOT a member, or a second language would have
# to reproduce Python rather than the neutral contract (ADR 0016).
_ARABIC_INDIC_DIGITS = str.maketrans(
    "0123456789", "".join(chr(0x0660 + digit) for digit in range(10))
)


def _unicode_digits(text: str) -> str:
    """*text* with its ASCII digits respelled as ARABIC-INDIC DIGIT ZERO..NINE.

    A Unicode decimal digit is exactly what Python's ``\\d`` additionally matches
    and the portable grammar does not, so a spelling built this way names no value
    however readily a host parser or a lazily written regex takes it.
    """
    return text.translate(_ARABIC_INDIC_DIGITS)


@pytest.mark.parametrize(
    ("neutral_type", "value", "matches"),
    [
        ("boolean", True, True),
        ("boolean", 1, False),
        ("int32", 2**31 - 1, True),
        ("int32", 2**31, False),
        ("int32", True, False),
        ("int64", 2**63 - 1, True),
        ("int64", 2**63, False),
        ("float64", 1.5, True),
        ("float64", "1.5", False),
        ("float64", True, False),
        ("float64", 9007199254740992, True),
        ("float64", 9007199254740993, True),
        ("float64", 9007199254740993.0, True),
        ("float64", 10**400, False),
        ("float64", 1.7976931348623157e308, True),
        ("float32", 1.5, True),
        ("float32", 16777216, True),
        ("float32", 16777217, True),
        ("float32", 16777217.0, True),
        ("float32", 1e30, True),
        ("float32", 1048576.25, True),
        ("float32", 2**31 - 1, True),
        ("float32", 1e39, False),
        ("float32", 1e100, False),
        ("float32", 1.7976931348623157e308, False),
        ("string", "s", True),
        ("string", 1, False),
        ("string", "\ud800", False),
        ("numeric(4,2)", "12.34", True),
        ("numeric(4,2)", "-12.34", True),
        ("numeric(4,2)", "0.50", True),
        ("numeric(4,2)", 12, False),
        ("numeric(4,2)", "12.345", False),
        ("numeric(4,2)", "123.45", False),
        ("numeric(4,2)", "not-a-decimal", False),
        ("numeric(4,2)", "1_2.34", False),
        ("numeric(4,2)", "+12.34", False),
        ("numeric(4,2)", " 12.34 ", False),
        ("numeric(4,2)", "1.234e1", False),
        ("numeric(4,2)", "012.34", False),
        ("numeric(4,2)", "NaN", False),
        ("numeric(4,2)", "-0", False),
        ("numeric(4,2)", "-0.0", False),
        ("numeric(4,2)", "-0.00", False),
        ("numeric(4,2)", "0.00", True),
        ("numeric(4,2)", "-0.01", True),
        ("numeric(4,2)", "1." + _unicode_digits("2"), False),
        ("numeric(4,2)", _unicode_digits("12") + ".34", False),
        ("bytes", "00ff", True),
        ("bytes", "00FF", False),
        ("bytes", "0a1B", False),
        ("bytes", "", True),
        ("bytes", "0f0", False),
        ("bytes", "00 ff", False),
        ("bytes", "0z", False),
        ("date", "2024-01-01", True),
        ("date", "not-a-date", False),
        ("date", "2024-02-30", False),
        ("date", "20240101", False),
        ("date", "2024-W01-1", False),
        ("date", "2024-1-1", False),
        ("date", _unicode_digits("2024-01-01"), False),
        ("time", "12:00:00", True),
        ("time", "12:00", False),
        ("time", "12:00:00+00:00", False),
        ("time", "T12:00:00", False),
        ("time", "1200", False),
        ("timestamp", "2024-01-01T00:00:00Z", True),
        ("timestamp", "2024-01-01T00:00:00+00:00", False),
        ("timestamp", "2024-01-01T00:00:00+02:00", False),
        ("timestamp", "2024-01-01T00:00:00", False),
        ("timestamp", "2024-01-01 00:00:00+00:00", False),
        ("timestamp", "2024-01-01X00:00:00+00:00", False),
        ("timestamp", "20240101T000000Z", False),
        ("timestamp", "2024-W01-1T00:00:00Z", False),
        ("timestamp", "2024-01-01T00:00:00.1234567+00:00", False),
        ("timestamp", "2024-01-01T00:00:00.1234560+00:00", False),
        (
            "timestamp",
            _unicode_digits("2024-01-01") + "T" + _unicode_digits("00:00:00") + "Z",
            False,
        ),
        ("uuid", "123e4567-e89b-12d3-a456-426614174000", True),
        ("uuid", "123E4567-E89B-12D3-A456-426614174000", False),
        ("uuid", "123e4567e89b12d3a456426614174000", False),
        ("uuid", "{123e4567-e89b-12d3-a456-426614174000}", False),
        ("uuid", "urn:uuid:123e4567-e89b-12d3-a456-426614174000", False),
        ("uuid", "123e4567-e89b12d3-a456-426614174000", False),
        ("uuid", "not-a-uuid", False),
        ("json", {"any": "value"}, True),
    ],
)
def test_portable_literal_membership(neutral_type: str, value: Any, matches: bool) -> None:
    assert literal_matches_type(value, neutral_type) is matches


def test_the_case_format_leaf_encoding_witness_authors_canonical_spellings() -> None:
    authored = {
        "bytes": "0a1b",
        "uuid": "123e4567-e89b-12d3-a456-426614174000",
        "time": "09:30:00",
        "timestamp": "2026-01-15T09:30:00.000000Z",
        "numeric(6,2)": "5.00",
    }
    assert all(
        literal_matches_type(value, neutral_type) for neutral_type, value in authored.items()
    )


# --- the runner FAILS on a mis-authored rejected case -----------------------


def _rejected_doc(predicate: dict[str, Any], rule: str) -> Case:
    from reference_harness.case import Model

    raw = {
        "model": "models/customer.yaml",
        "tags": ["m-value-object"],
        "shape": "rejected",
        "when": {"objectQuery": {"target": "Customer", "predicate": predicate}},
        "then": {"rejectedRule": rule},
    }
    model = load_model(_COMPATIBILITY_ROOT, "models/customer.yaml")
    assert isinstance(model, Model)
    return Case(path=Path("m-value-object-999-x.yaml"), raw=raw, model=model)


def test_runner_fails_when_a_valid_query_is_authored_as_rejected() -> None:
    # A perfectly valid nested predicate authored as `rejected` must FAIL — the
    # validator accepts it, so the expected pre-SQL rejection never happens. The
    # match is what proves the failure came from model-aware validation rather
    # than from the structural guard an ill-formed `when` would trip first.
    case = _rejected_doc(
        {"eq": {"path": "Customer.address.city", "value": "Oslo"}},
        PATH_UNKNOWN_MEMBER,
    )
    with pytest.raises(CaseFailure, match="validation ACCEPTED the input"):
        run_case(case, None)


def test_runner_fails_when_the_named_rule_is_wrong() -> None:
    # The input IS rejected, but with a DIFFERENT rule than the case names, so
    # the failure names BOTH rules — the one raised and the one authored.
    case = _rejected_doc(
        {"eq": {"path": "Customer.contact.city", "value": "x"}},
        NEUTRAL_LITERAL_TYPE_MISMATCH,  # actual rule: path-unknown-member
    )
    with pytest.raises(CaseFailure, match="but the case expects then.rejectedRule") as exc:
        run_case(case, None)
    assert PATH_UNKNOWN_MEMBER in str(exc.value)


def test_runner_fails_a_handleless_input_against_a_multi_family_model() -> None:
    # A bare row and a query both name no target, so both resolve the model's
    # DEFAULT write root. A model declaring several families names no single root, so
    # there is no default: the case must carry its own handle. Resolving it to
    # whichever entity is declared first would grade a rule against an entity the
    # case never named, which is the failure this refusal replaces. The instruction
    # forms beside it name their own handle and are unaffected.
    from reference_harness.case import Model

    model = load_model(_COMPATIBILITY_ROOT, "models/workshop.yaml")
    assert isinstance(model, Model)
    raw = {
        "model": "models/workshop.yaml",
        "tags": ["m-value-object"],
        "shape": "rejected",
        "when": {"write": {"id": 1}},
        "then": {"rejectedRule": WRITE_REQUIRED_ATTRIBUTE_MISSING},
    }
    case = Case(path=Path("m-value-object-998-x.yaml"), raw=raw, model=model)
    with pytest.raises(CaseFailure, match="no default write root"):
        run_case(case, None)


def _bare_row_case(model_rel: str, row: dict[str, Any], rule: str) -> Case:
    from reference_harness.case import Model

    model = load_model(_COMPATIBILITY_ROOT, model_rel)
    assert isinstance(model, Model)
    raw = {
        "model": model_rel,
        "tags": ["m-value-object"],
        "shape": "rejected",
        "when": {"write": row},
        "then": {"rejectedRule": rule},
    }
    return Case(path=Path("m-value-object-997-x.yaml"), raw=raw, model=model)


def test_runner_fails_a_bare_row_naming_an_undeclared_member() -> None:
    # An undeclared name resolves to no declared position, so no rule of the closed
    # vocabulary is about it. Grading the row anyway reports whichever rule some OTHER
    # member violates — here the missing required `owner` — and the case passes while
    # testing a member it never named. The keyed instruction form refuses the same
    # way, so one neutral write row is judged one way whichever form carries it.
    case = _bare_row_case(
        "models/account.yaml",
        {"id": 1, "balance": "10.00", "bogus": 1},
        WRITE_REQUIRED_ATTRIBUTE_MISSING,
    )
    with pytest.raises(CaseFailure, match=r"names \['bogus'\]"):
        run_case(case, None)


def test_a_bare_row_carries_the_shared_observation_control_key() -> None:
    # `observedVersion` is flush-time context the shared row vocabulary admits at
    # every row position, so it is not a member name to refuse. The row below is
    # graded on its declared members alone, which is why the missing `owner` is what
    # the runner reports.
    case = _bare_row_case(
        "models/account.yaml",
        {"id": 1, "balance": "10.00", "observedVersion": 3},
        WRITE_REQUIRED_ATTRIBUTE_MISSING,
    )
    run_case(case, None)


def test_the_subtype_protocol_classifies_the_family_names_member_honesty_would_claim() -> None:
    # `tagValue` names no declared member either, but `m-inheritance` orders the
    # payload-shape rules first and gives it a rule of its own. Asking member honesty
    # before them would report a case-authoring failure for an input the corpus grades
    # as `subtype-write-metadata-field` (m-inheritance-087).
    from reference_harness.inheritance import SUBTYPE_WRITE_METADATA_FIELD

    case = _bare_row_case(
        "models/payment.yaml",
        {"id": 1, "amount": "10.00", "tagValue": "card"},
        SUBTYPE_WRITE_METADATA_FIELD,
    )
    run_case(case, None)


# --- the _assert_schema XOR guard: EXACTLY ONE of objectQuery/write ----------
#
# A defense-in-depth mirror of the schema `oneOf`: even a case that reaches the
# runner without schema validation MUST carry EXACTLY ONE invalid input, so
# `_assert_schema` raises loudly on BOTH-present or NEITHER-present.


def _rejected_case_with_when(
    when: dict[str, Any],
    rule: str = PATH_UNKNOWN_MEMBER,
) -> Case:
    from reference_harness.case import Model

    raw = {
        "model": "models/customer.yaml",
        "tags": ["m-value-object"],
        "shape": "rejected",
        "when": when,
        "then": {"rejectedRule": rule},
    }
    model = load_model(_COMPATIBILITY_ROOT, "models/customer.yaml")
    assert isinstance(model, Model)
    return Case(path=Path("m-value-object-999-x.yaml"), raw=raw, model=model)


def test_assert_schema_rejects_both_a_query_and_a_write() -> None:
    from reference_harness.case_runner import _assert_schema

    case = _rejected_case_with_when(
        {
            "objectQuery": {
                "target": "Customer",
                "predicate": {"eq": {"path": "Customer.contact.city", "value": "x"}},
            },
            "write": {"id": 1, "name": "Acme", "address": {"city": "Oslo"}},
        }
    )
    with pytest.raises(CaseFailure, match="EXACTLY ONE"):
        _assert_schema(case)


def test_assert_schema_rejects_neither_a_query_nor_a_write() -> None:
    from reference_harness.case_runner import _assert_schema

    case = _rejected_case_with_when({})
    with pytest.raises(CaseFailure, match="EXACTLY ONE"):
        _assert_schema(case)


@pytest.mark.parametrize(
    "write",
    [
        [{"id": 1, "name": "Acme", "address": {"city": "Oslo"}}],
        [{"id": 1, "name": "Acme"}, {"id": 2, "name": "Zenith"}],
    ],
)
def test_rejected_write_refuses_an_array(write: list[Any]) -> None:
    # An array carries no member for a rejected case's dispatch to read, so it is
    # refused by SHAPE rather than graded as a bare row the case never authored,
    # or an empty one.
    from reference_harness.case_runner import _assert_rejected

    case = _rejected_case_with_when({"write": write})
    with pytest.raises(CaseFailure, match="all objects"):
        _assert_rejected(case)


# --- regex-level negatives stay PREDICATE-SCHEMA unit tests (resolved Q7) ----


def _predicate_validator() -> Draft202012Validator:
    return Draft202012Validator(
        json.loads(_PREDICATE_SCHEMA_PATH.read_text(encoding="utf-8")), registry=_REGISTRY
    )


def _predicate_valid(predicate: dict[str, Any]) -> bool:
    return next(_predicate_validator().iter_errors(predicate), None) is None


def test_schema_accepts_qualified_relative_and_element_subjects() -> None:
    assert _predicate_valid({"eq": {"path": "Customer.address.city", "value": "Oslo"}})
    assert _predicate_valid({"eq": {"path": "Customer.address", "value": "x"}})
    assert _predicate_valid({"eq": {"path": "address.geo.country", "value": "NO"}})
    assert _predicate_valid({"eq": {"value": "x"}})
    assert _predicate_valid({"between": {"lower": 1, "upper": 2}})


def test_schema_rejects_a_path_naming_no_member() -> None:
    assert not _predicate_valid({"eq": {"path": "Customer", "value": "x"}})


def test_schema_rejects_trailing_dot_path() -> None:
    assert not _predicate_valid({"eq": {"path": "Customer.address.", "value": "x"}})


def test_schema_rejects_bad_segment_casing() -> None:
    # An uppercase member segment violates the lowercase-initial segment grammar.
    assert not _predicate_valid({"eq": {"path": "Customer.Address.city", "value": "x"}})
    assert not _predicate_valid({"eq": {"path": "Customer.address.City", "value": "x"}})


def test_schema_closes_each_subject_form() -> None:
    # A null check reads a field only, so it requires its `path`; every other
    # operation's body takes a field or the bound element and nothing else.
    assert not _predicate_valid({"isNull": {}})
    assert not _predicate_valid({"eq": {}})
    assert not _predicate_valid({"eq": {"attr": "Customer.name", "value": "x"}})


def test_schema_requires_a_universal_predicate_and_retires_the_old_grammar() -> None:
    assert not _predicate_valid({"all": {"path": "Customer.tags"}})
    assert not _predicate_valid({"all": {}})
    assert not _predicate_valid({"nestedEq": {"path": "Customer.address.city", "value": "x"}})
    assert not _predicate_valid({"navigate": {"rel": "Customer.orders"}})
    assert not _predicate_valid({"exists": {"rel": "Customer.orders", "op": {"true": {}}}})


def test_schema_rejects_a_value_object_in_an_entity_position() -> None:
    # A value-object occurrence name is a lowercase-initial `identifier`, an
    # Entity's local name capitalized, so `address` never occupies a Subtype
    # Selection alternative (m-value-object "Materialization and navigation
    # contract" 5).
    assert not _predicate_valid({"narrow": {"to": ["address"], "operand": {"true": {}}}})


def test_schema_rejects_the_retired_narrow_entity_field() -> None:
    assert not _predicate_valid(
        {"narrow": {"entity": "Customer", "to": ["Customer"], "operand": {"true": {}}}}
    )


@pytest.mark.parametrize(
    ("model", "mutation", "window"),
    [
        (
            "account",
            "amendUntil",
            {"validFrom": "2024-01-01T00:00:00Z", "until": "2024-02-01T00:00:00Z"},
        ),
        ("account", "terminate", {}),
        ("position", "delete", {"validFrom": "2024-01-01T00:00:00Z"}),
        ("position", "amend", {}),
        (
            "position",
            "amend",
            {"validFrom": "2024-01-01T00:00:00Z", "until": "2024-02-01T00:00:00Z"},
        ),
        (
            "position",
            "amendUntil",
            {"validFrom": "2024-02-01T00:00:00Z", "until": "2024-01-01T00:00:00Z"},
        ),
    ],
)
def test_keyed_operation_and_window_precede_framework_owned_assignments(
    model: str, mutation: str, window: dict[str, Any]
) -> None:
    entity = load_model(_COMPATIBILITY_ROOT, f"models/{model}.yaml").root_entity
    member = "version" if model == "account" else "txStart"
    with pytest.raises(KeyedWriteApplicabilityError):
        validate_keyed_write(
            entity, {"mutation": mutation, "rows": [{"id": 1, member: 7}], **window}
        )


def test_rejected_keyed_window_cannot_pass_as_an_assignment_refusal() -> None:
    case = Case(
        path=Path("m-concurrency-999-inapplicable-window.yaml"),
        raw={
            "model": "models/account.yaml",
            "tags": ["m-concurrency"],
            "shape": "rejected",
            "when": {
                "write": {
                    "mutation": "amendUntil",
                    "entity": "parallax.compatibility.Account",
                    "row": {"id": 1, "version": 7},
                    "validFrom": "2024-01-01T00:00:00Z",
                    "until": "2024-02-01T00:00:00Z",
                }
            },
            "then": {"rejectedRule": FRAMEWORK_OWNED_MEMBER_ASSIGNED},
        },
        model=load_model(_COMPATIBILITY_ROOT, "models/account.yaml"),
    )
    with pytest.raises(CaseFailure, match="takes no Valid-Time window"):
        run_case(case, None)


# --- the Value Object nesting limit (m-value-object) ----------------------------


def _chain(name: str, levels: int) -> dict[str, Any]:
    """An occurrence ``levels`` deep, each level holding the next as ``next``."""
    occurrence: dict[str, Any] = {
        "name": "next",
        "attributes": [{"name": "floor", "type": "string"}],
    }
    for _ in range(levels - 1):
        occurrence = {"name": "next", "valueObjects": [occurrence]}
    return {**occurrence, "name": name}


def _burrow(*occurrences: dict[str, Any]) -> list[dict[str, Any]]:
    return [
        {
            "name": "Burrow",
            "table": "burrow",
            "attributes": [{"name": "id", "type": "int64", "primaryKey": True}],
            "valueObjects": list(occurrences),
        }
    ]


def test_an_occurrence_32_levels_deep_forms() -> None:
    validate_formation(_burrow(_chain("tunnel", 32)))


def test_only_the_first_occurrence_past_the_limit_is_refused() -> None:
    with pytest.raises(RejectionError) as caught:
        validate_formation(_burrow(_chain("tunnel", 40)))
    assert caught.value.rule == VALUE_OBJECT_NESTING_TOO_DEEP
    assert caught.value.detail.startswith(f"Burrow.tunnel{'.next' * 32} is nested 33 levels")


def test_each_path_past_the_limit_is_its_own_refusal() -> None:
    with pytest.raises(CaseFailure, match="formation cannot express all issues"):
        validate_formation(_burrow(_chain("tunnel", 33), _chain("shaft", 33)))
