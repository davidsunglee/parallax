"""Compare idiomatic queries with their corpus Object Queries.

Rejected queries are compared before validation.
"""

from __future__ import annotations

from collections.abc import Callable
from decimal import Decimal
from pathlib import Path
from typing import Any, cast

import pytest

from parallax.conformance.animal_owner import ANIMAL_MODEL as ANIMAL_OWNER_MODEL
from parallax.conformance.animal_owner import Person as AnimalOwnerPerson
from parallax.conformance.class_models import MODELS as CLASS_MODELS
from parallax.conformance.dormant_position_document_models import Concept as DocumentConcept
from parallax.conformance.dormant_position_models import (
    DORMANT_POSITION_COLUMNS,
    Concept,
    Gadget,
    Prototype,
)
from parallax.conformance.models import load_domain_models
from parallax.conformance.predicate_models import Basket
from parallax.conformance.read_models import Animal as AnimalRoot
from parallax.conformance.read_models import (
    Pet,
    WildBoar,
)
from parallax.conformance.story_models import ORDERS_MODEL, Order, OrderItem, Position
from parallax.conformance.typed_queries import GRAPH_READS, PAGES, READS
from parallax.conformance.vo_models import (
    Contact,
    ContactPhone,
)
from parallax.core import AllPredicate, DomainModel, Entity, ObjectQuery, Predicate
from parallax.core._execution._read_query import resolve_read_query
from parallax.core.internal.base import InvalidValueError, UsageError
from parallax.core.internal.entity._authored_resolver import object_query_node
from parallax.core.internal.entity._model import model_of
from parallax.core.internal.object_query import LATEST, deserialize
from tests._support import inheritance_models as im
from tests._support import snapshot_models as sm
from tests._support import value_object_models as vm
from tests._support.api_trials import exercises, pairs_driven_by, trials
from tests._support.case_corpus import case as corpus_case
from tests._support.corpus import case_document, same_wire_value
from tests._support.errors import raises_code
from tests._support.query_probes import authored_document, canonical_document, typed_resolved
from tests.api._scenario_trace import TracedDatabase, reset_for

# case id -> the idiomatic query that must canonicalize to the case's own document.
BUILDERS: dict[str, ObjectQuery[Any, Any]] = {
    **READS,
    **GRAPH_READS,
    **PAGES,
    # A whole query narrowed after it is authored, over each table strategy.
    "m-inheritance-013": sm.Animal.where(sm.Animal.all).narrow(sm.Pet),
    "m-inheritance-052": im.Document.where(im.Document.all).narrow(im.FinancialDocument),
    # An include of a position with no composed concrete subtype.
    "m-inheritance-158": Concept.where(Concept.all).include(Concept.workbenches.concept),
    "m-inheritance-159": DocumentConcept.where(DocumentConcept.all).include(
        DocumentConcept.workbenches.concept
    ),
    # A disjunction as a relationship quantifier's predicate.
    "m-navigate-026": Order.where(
        Order.items.any((OrderItem.sku == "A-100") | (OrderItem.sku == "B-200"))
    ),
    "m-navigate-027": Order.where(
        Order.items.none((OrderItem.sku == "A-100") | (OrderItem.sku == "B-200"))
    ),
}

_DESCRIPTOR_MODELS = load_domain_models()


# Queries whose dotted paths continue past a relationship keep Python member
# names until a model with Entity Classes resolves them, so a descriptor-formed
# model, which indexes no class, can neither resolve nor export them.
_UNFINISHED: frozenset[str] = frozenset(
    {
        "m-inheritance-076",
        "m-inheritance-078",
        "m-inheritance-154",
        "m-inheritance-158",
        "m-inheritance-159",
        "m-inheritance-160",
        "m-predicate-110",
        "m-predicate-121",
        "m-predicate-122",
        "m-predicate-123",
        "m-read-delivery-012",
        "m-snapshot-read-004",
        "m-snapshot-read-005",
        "m-snapshot-read-051",
    }
)


@pytest.mark.parametrize("case_id", sorted(BUILDERS), ids=sorted(BUILDERS))
def test_the_idiomatic_query_builds_the_corpus_object_query(case_id: str) -> None:
    model = CLASS_MODELS[Path(corpus_case(case_id).model).stem]
    authored = case_document(corpus_case(case_id))["when"]["objectQuery"]
    assert same_wire_value(canonical_document(BUILDERS[case_id], model), authored)


@pytest.mark.parametrize("case_id", sorted(BUILDERS.keys() - _UNFINISHED))
def test_the_idiomatic_query_resolves_as_its_canonical_query_does(case_id: str) -> None:
    # The corpus model forms from its descriptor, so it indexes no Entity Class:
    # the Typed query resolves through its declared facts alone, adopting its
    # prepared operands, and converges on the product the canonical query's
    # decoded literals resolve to.
    model = _DESCRIPTOR_MODELS[Path(corpus_case(case_id).model).stem]
    query = BUILDERS[case_id]
    canonical = resolve_read_query(object_query_node(query, model), model=model_of(model))
    assert typed_resolved(query, model) == canonical


