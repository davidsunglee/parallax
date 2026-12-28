"""Compare idiomatic queries with their corpus Object Queries.

Rejected queries are compared before validation; scenario queries are recorded
by test_graph_story_no_drift. ReadStory builders are shared with database tests;
`api_suite.exercises` names the test that runs each query it registers.
"""

from __future__ import annotations

import datetime as dt
from collections.abc import Callable
from decimal import Decimal
from pathlib import Path
from typing import Any, cast

import pytest

from parallax.conformance import engine
from parallax.conformance._lifecycle_observation import LifecycleObservation
from parallax.conformance.animal_owner import ANIMAL_MODEL as ANIMAL_OWNER_MODEL
from parallax.conformance.animal_owner import Person as AnimalOwnerPerson
from parallax.conformance.class_models import MODELS as CLASS_MODELS
from parallax.conformance.composed_beast_document_models import Beast as DocumentBeast
from parallax.conformance.composed_beast_document_models import Wolf as DocumentWolf
from parallax.conformance.composed_beast_models import Beast, Keeper, Wolf
from parallax.conformance.dormant_position_document_models import Concept as DocumentConcept
from parallax.conformance.dormant_position_document_models import (
    Prototype as DocumentPrototype,
)
from parallax.conformance.dormant_position_document_models import (
    Workbench as DocumentWorkbench,
)
from parallax.conformance.dormant_position_models import (
    DORMANT_POSITION_COLUMNS,
    Concept,
    Gadget,
    Prototype,
    Workbench,
)
from parallax.conformance.edit_models import Note
from parallax.conformance.graph_models import Policy
from parallax.conformance.models import load_domain_models
from parallax.conformance.rate_sheet_document_models import RateSheet as DocumentRateSheet
from parallax.conformance.read_models import Animal as AnimalRoot
from parallax.conformance.read_models import (
    Cat,
    Document,
    Dog,
    FinancialDocument,
    Payment,
    Person,
    Pet,
    RateSheet,
    Ticket,
    WildBoar,
)
from parallax.conformance.read_stories import PAGE_STORIES, READ_STORIES, PageStory
from parallax.conformance.story_models import ORDERS_MODEL, Order
from parallax.conformance.vo_models import (
    Branch,
    Contact,
    ContactPhone,
    Customer,
    CustomerPhone,
    Supplier,
)
from parallax.core import AllPredicate, DomainModel, Entity, ObjectQuery, Predicate
from parallax.core._execution._read_query import resolve_read_query
from parallax.core.internal.base import InvalidValueError, UsageError
from parallax.core.internal.entity._authored_resolver import object_query_node
from parallax.core.internal.entity._model import model_of
from parallax.core.internal.object_query import LATEST, deserialize
from parallax.snapshot import connect
from tests._support import inheritance_models as im
from tests._support import snapshot_models as sm
from tests._support import value_object_models as vm
from tests._support.api_trials import exercises, pairs_driven_by, trials
from tests._support.bindings import TEST_BINDING
from tests._support.case_corpus import case as corpus_case
from tests._support.corpus import case_document, case_fixtures
from tests._support.errors import raises_code
from tests._support.query_probes import authored_document, canonical_document, typed_resolved
from tests._support.root_ownership import own_root

