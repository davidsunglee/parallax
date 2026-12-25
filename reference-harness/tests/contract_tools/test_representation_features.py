"""The representation features read from a case, over the corpus's own models."""

from __future__ import annotations

import json
from pathlib import Path
from typing import Any

import pytest
import yaml

from reference_harness.case_identity_check import identified_cases, module_ids
from reference_harness.representation_features import CaseFeatures, UnresolvedFeatureError

_CORE = Path(__file__).resolve().parents[3] / "core"
_COMPATIBILITY = _CORE / "compatibility"
_NAMESPACE = "parallax.compatibility"
_TRUE: dict[str, Any] = {"true": {}}


def _features(case: dict[str, Any]) -> frozenset[str]:
    return CaseFeatures(_COMPATIBILITY, {"case": case}).of("case")


def _named(name: str) -> str:
    return f"{_NAMESPACE}.{name}"


def _query(target: str, predicate: dict[str, Any] | None = None, **clauses: Any) -> dict[str, Any]:
    return {"target": _named(target), "predicate": predicate or {"true": {}}, **clauses}


def _read(model: str, query: dict[str, Any], **delivery: Any) -> frozenset[str]:
    return _features(
        {
            "shape": "read",
            "model": f"models/{model}.yaml",
            "when": {"objectQuery": query, **delivery},
        }
    )


def _writes(model: str, *steps: dict[str, Any]) -> frozenset[str]:
    return _features(
        {
            "shape": "writeSequence",
            "model": f"models/{model}.yaml",
            "when": {"writeSequence": list(steps)},
        }
    )


def _scenario(model: str, *steps: dict[str, Any]) -> frozenset[str]:
    return _features(
        {
            "shape": "scenario",
            "model": f"models/{model}.yaml",
            "when": {"scenario": list(steps)},
        }
    )


def _within(features: frozenset[str], *prefixes: str) -> set[str]:
    return {feature for feature in features if feature.startswith(prefixes)}


def _schema(schema: str) -> dict[str, Any]:
    return json.loads((_CORE / "schemas" / schema).read_text())


# --- predicates -------------------------------------------------------------


@pytest.mark.parametrize(
    ("model", "query", "expected"),
    [
        pytest.param(
            "orders",
            _query(
                "Order",
                {
                    "or": {
                        "operands": [
                            {"greaterThan": {"path": _named("Order.price"), "value": "1.00"}},
                            {
                                "startsWith": {
                                    "path": _named("Order.name"),
                                    "value": "a",
                                    "caseInsensitive": True,
                                }
                            },
                        ]
                    }
                },
            ),
            {
                "predicate.or",
                "predicate.greaterThan.numeric",
                "predicate.startsWith.string.caseInsensitive",
            },
            id="operator-by-type",
        ),
        pytest.param(
            "orders",
            _query("Order", {"any": {"path": _named("Order.items")}}),
            {"predicate.any.to-many-relationship.bare"},
            id="bare-relationship-quantifier",
        ),
        pytest.param(
            "animal",
            _query(
                "Dog",
                {
                    "exists": {
                        "path": _named("Dog.owner"),
                        "where": {"eq": {"path": "name", "value": "Ada"}},
                    }
                },
            ),
            {"predicate.exists.to-one-relationship.where", "predicate.eq.string"},
            id="inherited-reverse-relationship",
        ),
        pytest.param(
            "animal",
            _query("Dog", {"eq": {"path": _named("Dog.owner.name"), "value": "Ada"}}),
            {"predicate.through.to-one-relationship", "predicate.eq.string"},
            id="path-through-a-relationship",
        ),
        pytest.param(
            "note",
            _query(
                "Note",
                {
                    "and": {
                        "operands": [
                            {"eq": {"path": _named("Note.tag.weight"), "value": 1}},
                            {
                                "all": {
                                    "path": _named("Note.marks"),
                                    "where": {"isNull": {"path": "weight"}},
                                }
                            },
                        ]
                    }
                },
            ),
            {
                "predicate.and",
                "predicate.through.value-object",
                "predicate.eq.int64",
                "predicate.all.value-object[].where",
                "predicate.isNull.int64",
            },
            id="value-object-members",
        ),
        pytest.param(
            "predicate-traversal",
            _query(
                "Collar",
                {
                    "narrow": {
                        "path": _named("Collar.pet"),
                        "to": [_named("Dog")],
                        "operand": {"lessThan": {"path": "barkVolume", "value": 3}},
                    }
                },
            ),
            {"predicate.narrow.path", "predicate.lessThan.int32"},
            id="narrowed-path",
        ),
        pytest.param(
            "animal",
            _query(
                "Animal",
                {
                    "narrow": {
                        "to": [_named("Cat")],
                        "operand": {"eq": {"path": _named("Cat.indoor"), "value": True}},
                    }
                },
            ),
            {"predicate.narrow.position", "predicate.eq.boolean"},
            id="narrowed-position",
        ),
    ],
)
def test_a_predicate_carries_each_operator_over_what_its_path_reaches(
    model: str, query: dict[str, Any], expected: set[str]
) -> None:
    assert _within(_read(model, query), "predicate.") == expected