@pytest.mark.parametrize("case_id", sorted(_UNFINISHED))
def test_a_model_without_entity_classes_refuses_an_unfinished_path(case_id: str) -> None:
    model = _DESCRIPTOR_MODELS[Path(corpus_case(case_id).model).stem]
    with raises_code(UsageError, "query-expression-invalid", match="through Wire instead"):
        typed_resolved(BUILDERS[case_id], model)


def test_expression_rejects_bool_misuse() -> None:
    with pytest.raises(TypeError, match="no truth value"):
        bool(Order.id == 1)  # a Predicate has no truth value
    with pytest.raises(TypeError, match="no truth value"):
        bool(Order.sku)  # a bare scalar expression has no truth value


def test_a_predicate_is_obtained_only_by_authoring() -> None:
    with pytest.raises(TypeError, match="never constructed directly"):
        Predicate("junk")  # pyright: ignore[reportArgumentType]
    with pytest.raises(TypeError):
        AllPredicate("junk")  # pyright: ignore[reportCallIssue]


# --------------------------------------------------------------------------- #
# Rejected-case proofs (m-predicate / m-navigate / m-value-object): a rejected #
# case's `when.objectQuery` never reaches execution. Cases whose native values #
# and operators are valid are refused by the read gate and by the export with  #
# the case's own rule. Serialized-only carrier/operator failures are rejected  #
# by the fluent authoring surface as `query-expression-invalid`; their corpus  #
# rules remain graded by the serialized rejected lane.                         #
# --------------------------------------------------------------------------- #
# Each entry builds the whole rejected query, naming the same queried target the
# case does — a rejected case now carries its own `target` rather than falling
# back to a default the runner resolves.
#
# Two of these predicates deliberately address a position the query is NOT at,
# which is the very thing `Predicate`'s contravariance refuses statically. They
# go through `_out_of_position` so the erasure is stated once, where the reason
# is: the rejection under test is model-aware, and the whole point of the case
# is that no static parameter can decide it — the model is what says whether
# `Dog` is a subtype of the queried position at all.
REJECTED_BUILDERS: dict[str, Callable[[], ObjectQuery[Any, Any]]] = {
    "m-predicate-039": lambda: Order.where(Order.price.between(Decimal("50.75"), Decimal("20.00"))),
    "m-predicate-040": lambda: vm.Customer.where(vm.Customer.address.geo.elevation.between(12, 5)),
    # The animal-owner mirror composes `Person` alongside the family, so a
    # predicate over the owner is CONSTRUCTIBLE at the family position and is
    # refused for naming an entity outside it rather than for naming nothing.
    "m-predicate-045": lambda: _out_of_position(AnimalRoot, AnimalOwnerPerson.name == "Ada"),
    "m-inheritance-040": lambda: AnimalRoot.where(AnimalRoot.is_a(AnimalOwnerPerson)),
    "m-inheritance-041": lambda: _out_of_position(sm.Animal, sm.Dog.bark_volume > 5),
    "m-inheritance-042": lambda: sm.Animal.where(
        sm.Animal.is_a(sm.Dog, where=sm.Animal.is_a(sm.Cat))
    ),
    # `Person.pets` targets the abstract subtype Pet; narrowing past its
    # reachable set (WildBoar, a sibling branch) raises the relationship rule.
    "m-inheritance-064": lambda: AnimalOwnerPerson.where(
        AnimalOwnerPerson.pets.any(Pet.is_a(WildBoar))
    ),
    "m-inheritance-132": lambda: sm.Animal.where(sm.Animal.is_a(sm.Dog, sm.Pet)),
    "m-inheritance-178": lambda: Gadget.where(Gadget.is_a(Prototype)),
    "m-predicate-055": lambda: Order.where(Order.items.sku == "A-100"),
    "m-predicate-057": lambda: Order.where(Order.items.any(cast("Any", Order.name == "Ada"))),
    "m-predicate-108": lambda: Basket.where(
        Basket.owner.exists(cast("Any", Basket.label == "one"))
    ),
    "m-read-planning-032": lambda: Order.where(Order.all).include(Order.items.order.items),
    "m-temporal-read-024": lambda: Position.where(Position.all).as_of(tx_time=LATEST),
}


def _out_of_position[E: Entity](
    target: type[E], predicate: Predicate[Any]
) -> ObjectQuery[Any, Any]:
    """``target``'s query over a predicate addressing another position entirely."""
    return target.where(cast("Predicate[E]", predicate))


# case id -> the Domain Model the rejected query is executed against.
# Authoring reaches no model, so the rule fires at the shared read gate rather
# than at `Entity.where`; the model each target belongs to is what states it.
REJECTED_MODELS: dict[str, DomainModel] = {
    "m-predicate-039": ORDERS_MODEL,
    "m-predicate-040": vm.CUSTOMER_MODEL,
    "m-predicate-045": ANIMAL_OWNER_MODEL,
    "m-inheritance-040": ANIMAL_OWNER_MODEL,
    "m-inheritance-041": sm.ANIMAL_MODEL,
    "m-inheritance-064": ANIMAL_OWNER_MODEL,
    "m-inheritance-132": sm.ANIMAL_MODEL,
    "m-inheritance-042": sm.ANIMAL_MODEL,
    "m-inheritance-178": DORMANT_POSITION_COLUMNS,
    "m-predicate-055": ORDERS_MODEL,
    "m-predicate-057": ORDERS_MODEL,
    "m-predicate-108": CLASS_MODELS["predicate-collections"],
    "m-read-planning-032": ORDERS_MODEL,
    "m-temporal-read-024": CLASS_MODELS["position"],
}