# case id -> the idiomatic query that must canonicalize to the case's own document.
BUILDERS: dict[str, Callable[[], ObjectQuery[Any, Any]]] = {
    # The Predicate / temporal-read / navigate / single-concrete-inheritance
    # read examples: derived from the SAME `build()` the real-database runner
    # executes (`read_stories.READ_STORIES`) — see this file's own docstring.
    **{story.case_id: story.build for story in READ_STORIES},
    **{story.case_id: story.build for story in PAGE_STORIES},
    # Deep-fetch include paths (m-read-planning) that also drive an executable graph
    # story (`parallax.conformance.graph_stories`) — the SAME query expression;
    # this entry is the query-shape no-drift half, the story is the execution half.
    "m-snapshot-read-001": lambda: Order.where(Order.id == 1).include(
        Order.items, Order.items_by_ship_date
    ),
    "m-snapshot-read-004": lambda: Order.where(Order.id == 999).include(Order.items.statuses),
    "m-snapshot-read-005": lambda: Order.where(Order.id == 4).include(Order.items.statuses),
    "m-snapshot-read-011": lambda: Order.where(Order.id == 1).include(Order.items.order),
    "m-snapshot-read-051": lambda: Ticket.where(Ticket.all).include(Ticket.parking.vehicle.dealer),
    "m-read-planning-028": lambda: (
        RateSheet.where(RateSheet.all)
        .as_of(
            valid_time=dt.datetime(2024, 6, 1, tzinfo=dt.UTC),
            tx_time=dt.datetime(2024, 1, 15, tzinfo=dt.UTC),
        )
        .include(RateSheet.rates)
    ),
    "m-read-planning-029": lambda: (
        RateSheet.where(RateSheet.all)
        .as_of(valid_time=dt.datetime(2024, 6, 1, tzinfo=dt.UTC), tx_time=LATEST)
        .include(RateSheet.ranked_rates)
    ),
    "m-read-planning-030": lambda: (
        DocumentRateSheet.where(DocumentRateSheet.all)
        .as_of(valid_time=dt.datetime(2024, 6, 1, tzinfo=dt.UTC), tx_time=LATEST)
        .include(DocumentRateSheet.ranked_rates)
    ),
    "m-navigate-013": lambda: (
        Policy.where(Policy.all)
        .as_of(valid_time=dt.datetime(2024, 3, 1, tzinfo=dt.UTC), tx_time=LATEST)
        .include(Policy.coverages)
    ),
    # Multi-concrete polymorphic PROJECTING reads (m-inheritance): build-only —
    # `db.find`'s instance-form materialization cannot reproduce a flat
    # `then.rows` comparison for these (a table-per-hierarchy multi-concrete
    # row's own typed instance carries only its own concrete class's fields;
    # table-per-concrete-subtype instance-form projection over 2+ resolved
    # concretes has no goldened lowering yet).
    "m-inheritance-003": lambda: im.Payment.where(im.Payment.all),
    "m-inheritance-013": lambda: sm.Animal.where(sm.Animal.all).narrow(sm.Pet),
    "m-inheritance-015": lambda: sm.Animal.where(
        sm.Animal.is_a(sm.Dog, where=sm.Dog.bark_volume > 5)
        | sm.Animal.is_a(sm.Cat, where=sm.Cat.indoor.is_(True))
    ),
    "m-inheritance-052": lambda: im.Document.where(im.Document.all).narrow(im.FinancialDocument),
    # Value-object traversal over the installed Customer mirror — the query-shape
    # no-drift half of the executable graph stories in `graph_stories.py`.
    "m-value-object-001": lambda: Customer.where(Customer.address.city == "Oslo"),
    "m-value-object-002": lambda: Customer.where(Customer.address.geo.country == "US"),
    "m-value-object-007": lambda: Customer.where(Customer.address.city.is_null()),
    "m-value-object-015": lambda: Customer.where(Customer.address.phones.any()),
    "m-value-object-016": lambda: Customer.where(Customer.address.phones.none()),
    "m-value-object-017": lambda: Customer.where(
        Customer.address.phones.any(CustomerPhone.type == "home")
    ),
    "m-value-object-019": lambda: Customer.where(
        Customer.address.phones.any(
            (CustomerPhone.type == "home") & (CustomerPhone.number == "555-9999")
        )
    ),
    "m-value-object-023": lambda: Customer.where(Customer.all),
    "m-value-object-024": lambda: Customer.where(Customer.address.city == "Oslo"),
    "m-read-planning-018": lambda: Customer.where(Customer.all).include(Customer.locations),
    # Deep-fetch include paths over the installed Person/Passport and
    # animal-owner mirrors — the query-shape no-drift
    # half of the executable graph stories in `graph_stories.py`.
    "m-snapshot-read-007": lambda: Person.where(Person.all).include(Person.passport),
    "m-snapshot-read-012": lambda: AnimalOwnerPerson.where(AnimalOwnerPerson.id == 10).include(
        AnimalOwnerPerson.animals, AnimalOwnerPerson.pets.narrow(Dog)
    ),
    "m-inheritance-065": lambda: AnimalOwnerPerson.where(AnimalOwnerPerson.all).include(
        AnimalOwnerPerson.pets.narrow(Dog)
    ),
    "m-inheritance-066": lambda: AnimalOwnerPerson.where(AnimalOwnerPerson.all).include(
        AnimalOwnerPerson.pets.narrow(Pet), AnimalOwnerPerson.pets.narrow(Cat, Dog)
    ),
    "m-inheritance-067": lambda: AnimalOwnerPerson.where(AnimalOwnerPerson.all).include(
        AnimalOwnerPerson.pets.narrow(Dog), AnimalOwnerPerson.pets.narrow(Cat)
    ),
    "m-inheritance-068": lambda: AnimalOwnerPerson.where(AnimalOwnerPerson.all).include(
        AnimalOwnerPerson.pets, AnimalOwnerPerson.pets.narrow(Pet)
    ),
    # Path-ROOT guards: reaching the inherited `Animal.owner` through a subtype
    # keeps that one relationship identity and guards which queried objects the
    # path starts from, so the wire carries `narrow: {to}` beside
    # `segments` rather than on a segment.
    "m-inheritance-074": lambda: AnimalRoot.where(AnimalRoot.all).include(Dog.owner, Cat.owner),
    "m-inheritance-075": lambda: AnimalRoot.where(AnimalRoot.all).include(
        AnimalRoot.owner, Dog.owner
    ),
    "m-inheritance-076": lambda: AnimalRoot.where(AnimalRoot.all).include(
        Pet.owner.pets.narrow(Dog)
    ),
    "m-inheritance-078": lambda: AnimalRoot.where(AnimalRoot.all).include(
        Dog.owner, WildBoar.owner, Dog.owner.pets
    ),
    # Value-object-bearing temporal reads over the installed Supplier/
    # Branch mirrors.
    "m-value-object-028": lambda: Supplier.where(Supplier.all).as_of(tx_time=LATEST),
    "m-value-object-029": lambda: Supplier.where(Supplier.all).as_of(
        tx_time=dt.datetime(2024, 4, 1, tzinfo=dt.UTC)
    ),
    "m-value-object-030": lambda: Branch.where(Branch.all).as_of(valid_time=LATEST, tx_time=LATEST),
    "m-value-object-031": lambda: Branch.where(Branch.all).as_of(
        valid_time=dt.datetime(2024, 3, 1, tzinfo=dt.UTC),
        tx_time=dt.datetime(2024, 2, 1, tzinfo=dt.UTC),
    ),
    # Multi-concrete polymorphic `then.graph` reads: the SAME
    # query expression as their `then.rows` siblings
    # (m-inheritance-003/-013/-015/-052 above), but built over the INSTALLED
    # `read_models` classes rather than the test-only `im`/`sm` mirrors — the
    # object-lane witness a real `db.find` executes against.
    "m-inheritance-106": lambda: Payment.where(Payment.all),
    "m-inheritance-107": lambda: AnimalRoot.where(AnimalRoot.all).narrow(Pet),
    "m-inheritance-108": lambda: AnimalRoot.where(
        AnimalRoot.is_a(Dog, where=Dog.bark_volume > 5)
        | AnimalRoot.is_a(Cat, where=Cat.indoor.is_(True))
    ),
    "m-inheritance-109": lambda: Document.where(Document.all).narrow(FinancialDocument),
    # Partially composed families.
    "m-inheritance-147": lambda: Beast.where(Beast.all).order_by(Beast.id.asc()),
    "m-inheritance-148": lambda: (
        Keeper.where(Keeper.all).order_by(Keeper.id.asc()).include(Keeper.beasts)
    ),
    "m-inheritance-149": lambda: (
        Keeper.where(Keeper.all).order_by(Keeper.id.asc()).include(Keeper.beasts.narrow(Wolf))
    ),
    "m-inheritance-151": lambda: DocumentBeast.where(DocumentBeast.all).order_by(
        DocumentBeast.id.asc()
    ),
    "m-inheritance-152": lambda: DocumentBeast.where(
        DocumentBeast.is_a(DocumentWolf, where=DocumentWolf.howl == "aroo")
        | (DocumentBeast.name == "Bruno")
    ),
    "m-inheritance-153": lambda: (
        DocumentBeast.where(
            DocumentBeast.is_a(DocumentWolf, where=DocumentWolf.howl == "aroo")
            | (DocumentBeast.name == "Bruno")
        )
        .order_by(DocumentBeast.id.asc())
        .include(DocumentBeast.followers)
    ),
    # Positions with no composed concrete subtype, read at the root and included.
    "m-inheritance-154": lambda: Prototype.where(Prototype.all).include(
        Prototype.workbenches.prototype
    ),
    "m-inheritance-155": lambda: DocumentPrototype.where(DocumentPrototype.all).include(
        DocumentPrototype.workbenches.prototype
    ),
    "m-inheritance-156": lambda: Concept.where(Concept.all),
    "m-inheritance-157": lambda: DocumentConcept.where(DocumentConcept.all),
    "m-inheritance-158": lambda: Concept.where(Concept.all).include(Concept.workbenches.concept),
    "m-inheritance-159": lambda: DocumentConcept.where(DocumentConcept.all).include(
        DocumentConcept.workbenches.concept
    ),
    "m-inheritance-160": lambda: (
        Workbench.where(Workbench.all)
        .order_by(Workbench.id.asc())
        .include(Workbench.prototype, Workbench.prototypes.workbenches, Workbench.gadgets)
    ),
    "m-inheritance-161": lambda: (
        DocumentWorkbench.where(DocumentWorkbench.all)
        .order_by(DocumentWorkbench.id.asc())
        .include(
            DocumentWorkbench.prototype,
            DocumentWorkbench.prototypes.workbenches,
            DocumentWorkbench.gadgets,
        )
    ),
    "m-inheritance-162": lambda: (
        Workbench.where(Workbench.all)
        .order_by(Workbench.id.asc())
        .include(Workbench.concept, Workbench.concepts, Workbench.gadgets)
    ),
    "m-inheritance-163": lambda: (
        DocumentWorkbench.where(DocumentWorkbench.all)
        .order_by(DocumentWorkbench.id.asc())
        .include(DocumentWorkbench.concept, DocumentWorkbench.concepts, DocumentWorkbench.gadgets)
    ),
    # Read-produced edit sources: the same public query `test_edit_run.py`
    # executes before targeting either the Entity or its `tag` occurrence.
    "m-edit-005": lambda: Note.where(Note.id == 1),
    "m-edit-006": lambda: Note.where(Note.id == 1),
    "m-edit-007": lambda: Note.where(Note.id == 2),
    "m-edit-008": lambda: Note.where(Note.id == 1),
    "m-edit-009": lambda: Note.where(Note.id == 1),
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
        "m-inheritance-155",
        "m-inheritance-158",
        "m-inheritance-159",
        "m-inheritance-160",
        "m-inheritance-161",
        "m-navigate-007",
        "m-navigate-011",
        "m-read-delivery-012",
        "m-snapshot-read-004",
        "m-snapshot-read-005",
        "m-snapshot-read-011",
        "m-snapshot-read-051",
    }
)