def test_a_scalar_quantifier_carries_its_collection_and_its_element() -> None:
    predicate = {
        "any": {"path": _named("Basket.tags"), "where": {"like": {"pattern": "a%"}}},
    }

    assert _within(_read("predicate-collections", _query("Basket", predicate)), "predicate.") == {
        "predicate.any.string[].where",
        "predicate.element",
        "predicate.like.string",
    }


def test_every_predicate_kind_of_the_schema_is_read() -> None:
    """A kind the schema gains is a failure here until its features are defined."""
    kinds = {
        alternative["$ref"].rpartition("/")[2]
        for alternative in _schema("predicate.schema.json")["$defs"]["predicate"]["oneOf"]
    }
    constant = {"true": {}}
    by_kind: dict[str, dict[str, Any]] = {
        "and": {"operands": [constant, constant]},
        "or": {"operands": [constant, constant]},
        "not": {"operand": constant},
        "group": {"operand": constant},
        "any": {"path": "Order.items"},
        "all": {"path": "Order.items", "where": constant},
        "none": {"path": "Order.items"},
        "exists": {"path": "Order.items"},
        "notExists": {"path": "Order.items"},
        "narrow": {"to": [_named("Order")], "operand": constant},
    }
    for kind in kinds:
        body = by_kind.get(kind, {} if kind in ("true", "false") else {"path": "Order.sku"})
        assert _within(_read("orders", _query("Order", {kind: body})), f"predicate.{kind}")


# --- the rest of a query ----------------------------------------------------


def test_a_query_carries_its_clauses_and_delivery() -> None:
    query = _query(
        "Order",
        orderBy=[
            {"attr": _named("Order.sku"), "nulls": "first"},
            {"attr": _named("Order.id"), "direction": "desc"},
        ],
        limit=3,
    )

    assert _within(_read("orders", query, stream={}), "query.") == {
        "query.target.standalone",
        "query.delivery.stream",
        "query.limit",
        "query.order.multiple-keys",
        "query.order.direction.asc",
        "query.order.direction.desc",
        "query.order.nulls.first",
    }
    assert "query.delivery.page" in _read("orders", query, page={})
    assert "query.delivery.list" in _read("orders", query)


@pytest.mark.parametrize(
    ("selection", "form"),
    [
        ({"asOf": "latest"}, "asOf.latest"),
        ({"asOf": "2024-01-01T00:00:00+00:00"}, "asOf.instant"),
        ({"asOfRange": {}}, "asOfRange"),
        ({"history": {}}, "history"),
    ],
)
def test_each_temporal_selection_is_read_by_dimension_and_temporality(
    selection: dict[str, Any], form: str
) -> None:
    bitemporal = _query(
        "Position", temporal={"valid-time": selection, "transaction-time": {"asOf": "latest"}}
    )
    unitemporal = _query("Balance", temporal={"transaction-time": selection})

    assert _within(_read("position", bitemporal), "query.temporal.") == {
        f"query.temporal.bitemporal.valid-time.{form}",
        "query.temporal.bitemporal.transaction-time.asOf.latest",
    }
    assert _within(_read("balance", unitemporal), "query.temporal.") == {
        f"query.temporal.transaction-time.transaction-time.{form}"
    }