AUTHORING_REJECTIONS: dict[str, Callable[[], object]] = {
    "m-predicate-041": lambda: vm.Customer.address.phones.any(vm.Phone.number.between(42, 7)),
    "m-predicate-042": lambda: vm.Customer.address.geo.elevation.starts_with("1"),
    "m-predicate-043": lambda: Contact.address.phones.any(ContactPhone.expires.starts_with("2024")),
    "m-predicate-044": lambda: Contact.address.phones.any(ContactPhone.expires.ends_with("-01")),
    "m-value-object-038": lambda: vm.Customer.address.city == 42,
}


@pytest.mark.parametrize("case_id", sorted(AUTHORING_REJECTIONS), ids=sorted(AUTHORING_REJECTIONS))
def test_serialized_only_rejections_fail_at_native_query_authoring(case_id: str) -> None:
    rule = case_document(corpus_case(case_id))["then"]["rejectedRule"]
    assert rule in {"neutral-literal-type-mismatch", "string-predicate-non-string-member"}
    with raises_code(UsageError, "query-expression-invalid") as caught:
        AUTHORING_REJECTIONS[case_id]()
    assert isinstance(caught.value, InvalidValueError) is (rule == "neutral-literal-type-mismatch")


@pytest.mark.parametrize("case_id", sorted(REJECTED_BUILDERS), ids=sorted(REJECTED_BUILDERS))
def test_the_idiomatic_query_rejects_the_corpus_rule_at_the_read_gate(case_id: str) -> None:
    expected_rule = case_document(corpus_case(case_id))["then"]["rejectedRule"]
    query = REJECTED_BUILDERS[case_id]()
    with pytest.raises(UsageError) as typed:
        typed_resolved(query, REJECTED_MODELS[case_id])
    assert typed.value.code == expected_rule
    with pytest.raises(UsageError) as exported:
        object_query_node(query, REJECTED_MODELS[case_id])
    assert exported.value.code == expected_rule
    corpus_query = deserialize(case_document(corpus_case(case_id))["when"]["objectQuery"])
    with pytest.raises(UsageError) as corpus:
        resolve_read_query(corpus_query, model=model_of(REJECTED_MODELS[case_id]))
    assert corpus.value.code == expected_rule


_FIND_REFUSAL_DRIVER = "test_object_query_no_drift.py::test_find_refuses_the_corpus_query"


@pytest.mark.parametrize(
    "case_id",
    trials(
        _FIND_REFUSAL_DRIVER,
        lambda exercise: exercise.case_id,
    ),
)
def test_find_refuses_the_corpus_query(case_id: str, profile_run: Any) -> None:
    case = corpus_case(case_id)
    reset_for(case, profile_run)
    db = TracedDatabase(profile_run.port, REJECTED_MODELS[case_id])
    document = case_document(case)
    query = REJECTED_BUILDERS[case_id]()
    assert same_wire_value(
        authored_document(query, REJECTED_MODELS[case_id]), document["when"]["objectQuery"]
    )
    with raises_code(UsageError, document["then"]["rejectedRule"]):
        db.find(query)
    assert db.observation.database_calls == 0


@exercises("m-object-query-011")
def test_a_sorted_read_refuses_the_corpus_keys_naming_one_attribute_twice(profile_run: Any) -> None:
    case = corpus_case("m-object-query-011")
    db = TracedDatabase(profile_run.port, reset_for(case, profile_run))
    keys = (Order.qty.desc(), Order.name.asc(), Order.qty.asc().nulls_first())
    unsorted = Order.where(Order.all)
    document = case_document(case)
    stated = document["when"]["objectQuery"]
    assert [canonical_document(unsorted.order_by(key), ORDERS_MODEL) for key in keys] == [
        {**stated, "orderBy": [key]} for key in stated["orderBy"]
    ]
    with raises_code(UsageError, document["then"]["rejectedRule"]):
        db.find(unsorted.order_by(*keys))
    assert db.observation.database_calls == 0


def test_every_rejected_query_builder_is_run_by_find() -> None:
    assert set(REJECTED_BUILDERS) == set(REJECTED_MODELS)
    assert {(case_id, "typed") for case_id in REJECTED_BUILDERS} == pairs_driven_by(
        _FIND_REFUSAL_DRIVER
    )


def test_duplicate_subtype_selection_is_rejected_during_query_construction() -> None:
    expected = case_document(corpus_case("m-inheritance-133"))["when"]["objectQuery"]
    assert expected["narrowTo"] == [
        "parallax.compatibility.Dog",
        "parallax.compatibility.Dog",
    ]
    with raises_code(UsageError, "query-path-invalid"):
        sm.Animal.is_a(sm.Dog, sm.Dog)