def _case_query(case_id: str) -> dict[str, Any]:
    when = case_document(corpus_case(case_id))["when"]
    return (
        when["edit"]["source"]["objectQuery"]
        if corpus_case(case_id).shape == "edit"
        else when["objectQuery"]
    )


@pytest.mark.parametrize("case_id", sorted(BUILDERS), ids=sorted(BUILDERS))
def test_the_idiomatic_query_builds_the_corpus_object_query(case_id: str) -> None:
    model = CLASS_MODELS[Path(corpus_case(case_id).model).stem]
    assert canonical_document(BUILDERS[case_id](), model) == _case_query(case_id)


@pytest.mark.parametrize("story", PAGE_STORIES, ids=lambda story: story.case_id)
def test_the_idiomatic_page_uses_the_corpus_window_and_transaction_request(
    story: PageStory,
) -> None:
    when = case_document(corpus_case(story.case_id))["when"]
    assert when["page"] == {"size": story.size, "offset": story.offset}
    uow = when.get("uow")
    if story.concurrency is None:
        assert uow is None
    else:
        request = {"concurrency": story.concurrency}
        assert uow in (request, {**request, "accessMode": "read-write"})


@pytest.mark.parametrize("case_id", sorted(BUILDERS.keys() - _UNFINISHED))
def test_the_idiomatic_query_resolves_as_its_canonical_query_does(case_id: str) -> None:
    # The corpus model forms from its descriptor, so it indexes no Entity Class:
    # the Typed query resolves through its declared facts alone, adopting its
    # prepared operands, and converges on the product the canonical query's
    # decoded literals resolve to.
    model = _DESCRIPTOR_MODELS[Path(corpus_case(case_id).model).stem]
    query = BUILDERS[case_id]()
    canonical = resolve_read_query(object_query_node(query, model), model=model_of(model))
    assert typed_resolved(query, model) == canonical