def test_an_include_carries_each_hop_and_what_it_leaves_published() -> None:
    include = {
        "segments": [{"rel": _named("Person.pets"), "narrowTo": [_named("Cat")]}],
    }
    narrowed = _read("animal", _query("Person", includes=[include]))

    assert _within(narrowed, "query.include.") == {
        "query.include.to-many-relationship",
        "query.include.narrowTo",
    }
    assert {"value.layout.standalone", "value.layout.table-per-hierarchy"} <= narrowed
    assert "value.boolean" in narrowed
    assert not narrowed & {"value.int32", "value.numeric"}

    guarded = {
        "appliesTo": [_named("Dog")],
        "segments": [{"rel": _named("Animal.owner")}, {"rel": _named("Person.pets")}],
    }
    assert _within(_read("animal", _query("Pet", includes=[guarded])), "query.include.") == {
        "query.include.appliesTo",
        "query.include.nested",
        "query.include.to-one-relationship",
        "query.include.to-many-relationship",
    }


def test_a_narrowed_query_publishes_only_the_entities_left() -> None:
    everything = _read("animal", _query("Animal"))
    narrowed = _read("animal", _query("Animal", narrowTo=[_named("Dog")]))

    assert everything - narrowed == {"value.boolean", "value.numeric"}
    assert narrowed - everything == {"query.narrowTo"}


def test_a_published_value_carries_its_types_and_shapes() -> None:
    assert _within(_read("note", _query("Note")), "value.") == {
        "value.layout.standalone",
        "value.temporality.nontemporal",
        "value.int64",
        "value.string",
        "value.nullable",
        "value.value-object",
        "value.nullable-value-object",
        "value.value-object[]",
        "value.member.string",
        "value.member.int64",
        "value.member.nullable",
    }
    assert "value.version" in _read("account", _query("Account"))


def test_a_temporal_value_carries_its_temporality_and_not_its_endpoints() -> None:
    selection = {"asOf": "latest"}
    query = _query("Position", temporal={"valid-time": selection, "transaction-time": selection})

    assert _within(_read("position", query), "value.") == {
        "value.layout.standalone",
        "value.temporality.bitemporal",
        "value.int64",
        "value.string",
        "value.numeric",
    }


# --- writes -----------------------------------------------------------------


def test_an_insert_carries_every_member_it_states() -> None:
    row = {"id": 1, "title": "a", "body": None, "tag": {"label": "x", "weight": None}, "marks": []}
    insert = {"mutation": "insert", "entity": _named("Note"), "rows": [row]}

    assert _writes("note", insert) == {
        "write.insert",
        "write.temporality.nontemporal",
        "write.entity.standalone",
        "write.key.application-assigned.stated",
        "write.insert.int64",
        "write.insert.string",
        "write.insert.null",
        "write.insert.value-object",
        "write.insert.value-object[]",
        "write.member.string",
        "write.member.int64",
        "write.member.null",
    }


def test_a_target_write_is_a_call_of_its_own() -> None:
    keyed = {
        "mutation": "amend",
        "entity": _named("Account"),
        "rows": [{"id": 1, "balance": "2.00"}],
    }
    target = {**keyed, "ifVersion": 1}
    shared = {"write.temporality.nontemporal", "write.entity.standalone"}

    assert _writes("account", keyed) == shared | {"write.amend", "write.amend.numeric"}
    assert _writes("account", target) == shared | {
        "write.target.amend",
        "write.target.amend.numeric",
        "write.target.ifVersion",
        "write.target.key.int64",
    }


def test_a_generated_key_is_carried_whether_or_not_it_is_stated() -> None:
    insert = {"mutation": "insert", "entity": _named("Pass"), "rows": [{"holder": "Ada"}]}
    features = _writes("pk-key-sequence", insert)

    assert "write.key.key-sequence.omitted" in features
    assert "write.insert.int64" not in features


def test_a_primary_key_that_addresses_an_object_is_not_an_assignment() -> None:
    amend = {
        "mutation": "amend",
        "entity": _named("Account"),
        "rows": [{"id": 1, "balance": "2.00", "observedVersion": 1}],
    }

    assert _within(_writes("account", amend), "write.amend") == {
        "write.amend",
        "write.amend.numeric",
    }


def test_a_bitemporal_write_carries_its_window() -> None:
    amend = {
        "mutation": "amend",
        "entity": _named("Position"),
        "rows": [{"id": 1, "value": "2.00"}],
        "validFrom": "2024-01-01T00:00:00+00:00",
    }
    bounded = {**amend, "mutation": "amendUntil", "until": "2024-02-01T00:00:00+00:00"}

    assert {"write.window.open", "write.temporality.bitemporal"} <= _writes("position", amend)
    assert "write.window.bounded" in _writes("position", bounded)


def test_a_predicate_selected_write_carries_its_predicate_and_assignments() -> None:
    write = {
        "mutation": "amend",
        "target": {
            "entity": _named("Account"),
            "predicate": {"eq": {"path": _named("Account.owner"), "value": "Ada"}},
        },
        "assignments": [{"attr": _named("Account.balance"), "value": "2.00"}],
    }

    assert _scenario("account", {"write": write}) == {
        "write.where.amend",
        "write.where.amend.numeric",
        "predicate.eq.string",
    }


def test_a_predicate_replacement_carries_the_key_its_row_states() -> None:
    write = {
        "mutation": "replace",
        "target": {"entity": _named("Account"), "predicate": {"true": {}}},
        "row": {"id": 9, "owner": "Ada"},
    }

    assert _within(_scenario("account", {"write": write}), "write.") == {
        "write.where.replace",
        "write.where.replace.int64",
        "write.where.replace.string",
    }


@pytest.mark.parametrize(
    "attribute", [_named("Missing.balance"), _named("Order.price"), "balance", _named("Account")]
)
def test_an_assignment_names_a_member_of_the_predicate_target(attribute: str) -> None:
    write = {
        "mutation": "amend",
        "target": {"entity": _named("Account"), "predicate": {"true": {}}},
        "assignments": [{"attr": attribute, "value": "2.00"}],
    }

    with pytest.raises(UnresolvedFeatureError, match=attribute):
        _scenario("account", {"write": write})


def test_every_mutation_of_the_schema_is_read_as_its_own_verb() -> None:
    mutations = _schema("compatibility-case.schema.json")["properties"]["when"]["properties"][
        "writeSequence"
    ]["items"]["properties"]["mutation"]["enum"]
    for mutation in mutations:
        step = {"mutation": mutation, "entity": _named("Account"), "rows": [{"id": 1}]}
        assert f"write.{mutation}" in _writes("account", step)


# --- scenarios and edits ----------------------------------------------------


def test_a_refused_submission_carries_only_the_refusal() -> None:
    refused = {
        "mutation": "amend",
        "entity": _named("Account"),
        "rows": [{"id": 1, "owner": "b"}],
        "expectError": "write-evidence-consumed",
    }

    assert _scenario("account", {"write": [refused]}) == {"refused.write.write-evidence-consumed"}


def test_a_snapshot_step_is_read_where_its_source_stands() -> None:
    pets = {"segments": [{"rel": _named("Person.pets")}]}
    find = {"objectQuery": _query("Person", includes=[pets])}
    access = {"action": "access", "on": 0, "path": "pets"}
    features = _scenario(
        "animal",
        find,
        access,
        {"action": "mutate", "on": 1, "set": {"licenseId": None}},
        {"action": "mutate", "on": 0},
    )

    assert "value.access.to-many-relationship" in features
    assert _within(features, "edit.") == {
        "edit.of.entity",
        "edit.source.access",
        "edit.source.read",
        "edit.string",
        "edit.null",
        "edit.change-free",
    }


def test_a_keyed_action_carries_its_verb() -> None:
    assert _scenario("account", {"action": "insert"}, {"action": "amend"}) == {
        "write.insert",
        "write.amend",
    }


_FIND = {"uow": "g", "objectQuery": _query("Account")}


def _submission(**entry: Any) -> dict[str, Any]:
    return {"mutation": "amend", "entity": _named("Account"), "row": {"id": 1}, **entry}