@pytest.mark.parametrize("case_id", sorted(_UNFINISHED))
def test_a_model_without_entity_classes_refuses_an_unfinished_path(case_id: str) -> None:
    model = _DESCRIPTOR_MODELS[Path(corpus_case(case_id).model).stem]
    with raises_code(UsageError, "query-expression-invalid", match="through Wire instead"):
        typed_resolved(BUILDERS[case_id](), model)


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
    "m-read-planning-032": lambda: Order.where(Order.all).include(Order.items.order.items),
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
    "m-read-planning-032": ORDERS_MODEL,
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
    profile_run.reset(engine.load_case_setup_metamodel(case), case_fixtures(case), TEST_BINDING)
    observed = LifecycleObservation()
    db = own_root(
        connect(
            profile_run.port,
            REJECTED_MODELS[case_id],
            lifecycle_provider=observed.provider,
            binding=TEST_BINDING,
        )
    ).using_database_login()
    document = case_document(case)
    query = REJECTED_BUILDERS[case_id]()
    assert authored_document(query, REJECTED_MODELS[case_id]) == document["when"]["objectQuery"]
    with raises_code(UsageError, document["then"]["rejectedRule"]):
        db.find(query)
    assert observed.database_calls == 0


@exercises("m-object-query-011")
def test_a_sorted_read_refuses_the_corpus_keys_naming_one_attribute_twice(profile_run: Any) -> None:
    case = corpus_case("m-object-query-011")
    profile_run.reset(engine.load_case_setup_metamodel(case), case_fixtures(case), TEST_BINDING)
    observed = LifecycleObservation()
    db = own_root(
        connect(
            profile_run.port,
            ORDERS_MODEL,
            lifecycle_provider=observed.provider,
            binding=TEST_BINDING,
        )
    ).using_database_login()
    keys = (Order.qty.desc(), Order.name.asc(), Order.qty.asc().nulls_first())
    unsorted = Order.where(Order.all)
    document = case_document(case)
    stated = document["when"]["objectQuery"]
    assert [canonical_document(unsorted.order_by(key), ORDERS_MODEL) for key in keys] == [
        {**stated, "orderBy": [key]} for key in stated["orderBy"]
    ]
    with raises_code(UsageError, document["then"]["rejectedRule"]):
        db.find(unsorted.order_by(*keys))
    assert observed.database_calls == 0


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