def test_a_submission_carries_the_source_it_names() -> None:
    inserted = _submission(mutation="insert")
    steps = [
        _FIND,
        {"uow": "g", "write": [inserted, _submission(on="/scenario/1/write/0")]},
        {"uow": "g", "write": [_submission(on=0)]},
    ]

    assert _within(_scenario("account", *steps), "write.source.") == {
        "write.source.read",
        "write.source.insertion",
    }


@pytest.mark.parametrize(
    ("source", "inserted"),
    [
        pytest.param(9, {}, id="a-step-past-the-last"),
        pytest.param(1, {}, id="a-step-that-is-no-find"),
        pytest.param("/scenario/9/write/0", {}, id="a-submission-past-the-last"),
        pytest.param("/scenario/1/write/1", {}, id="itself"),
        pytest.param("/scenario/01/write/0", {}, id="a-zero-padded-pointer"),
        pytest.param("/scenario/1/write/0", {"mutation": "amend"}, id="no-insert"),
        pytest.param(
            "/scenario/1/write/0", {"expectError": "write-evidence-already-claimed"}, id="refused"
        ),
    ],
)
def test_a_submission_source_that_answered_no_value_is_a_failure(
    source: int | str, inserted: dict[str, Any]
) -> None:
    insert = _submission(**{"mutation": "insert", **inserted})
    write = {"uow": "g", "write": [insert, _submission(on=source)]}

    with pytest.raises(UnresolvedFeatureError, match=r"write\[1\]"):
        _scenario("account", _FIND, write)


@pytest.mark.parametrize("action", [{"action": "mutate"}, {"action": "access", "path": "pets"}])
def test_an_action_names_an_earlier_step(action: dict[str, Any]) -> None:
    find = {"objectQuery": _query("Person")}

    with pytest.raises(UnresolvedFeatureError, match="step 1"):
        _scenario("animal", {**action, "on": 1}, find)


def _edit(model: str = "note", **edit: Any) -> frozenset[str]:
    return _features({"shape": "edit", "model": f"models/{model}.yaml", "when": {"edit": edit}})


def test_an_edit_carries_its_source_position_and_assignments() -> None:
    constructed = {"origin": "constructed", "value": {"id": 1}}
    read = {"origin": "read", "objectQuery": _query("Note")}

    assert _edit(source=constructed) == {
        "edit.source.constructed",
        "edit.of.entity",
        "edit.change-free",
    }
    nested = _edit(source={**read, "path": _named("Note.tag")}, set={"weight": 1})
    assert _within(nested, "edit.") == {
        "edit.source.read",
        "edit.of.value-object",
        "edit.int64",
    }
    assert "query.target.standalone" in nested
    assert "edit.member.string" in _edit(source=constructed, set={"tag": {"label": "b"}})


@pytest.mark.parametrize("path", [_named("Note.id"), _named("Note"), _named("Order.items")])
def test_an_edit_path_that_names_no_value_object_is_a_failure(path: str) -> None:
    with pytest.raises(UnresolvedFeatureError, match=path):
        _edit(source={"origin": "read", "objectQuery": _query("Note"), "path": path})


def test_an_edit_path_crosses_value_objects_alone() -> None:
    source = {"origin": "constructed", "value": {"id": 1}}
    point = {**source, "path": _named("Customer.address.geo.point")}

    assert "edit.float64" in _edit("customer", source=point, set={"lat": 1.5})
    with pytest.raises(UnresolvedFeatureError, match="to-one relationship"):
        _edit("customer", source={**source, "path": _named("Location.customer.address")})


def test_an_edit_is_read_where_its_query_leaves_off() -> None:
    def edit(narrow: str, **edit: Any) -> frozenset[str]:
        query = _query("Document", narrowTo=[_named(narrow)])
        path = {"path": edit.pop("path")} if "path" in edit else {}
        return _edit("document", source={"origin": "read", "objectQuery": query, **path}, **edit)

    annotation = _named("Memo.annotation")
    assert "edit.string" in edit("Memo", set={"body": "b"})
    assert "edit.of.value-object" in edit("Memo", path=annotation)
    with pytest.raises(UnresolvedFeatureError, match="body"):
        edit("FinancialDocument", set={"body": "b"})
    with pytest.raises(UnresolvedFeatureError, match=annotation):
        edit("FinancialDocument", path=annotation)


_DORMANT = "dormant-position-layout-twin-columns"


@pytest.mark.parametrize("edit", [{"set": {"sketch": "s"}}, {}])
def test_an_edit_whose_read_can_return_no_entity_is_a_failure(edit: dict[str, Any]) -> None:
    query = _query("Concept")

    assert "query.target.abstract-subtype" in _read(_DORMANT, query)
    with pytest.raises(UnresolvedFeatureError, match="no concrete subtype"):
        _edit(_DORMANT, source={"origin": "read", "objectQuery": query}, **edit)


@pytest.mark.parametrize(
    ("path", "followed"),
    [
        ("concept", {"to-one"}),
        ("concept.workbenches", {"to-one", "to-many"}),
        ("prototypes.workbenches", {"to-many"}),
    ],
)
def test_an_access_past_a_dormant_position_follows_what_is_declared(
    path: str, followed: set[str]
) -> None:
    find = {"objectQuery": _query("Workbench")}
    access = {"action": "access", "on": 0, "path": path}

    assert _within(_scenario(_DORMANT, find, access), "value.access.") == {
        f"value.access.{kind}-relationship" for kind in followed
    }
    with pytest.raises(UnresolvedFeatureError, match="missing"):
        _scenario(_DORMANT, find, {**access, "path": f"{path}.missing"})
    with pytest.raises(UnresolvedFeatureError, match="no earlier Entity stands"):
        _scenario(_DORMANT, find, access, {"action": "mutate", "on": 1})


# --- what carries nothing, and what cannot be read --------------------------


@pytest.mark.parametrize(
    ("when", "feature"),
    [
        ({"objectQuery": {}}, {"refused.query.some-rule"}),
        ({"write": {}}, {"refused.write.some-rule"}),
        ({"model": {}}, set()),
        ({"binding": {}}, set()),
    ],
)
def test_a_rejected_case_carries_its_rule_by_the_kind_of_input(
    when: dict[str, Any], feature: set[str]
) -> None:
    case = {"shape": "rejected", "when": when, "then": {"rejectedRule": "some-rule"}}

    assert _features(case) == feature


def test_every_action_member_of_the_case_schema_is_read_or_known_to_carry_nothing() -> None:
    """A member the case format gains is a failure here until its features are defined."""
    read = {"objectQuery", "writeSequence", "scenario", "edit", "write", "stream", "page"}
    silent = {
        "actorIdentity",
        "attempts",
        "binding",
        "boundary",
        "concurrency",
        "databaseAuthorization",
        "equivalentEncodings",
        "evolve",
        "model",
        "uow",
    }
    when = _schema("compatibility-case.schema.json")["properties"]["when"]["properties"]

    assert read | silent == when.keys()
    for member in ("attempts", "boundary", "concurrency", "evolve"):
        assert not _features({"shape": "other", "model": "models/none.yaml", "when": {member: []}})


@pytest.mark.parametrize(
    ("query", "message"),
    [
        (_query("Order", {"eq": {"path": _named("Order.missing"), "value": 1}}), "missing"),
        (_query("Missing"), "Missing"),
        (_query("Order", {"resembles": {"path": _named("Order.sku")}}), "resembles"),
        (_query("Order", orderBy=[{"attr": _named("Order.missing")}]), "missing"),
        (_query("Order", includes=[{"segments": [{"rel": _named("Order.missing")}]}]), "missing"),
        (_query("Order", orderBy=[{"attr": _named("OrderItem.quantity")}]), "OrderItem.quantity"),
        (
            _query(
                "Order",
                includes=[
                    {"segments": [{"rel": _named("Order.items")}, {"rel": _named("Order.tags")}]}
                ],
            ),
            "Order.tags",
        ),
        (_query("Order", temporal={"transaction-time": {"asOf": "latest"}}), "undeclared"),
    ],
)
def test_a_reference_that_does_not_resolve_is_a_failure(
    query: dict[str, Any], message: str
) -> None:
    with pytest.raises(UnresolvedFeatureError, match=message):
        _read("orders", query)


@pytest.mark.parametrize(
    "query",
    [
        _query("Animal", narrowTo=[_named("Dog"), _named("Typo")]),
        _query(
            "Animal",
            includes=[
                {
                    "appliesTo": [_named("Dog"), _named("Typo")],
                    "segments": [{"rel": _named("Animal.owner")}],
                }
            ],
        ),
        _query(
            "Person",
            includes=[
                {
                    "segments": [
                        {"rel": _named("Person.pets"), "narrowTo": [_named("Dog"), _named("Typo")]}
                    ]
                }
            ],
        ),
        _query("Animal", {"narrow": {"to": [_named("Dog"), _named("Typo")], "operand": _TRUE}}),
    ],
    ids=["result", "include-source", "include-target", "predicate"],
)
def test_every_alternative_of_a_subtype_selection_resolves(query: dict[str, Any]) -> None:
    with pytest.raises(UnresolvedFeatureError, match="Typo"):
        _read("animal", query)


def test_an_include_is_read_where_the_segment_before_it_leaves_off(tmp_path: Path) -> None:
    model = yaml.safe_load((_COMPATIBILITY / "models" / "animal.yaml").read_text())
    entities = {entity["name"]: entity for entity in model["entities"]}
    join = {"source": "id", "target": {"entity": _named("Dog"), "attribute": "ownerId"}}
    entities["Person"]["relationships"].append(
        {"name": "dogs", "cardinality": "one-to-many", "join": join}
    )
    entities["Dog"]["relationships"] = [{"name": "handler", "reverseOf": _named("Person.dogs")}]
    (tmp_path / "model.yaml").write_text(yaml.safe_dump(model))

    def read(*narrow: str) -> frozenset[str]:
        pets = {"rel": _named("Person.pets"), "narrowTo": [_named(name) for name in narrow]}
        path = {"segments": [pets, {"rel": _named("Dog.handler")}]}
        case = {
            "shape": "read",
            "model": "model.yaml",
            "when": {"objectQuery": _query("Person", includes=[path])},
        }
        return CaseFeatures(tmp_path, {"case": case}).of("case")

    assert "query.include.to-one-relationship" in read("Dog")
    with pytest.raises(UnresolvedFeatureError, match="Dog.handler"):
        read("Dog", "Cat")


def test_an_include_spells_an_inherited_relationship_by_its_declaring_entity() -> None:
    def read(relationship: str) -> frozenset[str]:
        segment = {"rel": _named(relationship), "narrowTo": [_named("Wolf")]}
        query = _query("Fox", includes=[{"segments": [segment]}])
        return _read("composed-beast-document-reader", query)

    assert "query.include.narrowTo" in read("Beast.followers")
    with pytest.raises(UnresolvedFeatureError, match="Fox.followers"):
        read("Fox.followers")


@pytest.mark.parametrize("content", [None, "entity: ["], ids=["missing", "malformed"])
def test_a_model_that_cannot_be_read_is_a_failure(content: str | None, tmp_path: Path) -> None:
    if content is not None:
        (tmp_path / "model.yaml").write_text(content)
    case = {"shape": "read", "model": "model.yaml", "when": {"objectQuery": _query("Order")}}

    with pytest.raises(UnresolvedFeatureError):
        CaseFeatures(tmp_path, {"case": case}).of("case")


def test_an_assignment_that_does_not_resolve_is_a_failure() -> None:
    with pytest.raises(UnresolvedFeatureError, match="missing"):
        _edit(source={"origin": "constructed", "value": {"id": 1}}, set={"missing": 1})


def test_exactly_the_corpus_cases_that_state_an_input_carry_a_feature() -> None:
    problems: list[Any] = []
    cases = {
        named.case_id: document
        for named, _path, document in identified_cases(
            _COMPATIBILITY, module_ids(_COMPATIBILITY, problems), problems
        )
    }
    features = CaseFeatures(_COMPATIBILITY, cases)
    inputs = {"objectQuery", "write", "writeSequence", "scenario", "edit"}
    misread = {
        case_id: document["shape"]
        for case_id, document in cases.items()
        if bool(features.of(case_id)) != bool(inputs & document.get("when", {}).keys())
    }

    assert not problems
    assert not misread
